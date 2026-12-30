//! Explicit cleanup of a retained workspace, never the source repository or evidence.
use crate::{
    Database, broker,
    broker_fs::{ScopedRoot, SnapshotBudget},
    catalog::{self, CatalogError},
    scheduler::execution_record,
    workspace_git::{self, BaseManifest},
};
use atm_application::{
    definitions::canonical_hash,
    goals::GoalEnvelope,
    tasks::{CleanupCommand, CleanupDetail},
};
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, CatalogError>;
fn unsafe_path<T>() -> Result<T> {
    Err(CatalogError::GoalStale)
}
fn io_error(_: std::io::Error) -> CatalogError {
    CatalogError::RuntimeUnavailable
}
struct Source {
    id: String,
    workspace: PathBuf,
    key: String,
    baseline: BaseManifest,
}
struct CleanupScope {
    task: String,
    revision: i64,
    sources: Vec<Source>,
}
async fn terminal_scope(
    db: &Database,
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    revision: i64,
) -> Result<CleanupScope> {
    let row=sqlx::query("SELECT task_id,goal_hash,snapshot_json,status,revision,stopped_confirmed FROM executions WHERE id=?").bind(execution).fetch_optional(&mut **tx).await?.ok_or(CatalogError::NotFound)?;
    catalog::ensure_revision(row.try_get("revision")?, revision)?;
    if !matches!(
        row.try_get::<String, _>("status")?.as_str(),
        "COMPLETED" | "FAILED" | "STOPPED"
    ) || row.try_get::<i64, _>("stopped_confirmed")? != 1
    {
        return Err(CatalogError::InUse);
    }
    let unresolved:i64=sqlx::query_scalar("SELECT (EXISTS(SELECT 1 FROM repo_locks WHERE execution_id=?) OR EXISTS(SELECT 1 FROM step_runs WHERE execution_id=? AND (status='RUNNING' OR stopped_confirmed=0)) OR EXISTS(SELECT 1 FROM sandbox_jobs WHERE execution_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))").bind(execution).bind(execution).bind(execution).fetch_one(&mut **tx).await?;
    if unresolved != 0 {
        return Err(CatalogError::InUse);
    }
    let task: String = row.try_get("task_id")?;
    let envelope: GoalEnvelope = serde_json::from_str(&row.try_get::<String, _>("snapshot_json")?)?;
    if envelope.hash()? != row.try_get::<String, _>("goal_hash")? || envelope.task_id != task {
        return unsafe_path();
    }
    let paths = db.claim_paths(execution, &envelope)?;
    let rows=sqlx::query("SELECT repository_id,canonical_path,common_dir_key,source_branch,base_commit,working_branch,workspace_path,workspace_key,base_manifest_json,base_manifest_hash,provisioning_status FROM execution_repositories WHERE execution_id=? ORDER BY repository_id").bind(execution).fetch_all(&mut **tx).await?;
    if rows.is_empty() || rows.len() != paths.len() {
        return unsafe_path();
    }
    let mut sources = vec![];
    for r in rows {
        let id: String = r.try_get("repository_id")?;
        let p = paths
            .iter()
            .find(|p| p.repository_id == id)
            .ok_or(CatalogError::GoalStale)?;
        if r.try_get::<String, _>("provisioning_status")? != "CREATED"
            || r.try_get::<String, _>("canonical_path")? != p.canonical_path
            || r.try_get::<String, _>("common_dir_key")? != p.common_dir_key
            || r.try_get::<String, _>("source_branch")? != p.source_branch
            || r.try_get::<String, _>("base_commit")? != p.base_commit
            || r.try_get::<String, _>("working_branch")? != p.working_branch
            || p.workspace_path.to_str() != Some(&r.try_get::<String, _>("workspace_path")?)
        {
            return unsafe_path();
        }
        let raw: String = r
            .try_get::<Option<String>, _>("base_manifest_json")?
            .ok_or(CatalogError::GoalStale)?;
        if raw.len() > 64 * 1024 * 1024 {
            return unsafe_path();
        }
        let baseline: BaseManifest = serde_json::from_str(&raw)?;
        if baseline.base_commit != p.base_commit
            || canonical_hash(&baseline)?
                != r.try_get::<Option<String>, _>("base_manifest_hash")?
                    .ok_or(CatalogError::GoalStale)?
        {
            return unsafe_path();
        }
        sources.push(Source {
            id,
            workspace: p.workspace_path.clone(),
            key: r
                .try_get::<Option<String>, _>("workspace_key")?
                .ok_or(CatalogError::GoalStale)?,
            baseline,
        });
    }
    Ok(CleanupScope {
        task,
        revision,
        sources,
    })
}
fn exact_dir(path: &Path, key: &str) -> Result<()> {
    if workspace_git::workspace_key(path).ok().as_deref() != Some(key) {
        return unsafe_path();
    }
    Ok(())
}
fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(e)),
    }
}
fn direct_children(root: &Path, sources: &[Source], complete: bool) -> Result<()> {
    let mut expected = BTreeMap::new();
    for s in sources {
        expected.insert(s.id.clone(), s.key.as_str());
        expected.insert(format!("{}.git", s.id), s.baseline.bare_key.as_str());
    }
    for entry in fs::read_dir(root).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| CatalogError::GoalStale)?;
        let key = expected.remove(&name).ok_or(CatalogError::GoalStale)?;
        exact_dir(&entry.path(), key)?;
    }
    if complete && !expected.is_empty() {
        return unsafe_path();
    }
    Ok(())
}
async fn inspect(
    db: &Database,
    execution: &str,
    scope: &CleanupScope,
    root: &Path,
    key: &str,
) -> Result<Vec<String>> {
    exact_dir(&db.data_root, &db.data_root_key)?;
    exact_dir(root, key)?;
    direct_children(root, &scope.sources, true)?;
    // Refuse links, mount crossings and foreign entries before even invoking
    // metadata-only Git on the retained root. Recheck during the raw scan.
    let preflight_root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let dev = fs::symlink_metadata(&preflight_root)
            .map_err(io_error)?
            .dev();
        safe_tree(&preflight_root, dev, 0, &mut 500_000)
    })
    .await
    .map_err(|_| CatalogError::RuntimeUnavailable)??;
    // Git metadata checked before and after the bounded raw scan. Expensive
    // filesystem traversal stays off the async runtime, under the manager gate.
    for s in &scope.sources {
        workspace_git::verify_runtime_metadata(
            &s.workspace,
            &root.join(format!("{}.git", s.id)),
            &s.baseline,
        )
        .await
        .map_err(|_| CatalogError::GoalStale)?;
    }
    let db_clone = db.clone();
    let run = execution.to_owned();
    let owned_root = root.to_owned();
    let inputs: Vec<_> = scope
        .sources
        .iter()
        .map(|s| (s.id.clone(), s.key.clone(), s.baseline.entries.clone()))
        .collect();
    let dirty = tokio::task::spawn_blocking(move || {
        let dev = fs::symlink_metadata(&owned_root).map_err(io_error)?.dev();
        safe_tree(&owned_root, dev, 0, &mut 500_000)?;
        let mut dirty = vec![];
        let mut budget = SnapshotBudget::new();
        for (id, key, mut base) in inputs {
            let start = budget.entries.len();
            let reader = ScopedRoot::open(
                &db_clone.data_root,
                &db_clone.data_root_key,
                &run,
                &id,
                &key,
                vec![".".into()],
            )
            .map_err(|_| CatalogError::GoalStale)?;
            reader
                .cleanup_manifest(&id, &mut budget)
                .map_err(|_| CatalogError::GoalStale)?;
            let mut current = budget.entries[start..].to_vec();
            current.sort_by(|a, b| a.path.cmp(&b.path));
            base.sort_by(|a, b| a.path.cmp(&b.path));
            if current != base {
                dirty.push(id);
            }
        }
        Ok::<_, CatalogError>(dirty)
    })
    .await
    .map_err(|_| CatalogError::RuntimeUnavailable)??;
    exact_dir(root, key)?;
    direct_children(root, &scope.sources, true)?;
    for s in &scope.sources {
        workspace_git::verify_runtime_metadata(
            &s.workspace,
            &root.join(format!("{}.git", s.id)),
            &s.baseline,
        )
        .await
        .map_err(|_| CatalogError::GoalStale)?;
    }
    Ok(dirty)
}
// Before using the standard library's symlink-resistant Unix removal, refuse
// unexpected mount/device crossings, links, special files, foreign ownership,
// and unbounded trees. The exact private renamed root has no live writer.
fn safe_tree(path: &Path, dev: u64, depth: usize, remaining: &mut usize) -> Result<()> {
    if depth > 128 || *remaining == 0 {
        return unsafe_path();
    }
    *remaining -= 1;
    let m = fs::symlink_metadata(path).map_err(io_error)?;
    if m.uid() != crate::effective_uid() || m.dev() != dev {
        return unsafe_path();
    }
    if m.is_dir() {
        for e in fs::read_dir(path).map_err(io_error)? {
            safe_tree(&e.map_err(io_error)?.path(), dev, depth + 1, remaining)?;
        }
    } else if !m.is_file() || m.nlink() != 1 {
        return unsafe_path();
    }
    Ok(())
}
fn remove_intent(db: &Database, execution: &str, scope: &CleanupScope, key: &str) -> Result<()> {
    use rustix::fs::{self as rx, Mode, OFlags, RenameFlags};
    exact_dir(&db.data_root, &db.data_root_key)?;
    let parent = db.data_root.join("workspaces");
    let parent_key = workspace_git::workspace_key(&parent).map_err(|_| CatalogError::GoalStale)?;
    let fd = rx::open(
        &parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| CatalogError::GoalStale)?;
    let parent_stat = rx::fstat(&fd).map_err(|_| CatalogError::GoalStale)?;
    if format!("{}:{}", parent_stat.st_dev, parent_stat.st_ino) != parent_key {
        return unsafe_path();
    }
    let root = parent.join(execution);
    let tomb_name = format!(".cleanup-{execution}");
    let tomb = parent.join(&tomb_name);
    if present(&root)? {
        if present(&tomb)? {
            return unsafe_path();
        }
        exact_dir(&root, key)?;
        direct_children(&root, &scope.sources, true)?;
        let dev = fs::symlink_metadata(&root).map_err(io_error)?.dev();
        safe_tree(&root, dev, 0, &mut 500_000)?;
        let root_stat = rx::statat(&fd, execution, rx::AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| CatalogError::GoalStale)?;
        if format!("{}:{}", root_stat.st_dev, root_stat.st_ino) != key {
            return unsafe_path();
        }
        rx::renameat_with(
            &fd,
            execution,
            &fd,
            tomb_name.as_str(),
            RenameFlags::NOREPLACE,
        )
        .map_err(|_| CatalogError::GoalStale)?;
        rx::fsync(&fd).map_err(|_| CatalogError::RuntimeUnavailable)?;
    }
    if present(&tomb)? {
        exact_dir(&tomb, key)?;
        direct_children(&tomb, &scope.sources, false)?;
        let dev = fs::symlink_metadata(&tomb).map_err(io_error)?.dev();
        safe_tree(&tomb, dev, 0, &mut 500_000)?;
        exact_dir(&parent, &parent_key)?;
        exact_dir(&tomb, key)?;
        fs::remove_dir_all(&tomb).map_err(io_error)?;
        rx::fsync(&fd).map_err(|_| CatalogError::RuntimeUnavailable)?;
    }
    if present(&root)? || present(&tomb)? {
        return unsafe_path();
    }
    Ok(())
}
impl Database {
    /// Explicit operator cleanup. A durable intent precedes any filesystem
    /// detach; an interrupted removal can resume only with the same command.
    pub async fn cleanup_execution(
        &self,
        execution: &str,
        cmd: CleanupCommand,
        key: &str,
    ) -> Result<CleanupDetail> {
        if !broker::valid_id(execution) {
            return Err(CatalogError::Invalid);
        }
        let _gate = self.exclusive_tool_gate().await;
        let op = format!("execution.cleanup:{execution}");
        let request = canonical_hash(&cmd)?;
        let mut tx = self.begin().await?;
        if let Some(r) = catalog::replay(&mut tx, &op, key, &request).await? {
            return Ok(r);
        }
        let scope = terminal_scope(self, &mut tx, execution, cmd.revision).await?;
        let existing=sqlx::query("SELECT execution_revision,request_hash,root_key,dirty_repositories_json,status FROM workspace_cleanup_intents WHERE execution_id=?").bind(execution).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        let root = self.data_root.join("workspaces").join(execution);
        let (root_key, dirty) = if let Some(row) = existing {
            if row.try_get::<String, _>("status")? != "PENDING"
                || row.try_get::<i64, _>("execution_revision")? != scope.revision
                || row.try_get::<String, _>("request_hash")? != request
            {
                return Err(CatalogError::InUse);
            }
            let root_key: String = row.try_get("root_key")?;
            let dirty: Vec<String> =
                serde_json::from_str(&row.try_get::<String, _>("dirty_repositories_json")?)?;
            // If no detach had happened before the crash, re-check the exact
            // original; a new dirty change may not be deleted by a clean-only intent.
            if present(&root)? && inspect(self, execution, &scope, &root, &root_key).await? != dirty
            {
                return unsafe_path();
            }
            (root_key, dirty)
        } else {
            if present(
                &self
                    .data_root
                    .join("workspaces")
                    .join(format!(".cleanup-{execution}")),
            )? {
                return unsafe_path();
            }
            let root_key =
                workspace_git::workspace_key(&root).map_err(|_| CatalogError::GoalStale)?;
            let dirty = inspect(self, execution, &scope, &root, &root_key).await?;
            let mut tx = self.begin().await?;
            terminal_scope(self, &mut tx, execution, cmd.revision).await?;
            if !dirty.is_empty() && !cmd.confirm_dirty {
                let detail = CleanupDetail {
                    execution_id: execution.into(),
                    revision: cmd.revision,
                    cleaned: false,
                    dirty_repository_ids: dirty,
                    removed_repository_ids: vec![],
                };
                catalog::save_replay_status(&mut tx, &op, key, &request, 200, &detail).await?;
                tx.commit().await?;
                return Ok(detail);
            }
            sqlx::query("INSERT INTO workspace_cleanup_intents(execution_id,execution_revision,request_hash,root_key,dirty_repositories_json,status,created_at) VALUES(?,?,?,?,?,'PENDING',?)").bind(execution).bind(cmd.revision).bind(&request).bind(&root_key).bind(serde_json::to_string(&dirty)?).bind(catalog::now()).execute(&mut *tx).await?;
            tx.commit().await?;
            (root_key, dirty)
        };
        let ids: Vec<_> = scope.sources.iter().map(|s| s.id.clone()).collect();
        let task = scope.task.clone();
        let db = self.clone();
        let id = execution.to_owned();
        tokio::task::spawn_blocking(move || remove_intent(&db, &id, &scope, &root_key))
            .await
            .map_err(|_| CatalogError::RuntimeUnavailable)??;
        let mut tx = self.begin().await?;
        terminal_scope(self, &mut tx, execution, cmd.revision).await?;
        let now = catalog::now();
        let n=sqlx::query("UPDATE execution_repositories SET provisioning_status='REMOVED' WHERE execution_id=? AND provisioning_status='CREATED'").bind(execution).execute(&mut *tx).await?.rows_affected();
        if n != ids.len() as u64 {
            return Err(CatalogError::InUse);
        }
        let n=sqlx::query("UPDATE workspace_cleanup_intents SET status='REMOVED',removed_at=? WHERE execution_id=? AND execution_revision=? AND request_hash=? AND status='PENDING'").bind(&now).bind(execution).bind(cmd.revision).bind(&request).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        let n = sqlx::query(
            "UPDATE executions SET revision=revision+1,updated_at=? WHERE id=? AND revision=?",
        )
        .bind(&now)
        .bind(execution)
        .bind(cmd.revision)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n != 1 {
            return Err(CatalogError::Revision);
        }
        let detail = CleanupDetail {
            execution_id: execution.into(),
            revision: cmd.revision + 1,
            cleaned: true,
            dirty_repository_ids: dirty,
            removed_repository_ids: ids,
        };
        execution_record(&mut tx,&task,execution,detail.revision,"execution.workspace_cleaned",json!({"removedRepositoryIds":detail.removed_repository_ids,"dirtyRepositoryIds":detail.dirty_repository_ids})).await?;
        catalog::save_replay_status(&mut tx, &op, key, &request, 200, &detail).await?;
        tx.commit().await?;
        Ok(detail)
    }
}

// Retention is intentionally limited to orphaned manager artifact files. All
// rows in artifacts, all logged or sandbox evidence and unknown files survive.
fn prune_run(
    db: &Database,
    execution: &str,
    refs: &std::collections::BTreeSet<String>,
    cutoff: i64,
) -> Result<u64> {
    use rustix::{
        fd::OwnedFd,
        fs::{self as rx, AtFlags, Dir, FileType, Mode, OFlags, Stat},
        io::Errno,
    };
    fn child(parent: &OwnedFd, name: &str) -> Result<Option<OwnedFd>> {
        let fd = match rx::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(_) => return unsafe_path(),
        };
        let st = rx::fstat(&fd).map_err(|_| CatalogError::GoalStale)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory
            || st.st_uid != crate::effective_uid()
            || st.st_mode & 0o077 != 0
        {
            return unsafe_path();
        }
        Ok(Some(fd))
    }
    fn eligible(st: &Stat, cutoff: i64) -> bool {
        FileType::from_raw_mode(st.st_mode) == FileType::RegularFile
            && st.st_uid == crate::effective_uid()
            && st.st_mode & 0o077 == 0
            && st.st_nlink == 1
            && i128::from(st.st_mtime) <= i128::from(cutoff)
    }
    let root = rx::open(
        &db.data_root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| CatalogError::GoalStale)?;
    let st = rx::fstat(&root).map_err(|_| CatalogError::GoalStale)?;
    if format!("{}:{}", st.st_dev, st.st_ino) != db.data_root_key
        || st.st_uid != crate::effective_uid()
        || st.st_mode & 0o077 != 0
    {
        return unsafe_path();
    }
    let Some(artifact_root) = child(&root, "artifacts")? else {
        return Ok(0);
    };
    let Some(run) = child(&artifact_root, execution)? else {
        return Ok(0);
    };
    let mut list = Dir::read_from(&run).map_err(|_| CatalogError::RuntimeUnavailable)?;
    let mut removed = 0;
    while let Some(ent) = list.read() {
        let ent = ent.map_err(|_| CatalogError::RuntimeUnavailable)?;
        let Ok(name) = ent.file_name().to_str() else {
            continue;
        };
        let Some(id) = name.strip_suffix(".json") else {
            continue;
        };
        if !broker::valid_id(id) || refs.contains(name) {
            continue;
        }
        let Ok(a) = rx::statat(&run, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        if !eligible(&a, cutoff) {
            continue;
        }
        let Ok(file) = rx::openat(
            &run,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            continue;
        };
        let Ok(b) = rx::fstat(&file) else { continue };
        if !eligible(&b, cutoff) || a.st_dev != b.st_dev || a.st_ino != b.st_ino {
            continue;
        }
        let Ok(c) = rx::statat(&run, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        if eligible(&c, cutoff)
            && c.st_dev == b.st_dev
            && c.st_ino == b.st_ino
            && rx::unlinkat(&run, name, AtFlags::empty()).is_ok()
        {
            removed += 1;
        }
    }
    if removed > 0 {
        rx::fsync(&run).map_err(|_| CatalogError::RuntimeUnavailable)?;
    }
    Ok(removed)
}
impl Database {
    /// Daily retention sweep; never a general filesystem deletion API.
    pub async fn prune_unreferenced_diagnostics(
        &self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64> {
        let days = self.general_settings().await?.settings.retention_days;
        let cutoff = (now - chrono::Duration::days(days)).timestamp();
        let runs:Vec<String>=sqlx::query_scalar("SELECT id FROM executions WHERE status IN ('COMPLETED','FAILED','STOPPED') AND stopped_confirmed=1 ORDER BY id").fetch_all(self.pool()).await?;
        let mut removed = 0;
        for execution in runs {
            if !broker::valid_id(&execution) {
                continue;
            }
            let _gate = self.exclusive_tool_gate().await;
            let mut tx = self.pool().begin().await?;
            let safe:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM executions e WHERE e.id=? AND e.status IN ('COMPLETED','FAILED','STOPPED') AND e.stopped_confirmed=1 AND NOT EXISTS(SELECT 1 FROM repo_locks l WHERE l.execution_id=e.id) AND NOT EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=e.id AND (s.status='RUNNING' OR s.stopped_confirmed=0)) AND NOT EXISTS(SELECT 1 FROM sandbox_jobs j WHERE j.execution_id=e.id AND (j.stopped_confirmed=0 OR j.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))").bind(&execution).fetch_one(&mut *tx).await?;
            if safe != 1 {
                continue;
            }
            let rows = sqlx::query("SELECT id,relative_path FROM artifacts WHERE execution_id=?")
                .bind(&execution)
                .fetch_all(&mut *tx)
                .await?;
            let mut refs = std::collections::BTreeSet::new();
            for row in rows {
                let id: String = row.try_get("id")?;
                let path: String = row.try_get("relative_path")?;
                refs.insert(format!("{id}.json"));
                if let Some(name) = path.strip_prefix(&format!("{execution}/")) {
                    refs.insert(name.into());
                }
            }
            tx.commit().await?;
            let db = self.clone();
            // An unsafe/unavailable run directory is left entirely alone; other runs can still be swept.
            if let Ok(Ok(n)) =
                tokio::task::spawn_blocking(move || prune_run(&db, &execution, &refs, cutoff)).await
            {
                removed += n;
            }
        }
        Ok(removed)
    }
}
