//! Trusted durable workflow dispatcher. Model output never completes a task.
use crate::{
    Database,
    catalog::{self, CatalogError},
    scheduler::{Claim, execution_record},
    step_runtime::AgentStepResult,
    workflow::StepAdvance,
    workspace::ProvisionOutcome,
};
use atm_application::definitions::{OnFail, StepKind};
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
use std::time::Duration;
use tokio::{
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::Instant,
};

type Result<T> = std::result::Result<T, CatalogError>;
struct AbortOnDrop(tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionOutcome {
    Stopped,
    Failed,
    Blocked,
    Interrupted,
    AwaitingAcceptance,
    Completed,
}
enum RepairAdvance {
    NotEligible,
    Repaired,
    Ended(ExecutionOutcome),
}
impl ExecutionOutcome {
    fn status(self) -> &'static str {
        match self {
            Self::Stopped => "STOPPED",
            Self::Failed => "FAILED",
            Self::Blocked => "BLOCKED",
            Self::Interrupted => "INTERRUPTED",
            Self::AwaitingAcceptance => "AWAITING_ACCEPTANCE",
            Self::Completed => "COMPLETED",
        }
    }
}
async fn unsafe_workers(tx: &mut Transaction<'_, Sqlite>, execution: &str) -> Result<bool> {
    let uncertain:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=? AND ((s.runtime_kind='pi' AND (s.status='RUNNING' OR s.stopped_confirmed=0)) OR (s.kind='check' AND s.session_id IS NOT NULL AND s.status='RUNNING'))) OR EXISTS(SELECT 1 FROM sandbox_jobs j WHERE j.execution_id=? AND (j.stopped_confirmed=0 OR j.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))")
        .bind(execution).bind(execution).fetch_one(&mut **tx).await?;
    Ok(uncertain != 0)
}
/// Used only by a trusted worker after its awaited runtime has returned, or for
/// an already stopped idle execution. This cannot clear an unknown writer.
async fn settle(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    desired: ExecutionOutcome,
    reason: &str,
) -> Result<ExecutionOutcome> {
    let row=sqlx::query("SELECT task_id,status,revision,provisioning_token,provisioned_at FROM executions WHERE id=? AND claim_token=?")
        .bind(execution).bind(claim).fetch_optional(&mut **tx).await?.ok_or(CatalogError::InUse)?;
    let task: String = row.try_get("task_id")?;
    let status: String = row.try_get("status")?;
    let rev: i64 = row.try_get("revision")?;
    if status == "INTERRUPTED" {
        return Ok(ExecutionOutcome::Interrupted);
    }
    if status == "STOPPED" {
        return Ok(ExecutionOutcome::Stopped);
    }
    if status == "FAILED" {
        return Ok(ExecutionOutcome::Failed);
    }
    if !matches!(
        status.as_str(),
        "PREPARING"
            | "RUNNING"
            | "VERIFYING"
            | "FIXING"
            | "STOPPING"
            | "BLOCKED"
            | "AWAITING_ACCEPTANCE"
    ) {
        return Err(CatalogError::InUse);
    }
    let uncertain = unsafe_workers(tx, execution).await?
        || (row
            .try_get::<Option<String>, _>("provisioning_token")?
            .is_some()
            && row
                .try_get::<Option<String>, _>("provisioned_at")?
                .is_none());
    let outcome = if uncertain || desired == ExecutionOutcome::Interrupted {
        ExecutionOutcome::Interrupted
    } else if status == "STOPPING" {
        ExecutionOutcome::Stopped
    } else {
        desired
    };
    let now = catalog::now();
    let confirmed = outcome != ExecutionOutcome::Interrupted;
    if confirmed {
        // Only unreserved attempts can still be RUNNING after the worker returns.
        // Their runtime never started. No persisted actual result is rewritten.
        let terminal = match outcome {
            ExecutionOutcome::Blocked => "BLOCKED",
            ExecutionOutcome::Failed if reason == "REPAIR_BUDGET_EXHAUSTED" => "FAILED",
            _ => "CANCELLED",
        };
        sqlx::query("UPDATE step_runs SET status=?,failure_reason=?,finished_at=? WHERE execution_id=? AND status='RUNNING' AND runtime_kind='none' AND session_id IS NULL AND launch_intent=0")
            .bind(terminal).bind(reason).bind(&now).bind(execution).execute(&mut **tx).await?;
        if outcome != ExecutionOutcome::Blocked {
            sqlx::query("UPDATE step_runs SET status='CANCELLED',failure_reason=?,finished_at=? WHERE execution_id=? AND status='PENDING'").bind(reason).bind(&now).bind(execution).execute(&mut **tx).await?;
            let expected: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM execution_repositories WHERE execution_id=?",
            )
            .bind(execution)
            .fetch_one(&mut **tx)
            .await?;
            let deleted =
                sqlx::query("DELETE FROM repo_locks WHERE execution_id=? AND claim_token=?")
                    .bind(execution)
                    .bind(claim)
                    .execute(&mut **tx)
                    .await?
                    .rows_affected();
            if expected <= 0 || deleted != expected as u64 {
                return Err(CatalogError::InUse);
            }
        }
    }
    let reason = if uncertain {
        "EXECUTION_STOP_UNCONFIRMED"
    } else {
        reason
    };
    let terminal = outcome.status();
    let n=sqlx::query("UPDATE executions SET status=?,failure_reason=?,stopped_confirmed=?,revision=revision+1,updated_at=?,finished_at=?,pending_repair_json=NULL WHERE id=? AND claim_token=?")
        .bind(terminal).bind(reason).bind(confirmed).bind(&now).bind(matches!(outcome,ExecutionOutcome::Stopped|ExecutionOutcome::Failed).then_some(&now)).bind(execution).bind(claim).execute(&mut **tx).await?.rows_affected();
    if n != 1 {
        return Err(CatalogError::InUse);
    }
    sqlx::query("UPDATE tasks SET status=?,revision=revision+1,updated_at=? WHERE id=?")
        .bind(terminal)
        .bind(&now)
        .bind(&task)
        .execute(&mut **tx)
        .await?;
    execution_record(tx,&task,execution,rev+1,"execution.settled",json!({"status":terminal,"reason":reason,"stoppedConfirmed":confirmed,"locksRetained":matches!(outcome,ExecutionOutcome::Blocked|ExecutionOutcome::Interrupted)})).await?;
    Ok(outcome)
}
/// Gate must be held before this transaction. Operator or exact worker only.
pub(crate) async fn request_stop_tx(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    reason: &str,
) -> Result<()> {
    let row=sqlx::query("SELECT task_id,status,revision,stopped_confirmed FROM executions WHERE id=? AND claim_token=?").bind(execution).bind(claim).fetch_optional(&mut **tx).await?.ok_or(CatalogError::InUse)?;
    let status: String = row.try_get("status")?;
    if status == "STOPPING" {
        return Ok(());
    }
    if !matches!(
        status.as_str(),
        "PREPARING" | "RUNNING" | "VERIFYING" | "FIXING" | "BLOCKED" | "AWAITING_ACCEPTANCE"
    ) {
        return Err(CatalogError::InUse);
    }
    let task: String = row.try_get("task_id")?;
    let rev: i64 = row.try_get("revision")?;
    let idle = matches!(status.as_str(), "BLOCKED" | "AWAITING_ACCEPTANCE")
        && row.try_get::<i64, _>("stopped_confirmed")? == 1;
    let now = catalog::now();
    sqlx::query("UPDATE executions SET status='STOPPING',revision=revision+1,updated_at=? WHERE id=? AND claim_token=?").bind(&now).bind(execution).bind(claim).execute(&mut **tx).await?;
    sqlx::query("UPDATE tasks SET status='STOPPING',revision=revision+1,updated_at=? WHERE id=?")
        .bind(&now)
        .bind(&task)
        .execute(&mut **tx)
        .await?;
    execution_record(
        tx,
        &task,
        execution,
        rev + 1,
        "execution.stop_requested",
        json!({"reason":reason}),
    )
    .await?;
    if idle {
        settle(tx, execution, claim, ExecutionOutcome::Stopped, reason).await?;
    }
    Ok(())
}
impl Database {
    pub async fn claim_ready_work(&self, now: DateTime<Utc>) -> Result<Option<Claim>> {
        let pending:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM queue_entries q JOIN tasks t ON t.id=q.task_id WHERE q.enabled=1 AND t.status='QUEUED')").fetch_one(self.pool()).await?;
        if pending == 0 || !self.dispatch_capacity_available().await? {
            return Ok(None);
        }
        let reason = if self.pi_runtime.get().is_none() {
            Some("RUNTIME_UNAVAILABLE")
        } else if !self.docker_ready().await {
            Some("SANDBOX_UNAVAILABLE")
        } else {
            None
        };
        // Missing global runtime keeps queued intent visible, without acquiring
        // locks or starting any process. Retry preflight when setup changes.
        sqlx::query("UPDATE queue_entries SET blocked_reason=? WHERE enabled=1 AND task_id IN (SELECT id FROM tasks WHERE status='QUEUED') AND blocked_reason IS NOT ?")
            .bind(reason).bind(reason).execute(self.pool()).await?;
        if reason.is_some() {
            return Ok(None);
        }
        self.claim_next_production(now).await
    }
    async fn exact_status(&self, c: &Claim) -> Result<String> {
        Ok(
            sqlx::query_scalar("SELECT status FROM executions WHERE id=? AND claim_token=?")
                .bind(&c.id)
                .bind(&c.claim_token)
                .fetch_one(self.pool())
                .await?,
        )
    }
    async fn settle_claim(
        &self,
        c: &Claim,
        outcome: ExecutionOutcome,
        reason: &str,
    ) -> Result<ExecutionOutcome> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let result = settle(&mut tx, &c.id, &c.claim_token, outcome, reason).await?;
        tx.commit().await?;
        Ok(result)
    }
    async fn system_stop(&self, execution: &str, claim: &str, reason: &str) -> Result<()> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let active:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM executions WHERE id=? AND claim_token=? AND status IN ('PREPARING','RUNNING','VERIFYING','FIXING','STOPPING'))")
            .bind(execution).bind(claim).fetch_one(&mut *tx).await?;
        if active == 0 {
            tx.commit().await?;
            return Ok(());
        }
        request_stop_tx(&mut tx, execution, claim, reason).await?;
        tx.commit().await?;
        Ok(())
    }
    /// Exact internal worker; the public task API never invokes this directly.
    pub async fn execute_claim(&self, c: Claim) -> Result<ExecutionOutcome> {
        let (_tx, rx) = watch::channel(false);
        self.execute_claim_until(c, rx).await
    }
    async fn execute_claim_until(
        &self,
        c: Claim,
        stop: watch::Receiver<bool>,
    ) -> Result<ExecutionOutcome> {
        {
            let mut tx = self.begin().await?;
            let n=sqlx::query("UPDATE executions SET coordinator_token=? WHERE id=? AND claim_token=? AND coordinator_token IS NULL AND status IN ('PREPARING','STOPPING')")
                .bind(catalog::id()).bind(&c.id).bind(&c.claim_token).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
            tx.commit().await?;
        }
        if *stop.borrow() {
            let _ = self
                .system_stop(&c.id, &c.claim_token, "SERVER_SHUTDOWN")
                .await;
            return self
                .settle_claim(&c, ExecutionOutcome::Stopped, "SERVER_SHUTDOWN")
                .await;
        }
        let timeout = self.general_settings().await?.settings.run_timeout_seconds;
        let deadline = Instant::now() + Duration::from_secs(timeout as u64);
        let db = self.clone();
        let (id, token) = (c.id.clone(), c.claim_token.clone());
        let monitor = tokio::spawn(async move {
            loop {
                if *stop.borrow() || Instant::now() >= deadline {
                    let reason = if *stop.borrow() {
                        "SERVER_SHUTDOWN"
                    } else {
                        "RUN_TIMEOUT"
                    };
                    let _ = db.system_stop(&id, &token, reason).await;
                    return;
                }
                if !db
                    .heartbeat_claim(&id, &token, Utc::now())
                    .await
                    .unwrap_or(false)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        let _abort = AbortOnDrop(monitor.abort_handle());
        let result = self.drive_claim(&c).await;
        monitor.abort();
        let _ = monitor.await;
        let outcome = match result {
            Ok(r) => Ok(r),
            Err(_) => {
                self.settle_claim(&c, ExecutionOutcome::Interrupted, "COORDINATOR_ERROR")
                    .await
            }
        };
        self.release_coordinator_if_idle(&c.id, &c.claim_token)
            .await?;
        outcome
    }
    async fn try_corrective_repair(&self, c: &Claim, failed: &str) -> Result<RepairAdvance> {
        let repair = match self
            .begin_corrective_repair(&c.id, &c.claim_token, failed)
            .await
        {
            Ok(crate::repair::CorrectiveRepair::Started(id)) => id,
            Ok(crate::repair::CorrectiveRepair::NotEligible) => {
                return Ok(RepairAdvance::NotEligible);
            }
            Ok(crate::repair::CorrectiveRepair::Exhausted) => {
                return Ok(RepairAdvance::Ended(
                    self.settle_claim(c, ExecutionOutcome::Failed, "REPAIR_BUDGET_EXHAUSTED")
                        .await?,
                ));
            }
            Err(_) if self.exact_status(c).await? == "STOPPING" => {
                return Ok(RepairAdvance::Ended(
                    self.settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                        .await?,
                ));
            }
            Err(e) => return Err(e),
        };
        let result = self.run_agent_step(&c.id, &c.claim_token, &repair).await;
        match result {
            Ok(AgentStepResult::Passed) => {
                match self
                    .finish_corrective_repair(&c.id, &c.claim_token, &repair)
                    .await
                {
                    Ok(()) => Ok(RepairAdvance::Repaired),
                    Err(_) if self.exact_status(c).await? == "STOPPING" => {
                        Ok(RepairAdvance::Ended(
                            self.settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                                .await?,
                        ))
                    }
                    Err(e) => Err(e),
                }
            }
            Ok(AgentStepResult::Interrupted) => {
                Ok(RepairAdvance::Ended(ExecutionOutcome::Interrupted))
            }
            Ok(AgentStepResult::Cancelled) => Ok(RepairAdvance::Ended(
                self.settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                    .await?,
            )),
            Ok(AgentStepResult::Failed | AgentStepResult::Blocked) => Ok(RepairAdvance::Ended(
                self.settle_claim(c, ExecutionOutcome::Blocked, "REPAIR_FAILED")
                    .await?,
            )),
            Err(_) if self.exact_status(c).await? == "STOPPING" => Ok(RepairAdvance::Ended(
                self.settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                    .await?,
            )),
            Err(e) => Err(e),
        }
    }
    async fn drive_claim(&self, c: &Claim) -> Result<ExecutionOutcome> {
        if self.exact_status(c).await? == "STOPPING" {
            return self
                .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                .await;
        }
        match self.provision_claim(&c.id, &c.claim_token).await {
            Ok(ProvisionOutcome::Ready) => {}
            Ok(ProvisionOutcome::Failed) => return Ok(ExecutionOutcome::Failed),
            Ok(ProvisionOutcome::Interrupted) => return Ok(ExecutionOutcome::Interrupted),
            Err(_) => {
                if self.exact_status(c).await? == "STOPPING" {
                    return self
                        .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                        .await;
                }
                return self
                    .settle_claim(c, ExecutionOutcome::Interrupted, "PROVISIONING_UNCONFIRMED")
                    .await;
            }
        }
        if self.exact_status(c).await? == "STOPPING" {
            return self
                .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                .await;
        }
        if self
            .initialize_workflow(&c.id, &c.claim_token)
            .await
            .is_err()
        {
            if self.exact_status(c).await? == "STOPPING" {
                return self
                    .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                    .await;
            }
            return self
                .settle_claim(
                    c,
                    ExecutionOutcome::Interrupted,
                    "WORKFLOW_INITIALIZE_FAILED",
                )
                .await;
        }
        self.drive_workflow_rounds(c).await
    }
    async fn drive_workflow_rounds(&self, c: &Claim) -> Result<ExecutionOutcome> {
        loop {
            if self.exact_status(c).await? == "STOPPING" {
                return self
                    .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                    .await;
            }
            let next = match self.advance_workflow(&c.id, &c.claim_token).await {
                Ok(next) => next,
                Err(_) if self.exact_status(c).await? == "STOPPING" => {
                    return self
                        .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                        .await;
                }
                Err(e) => return Err(e),
            };
            let started = match next {
                StepAdvance::Started(step) => step,
                StepAdvance::Wait(delay) => {
                    tokio::time::sleep(delay).await;
                    continue;
                }
                StepAdvance::Blocked => {
                    return self
                        .settle_claim(c, ExecutionOutcome::Blocked, "WORKFLOW_DEPENDENCY_FAILED")
                        .await;
                }
                StepAdvance::Busy => {
                    return self
                        .settle_claim(c, ExecutionOutcome::Interrupted, "UNEXPECTED_ACTIVE_STEP")
                        .await;
                }
            };
            // Stop may race between start and reserve. No runtime was launched
            // if exact session remains unreserved; settle checks this durably.
            if self.exact_status(c).await? == "STOPPING" {
                return self
                    .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                    .await;
            }
            let result = match started.step.kind {
                StepKind::Agent => {
                    self.run_agent_step(&c.id, &c.claim_token, &started.id)
                        .await
                }
                StepKind::Check => {
                    self.run_check_step(&c.id, &c.claim_token, &started.id)
                        .await
                }
                StepKind::VerifyGoal => {
                    let reason = match self
                        .run_candidate_checks(
                            &c.id,
                            &c.claim_token,
                            &started.id,
                            started.step.timeout_seconds as u64,
                        )
                        .await
                    {
                        Ok(true) => match self
                            .publish_verified_candidate(&c.id, &c.claim_token, &started.id)
                            .await
                        {
                            Ok(outcome) => return Ok(outcome),
                            Err(_) => "CANDIDATE_EVIDENCE_UNAVAILABLE",
                        },
                        Ok(false) => {
                            if started.step.on_fail == OnFail::Fix {
                                match self.try_corrective_repair(c, &started.id).await? {
                                    RepairAdvance::Repaired => continue,
                                    RepairAdvance::Ended(outcome) => return Ok(outcome),
                                    RepairAdvance::NotEligible => {}
                                }
                            }
                            "FINAL_CHECK_FAILED"
                        }
                        Err(_) => "CANDIDATE_EVIDENCE_UNAVAILABLE",
                    };
                    return self
                        .settle_claim(c, ExecutionOutcome::Blocked, reason)
                        .await;
                }
            };
            let outcome = match result {
                Ok(r) => r,
                Err(_) if self.exact_status(c).await? == "STOPPING" => {
                    return self
                        .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                        .await;
                }
                Err(e) => return Err(e),
            };
            match outcome {
                AgentStepResult::Passed => continue,
                AgentStepResult::Interrupted => return Ok(ExecutionOutcome::Interrupted),
                AgentStepResult::Cancelled => {
                    return self
                        .settle_claim(c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                        .await;
                }
                AgentStepResult::Failed | AgentStepResult::Blocked => {
                    if !started.step.required && started.step.on_fail == OnFail::Fail {
                        continue;
                    }
                    if started.step.on_fail == OnFail::Fix {
                        match self.try_corrective_repair(c, &started.id).await? {
                            RepairAdvance::Repaired => continue,
                            RepairAdvance::Ended(outcome) => return Ok(outcome),
                            RepairAdvance::NotEligible => {}
                        }
                    }
                    if started.step.on_fail == OnFail::Retry {
                        match self
                            .queue_proven_transient_retry(&c.id, &c.claim_token, &started.id)
                            .await
                        {
                            Ok(true) => continue,
                            Ok(false) => {}
                            Err(_) if self.exact_status(c).await? == "STOPPING" => {
                                return self
                                    .settle_claim(
                                        c,
                                        ExecutionOutcome::Stopped,
                                        "OPERATOR_CANCELLED",
                                    )
                                    .await;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    let (end, reason) = match started.step.on_fail {
                        OnFail::Fail if outcome == AgentStepResult::Failed => {
                            (ExecutionOutcome::Failed, "REQUIRED_STEP_FAILED")
                        }
                        OnFail::Retry => {
                            (ExecutionOutcome::Blocked, "RETRY_CLASSIFICATION_REQUIRED")
                        }
                        OnFail::Fix => (ExecutionOutcome::Blocked, "REPAIR_EVIDENCE_REQUIRED"),
                        _ => (ExecutionOutcome::Blocked, "REQUIRED_STEP_BLOCKED"),
                    };
                    return self.settle_claim(c, end, reason).await;
                }
            }
        }
    }
    async fn execute_resumed_repair(
        &self,
        c: Claim,
        step: String,
        stop: watch::Receiver<bool>,
    ) -> Result<ExecutionOutcome> {
        // Conservatively bound resumed time by elapsed run age. Never reset the run timeout.
        let limit = self.general_settings().await?.settings.run_timeout_seconds;
        let elapsed:i64=sqlx::query_scalar("SELECT CAST(MAX(0,(julianday('now')-julianday(created_at))*86400) AS INTEGER) FROM executions WHERE id=?").bind(&c.id).fetch_one(self.pool()).await?;
        if *stop.borrow() || elapsed >= limit {
            self.system_stop(&c.id, &c.claim_token, "REPAIR_RUN_TIMEOUT_OR_SHUTDOWN")
                .await?;
            return self
                .settle_claim(
                    &c,
                    ExecutionOutcome::Stopped,
                    "REPAIR_RUN_TIMEOUT_OR_SHUTDOWN",
                )
                .await;
        }
        let deadline = Instant::now() + Duration::from_secs((limit - elapsed) as u64);
        let db = self.clone();
        let (id, token) = (c.id.clone(), c.claim_token.clone());
        let monitor = tokio::spawn(async move {
            loop {
                if *stop.borrow() || Instant::now() >= deadline {
                    let _ = db.system_stop(&id, &token, "RUN_TIMEOUT_OR_SHUTDOWN").await;
                    return;
                }
                if !db
                    .heartbeat_claim(&id, &token, Utc::now())
                    .await
                    .unwrap_or(false)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        let _abort = AbortOnDrop(monitor.abort_handle());
        let result = async {
            match self.run_agent_step(&c.id, &c.claim_token, &step).await? {
                AgentStepResult::Passed => {
                    self.finish_corrective_repair(&c.id, &c.claim_token, &step)
                        .await?;
                    self.drive_workflow_rounds(&c).await
                }
                AgentStepResult::Interrupted => Ok(ExecutionOutcome::Interrupted),
                AgentStepResult::Cancelled => {
                    self.settle_claim(&c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                        .await
                }
                AgentStepResult::Failed | AgentStepResult::Blocked => {
                    self.settle_claim(&c, ExecutionOutcome::Blocked, "REPAIR_FAILED")
                        .await
                }
            }
        }
        .await;
        monitor.abort();
        let _ = monitor.await;
        let outcome = match result {
            Ok(v) => Ok(v),
            Err(_) if self.exact_status(&c).await? == "STOPPING" => {
                self.settle_claim(&c, ExecutionOutcome::Stopped, "OPERATOR_CANCELLED")
                    .await
            }
            Err(_) => {
                self.settle_claim(
                    &c,
                    ExecutionOutcome::Interrupted,
                    "REPAIR_COORDINATOR_ERROR",
                )
                .await
            }
        };
        self.release_coordinator_if_idle(&c.id, &c.claim_token)
            .await?;
        outcome
    }
    /// One process-local dispatcher; SQLite claims enforce durable capacity.
    pub fn start_coordinator(&self) -> (watch::Sender<bool>, JoinHandle<()>) {
        let (stop, mut rx) = watch::channel(false);
        let db = self.clone();
        let handle = tokio::spawn(async move {
            let mut workers = JoinSet::new();
            let mut last_retention: Option<Instant> = None;
            loop {
                while let Some(done) = workers.try_join_next() {
                    if !matches!(done, Ok(Ok(_))) {
                        eprintln!(
                            "Workflow worker ended without confirmed outcome; durable fences retained."
                        );
                    }
                }
                if *rx.borrow() {
                    break;
                }
                if last_retention.is_none_or(|t| t.elapsed() >= Duration::from_secs(86400)) {
                    last_retention = Some(Instant::now());
                    if db.prune_unreferenced_diagnostics(Utc::now()).await.is_err() {
                        eprintln!("Diagnostic retention unavailable; existing files retained.");
                    }
                }
                match db.claim_ready_repair().await {
                    Ok(Some((claim, step))) => {
                        let db = db.clone();
                        let worker_stop = rx.clone();
                        workers.spawn(async move {
                            db.execute_resumed_repair(claim, step, worker_stop).await
                        });
                        continue;
                    }
                    Ok(None) => {}
                    Err(_) => eprintln!("Repair dispatch unavailable; durable intent retained."),
                }
                match db.claim_ready_work(Utc::now()).await {
                    Ok(Some(claim)) => {
                        // A shutdown may arrive during the bounded readiness probe.
                        // The newly acquired claim must still be settled, not dropped.
                        let db = db.clone();
                        let worker_stop = rx.clone();
                        workers
                            .spawn(async move { db.execute_claim_until(claim, worker_stop).await });
                        continue;
                    }
                    Ok(None) => {}
                    Err(_) => eprintln!("Workflow dispatch unavailable; queued intent retained."),
                }
                tokio::select! {
                    _=rx.changed()=>{},
                    _=tokio::time::sleep(Duration::from_secs(1))=>{},
                }
            }
            while let Some(done) = workers.join_next().await {
                if !matches!(done, Ok(Ok(_))) {
                    eprintln!(
                        "Workflow worker ended without confirmed outcome; durable fences retained."
                    );
                }
            }
        });
        (stop, handle)
    }
}
