//! Consistent database snapshots for operator read routes. Never opens workspace or log paths.
use crate::{
    Database,
    catalog::{self, CatalogError},
    scheduler, verification, workflow,
};
use atm_application::{execution_read::*, goals::GoalEnvelope};
use sqlx::{Row, Sqlite, Transaction, sqlite::SqliteRow};

type Result<T> = std::result::Result<T, CatalogError>;
const EXEC_SELECT: &str = "SELECT e.id,e.task_id,e.goal_id,g.version AS goal_version,e.goal_hash,e.run_number,e.status,e.revision,e.stopped_confirmed,e.failure_reason,e.workspace_digest,e.candidate_digest,e.created_at,e.updated_at,e.finished_at,e.fix_rounds,e.snapshot_json,EXISTS(SELECT 1 FROM repo_locks l WHERE l.execution_id=e.id) AS locks_retained FROM executions e JOIN goal_versions g ON g.id=e.goal_id AND g.task_id=e.task_id AND g.content_hash=e.goal_hash";
const EVIDENCE_SELECT: &str = "SELECT e.id,e.execution_id,e.step_run_id,e.goal_id,e.goal_hash,e.workspace_digest,e.type,e.result,e.source,e.artifact_id,a.sha256,a.byte_size,a.media_type,e.created_at FROM evidence e JOIN artifacts a ON a.id=e.artifact_id AND a.execution_id=e.execution_id";

async fn execution_row(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<SqliteRow> {
    sqlx::query(&format!("{EXEC_SELECT} WHERE e.id=?"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CatalogError::NotFound)
}
fn envelope(row: &SqliteRow) -> Result<GoalEnvelope> {
    let material: GoalEnvelope = serde_json::from_str(&row.try_get::<String, _>("snapshot_json")?)?;
    if material.task_id != row.try_get::<String, _>("task_id")?
        || material.hash()? != row.try_get::<String, _>("goal_hash")?
    {
        return Err(CatalogError::Invalid);
    }
    Ok(material)
}
async fn progress(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    material: &GoalEnvelope,
    round: i64,
    status: &str,
) -> Result<u8> {
    if status == "COMPLETED" {
        return Ok(100);
    }
    let total = material
        .execution
        .steps
        .iter()
        .filter(|s| s.required)
        .count();
    if total == 0 {
        return Ok(0);
    }
    let passed: Vec<String> = sqlx::query_scalar("SELECT s.step_id FROM step_runs s WHERE s.execution_id=? AND s.fix_round=? AND s.status='PASSED' AND s.kind!='repair' AND NOT EXISTS(SELECT 1 FROM step_runs n WHERE n.execution_id=s.execution_id AND n.step_id=s.step_id AND n.fix_round=s.fix_round AND n.attempt>s.attempt)")
        .bind(id).bind(round).fetch_all(&mut **tx).await?;
    Ok(((material
        .execution
        .steps
        .iter()
        .filter(|s| s.required && passed.contains(&s.id))
        .count()
        * 100
        / total)
        .min(99)) as u8)
}
async fn view(
    tx: &mut Transaction<'_, Sqlite>,
    row: &SqliteRow,
    material: &GoalEnvelope,
) -> Result<ExecutionView> {
    let id: String = row.try_get("id")?;
    let status: String = row.try_get("status")?;
    let progress_percent = progress(tx, &id, material, row.try_get("fix_rounds")?, &status).await?;
    Ok(ExecutionView {
        id,
        task_id: row.try_get("task_id")?,
        goal_id: row.try_get("goal_id")?,
        goal_version: row.try_get("goal_version")?,
        goal_hash: row.try_get("goal_hash")?,
        run_number: row.try_get("run_number")?,
        revision: row.try_get("revision")?,
        status,
        stopped_confirmed: row.try_get("stopped_confirmed")?,
        failure_reason: row.try_get("failure_reason")?,
        progress_percent,
        workspace_digest: row.try_get("workspace_digest")?,
        candidate_digest: row.try_get("candidate_digest")?,
        repository_locks_retained: row.try_get("locks_retained")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

/// The Task projection uses the latest execution only when it belongs to the
/// currently effective Goal, never an earlier completed or superseded run.
pub(crate) async fn task_progress(
    tx: &mut Transaction<'_, Sqlite>,
    task: &str,
    status: &str,
) -> Result<u8> {
    if status == "COMPLETED" {
        return Ok(100);
    }
    if !matches!(
        status,
        "RUNNING"
            | "VERIFYING"
            | "FIXING"
            | "AWAITING_ACCEPTANCE"
            | "BLOCKED"
            | "STOPPING"
            | "STOPPED"
            | "INTERRUPTED"
            | "FAILED"
    ) {
        return Ok(0);
    }
    let row = sqlx::query(&format!("{EXEC_SELECT} JOIN tasks t ON t.id=e.task_id AND t.effective_goal_id=e.goal_id WHERE e.task_id=? ORDER BY e.run_number DESC LIMIT 1"))
        .bind(task).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Ok(0);
    };
    let material = envelope(&row)?;
    let actual: String = row.try_get("status")?;
    // Stopped/failed/blocked history may exist while a new goal is waiting; do
    // not surface completed history as the progress of a different task state.
    if actual != status && !(actual == "PREPARING" && status == "RUNNING") {
        return Ok(0);
    }
    progress(
        tx,
        &row.try_get::<String, _>("id")?,
        &material,
        row.try_get("fix_rounds")?,
        &actual,
    )
    .await
}

async fn queue_view(tx: &mut Transaction<'_, Sqlite>, task_id: &str) -> Result<Option<QueueView>> {
    let now = catalog::now();
    let row = sqlx::query("SELECT q.enabled,q.not_before,q.blocked_reason,t.status,CASE WHEN julianday(q.not_before)<=julianday(?) THEN 1 ELSE 0 END AS ready FROM queue_entries q JOIN tasks t ON t.id=q.task_id WHERE q.task_id=?")
        .bind(&now).bind(task_id).fetch_optional(&mut **tx).await?;
    if let Some(row) = row {
        let enabled: bool = row.try_get("enabled")?;
        let ready: bool = row.try_get("ready")?;
        let status: String = row.try_get("status")?;
        let stored: Option<String> = row.try_get("blocked_reason")?;
        let position: Option<i64> = if enabled && ready && status == "QUEUED" {
            sqlx::query_scalar("SELECT position FROM (SELECT q.task_id,row_number() OVER (ORDER BY min(2,q.priority+max(0,CAST((unixepoch(?)-unixepoch(q.enqueued_at))/1800 AS INTEGER))) DESC,julianday(q.enqueued_at),q.task_id) AS position FROM queue_entries q JOIN tasks t ON t.id=q.task_id WHERE q.enabled=1 AND t.status='QUEUED' AND julianday(q.not_before)<=julianday(?)) WHERE task_id=?")
                .bind(&now).bind(&now).bind(task_id).fetch_optional(&mut **tx).await?
        } else {
            None
        };
        let locked: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM queue_entries q JOIN goal_versions g ON g.id=q.goal_id JOIN json_each(g.content_json,'$.repositories') r JOIN repo_locks l ON l.common_dir_key=json_extract(r.value,'$.commonDirKey') WHERE q.task_id=?)")
            .bind(task_id).fetch_one(&mut **tx).await?;
        let reason = if let Some(stored) = stored {
            stored
        } else if status != "QUEUED" {
            "NOT_QUEUED".into()
        } else if !enabled {
            "MANUAL_START_REQUIRED".into()
        } else if !ready {
            "NOT_BEFORE".into()
        } else if locked {
            "REPOSITORY_LOCKED".into()
        } else if !scheduler::capacity(tx).await? {
            "WAITING_FOR_SLOT".into()
        } else {
            "WAITING_FOR_DISPATCH".into()
        };
        return Ok(Some(QueueView {
            enabled,
            position,
            reason,
            not_before: Some(row.try_get("not_before")?),
        }));
    }
    // Rejected candidate repair retains locks and waits independently of task queue.
    let repair: Option<bool> = sqlx::query_scalar("SELECT coordinator_released FROM executions WHERE task_id=? AND status='BLOCKED' AND stopped_confirmed=1 AND failure_reason='WAITING_FOR_SLOT' AND pending_repair_json IS NOT NULL ORDER BY run_number DESC LIMIT 1")
        .bind(task_id).fetch_optional(&mut **tx).await?;
    Ok(repair.map(|released| QueueView {
        enabled: true,
        position: None,
        reason: if released {
            "WAITING_FOR_SLOT"
        } else {
            "WAITING_FOR_PREVIOUS_COORDINATOR"
        }
        .into(),
        not_before: None,
    }))
}

async fn steps(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    material: &GoalEnvelope,
) -> Result<Vec<StepView>> {
    let plan = workflow::ordered_steps(&material.execution)?;
    let rows = sqlx::query("SELECT id,step_id,kind,attempt,fix_round,status,agent_version_id,started_at,finished_at,exit_code,failure_reason,stopped_confirmed,retry_not_before FROM step_runs WHERE execution_id=?")
        .bind(id).fetch_all(&mut **tx).await?;
    let mut result: Vec<(usize, StepView)> = Vec::with_capacity(rows.len());
    for row in rows {
        let step_id: String = row.try_get("step_id")?;
        let kind: String = row.try_get("kind")?;
        let (order, required) = if kind == "repair" {
            (0, true)
        } else {
            let (i, step) = plan
                .iter()
                .enumerate()
                .find(|(_, s)| s.id == step_id)
                .ok_or(CatalogError::Invalid)?;
            (i + 1, step.required)
        };
        result.push((
            order,
            StepView {
                id: row.try_get("id")?,
                step_id,
                kind,
                required,
                attempt: row.try_get("attempt")?,
                fix_round: row.try_get("fix_round")?,
                status: row.try_get("status")?,
                agent_version_id: row.try_get("agent_version_id")?,
                started_at: row.try_get("started_at")?,
                finished_at: row.try_get("finished_at")?,
                exit_code: row.try_get("exit_code")?,
                failure_reason: row.try_get("failure_reason")?,
                stopped_confirmed: row.try_get("stopped_confirmed")?,
                retry_not_before: row.try_get("retry_not_before")?,
            },
        ));
    }
    result.sort_by(|(oi, a), (oj, b)| {
        (a.fix_round, oi, a.attempt, &a.id).cmp(&(b.fix_round, oj, b.attempt, &b.id))
    });
    Ok(result.into_iter().map(|(_, s)| s).collect())
}
async fn evidence_view(tx: &mut Transaction<'_, Sqlite>, row: SqliteRow) -> Result<EvidenceView> {
    let id: String = row.try_get("id")?;
    let goal_id: String = row.try_get("goal_id")?;
    let criterion_ids = sqlx::query_scalar("SELECT criterion_id FROM criterion_evidence WHERE goal_id=? AND evidence_id=? ORDER BY criterion_id")
        .bind(&goal_id).bind(&id).fetch_all(&mut **tx).await?;
    Ok(EvidenceView {
        id,
        goal_id,
        criterion_ids,
        execution_id: row.try_get("execution_id")?,
        step_run_id: row.try_get("step_run_id")?,
        goal_hash: row.try_get("goal_hash")?,
        workspace_digest: row.try_get("workspace_digest")?,
        evidence_type: row.try_get("type")?,
        result: row.try_get("result")?,
        source: row.try_get("source")?,
        artifact_id: row.try_get("artifact_id")?,
        sha256: row.try_get("sha256")?,
        byte_size: row.try_get("byte_size")?,
        media_type: row.try_get("media_type")?,
        created_at: row.try_get("created_at")?,
    })
}
async fn evidence_rows(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    step: bool,
) -> Result<Vec<EvidenceView>> {
    let filter = if step {
        "e.step_run_id"
    } else {
        "e.execution_id"
    };
    let rows = sqlx::query(&format!(
        "{EVIDENCE_SELECT} WHERE {filter}=? ORDER BY e.created_at,e.id"
    ))
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        result.push(evidence_view(tx, row).await?);
    }
    Ok(result)
}
async fn repositories(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
) -> Result<Vec<ExecutionRepositoryView>> {
    let rows = sqlx::query("SELECT repository_id,base_commit,source_branch,working_branch,workspace_path,provisioning_status,result_commit,diff_digest FROM execution_repositories WHERE execution_id=? ORDER BY repository_id")
        .bind(id).fetch_all(&mut **tx).await?;
    rows.into_iter()
        .map(|r| {
            Ok(ExecutionRepositoryView {
                repository_id: r.try_get("repository_id")?,
                base_commit: r.try_get("base_commit")?,
                source_branch: r.try_get("source_branch")?,
                working_branch: r.try_get("working_branch")?,
                workspace_path: r.try_get("workspace_path")?,
                provisioning_status: r.try_get("provisioning_status")?,
                result_commit: r.try_get("result_commit")?,
                diff_digest: r.try_get("diff_digest")?,
            })
        })
        .collect()
}
async fn mandatory_checks(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    material: &GoalEnvelope,
) -> Result<Vec<MandatoryCheckView>> {
    let mut result = Vec::new();
    for spec in verification::required_checks(material) {
        let evidence_ids = sqlx::query_scalar("SELECT id FROM evidence WHERE execution_id=? AND type='command' AND source='trusted_verifier' AND json_extract(metadata_json,'$.checkId')=? ORDER BY created_at,id")
            .bind(id).bind(&spec.id).fetch_all(&mut **tx).await?;
        let row = sqlx::query("SELECT j.id,j.step_run_id,j.status,j.stopped_confirmed,j.exit_code,j.error_code,j.truncated,j.stdout_hash,j.stderr_hash,j.created_at,j.finished_at FROM sandbox_jobs j JOIN step_runs s ON s.id=j.step_run_id AND s.execution_id=j.execution_id WHERE j.execution_id=? AND j.check_id=? ORDER BY s.fix_round DESC,j.created_at DESC,j.id DESC LIMIT 1")
            .bind(id).bind(&spec.id).fetch_optional(&mut **tx).await?;
        let latest_job = row
            .map(|r| {
                Ok::<_, CatalogError>(CheckJobView {
                    id: r.try_get("id")?,
                    step_run_id: r.try_get("step_run_id")?,
                    status: r.try_get("status")?,
                    stopped_confirmed: r.try_get("stopped_confirmed")?,
                    exit_code: r.try_get("exit_code")?,
                    error_code: r.try_get("error_code")?,
                    truncated: r.try_get("truncated")?,
                    stdout_hash: r.try_get("stdout_hash")?,
                    stderr_hash: r.try_get("stderr_hash")?,
                    created_at: r.try_get("created_at")?,
                    finished_at: r.try_get("finished_at")?,
                })
            })
            .transpose()?;
        result.push(MandatoryCheckView {
            check_id: spec.id,
            repository_id: spec.repository_id,
            expected_exit_code: spec.expected_exit_code,
            evidence_ids,
            latest_job,
        });
    }
    Ok(result)
}

impl Database {
    pub async fn execution_history(
        &self,
        task: &str,
        query: ExecutionReadQuery,
    ) -> Result<ExecutionHistory> {
        if !query.valid() {
            return Err(CatalogError::Cursor);
        }
        let mut tx = self.pool().begin().await?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?)")
            .bind(task)
            .fetch_one(&mut *tx)
            .await?;
        if !exists {
            return Err(CatalogError::NotFound);
        }
        let rows = sqlx::query(&format!("{EXEC_SELECT} WHERE e.task_id=? AND (?=0 OR e.run_number<?) ORDER BY e.run_number DESC LIMIT ?"))
            .bind(task).bind(query.after).bind(query.after).bind(query.limit+1).fetch_all(&mut *tx).await?;
        let more = rows.len() > query.limit as usize;
        let mut items = Vec::new();
        for row in rows.iter().take(query.limit as usize) {
            items.push(view(&mut tx, row, &envelope(row)?).await?);
        }
        let next_cursor = if more {
            items.last().map(|v| v.run_number)
        } else {
            None
        };
        let queue = queue_view(&mut tx, task).await?;
        let latest_job_id: Option<String> = sqlx::query_scalar("SELECT id FROM jobs WHERE task_id=? AND kind IN ('goal_generate','goal_revise') ORDER BY created_at DESC,rowid DESC LIMIT 1")
            .bind(task).fetch_optional(&mut *tx).await?;
        let latest_goal_job = if let Some(id) = latest_job_id {
            Some(crate::goal_versions::job(&mut tx, &id).await?)
        } else {
            None
        };
        tx.commit().await?;
        Ok(ExecutionHistory {
            items,
            next_cursor,
            queue,
            latest_goal_job,
        })
    }

    pub async fn execution_detail(&self, id: &str) -> Result<ExecutionView> {
        let mut tx = self.pool().begin().await?;
        let row = execution_row(&mut tx, id).await?;
        let out = view(&mut tx, &row, &envelope(&row)?).await?;
        tx.commit().await?;
        Ok(out)
    }

    pub async fn execution_steps(&self, id: &str) -> Result<StepList> {
        let mut tx = self.pool().begin().await?;
        let row = execution_row(&mut tx, id).await?;
        let items = steps(&mut tx, id, &envelope(&row)?).await?;
        tx.commit().await?;
        Ok(StepList { items })
    }

    pub async fn step_evidence(&self, id: &str) -> Result<EvidenceList> {
        let mut tx = self.pool().begin().await?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM step_runs WHERE id=?)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        if !exists {
            return Err(CatalogError::NotFound);
        }
        let items = evidence_rows(&mut tx, id, true).await?;
        tx.commit().await?;
        Ok(EvidenceList { items })
    }

    pub async fn evidence_detail(&self, id: &str) -> Result<EvidenceView> {
        let mut tx = self.pool().begin().await?;
        let row = sqlx::query(&format!("{EVIDENCE_SELECT} WHERE e.id=?"))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(CatalogError::NotFound)?;
        let result = evidence_view(&mut tx, row).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn execution_summary(&self, id: &str) -> Result<ExecutionSummary> {
        let mut tx = self.pool().begin().await?;
        let row = execution_row(&mut tx, id).await?;
        let material = envelope(&row)?;
        let execution = view(&mut tx, &row, &material).await?;
        let repositories = repositories(&mut tx, id).await?;
        let steps = steps(&mut tx, id, &material).await?;
        let evidence = evidence_rows(&mut tx, id, false).await?;
        let mandatory_checks = mandatory_checks(&mut tx, id, &material).await?;
        let mut risks = Vec::new();
        if let Some(reason) = &execution.failure_reason {
            risks.push(reason.clone());
        }
        if !execution.stopped_confirmed {
            risks.push("STOP_NOT_CONFIRMED".into());
        }
        if execution.status == "AWAITING_ACCEPTANCE" {
            risks.push("OPERATOR_ACCEPTANCE_REQUIRED".into());
        }
        if mandatory_checks.iter().any(|c| {
            !evidence.iter().any(|e| {
                c.evidence_ids.contains(&e.id)
                    && e.result == "pass"
                    && execution.workspace_digest.as_ref() == Some(&e.workspace_digest)
                    && steps.iter().any(|s| {
                        s.id == e.step_run_id
                            && s.kind == "verify_goal"
                            && !steps.iter().any(|n| {
                                n.step_id == s.step_id
                                    && (n.fix_round, n.attempt) > (s.fix_round, s.attempt)
                            })
                    })
            })
        }) {
            risks.push("MANDATORY_CHECK_EVIDENCE_MISSING".into());
        }
        if execution.candidate_digest.is_none() {
            risks.push("CANDIDATE_NOT_VERIFIED".into());
        }
        if repositories
            .iter()
            .any(|r| matches!(r.provisioning_status.as_str(), "FAILED" | "CLEANUP_NEEDED"))
        {
            risks.push("WORKSPACE_CLEANUP_NEEDED".into());
        }
        risks.sort();
        risks.dedup();
        let result = ExecutionSummary {
            execution,
            goal: material.goal,
            repositories,
            steps,
            evidence,
            mandatory_checks,
            risks,
        };
        tx.commit().await?;
        Ok(result)
    }

    /// The existing engine persists committed lifecycle events. It has no raw
    /// log_chunks producer; expose only these normalized records. In particular
    /// never disclose provider output, event payloads, runtime tokens, or paths.
    pub async fn execution_logs(
        &self,
        id: &str,
        query: ExecutionReadQuery,
    ) -> Result<ExecutionLogPage> {
        if !query.valid() {
            return Err(CatalogError::Cursor);
        }
        let mut tx = self.pool().begin().await?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM executions WHERE id=?)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        if !exists {
            return Err(CatalogError::NotFound);
        }
        let rows = sqlx::query("SELECT e.seq,e.type,e.created_at,e.revision,s.id AS step_run_id FROM events e LEFT JOIN step_runs s ON s.execution_id=e.execution_id AND s.id=coalesce(e.step_run_id,json_extract(e.payload_json,'$.stepRunId')) WHERE e.execution_id=? AND e.seq>? AND e.type IN ('execution.claimed','execution.workflow_initialized','execution.step_started','execution.step_finished','execution.repair_started','execution.repair_finished','execution.retry_scheduled','execution.stop_requested','execution.settled','execution.interrupted','execution.provisioning_failed','execution.awaiting_acceptance','execution.completed','execution.rejected','execution.reconciled','execution.provisioning_started','execution.repository_provisioned','execution.provisioned','execution.repair_budget_exhausted','execution.workspace_cleaned','sandbox.interrupted') ORDER BY e.seq LIMIT ?")
            .bind(id).bind(query.after).bind(query.limit+1).fetch_all(&mut *tx).await?;
        let more = rows.len() > query.limit as usize;
        let items = rows
            .into_iter()
            .take(query.limit as usize)
            .map(|r| {
                Ok(ExecutionLogEntry {
                    seq: r.try_get("seq")?,
                    event_type: r.try_get("type")?,
                    time: r.try_get("created_at")?,
                    revision: r.try_get("revision")?,
                    step_run_id: r.try_get("step_run_id")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let next_cursor = if more {
            items.last().map(|v| v.seq)
        } else {
            None
        };
        tx.commit().await?;
        Ok(ExecutionLogPage { items, next_cursor })
    }
}
