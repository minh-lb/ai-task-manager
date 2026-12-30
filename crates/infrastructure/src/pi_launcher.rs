//! Trusted no-tool Pi launcher. Runtime installation is supplied by the manager,
//! never model input, a repository, or a provider settings request. Tool bridge
//! authorization and durable process supervision are separate boundaries.
use crate::{
    Database,
    pi_bridge::{Bridge, BridgeGrant},
    pi_rpc::{PiSession, RpcError, ShutdownProof},
};
use atm_application::{
    goals::MaterialProvider,
    settings::{ProviderConfig, ProviderKind},
};
use sqlx::{Row, Sqlite, Transaction};
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("Trusted Pi runtime is missing or incompatible")]
    Runtime,
    #[error("Private Pi session directory unavailable")]
    Directory,
    #[error("Selected provider configuration or credential changed or unavailable")]
    Provider,
    #[error("Pi startup failed")]
    Process,
    #[error("Pi process termination uncertain")]
    Uncertain,
}
impl From<RpcError> for LaunchError {
    fn from(_: RpcError) -> Self {
        Self::Process
    }
}
type Result<T> = std::result::Result<T, LaunchError>;

fn safe_mode(meta: &fs::Metadata) -> bool {
    meta.permissions().mode() & 0o022 == 0
}
fn private_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.is_dir() && m.uid() == crate::effective_uid() && m.permissions().mode() & 0o077 == 0
    })
}
fn identity(meta: &fs::Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}
fn create_private(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|_| LaunchError::Directory)
}
fn runtime_entry(root: &Path, relative: &str, directory: bool) -> Result<PathBuf> {
    let mut p = root.to_owned();
    let mut parts = Path::new(relative).components().peekable();
    while let Some(part) = parts.next() {
        p.push(part);
        let m = fs::symlink_metadata(&p).map_err(|_| LaunchError::Runtime)?;
        if !safe_mode(&m)
            || if parts.peek().is_some() || directory {
                !m.is_dir()
            } else {
                !m.is_file()
            }
        {
            return Err(LaunchError::Runtime);
        }
    }
    Ok(p)
}
fn bounded_json(path: &Path) -> Result<serde_json::Value> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| LaunchError::Runtime)?;
    let m = file.metadata().map_err(|_| LaunchError::Runtime)?;
    if !m.is_file() || !safe_mode(&m) || m.len() > 65536 {
        return Err(LaunchError::Runtime);
    }
    let mut bytes = Vec::new();
    file.take(65537)
        .read_to_end(&mut bytes)
        .map_err(|_| LaunchError::Runtime)?;
    if bytes.len() > 65536 {
        return Err(LaunchError::Runtime);
    }
    serde_json::from_slice(&bytes).map_err(|_| LaunchError::Runtime)
}

pub struct RuntimeBundle {
    node: PathBuf,
    root: PathBuf,
    node_key: (u64, u64),
    root_key: (u64, u64),
}
impl RuntimeBundle {
    /// Paths originate solely from the trusted manager installer/launcher.
    /// Package lock verification is done at installation; this guards version
    /// and unsafe replacement, not malicious code installed by the operator.
    pub async fn open(node: &Path, root: &Path) -> Result<Self> {
        if !node.is_absolute() || !root.is_absolute() {
            return Err(LaunchError::Runtime);
        }
        let node = node.canonicalize().map_err(|_| LaunchError::Runtime)?;
        let root = root.canonicalize().map_err(|_| LaunchError::Runtime)?;
        let n = fs::symlink_metadata(&node).map_err(|_| LaunchError::Runtime)?;
        let r = fs::symlink_metadata(&root).map_err(|_| LaunchError::Runtime)?;
        if !n.is_file()
            || !safe_mode(&n)
            || n.permissions().mode() & 0o111 == 0
            || !r.is_dir()
            || !safe_mode(&r)
        {
            return Err(LaunchError::Runtime);
        }
        let bundle = Self {
            node,
            root,
            node_key: identity(&n),
            root_key: identity(&r),
        };
        bundle.cli()?;
        // Trusted executable, bounded output and duration; --version only.
        let mut command = Command::new(&bundle.node);
        command
            .arg("--version")
            .env_clear()
            .current_dir(&bundle.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|_| LaunchError::Runtime)?;
        let stdout = child.stdout.take().ok_or(LaunchError::Runtime)?;
        let probe = tokio::time::timeout(Duration::from_secs(5), async {
            let mut bytes = Vec::new();
            stdout.take(32).read_to_end(&mut bytes).await?;
            let status = child.wait().await?;
            Ok::<_, std::io::Error>((status, bytes))
        })
        .await;
        if !matches!(probe,Ok(Ok((status,bytes))) if status.success() && bytes==b"v24.24.0\n") {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            return Err(LaunchError::Runtime);
        }
        Ok(bundle)
    }
    fn cli(&self) -> Result<PathBuf> {
        for (path, key) in [(&self.node, self.node_key), (&self.root, self.root_key)] {
            let current = fs::symlink_metadata(path).map_err(|_| LaunchError::Runtime)?;
            if !safe_mode(&current) || identity(&current) != key {
                return Err(LaunchError::Runtime);
            }
        }
        let package = runtime_entry(
            &self.root,
            "node_modules/@earendil-works/pi-coding-agent/package.json",
            false,
        )?;
        let info = bounded_json(&package)?;
        if info["name"] != "@earendil-works/pi-coding-agent"
            || info["version"] != "1.12.0"
            || info["bin"]["pi"] != "dist/bundle/cli.js"
        {
            return Err(LaunchError::Runtime);
        }
        runtime_entry(
            &self.root,
            "node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js",
            false,
        )
    }
    fn command(&self, session: &PrivateSession, provider: &str, model: &str) -> Result<Command> {
        self.command_with_bridge(session, provider, model, None)
    }
    fn command_with_bridge(
        &self,
        session: &PrivateSession,
        provider: &str,
        model: &str,
        bridge: Option<&BridgeGrant>,
    ) -> Result<Command> {
        session.verify()?;
        let cli = self.cli()?;
        let mut c = Command::new(&self.node);
        c.arg(cli)
            .args(["--mode", "rpc", "--no-session", "--offline", "--agent-dir"])
            .arg(&session.agent)
            .args([
                "--provider",
                provider,
                "--model",
                model,
                "--no-builtin-tools",
                "--no-extensions",
                "--no-mcp",
                "--no-skills",
                "--no-prompt-templates",
                "--no-themes",
                "--no-context-files",
            ])
            .current_dir(&session.cwd)
            .env_clear()
            .env("HOME", &session.home)
            .env("XDG_CONFIG_HOME", &session.home)
            .env("XDG_CACHE_HOME", &session.tmp)
            .env("XDG_DATA_HOME", &session.home)
            .env("TMPDIR", &session.tmp)
            .env("PATH", self.node.parent().ok_or(LaunchError::Runtime)?)
            .env("CI", "true")
            .env("PI_OFFLINE", "1")
            .env("DO_NOT_TRACK", "1");
        if let Some(grant) = bridge {
            let extension = runtime_entry(&self.root, "bridge.ts", false)?;
            c.arg("--extension")
                .arg(extension)
                .args(["--tools", grant.tools()])
                .env("ATM_BRIDGE_SOCKET", &grant.path)
                .env("ATM_BRIDGE_TOKEN", grant.token.as_str())
                .env("ATM_BRIDGE_MODE", grant.mode());
        } else {
            c.arg("--no-tools");
        }
        // SAFETY: umask is async-signal-safe; no allocations in pre_exec.
        unsafe {
            c.pre_exec(|| {
                libc::umask(0o077);
                Ok(())
            });
        }
        Ok(c)
    }
}

pub struct PrivateSession {
    root: PathBuf,
    cwd: PathBuf,
    home: PathBuf,
    agent: PathBuf,
    tmp: PathBuf,
    keys: Vec<(u64, u64)>,
}
impl PrivateSession {
    /// Only canonical manager session IDs, never a file path or task input.
    /// A failed/replaced directory is retained for reconciliation, not reused.
    pub fn create(data_root: &Path, id: &str) -> Result<Self> {
        if id
            .parse::<atm_domain::Id>()
            .ok()
            .is_none_or(|i| i.to_string() != id)
            || !private_dir(data_root)
        {
            return Err(LaunchError::Directory);
        }
        let parent = data_root.join("runtime-sessions");
        match fs::DirBuilder::new().mode(0o700).create(&parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(LaunchError::Directory),
        }
        if !private_dir(&parent) {
            return Err(LaunchError::Directory);
        }
        let root = parent.join(id);
        create_private(&root)?;
        let mut session = Self {
            cwd: root.join("cwd"),
            home: root.join("home"),
            agent: root.join("agent"),
            tmp: root.join("tmp"),
            root,
            keys: vec![],
        };
        for p in [&session.cwd, &session.home, &session.agent, &session.tmp] {
            create_private(p)?;
        }
        session.keys = session
            .paths()
            .iter()
            .map(|p| {
                fs::symlink_metadata(p)
                    .map(|m| identity(&m))
                    .map_err(|_| LaunchError::Directory)
            })
            .collect::<Result<Vec<_>>>()?;
        // The runtime may write its own private files. Restrict child umask in
        // the command pre-exec rather than modifying the whole manager process.
        File::open(&session.root)
            .and_then(|f| f.sync_all())
            .map_err(|_| LaunchError::Directory)?;
        File::open(&parent)
            .and_then(|f| f.sync_all())
            .map_err(|_| LaunchError::Directory)?;
        Ok(session)
    }
    pub fn path(&self) -> &Path {
        &self.root
    }
    fn paths(&self) -> [&Path; 5] {
        [&self.root, &self.cwd, &self.home, &self.agent, &self.tmp]
    }
    fn verify(&self) -> Result<()> {
        if !self.root.parent().is_some_and(private_dir) || self.keys.len() != 5 {
            return Err(LaunchError::Directory);
        }
        for (p, key) in self.paths().into_iter().zip(&self.keys) {
            let current = fs::symlink_metadata(p).map_err(|_| LaunchError::Directory)?;
            if identity(&current) != *key {
                return Err(LaunchError::Directory);
            }

            if !private_dir(p)
                || fs::read_dir(p)
                    .map_err(|_| LaunchError::Directory)?
                    .next()
                    .is_some()
                    && p != self.root
            {
                return Err(LaunchError::Directory);
            }
        }
        Ok(())
    }
    fn claim_launch(&self) -> Result<()> {
        self.verify()?;
        let marker = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.root.join("launch-intent"))
            .map_err(|_| LaunchError::Directory)?;
        marker
            .sync_all()
            .and_then(|_| File::open(&self.root)?.sync_all())
            .map_err(|_| LaunchError::Directory)?;
        Ok(())
    }
}
pub(crate) fn provider_identity(kind: ProviderKind) -> (&'static str, &'static str) {
    match kind {
        ProviderKind::Openai => ("openai", "OPENAI_API_KEY"),
        ProviderKind::Anthropic => ("anthropic", "ANTHROPIC_API_KEY"),
        ProviderKind::Google => ("google", "GEMINI_API_KEY"),
    }
}
impl Database {
    /// Trusted manager startup only. No API for changing executable paths.
    pub async fn configure_pi_runtime(&self, node: &Path, root: &Path) -> Result<()> {
        let bundle = RuntimeBundle::open(node, root).await?;
        self.pi_runtime
            .set(std::sync::Arc::new(bundle))
            .map_err(|_| LaunchError::Runtime)
    }
    pub(crate) async fn selected_provider_revision(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        material: &MaterialProvider,
    ) -> Result<i64> {
        let revision: i64 =
            sqlx::query_scalar("SELECT revision FROM providers WHERE id=? AND archived_at IS NULL")
                .bind(&material.provider_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(|_| LaunchError::Provider)?
                .ok_or(LaunchError::Provider)?;
        let (_, secret) = self.selected_credential(tx, material, revision).await?;
        drop(secret);
        Ok(revision)
    }
    async fn selected_credential(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        material: &MaterialProvider,
        revision: i64,
    ) -> Result<(&'static str, Zeroizing<String>)> {
        let row = sqlx::query(
            "SELECT revision,config_json,credential_ref,archived_at FROM providers WHERE id=?",
        )
        .bind(&material.provider_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| LaunchError::Provider)?
        .ok_or(LaunchError::Provider)?;
        let actual: i64 = row.try_get("revision").map_err(|_| LaunchError::Provider)?;
        let archived: Option<String> = row
            .try_get("archived_at")
            .map_err(|_| LaunchError::Provider)?;
        let raw: String = row
            .try_get("config_json")
            .map_err(|_| LaunchError::Provider)?;
        let config: ProviderConfig =
            serde_json::from_str(&raw).map_err(|_| LaunchError::Provider)?;
        if actual != revision
            || archived.is_some()
            || !config.valid()
            || config.kind != material.kind
            || config.endpoint != material.endpoint
            || !config
                .kind
                .capability()
                .models
                .contains(&material.model.as_str())
        {
            return Err(LaunchError::Provider);
        }
        let reference: Option<String> = row
            .try_get("credential_ref")
            .map_err(|_| LaunchError::Provider)?;
        let secret = self
            .secrets
            .read_for_runtime(&reference.ok_or(LaunchError::Provider)?)
            .map_err(|_| LaunchError::Provider)?;
        Ok((provider_identity(config.kind).1, secret))
    }
    /// Manager-only call. The coordinator must authorize exact selected
    /// material and persist session/process identity; no prompt is sent here.
    /// Hold the immediate DB transaction through spawn so rotation cannot
    /// interleave credential read and launch.
    pub async fn launch_selected_pi(
        &self,
        bundle: &RuntimeBundle,
        dir: &PrivateSession,
        material: &MaterialProvider,
        provider_revision: i64,
    ) -> Result<PiSession> {
        self.launch_pi_inner(bundle, dir, material, provider_revision, None)
            .await
    }
    /// Bridge is tied to this exact broker-authorized provider/model and
    /// private session. No arbitrary extension path, tool list or host command.
    pub async fn launch_selected_pi_with_bridge(
        &self,
        bundle: &RuntimeBundle,
        dir: &PrivateSession,
        material: &MaterialProvider,
        provider_revision: i64,
        bridge: &Bridge,
    ) -> Result<PiSession> {
        bridge
            .grant
            .check(
                dir.root
                    .file_name()
                    .and_then(|v| v.to_str())
                    .ok_or(LaunchError::Directory)?,
                Some(material),
            )
            .map_err(|_| LaunchError::Provider)?;
        self.launch_pi_inner(
            bundle,
            dir,
            material,
            provider_revision,
            Some(&bridge.grant),
        )
        .await
    }
    async fn launch_pi_inner(
        &self,
        bundle: &RuntimeBundle,
        dir: &PrivateSession,
        material: &MaterialProvider,
        provider_revision: i64,
        bridge: Option<&BridgeGrant>,
    ) -> Result<PiSession> {
        if dir.root.parent() != Some(self.data_root.join("runtime-sessions").as_path())
            || crate::workspace_git::workspace_key(&self.data_root)
                .ok()
                .as_deref()
                != Some(&self.data_root_key)
        {
            return Err(LaunchError::Directory);
        }
        let mut tx = self.begin().await.map_err(|_| LaunchError::Provider)?;
        let (key, secret) = self
            .selected_credential(&mut tx, material, provider_revision)
            .await?;
        let mut c = if let Some(grant) = bridge {
            grant
                .check(
                    dir.root
                        .file_name()
                        .and_then(|v| v.to_str())
                        .ok_or(LaunchError::Directory)?,
                    Some(material),
                )
                .map_err(|_| LaunchError::Provider)?;
            bundle.command_with_bridge(
                dir,
                provider_identity(material.kind).0,
                &material.model,
                Some(grant),
            )?
        } else {
            bundle.command(dir, provider_identity(material.kind).0, &material.model)?
        };
        dir.claim_launch()?;
        c.env(key, secret.as_str());
        let child = PiSession::spawn_trusted(c)?;
        drop(secret);
        if tx.commit().await.is_err() {
            return Err(
                if child.shutdown(Duration::from_secs(5)).await == ShutdownProof::Stopped {
                    LaunchError::Provider
                } else {
                    LaunchError::Uncertain
                },
            );
        }
        Ok(child)
    }
    #[cfg(test)]
    async fn runtime_credential(
        &self,
        material: &MaterialProvider,
        revision: i64,
    ) -> Result<(&'static str, Zeroizing<String>)> {
        let mut tx = self.begin().await.map_err(|_| LaunchError::Provider)?;
        let result = self
            .selected_credential(&mut tx, material, revision)
            .await?;
        tx.commit().await.map_err(|_| LaunchError::Provider)?;
        Ok(result)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::DataDirectory;
    use atm_application::goals::MaterialProvider;
    use atm_application::settings::{CredentialInput, ProviderInput, ProviderKind};
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    #[tokio::test]
    async fn launch_selection_never_exposes_stale_or_foreign_credentials() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = DataDirectory::open(temp.path()).unwrap();
        let db = Database::open(root.path()).await.unwrap();
        let p = db
            .create_provider(
                ProviderInput {
                    name: "test".into(),
                    kind: ProviderKind::Openai,
                    endpoint: "https://api.openai.com/v1".into(),
                    model: "gpt-4.1".into(),
                },
                "launch-fixture",
            )
            .await
            .unwrap();
        let snapshot = MaterialProvider {
            provider_id: p.id.clone(),
            kind: p.kind,
            endpoint: p.endpoint.clone(),
            model: "gpt-4.1-mini".into(),
        };
        assert!(db.runtime_credential(&snapshot, p.revision).await.is_err());
        let p = db
            .set_provider_credential(
                &p.id,
                CredentialInput {
                    revision: p.revision,
                    credential: "fixture-not-secret".into(),
                },
            )
            .await
            .unwrap();
        assert!(
            db.runtime_credential(&snapshot, p.revision - 1)
                .await
                .is_err()
        );
        let (key, secret) = db.runtime_credential(&snapshot, p.revision).await.unwrap();
        assert_eq!(key, "OPENAI_API_KEY");
        assert_eq!(secret.as_str(), "fixture-not-secret");
        let mut bad = snapshot.clone();
        bad.endpoint = "http://127.0.0.1/".into();
        assert!(db.runtime_credential(&bad, p.revision).await.is_err());
        bad = snapshot.clone();
        bad.kind = ProviderKind::Anthropic;
        assert!(db.runtime_credential(&bad, p.revision).await.is_err());
        let reference: String =
            sqlx::query_scalar("SELECT credential_ref FROM providers WHERE id=?")
                .bind(&p.id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        let path = root.path().join("secrets").join(reference);
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/dev/null", &path).unwrap();
        assert!(db.runtime_credential(&snapshot, p.revision).await.is_err());
        db.close().await;
    }

    #[test]
    fn session_directories_private_unique_and_not_reused() {
        let t = tempfile::tempdir().unwrap();
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let id = atm_domain::Id::new().to_string();
        let s = PrivateSession::create(t.path(), &id).unwrap();
        for p in [&s.root, &s.cwd, &s.home, &s.agent, &s.tmp] {
            assert_eq!(
                std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert!(PrivateSession::create(t.path(), &id).is_err());
        s.claim_launch().unwrap();
        assert!(s.claim_launch().is_err());
        std::fs::rename(&s.cwd, s.root.join("old-cwd")).unwrap();
        create_private(&s.cwd).unwrap();
        assert!(s.verify().is_err());
        assert!(PrivateSession::create(t.path(), "../escape").is_err());
        let outside = PathBuf::from(t.path()).join("outside");
        assert!(!outside.exists());
    }
    #[tokio::test]
    async fn incompatible_runtime_and_replaced_paths_denied() {
        let t = tempfile::tempdir().unwrap();
        let package = t
            .path()
            .join("node_modules/@earendil-works/pi-coding-agent");
        std::fs::create_dir_all(package.join("dist/bundle")).unwrap();
        let node = t.path().join("node");
        std::fs::write(&node, "#!/bin/sh\nprintf 'v24.24.0\\n'\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        let cli = package.join("dist/bundle/cli.js");
        std::fs::write(&cli, "// fixture only").unwrap();
        let manifest = package.join("package.json");
        std::fs::write(&manifest,r#"{"name":"@earendil-works/pi-coding-agent","version":"0.0.0","bin":{"pi":"dist/bundle/cli.js"}}"#).unwrap();
        assert!(RuntimeBundle::open(&node, t.path()).await.is_err());
        std::fs::write(&manifest,r#"{"name":"@earendil-works/pi-coding-agent","version":"1.12.0","bin":{"pi":"dist/bundle/cli.js"}}"#).unwrap();
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o770)).unwrap();
        assert!(
            RuntimeBundle::open(&node, t.path()).await.is_err(),
            "group-writable runtime must not execute"
        );
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        for mode in [0o770, 0o707] {
            std::fs::set_permissions(&node, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(
                RuntimeBundle::open(&node, t.path()).await.is_err(),
                "group/world-writable Node executable must not be launched"
            );
        }
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bundle = RuntimeBundle::open(&node, t.path()).await.unwrap();
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let dir = PrivateSession::create(temp.path(), &atm_domain::Id::new().to_string()).unwrap();
        std::fs::write(dir.agent.join("models.json"), "{}").unwrap();
        assert!(bundle.command(&dir, "openai", "gpt-4.1").is_err());
        std::fs::remove_file(dir.agent.join("models.json")).unwrap();
        let command = bundle.command(&dir, "openai", "gpt-4.1").unwrap();
        let args = command
            .as_std()
            .get_args()
            .map(|v| v.to_string_lossy())
            .collect::<Vec<_>>();
        for flag in [
            "--no-tools",
            "--no-builtin-tools",
            "--no-extensions",
            "--no-mcp",
            "--no-skills",
            "--no-context-files",
            "--offline",
        ] {
            assert!(args.iter().any(|arg| arg == flag));
        }
        std::fs::remove_file(&cli).unwrap();
        std::os::unix::fs::symlink(&node, &cli).unwrap();
        assert!(bundle.command(&dir, "openai", "gpt-4.1").is_err());
        std::fs::remove_file(&cli).unwrap();
        std::fs::write(&cli, "fixture").unwrap();
        std::fs::rename(&node, t.path().join("old-node")).unwrap();
        std::fs::write(&node, "#!/bin/sh\nexit 0\n").unwrap();
        assert!(bundle.command(&dir, "openai", "gpt-4.1").is_err());
    }
    #[tokio::test]
    async fn pinned_private_launcher_loopback() {
        // Explicit CI integration test. Never runs a real provider or uses
        // operator credentials. Ordinary cargo test runs the other cases only.
        let Some(url) = std::env::var_os("ATM_TEST_PI_FIXTURE_URL") else {
            return;
        };
        let url = url.into_string().unwrap();
        assert!(url.starts_with("http://127.0.0.1:") && url.ends_with("/v1"));
        let node = PathBuf::from(std::env::var_os("ATM_TEST_PI_NODE").unwrap());
        let root = PathBuf::from(std::env::var_os("ATM_TEST_PI_ROOT").unwrap());
        let bundle = RuntimeBundle::open(&node, &root).await.unwrap();
        let t = tempfile::tempdir().unwrap();
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let dir = PrivateSession::create(t.path(), &atm_domain::Id::new().to_string()).unwrap();
        let command = bundle.command(&dir, "atm-fixture", "atm-fixture").unwrap();
        dir.claim_launch().unwrap();
        // Fixture only: production command refuses any pre-existing agent file,
        // and production selection is restricted to the three built-in providers.
        let models = serde_json::json!({"providers":{"atm-fixture":{"baseUrl":url,"api":"openai-completions","apiKey":"fixture-not-a-secret","models":[{"id":"atm-fixture","name":"ATM fixture","reasoning":false,"input":["text"],"contextWindow":16384,"maxTokens":1024}]}}});
        std::fs::write(
            dir.agent.join("models.json"),
            serde_json::to_vec(&models).unwrap(),
        )
        .unwrap();
        let env = command.as_std().get_envs().collect::<Vec<_>>();
        assert!(env.iter().all(|(k, _)| {
            [
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "TMPDIR",
                "PATH",
                "CI",
                "PI_OFFLINE",
                "DO_NOT_TRACK",
            ]
            .iter()
            .any(|key| k == key)
        }));
        let mut session = PiSession::spawn_trusted(command).unwrap();
        let result = async {
            session
                .handshake("atm-fixture", "atm-fixture", Duration::from_secs(20))
                .await?;
            session
                .prompt("private-launcher-probe", Duration::from_secs(30))
                .await
        }
        .await;
        let stopped = session.shutdown(Duration::from_secs(5)).await;
        assert_eq!(stopped, ShutdownProof::Stopped);
        assert_eq!(
            result.unwrap(),
            crate::pi_rpc::PromptResult::Completed("ATM_PRIVATE_OK".into())
        );
        assert!(!dir.cwd.join(".git").exists());
    }
    #[tokio::test]
    async fn pinned_private_bridge_loopback() {
        let Some(url) = std::env::var_os("ATM_TEST_PI_BRIDGE_URL") else {
            return;
        };
        let url = url.into_string().unwrap();
        assert!(url.starts_with("http://127.0.0.1:") && url.ends_with("/v1"));
        let node = PathBuf::from(std::env::var_os("ATM_TEST_PI_NODE").unwrap());
        let root = PathBuf::from(std::env::var_os("ATM_TEST_PI_ROOT").unwrap());
        let bundle = RuntimeBundle::open(&node, &root).await.unwrap();
        let t = tempfile::tempdir().unwrap();
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let id = atm_domain::Id::new().to_string();
        let dir = PrivateSession::create(t.path(), &id).unwrap();
        // Explicit negative fixture tests extension load and generic errors
        // on machines where filesystem Unix socket binding is prohibited.
        let unavailable = std::env::var_os("ATM_TEST_PI_BRIDGE_UNAVAILABLE").is_some();
        let bridge = if unavailable {
            None
        } else {
            Some(Bridge::fixture(&id, Duration::from_secs(60)).unwrap())
        };
        let no_socket = if std::env::var_os("ATM_TEST_PI_BRIDGE_TESTER").is_some() {
            assert!(unavailable);
            BridgeGrant::unavailable_tester_fixture(&id)
        } else {
            BridgeGrant::unavailable_fixture(&id)
        };
        let grant = match &bridge {
            Some(bridge) => {
                bridge.grant.check(&id, None).unwrap();
                &bridge.grant
            }
            None => &no_socket,
        };
        let command = bundle
            .command_with_bridge(&dir, "atm-fixture", "atm-fixture", Some(grant))
            .unwrap();
        dir.claim_launch().unwrap();
        let models = serde_json::json!({"providers":{"atm-fixture":{"baseUrl":url,"api":"openai-completions","apiKey":"fixture-not-a-secret","models":[{"id":"atm-fixture","name":"ATM fixture","reasoning":false,"input":["text"],"contextWindow":16384,"maxTokens":1024}]}}});
        std::fs::write(
            dir.agent.join("models.json"),
            serde_json::to_vec(&models).unwrap(),
        )
        .unwrap();
        let mut session = PiSession::spawn_trusted(command).unwrap();
        let result = async {
            session
                .handshake("atm-fixture", "atm-fixture", Duration::from_secs(20))
                .await?;
            session
                .prompt("private-bridge-probe", Duration::from_secs(30))
                .await
        }
        .await;
        let stopped = session.shutdown(Duration::from_secs(5)).await;
        if let Some(bridge) = bridge {
            bridge.revoke().await.unwrap();
        }
        assert_eq!(stopped, ShutdownProof::Stopped);
        let crate::pi_rpc::PromptResult::Completed(text) = result.unwrap() else {
            panic!("fixture did not complete");
        };
        if unavailable {
            assert_eq!(text, "ATM_BRIDGE_UNAVAILABLE_OK");
        } else {
            // Synthetic Goal format is exercised but never persisted or approved.
            let goal: atm_application::goals::Goal = serde_json::from_str(&text).unwrap();
            assert_eq!(goal.objective, "ATM_BRIDGE_FIXTURE_ONLY");
            assert_eq!(goal.scope[0].allowed_prefixes, vec!["src"]);
            assert!(goal.acceptance_criteria[0].required);
        }
    }
}
