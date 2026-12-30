//! Exact frozen candidate acceptance. Only the operator command can accept semantic criteria.
use crate::{
    Database,
    broker::{self, ExecutionAuthority},
    candidate::{self, ManifestAuthority},
    catalog::{self, CatalogError},
    coordinator::ExecutionOutcome,
    scheduler::execution_record,
    tasks::{task_record, task_tx},
};
use atm_application::{
    AuditActor,
    definitions::{canonical_hash, text_hash},
    goals::CriterionMethod,
    tasks::{AcceptanceCommand, AcceptanceDecision, Task, TaskStatus},
};
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
type Result<T> = std::result::Result<T, CatalogError>;

fn pending(auth: &ExecutionAuthority) -> Vec<String> {
    auth.envelope
        .goal
        .acceptance_criteria
        .iter()
        .filter(|c| c.required && c.method != CriterionMethod::Command)
        .map(|c| c.id.clone())
        .collect()
}
fn needs_operator(auth: &ExecutionAuthority) -> bool {
    auth.envelope.execution.manual_acceptance || !pending(auth).is_empty()
}
fn hash_valid(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn stale(_: broker::BrokerError) -> CatalogError {
    CatalogError::GoalStale
}

struct FinalGate<'a> {
    execution: &'a str,
    claim: &'a str,
    step: &'a str,
    workspace: &'a str,
    digest: &'a str,
}
impl FinalGate<'_> {
    async fn bound(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        mode: ManifestAuthority<'_>,
    ) -> Result<ExecutionAuthority> {
        let a = candidate::manifest_authority(tx, self.execution, self.claim, self.step, mode)
            .await
            .map_err(stale)?;
        let n:i64=sqlx::query_scalar("SELECT count(*) FROM executions WHERE id=? AND claim_token=? AND workspace_digest=? AND candidate_digest=?")
            .bind(self.execution).bind(self.claim).bind(self.workspace).bind(self.digest).fetch_one(&mut **tx).await?;
        if n != 1 {
            return Err(CatalogError::GoalStale);
        }
        Ok(a)
    }
    async fn complete(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        a: &ExecutionAuthority,
    ) -> Result<()> {
        let now = catalog::now();
        let rev: i64 =
            sqlx::query_scalar("SELECT revision FROM executions WHERE id=? AND claim_token=?")
                .bind(self.execution)
                .bind(self.claim)
                .fetch_one(&mut **tx)
                .await?;
        let n=sqlx::query("UPDATE step_runs SET status='PASSED',finished_at=? WHERE id=? AND execution_id=? AND kind='verify_goal' AND status='RUNNING' AND runtime_kind='none' AND stopped_confirmed=1")
            .bind(&now).bind(self.step).bind(self.execution).execute(&mut **tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        let n=sqlx::query("UPDATE executions SET status='COMPLETED',stopped_confirmed=1,finished_at=?,updated_at=?,revision=revision+1,failure_reason=NULL WHERE id=? AND claim_token=? AND status IN ('VERIFYING','AWAITING_ACCEPTANCE') AND candidate_digest=? AND workspace_digest=?")
            .bind(&now).bind(&now).bind(self.execution).bind(self.claim).bind(self.digest).bind(self.workspace).execute(&mut **tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        let n = sqlx::query("DELETE FROM repo_locks WHERE execution_id=? AND claim_token=?")
            .bind(self.execution)
            .bind(self.claim)
            .execute(&mut **tx)
            .await?
            .rows_affected();
        if n != a.envelope.repositories.len() as u64 {
            return Err(CatalogError::InUse);
        }
        let n=sqlx::query("UPDATE tasks SET status='COMPLETED',revision=revision+1,updated_at=? WHERE id=? AND status IN ('VERIFYING','AWAITING_ACCEPTANCE')").bind(&now).bind(&a.task_id).execute(&mut **tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        execution_record(tx,&a.task_id,self.execution,rev+1,"execution.completed",json!({"candidateDigest":self.digest,"workspaceDigest":self.workspace,"stoppedConfirmed":true,"locksReleased":true})).await?;
        Ok(())
    }
}
impl Database {
    /// Actual verified candidate, gated again under exclusive manager authority.
    pub(crate) async fn publish_verified_candidate(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
    ) -> Result<ExecutionOutcome> {
        let (candidate, _gate) = self
            .collect_locked(execution, claim, step)
            .await
            .map_err(stale)?;
        let digest = self
            .verified_candidate_digest(
                execution,
                claim,
                step,
                &candidate,
                ManifestAuthority::Verify,
            )
            .await
            .map_err(stale)?;
        let gate = FinalGate {
            execution,
            claim,
            step,
            workspace: &candidate.workspace_digest,
            digest: &digest,
        };
        let mut tx = self.begin().await?;
        let a = gate.bound(&mut tx, ManifestAuthority::Verify).await?;
        let outcome = if needs_operator(&a) {
            let now = catalog::now();
            let rev: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
                .bind(execution)
                .fetch_one(&mut *tx)
                .await?;
            let n=sqlx::query("UPDATE executions SET status='AWAITING_ACCEPTANCE',stopped_confirmed=1,revision=revision+1,updated_at=?,failure_reason=NULL WHERE id=? AND claim_token=? AND status='VERIFYING'").bind(&now).bind(execution).bind(claim).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
            let n=sqlx::query("UPDATE tasks SET status='AWAITING_ACCEPTANCE',revision=revision+1,updated_at=? WHERE id=? AND status='VERIFYING'").bind(&now).bind(&a.task_id).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
            execution_record(&mut tx,&a.task_id,execution,rev+1,"execution.awaiting_acceptance",json!({"candidateDigest":digest,"workspaceDigest":candidate.workspace_digest,"pendingCriterionIds":pending(&a),"locksRetained":true,"stoppedConfirmed":true})).await?;
            ExecutionOutcome::AwaitingAcceptance
        } else {
            gate.complete(&mut tx, &a).await?;
            ExecutionOutcome::Completed
        };
        tx.commit().await?;
        Ok(outcome)
    }
    pub async fn decide_candidate(
        &self,
        task: &str,
        mut cmd: AcceptanceCommand,
        key: &str,
    ) -> Result<Task> {
        cmd.reason = cmd.reason.map(|s| s.trim().to_owned());
        if !broker::valid_id(&cmd.execution_id)
            || !hash_valid(&cmd.goal_hash)
            || !hash_valid(&cmd.candidate_digest)
            || cmd
                .reason
                .as_ref()
                .is_some_and(|s| s.len() > 4096 || s.contains('\0'))
            || (cmd.decision == AcceptanceDecision::Reject
                && cmd.reason.as_ref().is_none_or(String::is_empty))
        {
            return Err(CatalogError::Invalid);
        }
        let op = format!("task.acceptance:{task}");
        let request = canonical_hash(&cmd)?;
        let mut tx = self.begin().await?;
        if let Some(t) = catalog::replay(&mut tx, &op, key, &request).await? {
            return Ok(t);
        }
        let t = task_tx(&mut tx, task).await?;
        catalog::ensure_revision(t.revision, cmd.revision)?;
        if t.status != TaskStatus::AwaitingAcceptance {
            return Err(CatalogError::InUse);
        }
        let row=sqlx::query("SELECT e.claim_token,s.id FROM executions e JOIN step_runs s ON s.execution_id=e.id WHERE e.id=? AND e.task_id=? AND e.status='AWAITING_ACCEPTANCE' AND e.goal_hash=? AND e.candidate_digest=? AND s.kind='verify_goal' AND s.status='RUNNING'")
            .bind(&cmd.execution_id).bind(task).bind(&cmd.goal_hash).bind(&cmd.candidate_digest).fetch_optional(&mut *tx).await?.ok_or(CatalogError::GoalStale)?;
        let claim: String = row.try_get("claim_token")?;
        let step: String = row.try_get("id")?;
        tx.commit().await?;
        let (manifest, _gate) = self
            .collect_with_authority(&cmd.execution_id, &claim, &step, ManifestAuthority::Idle)
            .await
            .map_err(stale)?;
        let digest = self
            .verified_candidate_digest(
                &cmd.execution_id,
                &claim,
                &step,
                &manifest,
                ManifestAuthority::Idle,
            )
            .await
            .map_err(stale)?;
        if digest != cmd.candidate_digest {
            return Err(CatalogError::GoalStale);
        }
        let gate = FinalGate {
            execution: &cmd.execution_id,
            claim: &claim,
            step: &step,
            workspace: &manifest.workspace_digest,
            digest: &digest,
        };
        let mut tx = self.begin().await?;
        if let Some(t) = catalog::replay(&mut tx, &op, key, &request).await? {
            return Ok(t);
        }
        let t = task_tx(&mut tx, task).await?;
        catalog::ensure_revision(t.revision, cmd.revision)?;
        let a = gate.bound(&mut tx, ManifestAuthority::Idle).await?;
        if a.task_id != task || a.goal_hash != cmd.goal_hash || !needs_operator(&a) {
            return Err(CatalogError::GoalStale);
        }
        let gid: String = sqlx::query_scalar("SELECT goal_id FROM executions WHERE id=?")
            .bind(&cmd.execution_id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        let id = catalog::id();
        let artifact = catalog::id();
        let evidence = catalog::id();
        let name = format!("{artifact}.json");
        let decision = if cmd.decision == AcceptanceDecision::Accept {
            "accept"
        } else {
            "reject"
        };
        let criteria = pending(&a);
        let payload = json!({"acceptanceId":id,"decision":decision,"goalHash":cmd.goal_hash,"candidateDigest":digest,"criterionIds":criteria,"reason":cmd.reason});
        let bytes = serde_json::to_vec(&payload)?;
        let sha = text_hash(&bytes);
        let len = bytes.len();
        let db = self.clone();
        let eid = cmd.execution_id.clone();
        let file = name.clone();
        tokio::task::spawn_blocking(move || candidate::write_artifact(&db, &eid, &file, &bytes))
            .await
            .map_err(|_| CatalogError::RuntimeUnavailable)?
            .map_err(stale)?;
        let mut tx = self.begin().await?;
        let fresh = gate.bound(&mut tx, ManifestAuthority::Idle).await?;
        let t = task_tx(&mut tx, task).await?;
        catalog::ensure_revision(t.revision, cmd.revision)?;
        if fresh.goal_hash != a.goal_hash {
            return Err(CatalogError::GoalStale);
        }
        let now = catalog::now();
        sqlx::query("INSERT INTO manual_acceptances(id,execution_id,goal_hash,evidence_digest,decision,reason,actor,created_at) VALUES(?,?,?,?,?,?,'operator',?)")
            .bind(&id).bind(&cmd.execution_id).bind(&cmd.goal_hash).bind(&digest).bind(decision).bind(&cmd.reason).bind(&now).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO artifacts(id,execution_id,relative_path,sha256,byte_size,media_type,created_at) VALUES(?,?,?,?,?,'application/json',?)")
            .bind(&artifact).bind(&cmd.execution_id).bind(format!("{}/{name}",cmd.execution_id)).bind(&sha).bind(len as i64).bind(&now).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO evidence(id,execution_id,step_run_id,goal_id,goal_hash,workspace_digest,artifact_id,type,result,source,metadata_json,created_at) VALUES(?,?,?,?,?,?,?,'manual',?,'operator',?,?)")
            .bind(&evidence).bind(&cmd.execution_id).bind(&step).bind(&gid).bind(&cmd.goal_hash).bind(&manifest.workspace_digest).bind(&artifact).bind(if decision=="accept"{"pass"}else{"fail"}).bind(payload.to_string()).bind(&now).execute(&mut *tx).await?;
        for criterion in criteria {
            sqlx::query(
                "INSERT INTO criterion_evidence(goal_id,criterion_id,evidence_id) VALUES(?,?,?)",
            )
            .bind(&gid)
            .bind(criterion)
            .bind(&evidence)
            .execute(&mut *tx)
            .await?;
        }
        if decision == "accept" {
            gate.complete(&mut tx, &fresh).await?;
        } else {
            let rev: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
                .bind(&cmd.execution_id)
                .fetch_one(&mut *tx)
                .await?;
            sqlx::query("UPDATE step_runs SET status='BLOCKED',failure_reason='OPERATOR_REJECTED',finished_at=? WHERE id=? AND status='RUNNING'").bind(&now).bind(&step).execute(&mut *tx).await?;
            sqlx::query("UPDATE executions SET status='BLOCKED',failure_reason='OPERATOR_REJECTED',candidate_digest=NULL,revision=revision+1,updated_at=? WHERE id=? AND status='AWAITING_ACCEPTANCE'").bind(&now).bind(&cmd.execution_id).execute(&mut *tx).await?;
            sqlx::query("UPDATE tasks SET status='BLOCKED',revision=revision+1,updated_at=? WHERE id=? AND status='AWAITING_ACCEPTANCE'").bind(&now).bind(task).execute(&mut *tx).await?;
            execution_record(
                &mut tx,
                task,
                &cmd.execution_id,
                rev + 1,
                "execution.rejected",
                json!({"acceptanceId":id,"candidateDigest":digest,"locksRetained":true}),
            )
            .await?;
        }
        let updated = task_tx(&mut tx, task).await?;
        task_record(&mut tx,task,"task.acceptance_decided",updated.revision,AuditActor::Operator,json!({"acceptanceId":id,"executionId":cmd.execution_id,"candidateDigest":digest,"decision":decision})).await?;
        catalog::save_replay_status(&mut tx, &op, key, &request, 200, &updated).await?;
        tx.commit().await?;
        Ok(updated)
    }
}
