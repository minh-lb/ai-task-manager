//! Same-run repair driven only by exact stopped, correctable failure evidence.
use crate::{
    Database,
    broker::authorize_execution,
    catalog::{self, CatalogError},
    scheduler::execution_record,
};
use atm_application::{
    definitions::{DEVELOPER_POLICY, OnFail, StepKind},
    goals::MaterialStep,
};
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
type Result<T> = std::result::Result<T, CatalogError>;
pub(crate) const REPAIR_STEP_ID: &str = "@atm-repair";

#[derive(Debug, PartialEq, Eq)]
pub enum CorrectiveRepair {
    NotEligible,
    Exhausted,
    Started(String),
}

/// Synthetic step is never accepted from a workflow definition. It is bound to
/// the designated immutable Developer version, a durable round and an intent.
pub(crate) async fn approved_repair_step(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    step: &str,
    material: &atm_application::goals::MaterialExecution,
) -> Result<MaterialStep> {
    let agent = material
        .repair_agent_version_id
        .as_ref()
        .ok_or(CatalogError::Invalid)?;
    let version = material
        .agents
        .iter()
        .find(|a| &a.agent_version_id == agent && a.tool_policy_id == DEVELOPER_POLICY)
        .ok_or(CatalogError::Invalid)?;
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM executions e JOIN step_runs s ON s.execution_id=e.id WHERE e.id=? AND e.claim_token=? AND e.status='FIXING' AND e.stopped_confirmed=0 AND e.pending_repair_json IS NOT NULL AND e.fix_rounds BETWEEN 1 AND ? AND s.id=? AND s.step_id=? AND s.kind='repair' AND s.status='RUNNING' AND s.fix_round=e.fix_rounds AND s.attempt=1 AND s.agent_version_id=?")
        .bind(execution).bind(claim).bind(material.retry_policy.max_fix_rounds).bind(step).bind(REPAIR_STEP_ID).bind(agent).fetch_one(&mut **tx).await?;
    if n != 1 {
        return Err(CatalogError::GoalStale);
    }
    Ok(MaterialStep {
        id: REPAIR_STEP_ID.into(),
        kind: StepKind::Agent,
        agent_version_id: Some(agent.clone()),
        check_ids: vec![],
        depends_on: vec![],
        required: true,
        timeout_seconds: version.timeout_seconds,
        on_fail: OnFail::Fail,
    })
}
impl Database {
    /// Distinguish an exhausted policy from non-correctable or uncertain failures.
    /// Never retries a provider failure merely because its error is unknown.
    pub async fn begin_corrective_repair(
        &self,
        execution: &str,
        claim: &str,
        failed: &str,
    ) -> Result<CorrectiveRepair> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let auth = authorize_execution(&mut tx, execution, claim)
            .await
            .map_err(|_| CatalogError::GoalStale)?;
        let material = &auth.envelope.execution;
        let Some(agent) = material.repair_agent_version_id.as_ref() else {
            return Ok(CorrectiveRepair::NotEligible);
        };
        if !material
            .agents
            .iter()
            .any(|a| &a.agent_version_id == agent && a.tool_policy_id == DEVELOPER_POLICY)
        {
            return Ok(CorrectiveRepair::NotEligible);
        }
        let row=sqlx::query("SELECT e.status AS execution_status,e.fix_rounds,e.revision,s.step_id,s.kind,s.status,s.failure_reason,s.fix_round,s.stopped_confirmed FROM executions e JOIN step_runs s ON s.execution_id=e.id WHERE e.id=? AND e.claim_token=? AND e.status IN ('RUNNING','VERIFYING') AND e.stopped_confirmed=0 AND e.pending_repair_json IS NULL AND s.id=?").bind(execution).bind(claim).bind(failed).fetch_optional(&mut *tx).await?.ok_or(CatalogError::InUse)?;
        let round: i64 = row.try_get("fix_rounds")?;
        let settings: atm_application::settings::GeneralSettings = serde_json::from_str(
            &sqlx::query_scalar::<_, String>("SELECT value_json FROM settings WHERE key='general'")
                .fetch_one(&mut *tx)
                .await?,
        )?;
        if row.try_get::<i64, _>("fix_round")? != round
            || row.try_get::<i64, _>("stopped_confirmed")? != 1
        {
            return Ok(CorrectiveRepair::NotEligible);
        }
        let step_id: String = row.try_get("step_id")?;
        let kind: String = row.try_get("kind")?;
        let status: String = row.try_get("status")?;
        let Some(policy) = material
            .steps
            .iter()
            .find(|s| s.id == step_id && s.on_fail == OnFail::Fix)
        else {
            return Ok(CorrectiveRepair::NotEligible);
        };
        let expected_kind = match policy.kind {
            StepKind::Agent => "agent",
            StepKind::Check => "check",
            StepKind::VerifyGoal => "verify_goal",
        };
        if kind != expected_kind {
            return Ok(CorrectiveRepair::NotEligible);
        }
        let other:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM step_runs WHERE execution_id=? AND id!=? AND (status='RUNNING' OR stopped_confirmed=0)) OR EXISTS(SELECT 1 FROM sandbox_jobs WHERE execution_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))").bind(execution).bind(failed).bind(execution).fetch_one(&mut *tx).await?;
        if other != 0 {
            return Ok(CorrectiveRepair::NotEligible);
        }
        let check_ids: Vec<String> = if (kind == "check" && status == "FAILED")
            || (kind == "verify_goal" && status == "RUNNING")
        {
            sqlx::query_scalar("SELECT DISTINCT check_id FROM sandbox_jobs WHERE execution_id=? AND claim_token=? AND step_run_id=? AND status='FINISHED' AND stopped_confirmed=1 AND exit_code IS NOT NULL AND exit_code!=0 AND truncated=0 AND error_code IS NULL AND stdout_hash IS NOT NULL AND stderr_hash IS NOT NULL ORDER BY check_id").bind(execution).bind(claim).bind(failed).fetch_all(&mut *tx).await?
        } else {
            vec![]
        };
        let review=kind=="agent"&&status=="BLOCKED"&&row.try_get::<Option<String>,_>("failure_reason")?.as_deref()==Some("REVIEW_MATERIAL_FINDINGS")&&sqlx::query_scalar::<_,i64>("SELECT count(*) FROM evidence WHERE execution_id=? AND step_run_id=? AND goal_hash=? AND type='review' AND source='structured_reviewer' AND result='fail'").bind(execution).bind(failed).bind(&auth.goal_hash).fetch_one(&mut *tx).await?>0;
        if check_ids.is_empty() && !review {
            return Ok(CorrectiveRepair::NotEligible);
        }
        // Only classify budget exhaustion after proving a correctable failure
        // and that every earlier worker/job is stopped. Unknown failures stay blocked.
        if round
            >= material
                .retry_policy
                .max_fix_rounds
                .min(settings.max_fix_rounds)
        {
            return Ok(CorrectiveRepair::Exhausted);
        }
        // Safe identifiers/codes only; no raw provider output or check log enters the prompt.
        let criterion_ids: Vec<_> = auth
            .envelope
            .goal
            .acceptance_criteria
            .iter()
            .filter(|c| review || c.check_ids.iter().any(|id| check_ids.contains(id)))
            .map(|c| c.id.clone())
            .collect();
        let evidence_rows=sqlx::query("SELECT id,artifact_id,type,metadata_json FROM evidence WHERE execution_id=? AND step_run_id=? AND goal_hash=? AND result='fail' AND type IN ('review','command') ORDER BY id").bind(execution).bind(failed).bind(&auth.goal_hash).fetch_all(&mut *tx).await?;
        let mut evidence = Vec::new();
        for r in evidence_rows {
            let kind: String = r.try_get("type")?;
            let metadata: serde_json::Value =
                serde_json::from_str(&r.try_get::<String, _>("metadata_json")?)?;
            let mut entry = json!({"id":r.try_get::<String,_>("id")?,"artifactId":r.try_get::<String,_>("artifact_id")?,"type":kind});
            if kind == "review" {
                entry["blockingFindings"] = metadata["blockingFindings"].clone();
            } else {
                entry["checkId"] = metadata["checkId"].clone();
                entry["exitCode"] = metadata["exitCode"].clone();
            }
            evidence.push(entry);
        }
        let failed_jobs=sqlx::query("SELECT id,check_id,exit_code FROM sandbox_jobs WHERE execution_id=? AND step_run_id=? AND status='FINISHED' AND stopped_confirmed=1 AND exit_code!=0 AND error_code IS NULL AND truncated=0 ORDER BY id").bind(execution).bind(failed).fetch_all(&mut *tx).await?;
        let failed_checks=failed_jobs.into_iter().map(|r|Ok(json!({"jobId":r.try_get::<String,_>("id")?,"checkId":r.try_get::<String,_>("check_id")?,"exitCode":r.try_get::<i32,_>("exit_code")?}))).collect::<std::result::Result<Vec<_>,sqlx::Error>>()?;
        let intent = json!({"failedStepId":step_id,"failedStepRunId":failed,"reason":if review{"REVIEW_MATERIAL_FINDINGS"}else{"CHECK_NONZERO_EXIT"},"checkIds":check_ids,"criterionIds":criterion_ids,"evidence":evidence,"failedChecks":failed_checks});
        if intent.to_string().len() > 128 * 1024 {
            return Ok(CorrectiveRepair::NotEligible);
        }

        let now = catalog::now();
        let rev: i64 = row.try_get("revision")?;
        let repair = catalog::id();
        if status == "RUNNING" {
            let n=sqlx::query("UPDATE step_runs SET status='BLOCKED',failure_reason='FINAL_CHECK_FAILED',finished_at=? WHERE id=? AND execution_id=? AND kind='verify_goal' AND status='RUNNING' AND stopped_confirmed=1").bind(&now).bind(failed).bind(execution).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
        }
        sqlx::query("UPDATE step_runs SET status='CANCELLED',failure_reason='SUPERSEDED_BY_REPAIR',finished_at=? WHERE execution_id=? AND fix_round=? AND status='PENDING'").bind(&now).bind(execution).bind(round).execute(&mut *tx).await?;
        let n=sqlx::query("UPDATE executions SET status='FIXING',fix_rounds=fix_rounds+1,pending_repair_json=?,workspace_digest=NULL,candidate_digest=NULL,revision=revision+1,updated_at=? WHERE id=? AND claim_token=? AND status IN ('RUNNING','VERIFYING') AND fix_rounds=? AND stopped_confirmed=0").bind(intent.to_string()).bind(&now).bind(execution).bind(claim).bind(round).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        sqlx::query("UPDATE tasks SET status='FIXING',revision=revision+1,updated_at=? WHERE id=? AND status IN ('RUNNING','VERIFYING')").bind(&now).bind(&auth.task_id).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,fix_round,kind,agent_version_id,status,started_at) VALUES(?,?,?,1,?,'repair',?,'RUNNING',?)").bind(&repair).bind(execution).bind(REPAIR_STEP_ID).bind(round+1).bind(agent).bind(&now).execute(&mut *tx).await?;
        execution_record(
            &mut tx,
            &auth.task_id,
            execution,
            rev + 1,
            "execution.repair_started",
            json!({"repairStepRunId":repair,"fixRound":round+1,"failure":intent}),
        )
        .await?;
        tx.commit().await?;
        Ok(CorrectiveRepair::Started(repair))
    }
    /// Actual successful repaired attempt; create a clean full verification round.
    pub async fn finish_corrective_repair(
        &self,
        execution: &str,
        claim: &str,
        repair: &str,
    ) -> Result<()> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let auth = authorize_execution(&mut tx, execution, claim)
            .await
            .map_err(|_| CatalogError::GoalStale)?;
        let row=sqlx::query("SELECT e.fix_rounds,e.revision FROM executions e JOIN step_runs s ON s.execution_id=e.id WHERE e.id=? AND e.claim_token=? AND e.status='FIXING' AND e.pending_repair_json IS NOT NULL AND s.id=? AND s.kind='repair' AND s.step_id=? AND s.fix_round=e.fix_rounds AND s.status='PASSED' AND s.runtime_kind='pi' AND s.stopped_confirmed=1 AND s.launch_intent=1 AND s.runtime_identity_json IS NOT NULL").bind(execution).bind(claim).bind(repair).bind(REPAIR_STEP_ID).fetch_optional(&mut *tx).await?.ok_or(CatalogError::InUse)?;
        let round: i64 = row.try_get("fix_rounds")?;
        let rev: i64 = row.try_get("revision")?;
        let agent = auth
            .envelope
            .execution
            .repair_agent_version_id
            .as_deref()
            .ok_or(CatalogError::Invalid)?;
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM step_runs WHERE id=? AND execution_id=? AND agent_version_id=?",
        )
        .bind(repair)
        .bind(execution)
        .bind(agent)
        .fetch_one(&mut *tx)
        .await?;
        let unresolved:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM step_runs WHERE execution_id=? AND (status='RUNNING' OR stopped_confirmed=0)) OR EXISTS(SELECT 1 FROM sandbox_jobs WHERE execution_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))").bind(execution).bind(execution).fetch_one(&mut *tx).await?;
        if n != 1 || unresolved != 0 {
            return Err(CatalogError::InUse);
        }
        let plan = crate::workflow::ordered_steps(&auth.envelope.execution)?;
        for s in plan {
            let kind = match s.kind {
                StepKind::Agent => "agent",
                StepKind::Check => "check",
                StepKind::VerifyGoal => "verify_goal",
            };
            sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,fix_round,kind,agent_version_id,status) VALUES(?,?,?,1,?,?,?,'PENDING')").bind(catalog::id()).bind(execution).bind(&s.id).bind(round).bind(kind).bind(&s.agent_version_id).execute(&mut *tx).await?;
        }
        let now = catalog::now();
        let n=sqlx::query("UPDATE executions SET status='RUNNING',pending_repair_json=NULL,workspace_digest=NULL,candidate_digest=NULL,revision=revision+1,updated_at=? WHERE id=? AND claim_token=? AND status='FIXING' AND fix_rounds=?").bind(&now).bind(execution).bind(claim).bind(round).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        sqlx::query("UPDATE tasks SET status='RUNNING',revision=revision+1,updated_at=? WHERE id=? AND status='FIXING'").bind(&now).bind(&auth.task_id).execute(&mut *tx).await?;
        execution_record(
            &mut tx,
            &auth.task_id,
            execution,
            rev + 1,
            "execution.repair_finished",
            json!({"fixRound":round,"repairStepRunId":repair,"reverifyAllSteps":true}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) async fn rejection_intent(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    envelope: &atm_application::goals::GoalEnvelope,
    step: &str,
    decision: &str,
    reason: Option<&str>,
) -> Result<Option<serde_json::Value>> {
    let m = &envelope.execution;
    let Some(agent) = m.repair_agent_version_id.as_ref() else {
        return Ok(None);
    };
    if !m
        .agents
        .iter()
        .any(|a| &a.agent_version_id == agent && a.tool_policy_id == DEVELOPER_POLICY)
    {
        return Ok(None);
    }
    let round: i64 = sqlx::query_scalar("SELECT fix_rounds FROM executions WHERE id=?")
        .bind(execution)
        .fetch_one(&mut **tx)
        .await?;
    let settings: atm_application::settings::GeneralSettings = serde_json::from_str(
        &sqlx::query_scalar::<_, String>("SELECT value_json FROM settings WHERE key='general'")
            .fetch_one(&mut **tx)
            .await?,
    )?;
    if round >= m.retry_policy.max_fix_rounds.min(settings.max_fix_rounds) {
        return Ok(None);
    }
    Ok(Some(
        json!({"reason":"OPERATOR_REJECTED","failedStepRunId":step,"acceptanceId":decision,
        "operatorFeedback":reason,"criterionIds":envelope.goal.acceptance_criteria.iter().filter(|c|c.required).map(|c|&c.id).collect::<Vec<_>>() }),
    ))
}
impl Database {
    pub(crate) async fn release_coordinator_if_idle(
        &self,
        execution: &str,
        claim: &str,
    ) -> Result<()> {
        sqlx::query("UPDATE executions SET coordinator_released=1 WHERE id=? AND claim_token=? AND status IN ('BLOCKED','AWAITING_ACCEPTANCE') AND stopped_confirmed=1 AND coordinator_released=0").bind(execution).bind(claim).execute(self.pool()).await?;
        Ok(())
    }
    /// Exact idle repair claim, no new worktree or claim token. SQLite
    /// BEGIN IMMEDIATE serializes capacity and the one resume reservation.
    pub async fn claim_pending_repair(&self) -> Result<Option<(crate::scheduler::Claim, String)>> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        if !crate::scheduler::capacity(&mut tx).await? {
            return Ok(None);
        }
        let Some(row)=sqlx::query("SELECT id,task_id,goal_id,goal_hash,run_number,claim_token,snapshot_json,fix_rounds,revision,pending_repair_json FROM executions WHERE status='BLOCKED' AND stopped_confirmed=1 AND coordinator_released=1 AND failure_reason='WAITING_FOR_SLOT' AND pending_repair_json IS NOT NULL ORDER BY updated_at,id LIMIT 1").fetch_optional(&mut *tx).await? else{return Ok(None);};
        let id: String = row.try_get("id")?;
        let task_id: String = row.try_get("task_id")?;
        let goal_id: String = row.try_get("goal_id")?;
        let goal_hash: String = row.try_get("goal_hash")?;
        let claim_token: String = row.try_get("claim_token")?;
        let run_number: i64 = row.try_get("run_number")?;
        let envelope: atm_application::goals::GoalEnvelope =
            serde_json::from_str(&row.try_get::<String, _>("snapshot_json")?)?;
        let intent: serde_json::Value =
            serde_json::from_str(&row.try_get::<String, _>("pending_repair_json")?)?;
        let round: i64 = row.try_get("fix_rounds")?;
        let rev: i64 = row.try_get("revision")?;
        let Some(agent) = envelope.execution.repair_agent_version_id.as_ref() else {
            return Err(CatalogError::GoalStale);
        };
        let general: atm_application::settings::GeneralSettings = serde_json::from_str(
            &sqlx::query_scalar::<_, String>("SELECT value_json FROM settings WHERE key='general'")
                .fetch_one(&mut *tx)
                .await?,
        )?;
        if envelope.hash()? != goal_hash
            || intent["reason"] != "OPERATOR_REJECTED"
            || !envelope
                .execution
                .agents
                .iter()
                .any(|a| &a.agent_version_id == agent && a.tool_policy_id == DEVELOPER_POLICY)
            || round
                >= envelope
                    .execution
                    .retry_policy
                    .max_fix_rounds
                    .min(general.max_fix_rounds)
        {
            return Ok(None);
        }
        let unresolved:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM step_runs WHERE execution_id=? AND (status='RUNNING' OR stopped_confirmed=0)) OR EXISTS(SELECT 1 FROM sandbox_jobs WHERE execution_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))").bind(&id).bind(&id).fetch_one(&mut *tx).await?;
        if unresolved != 0 {
            return Err(CatalogError::InUse);
        }
        let now = catalog::now();
        let n=sqlx::query("UPDATE executions SET status='FIXING',stopped_confirmed=0,coordinator_released=0,fix_rounds=fix_rounds+1,revision=revision+1,updated_at=?,failure_reason=NULL,workspace_digest=NULL,candidate_digest=NULL WHERE id=? AND claim_token=? AND status='BLOCKED' AND stopped_confirmed=1 AND coordinator_released=1 AND fix_rounds=?").bind(&now).bind(&id).bind(&claim_token).bind(round).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        let n=sqlx::query("UPDATE tasks SET status='FIXING',revision=revision+1,updated_at=? WHERE id=? AND status='BLOCKED'").bind(&now).bind(&task_id).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        let auth = authorize_execution(&mut tx, &id, &claim_token)
            .await
            .map_err(|_| CatalogError::GoalStale)?;
        if auth.goal_hash != goal_hash {
            return Err(CatalogError::GoalStale);
        }
        let step = catalog::id();
        sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,fix_round,kind,agent_version_id,status,started_at) VALUES(?,?,?,1,?,'repair',?,'RUNNING',?)").bind(&step).bind(&id).bind(REPAIR_STEP_ID).bind(round+1).bind(agent).bind(&now).execute(&mut *tx).await?;
        execution_record(
            &mut tx,
            &task_id,
            &id,
            rev + 1,
            "execution.repair_started",
            json!({"repairStepRunId":step,"fixRound":round+1,"failure":intent}),
        )
        .await?;
        let repositories = self.claim_paths(&id, &envelope)?;
        tx.commit().await?;
        Ok(Some((
            crate::scheduler::Claim {
                id,
                task_id,
                goal_id,
                goal_hash,
                run_number,
                claim_token,
                envelope,
                repositories,
            },
            step,
        )))
    }
    pub(crate) async fn claim_ready_repair(
        &self,
    ) -> Result<Option<(crate::scheduler::Claim, String)>> {
        let pending:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM executions WHERE status='BLOCKED' AND stopped_confirmed=1 AND coordinator_released=1 AND failure_reason='WAITING_FOR_SLOT' AND pending_repair_json IS NOT NULL)").fetch_one(self.pool()).await?;
        if pending == 0
            || !self.dispatch_capacity_available().await?
            || self.pi_runtime.get().is_none()
            || !self.docker_ready().await
        {
            return Ok(None);
        }
        self.claim_pending_repair().await
    }
}

impl Database {
    /// Only the trusted pre-prompt transport phase emits this reason. The
    /// durable mutation baseline and absent check jobs prove no tool write.
    /// The pinned RPC does not expose structured provider HTTP status;
    /// prompt-phase or unknown failures must not be classified from text.
    pub async fn queue_proven_transient_retry(
        &self,
        execution: &str,
        claim: &str,
        failed: &str,
    ) -> Result<bool> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let auth = authorize_execution(&mut tx, execution, claim)
            .await
            .map_err(|_| CatalogError::GoalStale)?;
        let Some(row)=sqlx::query("SELECT s.step_id,s.attempt,s.fix_round,s.agent_version_id,e.revision FROM step_runs s JOIN executions e ON e.id=s.execution_id WHERE s.id=? AND e.id=? AND e.claim_token=? AND e.status='RUNNING' AND s.kind='agent' AND s.status='FAILED' AND s.failure_reason='PREPROMPT_TRANSPORT_TRANSIENT' AND s.stopped_confirmed=1 AND s.runtime_kind='pi' AND s.launch_intent=1 AND s.runtime_identity_json IS NOT NULL AND s.mutation_baseline=e.broker_mutations AND s.fix_round=e.fix_rounds AND NOT EXISTS(SELECT 1 FROM step_runs n WHERE n.execution_id=e.id AND n.step_id=s.step_id AND n.fix_round=s.fix_round AND n.attempt>s.attempt)").bind(failed).bind(execution).bind(claim).fetch_optional(&mut *tx).await?else{return Ok(false);};
        let step_id: String = row.try_get("step_id")?;
        let attempt: i64 = row.try_get("attempt")?;
        let round: i64 = row.try_get("fix_round")?;
        let agent: Option<String> = row.try_get("agent_version_id")?;
        let general: atm_application::settings::GeneralSettings = serde_json::from_str(
            &sqlx::query_scalar::<_, String>("SELECT value_json FROM settings WHERE key='general'")
                .fetch_one(&mut *tx)
                .await?,
        )?;
        let max = auth
            .envelope
            .execution
            .retry_policy
            .max_transient_retries
            .min(general.max_transient_retries);
        let spent: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM step_runs WHERE execution_id=? AND step_id=? AND attempt>1",
        )
        .bind(execution)
        .bind(&step_id)
        .fetch_one(&mut *tx)
        .await?;
        if attempt > max
            || spent >= max
            || attempt < 1
            || !auth.envelope.execution.steps.iter().any(|s| {
                s.id == step_id
                    && s.kind == StepKind::Agent
                    && s.on_fail == OnFail::Retry
                    && s.agent_version_id == agent
            })
        {
            return Ok(false);
        }
        let unsafe_count:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM step_runs WHERE execution_id=? AND (status='RUNNING' OR stopped_confirmed=0)) OR EXISTS(SELECT 1 FROM sandbox_jobs WHERE execution_id=? AND (step_run_id=? OR stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))").bind(execution).bind(execution).bind(failed).fetch_one(&mut *tx).await?;
        if unsafe_count != 0 {
            return Ok(false);
        }
        let delay = 2_i64.pow(attempt as u32) * 1000
            + i64::from(failed.bytes().fold(0_u8, |a, b| a.wrapping_add(b)));
        let not_before = (chrono::Utc::now() + chrono::Duration::milliseconds(delay)).to_rfc3339();
        let next = catalog::id();
        sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,fix_round,kind,agent_version_id,status,retry_not_before) VALUES(?,?,?,?,?,'agent',?,'PENDING',?)").bind(&next).bind(execution).bind(&step_id).bind(attempt+1).bind(round).bind(agent).bind(&not_before).execute(&mut *tx).await?;
        let rev: i64 = row.try_get("revision")?;
        sqlx::query("UPDATE executions SET revision=revision+1,workspace_digest=NULL,candidate_digest=NULL,updated_at=? WHERE id=? AND claim_token=?").bind(catalog::now()).bind(execution).bind(claim).execute(&mut *tx).await?;
        execution_record(&mut tx,&auth.task_id,execution,rev+1,"execution.retry_scheduled",json!({"failedStepRunId":failed,"stepRunId":next,"stepId":step_id,"attempt":attempt+1,"notBefore":not_before,"reason":"PREPROMPT_TRANSPORT_TRANSIENT"})).await?;
        tx.commit().await?;
        Ok(true)
    }
}
