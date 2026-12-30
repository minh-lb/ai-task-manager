//! Capability-scoped file access. No path-following I/O through untrusted workspace names.
//! The manager gate excludes other broker writes, revocation, and snapshot mounting.
use super::broker::{BrokerError, EntryKind, FileData, FileEntry, WriteExpectation};
use atm_application::{
    catalog::valid_relative,
    definitions::text_hash,
    goals::{portable_alias, prefix_contains},
};
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, Stat},
    io::Errno,
};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};
type Result<T> = std::result::Result<T, BrokerError>;
pub(crate) const MAX_FILE: u64 = 1024 * 1024;
const MAX_SCAN: usize = 100_000;
const MAX_LIST: usize = 1000;
fn denied<T>() -> Result<T> {
    Err(BrokerError::ScopeDenied)
}
fn io_error(e: Errno) -> BrokerError {
    match e {
        Errno::NOENT | Errno::LOOP | Errno::NOTDIR | Errno::ACCESS | Errno::PERM => {
            BrokerError::ScopeDenied
        }
        Errno::EXIST => BrokerError::Conflict,
        _ => BrokerError::Unavailable,
    }
}
fn safe_component(s: &str) -> bool {
    if s.is_empty() || s.len() > 255 || !valid_relative(s) || s == "." || s.contains('/') {
        return false;
    }
    let alias = portable_alias(s);
    !matches!(alias.as_str(), "" | "." | ".." | ".git")
        && !alias.contains('/')
        && !alias.contains('\\')
        && !alias.chars().any(char::is_control)
        && !alias.starts_with(".atm-tmp-")
}
fn parts(path: &str, allow_root: bool) -> Result<Vec<&str>> {
    if path == "." && allow_root {
        return Ok(vec![]);
    }
    if !valid_relative(path) || path == "." {
        return denied();
    }
    let result: Vec<_> = path.split('/').collect();
    if result.len() > 64 || !result.iter().all(|p| safe_component(p)) {
        return denied();
    }
    Ok(result)
}
fn inside(prefixes: &[String], path: &str) -> bool {
    prefixes.iter().any(|p| prefix_contains(p, path))
}
fn visible(prefixes: &[String], path: &str) -> bool {
    inside(prefixes, path) || prefixes.iter().any(|p| prefix_contains(path, p))
}
pub(crate) fn validate_mutation(prefixes: &[String], path: &str) -> Result<()> {
    parts(path, false)?;
    if !inside(prefixes, path) {
        return denied();
    }
    Ok(())
}
fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}
fn regular_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}
fn owner_dir(st: &Stat) -> bool {
    FileType::from_raw_mode(st.st_mode) == FileType::Directory
        && st.st_uid == crate::effective_uid()
}
fn owner_file(st: &Stat) -> bool {
    FileType::from_raw_mode(st.st_mode) == FileType::RegularFile
        && st.st_uid == crate::effective_uid()
        && st.st_nlink == 1
}
fn owned_dir(st: &Stat) -> bool {
    owner_dir(st) && st.st_mode & 0o077 == 0
}
fn owned_file(st: &Stat) -> bool {
    owner_file(st) && st.st_mode & 0o077 == 0
}
fn same(a: &Stat, b: &Stat) -> bool {
    a.st_dev == b.st_dev && a.st_ino == b.st_ino
}
fn key(s: &Stat) -> String {
    format!("{}:{}", s.st_dev, s.st_ino)
}
fn scan(dir: &OwnedFd) -> Result<Vec<String>> {
    let mut d = Dir::read_from(dir).map_err(io_error)?;
    let mut names = vec![];
    while let Some(item) = d.read() {
        let entry = item.map_err(io_error)?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| BrokerError::ScopeDenied)?;
        if matches!(name, "." | "..") {
            continue;
        }
        if names.len() >= MAX_SCAN {
            return Err(BrokerError::LimitExceeded);
        }
        names.push(name.to_owned());
    }
    Ok(names)
}
/// Reject case/Unicode aliases even on filesystems that would resolve them to an existing name.
fn lookup(dir: &OwnedFd, name: &str) -> Result<Option<Stat>> {
    let alias = portable_alias(name);
    let mut found = false;
    for actual in scan(dir)? {
        if actual == name {
            found = true;
        } else if portable_alias(&actual) == alias {
            return denied();
        }
    }
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if found => Ok(Some(st)),
        Ok(_) => denied(),
        Err(Errno::NOENT) if !found => Ok(None),
        Err(Errno::NOENT) => Err(BrokerError::Conflict),
        Err(e) => Err(io_error(e)),
    }
}
fn open_dir(parent: &OwnedFd, name: &str) -> Result<OwnedFd> {
    open_dir_policy(parent, name, false)
}
fn open_dir_policy(parent: &OwnedFd, name: &str, cleanup_only: bool) -> Result<OwnedFd> {
    let valid = if cleanup_only { owner_dir } else { owned_dir };
    let st = lookup(parent, name)?.ok_or(BrokerError::ScopeDenied)?;
    if !valid(&st) {
        return denied();
    }
    let fd = fs::openat(parent, name, directory_flags(), Mode::empty()).map_err(io_error)?;
    let actual = fs::fstat(&fd).map_err(io_error)?;
    if !valid(&actual) || !same(&st, &actual) {
        return denied();
    }
    Ok(fd)
}
pub(crate) struct ScopedRoot {
    root: OwnedFd,
    staging: OwnedFd,
    prefixes: Vec<String>,
}
impl ScopedRoot {
    pub(crate) fn open(
        data: &Path,
        data_key: &str,
        execution: &str,
        repo: &str,
        workspace_key: &str,
        prefixes: Vec<String>,
    ) -> Result<Self> {
        let start = fs::open(data, directory_flags(), Mode::empty()).map_err(io_error)?;
        let st = fs::fstat(&start).map_err(io_error)?;
        if !owned_dir(&st) || key(&st) != data_key {
            return denied();
        }
        let workspaces = open_dir(&start, "workspaces")?;
        let run = open_dir(&workspaces, execution)?;
        let root = open_dir(&run, repo)?;
        if key(&fs::fstat(&root).map_err(io_error)?) != workspace_key {
            return denied();
        }
        Ok(Self {
            root,
            staging: run,
            prefixes,
        })
    }
    fn directory(&self, components: &[&str]) -> Result<OwnedFd> {
        let mut dir =
            fs::openat(&self.root, ".", directory_flags(), Mode::empty()).map_err(io_error)?;
        for component in components {
            dir = open_dir(&dir, component)?;
        }
        Ok(dir)
    }
    fn parent<'a>(&self, path: &'a str) -> Result<(OwnedFd, &'a str)> {
        let p = parts(path, false)?;
        if !inside(&self.prefixes, path) {
            return denied();
        }
        let (name, parents) = p.split_last().ok_or(BrokerError::ScopeDenied)?;
        Ok((self.directory(parents)?, *name))
    }
    pub(crate) fn read(&self, path: &str) -> Result<FileData> {
        let (dir, name) = self.parent(path)?;
        let (data, _) = read_leaf(&dir, name)?;
        Ok(data)
    }
    pub(crate) fn list(&self, path: &str) -> Result<Vec<FileEntry>> {
        let components = parts(path, true)?;
        if !visible(&self.prefixes, path) {
            return denied();
        }
        let dir = self.directory(&components)?;
        let mut out = Vec::new();
        let names = scan(&dir)?;
        let mut aliases = std::collections::HashMap::<String, usize>::new();
        for name in &names {
            if safe_component(name) {
                *aliases.entry(portable_alias(name)).or_default() += 1;
            }
        }
        for name in names {
            if !safe_component(&name) {
                continue;
            }
            let relative = if path == "." {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            if !visible(&self.prefixes, &relative) {
                continue;
            }
            if aliases.get(&portable_alias(&name)).copied() != Some(1) {
                return denied();
            }
            let st =
                fs::statat(&dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(io_error)?;
            let kind = if owned_dir(&st) {
                EntryKind::Directory
            } else if owned_file(&st) && inside(&self.prefixes, &relative) {
                EntryKind::File
            } else {
                return denied();
            };
            if out.len() >= MAX_LIST {
                return Err(BrokerError::LimitExceeded);
            }
            out.push(FileEntry {
                name,
                kind,
                size: (kind == EntryKind::File).then_some(st.st_size as u64),
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
    pub(crate) fn mkdir(&self, path: &str) -> Result<()> {
        let (dir, name) = self.parent(path)?;
        if lookup(&dir, name)?.is_some() {
            return Err(BrokerError::Conflict);
        }
        fs::mkdirat(&dir, name, Mode::RUSR | Mode::WUSR | Mode::XUSR).map_err(io_error)?;
        fs::fsync(&dir).map_err(io_error)?;
        Ok(())
    }
    pub(crate) fn write(
        &self,
        path: &str,
        bytes: &[u8],
        expected: WriteExpectation,
    ) -> Result<String> {
        if bytes.len() as u64 > MAX_FILE {
            return Err(BrokerError::LimitExceeded);
        }
        let (dir, name) = self.parent(path)?;
        let old = match &expected {
            WriteExpectation::Absent => {
                if lookup(&dir, name)?.is_some() {
                    return Err(BrokerError::Conflict);
                }
                None
            }
            WriteExpectation::Sha256(hash) => {
                let (data, st) = read_leaf(&dir, name)?;
                if data.sha256 != *hash {
                    return Err(BrokerError::Conflict);
                }
                Some((st, data.executable))
            }
        };
        let temp = format!(".atm-tmp-{}", atm_domain::Id::new());
        let mut mode = Mode::RUSR | Mode::WUSR;
        if old.as_ref().is_some_and(|(_, executable)| *executable) {
            mode |= Mode::XUSR;
        }
        let fd = fs::openat(
            &self.staging,
            temp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        )
        .map_err(io_error)?;
        let mut cleanup = Temp {
            dir: &self.staging,
            name: &temp,
            armed: true,
        };
        let mut file = File::from(fd);
        file.write_all(bytes)
            .map_err(|_| BrokerError::Unavailable)?;
        file.sync_all().map_err(|_| BrokerError::Unavailable)?;
        drop(file);
        if let Some((st, _)) = old {
            let (current, actual) = read_leaf(&dir, name)?;
            if !same(&st, &actual)
                || !matches!(expected,WriteExpectation::Sha256(ref h) if h==&current.sha256)
            {
                return Err(BrokerError::Conflict);
            }
            // Replacement targets a directory entry, never follows a symlink or writes an old inode.
            fs::renameat(&self.staging, temp.as_str(), &dir, name).map_err(io_error)?;
        } else {
            if lookup(&dir, name)?.is_some() {
                return Err(BrokerError::Conflict);
            }
            fs::renameat_with(
                &self.staging,
                temp.as_str(),
                &dir,
                name,
                RenameFlags::NOREPLACE,
            )
            .map_err(io_error)?;
        }
        cleanup.armed = false;
        fs::fsync(&dir).map_err(io_error)?;
        fs::fsync(&self.staging).map_err(io_error)?;
        Ok(text_hash(bytes))
    }
    pub(crate) fn delete(&self, path: &str, expected: &str) -> Result<()> {
        let (dir, name) = self.parent(path)?;
        let (data, st) = read_leaf(&dir, name)?;
        if data.sha256 != expected {
            return Err(BrokerError::Conflict);
        }
        let current = lookup(&dir, name)?.ok_or(BrokerError::Conflict)?;
        if !owned_file(&current) || !same(&st, &current) {
            return Err(BrokerError::Conflict);
        }
        fs::unlinkat(&dir, name, AtFlags::empty()).map_err(io_error)?;
        fs::fsync(&dir).map_err(io_error)?;
        Ok(())
    }
}
struct Temp<'a> {
    dir: &'a OwnedFd,
    name: &'a str,
    armed: bool,
}
impl Drop for Temp<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::unlinkat(self.dir, self.name, AtFlags::empty());
        }
    }
}
fn read_leaf(dir: &OwnedFd, name: &str) -> Result<(FileData, Stat)> {
    let before = lookup(dir, name)?.ok_or(BrokerError::ScopeDenied)?;
    if !owned_file(&before) {
        return denied();
    }
    if before.st_size < 0 || before.st_size as u64 > MAX_FILE {
        return Err(BrokerError::LimitExceeded);
    }
    let fd = fs::openat(dir, name, regular_flags(), Mode::empty()).map_err(io_error)?;
    let actual = fs::fstat(&fd).map_err(io_error)?;
    if !owned_file(&actual) || !same(&before, &actual) {
        return denied();
    }
    let mut bytes = Vec::new();
    let mut file = File::from(fd);
    (&mut file)
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BrokerError::Unavailable)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(BrokerError::LimitExceeded);
    }
    let after = fs::fstat(&file).map_err(io_error)?;
    if !owned_file(&after)
        || !same(&actual, &after)
        || u64::try_from(after.st_size).ok() != Some(bytes.len() as u64)
    {
        return Err(BrokerError::Conflict);
    }
    let current = lookup(dir, name)?.ok_or(BrokerError::Conflict)?;
    if !owned_file(&current) || !same(&after, &current) {
        return Err(BrokerError::Conflict);
    }
    Ok((
        FileData {
            sha256: text_hash(&bytes),
            bytes,
            executable: after.st_mode & 0o111 != 0,
        },
        after,
    ))
}

// Internal check snapshot reader, under the manager gate. Unlike model reads it
// streams up to the aggregate workspace limit without exporting host paths.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ManifestEntry {
    pub repository_id: String,
    pub path: String,
    pub mode: String,
    pub bytes: u64,
    pub sha256: Option<String>,
}
pub(crate) struct SnapshotBudget {
    pub entries: Vec<ManifestEntry>,
    pub bytes: u64,
    metadata: usize,
}
impl SnapshotBudget {
    pub(crate) fn new() -> Self {
        Self {
            entries: vec![],
            bytes: 0,
            metadata: 0,
        }
    }
    fn push(&mut self, entry: ManifestEntry) -> Result<()> {
        if self.entries.len() >= 100_000 {
            return Err(BrokerError::LimitExceeded);
        }
        self.metadata = self
            .metadata
            .checked_add(entry.path.len() + entry.repository_id.len() + 160)
            .filter(|n| *n <= 64 * 1024 * 1024)
            .ok_or(BrokerError::LimitExceeded)?;
        self.entries.push(entry);
        Ok(())
    }
}
impl ScopedRoot {
    /// Full raw candidate fingerprint; skip only a manager-validated root .git pointer.
    pub(crate) fn candidate_manifest(&self, repo: &str, budget: &mut SnapshotBudget) -> Result<()> {
        budget.push(ManifestEntry {
            repository_id: repo.into(),
            path: ".".into(),
            mode: "040000".into(),
            bytes: 0,
            sha256: None,
        })?;
        self.copy_dir(&self.root, repo, ".", None, budget, (0, false))
    }
    /// Only an explicit terminal cleanup may read ordinary owner-created files
    /// within the exact private root. Verification, snapshots and every agent
    /// tool retain the stricter private-mode policy. No links are followed.
    pub(crate) fn cleanup_manifest(&self, repo: &str, budget: &mut SnapshotBudget) -> Result<()> {
        budget.push(ManifestEntry {
            repository_id: repo.into(),
            path: ".".into(),
            mode: "040000".into(),
            bytes: 0,
            sha256: None,
        })?;
        self.copy_dir(&self.root, repo, ".", None, budget, (0, true))
    }
    pub(crate) fn snapshot(
        &self,
        repo: &str,
        dest: &Path,
        budget: &mut SnapshotBudget,
    ) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(dest)
            .map_err(|_| BrokerError::Unavailable)?;
        budget.push(ManifestEntry {
            repository_id: repo.into(),
            path: ".".into(),
            mode: "040000".into(),
            bytes: 0,
            sha256: None,
        })?;
        self.copy_dir(&self.root, repo, ".", Some(dest), budget, (0, false))
    }
    fn copy_dir(
        &self,
        dir: &OwnedFd,
        repo: &str,
        relative: &str,
        dest: Option<&Path>,
        budget: &mut SnapshotBudget,
        walk: (usize, bool),
    ) -> Result<()> {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
        let (depth, cleanup_only) = walk;
        let dir_ok = if cleanup_only { owner_dir } else { owned_dir };
        let file_ok = if cleanup_only { owner_file } else { owned_file };
        if depth >= 64 {
            return Err(BrokerError::LimitExceeded);
        }
        let names = scan(dir)?;
        let mut aliases = std::collections::HashMap::<String, usize>::new();
        for name in &names {
            *aliases.entry(portable_alias(name)).or_default() += 1;
        }
        for name in names {
            // The single manager-created worktree pointer is never copied.
            if relative == "." && name == ".git" {
                continue;
            }
            let path = if relative == "." {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            if !visible(&self.prefixes, &path) {
                continue;
            }
            if !safe_component(&name)
                || aliases.get(&portable_alias(&name)).copied() != Some(1)
                || !valid_relative(&path)
            {
                return denied();
            }
            let st = lookup(dir, &name)?.ok_or(BrokerError::Conflict)?;
            let target = dest.map(|d| d.join(&name));
            if dir_ok(&st) {
                let next = open_dir_policy(dir, &name, cleanup_only)?;
                if let Some(target) = &target {
                    std::fs::DirBuilder::new()
                        .mode(0o700)
                        .create(target)
                        .map_err(|_| BrokerError::Unavailable)?;
                }
                budget.push(ManifestEntry {
                    repository_id: repo.into(),
                    path: path.clone(),
                    mode: "040000".into(),
                    bytes: 0,
                    sha256: None,
                })?;
                self.copy_dir(
                    &next,
                    repo,
                    &path,
                    target.as_deref(),
                    budget,
                    (depth + 1, cleanup_only),
                )?;
                let current = lookup(dir, &name)?.ok_or(BrokerError::Conflict)?;
                if !dir_ok(&current) || !same(&st, &current) {
                    return Err(BrokerError::Conflict);
                }
                continue;
            }
            if !file_ok(&st) || !inside(&self.prefixes, &path) {
                return denied();
            }
            let size = u64::try_from(st.st_size).map_err(|_| BrokerError::LimitExceeded)?;
            budget.bytes = budget
                .bytes
                .checked_add(size)
                .filter(|n| *n <= 1024 * 1024 * 1024)
                .ok_or(BrokerError::LimitExceeded)?;
            let fd =
                fs::openat(dir, name.as_str(), regular_flags(), Mode::empty()).map_err(io_error)?;
            let actual = fs::fstat(&fd).map_err(io_error)?;
            if !file_ok(&actual) || !same(&st, &actual) || st.st_size != actual.st_size {
                return Err(BrokerError::Conflict);
            }
            let mut input = File::from(fd);
            let initial = input.metadata().map_err(|_| BrokerError::Unavailable)?;
            let executable = actual.st_mode & 0o111 != 0;
            let mut out = target
                .map(|p| {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(if executable { 0o700 } else { 0o600 })
                        .open(p)
                })
                .transpose()
                .map_err(|_| BrokerError::Unavailable)?;
            let mut hasher = Sha256::new();
            let mut copied = 0u64;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = input.read(&mut buf).map_err(|_| BrokerError::Unavailable)?;
                if n == 0 {
                    break;
                }
                copied = copied
                    .checked_add(n as u64)
                    .filter(|n| *n <= size)
                    .ok_or(BrokerError::Conflict)?;
                hasher.update(&buf[..n]);
                if let Some(out) = out.as_mut() {
                    out.write_all(&buf[..n])
                        .map_err(|_| BrokerError::Unavailable)?;
                }
            }
            if let Some(out) = out {
                out.sync_all().map_err(|_| BrokerError::Unavailable)?;
            }
            let after = input.metadata().map_err(|_| BrokerError::Unavailable)?;
            let current = lookup(dir, &name)?.ok_or(BrokerError::Conflict)?;
            if copied != size
                || initial.len() != size
                || after.len() != size
                || initial.mtime() != after.mtime()
                || initial.mtime_nsec() != after.mtime_nsec()
                || initial.ctime() != after.ctime()
                || initial.ctime_nsec() != after.ctime_nsec()
                || !file_ok(&current)
                || !same(&st, &current)
            {
                return Err(BrokerError::Conflict);
            }
            budget.push(ManifestEntry {
                repository_id: repo.into(),
                path,
                mode: if executable { "100755" } else { "100644" }.into(),
                bytes: size,
                sha256: Some(format!("{:x}", hasher.finalize())),
            })?;
        }
        Ok(())
    }
}

/// Re-hash the exact readonly snapshot immediately before mounting. Extra entries,
/// symlinks, hardlinks, any .git alias, or root replacement are rejected.
pub(crate) fn verify_manifest(
    snapshot: &Path,
    expected_key: &str,
    repos: &[String],
) -> Result<SnapshotBudget> {
    let parent = fs::open(snapshot, directory_flags(), Mode::empty()).map_err(io_error)?;
    let st = fs::fstat(&parent).map_err(io_error)?;
    if !owned_dir(&st) || key(&st) != expected_key {
        return denied();
    }
    let mut actual = scan(&parent)?;
    actual.sort();
    let mut expected = repos.to_vec();
    expected.sort();
    if actual != expected {
        return denied();
    }
    let mut budget = SnapshotBudget::new();
    for repo in repos {
        let root = open_dir(&parent, repo)?;
        let staging =
            fs::openat(&parent, ".", directory_flags(), Mode::empty()).map_err(io_error)?;
        let scoped = ScopedRoot {
            root,
            staging,
            prefixes: vec![".".into()],
        };
        budget.push(ManifestEntry {
            repository_id: repo.clone(),
            path: ".".into(),
            mode: "040000".into(),
            bytes: 0,
            sha256: None,
        })?;
        scoped.copy_dir(&scoped.root, repo, ".", None, &mut budget, (0, false))?;
    }
    if key(&fs::fstat(&parent).map_err(io_error)?) != expected_key {
        return denied();
    }
    budget.entries.sort_by(|a, b| {
        a.repository_id
            .cmp(&b.repository_id)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(budget)
}
