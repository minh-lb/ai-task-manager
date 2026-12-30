//! Explicit recovery of exact stopped execution identities. Never signal stale PIDs.
use crate::{
    Database, broker,
    catalog::{self, CatalogError},
    docker_check::reconcile_container,
    process_identity::{RuntimeIdentity, StopObservation},
    sandbox::PreparedCheck,
    scheduler::execution_record,
    tasks::{task_record, task_tx},
};
use atm_application::{
    AuditActor,
    definitions::canonical_hash,
    goals::GoalEnvelope,
    tasks::{ReconcileAction, ReconcileCommand, ReconcileDetail, TaskStatus},
};
use serde_json::json;
use sqlx::Row;
type Result<T> = std::result::Result<T, CatalogError>;
fn stopped(raw: &str) -> bool {
    serde_json::from_str::<RuntimeIdentity>(raw)
        .is_ok_and(|v| v.observe_stop() == StopObservation::Stopped)
}
impl Database {
    pub async fn reconcile_execution(
        &self,
        execution: &str,
        cmd: ReconcileCommand,
        key: &str,
    ) -> Result<ReconcileDetail> {
        if !broker::valid_id(execution) || cmd.revision < 1 {
            return Err(CatalogError::Invalid);
        }
        let op = format!("execution.reconcile:{execution}");
        let request = canonical_hash(&cmd)?;
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        if let Some(r) = catalog::replay(&mut tx, &op, key, &request).await? {
            return Ok(r);
        }
        let row=sqlx::query("SELECT task_id,claim_token,goal_hash,snapshot_json,status,revision,provisioning_token,provisioned_at,runner_identity_json,stopped_confirmed FROM executions WHERE id=?").bind(execution).fetch_optional(&mut *tx).await?.ok_or(CatalogError::NotFound)?;
        let revision: i64 = row.try_get("revision")?;
        catalog::ensure_revision(revision, cmd.revision)?;
        if row.try_get::<String, _>("status")? != "INTERRUPTED" {
            return Err(CatalogError::InUse);
        }
        let task: String = row.try_get("task_id")?;
        let claim: String = row.try_get("claim_token")?;
        let goal_hash: String = row.try_get("goal_hash")?;
        let envelope: GoalEnvelope =
            serde_json::from_str(&row.try_get::<String, _>("snapshot_json")?)?;
        if envelope.hash()? != goal_hash
            || envelope.task_id != task
            || task_tx(&mut tx, &task).await?.status != TaskStatus::Interrupted
        {
            return Err(CatalogError::GoalStale);
        }
        let expected: i64 =
            sqlx::query_scalar("SELECT count(*) FROM execution_repositories WHERE execution_id=?")
                .bind(execution)
                .fetch_one(&mut *tx)
                .await?;
        let locked:i64=sqlx::query_scalar("SELECT count(*) FROM repo_locks l JOIN execution_repositories r ON r.execution_id=l.execution_id AND r.common_dir_key=l.common_dir_key WHERE l.execution_id=? AND l.claim_token=?").bind(execution).bind(&claim).fetch_one(&mut *tx).await?;
        let all_locks: i64 =
            sqlx::query_scalar("SELECT count(*) FROM repo_locks WHERE execution_id=?")
                .bind(execution)
                .fetch_one(&mut *tx)
                .await?;
        let mut blockers = Vec::new();
        if expected == 0
            || expected != locked
            || expected != all_locks
            || expected != envelope.repositories.len() as i64
        {
            blockers.push("REPOSITORY_LOCK_UNCERTAIN".into());
        }
        if row
            .try_get::<Option<String>, _>("provisioning_token")?
            .is_some()
            && row
                .try_get::<Option<String>, _>("provisioned_at")?
                .is_none()
        {
            blockers.push("PROVISIONING_UNCERTAIN".into());
        }
        if row
            .try_get::<Option<String>, _>("runner_identity_json")?
            .as_deref()
            .is_some_and(|r| !stopped(r))
        {
            blockers.push("RUNNER_STOP_UNCONFIRMED".into());
        }
        let steps=sqlx::query("SELECT id,status,runtime_kind,launch_intent,runtime_identity_json,stopped_confirmed FROM step_runs WHERE execution_id=? ORDER BY id").bind(execution).fetch_all(&mut *tx).await?;
        let jobs=sqlx::query("SELECT id,step_run_id,check_id,snapshot_path,snapshot_key,snapshot_digest,container_name,ownership_nonce,container_id,status,interrupted_from FROM sandbox_jobs WHERE execution_id=? AND claim_token=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED')) ORDER BY id").bind(execution).bind(&claim).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        for s in &steps {
            if s.try_get::<String, _>("runtime_kind")? == "pi"
                && (s.try_get::<String, _>("status")? == "RUNNING"
                    || s.try_get::<i64, _>("stopped_confirmed")? == 0)
            {
                // No launch intent is durable before any spawn. Otherwise only
                // an observed absent exact owned group is sufficient.
                if s.try_get::<i64, _>("launch_intent")? != 0
                    && !s
                        .try_get::<Option<String>, _>("runtime_identity_json")?
                        .as_deref()
                        .is_some_and(stopped)
                {
                    blockers.push(format!(
                        "STEP_STOP_UNCONFIRMED:{}",
                        s.try_get::<String, _>("id")?
                    ));
                }
            }
        }
        let mut proven_jobs = Vec::new();
        for j in jobs {
            let id: String = j.try_get("id")?;
            let status: String = j.try_get("status")?;
            let from: Option<String> = j.try_get("interrupted_from")?;
            let container: Option<String> = j.try_get("container_id")?;
            let prelaunch = container.is_none()
                && (matches!(status.as_str(), "PREPARING" | "SNAPSHOT_READY")
                    || matches!(from.as_deref(), Some("PREPARING" | "SNAPSHOT_READY")));
            if prelaunch {
                proven_jobs.push(id);
                continue;
            }
            let check: String = j.try_get("check_id")?;
            let spec = envelope
                .repositories
                .iter()
                .flat_map(|r| &r.checks)
                .find(|c| c.id == check)
                .cloned();
            let expected_path = self
                .data_root
                .join("sandboxes")
                .join(execution)
                .join(&id)
                .join("snapshot");
            let key: Option<String> = j.try_get("snapshot_key")?;
            let digest: Option<String> = j.try_get("snapshot_digest")?;
            if let (Some(cid), Some(spec), Some(key), Some(digest)) = (container, spec, key, digest)
                && broker::valid_id(&id)
                && expected_path.to_str() == Some(&j.try_get::<String, _>("snapshot_path")?)
            {
                let p = PreparedCheck {
                    id: id.clone(),
                    execution_id: execution.into(),
                    step_run_id: j.try_get("step_run_id")?,
                    spec,
                    snapshot_digest: digest,
                    snapshot_path: expected_path,
                    claim_token: claim.clone(),
                    goal_hash: goal_hash.clone(),
                    container_name: j.try_get("container_name")?,
                    ownership_nonce: j.try_get("ownership_nonce")?,
                    snapshot_key: key,
                };
                if reconcile_container(self, &p, &cid, cmd.action).await {
                    proven_jobs.push(id);
                    continue;
                }
            }
            blockers.push(format!("SANDBOX_STOP_UNCONFIRMED:{id}"));
        }
        let mut detail = ReconcileDetail {
            execution_id: execution.into(),
            task_id: task.clone(),
            revision,
            status: "INTERRUPTED".into(),
            stopped_confirmed: false,
            blockers,
        };
        // Inspection never changes state; uncertainty never releases locks.
        if cmd.action == ReconcileAction::Inspect || !detail.blockers.is_empty() {
            return Ok(detail);
        }
        let mut tx = self.begin().await?;
        let found:i64=sqlx::query_scalar("SELECT count(*) FROM executions e JOIN tasks t ON t.id=e.task_id WHERE e.id=? AND e.claim_token=? AND e.status='INTERRUPTED' AND e.revision=? AND t.status='INTERRUPTED'").bind(execution).bind(&claim).bind(revision).fetch_one(&mut *tx).await?;
        if found != 1 {
            return Err(CatalogError::Revision);
        }
        let now = catalog::now();
        for id in &proven_jobs {
            let n=sqlx::query("UPDATE sandbox_jobs SET status='FAILED',stopped_confirmed=1,cancel_requested=1,error_code='RECONCILED_STOPPED',updated_at=?,finished_at=? WHERE id=? AND execution_id=? AND claim_token=? AND status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED')").bind(&now).bind(&now).bind(id).bind(execution).bind(&claim).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
        }
        // No new runtime can acquire authority in INTERRUPTED; all observed
        // jobs are now terminal. Never rewrite already-passed history.
        sqlx::query("UPDATE step_runs SET status='CANCELLED',failure_reason='RECONCILED_STOPPED',finished_at=?,stopped_confirmed=1 WHERE execution_id=? AND status IN ('PENDING','RUNNING')").bind(&now).bind(execution).execute(&mut *tx).await?;
        let unresolved:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM step_runs WHERE execution_id=? AND (status='RUNNING' OR stopped_confirmed=0)) OR EXISTS(SELECT 1 FROM sandbox_jobs WHERE execution_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))").bind(execution).bind(execution).fetch_one(&mut *tx).await?;
        if unresolved != 0 {
            return Err(CatalogError::InUse);
        }
        let n=sqlx::query("UPDATE executions SET status='STOPPED',stopped_confirmed=1,failure_reason='RECONCILED_STOPPED',candidate_digest=NULL,revision=revision+1,finished_at=?,updated_at=? WHERE id=? AND claim_token=? AND status='INTERRUPTED' AND revision=?").bind(&now).bind(&now).bind(execution).bind(&claim).bind(revision).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        let n = sqlx::query("DELETE FROM repo_locks WHERE execution_id=? AND claim_token=?")
            .bind(execution)
            .bind(&claim)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if n != expected as u64 {
            return Err(CatalogError::InUse);
        }
        let n=sqlx::query("UPDATE tasks SET status='STOPPED',revision=revision+1,updated_at=? WHERE id=? AND status='INTERRUPTED'").bind(&now).bind(&task).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        detail.revision += 1;
        detail.status = "STOPPED".into();
        detail.stopped_confirmed = true;
        execution_record(
            &mut tx,
            &task,
            execution,
            detail.revision,
            "execution.reconciled",
            json!({"stoppedConfirmed":true,"locksReleased":true}),
        )
        .await?;
        let t = task_tx(&mut tx, &task).await?;
        task_record(
            &mut tx,
            &task,
            "task.reconciled",
            t.revision,
            AuditActor::Operator,
            json!({"executionId":execution,"action":cmd.action}),
        )
        .await?;
        catalog::save_replay_status(&mut tx, &op, key, &request, 200, &detail).await?;
        tx.commit().await?;
        Ok(detail)
    }
}
