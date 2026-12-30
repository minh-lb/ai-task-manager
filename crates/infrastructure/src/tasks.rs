use crate::{
    Database,
    catalog::{self, CatalogError},
    definitions, git,
};
use atm_application::{
    AuditActor, NewAudit, NewEvent,
    catalog::{CatalogDetail, CatalogPage, CatalogQuery, Repository},
    definitions::{DefinitionVersion, WorkflowSpec, valid_id},
    tasks::*,
};
use atm_domain::Id;
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
use std::collections::HashSet;

type Result<T> = std::result::Result<T, CatalogError>;
pub(crate) async fn selection(
    tx: &mut Transaction<'_, Sqlite>,
    project: &str,
    ids: &[String],
    execution: &ExecutionSelection,
) -> Result<Vec<Repository>> {
    let p = catalog::project_tx(tx, project).await?;
    catalog::active(&p.archived_at)?;
    let mut repos = Vec::with_capacity(ids.len());
    let mut physical = HashSet::new();
    let mut checks = HashSet::new();
    if !(1..=20).contains(&ids.len()) || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(CatalogError::Invalid);
    }
    for id in ids {
        let r = catalog::repo_tx(tx, id).await?;
        if r.project_id != project || !physical.insert(r.common_dir_key.clone()) {
            return Err(CatalogError::Invalid);
        }
        catalog::active(&r.archived_at)?;
        for check in &r.checks {
            if check.repository_id != r.id || !checks.insert(check.id.clone()) {
                return Err(CatalogError::Invalid);
            }
        }
        repos.push(r);
    }
    match execution {
        ExecutionSelection::SingleAgent { agent_version_id } => {
            definitions::active_agent_version(tx, agent_version_id).await?;
        }
        ExecutionSelection::Workflow {
            workflow_version_id,
        } => {
            let row=sqlx::query("SELECT wv.*,w.archived_at FROM workflow_versions wv JOIN workflows w ON w.id=wv.workflow_id WHERE wv.id=?")
                .bind(workflow_version_id).fetch_optional(&mut **tx).await?.ok_or(CatalogError::Invalid)?;
            catalog::active(&row.try_get("archived_at")?)?;
            let v: DefinitionVersion<WorkflowSpec> = definitions::version(row, "spec_json")?;
            let mut spec = v.config;
            definitions::validate_workflow(tx, &mut spec).await?;
            if spec
                .steps
                .iter()
                .flat_map(|s| s.check_ids.iter())
                .any(|id| !checks.contains(id))
            {
                return Err(CatalogError::Invalid);
            }
        }
    }
    Ok(repos)
}
pub(crate) async fn task_record(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &str,
    kind: &str,
    revision: i64,
    actor: AuditActor,
    payload: serde_json::Value,
) -> Result<()> {
    let id: Id = task_id.parse().map_err(|_| CatalogError::Invalid)?;
    let mut event = NewEvent::new(kind, id, payload.clone());
    event.task_id = Some(id);
    event.revision = Some(revision);
    Database::append_event(tx, event).await?;
    Database::append_audit(
        tx,
        NewAudit {
            actor,
            event_type: kind.into(),
            entity_id: id,
            correlation_id: Id::new(),
            payload,
        },
    )
    .await?;
    Ok(())
}
async fn goal_summary(
    tx: &mut Transaction<'_, Sqlite>,
    id: Option<String>,
) -> Result<Option<GoalSummary>> {
    let Some(id) = id else {
        return Ok(None);
    };
    let r=sqlx::query("SELECT g.id,g.version,g.content_hash,EXISTS(SELECT 1 FROM goal_approvals a WHERE a.goal_id=g.id) AS approved FROM goal_versions g WHERE g.id=?").bind(id).fetch_one(&mut **tx).await?;
    Ok(Some(GoalSummary {
        id: r.try_get("id")?,
        version: r.try_get("version")?,
        hash: r.try_get("content_hash")?,
        approved: r.try_get::<i64, _>("approved")? != 0,
    }))
}
pub(crate) async fn task_tx(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<Task> {
    let r = sqlx::query("SELECT * FROM tasks WHERE id=?")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CatalogError::NotFound)?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT repository_id FROM task_repositories WHERE task_id=? ORDER BY repository_id",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    let mode: String = r.try_get("mode")?;
    let execution = match mode.as_str() {
        "single_agent" => ExecutionSelection::SingleAgent {
            agent_version_id: r.try_get("agent_version_id")?,
        },
        "workflow" => ExecutionSelection::Workflow {
            workflow_version_id: r.try_get("workflow_version_id")?,
        },
        _ => return Err(CatalogError::Invalid),
    };
    let status: TaskStatus = serde_json::from_value(json!(r.try_get::<String, _>("status")?))?;
    let priority = serde_json::from_value(json!(r.try_get::<String, _>("priority")?))?;
    let start_mode = serde_json::from_value(json!(r.try_get::<String, _>("start_mode")?))?;
    let current_goal = goal_summary(tx, r.try_get("current_goal_id")?).await?;
    let effective_goal = goal_summary(tx, r.try_get("effective_goal_id")?).await?;
    let mut allowed_commands = match status {
        TaskStatus::Draft => vec!["scope-revision"],
        TaskStatus::GeneratingGoal => vec!["stop"],
        TaskStatus::AwaitingApproval => {
            let can_approve:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM goal_versions WHERE id=? AND source!='development_fixture' AND json_array_length(content_json,'$.goal.questions')=0)")
                .bind(current_goal.as_ref().map(|g|&g.id)).fetch_one(&mut **tx).await?;
            let mut commands = vec!["revise", "scope-revision"];
            if can_approve != 0 {
                commands.push("approve")
            }
            commands
        }
        TaskStatus::Queued => vec!["stop", "scope-revision"],
        TaskStatus::Running | TaskStatus::Verifying | TaskStatus::Fixing => vec!["stop"],
        TaskStatus::AwaitingAcceptance => vec!["stop", "accept", "reject"],
        TaskStatus::Stopped | TaskStatus::Failed | TaskStatus::Blocked => {
            let mut commands = vec!["scope-revision"];
            if effective_goal.as_ref().is_some_and(|g| g.approved) {
                commands.push("retry")
            }
            commands
        }
        TaskStatus::Interrupted => vec!["reconcile"],
        _ => vec![],
    };
    let mut blocked_reason = if status == TaskStatus::Blocked {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT blocked_reason FROM queue_entries WHERE task_id=?",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .flatten().or(sqlx::query_scalar::<_,Option<String>>("SELECT failure_reason FROM executions WHERE task_id=? AND status='BLOCKED' ORDER BY run_number DESC LIMIT 1")
            .bind(id).fetch_optional(&mut **tx).await?.flatten())
    } else if status == TaskStatus::Interrupted {
        Some("RECONCILIATION_REQUIRED".into())
    } else {
        None
    };
    if status == TaskStatus::Queued {
        let enabled: Option<i64> =
            sqlx::query_scalar("SELECT enabled FROM queue_entries WHERE task_id=?")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?;
        if enabled == Some(0) {
            allowed_commands.push("run")
        } else {
            blocked_reason = sqlx::query_scalar::<_, Option<String>>(
                "SELECT blocked_reason FROM queue_entries WHERE task_id=?",
            )
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .flatten()
        }
    }
    if status == TaskStatus::Blocked {
        let active: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND status='BLOCKED')",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
        if active != 0 {
            allowed_commands = vec!["stop"];
        }
    }
    if status == TaskStatus::Blocked
        && matches!(
            blocked_reason.as_deref(),
            Some("MATERIAL_CHANGED" | "GOAL_STALE" | "SCOPE_DENIED" | "UNSAFE_WORKSPACE_PATH")
        )
    {
        allowed_commands.retain(|c| *c != "retry");
    }
    let allowed_commands = allowed_commands.into_iter().map(str::to_owned).collect();
    Ok(Task {
        id: id.into(),
        title: r.try_get("title")?,
        instructions: r.try_get("instructions")?,
        project_id: r.try_get("project_id")?,
        repository_ids: ids,
        execution,
        priority,
        start_mode,
        status,
        revision: r.try_get("revision")?,
        scope_feedback: r.try_get("scope_feedback")?,
        current_goal,
        effective_goal,
        allowed_commands,
        blocked_reason,
        progress_percent: if status == TaskStatus::Completed {
            100
        } else {
            0
        },
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
impl Database {
    pub async fn create_task(&self, mut input: TaskCreate, key: &str) -> Result<Task> {
        if !input.normalize() {
            return Err(CatalogError::Invalid);
        }
        let digest = catalog::hash(&input)?;
        // Resolve filesystem identity without holding a DB write transaction.
        let mut read = self.pool().begin().await?;
        if let Some(task) = catalog::replay(&mut read, "task.create", key, &digest).await? {
            return Ok(task);
        }
        let initial = selection(
            &mut read,
            &input.project_id,
            &input.repository_ids,
            &input.execution,
        )
        .await?;
        read.commit().await?;
        for r in &initial {
            let found = git::inspect(&r.canonical_path, &r.default_branch)
                .await
                .map_err(|_| CatalogError::Invalid)?;
            if found.root != r.canonical_path || found.common_dir_key != r.common_dir_key {
                return Err(CatalogError::Invalid);
            }
        }
        let mut tx = self.begin().await?;
        if let Some(task) = catalog::replay(&mut tx, "task.create", key, &digest).await? {
            return Ok(task);
        }
        let current = selection(
            &mut tx,
            &input.project_id,
            &input.repository_ids,
            &input.execution,
        )
        .await?;
        if current.iter().zip(&initial).any(|(a, b)| {
            a.id != b.id || a.revision != b.revision || a.common_dir_key != b.common_dir_key
        }) {
            return Err(CatalogError::Revision);
        }
        let id = catalog::id();
        let now = catalog::now();
        let (mode, agent, workflow) = input.execution.database_fields();
        sqlx::query("INSERT INTO tasks(id,project_id,title,instructions,mode,agent_version_id,workflow_version_id,priority,start_mode,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,'DRAFT',?,?)")
            .bind(&id).bind(&input.project_id).bind(&input.title).bind(&input.instructions).bind(mode).bind(agent).bind(workflow).bind(input.priority.as_str()).bind(input.start_mode.as_str()).bind(&now).bind(&now).execute(&mut *tx).await?;
        for r in current {
            sqlx::query(
                "INSERT INTO task_repositories(task_id,project_id,repository_id) VALUES(?,?,?)",
            )
            .bind(&id)
            .bind(&input.project_id)
            .bind(&r.id)
            .execute(&mut *tx)
            .await?;
        }
        let task = task_tx(&mut tx, &id).await?;
        task_record(
            &mut tx,
            &id,
            "task.created",
            1,
            AuditActor::Operator,
            json!({"revision":1,"status":"DRAFT"}),
        )
        .await?;
        catalog::save_replay(&mut tx, "task.create", key, &digest, &task).await?;
        tx.commit().await?;
        Ok(task)
    }
    pub async fn get_task(&self, id: &str) -> Result<CatalogDetail<Task>> {
        let mut tx = self.pool().begin().await?;
        let mut item = task_tx(&mut tx, id).await?;
        item.progress_percent =
            crate::execution_read::task_progress(&mut tx, id, item.status.as_str()).await?;
        let event_cursor = catalog::high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogDetail { item, event_cursor })
    }
    pub async fn list_tasks(&self, q: TaskQuery) -> Result<CatalogPage<Task>> {
        if q.project_id.as_ref().is_some_and(|id| !valid_id(id)) {
            return Err(CatalogError::Cursor);
        }
        let catalog = CatalogQuery {
            cursor: q.cursor,
            limit: q.limit,
            include_archived: false,
            q: q.q,
        };
        let (time, id) = catalog::cursor(&catalog)?.unwrap_or_default();
        let mut tx = self.pool().begin().await?;
        let text = catalog.q.as_deref().unwrap_or("");
        let status = q.status.map(TaskStatus::as_str);
        let ids:Vec<String>=sqlx::query_scalar("SELECT id FROM tasks WHERE (? IS NULL OR project_id=?) AND (? IS NULL OR status=?) AND (instr(lower(title),lower(?))>0 OR instr(lower(instructions),lower(?))>0) AND (?='' OR updated_at<? OR (updated_at=? AND id>?)) ORDER BY updated_at DESC,id LIMIT ?")
          .bind(&q.project_id).bind(&q.project_id).bind(status).bind(status).bind(text).bind(text).bind(&time).bind(&time).bind(&time).bind(&id).bind(catalog.limit+1).fetch_all(&mut *tx).await?;
        let mut items = Vec::with_capacity(ids.len());
        for id in ids {
            let mut item = task_tx(&mut tx, &id).await?;
            item.progress_percent =
                crate::execution_read::task_progress(&mut tx, &id, item.status.as_str()).await?;
            items.push(item);
        }
        let next_cursor = if items.len() > catalog.limit as usize {
            items.pop();
            let last = items.last().ok_or(CatalogError::Cursor)?;
            Some(catalog::next_cursor(&last.updated_at, &last.id)?)
        } else {
            None
        };
        let event_cursor = catalog::high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogPage {
            items,
            next_cursor,
            event_cursor,
        })
    }
}
