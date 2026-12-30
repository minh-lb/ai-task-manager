//! Approved-check snapshot and durable job ownership. No public command execution route.
use crate::{
    Database,
    broker::{self, BrokerError, RepoAccess},
    broker_fs::{ScopedRoot, SnapshotBudget},
    catalog, workspace_git,
};
use atm_application::{catalog::CheckSpec, definitions::canonical_hash};
use sqlx::Row;
use std::path::PathBuf;
type Result<T> = std::result::Result<T, BrokerError>;
pub struct PreparedCheck {
    pub id: String,
    pub execution_id: String,
    pub step_run_id: String,
    pub spec: CheckSpec,
    pub snapshot_digest: String,
    pub snapshot_path: PathBuf,
    pub(crate) claim_token: String,
    pub(crate) goal_hash: String,
    pub(crate) container_name: String,
    pub(crate) ownership_nonce: String,
    pub(crate) snapshot_key: String,
}
struct SnapshotRequest {
    data: PathBuf,
    data_key: String,
    execution: String,
    job: String,
    repositories: Vec<(String, RepoAccess)>,
    spec: CheckSpec,
}
fn snapshot(request: SnapshotRequest) -> Result<(String, PathBuf, String)> {
    let parent = request.data.join("sandboxes");
    workspace_git::private_parent(&parent).map_err(|_| BrokerError::Unavailable)?;
    let run = parent.join(&request.execution);
    workspace_git::private_parent(&run).map_err(|_| BrokerError::Unavailable)?;
    let job = workspace_git::OwnedDir::create(&run.join(&request.job))
        .map_err(|_| BrokerError::Unavailable)?;
    let snapshot = job.path().join("snapshot");
    workspace_git::private_parent(&snapshot).map_err(|_| BrokerError::Unavailable)?;
    let mut budget = SnapshotBudget::new();
    for (repo, access) in request.repositories {
        job.check().map_err(|_| BrokerError::Unavailable)?;
        let root = ScopedRoot::open(
            &request.data,
            &request.data_key,
            &request.execution,
            &repo,
            &access.key,
            access.prefixes,
        )?;
        root.snapshot(&repo, &snapshot.join(&repo), &mut budget)?;
    }
    let mut cwd = snapshot.join(&request.spec.repository_id);
    if request.spec.cwd_relative != "." {
        cwd.push(&request.spec.cwd_relative);
    }
    if !cwd.is_dir() || cwd.canonicalize().map_err(|_| BrokerError::Unavailable)? != cwd {
        return Err(BrokerError::ScopeDenied);
    }
    budget.entries.sort_by(|a, b| {
        a.repository_id
            .cmp(&b.repository_id)
            .then_with(|| a.path.cmp(&b.path))
    });
    let digest = canonical_hash(&budget.entries)?;
    // The manifest is manager metadata outside the mount. It is retained for future evidence.
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(job.path().join("manifest.json"))
        .map_err(|_| BrokerError::Unavailable)?;
    out.write_all(&serde_json::to_vec(&budget.entries)?)
        .map_err(|_| BrokerError::Unavailable)?;
    out.sync_all().map_err(|_| BrokerError::Unavailable)?;
    job.check().map_err(|_| BrokerError::Unavailable)?;
    let key = workspace_git::workspace_key(&snapshot).map_err(|_| BrokerError::Unavailable)?;
    Ok((digest, snapshot, key))
}
impl Database {
    /// Trusted coordinator/Tester bridge only. Resolve argv from immutable approval, not caller inputs.
    pub async fn prepare_approved_check(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
        check: &str,
    ) -> Result<PreparedCheck> {
        if ![execution, claim, step, check]
            .into_iter()
            .all(broker::valid_id)
        {
            return Err(BrokerError::ScopeDenied);
        }
        let gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let (auth, spec) = broker::authorize_check(&mut tx, execution, claim, step, check).await?;
        let active:i64=sqlx::query_scalar("SELECT count(*) FROM sandbox_jobs WHERE execution_id=? AND status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED')").bind(execution).fetch_one(&mut *tx).await?;
        if active != 0 {
            return Err(BrokerError::Conflict);
        }
        let mut repos = vec![];
        for r in &auth.envelope.repositories {
            repos.push((
                r.repository_id.clone(),
                broker::repository(
                    &mut tx,
                    &auth.envelope,
                    execution,
                    &r.repository_id,
                    &self.data_root,
                )
                .await?,
            ));
        }
        let id = catalog::id();
        let name = format!("atm-check-{id}");
        let nonce = catalog::id();
        let now = catalog::now();
        let expected_path = self
            .data_root
            .join("sandboxes")
            .join(execution)
            .join(&id)
            .join("snapshot");
        sqlx::query("INSERT INTO sandbox_jobs(id,execution_id,claim_token,goal_hash,step_run_id,check_id,snapshot_path,container_name,ownership_nonce,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,'PREPARING',?,?)")
            .bind(&id).bind(execution).bind(claim).bind(&auth.goal_hash).bind(step).bind(check).bind(expected_path.to_str().ok_or(BrokerError::Unavailable)?).bind(&name).bind(&nonce).bind(&now).bind(&now).execute(&mut *tx).await?;
        tx.commit().await?;
        let job = id.clone();
        let r = SnapshotRequest {
            data: self.data_root.clone(),
            data_key: self.data_root_key.clone(),
            execution: execution.into(),
            job,
            repositories: repos,
            spec: spec.clone(),
        };
        // The gate lives inside the blocking worker until all reads and writes stop.
        let (digest, path, key) = match tokio::task::spawn_blocking(move || {
            let _gate = gate;
            snapshot(r)
        })
        .await
        {
            Ok(Ok(result)) => result,
            Ok(Err(e)) => {
                self.fail_unstarted_check(&id, "SNAPSHOT_FAILED").await?;
                return Err(e);
            }
            Err(_) => {
                self.fail_unstarted_check(&id, "SNAPSHOT_FAILED").await?;
                return Err(BrokerError::Unavailable);
            }
        };
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let current = broker::authorize_check(&mut tx, execution, claim, step, check).await;
        if !matches!(current, Ok((ref current, _)) if current.goal_hash == auth.goal_hash)
            || path != expected_path
        {
            // The blocking snapshot worker has returned under the gate; no
            // container create intent exists. Settle only this owned PREPARING job.
            sqlx::query("UPDATE sandbox_jobs SET status='FAILED',stopped_confirmed=1,error_code='SCOPE_REVOKED',updated_at=?,finished_at=? WHERE id=? AND execution_id=? AND claim_token=? AND status='PREPARING' AND container_id IS NULL")
                .bind(catalog::now()).bind(catalog::now()).bind(&id).bind(execution).bind(claim).execute(&mut *tx).await?;
            tx.commit().await?;
            return Err(BrokerError::ScopeDenied);
        }
        let cancelled:i64=sqlx::query_scalar("SELECT cancel_requested FROM sandbox_jobs WHERE id=? AND claim_token=? AND status='PREPARING'").bind(&id).bind(claim).fetch_one(&mut *tx).await?;
        if cancelled != 0 {
            sqlx::query("UPDATE sandbox_jobs SET status='FAILED',stopped_confirmed=1,error_code='CANCELLED',finished_at=?,updated_at=? WHERE id=? AND status='PREPARING'").bind(catalog::now()).bind(catalog::now()).bind(&id).execute(&mut *tx).await?;
            tx.commit().await?;
            return Err(BrokerError::Conflict);
        }
        let n=sqlx::query("UPDATE sandbox_jobs SET status='SNAPSHOT_READY',snapshot_digest=?,snapshot_key=?,updated_at=? WHERE id=? AND claim_token=? AND status='PREPARING'").bind(&digest).bind(&key).bind(catalog::now()).bind(&id).bind(claim).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(BrokerError::ScopeDenied);
        }
        tx.commit().await?;
        Ok(PreparedCheck {
            id,
            execution_id: execution.into(),
            step_run_id: step.into(),
            spec,
            snapshot_digest: digest,
            snapshot_path: path,
            claim_token: claim.into(),
            goal_hash: auth.goal_hash,
            container_name: name,
            ownership_nonce: nonce,
            snapshot_key: key,
        })
    }
    async fn fail_unstarted_check(&self, id: &str, code: &str) -> Result<()> {
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        sqlx::query("UPDATE sandbox_jobs SET status='FAILED',stopped_confirmed=1,error_code=?,updated_at=?,finished_at=? WHERE id=? AND status='PREPARING' AND container_id IS NULL").bind(code).bind(catalog::now()).bind(catalog::now()).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn interrupt_sandbox_jobs(&self) -> Result<()> {
        sqlx::query("UPDATE sandbox_jobs SET interrupted_from=status,status='INTERRUPTED',error_code='PROCESS_RESTART',updated_at=? WHERE status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING')").bind(catalog::now()).execute(self.pool()).await?;
        Ok(())
    }
}

impl Database {
    /// Revalidate the exact durable prepared job AND the bytes that will be mounted.
    /// This is preflight only: no Docker process is started here.
    pub async fn verify_prepared_check(&self, p: &PreparedCheck) -> Result<()> {
        let gate = self.exclusive_tool_gate().await;
        let mut tx = self.pool().begin().await?;
        let (auth, spec) = broker::authorize_check(
            &mut tx,
            &p.execution_id,
            &p.claim_token,
            &p.step_run_id,
            &p.spec.id,
        )
        .await?;
        if auth.goal_hash != p.goal_hash || canonical_hash(&spec)? != canonical_hash(&p.spec)? {
            return Err(BrokerError::ScopeDenied);
        }
        let r=sqlx::query("SELECT snapshot_path,snapshot_digest,snapshot_key,container_name,ownership_nonce FROM sandbox_jobs WHERE id=? AND execution_id=? AND claim_token=? AND goal_hash=? AND step_run_id=? AND check_id=? AND status='SNAPSHOT_READY'").bind(&p.id).bind(&p.execution_id).bind(&p.claim_token).bind(&p.goal_hash).bind(&p.step_run_id).bind(&p.spec.id).fetch_optional(&mut *tx).await?.ok_or(BrokerError::ScopeDenied)?;
        let path: String = r.try_get("snapshot_path")?;
        if std::path::Path::new(&path) != p.snapshot_path
            || r.try_get::<String, _>("snapshot_digest")? != p.snapshot_digest
            || r.try_get::<String, _>("snapshot_key")? != p.snapshot_key
            || r.try_get::<String, _>("container_name")? != p.container_name
            || r.try_get::<String, _>("ownership_nonce")? != p.ownership_nonce
        {
            return Err(BrokerError::ScopeDenied);
        }
        let repos = auth
            .envelope
            .repositories
            .iter()
            .map(|r| r.repository_id.clone())
            .collect::<Vec<_>>();
        tx.commit().await?;
        let path = p.snapshot_path.clone();
        let key = p.snapshot_key.clone();
        let expected = p.snapshot_digest.clone();
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            let manifest = crate::broker_fs::verify_manifest(&path, &key, &repos)?;
            if canonical_hash(&manifest.entries)? != expected {
                return Err(BrokerError::Conflict);
            }
            Ok(())
        })
        .await
        .map_err(|_| BrokerError::Unavailable)?
    }
}
