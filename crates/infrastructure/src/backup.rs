//! Offline owner-private backup bundles. Restored worktrees are inert exports,
//! not reauthorized execution workspaces; existing targets are never replaced.
use crate::{DataDirectory, catalog, workspace_git};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Connection, Row, SqliteConnection, sqlite::SqliteConnectOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
const MAX_BYTES: u64 = 20 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 500_000;
const MAX_MANIFEST: u64 = 64 * 1024 * 1024;
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("Backup or restore path is unsafe, invalid or already exists")]
    Unsafe,
    #[error("Stop the manager and reconcile all uncertain runs/jobs before backup or restore")]
    Active,
    #[error(
        "SQLite migration ledger, schema, integrity or foreign keys do not match the supported snapshot"
    )]
    Schema,
    #[error("Backup manifest or referenced artifact is incomplete or has changed")]
    Integrity,
    #[error("Backup exceeds the supported bounded file/byte/manifest limits")]
    Limit,
    #[error("Backup filesystem unavailable: {0}")]
    Io(#[from] io::Error),
    #[error("Backup database unavailable: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("Backup migration unavailable: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("Backup metadata invalid")]
    Json(#[from] serde_json::Error),
    #[error("Restored transaction unavailable")]
    Catalog(#[from] catalog::CatalogError),
}
type Result<T> = std::result::Result<T, BackupError>;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    path: String,
    bytes: u64,
    sha256: Option<String>,
    executable: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema: u32,
    created_at: String,
    credentials_included: bool,
    migrations: Vec<i64>,
    entries: Vec<Entry>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSummary {
    pub credentials_included: bool,
    pub entries: usize,
    pub bytes: u64,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreSummary {
    pub credentials_included: bool,
    pub disabled_queue_entries: u64,
    pub cleared_credentials: u64,
    pub inert_workspace_copies: bool,
}
struct Budget {
    entries: Vec<Entry>,
    bytes: u64,
    metadata: usize,
}
impl Budget {
    fn new() -> Self {
        Self {
            entries: vec![],
            bytes: 0,
            metadata: 0,
        }
    }
    fn push(&mut self, e: Entry) -> Result<()> {
        self.bytes = self
            .bytes
            .checked_add(e.bytes)
            .filter(|n| *n <= MAX_BYTES)
            .ok_or(BackupError::Limit)?;
        if self.entries.len() >= MAX_ENTRIES {
            return Err(BackupError::Limit);
        }
        self.metadata = self
            .metadata
            .checked_add(e.path.len() + 160)
            .filter(|n| *n <= MAX_MANIFEST as usize)
            .ok_or(BackupError::Limit)?;
        self.entries.push(e);
        Ok(())
    }
    fn sort(&mut self) {
        self.entries.sort_by(|a, b| a.path.cmp(&b.path));
    }
}
fn exists(p: &Path) -> Result<bool> {
    match fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn private_dir(p: &Path) -> Result<PathBuf> {
    let m = fs::symlink_metadata(p)?;
    if !m.is_dir() || m.uid() != crate::effective_uid() || m.permissions().mode() & 0o077 != 0 {
        return Err(BackupError::Unsafe);
    }
    Ok(p.canonicalize()?)
}
fn create_dir(p: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(p)?;
    Ok(())
}
fn safe_name(n: &str) -> bool {
    !n.is_empty()
        && !matches!(n, "." | "..")
        && n.len() <= 255
        && !n.contains(['/', '\\'])
        && !n.chars().any(char::is_control)
}
fn safe_rel(p: &str) -> bool {
    p.len() <= 4096 && p.split('/').all(safe_name)
}
fn same(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
fn file_entry(
    src: &Path,
    dest: Option<&Path>,
    relative: &str,
    dev: u64,
    budget: &mut Budget,
) -> Result<()> {
    if !safe_rel(relative) {
        return Err(BackupError::Unsafe);
    }
    let before = fs::symlink_metadata(src)?;
    if !before.is_file()
        || before.uid() != crate::effective_uid()
        || before.nlink() != 1
        || before.dev() != dev
        || before.len() > MAX_BYTES.saturating_sub(budget.bytes)
    {
        return Err(BackupError::Unsafe);
    }
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(src)?;
    let opened = input.metadata()?;
    if !same(&before, &opened) || !opened.is_file() || opened.nlink() != 1 {
        return Err(BackupError::Unsafe);
    }
    let executable = opened.permissions().mode() & 0o111 != 0;
    let mut output = dest
        .map(|p| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(libc::O_NOFOLLOW)
                .mode(if executable { 0o700 } else { 0o600 })
                .open(p)
        })
        .transpose()?;
    let mut hash = Sha256::new();
    let mut read = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        read = read
            .checked_add(n as u64)
            .filter(|v| *v <= before.len())
            .ok_or(BackupError::Integrity)?;
        hash.update(&buf[..n]);
        if let Some(o) = &mut output {
            o.write_all(&buf[..n])?;
        }
    }
    if read != before.len()
        || !same(&before, &input.metadata()?)
        || !same(&before, &fs::symlink_metadata(src)?)
    {
        return Err(BackupError::Integrity);
    }
    if let Some(o) = output {
        o.sync_all()?;
    }
    budget.push(Entry {
        path: relative.into(),
        bytes: read,
        sha256: Some(format!("{:x}", hash.finalize())),
        executable,
    })
}
fn copy_node(
    src: &Path,
    dest: &Path,
    relative: &str,
    dev: u64,
    depth: usize,
    budget: &mut Budget,
) -> Result<()> {
    if depth > 128 || !safe_rel(relative) {
        return Err(BackupError::Unsafe);
    }
    let m = fs::symlink_metadata(src)?;
    if m.uid() != crate::effective_uid() || m.dev() != dev {
        return Err(BackupError::Unsafe);
    }
    if m.is_dir() {
        create_dir(dest)?;
        budget.push(Entry {
            path: relative.into(),
            bytes: 0,
            sha256: None,
            executable: false,
        })?;
        let mut aliases = BTreeSet::new();
        for e in fs::read_dir(src)? {
            let e = e?;
            let n = e
                .file_name()
                .into_string()
                .map_err(|_| BackupError::Unsafe)?;
            if !safe_name(&n) || !aliases.insert(atm_application::goals::portable_alias(&n)) {
                return Err(BackupError::Unsafe);
            }
            copy_node(
                &e.path(),
                &dest.join(&n),
                &format!("{relative}/{n}"),
                dev,
                depth + 1,
                budget,
            )?;
        }
        let after = fs::symlink_metadata(src)?;
        if !same(&m, &after) || !after.is_dir() {
            return Err(BackupError::Integrity);
        }
        File::open(dest)?.sync_all()?;
    } else {
        file_entry(src, Some(dest), relative, dev, budget)?;
    }
    Ok(())
}
struct Stage {
    path: PathBuf,
    final_path: PathBuf,
    key: String,
    committed: bool,
}
impl Stage {
    fn new(target: &Path, source: &Path) -> Result<Self> {
        let name = target
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| safe_name(s))
            .ok_or(BackupError::Unsafe)?;
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        let final_path = parent.join(name);
        if exists(&final_path)? || final_path.starts_with(source) || source.starts_with(&final_path)
        {
            return Err(BackupError::Unsafe);
        }
        let path = parent.join(format!(".atm-stage-{}", catalog::id()));
        create_dir(&path)?;
        let key = workspace_git::workspace_key(&path).map_err(|_| BackupError::Unsafe)?;
        Ok(Self {
            path,
            final_path,
            key,
            committed: false,
        })
    }
    fn commit(mut self) -> Result<()> {
        use rustix::fs::{self as rx, Mode, OFlags, RenameFlags};
        let parent = self.path.parent().ok_or(BackupError::Unsafe)?;
        let fd = rx::open(
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| BackupError::Unsafe)?;
        if workspace_git::workspace_key(&self.path).ok().as_deref() != Some(&self.key)
            || exists(&self.final_path)?
        {
            return Err(BackupError::Unsafe);
        }
        rx::renameat_with(
            &fd,
            self.path.file_name().ok_or(BackupError::Unsafe)?,
            &fd,
            self.final_path.file_name().ok_or(BackupError::Unsafe)?,
            RenameFlags::NOREPLACE,
        )
        .map_err(|_| BackupError::Unsafe)?;
        self.committed = true;
        rx::fsync(&fd).map_err(|_| BackupError::Unsafe)?;
        Ok(())
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if !self.committed
            && workspace_git::workspace_key(&self.path).ok().as_deref() == Some(&self.key)
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
async fn connection(p: &Path, readonly: bool) -> Result<SqliteConnection> {
    let m = fs::symlink_metadata(p)?;
    if !m.is_file()
        || m.uid() != crate::effective_uid()
        || m.nlink() != 1
        || m.permissions().mode() & 0o077 != 0
    {
        return Err(BackupError::Unsafe);
    }
    Ok(SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(p)
            .read_only(readonly)
            .create_if_missing(false)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5)),
    )
    .await?)
}
async fn versions(conn: &mut SqliteConnection, exact: bool) -> Result<Vec<i64>> {
    let rows =
        sqlx::query("SELECT version,success,checksum FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&mut *conn)
            .await?;
    let expected: Vec<_> = MIGRATOR
        .iter()
        .filter(|m| m.migration_type.is_up_migration())
        .collect();
    if rows.is_empty() || rows.len() > expected.len() || exact && rows.len() != expected.len() {
        return Err(BackupError::Schema);
    }
    let mut result = vec![];
    for (r, m) in rows.iter().zip(expected) {
        let v: i64 = r.try_get("version")?;
        if v != m.version
            || !r.try_get::<bool, _>("success")?
            || r.try_get::<Vec<u8>, _>("checksum")?.as_slice() != m.checksum.as_ref()
        {
            return Err(BackupError::Schema);
        }
        result.push(v);
    }
    Ok(result)
}
async fn integrity(conn: &mut SqliteConnection) -> Result<()> {
    let check: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_all(&mut *conn)
        .await?;
    if check != ["ok"]
        || !sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&mut *conn)
            .await?
            .is_empty()
    {
        return Err(BackupError::Schema);
    }
    Ok(())
}
async fn current_schema(conn: &mut SqliteConnection) -> Result<()> {
    let _ = versions(conn, true).await?;
    integrity(conn).await?;
    let mut fresh = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true),
    )
    .await?;
    MIGRATOR.run_direct(&mut fresh).await?;
    let size: (i64, i64) = sqlx::query_as(
        "SELECT count(*),coalesce(sum(length(sql)),0) FROM sqlite_master WHERE sql IS NOT NULL",
    )
    .fetch_one(&mut *conn)
    .await?;
    if size.0 > 1000 || size.1 > 4 * 1024 * 1024 {
        return Err(BackupError::Schema);
    }
    let query = "SELECT type,name,sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY type,name";
    let expected: Vec<(String, String, String)> =
        sqlx::query_as(query).fetch_all(&mut fresh).await?;
    let actual: Vec<(String, String, String)> = sqlx::query_as(query).fetch_all(&mut *conn).await?;
    if expected != actual {
        return Err(BackupError::Schema);
    }
    Ok(())
}
async fn quiet(conn: &mut SqliteConnection) -> Result<()> {
    let active:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM executions WHERE status NOT IN ('COMPLETED','FAILED','STOPPED') OR stopped_confirmed=0) OR EXISTS(SELECT 1 FROM tasks WHERE status IN ('GENERATING_GOAL','RUNNING','VERIFYING','FIXING','AWAITING_ACCEPTANCE','STOPPING','INTERRUPTED')) OR EXISTS(SELECT 1 FROM repo_locks) OR EXISTS(SELECT 1 FROM jobs WHERE status IN ('QUEUED','RUNNING') OR stopped_confirmed=0) OR EXISTS(SELECT 1 FROM step_runs WHERE status='RUNNING' OR stopped_confirmed=0) OR EXISTS(SELECT 1 FROM sandbox_jobs WHERE status NOT IN ('FINISHED','FAILED') OR stopped_confirmed=0) OR EXISTS(SELECT 1 FROM workspace_cleanup_intents WHERE status='PENDING'))").fetch_one(&mut *conn).await?;
    if active != 0 {
        return Err(BackupError::Active);
    }
    Ok(())
}
fn entry_matches(entries: &BTreeMap<&str, &Entry>, p: &str, size: i64, hash: &str) -> Result<()> {
    if !safe_rel(p)
        || size < 0
        || !entries
            .get(p)
            .is_some_and(|e| e.bytes == size as u64 && e.sha256.as_deref() == Some(hash))
    {
        return Err(BackupError::Integrity);
    }
    Ok(())
}
async fn references(conn: &mut SqliteConnection, entries: &[Entry]) -> Result<()> {
    let map: BTreeMap<&str, &Entry> = entries.iter().map(|e| (e.path.as_str(), e)).collect();
    for (table, dir) in [("artifacts", "artifacts"), ("log_chunks", "logs")] {
        let query = format!("SELECT relative_path,byte_size,sha256 FROM {table}");
        for r in sqlx::query(&query).fetch_all(&mut *conn).await? {
            let p: String = r.try_get("relative_path")?;
            entry_matches(
                &map,
                &format!("{dir}/{p}"),
                r.try_get("byte_size")?,
                &r.try_get::<String, _>("sha256")?,
            )?;
        }
    }
    for r in sqlx::query("SELECT execution_id,id,stdout_hash,stdout_bytes,stderr_hash,stderr_bytes FROM sandbox_jobs").fetch_all(&mut *conn).await? {
        let execution:String=r.try_get("execution_id")?;let job:String=r.try_get("id")?;
        if !crate::broker::valid_id(&execution)||!crate::broker::valid_id(&job){return Err(BackupError::Integrity);}
        for (name,h,n) in [("stdout.bin","stdout_hash","stdout_bytes"),("stderr.bin","stderr_hash","stderr_bytes")]{if let Some(hash)=r.try_get::<Option<String>,_>(h)?{entry_matches(&map,&format!("sandboxes/{execution}/{job}/{name}"),r.try_get::<Option<i64>,_>(n)?.ok_or(BackupError::Integrity)?,&hash)?;}}
    }
    Ok(())
}
async fn retained_roots(conn: &mut SqliteConnection, source: &Path) -> Result<()> {
    let rows=sqlx::query("SELECT execution_id,repository_id,workspace_path,workspace_key,base_manifest_json FROM execution_repositories WHERE provisioning_status='CREATED'").fetch_all(&mut *conn).await?;
    for row in rows {
        let eid: String = row.try_get("execution_id")?;
        let rid: String = row.try_get("repository_id")?;
        if !crate::broker::valid_id(&eid) || !crate::broker::valid_id(&rid) {
            return Err(BackupError::Integrity);
        }
        let run = source.join("workspaces").join(&eid);
        let workspace = run.join(&rid);
        let key: String = row
            .try_get::<Option<String>, _>("workspace_key")?
            .ok_or(BackupError::Integrity)?;
        if workspace.to_str() != Some(&row.try_get::<String, _>("workspace_path")?)
            || workspace_git::workspace_key(&workspace).ok().as_deref() != Some(&key)
        {
            return Err(BackupError::Integrity);
        }
        let bare = run.join(format!("{rid}.git"));
        let bare_key = workspace_git::workspace_key(&bare).map_err(|_| BackupError::Integrity)?;
        if let Some(raw) = row.try_get::<Option<String>, _>("base_manifest_json")? {
            let baseline: workspace_git::BaseManifest = serde_json::from_str(&raw)?;
            if baseline.bare_key != bare_key {
                return Err(BackupError::Integrity);
            }
        }
    }
    Ok(())
}
async fn credential_refs(conn: &mut SqliteConnection) -> Result<Vec<String>> {
    let refs:Vec<String>=sqlx::query_scalar("SELECT DISTINCT credential_ref FROM providers WHERE credential_ref IS NOT NULL ORDER BY credential_ref").fetch_all(&mut *conn).await?;
    if refs.iter().any(|s| !crate::broker::valid_id(s)) {
        return Err(BackupError::Integrity);
    }
    Ok(refs)
}
fn read_manifest(archive: &Path) -> Result<Manifest> {
    let path = archive.join("manifest.json");
    let m = fs::symlink_metadata(&path)?;
    if !m.is_file()
        || m.uid() != crate::effective_uid()
        || m.nlink() != 1
        || m.permissions().mode() & 0o077 != 0
        || m.len() > MAX_MANIFEST
    {
        return Err(BackupError::Unsafe);
    }
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !same(&m, &f.metadata()?) {
        return Err(BackupError::Integrity);
    }
    let mut bytes = Vec::new();
    (&mut f).take(MAX_MANIFEST + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != m.len() || !same(&m, &f.metadata()?) {
        return Err(BackupError::Integrity);
    }
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    if manifest.schema != 1
        || manifest.entries.len() > MAX_ENTRIES
        || manifest.entries.windows(2).any(|p| p[0].path >= p[1].path)
        || manifest.entries.iter().any(|e| !safe_rel(&e.path))
    {
        return Err(BackupError::Integrity);
    }
    Ok(manifest)
}
fn write_private_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(BackupError::Limit);
    }
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    Ok(())
}
/// Acquire the manager singleton offline; no provider, user repository, or runtime is launched.
pub async fn backup_data(
    source: &Path,
    target: &Path,
    include_credentials: bool,
) -> Result<BackupSummary> {
    let source = private_dir(source)?;
    if !exists(&source.join("atm.sqlite3"))? {
        return Err(BackupError::Unsafe);
    }
    let _lock = DataDirectory::open(&source).map_err(|_| BackupError::Active)?;
    let mut source_db = connection(&source.join("atm.sqlite3"), true).await?;
    current_schema(&mut source_db).await?;
    quiet(&mut source_db).await?;
    retained_roots(&mut source_db, &source).await?;
    let stage = Stage::new(target, &source)?;
    let data = stage.path.join("data");
    create_dir(&data)?;
    let db_file = data.join("atm.sqlite3");
    sqlx::query("VACUUM INTO ?")
        .bind(db_file.to_str().ok_or(BackupError::Unsafe)?)
        .execute(&mut source_db)
        .await?;
    fs::set_permissions(&db_file, fs::Permissions::from_mode(0o600))?;
    let mut budget = Budget::new();
    file_entry(
        &db_file,
        None,
        "atm.sqlite3",
        fs::symlink_metadata(&db_file)?.dev(),
        &mut budget,
    )?;
    let dev = fs::symlink_metadata(&source)?.dev();
    for name in [
        "artifacts",
        "sandboxes",
        "logs",
        "workspaces",
        "restored-workspaces",
    ] {
        let p = source.join(name);
        if exists(&p)? {
            if !fs::symlink_metadata(&p)?.is_dir() {
                return Err(BackupError::Unsafe);
            }
            copy_node(&p, &data.join(name), name, dev, 0, &mut budget)?;
        }
    }
    if include_credentials {
        let refs = credential_refs(&mut source_db).await?;
        let dest = data.join("secrets");
        create_dir(&dest)?;
        budget.push(Entry {
            path: "secrets".into(),
            bytes: 0,
            sha256: None,
            executable: false,
        })?;
        if !refs.is_empty() {
            let src = private_dir(&source.join("secrets"))?;
            for id in refs {
                let p = src.join(&id);
                let m = fs::symlink_metadata(&p)?;
                if m.permissions().mode() & 0o177 != 0 || !(1..=4096).contains(&m.len()) {
                    return Err(BackupError::Unsafe);
                }
                file_entry(
                    &p,
                    Some(&dest.join(&id)),
                    &format!("secrets/{id}"),
                    dev,
                    &mut budget,
                )?;
            }
        }
        File::open(dest)?.sync_all()?;
    }
    source_db.close().await?;
    let mut snapshot = connection(&db_file, true).await?;
    current_schema(&mut snapshot).await?;
    quiet(&mut snapshot).await?;
    budget.sort();
    references(&mut snapshot, &budget.entries).await?;
    let migrations = versions(&mut snapshot, true).await?;
    snapshot.close().await?;
    let summary = BackupSummary {
        credentials_included: include_credentials,
        entries: budget.entries.len(),
        bytes: budget.bytes,
    };
    write_private_json(
        &stage.path.join("manifest.json"),
        &Manifest {
            schema: 1,
            created_at: catalog::now(),
            credentials_included: include_credentials,
            migrations,
            entries: budget.entries,
        },
    )?;
    File::open(&data)?.sync_all()?;
    File::open(&stage.path)?.sync_all()?;
    stage.commit()?;
    Ok(summary)
}
/// Restore only to a fresh directory, never a live or existing data root.
pub async fn restore_data(archive: &Path, target: &Path) -> Result<RestoreSummary> {
    let archive = private_dir(archive)?;
    let manifest = read_manifest(&archive)?;
    let source = private_dir(&archive.join("data"))?;
    if source.parent() != Some(archive.as_path()) {
        return Err(BackupError::Unsafe);
    }
    for e in fs::read_dir(&archive)? {
        let n = e?.file_name();
        if n != "manifest.json" && n != "data" {
            return Err(BackupError::Unsafe);
        }
    }
    let stage = Stage::new(target, &archive)?;
    let mut budget = Budget::new();
    let dev = fs::symlink_metadata(&source)?.dev();
    let allowed = [
        "atm.sqlite3",
        "artifacts",
        "sandboxes",
        "logs",
        "workspaces",
        "restored-workspaces",
        "secrets",
    ];
    for e in fs::read_dir(&source)? {
        let e = e?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| BackupError::Unsafe)?;
        if !allowed.contains(&name.as_str()) || name == "secrets" && !manifest.credentials_included
        {
            return Err(BackupError::Unsafe);
        }
        let file_type = e.file_type()?;
        if (name == "atm.sqlite3" && !file_type.is_file())
            || (name != "atm.sqlite3" && !file_type.is_dir())
        {
            return Err(BackupError::Unsafe);
        }
        copy_node(
            &e.path(),
            &stage.path.join(&name),
            &name,
            dev,
            0,
            &mut budget,
        )?;
    }
    budget.sort();
    if budget.entries != manifest.entries {
        return Err(BackupError::Integrity);
    }
    let mut db = connection(&stage.path.join("atm.sqlite3"), false).await?;
    integrity(&mut db).await?;
    if versions(&mut db, false).await? != manifest.migrations {
        return Err(BackupError::Schema);
    }
    MIGRATOR.run_direct(&mut db).await?;
    current_schema(&mut db).await?;
    quiet(&mut db).await?;
    references(&mut db, &manifest.entries).await?;
    if manifest.credentials_included {
        let refs = credential_refs(&mut db).await?;
        let expected: BTreeSet<_> = refs.iter().map(|id| format!("secrets/{id}")).collect();
        let actual: BTreeSet<_> = manifest
            .entries
            .iter()
            .filter(|e| e.path.starts_with("secrets/"))
            .map(|e| e.path.clone())
            .collect();
        if expected != actual
            || manifest
                .entries
                .iter()
                .filter(|e| e.path.starts_with("secrets/"))
                .any(|e| e.sha256.is_none() || e.executable || !(1..=4096).contains(&e.bytes))
        {
            return Err(BackupError::Integrity);
        }
    }
    // A backup is a duplicate instance. Historical worktrees and source roots
    // may still exist at their original paths. Never redispatch an old queue
    // automatically, and never repair/rewrite any stored physical identity.
    let mut tx = db.begin().await?;
    let now = catalog::now();
    // Keep the original physical IDs/absolute paths as immutable historical
    // evidence; restored worktrees are only inert exports and cannot clean/run.
    let historical=sqlx::query("SELECT DISTINCT e.id,e.task_id,e.revision FROM executions e JOIN execution_repositories r ON r.execution_id=e.id WHERE r.provisioning_status='CREATED'").fetch_all(&mut *tx).await?;
    sqlx::query("UPDATE execution_repositories SET provisioning_status='CLEANUP_NEEDED' WHERE provisioning_status='CREATED'").execute(&mut *tx).await?;
    for r in historical {
        let id: String = r.try_get("id")?;
        let task: String = r.try_get("task_id")?;
        let rev: i64 = r.try_get("revision")?;
        sqlx::query("UPDATE executions SET revision=revision+1,updated_at=? WHERE id=?")
            .bind(&now)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        crate::scheduler::execution_record(
            &mut tx,
            &task,
            &id,
            rev + 1,
            "execution.restored_workspace_inert",
            serde_json::json!({"inert":true,"physicalAuthorityRestored":false}),
        )
        .await?;
    }
    let queued=sqlx::query("SELECT t.id,t.revision FROM tasks t JOIN queue_entries q ON q.task_id=t.id WHERE t.status='QUEUED' AND q.enabled=1").fetch_all(&mut *tx).await?;
    for r in &queued {
        let id: String = r.try_get("id")?;
        let rev: i64 = r.try_get("revision")?;
        sqlx::query("UPDATE queue_entries SET enabled=0 WHERE task_id=?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE tasks SET revision=revision+1,updated_at=? WHERE id=?")
            .bind(&now)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        catalog::record(&mut tx, &id, "task.restored_dispatch_disabled", rev + 1).await?;
    }
    let mut cleared = 0;
    if !manifest.credentials_included {
        let providers =
            sqlx::query("SELECT id,revision FROM providers WHERE credential_ref IS NOT NULL")
                .fetch_all(&mut *tx)
                .await?;
        for r in providers {
            let id: String = r.try_get("id")?;
            let rev: i64 = r.try_get("revision")?;
            sqlx::query("UPDATE providers SET credential_ref=NULL,revision=revision+1,updated_at=? WHERE id=?").bind(&now).bind(&id).execute(&mut *tx).await?;
            catalog::record(
                &mut tx,
                &id,
                "provider.restored_credential_required",
                rev + 1,
            )
            .await?;
            cleared += 1;
        }
    }
    tx.commit().await?;
    integrity(&mut db).await?;
    db.close().await?;
    let current = stage.path.join("workspaces");
    let previous = stage.path.join("restored-workspaces");
    let inert = exists(&current)? || exists(&previous)?;
    if inert {
        let parked = stage.path.join(".previous-restored");
        if exists(&previous)? {
            fs::rename(&previous, &parked)?;
        }
        create_dir(&previous)?;
        if exists(&current)? {
            fs::rename(&current, previous.join("current"))?;
        }
        if exists(&parked)? {
            fs::rename(&parked, previous.join("previous"))?;
        }
        File::open(previous)?.sync_all()?;
    }
    let summary = RestoreSummary {
        credentials_included: manifest.credentials_included,
        disabled_queue_entries: queued.len() as u64,
        cleared_credentials: cleared,
        inert_workspace_copies: inert,
    };
    write_private_json(&stage.path.join("restore-info.json"), &summary)?;
    File::open(&stage.path)?.sync_all()?;
    stage.commit()?;
    Ok(summary)
}
