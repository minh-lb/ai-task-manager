use atm_application::{Event, EventPage, NewAudit, NewEvent};
use atm_domain::Id;
use chrono::{SecondsFormat, Utc};
use fs2::FileExt;
use sqlx::{
    Row, Sqlite, SqlitePool, Transaction,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

/// Owns the exclusive process lock for a private local data directory.
pub struct DataDirectory {
    path: PathBuf,
    _lock: File,
}
impl DataDirectory {
    pub fn open(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            if !path.exists() {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true).mode(0o700);
                builder.create(path)?;
            }
            let meta = fs::symlink_metadata(path)?;
            if !meta.is_dir()
                || meta.uid() != effective_uid()
                || meta.permissions().mode() & 0o077 != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "data directory must be private and owned by the operator",
                ));
            }
            let path = path.canonicalize()?;
            let lock = private_file(&path.join("instance.lock"))?;
            FileExt::try_lock_exclusive(&lock)?;
            Ok(Self { path, _lock: lock })
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported platform",
            ))
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}
#[cfg(unix)]
fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no pointer and has no memory or lifetime requirements.
    unsafe { libc::geteuid() }
}
#[cfg(unix)]
fn private_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file()
        || m.uid() != effective_uid()
        || m.permissions().mode() & 0o077 != 0
        || m.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe data file",
        ));
    }
    Ok(file)
}
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database unavailable")]
    Sql(#[from] sqlx::Error),
    #[error("migration failed")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("data directory unavailable")]
    Io(#[from] io::Error),
    #[error("Execution recovery failed")]
    ExecutionRecovery,
    #[error("Goal job recovery failed")]
    GoalRecovery,
    #[error("invalid event cursor or limit")]
    Cursor,
    #[error("invalid persisted event")]
    Json(#[from] serde_json::Error),
}
#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
    secrets: secrets::SecretStore,
    data_root: PathBuf,
    data_root_key: String,
    tool_gate: std::sync::Arc<tokio::sync::Mutex<()>>,
    goal_slots: std::sync::Arc<tokio::sync::Semaphore>,
    pi_runtime: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<pi_launcher::RuntimeBundle>>>,
}
impl Database {
    pub async fn open(dir: &Path) -> Result<Self, DbError> {
        let path = dir.join("atm.sqlite3");
        #[cfg(unix)]
        drop(private_file(&path)?);
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        sqlx::migrate!("../../migrations").run(&pool).await?;
        let secrets = secrets::SecretStore::open(dir)?;
        let db = Self {
            pool,
            secrets,
            data_root: dir.canonicalize()?,
            data_root_key: workspace_git::workspace_key(&dir.canonicalize()?).map_err(|_| {
                DbError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "unsafe data root",
                ))
            })?,
            tool_gate: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            goal_slots: std::sync::Arc::new(tokio::sync::Semaphore::new(2)),
            pi_runtime: std::sync::Arc::new(std::sync::OnceLock::new()),
        };
        db.initialize_settings().await?;
        db.initialize_policies().await?;
        db.reconcile_secrets().await?;
        db.reconcile_goal_jobs()
            .await
            .map_err(|_| DbError::GoalRecovery)?;
        db.reconcile_chat_jobs()
            .await
            .map_err(|_| DbError::GoalRecovery)?;
        db.interrupt_uncertain_executions()
            .await
            .map_err(|_| DbError::ExecutionRecovery)?;
        db.interrupt_sandbox_jobs()
            .await
            .map_err(|_| DbError::ExecutionRecovery)?;
        Ok(db)
    }
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
    pub async fn begin(&self) -> Result<Transaction<'_, Sqlite>, DbError> {
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }
    pub async fn close(&self) {
        self.pool.close().await
    }
    pub async fn integrity(&self) -> Result<String, DbError> {
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&self.pool)
            .await?;
        if !sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&self.pool)
            .await?
            .is_empty()
        {
            return Ok("foreign key violation".into());
        }
        Ok(integrity)
    }
    pub async fn ready(&self) -> Result<(), DbError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }
    pub async fn append_audit(
        tx: &mut Transaction<'_, Sqlite>,
        audit: NewAudit,
    ) -> Result<(), DbError> {
        sqlx::query("INSERT INTO audit_events(id,actor,event_type,entity_id,correlation_id,payload_json,created_at) VALUES(?,?,?,?,?,?,?)")
            .bind(Id::new().to_string()).bind(audit.actor.as_str()).bind(audit.event_type)
            .bind(audit.entity_id.to_string()).bind(audit.correlation_id.to_string())
            .bind(serde_json::to_string(&audit.payload)?).bind(Utc::now().to_rfc3339_opts(SecondsFormat::Millis,true))
            .execute(&mut **tx).await?;
        Ok(())
    }
    pub async fn append_event(
        tx: &mut Transaction<'_, Sqlite>,
        event: NewEvent,
    ) -> Result<i64, DbError> {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let inserted=sqlx::query("INSERT INTO events(event_id,type,entity_id,task_id,execution_id,step_run_id,revision,payload_json,created_at) VALUES(?,?,?,?,?,?,?,?,?)")
            .bind(Id::new().to_string()).bind(event.event_type).bind(event.entity_id.to_string())
            .bind(event.task_id.map(|v|v.to_string())).bind(event.execution_id.map(|v|v.to_string()))
            .bind(event.step_run_id.map(|v|v.to_string())).bind(event.revision).bind(serde_json::to_string(&event.payload)?).bind(now)
            .execute(&mut **tx).await?;
        Ok(inserted.last_insert_rowid())
    }
    pub async fn events(&self, after: i64, limit: i64) -> Result<EventPage, DbError> {
        if after < 0 || !(1..=100).contains(&limit) {
            return Err(DbError::Cursor);
        }
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT COALESCE(MIN(seq),0) AS oldest, COALESCE(MAX(seq),0) AS latest FROM events",
        )
        .fetch_one(&mut *tx)
        .await?;
        let (oldest, latest): (i64, i64) = (row.try_get("oldest")?, row.try_get("latest")?);
        if after > latest || (oldest > 1 && after < oldest - 1) {
            return Err(DbError::Cursor);
        }
        let rows=sqlx::query("SELECT seq,event_id,type,entity_id,task_id,execution_id,step_run_id,revision,payload_json,created_at FROM events WHERE seq>? ORDER BY seq LIMIT ?")
            .bind(after).bind(limit).fetch_all(&mut *tx).await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            items.push(Event {
                seq: row.try_get("seq")?,
                event_id: row.try_get("event_id")?,
                event_type: row.try_get("type")?,
                entity_id: row.try_get("entity_id")?,
                task_id: row.try_get("task_id")?,
                execution_id: row.try_get("execution_id")?,
                step_run_id: row.try_get("step_run_id")?,
                revision: row.try_get("revision")?,
                payload: serde_json::from_str(&row.try_get::<String, _>("payload_json")?)?,
                time: row.try_get("created_at")?,
            });
        }
        let next_cursor = items.last().map_or(after, |e| e.seq);
        tx.commit().await?;
        Ok(EventPage {
            items,
            next_cursor,
            oldest_cursor: oldest,
            latest_cursor: latest,
        })
    }
}

pub mod catalog;
pub mod git;

mod secrets;
pub mod settings;

pub mod definitions;

pub mod tasks;

pub mod broker;
mod broker_fs;
pub mod docker_check;
pub mod goal_material;
pub mod goal_versions;
pub mod sandbox;
pub mod scheduler;
pub mod workflow;
pub mod workspace;
mod workspace_git;

pub mod pi_rpc;

pub mod pi_launcher;

pub mod pi_bridge;

pub mod readonly_git;

pub mod process_identity;

mod acceptance;
pub mod backup;
pub mod candidate;
pub mod check_runtime;
mod cleanup;
pub mod coordinator;
pub mod job_runtime;
mod reconcile;
mod repair;
pub use repair::CorrectiveRepair;
mod review_evidence;
pub mod step_runtime;
mod verification;

pub mod chat;

mod execution_read;
