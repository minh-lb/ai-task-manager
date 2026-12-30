//! Trusted check-step and Tester execution, with no model-supplied command.
use crate::{
    Database,
    broker::{self, BrokerError},
    catalog::{self, CatalogError},
    docker_check::CheckResult,
    scheduler::execution_record,
    step_runtime::AgentStepResult,
};
use atm_application::definitions::StepKind;
use serde_json::json;
use sqlx::Row;
use std::time::Duration;
use tokio::{sync::watch, time::Instant};

impl Database {
    async fn check_step_active(&self, execution: &str, claim: &str, step: &str) -> bool {
        sqlx::query_scalar::<_,i64>("SELECT EXISTS(SELECT 1 FROM step_runs s JOIN executions e ON e.id=s.execution_id JOIN tasks t ON t.id=e.task_id WHERE s.id=? AND s.execution_id=? AND s.status='RUNNING' AND e.claim_token=? AND e.status IN ('RUNNING','FIXING','VERIFYING') AND e.stopped_confirmed=0 AND t.status=e.status AND t.current_goal_id=e.goal_id AND t.effective_goal_id=e.goal_id)")
            .bind(step).bind(execution).bind(claim).fetch_one(self.pool()).await.is_ok_and(|n|n==1)
    }
    /// Both the bridge and workflow coordinator must await the accepted
    /// operation. Cancellation is an intent; the real container worker drains.
    pub(crate) async fn supervise_approved_check(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
        check: &str,
        deadline: Instant,
        stop: Option<watch::Receiver<bool>>,
    ) -> Result<CheckResult, BrokerError> {
        if Instant::now() >= deadline || stop.as_ref().is_some_and(|rx| *rx.borrow()) {
            return Err(BrokerError::ScopeDenied);
        }
        let prepared = self
            .prepare_approved_check(execution, claim, step, check)
            .await?;
        let job = prepared.id.clone();
        if Instant::now() >= deadline
            || stop.as_ref().is_some_and(|rx| *rx.borrow())
            || !self.check_step_active(execution, claim, step).await
        {
            self.request_cancel_sandbox_job(execution, claim, &job)
                .await?;
            return Err(BrokerError::ScopeDenied);
        }
        let db = self.clone();
        let (eid, token, sid, jid) = (
            execution.to_owned(),
            claim.to_owned(),
            step.to_owned(),
            job.clone(),
        );
        let monitor = tokio::spawn(async move {
            loop {
                if Instant::now() >= deadline
                    || stop.as_ref().is_some_and(|rx| *rx.borrow())
                    || !db.check_step_active(&eid, &token, &sid).await
                {
                    let _ = db.request_cancel_sandbox_job(&eid, &token, &jid).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        let result = self.run_prepared_check(prepared).await;
        monitor.abort();
        let _ = monitor.await;
        if result.is_err() {
            // SNAPSHOT_READY is known unstarted; request cancellation will
            // atomically settle it. CREATING/RUNNING remain uncertain until proof.
            let _ = self
                .request_cancel_sandbox_job(execution, claim, &job)
                .await;
        }
        result
    }
    /// A reserved workflow check step executes only the IDs sealed in its
    /// approved material, in their persisted order. No model or caller argv.
    pub async fn run_check_step(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
    ) -> Result<AgentStepResult, CatalogError> {
        let (ids, session, timeout) = {
            let _gate = self.exclusive_tool_gate().await;
            let mut tx = self.begin().await?;
            let auth = broker::authorize_execution(&mut tx, execution, claim)
                .await
                .map_err(|_| CatalogError::GoalStale)?;
            let step_id: String=sqlx::query_scalar("SELECT step_id FROM step_runs WHERE id=? AND execution_id=? AND kind='check' AND status='RUNNING' AND session_id IS NULL")
                .bind(step).bind(execution).fetch_optional(&mut *tx).await?.ok_or(CatalogError::InUse)?;
            let approved = auth
                .envelope
                .execution
                .steps
                .iter()
                .find(|s| s.id == step_id && s.kind == StepKind::Check)
                .ok_or(CatalogError::GoalStale)?;
            if approved.check_ids.is_empty() || !(1..=7200).contains(&approved.timeout_seconds) {
                return Err(CatalogError::Invalid);
            }
            let session = catalog::id();
            let n=sqlx::query("UPDATE step_runs SET session_id=? WHERE id=? AND execution_id=? AND kind='check' AND status='RUNNING' AND session_id IS NULL")
                .bind(&session).bind(step).bind(execution).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
            let out = (
                approved.check_ids.clone(),
                session,
                approved.timeout_seconds as u64,
            );
            tx.commit().await?;
            out
        };
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let mut success = true;
        let mut jobs = Vec::new();
        for id in &ids {
            match self
                .supervise_approved_check(execution, claim, step, id, deadline, None)
                .await
            {
                Ok(result) => {
                    if !result.passed || !result.stopped_confirmed || result.truncated {
                        success = false;
                    }
                    jobs.push(result.job_id);
                }
                Err(_) => success = false,
            }
            if !success {
                break;
            }
        }
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let row=sqlx::query("SELECT e.task_id,e.status,e.revision FROM executions e JOIN step_runs s ON s.execution_id=e.id WHERE e.id=? AND e.claim_token=? AND s.id=? AND s.session_id=? AND s.status='RUNNING' AND s.kind='check' AND e.status IN ('RUNNING','FIXING','STOPPING','INTERRUPTED')")
            .bind(execution).bind(claim).bind(step).bind(&session).fetch_optional(&mut *tx).await?.ok_or(CatalogError::InUse)?;
        let task: String = row.try_get("task_id")?;
        let status: String = row.try_get("status")?;
        let rev: i64 = row.try_get("revision")?;
        let unknown:i64=sqlx::query_scalar("SELECT count(*) FROM sandbox_jobs WHERE execution_id=? AND step_run_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))").bind(execution).bind(step).fetch_one(&mut *tx).await?;
        let now = catalog::now();
        if unknown > 0 || status == "INTERRUPTED" {
            if status != "INTERRUPTED" {
                sqlx::query("UPDATE executions SET status='INTERRUPTED',failure_reason='CHECK_STOP_UNCONFIRMED',revision=revision+1,updated_at=? WHERE id=? AND claim_token=?").bind(&now).bind(execution).bind(claim).execute(&mut *tx).await?;
                sqlx::query("UPDATE tasks SET status='INTERRUPTED',revision=revision+1,updated_at=? WHERE id=?").bind(&now).bind(&task).execute(&mut *tx).await?;
                execution_record(&mut tx,&task,execution,rev+1,"execution.interrupted",json!({"reason":"CHECK_STOP_UNCONFIRMED","locksRetained":true,"stepRunId":step})).await?;
            }
            tx.commit().await?;
            return Ok(AgentStepResult::Interrupted);
        }
        // Re-read exact persisted jobs, not only the in-memory result.
        let mut verified = success && jobs.len() == ids.len();
        for (id, job) in ids.iter().zip(&jobs) {
            let n:i64=sqlx::query_scalar("SELECT count(*) FROM sandbox_jobs WHERE id=? AND execution_id=? AND claim_token=? AND step_run_id=? AND check_id=? AND status='FINISHED' AND stopped_confirmed=1 AND exit_code=0 AND truncated=0 AND stdout_hash IS NOT NULL AND stderr_hash IS NOT NULL AND error_code IS NULL")
                .bind(job).bind(execution).bind(claim).bind(step).bind(id).fetch_one(&mut *tx).await?;
            verified &= n == 1;
        }
        let (result, step_status, reason) = if status == "STOPPING" {
            (
                AgentStepResult::Cancelled,
                "CANCELLED",
                Some("CHECK_CANCELLED"),
            )
        } else if verified {
            (AgentStepResult::Passed, "PASSED", None)
        } else {
            (AgentStepResult::Failed, "FAILED", Some("CHECK_FAILED"))
        };
        let n=sqlx::query("UPDATE step_runs SET status=?,failure_reason=?,finished_at=?,stopped_confirmed=1 WHERE id=? AND execution_id=? AND session_id=? AND status='RUNNING' AND kind='check'")
            .bind(step_status).bind(reason).bind(&now).bind(step).bind(execution).bind(&session).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        sqlx::query(
            "UPDATE executions SET revision=revision+1,updated_at=? WHERE id=? AND claim_token=?",
        )
        .bind(&now)
        .bind(execution)
        .bind(claim)
        .execute(&mut *tx)
        .await?;
        execution_record(&mut tx,&task,execution,rev+1,"execution.step_finished",json!({"stepRunId":step,"status":step_status,"reason":reason,"sandboxJobIds":jobs,"stoppedConfirmed":true})).await?;
        tx.commit().await?;
        Ok(result)
    }
}
