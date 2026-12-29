//! Read-only registration/preflight inspection. Never checkout, fetch, stash, run hooks or execute repo scripts.
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitIdentity {
    pub root: String,
    pub common_dir_key: String,
    pub base_commit: String,
}
#[derive(Debug, thiserror::Error)]
#[error(
    "Repository must be an accessible, standalone Git worktree root with an existing local branch"
)]
pub struct InvalidRepository;
async fn git(root: &Path, args: &[&str]) -> Result<String, InvalidRepository> {
    let mut command = Command::new("git");
    // Preserve only executable lookup; never inherit provider, Git configuration, or SSH credentials.
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").ok_or(InvalidRepository)?)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(root)
        .args(args);
    let result = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .map_err(|_| InvalidRepository)?
        .map_err(|_| InvalidRepository)?;
    if !result.status.success() || result.stdout.len() > 8192 {
        return Err(InvalidRepository);
    }
    let output = String::from_utf8(result.stdout).map_err(|_| InvalidRepository)?;
    let output = if output.is_empty() {
        ""
    } else {
        output.strip_suffix('\n').ok_or(InvalidRepository)?
    };
    if output.chars().any(char::is_control) {
        return Err(InvalidRepository);
    }
    Ok(output.to_owned())
}
async fn inspect_root(path: &str) -> Result<(PathBuf, String), InvalidRepository> {
    if path.len() > 4096 || path.chars().any(char::is_control) || !Path::new(path).is_absolute() {
        return Err(InvalidRepository);
    }
    let root = Path::new(path)
        .canonicalize()
        .map_err(|_| InvalidRepository)?;
    if !root.is_dir() {
        return Err(InvalidRepository);
    }
    // Fail closed for linked worktrees, submodules, bare repos and symlinked metadata.
    let dot = root.join(".git");
    if !std::fs::symlink_metadata(&dot)
        .map_err(|_| InvalidRepository)?
        .is_dir()
    {
        return Err(InvalidRepository);
    }
    let top = PathBuf::from(git(&root, &["rev-parse", "--show-toplevel"]).await?)
        .canonicalize()
        .map_err(|_| InvalidRepository)?;
    let common = PathBuf::from(
        git(
            &root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?,
    )
    .canonicalize()
    .map_err(|_| InvalidRepository)?;
    if top != root
        || common != dot.canonicalize().map_err(|_| InvalidRepository)?
        || git(&root, &["rev-parse", "--is-bare-repository"]).await? != "false"
    {
        return Err(InvalidRepository);
    }
    if !git(&root, &["rev-parse", "--show-superproject-working-tree"])
        .await?
        .is_empty()
    {
        return Err(InvalidRepository);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = common.metadata().map_err(|_| InvalidRepository)?;
        Ok((root, format!("{}:{}", m.dev(), m.ino())))
    }
    #[cfg(not(unix))]
    Err(InvalidRepository)
}
async fn resolve_commit(root: &Path, reference: &str) -> Result<String, InvalidRepository> {
    let base = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .await?;
    if !matches!(base.len(), 40 | 64) || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(InvalidRepository);
    }
    Ok(base)
}
pub async fn inspect(path: &str, branch: &str) -> Result<GitIdentity, InvalidRepository> {
    if branch.is_empty() || branch.len() > 255 || branch.chars().any(char::is_control) {
        return Err(InvalidRepository);
    }
    let (root, common_dir_key) = inspect_root(path).await?;
    let reference = format!("refs/heads/{branch}");
    git(&root, &["check-ref-format", &reference]).await?;
    let base_commit = resolve_commit(&root, &reference).await?;
    Ok(GitIdentity {
        root: root
            .into_os_string()
            .into_string()
            .map_err(|_| InvalidRepository)?,
        common_dir_key,
        base_commit,
    })
}
/// After a fenced claim, resolve only the pinned object; branch movement cannot alter the snapshot.
pub async fn inspect_pinned(path: &str, commit: &str) -> Result<GitIdentity, InvalidRepository> {
    if !matches!(commit.len(), 40 | 64)
        || !commit
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(InvalidRepository);
    }
    let (root, common_dir_key) = inspect_root(path).await?;
    let base_commit = resolve_commit(&root, commit).await?;
    if base_commit != commit {
        return Err(InvalidRepository);
    }
    Ok(GitIdentity {
        root: root
            .into_os_string()
            .into_string()
            .map_err(|_| InvalidRepository)?,
        common_dir_key,
        base_commit,
    })
}

/// Validate explicit prefixes against the committed tree, not dirty working files.
/// New nonexistent paths are allowed; existing symlink/gitlink/file ancestors are not.
pub async fn prefix_safe_at_commit(
    root: &str,
    commit: &str,
    prefix: &str,
) -> Result<(), InvalidRepository> {
    if !atm_application::catalog::valid_relative(prefix)
        || commit.is_empty()
        || commit.len() > 128
        || !commit.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(InvalidRepository);
    }
    if prefix == "." {
        return Ok(());
    }
    let parts: Vec<&str> = prefix.split('/').collect();
    for i in 1..=parts.len() {
        let path = parts[..i].join("/");
        let mode = git(
            Path::new(root),
            &[
                "--literal-pathspecs",
                "ls-tree",
                "--full-tree",
                "--format=%(objectmode)",
                commit,
                "--",
                &path,
            ],
        )
        .await?;
        if mode.is_empty() {
            return Ok(());
        }
        match mode.as_str() {
            "040000" => {}
            "100644" | "100755" if i == parts.len() => {}
            _ => return Err(InvalidRepository),
        }
    }
    Ok(())
}
