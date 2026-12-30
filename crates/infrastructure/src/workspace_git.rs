//! Trusted raw Git snapshot plumbing. Never execute source hooks, checkout filters or network helpers.
//! Private worktree/common-dir remain manager-owned; no untrusted writer exists in this phase.
use crate::{broker_fs::ManifestEntry, git, scheduler::ClaimedRepository};
use atm_application::{
    catalog::valid_relative,
    goals::{MaterialRepository, portable_alias},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, Command},
};

const MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_TREE: u64 = 32 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const GIT_TIMEOUT: Duration = Duration::from_secs(120);
#[derive(Debug, Clone, Copy)]
pub(crate) struct Failure {
    pub code: &'static str,
    pub uncertain: bool,
}
impl Failure {
    pub(crate) fn clean(code: &'static str) -> Self {
        Self {
            code,
            uncertain: false,
        }
    }
    pub(crate) fn uncertain(code: &'static str) -> Self {
        Self {
            code,
            uncertain: true,
        }
    }
}
type Result<T> = std::result::Result<T, Failure>;
fn fs_err(_: io::Error) -> Failure {
    Failure::clean("WORKSPACE_IO")
}
pub(crate) struct OwnedDir {
    path: PathBuf,
    dev: u64,
    ino: u64,
}
fn private_meta(path: &Path) -> Result<fs::Metadata> {
    let m = fs::symlink_metadata(path).map_err(fs_err)?;
    if !m.is_dir()
        || m.uid() != crate::effective_uid()
        || m.permissions().mode() & 0o077 != 0
        || path.canonicalize().map_err(fs_err)? != path
    {
        return Err(Failure::uncertain("UNSAFE_WORKSPACE_PATH"));
    }
    Ok(m)
}
pub(crate) fn workspace_key(path: &Path) -> Result<String> {
    let m = private_meta(path)?;
    Ok(format!("{}:{}", m.dev(), m.ino()))
}
pub(crate) fn private_parent(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(Failure::uncertain("WORKSPACE_PATH_UNAVAILABLE")),
    }
    private_meta(path)?;
    Ok(())
}
impl OwnedDir {
    pub(crate) fn create(path: &Path) -> Result<Self> {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|_| Failure::uncertain("WORKSPACE_PATH_EXISTS_OR_UNAVAILABLE"))?;
        let m = private_meta(path)?;
        Ok(Self {
            path: path.to_owned(),
            dev: m.dev(),
            ino: m.ino(),
        })
    }
    pub(crate) fn check(&self) -> Result<()> {
        let m = private_meta(&self.path)?;
        if m.dev() != self.dev || m.ino() != self.ino {
            return Err(Failure::uncertain("WORKSPACE_PATH_REPLACED"));
        }
        Ok(())
    }
    pub(crate) fn verify_entries(&self, repos: &[ClaimedRepository]) -> Result<()> {
        self.check()?;
        let mut expected = HashSet::new();
        for r in repos {
            expected.insert(r.repository_id.clone());
            for suffix in ["git", "pack", "rev"] {
                expected.insert(format!("{}.{}", r.repository_id, suffix));
            }
        }
        for entry in fs::read_dir(&self.path).map_err(fs_err)? {
            let e = entry.map_err(fs_err)?;
            if !e.file_name().to_str().is_some_and(|n| expected.contains(n))
                || e.file_type().map_err(fs_err)?.is_symlink()
            {
                return Err(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"));
            }
        }
        Ok(())
    }
    pub(crate) fn rollback(&self) -> Result<()> {
        self.check()?;
        // The directory was created exclusively by this saga; no agent/runtime writer was ever started.
        // Never force-delete a preexisting or replaced root. Unix remove_dir_all does not follow symlinks.
        fs::remove_dir_all(&self.path)
            .map_err(|_| Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"))?;
        Ok(())
    }
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}
fn regular_new(path: &Path, mode: u32) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(fs_err)
}
fn git_command(dir: &Path) -> Result<Command> {
    let mut c = Command::new("git");
    c.env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").ok_or(Failure::clean("GIT_UNAVAILABLE"))?,
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.autocrlf=false",
            "-c",
            "pack.threads=1",
            "-c",
            "pack.windowMemory=32m",
            "-c",
            "pack.deltaCacheSize=16m",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(c)
}
async fn confirm_exit(child: &mut Child) -> Result<bool> {
    if child.try_wait().ok().flatten().is_some() {
        return Ok(true);
    }
    let _ = child.start_kill();
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(_)) => Ok(false),
        _ => Err(Failure::uncertain("GIT_EXIT_UNCONFIRMED")),
    }
}
async fn bounded(mut c: Command, out: &mut (impl AsyncWrite + Unpin), limit: u64) -> Result<u64> {
    let mut child = c.spawn().map_err(|_| Failure::clean("GIT_START_FAILED"))?;
    let Some(stdout) = child.stdout.take() else {
        let _ = confirm_exit(&mut child).await?;
        return Err(Failure::uncertain("GIT_OUTPUT_UNAVAILABLE"));
    };
    let outcome = tokio::time::timeout(GIT_TIMEOUT, async {
        let mut reader = stdout.take(limit + 1);
        let n = tokio::io::copy(&mut reader, out).await.map_err(fs_err)?;
        if n > limit {
            return Err(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"));
        }
        let status = child
            .wait()
            .await
            .map_err(|_| Failure::uncertain("GIT_EXIT_UNCONFIRMED"))?;
        if !status.success() {
            return Err(Failure::clean("GIT_COMMAND_FAILED"));
        }
        Ok(n)
    })
    .await;
    match outcome {
        Ok(Ok(n)) => Ok(n),
        Ok(Err(e)) => {
            if confirm_exit(&mut child).await? {
                Err(e)
            } else {
                Err(Failure::uncertain("GIT_FORCED_TERMINATION"))
            }
        }
        Err(_) => {
            let _ = confirm_exit(&mut child).await?;
            Err(Failure::uncertain("GIT_TIMEOUT"))
        }
    }
}
async fn capture(c: Command, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    bounded(c, &mut data, limit).await?;
    Ok(data)
}
async fn small(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut c = git_command(dir)?;
    c.args(args);
    capture(c, 8192).await
}
fn oid(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn no_symlink(path: &Path, dir: bool) -> Result<()> {
    let m = fs::symlink_metadata(path).map_err(fs_err)?;
    if (dir && !m.is_dir()) || (!dir && !m.is_file()) {
        return Err(Failure::clean("UNSAFE_SOURCE_METADATA"));
    }
    Ok(())
}
fn source_metadata(source: &Path) -> Result<()> {
    let dot = source.join(".git");
    for p in [
        dot.clone(),
        dot.join("objects"),
        dot.join("objects/info"),
        dot.join("objects/pack"),
        dot.join("refs"),
    ] {
        no_symlink(&p, true)?;
    }
    no_symlink(&dot.join("config"), false)?;
    for p in [
        "objects/info/alternates",
        "objects/info/http-alternates",
        "shallow",
    ] {
        match fs::symlink_metadata(dot.join(p)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Failure::clean("UNSUPPORTED_SOURCE_OBJECT_STORE")),
        }
    }
    // Read only Git-owned object/refs directories, reject links and special file types.
    let mut dirs = vec![dot.join("objects"), dot.join("refs")];
    let mut seen = 0usize;
    while let Some(path) = dirs.pop() {
        for entry in fs::read_dir(path).map_err(fs_err)? {
            let e = entry.map_err(fs_err)?;
            seen += 1;
            if seen > 500_000 {
                return Err(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"));
            }
            let kind = e.file_type().map_err(fs_err)?;
            if kind.is_dir() {
                dirs.push(e.path())
            } else if !kind.is_file() || e.file_name().to_string_lossy().ends_with(".promisor") {
                return Err(Failure::clean("UNSAFE_SOURCE_METADATA"));
            }
        }
    }
    Ok(())
}
struct PinnedSource<'a> {
    repository_id: &'a str,
    canonical_path: &'a str,
    common_dir_key: &'a str,
    base_commit: &'a str,
}
impl<'a> From<&'a ClaimedRepository> for PinnedSource<'a> {
    fn from(r: &'a ClaimedRepository) -> Self {
        Self {
            repository_id: &r.repository_id,
            canonical_path: &r.canonical_path,
            common_dir_key: &r.common_dir_key,
            base_commit: &r.base_commit,
        }
    }
}
impl<'a> From<&'a MaterialRepository> for PinnedSource<'a> {
    fn from(r: &'a MaterialRepository) -> Self {
        Self {
            repository_id: &r.repository_id,
            canonical_path: &r.canonical_path,
            common_dir_key: &r.common_dir_key,
            base_commit: &r.base_commit,
        }
    }
}
async fn identity(repo: &PinnedSource<'_>) -> Result<()> {
    let source = Path::new(repo.canonical_path);
    let probe = source.to_owned();
    tokio::task::spawn_blocking(move || source_metadata(&probe))
        .await
        .map_err(|_| Failure::uncertain("SOURCE_INSPECTION_INTERRUPTED"))??;
    let raw = small(
        source,
        &["config", "--local", "--no-includes", "--null", "--list"],
    )
    .await?;
    let text = std::str::from_utf8(&raw).map_err(|_| Failure::clean("UNSAFE_SOURCE_CONFIG"))?;
    for entry in text.split('\0') {
        let key = entry.split('\n').next().unwrap_or("").to_ascii_lowercase();
        if key.starts_with("include.")
            || key.starts_with("includeif.")
            || key == "extensions.partialclone"
            || key == "extensions.worktreeconfig"
            || key == "core.alternaterefscommand"
            || key.ends_with(".promisor")
        {
            return Err(Failure::clean("UNSUPPORTED_SOURCE_CONFIG"));
        }
    }
    let actual = git::inspect_pinned(repo.canonical_path, repo.base_commit)
        .await
        .map_err(|_| Failure::clean("SOURCE_UNAVAILABLE"))?;
    if actual.root != repo.canonical_path
        || actual.common_dir_key != repo.common_dir_key
        || actual.base_commit != repo.base_commit
    {
        return Err(Failure::clean("MATERIAL_CHANGED"));
    }
    // The branch may advance after claim. Only the approved pinned SHA can be materialized.
    Ok(())
}
pub(crate) struct Entry {
    pub(crate) path: String,
    oid: String,
    pub(crate) size: u64,
    pub(crate) mode: u32,
}
pub(crate) struct CommittedTree {
    bare: PathBuf,
    key: String,
    pub(crate) entries: Vec<Entry>,
}
impl CommittedTree {
    pub(crate) fn check(&self) -> Result<()> {
        if workspace_key(&self.bare)? != self.key {
            return Err(Failure::uncertain("READ_SNAPSHOT_REPLACED"));
        }
        Ok(())
    }
    pub(crate) async fn read(&self, entry: &Entry, limit: u64) -> Result<Vec<u8>> {
        self.check()?;
        if entry.size > limit {
            return Err(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"));
        }
        let mut c = git_command(&self.bare)?;
        c.args(["cat-file", "blob", &entry.oid]);
        let bytes = capture(c, entry.size).await?;
        if bytes.len() as u64 != entry.size {
            return Err(Failure::clean("TREE_BLOB_SIZE_MISMATCH"));
        }
        self.check()?;
        Ok(bytes)
    }
}
fn parse_tree(raw: &[u8], hash_len: usize) -> Result<Vec<Entry>> {
    if !raw.is_empty() && raw.last() != Some(&0) {
        return Err(Failure::clean("INVALID_GIT_TREE"));
    }
    let mut items = Vec::new();
    let mut aliases = HashMap::<String, String>::new();
    let mut files = HashSet::<String>::new();
    let mut total = 0u64;
    let mut alias_bytes = 0usize;
    for record in raw.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        if items.len() >= MAX_FILES {
            return Err(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"));
        }
        let text =
            std::str::from_utf8(record).map_err(|_| Failure::clean("UNSUPPORTED_TREE_PATH"))?;
        let (head, path) = text
            .split_once('\t')
            .ok_or(Failure::clean("INVALID_GIT_TREE"))?;
        let fields: Vec<_> = head.split_whitespace().collect();
        if fields.len() != 4 || fields[1] != "blob" || !oid(fields[2], hash_len) {
            return Err(Failure::clean("UNSUPPORTED_TREE_ENTRY"));
        }
        let mode = match fields[0] {
            "100644" => 0o600,
            "100755" => 0o700,
            _ => return Err(Failure::clean("UNSUPPORTED_TREE_ENTRY")),
        };
        if path == "." || !valid_relative(path) {
            return Err(Failure::clean("UNSUPPORTED_TREE_PATH"));
        }
        if path.split('/').count() > 64 {
            return Err(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"));
        }
        let mut current = String::new();
        for component in path.split('/') {
            if component.len() > 255 {
                return Err(Failure::clean("UNSUPPORTED_TREE_PATH"));
            }
            if portable_alias(component) == ".git" {
                return Err(Failure::clean("RESERVED_TREE_PATH"));
            }
            if !current.is_empty() {
                current.push('/')
            }
            current.push_str(component);
            let alias = portable_alias(&current);
            if let Some(previous) = aliases.get(&alias) {
                if previous != &current {
                    return Err(Failure::clean("TREE_PATH_ALIAS"));
                }
            } else {
                alias_bytes = alias_bytes
                    .checked_add(alias.len() + current.len())
                    .filter(|n| *n <= 64 * 1024 * 1024)
                    .ok_or(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"))?;
                aliases.insert(alias, current.clone());
            }
        }
        if !files.insert(path.into()) {
            return Err(Failure::clean("INVALID_GIT_TREE"));
        }
        let size = fields[3]
            .parse::<u64>()
            .map_err(|_| Failure::clean("INVALID_GIT_TREE"))?;
        total = total
            .checked_add(size)
            .filter(|n| *n <= MAX_BYTES)
            .ok_or(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"))?;
        items.push(Entry {
            path: path.into(),
            oid: fields[2].into(),
            size,
            mode,
        });
    }
    // No path may be both a file and an ancestor.
    for path in &files {
        for ancestor in Path::new(path).ancestors().skip(1) {
            if ancestor != Path::new("")
                && files.contains(
                    ancestor
                        .to_str()
                        .ok_or(Failure::clean("UNSUPPORTED_TREE_PATH"))?,
                )
            {
                return Err(Failure::clean("INVALID_GIT_TREE"));
            }
        }
    }
    Ok(items)
}
const MANAGER_ATTRIBUTES: &[u8] = b"* -text -eol -working-tree-encoding -filter -ident\n";
/// Verify a completed private workspace before permitting automatic pre-runtime rollback.
/// Never trust a changed gitdir pointer, common-dir link, or unrecognized private config.
async fn verify_metadata(workspace: &Path, bare: &Path) -> Result<String> {
    private_meta(workspace)?;
    private_meta(bare)?;
    let p = workspace.join(".git");
    let meta = fs::symlink_metadata(&p).map_err(fs_err)?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > 4096 {
        return Err(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"));
    }
    let pointer = owned_metadata_bytes(&p, 4096)?;
    let raw = std::str::from_utf8(&pointer)
        .map_err(|_| Failure::uncertain("UNSAFE_WORKTREE_METADATA"))?;
    let gitdir = PathBuf::from(
        raw.strip_prefix("gitdir: ")
            .and_then(|s| s.strip_suffix('\n'))
            .ok_or(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"))?,
    );
    if !gitdir.starts_with(bare.join("worktrees"))
        || gitdir.canonicalize().map_err(fs_err)? != gitdir
    {
        return Err(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"));
    }
    let common = gitdir.join("commondir");
    let m = fs::symlink_metadata(&common).map_err(fs_err)?;
    if !m.is_file() || m.nlink() != 1 || m.len() > 4096 {
        return Err(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"));
    }
    let common_bytes = owned_metadata_bytes(&common, 4096)?;
    let common_text = std::str::from_utf8(&common_bytes)
        .map_err(|_| Failure::uncertain("UNSAFE_WORKTREE_METADATA"))?;
    if gitdir
        .join(common_text.trim())
        .canonicalize()
        .map_err(fs_err)?
        != bare
    {
        return Err(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"));
    }
    no_symlink(&bare.join("config"), false)?;
    let raw = small(
        bare,
        &["config", "--local", "--no-includes", "--null", "--list"],
    )
    .await?;
    let text =
        std::str::from_utf8(&raw).map_err(|_| Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"))?;
    for entry in text.split('\0').filter(|s| !s.is_empty()) {
        let key = entry.split('\n').next().unwrap_or("").to_ascii_lowercase();
        if !matches!(
            key.as_str(),
            "core.repositoryformatversion"
                | "core.filemode"
                | "core.bare"
                | "core.ignorecase"
                | "core.precomposeunicode"
                | "core.logallrefupdates"
                | "core.symlinks"
                | "core.protecthfs"
                | "core.protectntfs"
                | "extensions.objectformat"
        ) {
            return Err(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"));
        }
    }
    let attrs = bare.join("info/attributes");
    let m = fs::symlink_metadata(&attrs).map_err(fs_err)?;
    if !m.is_file()
        || m.nlink() != 1
        || m.len() != MANAGER_ATTRIBUTES.len() as u64
        || owned_metadata_bytes(&attrs, 4096)? != MANAGER_ATTRIBUTES
    {
        return Err(Failure::uncertain("WORKSPACE_CLEANUP_NEEDED"));
    }
    Ok(atm_application::definitions::text_hash(&pointer))
}
fn owned_metadata_bytes(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(fs_err)?;
    let meta = file.metadata().map_err(fs_err)?;
    if !meta.is_file()
        || meta.uid() != crate::effective_uid()
        || meta.nlink() != 1
        || meta.len() > limit
    {
        return Err(Failure::uncertain("UNSAFE_WORKTREE_METADATA"));
    }
    let mut data = Vec::new();
    (&mut file)
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(fs_err)?;
    let after = file.metadata().map_err(fs_err)?;
    if data.len() as u64 != meta.len()
        || after.len() != meta.len()
        || after.mtime() != meta.mtime()
        || after.mtime_nsec() != meta.mtime_nsec()
        || after.ctime() != meta.ctime()
        || after.ctime_nsec() != meta.ctime_nsec()
    {
        return Err(Failure::uncertain("UNSAFE_WORKTREE_METADATA"));
    }
    Ok(data)
}
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BaseManifest {
    pub base_commit: String,
    pub bare_key: String,
    pub pointer_hash: String,
    pub entries: Vec<ManifestEntry>,
}
pub(crate) async fn verify_runtime_metadata(
    workspace: &Path,
    bare: &Path,
    baseline: &BaseManifest,
) -> Result<()> {
    if workspace_key(bare)? != baseline.bare_key
        || verify_metadata(workspace, bare).await? != baseline.pointer_hash
    {
        return Err(Failure::uncertain("UNSAFE_WORKTREE_METADATA"));
    }
    let head = small(workspace, &["rev-parse", "HEAD"]).await?;
    if head != format!("{}\n", baseline.base_commit).as_bytes() {
        return Err(Failure::uncertain("BASE_COMMIT_MISMATCH"));
    }
    Ok(())
}
struct HashWriter {
    file: tokio::fs::File,
    hash: Sha256,
}
impl AsyncWrite for HashWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        let result = std::pin::Pin::new(&mut self.file).poll_write(cx, bytes);
        if let std::task::Poll::Ready(Ok(n)) = result {
            self.hash.update(&bytes[..n]);
        }
        result
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.file).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.file).poll_shutdown(cx)
    }
}
pub(crate) async fn verify_clean(root: &OwnedDir, repo: &ClaimedRepository) -> Result<()> {
    root.check()?;
    let workspace = &repo.workspace_path;
    let bare = root.path().join(format!("{}.git", repo.repository_id));
    verify_metadata(workspace, &bare).await?;
    let mut c = git_command(workspace)?;
    c.args([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
    ]);
    if !capture(c, MAX_TREE).await?.is_empty() {
        return Err(Failure::uncertain("WORKSPACE_DIRTY"));
    }
    Ok(())
}
pub(crate) struct Budget {
    raw: u64,
    pack: u64,
    entries: usize,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            raw: MAX_BYTES,
            pack: MAX_BYTES,
            entries: MAX_FILES,
        }
    }
}
impl Budget {
    fn tree(&mut self, entries: &[Entry]) -> Result<()> {
        let total = entries
            .iter()
            .try_fold(0u64, |n, e| n.checked_add(e.size))
            .ok_or(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"))?;
        self.raw = self
            .raw
            .checked_sub(total)
            .ok_or(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"))?;
        self.entries = self
            .entries
            .checked_sub(entries.len())
            .ok_or(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"))?;
        Ok(())
    }
}
/// Copy and validate an immutable object store without creating a checkout.
async fn copy_pinned_store(
    root: &OwnedDir,
    repo: PinnedSource<'_>,
    budget: &mut Budget,
) -> Result<CommittedTree> {
    root.check()?;
    identity(&repo).await?;
    let len = repo.base_commit.len();
    if !matches!(len, 40 | 64) || !oid(repo.base_commit, len) {
        return Err(Failure::clean("INVALID_BASE_COMMIT"));
    }
    if !crate::broker::valid_id(repo.repository_id) {
        return Err(Failure::clean("INVALID_REPOSITORY_ID"));
    }
    let bare = root.path().join(format!("{}.git", repo.repository_id));
    let pack = root.path().join(format!("{}.pack", repo.repository_id));
    let rev = root.path().join(format!("{}.rev", repo.repository_id));
    let mut input = regular_new(&rev, 0o600)?;
    writeln!(input, "{}", repo.base_commit).map_err(fs_err)?;
    input.sync_all().map_err(fs_err)?;
    drop(input);
    let mut c = git_command(Path::new(repo.canonical_path))?;
    c.args(["pack-objects", "--revs", "--stdout"])
        .stdin(Stdio::from(File::open(&rev).map_err(fs_err)?));
    let mut output = tokio::fs::File::from_std(regular_new(&pack, 0o600)?);
    if budget.pack == 0 {
        return Err(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"));
    }
    let bytes = bounded(c, &mut output, budget.pack).await?;
    budget.pack -= bytes;
    output.flush().await.map_err(fs_err)?;
    output.sync_all().await.map_err(fs_err)?;
    drop(output);
    identity(&repo).await?;
    root.check()?;
    let bare_arg = bare
        .to_str()
        .ok_or(Failure::clean("UNSUPPORTED_WORKSPACE_PATH"))?;
    small(
        root.path(),
        &[
            "init",
            "--bare",
            "--template=",
            if len == 40 {
                "--object-format=sha1"
            } else {
                "--object-format=sha256"
            },
            bare_arg,
        ],
    )
    .await?;
    fs::set_permissions(&bare, fs::Permissions::from_mode(0o700)).map_err(fs_err)?;
    let mut c = git_command(&bare)?;
    c.args(["index-pack", "--stdin"])
        .stdin(Stdio::from(File::open(&pack).map_err(fs_err)?));
    capture(c, 8192).await?;
    fs::remove_file(&pack).map_err(fs_err)?;
    fs::remove_file(&rev).map_err(fs_err)?;
    let actual = small(
        &bare,
        &[
            "rev-parse",
            "--verify",
            &format!("{}^{{commit}}", repo.base_commit),
        ],
    )
    .await?;
    if actual != format!("{}\n", repo.base_commit).as_bytes() {
        return Err(Failure::clean("BASE_COMMIT_MISMATCH"));
    }
    let mut c = git_command(&bare)?;
    c.args(["ls-tree", "-r", "-z", "-l", repo.base_commit]);
    let tree = parse_tree(&capture(c, MAX_TREE).await?, len)?;
    budget.tree(&tree)?;
    let key = workspace_key(&bare)?;
    Ok(CommittedTree {
        bare,
        key,
        entries: tree,
    })
}
pub(crate) async fn copy_readonly_store(
    root: &OwnedDir,
    repo: &MaterialRepository,
    budget: &mut Budget,
) -> Result<CommittedTree> {
    copy_pinned_store(root, PinnedSource::from(repo), budget).await
}
pub(crate) async fn materialize(
    root: &OwnedDir,
    repo: &ClaimedRepository,
    budget: &mut Budget,
) -> Result<BaseManifest> {
    root.check()?;
    let workspace = &repo.workspace_path;
    if workspace.parent() != Some(root.path())
        || workspace.file_name().and_then(|p| p.to_str()) != Some(repo.repository_id.as_str())
    {
        return Err(Failure::uncertain("UNSAFE_WORKSPACE_PATH"));
    }
    let copied = copy_pinned_store(root, PinnedSource::from(repo), budget).await?;
    let bare = copied.bare;
    let tree = copied.entries;
    // Highest-precedence manager attributes prevent CRLF/ident/encoding/filter transformations
    // in subsequent trusted Git inspection, but never alter repository .gitattributes.
    let info = bare.join("info");
    fs::create_dir_all(&info).map_err(fs_err)?;
    let mut attr = regular_new(&info.join("attributes"), 0o600)?;
    attr.write_all(MANAGER_ATTRIBUTES).map_err(fs_err)?;
    attr.sync_all().map_err(fs_err)?;
    let w = workspace
        .to_str()
        .ok_or(Failure::clean("UNSUPPORTED_WORKSPACE_PATH"))?;
    small(
        &bare,
        &[
            "worktree",
            "add",
            "--no-checkout",
            "-b",
            &repo.working_branch,
            w,
            &repo.base_commit,
        ],
    )
    .await?;
    fs::set_permissions(workspace, fs::Permissions::from_mode(0o700)).map_err(fs_err)?;
    private_meta(workspace)?;
    let pointer = fs::symlink_metadata(workspace.join(".git")).map_err(fs_err)?;
    if !pointer.is_file() || pointer.nlink() != 1 {
        return Err(Failure::uncertain("UNSAFE_WORKTREE_METADATA"));
    }
    small(workspace, &["read-tree", &repo.base_commit]).await?;
    let mut dirs = HashSet::new();
    let mut entries = vec![ManifestEntry {
        repository_id: repo.repository_id.clone(),
        path: ".".into(),
        mode: "040000".into(),
        bytes: 0,
        sha256: None,
    }];
    for entry in tree {
        root.check()?;
        let path = workspace.join(&entry.path);
        let mut parent = workspace.clone();
        let parts: Vec<_> = entry.path.split('/').collect();
        for segment in &parts[..parts.len() - 1] {
            parent.push(segment);
            if dirs.insert(parent.clone()) {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&parent)
                    .map_err(fs_err)?;
                entries.push(ManifestEntry {
                    repository_id: repo.repository_id.clone(),
                    path: parent
                        .strip_prefix(workspace)
                        .map_err(|_| Failure::clean("INVALID_WORKSPACE_PATH"))?
                        .to_str()
                        .ok_or(Failure::clean("INVALID_WORKSPACE_PATH"))?
                        .into(),
                    mode: "040000".into(),
                    bytes: 0,
                    sha256: None,
                });
            }
            private_meta(&parent)?;
        }
        let mut file = HashWriter {
            file: tokio::fs::File::from_std(regular_new(&path, entry.mode)?),
            hash: Sha256::new(),
        };
        let mut c = git_command(&bare)?;
        c.args(["cat-file", "blob", &entry.oid]);
        if bounded(c, &mut file, entry.size).await? != entry.size {
            return Err(Failure::clean("TREE_BLOB_SIZE_MISMATCH"));
        }
        file.flush().await.map_err(fs_err)?;
        let metadata = file.file.metadata().await.map_err(fs_err)?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(Failure::uncertain("UNSAFE_WORKTREE_FILE"));
        }
        entries.push(ManifestEntry {
            repository_id: repo.repository_id.clone(),
            path: entry.path,
            mode: if entry.mode & 0o111 != 0 {
                "100755"
            } else {
                "100644"
            }
            .into(),
            bytes: entry.size,
            sha256: Some(format!("{:x}", file.hash.finalize())),
        });
        if entries.len() > MAX_FILES {
            return Err(Failure::clean("WORKSPACE_LIMIT_EXCEEDED"));
        }
    }
    let head = small(workspace, &["rev-parse", "HEAD"]).await?;
    if head != format!("{}\n", repo.base_commit).as_bytes() {
        return Err(Failure::clean("BASE_COMMIT_MISMATCH"));
    }
    verify_clean(root, repo).await?;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(BaseManifest {
        base_commit: repo.base_commit.clone(),
        bare_key: workspace_key(&bare)?,
        pointer_hash: verify_metadata(workspace, &bare).await?,
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(mode: &str, kind: &str, path: &str) -> String {
        format!("{mode} {kind} {} 1\t{path}\0", "a".repeat(40))
    }
    #[test]
    fn aggregate_budget_blocks_multiple_repositories() {
        let e = Entry {
            path: "a".into(),
            oid: "a".repeat(40),
            size: 8,
            mode: 0o600,
        };
        let mut b = Budget {
            raw: 10,
            pack: 100,
            entries: 2,
        };
        assert!(b.tree(std::slice::from_ref(&e)).is_ok());
        assert!(b.tree(std::slice::from_ref(&e)).is_err());
    }
    #[test]
    fn unsafe_tree_entries_and_portable_aliases_fail_closed() {
        for bad in [
            row("120000", "blob", "link"),
            row("160000", "commit", "submodule"),
            row("100644", "blob", "../escape"),
            row("100644", "blob", ".GIT/config"),
            row("100644", "blob", "．git/config"),
            row("100644", "blob", "a\\b"),
            row("100644", "blob", "file\nname"),
            row("100644", "blob", "x") + &row("100644", "blob", "X/y"),
            row("100644", "blob", "é/a") + &row("100644", "blob", "e\u{301}/b"),
            row("100644", "blob", "a") + &row("100644", "blob", "a/b"),
        ] {
            assert!(parse_tree(bad.as_bytes(), 40).is_err(), "{bad:?}");
        }
        assert!(parse_tree(row("100755", "blob", "src/main").as_bytes(), 40).is_ok());
    }
}
