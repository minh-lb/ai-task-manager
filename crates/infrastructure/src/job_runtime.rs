//! Durable launch fencing for real provider jobs. Only the trusted runtime
//! coordinator uses these methods; no browser/model/process command endpoint.
use crate::{
    Database,
    catalog::{self, CatalogError},
    pi_rpc::ShutdownProof,
    process_identity::{RuntimeIdentity, StopObservation},
};
use sqlx::Row;
type Result<T> = std::result::Result<T, CatalogError>;
impl Database {
    /// Must precede spawning Pi. A crash between this write and identity
    /// persistence is intentionally uncertain, never silently retried.
    pub async fn begin_pi_job_launch(&self, id: &str) -> Result<()> {
        let mut tx = self.begin().await?;
        let changed=sqlx::query("UPDATE jobs SET launch_intent=1,stopped_confirmed=0,updated_at=? WHERE id=? AND runtime_kind='pi' AND status='RUNNING' AND launch_intent=0 AND cancel_requested=0")
            .bind(catalog::now()).bind(id).execute(&mut *tx).await?.rows_affected();
        if changed != 1 {
            return Err(CatalogError::InUse);
        }
        tx.commit().await?;
        Ok(())
    }
    /// Actual live owned process only; persist before provider handshake/prompt.
    /// Cancellation may already have been requested, but identity is still
    /// needed to prove termination or retain uncertainty after a crash.
    pub async fn persist_pi_job_identity(
        &self,
        id: &str,
        identity: &RuntimeIdentity,
    ) -> Result<()> {
        if RuntimeIdentity::capture_owned(identity.pid).ok().as_ref() != Some(identity) {
            return Err(CatalogError::Invalid);
        }
        let mut tx = self.begin().await?;
        let changed=sqlx::query("UPDATE jobs SET runtime_identity_json=?,updated_at=? WHERE id=? AND runtime_kind='pi' AND status='RUNNING' AND launch_intent=1 AND stopped_confirmed=0 AND runtime_identity_json IS NULL")
            .bind(serde_json::to_string(identity)?).bind(catalog::now()).bind(id).execute(&mut *tx).await?.rows_affected();
        if changed != 1 {
            return Err(CatalogError::InUse);
        }
        tx.commit().await?;
        Ok(())
    }
    /// Coordinator calls only after child/group exit proof and the private
    /// bridge has been revoked and all accepted work drained. A timeout,
    /// dropped future, or request to stop is never proof.
    pub async fn confirm_pi_job_stopped(
        &self,
        id: &str,
        proof: ShutdownProof,
        bridge_drained: bool,
    ) -> Result<()> {
        if proof != ShutdownProof::Stopped || !bridge_drained {
            return Err(CatalogError::InUse);
        }
        let mut tx = self.begin().await?;
        let changed=sqlx::query("UPDATE jobs SET stopped_confirmed=1,updated_at=? WHERE id=? AND runtime_kind='pi' AND status IN ('RUNNING','INTERRUPTED') AND stopped_confirmed=0 AND launch_intent=1")
            .bind(catalog::now()).bind(id).execute(&mut *tx).await?.rows_affected();
        if changed != 1 {
            return Err(CatalogError::InUse);
        }
        tx.commit().await?;
        Ok(())
    }
    /// Startup recovery for read-only jobs only. No kill and no relaunch.
    /// A live/reused or unreadable process group or missing identity is not
    /// proof. Write-capable executions and Docker jobs have separate gates.
    pub(crate) async fn reconcile_interrupted_pi_jobs(&self) -> Result<()> {
        let rows=sqlx::query("SELECT id,runtime_identity_json FROM jobs WHERE runtime_kind='pi' AND status='INTERRUPTED' AND stopped_confirmed=0 AND runtime_identity_json IS NOT NULL")
            .fetch_all(self.pool()).await?;
        for row in rows {
            let id: String = row.try_get("id")?;
            let raw: String = row.try_get("runtime_identity_json")?;
            let Ok(identity) = serde_json::from_str::<RuntimeIdentity>(&raw) else {
                continue;
            };
            if identity.observe_stop() == StopObservation::Stopped {
                // The old manager process and its private listener no longer
                // exist (singleton instance lock held by startup). Only an
                // exact stopped read-only process group can free the job slot.
                sqlx::query("UPDATE jobs SET stopped_confirmed=1,updated_at=? WHERE id=? AND runtime_kind='pi' AND status='INTERRUPTED' AND stopped_confirmed=0 AND runtime_identity_json=?")
                    .bind(catalog::now()).bind(id).bind(raw).execute(self.pool()).await?;
            }
        }
        Ok(())
    }
}
