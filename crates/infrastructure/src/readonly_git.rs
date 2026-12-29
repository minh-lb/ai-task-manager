//! Manager-owned committed Git snapshots for read-only Goal/Chat tools.
//! No checkout, source working files, branch mutation, or model-visible path.
use crate::{
    broker::{self, BrokerError, EntryKind, FileData, FileEntry},
    workspace_git::{self, Budget, CommittedTree, Failure, OwnedDir},
};
use atm_application::{
    catalog::valid_relative,
    definitions::text_hash,
    goals::{MaterialRepository, portable_alias, prefix_contains},
};
use std::{collections::BTreeMap, path::Path};
type Result<T> = std::result::Result<T, BrokerError>;
const FILE_LIMIT: u64 = 128 * 1024;
const LIST_LIMIT: usize = 1000;

pub struct ReadSelection {
    pub repo: MaterialRepository,
    pub prefixes: Vec<String>,
}
struct SelectedTree {
    tree: CommittedTree,
    prefixes: Vec<String>,
}
pub struct CommittedSnapshot {
    root: OwnedDir,
    trees: BTreeMap<String, SelectedTree>,
}
fn error(f: Failure) -> BrokerError {
    if f.code.contains("LIMIT") {
        BrokerError::LimitExceeded
    } else if f.uncertain {
        BrokerError::Unavailable
    } else {
        BrokerError::ScopeDenied
    }
}
fn valid_path(path: &str, root: bool) -> bool {
    (root && path == ".")
        || path != "."
            && valid_relative(path)
            && path.split('/').count() <= 64
            && path.split('/').all(|p| {
                let alias = portable_alias(p);
                p.len() <= 255
                    && !matches!(alias.as_str(), "" | "." | ".." | ".git")
                    && !alias.contains('/')
                    && !alias.contains('\\')
                    && !alias.chars().any(char::is_control)
                    && !alias.starts_with(".atm-tmp-")
            })
}
fn inside(prefixes: &[String], path: &str) -> bool {
    prefixes.iter().any(|p| prefix_contains(p, path))
}
fn visible(prefixes: &[String], path: &str) -> bool {
    inside(prefixes, path) || prefixes.iter().any(|p| prefix_contains(path, p))
}
#[derive(Clone, Copy)]
enum ReadKind {
    Goal,
    Chat,
}
async fn read_context(
    db: &crate::Database,
    job: &str,
    kind: ReadKind,
) -> Result<(atm_application::goals::MaterialContext, String)> {
    match kind {
        ReadKind::Goal => db.goal_read_context(job).await,
        ReadKind::Chat => db.chat_read_context(job).await,
    }
    .map_err(BrokerError::from)
}
impl CommittedSnapshot {
    /// Data root and individual ID come from the manager, selections from a
    /// verified durable material snapshot (never an RPC or model host path).
    pub async fn create(
        data_root: &Path,
        session_id: &str,
        selections: Vec<ReadSelection>,
    ) -> Result<Self> {
        Self::create_inner(data_root, session_id, selections, None).await
    }
    async fn create_inner(
        data_root: &Path,
        session_id: &str,
        selections: Vec<ReadSelection>,
        guard: Option<(&crate::Database, &str, tokio::time::Instant, ReadKind)>,
    ) -> Result<Self> {
        if !broker::valid_id(session_id) || selections.is_empty() || selections.len() > 64 {
            return Err(BrokerError::ScopeDenied);
        }
        workspace_git::workspace_key(data_root).map_err(error)?;
        let parent = data_root.join("read-snapshots");
        workspace_git::private_parent(&parent).map_err(error)?;
        let root = OwnedDir::create(&parent.join(session_id)).map_err(error)?;
        let mut trees = BTreeMap::new();
        let mut budget = Budget::default();
        for selection in selections {
            if let Some((db, job, deadline, kind)) = guard
                && (tokio::time::Instant::now() >= deadline
                    || read_context(db, job, kind).await.is_err())
            {
                root.rollback().map_err(error)?;
                return Err(BrokerError::ScopeDenied);
            }
            if !broker::valid_id(&selection.repo.repository_id)
                || selection.prefixes.is_empty()
                || selection.prefixes.len() > 100
                || !selection.prefixes.iter().all(|p| valid_path(p, true))
                || trees.contains_key(&selection.repo.repository_id)
            {
                root.rollback().map_err(error)?;
                return Err(BrokerError::ScopeDenied);
            }
            let mut tree =
                match workspace_git::copy_readonly_store(&root, &selection.repo, &mut budget).await
                {
                    Ok(tree) => tree,
                    Err(f) => {
                        if !f.uncertain {
                            root.rollback().map_err(error)?;
                        }
                        return Err(error(f));
                    }
                };
            // Exact names, no alias resolution or string interpolation into Git
            // pathspecs. Only captured object IDs reach cat-file.
            tree.entries.sort_by(|a, b| a.path.cmp(&b.path));
            if tree.entries.iter().any(|e| !valid_path(&e.path, false)) {
                root.rollback().map_err(error)?;
                return Err(BrokerError::ScopeDenied);
            }
            trees.insert(
                selection.repo.repository_id,
                SelectedTree {
                    tree,
                    prefixes: selection.prefixes,
                },
            );
        }
        if let Some((db, job, deadline, kind)) = guard
            && (tokio::time::Instant::now() >= deadline
                || read_context(db, job, kind).await.is_err())
        {
            root.rollback().map_err(error)?;
            return Err(BrokerError::ScopeDenied);
        }
        root.check().map_err(error)?;
        Ok(Self { root, trees })
    }
    fn selected(&self, repo: &str) -> Result<&SelectedTree> {
        self.root.check().map_err(error)?;
        let selected = self.trees.get(repo).ok_or(BrokerError::ScopeDenied)?;
        selected.tree.check().map_err(error)?;
        Ok(selected)
    }
    pub async fn read(&self, repo: &str, path: &str) -> Result<FileData> {
        let selected = self.selected(repo)?;
        if !valid_path(path, false) || !inside(&selected.prefixes, path) {
            return Err(BrokerError::ScopeDenied);
        }
        let entry = selected
            .tree
            .entries
            .binary_search_by(|e| e.path.as_str().cmp(path))
            .ok()
            .and_then(|i| selected.tree.entries.get(i))
            .ok_or(BrokerError::ScopeDenied)?;
        if entry.size > FILE_LIMIT {
            return Err(BrokerError::LimitExceeded);
        }
        let bytes = selected.tree.read(entry, FILE_LIMIT).await.map_err(error)?;
        self.root.check().map_err(error)?;
        Ok(FileData {
            sha256: text_hash(&bytes),
            bytes,
            executable: entry.mode == 0o700,
        })
    }
    pub fn list(&self, repo: &str, path: &str) -> Result<Vec<FileEntry>> {
        let selected = self.selected(repo)?;
        if !valid_path(path, true) || !visible(&selected.prefixes, path) {
            return Err(BrokerError::ScopeDenied);
        }
        let prefix = if path == "." {
            String::new()
        } else {
            format!("{path}/")
        };
        let entries = &selected.tree.entries;
        let start = entries.partition_point(|e| e.path.as_str() < prefix.as_str());
        let mut found = path == ".";
        let mut result = BTreeMap::new();
        for entry in &entries[start..] {
            let Some(tail) = entry.path.strip_prefix(&prefix) else {
                break;
            };
            found = true;
            let (name, kind, size) = if let Some((name, _)) = tail.split_once('/') {
                (name, EntryKind::Directory, None)
            } else {
                (tail, EntryKind::File, Some(entry.size))
            };
            let child = format!("{prefix}{name}");
            if !visible(&selected.prefixes, &child) {
                continue;
            }
            result.entry(name.to_owned()).or_insert(FileEntry {
                name: name.into(),
                kind,
                size,
            });
            if result.len() > LIST_LIMIT {
                return Err(BrokerError::LimitExceeded);
            }
        }
        if !found {
            return Err(BrokerError::ScopeDenied);
        }
        Ok(result.into_values().collect())
    }
    /// Caller must revoke and drain any bridge before consuming the snapshot.
    /// Only manager-created root, never a model path or source repository.
    pub fn cleanup(self) -> Result<()> {
        self.root.check().map_err(error)?;
        for selected in self.trees.values() {
            selected.tree.check().map_err(error)?;
        }
        let expected = self
            .trees
            .keys()
            .map(|id| format!("{id}.git"))
            .collect::<std::collections::BTreeSet<_>>();
        let mut actual = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(self.root.path()).map_err(|_| BrokerError::Unavailable)? {
            let entry = entry.map_err(|_| BrokerError::Unavailable)?;
            if !entry
                .file_type()
                .map_err(|_| BrokerError::Unavailable)?
                .is_dir()
            {
                return Err(BrokerError::Unavailable);
            }
            actual.insert(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| BrokerError::Unavailable)?,
            );
        }
        if actual != expected {
            return Err(BrokerError::Unavailable);
        }
        self.root.rollback().map_err(error)
    }
}
/// Exact durable Goal job authority. No writer, no caller-provided material
/// and no arbitrary provider choice. Job ID is also its one-use session ID.
pub struct GoalReadBroker {
    db: crate::Database,
    job_id: String,
    request_hash: String,
    provider: atm_application::goals::MaterialProvider,
    snapshot: Option<CommittedSnapshot>,
    kind: ReadKind,
}
pub(crate) fn selected_goal_provider(
    material: &atm_application::goals::MaterialContext,
) -> Result<atm_application::goals::MaterialProvider> {
    let selected = material
        .execution
        .steps
        .iter()
        .find(|s| s.kind == atm_application::definitions::StepKind::Agent)
        .and_then(|s| s.agent_version_id.as_ref())
        .and_then(|id| {
            material
                .execution
                .agents
                .iter()
                .find(|a| &a.agent_version_id == id)
        })
        .ok_or(BrokerError::ScopeDenied)?;
    material
        .policies
        .providers
        .iter()
        .find(|p| p.provider_id == selected.provider_id && p.model == selected.model)
        .cloned()
        .ok_or(BrokerError::ScopeDenied)
}
impl GoalReadBroker {
    pub async fn open(db: &crate::Database, job_id: &str) -> Result<Self> {
        Self::open_until(
            db,
            job_id,
            tokio::time::Instant::now() + std::time::Duration::from_secs(7200),
        )
        .await
    }
    pub(crate) async fn open_until(
        db: &crate::Database,
        job_id: &str,
        deadline: tokio::time::Instant,
    ) -> Result<Self> {
        Self::open_kind(db, job_id, deadline, ReadKind::Goal).await
    }
    async fn open_kind(
        db: &crate::Database,
        job_id: &str,
        deadline: tokio::time::Instant,
        kind: ReadKind,
    ) -> Result<Self> {
        if !broker::valid_id(job_id)
            || workspace_git::workspace_key(&db.data_root).ok().as_deref()
                != Some(&db.data_root_key)
        {
            return Err(BrokerError::ScopeDenied);
        }
        let (material, request_hash) = read_context(db, job_id, kind).await?;
        let provider = selected_goal_provider(&material)?;
        // Before approval only the explicitly selected repos may be read, from
        // pinned commits. Scope suggestions are not yet writer authorization.
        let selections = material
            .repositories
            .into_iter()
            .map(|repo| ReadSelection {
                repo,
                prefixes: vec![".".into()],
            })
            .collect();
        let snapshot = CommittedSnapshot::create_inner(
            &db.data_root,
            job_id,
            selections,
            Some((db, job_id, deadline, kind)),
        )
        .await?;
        let b = Self {
            db: db.clone(),
            job_id: job_id.into(),
            request_hash,
            provider,
            snapshot: Some(snapshot),
            kind,
        };
        b.check().await?;
        Ok(b)
    }
    async fn check(&self) -> Result<()> {
        let (_, hash) = read_context(&self.db, &self.job_id, self.kind).await?;
        if hash != self.request_hash {
            return Err(BrokerError::ScopeDenied);
        }
        Ok(())
    }
    pub(crate) fn provider(&self) -> &atm_application::goals::MaterialProvider {
        &self.provider
    }
    pub(crate) fn job_id(&self) -> &str {
        &self.job_id
    }
    pub async fn read(&self, repo: &str, path: &str) -> Result<FileData> {
        self.check().await?;
        let value = self
            .snapshot
            .as_ref()
            .ok_or(BrokerError::ScopeDenied)?
            .read(repo, path)
            .await?;
        self.check().await?;
        Ok(value)
    }
    pub async fn list(&self, repo: &str, path: &str) -> Result<Vec<FileEntry>> {
        self.check().await?;
        let value = self
            .snapshot
            .as_ref()
            .ok_or(BrokerError::ScopeDenied)?
            .list(repo, path)?;
        self.check().await?;
        Ok(value)
    }
    pub(crate) fn cleanup(mut self) -> Result<()> {
        self.snapshot
            .take()
            .ok_or(BrokerError::ScopeDenied)?
            .cleanup()
    }
}
impl Drop for GoalReadBroker {
    fn drop(&mut self) {
        // No untrusted writer ever receives this store. On failed setup or
        // dropped manager ownership cleanup only exact, private roots.
        if let Some(s) = self.snapshot.take() {
            let _ = s.cleanup();
        }
    }
}

/// A distinct typed issuer; only persisted Chat jobs can construct this.
pub struct ChatReadBroker(GoalReadBroker);
impl ChatReadBroker {
    pub async fn open_until(
        db: &crate::Database,
        job_id: &str,
        deadline: tokio::time::Instant,
    ) -> Result<Self> {
        Ok(Self(
            GoalReadBroker::open_kind(db, job_id, deadline, ReadKind::Chat).await?,
        ))
    }
    pub(crate) fn provider(&self) -> &atm_application::goals::MaterialProvider {
        self.0.provider()
    }
    pub(crate) fn job_id(&self) -> &str {
        self.0.job_id()
    }
    pub async fn read(&self, repo: &str, path: &str) -> Result<FileData> {
        self.0.read(repo, path).await
    }
    pub async fn list(&self, repo: &str, path: &str) -> Result<Vec<FileEntry>> {
        self.0.list(repo, path).await
    }
    pub(crate) fn cleanup(self) -> Result<()> {
        self.0.cleanup()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::DirBuilderExt, path::Path, process::Command};
    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().into()
    }
    async fn fixture(root: &Path, id: &str) -> MaterialRepository {
        std::fs::create_dir(root).unwrap();
        git(root, &["init", "-b", "main"]);
        git(root, &["config", "user.email", "fixture@example.invalid"]);
        git(root, &["config", "user.name", "Fixture"]);
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/file"), "committed").unwrap();
        std::fs::create_dir(root.join("other")).unwrap();
        std::fs::write(root.join("other/secret"), "outside").unwrap();
        std::fs::write(root.join("src/large"), vec![b'x'; 128 * 1024 + 1]).unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-m", "fixture"]);
        let info = crate::git::inspect(root.to_str().unwrap(), "main")
            .await
            .unwrap();
        MaterialRepository {
            repository_id: id.into(),
            canonical_path: info.root,
            common_dir_key: info.common_dir_key,
            source_branch: "main".into(),
            base_commit: info.base_commit,
            checks: vec![],
        }
    }
    #[tokio::test]
    async fn pinned_scope_no_dirty_source_and_no_alias() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        let id = atm_domain::Id::new().to_string();
        let material = fixture(&repo, &id).await;
        let data = t.path().join("data");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&data)
            .unwrap();
        // Production Database::open canonicalizes the private data root.
        // macOS tempdir can be /var/... (an alias of /private/var/...).
        let data = data.canonicalize().unwrap();
        let snapshot = CommittedSnapshot::create(
            &data,
            &atm_domain::Id::new().to_string(),
            vec![ReadSelection {
                repo: material,
                prefixes: vec!["src".into()],
            }],
        )
        .await
        .unwrap();
        std::fs::write(repo.join("src/file"), "dirty").unwrap();
        std::fs::write(repo.join("src/untracked"), "untracked").unwrap();
        git(&repo, &["add", "src/file"]);
        git(&repo, &["commit", "-m", "later"]);
        assert_eq!(
            snapshot.read(&id, "src/file").await.unwrap().bytes,
            b"committed"
        );
        assert_eq!(
            snapshot
                .list(&id, ".")
                .unwrap()
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["src"]
        );
        for path in [
            "src/untracked",
            "other/secret",
            "../secret",
            "/etc/passwd",
            "SRC/file",
            "src/.git/config",
            "src/．git/config",
            "src/large",
        ] {
            assert!(snapshot.read(&id, path).await.is_err(), "{path}");
        }
        assert!(snapshot.list(&id, "other").is_err());
        assert!(
            snapshot
                .read(&atm_domain::Id::new().to_string(), "src/file")
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(repo.join("src/file")).unwrap(), b"dirty");
        assert_eq!(
            std::fs::read(repo.join("src/untracked")).unwrap(),
            b"untracked"
        );
        snapshot.cleanup().unwrap();
    }
    #[tokio::test]
    async fn unsafe_source_or_symlink_fails_closed() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        let id = atm_domain::Id::new().to_string();
        let mut material = fixture(&repo, &id).await;
        std::os::unix::fs::symlink("/etc/passwd", repo.join("src/link")).unwrap();
        git(&repo, &["add", "src/link"]);
        git(&repo, &["commit", "-m", "link"]);
        material.base_commit = git(&repo, &["rev-parse", "HEAD"]);
        let data = t.path().join("data");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&data)
            .unwrap();
        // Production Database::open canonicalizes the private data root.
        // macOS tempdir can be /var/... (an alias of /private/var/...).
        let data = data.canonicalize().unwrap();
        assert!(
            CommittedSnapshot::create(
                &data,
                &atm_domain::Id::new().to_string(),
                vec![ReadSelection {
                    repo: material,
                    prefixes: vec![".".into()]
                }]
            )
            .await
            .is_err()
        );
        assert!(repo.join("src/link").is_symlink());
    }
    #[tokio::test]
    async fn cleanup_preserves_unrecognized_private_root_content() {
        let t = tempfile::tempdir().unwrap();
        let id = atm_domain::Id::new().to_string();
        let material = fixture(&t.path().join("repo"), &id).await;
        let data = t.path().join("data");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&data)
            .unwrap();
        // Production Database::open canonicalizes the private data root.
        // macOS tempdir can be /var/... (an alias of /private/var/...).
        let data = data.canonicalize().unwrap();
        let session = atm_domain::Id::new().to_string();
        let snapshot = CommittedSnapshot::create(
            &data,
            &session,
            vec![ReadSelection {
                repo: material,
                prefixes: vec![".".into()],
            }],
        )
        .await
        .unwrap();
        let extra = data.join("read-snapshots").join(session).join("unknown");
        std::fs::write(&extra, "preserve").unwrap();
        assert!(snapshot.cleanup().is_err());
        assert_eq!(std::fs::read(extra).unwrap(), b"preserve");
    }
    #[tokio::test]
    async fn alias_data_root_denied_but_canonical_root_works() {
        let t = tempfile::tempdir().unwrap();
        let repo = fixture(&t.path().join("repo"), &atm_domain::Id::new().to_string()).await;
        let data = t.path().join("data");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&data)
            .unwrap();
        let data = data.canonicalize().unwrap();
        let alias = t.path().join("alias");
        std::os::unix::fs::symlink(&data, &alias).unwrap();
        let selection = || {
            vec![ReadSelection {
                repo: repo.clone(),
                prefixes: vec![".".into()],
            }]
        };
        assert!(
            CommittedSnapshot::create(&alias, &atm_domain::Id::new().to_string(), selection())
                .await
                .is_err()
        );
        CommittedSnapshot::create(&data, &atm_domain::Id::new().to_string(), selection())
            .await
            .unwrap()
            .cleanup()
            .unwrap();
    }
}
