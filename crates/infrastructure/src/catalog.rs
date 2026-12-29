use crate::{Database, DbError, git};
use atm_application::{AuditActor, NewAudit, NewEvent, catalog::*};
use atm_domain::Id;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{SecondsFormat, Utc};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, Transaction, sqlite::SqliteRow};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("Invalid catalog input")]
    Invalid,
    #[error("Invalid list cursor or limit")]
    Cursor,
    #[error("Resource not found")]
    NotFound,
    #[error("Revision conflict")]
    Revision,
    #[error("Resource already exists")]
    Duplicate,
    #[error("Resource is archived or used by queued/active work")]
    InUse,
    #[error("Idempotency key reused with different input")]
    ReplayConflict,
    #[error("Goal is no longer current")]
    GoalStale,
    #[error("Approved material changed")]
    MaterialChanged,
    #[error("Runtime is unavailable")]
    RuntimeUnavailable,
    #[error("Effective Goal approval required")]
    ApprovalRequired,
    #[error("Read-only job limit reached")]
    JobLimit,
    #[error("Database unavailable")]
    Db(#[from] DbError),
    #[error("Database unavailable")]
    Sql(#[from] sqlx::Error),
    #[error("Invalid stored catalog data")]
    Json(#[from] serde_json::Error),
}
type Result<T> = std::result::Result<T, CatalogError>;
pub(crate) fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
pub(crate) fn id() -> String {
    Id::new().to_string()
}
pub(crate) fn name(value: &str) -> Result<String> {
    valid_name(value).ok_or(CatalogError::Invalid)
}
pub(crate) fn ensure_revision(actual: i64, expected: i64) -> Result<()> {
    if expected < 1 {
        Err(CatalogError::Invalid)
    } else if actual != expected {
        Err(CatalogError::Revision)
    } else {
        Ok(())
    }
}
pub(crate) fn active(archived: &Option<String>) -> Result<()> {
    if archived.is_some() {
        Err(CatalogError::InUse)
    } else {
        Ok(())
    }
}
pub(crate) fn unique(error: sqlx::Error) -> CatalogError {
    if error
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation())
    {
        CatalogError::Duplicate
    } else {
        error.into()
    }
}
pub(crate) fn hash<T: Serialize>(v: &T) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(v)?)))
}
pub(crate) async fn replay<T: DeserializeOwned>(
    tx: &mut Transaction<'_, Sqlite>,
    op: &str,
    key: &str,
    hash: &str,
) -> Result<Option<T>> {
    if let Some(row) = sqlx::query(
        "SELECT request_hash,response_json FROM idempotency_keys WHERE operation=? AND key=?",
    )
    .bind(op)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?
    {
        if row.try_get::<String, _>("request_hash")? != hash {
            return Err(CatalogError::ReplayConflict);
        }
        return Ok(Some(serde_json::from_str(
            &row.try_get::<String, _>("response_json")?,
        )?));
    }
    Ok(None)
}
pub(crate) async fn save_replay<T: Serialize>(
    tx: &mut Transaction<'_, Sqlite>,
    op: &str,
    key: &str,
    hash: &str,
    value: &T,
) -> Result<()> {
    save_replay_status(tx, op, key, hash, 201, value).await
}
pub(crate) async fn save_replay_status<T: Serialize>(
    tx: &mut Transaction<'_, Sqlite>,
    op: &str,
    key: &str,
    hash: &str,
    status: i64,
    value: &T,
) -> Result<()> {
    sqlx::query("INSERT INTO idempotency_keys(operation,key,request_hash,response_status,response_json,created_at) VALUES(?,?,?,?,?,?)")
        .bind(op).bind(key).bind(hash).bind(status).bind(serde_json::to_string(value)?).bind(now()).execute(&mut **tx).await?;
    Ok(())
}
pub(crate) async fn record(
    tx: &mut Transaction<'_, Sqlite>,
    entity: &str,
    kind: &str,
    revision: i64,
) -> Result<()> {
    let entity: Id = entity.parse().map_err(|_| CatalogError::Invalid)?;
    let payload = json!({"revision":revision});
    let mut event = NewEvent::new(kind, entity, payload.clone());
    event.revision = Some(revision);
    Database::append_event(tx, event).await?;
    Database::append_audit(
        tx,
        NewAudit {
            actor: AuditActor::Operator,
            event_type: kind.into(),
            entity_id: entity,
            correlation_id: Id::new(),
            payload,
        },
    )
    .await?;
    Ok(())
}
const PROJECT_SELECT: &str = "SELECT p.*, (SELECT count(*) FROM repositories r WHERE r.project_id=p.id AND r.archived_at IS NULL) AS repository_count, (SELECT count(*) FROM tasks t WHERE t.project_id=p.id) AS task_count FROM projects p";
fn project(row: SqliteRow) -> Result<Project> {
    Ok(Project {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        revision: row.try_get("revision")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        archived_at: row.try_get("archived_at")?,
        repository_count: row.try_get("repository_count")?,
        task_count: row.try_get("task_count")?,
    })
}
fn repository(row: SqliteRow) -> Result<Repository> {
    let archived_at: Option<String> = row.try_get("archived_at")?;
    let access_status = if archived_at.is_some() {
        AccessStatus::Archived
    } else {
        AccessStatus::Unavailable
    };
    Ok(Repository {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        name: row.try_get("name")?,
        canonical_path: row.try_get("canonical_path")?,
        common_dir_key: row.try_get("common_dir_key")?,
        default_branch: row.try_get("default_branch")?,
        checks: serde_json::from_str(&row.try_get::<String, _>("checks_json")?)?,
        revision: row.try_get("revision")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        archived_at,
        access_status,
    })
}
pub(crate) async fn project_tx(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<Project> {
    project(
        sqlx::query(&format!("{PROJECT_SELECT} WHERE p.id=?"))
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(CatalogError::NotFound)?,
    )
}
pub(crate) async fn repo_tx(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<Repository> {
    repository(
        sqlx::query("SELECT * FROM repositories WHERE id=?")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(CatalogError::NotFound)?,
    )
}
pub(crate) fn cursor(q: &CatalogQuery) -> Result<Option<(String, String)>> {
    if !(1..=100).contains(&q.limit) || q.q.as_ref().is_some_and(|s| s.len() > 200) {
        return Err(CatalogError::Cursor);
    }
    let Some(ref c) = q.cursor else {
        return Ok(None);
    };
    if c.len() > 512 {
        return Err(CatalogError::Cursor);
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(c)
        .map_err(|_| CatalogError::Cursor)?;
    let (time, id): (String, String) =
        serde_json::from_slice(&bytes).map_err(|_| CatalogError::Cursor)?;
    let parsed = chrono::DateTime::parse_from_rfc3339(&time).map_err(|_| CatalogError::Cursor)?;
    if parsed
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        != time
        || id.parse::<Id>().is_err()
    {
        return Err(CatalogError::Cursor);
    }
    Ok(Some((time, id)))
}
pub(crate) fn next_cursor(time: &str, id: &str) -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&(time, id))?))
}
pub(crate) async fn high_water(tx: &mut Transaction<'_, Sqlite>) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT COALESCE(MAX(seq),0) FROM events")
            .fetch_one(&mut **tx)
            .await?,
    )
}
async fn inspect_access(mut r: Repository) -> Repository {
    if r.archived_at.is_none() {
        r.access_status = match git::inspect(&r.canonical_path, &r.default_branch).await {
            Ok(identity)
                if identity.root == r.canonical_path
                    && identity.common_dir_key == r.common_dir_key =>
            {
                AccessStatus::Available
            }
            Ok(_) => AccessStatus::IdentityChanged,
            Err(_) => AccessStatus::Unavailable,
        };
    }
    r
}
async fn project_busy(tx: &mut Transaction<'_, Sqlite>, p: &str) -> Result<bool> {
    let busy:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tasks WHERE project_id=? AND status NOT IN ('COMPLETED','FAILED','STOPPED')) OR EXISTS(SELECT 1 FROM executions e JOIN tasks t ON t.id=e.task_id WHERE t.project_id=? AND e.status NOT IN ('COMPLETED','FAILED','STOPPED')) OR EXISTS(SELECT 1 FROM jobs j LEFT JOIN chat_sessions c ON c.id=j.chat_session_id LEFT JOIN tasks t ON t.id=j.task_id WHERE (c.project_id=? OR t.project_id=?) AND j.status IN ('QUEUED','RUNNING')) OR EXISTS(SELECT 1 FROM repositories r JOIN repo_locks l ON l.common_dir_key=r.common_dir_key WHERE r.project_id=?)")
      .bind(p).bind(p).bind(p).bind(p).bind(p).fetch_one(&mut **tx).await?;
    Ok(busy != 0)
}
async fn repo_busy(tx: &mut Transaction<'_, Sqlite>, r: &Repository) -> Result<bool> {
    let busy:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM repo_locks WHERE common_dir_key=?) OR EXISTS(SELECT 1 FROM task_repositories tr JOIN tasks t ON t.id=tr.task_id WHERE tr.repository_id=? AND t.status IN ('GENERATING_GOAL','QUEUED','RUNNING','VERIFYING','FIXING','AWAITING_ACCEPTANCE','BLOCKED','STOPPING','INTERRUPTED')) OR EXISTS(SELECT 1 FROM executions e JOIN task_repositories tr ON tr.task_id=e.task_id WHERE tr.repository_id=? AND e.status NOT IN ('COMPLETED','FAILED','STOPPED')) OR EXISTS(SELECT 1 FROM jobs j JOIN task_repositories tr ON tr.task_id=j.task_id WHERE tr.repository_id=? AND j.status IN ('QUEUED','RUNNING')) OR EXISTS(SELECT 1 FROM jobs j JOIN chat_sessions c ON c.id=j.chat_session_id JOIN json_each(c.selected_repos_json) sel WHERE sel.value=? AND j.status IN ('QUEUED','RUNNING'))")
      .bind(&r.common_dir_key).bind(&r.id).bind(&r.id).bind(&r.id).bind(&r.id).fetch_one(&mut **tx).await?;
    Ok(busy != 0)
}
async fn duplicate_repo(
    tx: &mut Transaction<'_, Sqlite>,
    project: &str,
    key: &str,
    path: &str,
    except: &str,
) -> Result<()> {
    let exists:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM repositories WHERE project_id=? AND (common_dir_key=? OR canonical_path=?) AND id<>?)").bind(project).bind(key).bind(path).bind(except).fetch_one(&mut **tx).await?;
    if exists != 0 {
        Err(CatalogError::Duplicate)
    } else {
        Ok(())
    }
}
impl Database {
    pub async fn create_project(&self, input: CreateProject, key: &str) -> Result<Project> {
        let digest = hash(&input)?;
        let mut tx = self.begin().await?;
        if let Some(p) = replay(&mut tx, "project.create", key, &digest).await? {
            return Ok(p);
        }
        let name = name(&input.name)?;
        let id = id();
        let at = now();
        sqlx::query("INSERT INTO projects(id,name,created_at,updated_at) VALUES(?,?,?,?)")
            .bind(&id)
            .bind(name)
            .bind(&at)
            .bind(&at)
            .execute(&mut *tx)
            .await
            .map_err(unique)?;
        let p = project_tx(&mut tx, &id).await?;
        record(&mut tx, &id, "project.created", p.revision).await?;
        save_replay(&mut tx, "project.create", key, &digest, &p).await?;
        tx.commit().await?;
        Ok(p)
    }
    pub async fn get_project(&self, id: &str) -> Result<CatalogDetail<Project>> {
        let mut tx = self.pool().begin().await?;
        let item = project_tx(&mut tx, id).await?;
        let event_cursor = high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogDetail { item, event_cursor })
    }
    pub async fn list_projects(&self, q: CatalogQuery) -> Result<CatalogPage<Project>> {
        let c = cursor(&q)?;
        let (time, id) = c.unwrap_or_default();
        let mut tx = self.pool().begin().await?;
        let rows=sqlx::query(&format!("{PROJECT_SELECT} WHERE (? OR p.archived_at IS NULL) AND instr(lower(p.name),lower(?))>0 AND (?='' OR p.updated_at<? OR (p.updated_at=? AND p.id>?)) ORDER BY p.updated_at DESC,p.id LIMIT ?"))
            .bind(q.include_archived).bind(q.q.as_deref().unwrap_or("")).bind(&time).bind(&time).bind(&time).bind(&id).bind(q.limit+1).fetch_all(&mut *tx).await?;
        let mut items = rows.into_iter().map(project).collect::<Result<Vec<_>>>()?;
        let next = if items.len() > q.limit as usize {
            items.pop();
            let last = items.last().ok_or(CatalogError::Cursor)?;
            Some(next_cursor(&last.updated_at, &last.id)?)
        } else {
            None
        };
        let event_cursor = high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogPage {
            items,
            next_cursor: next,
            event_cursor,
        })
    }
    pub async fn patch_project(&self, id: &str, input: PatchProject) -> Result<Project> {
        let mut tx = self.begin().await?;
        let old = project_tx(&mut tx, id).await?;
        ensure_revision(old.revision, input.revision)?;
        active(&old.archived_at)?;
        sqlx::query("UPDATE projects SET name=?,revision=revision+1,updated_at=? WHERE id=?")
            .bind(name(&input.name)?)
            .bind(now())
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(unique)?;
        let p = project_tx(&mut tx, id).await?;
        record(&mut tx, id, "project.updated", p.revision).await?;
        tx.commit().await?;
        Ok(p)
    }
    pub async fn archive_project(&self, id: &str, revision: i64) -> Result<()> {
        let mut tx = self.begin().await?;
        let old = project_tx(&mut tx, id).await?;
        ensure_revision(old.revision, revision)?;
        active(&old.archived_at)?;
        if project_busy(&mut tx, id).await? {
            return Err(CatalogError::InUse);
        }
        let at = now();
        sqlx::query(
            "UPDATE projects SET archived_at=?,updated_at=?,revision=revision+1 WHERE id=?",
        )
        .bind(&at)
        .bind(&at)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        record(&mut tx, id, "project.archived", revision + 1).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn create_repository(
        &self,
        project: &str,
        input: RepositoryInput,
        key: &str,
    ) -> Result<Repository> {
        let op = format!("repository.create:{project}");
        let digest = hash(&input)?;
        let mut tx = self.pool().begin().await?;
        if let Some(r) = replay(&mut tx, &op, key, &digest).await? {
            return Ok(r);
        }
        let p = project_tx(&mut tx, project).await?;
        active(&p.archived_at)?;
        tx.commit().await?;
        let id = id();
        let name = name(&input.name)?;
        let checks = validate_checks(input.checks, &id, &[]).ok_or(CatalogError::Invalid)?;
        let identity = git::inspect(&input.path, &input.default_branch)
            .await
            .map_err(|_| CatalogError::Invalid)?;
        let mut tx = self.begin().await?;
        if let Some(r) = replay(&mut tx, &op, key, &digest).await? {
            return Ok(r);
        }
        active(&project_tx(&mut tx, project).await?.archived_at)?;
        duplicate_repo(
            &mut tx,
            project,
            &identity.common_dir_key,
            &identity.root,
            &id,
        )
        .await?;
        let at = now();
        sqlx::query("INSERT INTO repositories(id,project_id,name,canonical_path,common_dir_key,default_branch,checks_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)")
            .bind(&id).bind(project).bind(name).bind(identity.root).bind(identity.common_dir_key).bind(input.default_branch).bind(serde_json::to_string(&checks)?).bind(&at).bind(&at).execute(&mut *tx).await.map_err(unique)?;
        let mut r = repo_tx(&mut tx, &id).await?;
        r.access_status = AccessStatus::Available;
        record(&mut tx, &id, "repository.created", r.revision).await?;
        save_replay(&mut tx, &op, key, &digest, &r).await?;
        tx.commit().await?;
        Ok(r)
    }
    pub async fn get_repository(&self, id: &str) -> Result<CatalogDetail<Repository>> {
        let mut tx = self.pool().begin().await?;
        let r = repo_tx(&mut tx, id).await?;
        let event_cursor = high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogDetail {
            item: inspect_access(r).await,
            event_cursor,
        })
    }
    pub async fn list_repositories(
        &self,
        project: &str,
        q: CatalogQuery,
    ) -> Result<CatalogPage<Repository>> {
        let c = cursor(&q)?;
        let (time, id) = c.unwrap_or_default();
        let mut tx = self.pool().begin().await?;
        project_tx(&mut tx, project).await?;
        let rows=sqlx::query("SELECT * FROM repositories WHERE project_id=? AND (? OR archived_at IS NULL) AND instr(lower(name),lower(?))>0 AND (?='' OR updated_at<? OR (updated_at=? AND id>?)) ORDER BY updated_at DESC,id LIMIT ?")
            .bind(project).bind(q.include_archived).bind(q.q.as_deref().unwrap_or("")).bind(&time).bind(&time).bind(&time).bind(&id).bind(q.limit+1).fetch_all(&mut *tx).await?;
        let mut items = rows
            .into_iter()
            .map(repository)
            .collect::<Result<Vec<_>>>()?;
        let next = if items.len() > q.limit as usize {
            items.pop();
            let last = items.last().ok_or(CatalogError::Cursor)?;
            Some(next_cursor(&last.updated_at, &last.id)?)
        } else {
            None
        };
        let event_cursor = high_water(&mut tx).await?;
        tx.commit().await?;
        // Bound concurrent subprocess probes; filesystem observations are not database fields.
        for chunk in items.chunks_mut(8) {
            let mut probes = tokio::task::JoinSet::new();
            for (i, item) in chunk.iter().cloned().enumerate() {
                probes.spawn(async move { (i, inspect_access(item).await) });
            }
            while let Some(result) = probes.join_next().await {
                let (i, r) = result.map_err(|_| CatalogError::Invalid)?;
                chunk[i] = r;
            }
        }
        Ok(CatalogPage {
            items,
            next_cursor: next,
            event_cursor,
        })
    }
    pub async fn patch_repository(&self, id: &str, input: PatchRepository) -> Result<Repository> {
        let revision = input.revision;
        let input = input.into_input();
        let mut read = self.pool().begin().await?;
        let old = repo_tx(&mut read, id).await?;
        ensure_revision(old.revision, revision)?;
        active(&old.archived_at)?;
        read.commit().await?;
        let name = name(&input.name)?;
        let checks = validate_checks(input.checks, id, &old.checks).ok_or(CatalogError::Invalid)?;
        let identity = git::inspect(&input.path, &input.default_branch)
            .await
            .map_err(|_| CatalogError::Invalid)?;
        let mut tx = self.begin().await?;
        let current = repo_tx(&mut tx, id).await?;
        ensure_revision(current.revision, revision)?;
        active(&current.archived_at)?;
        active(&project_tx(&mut tx, &current.project_id).await?.archived_at)?;
        if repo_busy(&mut tx, &current).await? {
            return Err(CatalogError::InUse);
        }
        duplicate_repo(
            &mut tx,
            &current.project_id,
            &identity.common_dir_key,
            &identity.root,
            id,
        )
        .await?;
        sqlx::query("UPDATE repositories SET name=?,canonical_path=?,common_dir_key=?,default_branch=?,checks_json=?,revision=revision+1,updated_at=? WHERE id=?")
            .bind(name).bind(identity.root).bind(identity.common_dir_key).bind(input.default_branch).bind(serde_json::to_string(&checks)?).bind(now()).bind(id).execute(&mut *tx).await.map_err(unique)?;
        let mut r = repo_tx(&mut tx, id).await?;
        r.access_status = AccessStatus::Available;
        record(&mut tx, id, "repository.updated", r.revision).await?;
        tx.commit().await?;
        Ok(r)
    }
    pub async fn archive_repository(&self, id: &str, revision: i64) -> Result<()> {
        let mut tx = self.begin().await?;
        let old = repo_tx(&mut tx, id).await?;
        ensure_revision(old.revision, revision)?;
        active(&old.archived_at)?;
        active(&project_tx(&mut tx, &old.project_id).await?.archived_at)?;
        if repo_busy(&mut tx, &old).await? {
            return Err(CatalogError::InUse);
        }
        let at = now();
        sqlx::query(
            "UPDATE repositories SET archived_at=?,updated_at=?,revision=revision+1 WHERE id=?",
        )
        .bind(&at)
        .bind(&at)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        record(&mut tx, id, "repository.archived", revision + 1).await?;
        tx.commit().await?;
        Ok(())
    }
}
