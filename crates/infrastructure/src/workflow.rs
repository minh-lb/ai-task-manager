//! Deterministic, fenced workflow selection. Only the trusted coordinator calls these
//! methods; starting a step is not evidence that any external runtime ran.
use crate::{
    Database,
    broker::authorize_execution,
    catalog::{self, CatalogError},
    scheduler::execution_record,
};
use atm_application::{
    definitions::{StepKind, WorkflowSpec, WorkflowStep},
    goals::{MaterialExecution, MaterialStep},
};
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, HashSet};

type Result<T> = std::result::Result<T, CatalogError>;

#[derive(Debug)]
pub struct StartedStep {
    pub id: String,
    pub step: MaterialStep,
}
#[derive(Debug)]
pub enum StepAdvance {
    Started(StartedStep),
    Busy,
    Blocked,
}
fn kind(k: StepKind) -> &'static str {
    match k {
        StepKind::Agent => "agent",
        StepKind::Check => "check",
        StepKind::VerifyGoal => "verify_goal",
    }
}
/// Reuse the definition validator, then choose a stable topological ordering with
/// the final gate last, including optional branches not ancestors of the gate.
fn ordered_steps(material: &MaterialExecution) -> Result<Vec<&MaterialStep>> {
    let mut specification = WorkflowSpec {
        name: "Approved execution".into(),
        steps: material
            .steps
            .iter()
            .map(|s| WorkflowStep {
                id: s.id.clone(),
                name: s.id.clone(),
                kind: s.kind,
                agent_version_id: s.agent_version_id.clone(),
                check_ids: s.check_ids.clone(),
                depends_on: s.depends_on.clone(),
                required: s.required,
                timeout_seconds: s.timeout_seconds,
                on_fail: s.on_fail,
            })
            .collect(),
        retry_policy: material.retry_policy.clone(),
        manual_acceptance: material.manual_acceptance,
        repair_agent_version_id: material.repair_agent_version_id.clone(),
    };
    if !specification.normalize() {
        return Err(CatalogError::Invalid);
    }
    let mut visited = HashSet::new();
    let mut ordered = Vec::with_capacity(material.steps.len());
    while ordered.len() < material.steps.len() {
        let next = material
            .steps
            .iter()
            .find(|s| {
                !visited.contains(s.id.as_str())
                    && (s.kind != StepKind::VerifyGoal || ordered.len() + 1 == material.steps.len())
                    && s.depends_on.iter().all(|d| visited.contains(d.as_str()))
            })
            .ok_or(CatalogError::Invalid)?;
        visited.insert(next.id.as_str());
        ordered.push(next);
    }
    Ok(ordered)
}
impl Database {
    /// The entire immutable plan and RUNNING transition commit together, after
    /// all selected private workspaces are durably provisioned and locked.
    pub async fn initialize_workflow(&self, execution: &str, claim: &str) -> Result<()> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let now = catalog::now();
        let n = sqlx::query("UPDATE executions SET status='RUNNING',revision=revision+1,updated_at=? WHERE id=? AND claim_token=? AND status='PREPARING' AND provisioned_at IS NOT NULL AND stopped_confirmed=0")
            .bind(&now).bind(execution).bind(claim).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        let authority = authorize_execution(&mut tx, execution, claim)
            .await
            .map_err(|_| CatalogError::GoalStale)?;
        let plan = ordered_steps(&authority.envelope.execution)?;
        let existing: i64 =
            sqlx::query_scalar("SELECT count(*) FROM step_runs WHERE execution_id=?")
                .bind(execution)
                .fetch_one(&mut *tx)
                .await?;
        if existing != 0 {
            return Err(CatalogError::InUse);
        }
        for step in &plan {
            sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,agent_version_id,status) VALUES(?,?,?,1,?,?,'PENDING')")
                .bind(catalog::id()).bind(execution).bind(&step.id).bind(kind(step.kind))
                .bind(&step.agent_version_id).execute(&mut *tx).await?;
        }
        let rev: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
            .bind(execution)
            .fetch_one(&mut *tx)
            .await?;
        execution_record(
            &mut tx,
            &authority.task_id,
            execution,
            rev,
            "execution.workflow_initialized",
            json!({"stepCount":plan.len(),"status":"RUNNING"}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    /// Select exactly one eligible step from the approved material and its
    /// persisted attempts. A failed required predecessor never unlocks the gate.
    /// Optional dependents of unsuccessful optional steps are explicitly skipped.
    pub async fn advance_workflow(&self, execution: &str, claim: &str) -> Result<StepAdvance> {
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        let authority = authorize_execution(&mut tx, execution, claim)
            .await
            .map_err(|_| CatalogError::GoalStale)?;
        let plan = ordered_steps(&authority.envelope.execution)?;
        let rows = sqlx::query("SELECT id,step_id,kind,agent_version_id,status,attempt,fix_round FROM step_runs WHERE execution_id=?")
            .bind(execution).fetch_all(&mut *tx).await?;
        if rows.len() != plan.len() {
            return Err(CatalogError::Invalid);
        }
        let mut states = BTreeMap::new();
        for row in rows {
            let step_id: String = row.try_get("step_id")?;
            let step = plan
                .iter()
                .find(|s| s.id == step_id)
                .ok_or(CatalogError::Invalid)?;
            if row.try_get::<String, _>("kind")? != kind(step.kind)
                || row.try_get::<Option<String>, _>("agent_version_id")? != step.agent_version_id
                || row.try_get::<i64, _>("attempt")? != 1
                || row.try_get::<i64, _>("fix_round")? != 0
                || states
                    .insert(
                        step_id,
                        (
                            row.try_get::<String, _>("id")?,
                            row.try_get::<String, _>("status")?,
                        ),
                    )
                    .is_some()
            {
                return Err(CatalogError::Invalid);
            }
        }
        match states
            .values()
            .filter(|(_, status)| status == "RUNNING")
            .count()
        {
            0 => {}
            1 => return Ok(StepAdvance::Busy),
            _ => return Err(CatalogError::Invalid),
        }
        let now = catalog::now();
        let mut skipped = Vec::new();
        for step in plan {
            let (id, status) = states.get(&step.id).ok_or(CatalogError::Invalid)?.clone();
            if status == "PASSED" {
                continue;
            }
            if status != "PENDING" {
                if step.required {
                    return Ok(StepAdvance::Blocked);
                }
                continue;
            }
            if step
                .depends_on
                .iter()
                .any(|d| states.get(d).is_none_or(|(_, state)| state != "PASSED"))
            {
                if step.required {
                    return Ok(StepAdvance::Blocked);
                }
                sqlx::query("UPDATE step_runs SET status='SKIPPED',finished_at=?,failure_reason='DEPENDENCY_NOT_PASSED' WHERE id=? AND status='PENDING'")
                    .bind(&now).bind(&id).execute(&mut *tx).await?;
                states.get_mut(&step.id).ok_or(CatalogError::Invalid)?.1 = "SKIPPED".into();
                skipped.push(step.id.clone());
                continue;
            }
            let status = if step.kind == StepKind::VerifyGoal {
                "VERIFYING"
            } else {
                "RUNNING"
            };
            let n = sqlx::query("UPDATE executions SET status=?,revision=revision+1,updated_at=? WHERE id=? AND claim_token=? AND status='RUNNING'")
                .bind(status).bind(&now).bind(execution).bind(claim).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
            if step.kind == StepKind::VerifyGoal {
                let n = sqlx::query("UPDATE tasks SET status='VERIFYING',revision=revision+1,updated_at=? WHERE id=? AND status='RUNNING'")
                    .bind(&now).bind(&authority.task_id).execute(&mut *tx).await?.rows_affected();
                if n != 1 {
                    return Err(CatalogError::InUse);
                }
            }
            let n = sqlx::query("UPDATE step_runs SET status='RUNNING',started_at=? WHERE id=? AND status='PENDING'")
                .bind(&now).bind(&id).execute(&mut *tx).await?.rows_affected();
            if n != 1 {
                return Err(CatalogError::InUse);
            }
            let rev: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
                .bind(execution)
                .fetch_one(&mut *tx)
                .await?;
            execution_record(
                &mut tx,
                &authority.task_id,
                execution,
                rev,
                "execution.step_started",
                json!({"stepId":step.id,"stepRunId":id,"kind":kind(step.kind),"status":status,"skippedDependencies":skipped}),
            )
            .await?;
            tx.commit().await?;
            return Ok(StepAdvance::Started(StartedStep {
                id,
                step: step.clone(),
            }));
        }
        Ok(StepAdvance::Blocked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atm_application::{
        definitions::{OnFail, RetryPolicy},
        tasks::ExecutionSelection,
    };

    fn step(id: &str, deps: &[&str], required: bool, kind: StepKind) -> MaterialStep {
        MaterialStep {
            id: id.into(),
            kind,
            agent_version_id: (kind == StepKind::Agent)
                .then(|| "00000000-0000-4000-8000-000000000001".into()),
            check_ids: vec![],
            depends_on: deps.iter().map(|d| (*d).into()).collect(),
            required,
            timeout_seconds: 10,
            on_fail: OnFail::Fail,
        }
    }
    fn material(steps: Vec<MaterialStep>) -> MaterialExecution {
        MaterialExecution {
            selection: ExecutionSelection::SingleAgent {
                agent_version_id: "00000000-0000-4000-8000-000000000001".into(),
            },
            selected_version: 1,
            selected_content_hash: String::new(),
            steps,
            agents: vec![],
            retry_policy: RetryPolicy {
                max_transient_retries: 0,
                max_fix_rounds: 0,
            },
            manual_acceptance: false,
            repair_agent_version_id: None,
        }
    }
    #[test]
    fn declaration_order_and_final_gate_after_optional_branches() {
        let e = material(vec![
            step("verify", &["z", "a"], true, StepKind::VerifyGoal),
            step("z", &[], true, StepKind::Agent),
            step("a", &[], true, StepKind::Agent),
            step("optional", &["z"], false, StepKind::Agent),
        ]);
        let actual = ordered_steps(&e)
            .unwrap()
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(actual, ["z", "a", "optional", "verify"]);
        let mut cyclic = e.clone();
        cyclic.steps[1].depends_on.push("a".into());
        cyclic.steps[2].depends_on.push("z".into());
        assert!(ordered_steps(&cyclic).is_err());
        let mut missing = e.clone();
        missing.steps[0].depends_on.pop();
        assert!(ordered_steps(&missing).is_err());
    }
}
