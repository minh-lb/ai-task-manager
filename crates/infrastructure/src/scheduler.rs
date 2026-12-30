//! Internal durable claim boundary. No HTTP route, background dispatch, process or filesystem write.
//! The coordinator must establish runtime and sandbox readiness before invoking this interface.
use crate::{
    Database,
    catalog::{self, CatalogError},
    goal_material::{self, unchanged_git},
    goal_versions::{require_material, version},
    tasks::{task_record, task_tx},
};
use atm_application::{
    AuditActor, NewAudit, NewEvent,
    goals::{GoalEnvelope, GoalSource, GoalVersion},
    settings::GeneralSettings,
    tasks::{Task, TaskStatus},
};
use atm_domain::Id;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
use std::{collections::HashSet, path::PathBuf};
type Result<T> = std::result::Result<T, CatalogError>;

#[derive(PartialEq, Eq)]
struct QueueCandidate {
    task_id: String,
    goal_id: String,
    goal_hash: String,
    revision: i64,
    enabled: bool,
}
pub struct ClaimedRepository {
    pub repository_id: String,
    pub canonical_path: String,
    pub common_dir_key: String,
    pub source_branch: String,
    pub base_commit: String,
    pub working_branch: String,
    pub workspace_path: PathBuf,
}
pub struct Claim {
    pub id: String,
    pub task_id: String,
    pub goal_id: String,
    pub goal_hash: String,
    pub run_number: i64,
    pub claim_token: String,
    pub envelope: GoalEnvelope,
    pub repositories: Vec<ClaimedRepository>,
}
fn utc(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Millis, true)
}
pub(crate) async fn capacity(tx: &mut Transaction<'_, Sqlite>) -> Result<bool> {
    let raw: String = sqlx::query_scalar("SELECT value_json FROM settings WHERE key='general'")
        .fetch_one(&mut **tx)
        .await?;
    let settings: GeneralSettings = serde_json::from_str(&raw)?;
    if !settings.valid() {
        return Err(CatalogError::Invalid);
    }
    // Idle acceptance/block may release a slot ONLY after all external writers stopped.
    let occupied:i64=sqlx::query_scalar("SELECT count(*) FROM executions WHERE status IN ('PREPARING','RUNNING','VERIFYING','FIXING','STOPPING') OR (status IN ('INTERRUPTED','BLOCKED','AWAITING_ACCEPTANCE') AND stopped_confirmed=0)").fetch_one(&mut **tx).await?;
    Ok(occupied < settings.concurrency)
}
async fn queue(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    now: &str,
) -> Result<Option<QueueCandidate>> {
    let row=sqlx::query("SELECT q.task_id,q.goal_id,q.goal_hash,q.enabled,t.revision FROM queue_entries q JOIN tasks t ON t.id=q.task_id WHERE q.task_id=? AND t.status='QUEUED' AND q.enabled=1 AND julianday(q.not_before)<=julianday(?)").bind(id).bind(now).fetch_optional(&mut **tx).await?;
    row.map(|r| {
        Ok(QueueCandidate {
            task_id: r.try_get("task_id")?,
            goal_id: r.try_get("goal_id")?,
            goal_hash: r.try_get("goal_hash")?,
            revision: r.try_get("revision")?,
            enabled: r.try_get::<i64, _>("enabled")? == 1,
        })
    })
    .transpose()
}
async fn current_approval(
    tx: &mut Transaction<'_, Sqlite>,
    candidate: &QueueCandidate,
    t: &Task,
) -> Result<GoalVersion> {
    let current = t
        .current_goal
        .as_ref()
        .filter(|g| g.approved && g.id == candidate.goal_id && g.hash == candidate.goal_hash)
        .ok_or(CatalogError::GoalStale)?;
    if t.revision != candidate.revision
        || t.status != TaskStatus::Queued
        || !t
            .effective_goal
            .as_ref()
            .is_some_and(|g| g.id == current.id && g.hash == current.hash && g.approved)
    {
        return Err(CatalogError::GoalStale);
    }
    let v = version(tx, &t.id, current.version).await?;
    if !v.current
        || !v.approved
        || v.id != candidate.goal_id
        || v.hash != candidate.goal_hash
        || v.source == GoalSource::DevelopmentFixture
        || !v.envelope.goal.questions.is_empty()
    {
        return Err(CatalogError::GoalStale);
    }
    let approved: i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM goal_approvals WHERE task_id=? AND goal_id=? AND content_hash=? AND actor='operator')").bind(&t.id).bind(&v.id).bind(&v.hash).fetch_one(&mut **tx).await?;
    if approved != 1 {
        return Err(CatalogError::GoalStale);
    }
    Ok(v)
}
async fn lock_available(tx: &mut Transaction<'_, Sqlite>, goal: &GoalEnvelope) -> Result<bool> {
    let mut seen = HashSet::new();
    for r in &goal.repositories {
        if !seen.insert(&r.common_dir_key) {
            return Err(CatalogError::Invalid);
        }
        let exists: i64 =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM repo_locks WHERE common_dir_key=?)")
                .bind(&r.common_dir_key)
                .fetch_one(&mut **tx)
                .await?;
        if exists != 0 {
            return Ok(false);
        }
    }
    Ok(!seen.is_empty())
}
async fn block(
    tx: &mut Transaction<'_, Sqlite>,
    candidate: &QueueCandidate,
    reason: &str,
    now: &str,
) -> Result<()> {
    // Existing queue trigger requires a current approved QUEUED task. Disable before transition.
    sqlx::query("UPDATE queue_entries SET enabled=0,blocked_reason=? WHERE task_id=?")
        .bind(reason)
        .bind(&candidate.task_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE tasks SET status='BLOCKED',revision=revision+1,updated_at=? WHERE id=?")
        .bind(now)
        .bind(&candidate.task_id)
        .execute(&mut **tx)
        .await?;
    task_record(
        tx,
        &candidate.task_id,
        "task.dispatch_blocked",
        candidate.revision + 1,
        AuditActor::System,
        json!({"reason":reason}),
    )
    .await
}
pub(crate) async fn execution_record(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &str,
    execution_id: &str,
    revision: i64,
    kind: &str,
    payload: serde_json::Value,
) -> Result<()> {
    let task: Id = task_id.parse().map_err(|_| CatalogError::Invalid)?;
    let eid: Id = execution_id.parse().map_err(|_| CatalogError::Invalid)?;
    let mut e = NewEvent::new(kind, eid, payload.clone());
    e.task_id = Some(task);
    e.execution_id = Some(eid);
    e.revision = Some(revision);
    Database::append_event(tx, e).await?;
    Database::append_audit(
        tx,
        NewAudit {
            actor: AuditActor::System,
            event_type: kind.into(),
            entity_id: eid,
            correlation_id: Id::new(),
            payload,
        },
    )
    .await?;
    Ok(())
}
impl Database {
    pub(crate) fn claim_paths(
        &self,
        id: &str,
        goal: &GoalEnvelope,
    ) -> Result<Vec<ClaimedRepository>> {
        let mut paths = Vec::new();
        for repo in &goal.repositories {
            let parsed: Id = repo
                .repository_id
                .parse()
                .map_err(|_| CatalogError::Invalid)?;
            if parsed.to_string() != repo.repository_id {
                return Err(CatalogError::Invalid);
            }
            let source = std::path::Path::new(&repo.canonical_path);
            // Manager data/credentials must never be inside a registered source or vice versa.
            if source.starts_with(&self.data_root) || self.data_root.starts_with(source) {
                return Err(CatalogError::Invalid);
            }
            paths.push(ClaimedRepository {
                repository_id: repo.repository_id.clone(),
                canonical_path: repo.canonical_path.clone(),
                common_dir_key: repo.common_dir_key.clone(),
                source_branch: repo.source_branch.clone(),
                base_commit: repo.base_commit.clone(),
                working_branch: format!("atm/{id}/{}", repo.repository_id),
                workspace_path: self
                    .data_root
                    .join("workspaces")
                    .join(id)
                    .join(&repo.repository_id),
            });
        }
        paths.sort_by(|a, b| a.common_dir_key.cmp(&b.common_dir_key));
        Ok(paths)
    }
    /// Claim at most one eligible task; concurrent callers revalidate capacity and locks inside
    /// BEGIN IMMEDIATE. The clock is supplied by the trusted coordinator for deterministic tests.
    pub async fn claim_next(&self, now: DateTime<Utc>) -> Result<Option<Claim>> {
        self.claim_next_inner(now, false).await
    }
    pub(crate) async fn dispatch_capacity_available(&self) -> Result<bool> {
        let mut tx = self.pool().begin().await?;
        let available = capacity(&mut tx).await?;
        tx.commit().await?;
        Ok(available)
    }
    pub(crate) async fn claim_next_production(&self, now: DateTime<Utc>) -> Result<Option<Claim>> {
        self.claim_next_inner(now, true).await
    }
    async fn claim_next_inner(
        &self,
        now: DateTime<Utc>,
        production: bool,
    ) -> Result<Option<Claim>> {
        let timestamp = utc(now);
        let mut read = self.pool().begin().await?;
        if !capacity(&mut read).await? {
            return Ok(None);
        }
        // Snapshot candidate ordering, then recheck individual eligibility at commit.
        let ids:Vec<String>=sqlx::query_scalar("SELECT q.task_id FROM queue_entries q JOIN tasks t ON t.id=q.task_id WHERE q.enabled=1 AND t.status='QUEUED' AND julianday(q.not_before)<=julianday(?) ORDER BY min(2,q.priority+max(0,CAST((unixepoch(?)-unixepoch(q.enqueued_at))/1800 AS INTEGER))) DESC,julianday(q.enqueued_at),q.task_id").bind(&timestamp).bind(&timestamp).fetch_all(&mut *read).await?;
        read.commit().await?;
        for task_id in ids {
            let mut read = self.pool().begin().await?;
            if !capacity(&mut read).await? {
                return Ok(None);
            }
            let Some(candidate) = queue(&mut read, &task_id, &timestamp).await? else {
                continue;
            };
            let t = task_tx(&mut read, &task_id).await?;
            let v = match current_approval(&mut read, &candidate, &t).await {
                Ok(v) => v,
                Err(CatalogError::GoalStale | CatalogError::NotFound | CatalogError::Invalid) => {
                    read.commit().await?;
                    let mut tx = self.begin().await?;
                    if queue(&mut tx, &task_id, &timestamp).await?.as_ref() == Some(&candidate) {
                        block(&mut tx, &candidate, "GOAL_STALE", &timestamp).await?;
                    }
                    tx.commit().await?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if !lock_available(&mut read, &v.envelope).await? {
                continue;
            }
            read.commit().await?;
            let execution_id = catalog::id();
            let paths = self.claim_paths(&execution_id, &v.envelope);
            let ctx = v.envelope.context();
            // No write transaction while inspecting Git/FS. No fetch, checkout or provisioning.
            let preflight = if paths.is_err() {
                Some("UNSAFE_WORKSPACE_PATH")
            } else if !unchanged_git(&ctx).await {
                Some("MATERIAL_CHANGED")
            } else if goal_material::validate_committed_scope(&v.envelope)
                .await
                .is_err()
            {
                Some("SCOPE_DENIED")
            } else {
                None
            };
            let mut tx = self.begin().await?;
            if !capacity(&mut tx).await? {
                return Ok(None);
            }
            if queue(&mut tx, &task_id, &timestamp).await?.as_ref() != Some(&candidate) {
                continue;
            }
            let current = task_tx(&mut tx, &task_id).await?;
            let confirmed = match current_approval(&mut tx, &candidate, &current).await {
                Ok(v) => v,
                Err(CatalogError::GoalStale | CatalogError::NotFound | CatalogError::Invalid) => {
                    block(&mut tx, &candidate, "GOAL_STALE", &timestamp).await?;
                    tx.commit().await?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if confirmed.hash != v.hash {
                return Err(CatalogError::GoalStale);
            }
            if let Some(reason) = preflight {
                block(&mut tx, &candidate, reason, &timestamp).await?;
                tx.commit().await?;
                continue;
            }
            match require_material(&mut tx, &current, &ctx).await {
                Ok(()) => {}
                Err(CatalogError::MaterialChanged) => {
                    block(&mut tx, &candidate, "MATERIAL_CHANGED", &timestamp).await?;
                    tx.commit().await?;
                    continue;
                }
                Err(e) => return Err(e),
            }
            if production {
                let mut available = self.pi_runtime.get().is_some();
                for provider in &v.envelope.policies.providers {
                    if self
                        .selected_provider_revision(&mut tx, provider)
                        .await
                        .is_err()
                    {
                        available = false;
                        break;
                    }
                }
                if !available {
                    block(&mut tx, &candidate, "PROVIDER_UNAVAILABLE", &timestamp).await?;
                    tx.commit().await?;
                    continue;
                }
            }
            if !lock_available(&mut tx, &v.envelope).await? {
                continue;
            }
            let unresolved:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND (status NOT IN ('STOPPED','FAILED','COMPLETED') OR stopped_confirmed=0 OR EXISTS(SELECT 1 FROM repo_locks WHERE execution_id=executions.id)))").bind(&task_id).fetch_one(&mut *tx).await?;
            if unresolved != 0 {
                continue;
            }
            let paths = paths?;
            let run: i64 = sqlx::query_scalar(
                "SELECT coalesce(max(run_number),0)+1 FROM executions WHERE task_id=?",
            )
            .bind(&task_id)
            .fetch_one(&mut *tx)
            .await?;
            let token = catalog::id();
            sqlx::query("INSERT INTO executions(id,task_id,goal_id,goal_hash,run_number,snapshot_json,status,claim_token,heartbeat_at,created_at,updated_at) VALUES(?,?,?,?,?,?,'PREPARING',?,?,?,?)")
                .bind(&execution_id).bind(&task_id).bind(&v.id).bind(&v.hash).bind(run).bind(serde_json::to_string(&v.envelope)?).bind(&token).bind(&timestamp).bind(&timestamp).bind(&timestamp).execute(&mut *tx).await?;
            for r in &paths {
                sqlx::query("INSERT INTO repo_locks(common_dir_key,execution_id,claim_token,acquired_at,heartbeat_at) VALUES(?,?,?,?,?)").bind(&r.common_dir_key).bind(&execution_id).bind(&token).bind(&timestamp).bind(&timestamp).execute(&mut *tx).await?;
                sqlx::query("INSERT INTO execution_repositories(execution_id,repository_id,canonical_path,common_dir_key,source_branch,base_commit,working_branch,workspace_path,provisioning_status) VALUES(?,?,?,?,?,?,?,?,'PENDING')")
                    .bind(&execution_id).bind(&r.repository_id).bind(&r.canonical_path).bind(&r.common_dir_key).bind(&r.source_branch).bind(&r.base_commit).bind(&r.working_branch).bind(r.workspace_path.to_str().ok_or(CatalogError::Invalid)?).execute(&mut *tx).await?;
            }
            sqlx::query("DELETE FROM queue_entries WHERE task_id=?")
                .bind(&task_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE tasks SET status='RUNNING',revision=revision+1,updated_at=? WHERE id=?",
            )
            .bind(&timestamp)
            .bind(&task_id)
            .execute(&mut *tx)
            .await?;
            execution_record(&mut tx,&task_id,&execution_id,1,"execution.claimed",json!({"taskId":task_id,"taskRevision":candidate.revision+1,"goalId":v.id,"goalHash":v.hash,"runNumber":run,"status":"PREPARING"})).await?;
            tx.commit().await?;
            return Ok(Some(Claim {
                id: execution_id,
                task_id,
                goal_id: v.id,
                goal_hash: v.hash,
                run_number: run,
                claim_token: token,
                envelope: v.envelope,
                repositories: paths,
            }));
        }
        Ok(None)
    }
    /// A heartbeat is a fenced observation, never a lease that can authorize lock stealing.
    pub async fn heartbeat_claim(&self, id: &str, token: &str, now: DateTime<Utc>) -> Result<bool> {
        let timestamp = utc(now);
        let mut tx = self.begin().await?;
        let n=sqlx::query("UPDATE executions SET heartbeat_at=? WHERE id=? AND claim_token=? AND status IN ('PREPARING','RUNNING','VERIFYING','FIXING','STOPPING') AND (heartbeat_at IS NULL OR julianday(heartbeat_at)<=julianday(?))").bind(&timestamp).bind(id).bind(token).bind(&timestamp).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Ok(false);
        }
        let expected: i64 =
            sqlx::query_scalar("SELECT count(*) FROM execution_repositories WHERE execution_id=?")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        let locks = sqlx::query(
            "UPDATE repo_locks SET heartbeat_at=? WHERE execution_id=? AND claim_token=?",
        )
        .bind(&timestamp)
        .bind(id)
        .bind(token)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if expected <= 0 || locks != expected as u64 {
            return Ok(false);
        }
        tx.commit().await?;
        Ok(true)
    }
    /// Startup cannot infer process death from a previous claim or elapsed heartbeat.
    /// Keep exact locks and snapshots. Only later explicit reconciliation may release them.
    pub(crate) async fn interrupt_uncertain_executions(&self) -> Result<()> {
        let now = catalog::now();
        let mut tx = self.begin().await?;
        let rows=sqlx::query("SELECT id,task_id,revision FROM executions WHERE status IN ('PREPARING','RUNNING','VERIFYING','FIXING','STOPPING') OR (status IN ('BLOCKED','AWAITING_ACCEPTANCE') AND stopped_confirmed=0)").fetch_all(&mut *tx).await?;
        for row in rows {
            let eid: String = row.try_get("id")?;
            let id: String = row.try_get("task_id")?;
            let t = task_tx(&mut tx, &id).await?;
            let execution_revision: i64 = row.try_get("revision")?;
            sqlx::query("UPDATE executions SET status='INTERRUPTED',failure_reason='PROCESS_RESTART',revision=revision+1,updated_at=? WHERE id=?").bind(&now).bind(&eid).execute(&mut *tx).await?;
            sqlx::query(
                "UPDATE tasks SET status='INTERRUPTED',revision=revision+1,updated_at=? WHERE id=?",
            )
            .bind(&now)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            execution_record(
                &mut tx,
                &id,
                &eid,
                execution_revision + 1,
                "execution.interrupted",
                json!({"reason":"PROCESS_RESTART","locksRetained":true,"taskRevision":t.revision+1}),
            )
            .await?;
        }
        sqlx::query("UPDATE executions SET coordinator_released=1 WHERE status IN ('BLOCKED','AWAITING_ACCEPTANCE') AND stopped_confirmed=1 AND coordinator_released=0").execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}
