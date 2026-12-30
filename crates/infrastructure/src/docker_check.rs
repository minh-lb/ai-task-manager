//! Local Linux Docker check execution. The model never supplies host argv, mounts, or container IDs.
//! A container's exact owned stopped state is required for success; no execution lock is released here.
use crate::{
    Database,
    broker::{self, BrokerError},
    catalog,
    sandbox::PreparedCheck,
    scheduler::execution_record,
    workspace_git,
};
use atm_application::definitions::{canonical_hash, text_hash};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use std::{
    collections::BTreeMap,
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
};

pub const IMAGE: &str =
    "alpine:3.23.2@sha256:865b95f46d98cf867a156fe4a135ad3fe50d2056aa3f25ed31662dff6da4eb62";
const MAX_LOG: usize = 1024 * 1024;
type Result<T> = std::result::Result<T, BrokerError>;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckResult {
    pub job_id: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub passed: bool,
    pub stopped_confirmed: bool,
    pub error_code: Option<String>,
    pub stdout_hash: Option<String>,
    pub stderr_hash: Option<String>,
    pub truncated: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Completed,
    Timeout,
    Cancelled,
    Io,
}
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
    exit: Option<i32>,
    end: End,
}
impl Output {
    fn ok(&self) -> bool {
        self.end == End::Completed && self.exit == Some(0) && !self.truncated
    }
}
#[derive(Clone, Copy)]
enum CliError {
    Start,
    Uncertain,
}
async fn drain(
    reader: &mut (impl AsyncRead + Unpin),
    buf: &mut Vec<u8>,
    truncated: &mut bool,
) -> io::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        let available = MAX_LOG.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..available.min(n)]);
        if n > available {
            *truncated = true
        }
    }
}
async fn reap(child: &mut Child) -> std::result::Result<(), CliError> {
    if child.try_wait().ok().flatten().is_some() {
        return Ok(());
    }
    let _ = child.start_kill();
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(_)) => Ok(()),
        _ => Err(CliError::Uncertain),
    }
}
async fn wait_cancel(db: &Database, p: &PreparedCheck) {
    loop {
        let cancel:std::result::Result<Option<i64>,_>=sqlx::query_scalar("SELECT cancel_requested FROM sandbox_jobs WHERE id=? AND execution_id=? AND claim_token=? AND status='RUNNING'").bind(&p.id).bind(&p.execution_id).bind(&p.claim_token).fetch_optional(db.pool()).await;
        if !matches!(cancel, Ok(Some(0))) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
/// Only the operator-installed system CLI is trusted. Never resolve Docker from
/// a repository, relative PATH, or a candidate-controlled working directory.
fn docker_binary() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    for path in ["/usr/bin/docker", "/usr/local/bin/docker"] {
        let Ok(real) = std::fs::canonicalize(path) else {
            continue;
        };
        if !(real.starts_with("/usr/bin")
            || real.starts_with("/usr/local/bin")
            || real.starts_with("/usr/libexec/docker")
            || real.starts_with("/usr/local/libexec/docker"))
        {
            continue;
        }
        let Ok(m) = std::fs::metadata(&real) else {
            continue;
        };
        if m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0 && m.mode() & 0o111 != 0 {
            return Some(real);
        }
    }
    None
}
async fn cli(
    config: &Path,
    args: &[String],
    timeout: Duration,
    cancel: Option<(&Database, &PreparedCheck)>,
) -> std::result::Result<Output, CliError> {
    let mut cmd = Command::new(docker_binary().ok_or(CliError::Start)?);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .env("LC_ALL", "C")
        .current_dir(config)
        .arg("--host=unix:///var/run/docker.sock")
        .arg("--config")
        .arg(config)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|_| CliError::Start)?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        reap(&mut child).await?;
        return Err(CliError::Uncertain);
    };
    let (mut out, mut err) = (vec![], vec![]);
    let (mut out_trunc, mut err_trunc) = (false, false);
    let (exit, end) = {
        let read = async {
            let (_, _, status) = tokio::try_join!(
                drain(&mut stdout, &mut out, &mut out_trunc),
                drain(&mut stderr, &mut err, &mut err_trunc),
                child.wait()
            )?;
            Ok::<_, io::Error>(status.code())
        };
        let cancelled = async {
            if let Some((db, p)) = cancel {
                wait_cancel(db, p).await
            } else {
                std::future::pending::<()>().await
            }
        };
        tokio::select! {
            r=tokio::time::timeout(timeout,read)=>match r{Ok(Ok(code))=>(code,End::Completed),Ok(Err(_))=>(None,End::Io),Err(_)=>(None,End::Timeout)},
            _=cancelled=>(None,End::Cancelled),
        }
    };
    if end != End::Completed {
        reap(&mut child).await?;
    }
    Ok(Output {
        stdout: out,
        stderr: err,
        truncated: out_trunc || err_trunc || end != End::Completed,
        exit,
        end,
    })
}
fn strs(s: &[&str]) -> Vec<String> {
    s.iter().map(|v| v.to_string()).collect()
}
fn hex_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    id: String,
    name: String,
    config: Config,
    state: State,
    host_config: HostConfig,
    mounts: Vec<Mount>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Config {
    labels: BTreeMap<String, String>,
    user: String,
    working_dir: String,
    entrypoint: Option<Vec<String>>,
    cmd: Option<Vec<String>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostConfig {
    privileged: bool,
    readonly_rootfs: bool,
    network_mode: String,
    cap_drop: Option<Vec<String>>,
    cap_add: Option<Vec<String>>,
    security_opt: Option<Vec<String>>,
    memory: i64,
    nano_cpus: i64,
    pids_limit: Option<i64>,
    pid_mode: String,
    ipc_mode: String,
    tmpfs: Option<BTreeMap<String, String>>,
    restart_policy: RestartPolicy,
    devices: Option<Vec<serde_json::Value>>,
    device_requests: Option<Vec<serde_json::Value>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RestartPolicy {
    name: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    #[serde(rename = "Type")]
    kind: String,
    source: String,
    destination: String,
    #[serde(rename = "RW")]
    rw: bool,
}
impl Container {
    fn boundary_matches(&self, p: &PreparedCheck) -> bool {
        let h = &self.host_config;
        let cfg = &self.config;
        let uid = crate::effective_uid();
        let gid = unsafe { libc::getegid() };
        let mut cwd = format!("/workspace/{}", p.spec.repository_id);
        if p.spec.cwd_relative != "." {
            cwd.push('/');
            cwd.push_str(&p.spec.cwd_relative)
        }
        let Some(entry) = p.spec.argv.first() else {
            return false;
        };
        let cmd = cfg.cmd.as_deref().unwrap_or(&[]);
        let readonly_mounts = self
            .mounts
            .iter()
            .filter(|m| m.destination == "/workspace")
            .collect::<Vec<_>>();
        let mounts_ok = readonly_mounts.len() == 1
            && readonly_mounts[0].kind == "bind"
            && !readonly_mounts[0].rw
            && std::path::Path::new(&readonly_mounts[0].source) == p.snapshot_path
            && self.mounts.iter().all(|m| {
                m.destination == "/workspace" || (m.destination == "/tmp" && m.kind == "tmpfs")
            });
        mounts_ok
            && !h.privileged
            && h.readonly_rootfs
            && h.network_mode == "none"
            && h.cap_drop
                .as_ref()
                .is_some_and(|v| v.iter().any(|s| s == "ALL"))
            && h.cap_add.as_ref().is_none_or(Vec::is_empty)
            && h.security_opt.as_ref().is_some_and(|v| {
                v.iter().any(|s| {
                    matches!(
                        s.as_str(),
                        "no-new-privileges" | "no-new-privileges:true" | "no-new-privileges=true"
                    )
                })
            })
            && h.memory == 512 * 1024 * 1024
            && h.nano_cpus == 1_000_000_000
            && h.pids_limit == Some(128)
            && h.pid_mode != "host"
            && h.ipc_mode != "host"
            && h.restart_policy.name == "no"
            && h.devices.as_ref().is_none_or(Vec::is_empty)
            && h.device_requests.as_ref().is_none_or(Vec::is_empty)
            && h.tmpfs.as_ref().is_some_and(|m| {
                m.len() == 1
                    && m.get("/tmp").is_some_and(|v| {
                        ["nosuid", "nodev", "noexec"]
                            .iter()
                            .all(|s| v.split(',').any(|o| o == *s))
                    })
            })
            && cfg.user == format!("{uid}:{gid}")
            && cfg.working_dir == cwd
            && cfg.entrypoint.as_deref() == Some(std::slice::from_ref(entry))
            && cmd == &p.spec.argv[1..]
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct State {
    running: bool,
    restarting: bool,
    pid: i64,
    status: String,
    exit_code: i32,
}
impl State {
    fn stopped(&self) -> bool {
        !self.running
            && !self.restarting
            && self.pid == 0
            && matches!(self.status.as_str(), "created" | "exited")
    }
}
async fn inspect(
    config: &Path,
    p: &PreparedCheck,
    id: &str,
) -> std::result::Result<Container, CliError> {
    if !hex_id(id) {
        return Err(CliError::Uncertain);
    }
    let out = cli(
        config,
        &strs(&["container", "inspect", id]),
        Duration::from_secs(10),
        None,
    )
    .await?;
    if !out.ok() {
        return Err(CliError::Uncertain);
    }
    let mut rows: Vec<Container> =
        serde_json::from_slice(&out.stdout).map_err(|_| CliError::Uncertain)?;
    if rows.len() != 1 {
        return Err(CliError::Uncertain);
    }
    let c = rows.pop().ok_or(CliError::Uncertain)?;
    if c.id != id
        || c.name != format!("/{}", p.container_name)
        || c.config.labels.get("com.atm.job") != Some(&p.id)
        || c.config.labels.get("com.atm.execution") != Some(&p.execution_id)
        || c.config.labels.get("com.atm.nonce") != Some(&p.ownership_nonce)
    {
        return Err(CliError::Uncertain);
    }
    Ok(c)
}
async fn stop_remove(
    config: &Path,
    p: &PreparedCheck,
    id: &str,
) -> std::result::Result<State, CliError> {
    let mut c = inspect(config, p, id).await?;
    if !c.state.stopped() {
        // The exact ID and all ownership labels were verified above. Never signal a name.
        let _ = cli(
            config,
            &strs(&["container", "kill", id]),
            Duration::from_secs(10),
            None,
        )
        .await;
        c = inspect(config, p, id).await?;
    }
    if !c.state.stopped() {
        return Err(CliError::Uncertain);
    }
    // Removal also prevents a delayed create/start request from resurrecting this stopped ID.
    let removed = cli(
        config,
        &strs(&["container", "rm", id]),
        Duration::from_secs(10),
        None,
    )
    .await?;
    if !removed.ok() || std::str::from_utf8(&removed.stdout).ok().map(str::trim) != Some(id) {
        return Err(CliError::Uncertain);
    }
    Ok(c.state)
}
fn mount_path(path: &Path) -> Result<&str> {
    let s = path.to_str().ok_or(BrokerError::ScopeDenied)?;
    if !path.is_absolute() || s.chars().any(|c| c.is_control() || matches!(c, ',' | '"')) {
        return Err(BrokerError::ScopeDenied);
    }
    Ok(s)
}
fn docker_args(p: &PreparedCheck) -> Result<Vec<String>> {
    let source = mount_path(&p.snapshot_path)?;
    let uid = crate::effective_uid();
    let gid = unsafe { libc::getegid() };
    if uid == 0 {
        return Err(BrokerError::Unavailable);
    }
    let mut cwd = format!("/workspace/{}", p.spec.repository_id);
    if p.spec.cwd_relative != "." {
        cwd.push('/');
        cwd.push_str(&p.spec.cwd_relative)
    }
    let entry = p.spec.argv.first().ok_or(BrokerError::ScopeDenied)?;
    let mut argv = strs(&[
        "container",
        "create",
        "--pull=never",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--pids-limit=128",
        "--memory=512m",
        "--cpus=1",
        "--restart=no",
        "--no-healthcheck",
        "--log-driver=json-file",
        "--log-opt=max-size=1m",
        "--log-opt=max-file=1",
        "--tmpfs=/tmp:rw,nosuid,nodev,noexec,size=64m",
        "--env=HOME=/tmp",
    ]);
    argv.extend([
        format!("--name={}", p.container_name),
        format!("--label=com.atm.job={}", p.id),
        format!("--label=com.atm.execution={}", p.execution_id),
        format!("--label=com.atm.nonce={}", p.ownership_nonce),
        format!("--user={uid}:{gid}"),
        format!("--mount=type=bind,source={source},target=/workspace,readonly"),
        format!("--workdir={cwd}"),
        format!("--entrypoint={entry}"),
        IMAGE.into(),
    ]);
    argv.extend(p.spec.argv.iter().skip(1).cloned());
    Ok(argv)
}
fn store_logs(p: &PreparedCheck, output: &Output) -> Result<(String, String)> {
    use std::io::Write;
    let root = p.snapshot_path.parent().ok_or(BrokerError::Unavailable)?;
    if workspace_git::workspace_key(&p.snapshot_path).map_err(|_| BrokerError::Unavailable)?
        != p.snapshot_key
    {
        return Err(BrokerError::Conflict);
    }
    for (name, bytes) in [
        ("stdout.bin", &output.stdout),
        ("stderr.bin", &output.stderr),
    ] {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(root.join(name))
            .map_err(|_| BrokerError::Unavailable)?;
        out.write_all(bytes).map_err(|_| BrokerError::Unavailable)?;
        out.sync_all().map_err(|_| BrokerError::Unavailable)?;
    }
    Ok((text_hash(&output.stdout), text_hash(&output.stderr)))
}
impl Database {
    /// Read-only readiness probe of the exact trusted daemon and pinned image.
    /// Never pull an image, execute a candidate, or use inherited Docker config.
    pub(crate) async fn docker_ready(&self) -> bool {
        if !cfg!(target_os = "linux")
            || docker_binary().is_none()
            || workspace_git::workspace_key(&self.data_root)
                .ok()
                .as_deref()
                != Some(&self.data_root_key)
        {
            return false;
        }
        let parent = self.data_root.join("dispatch-probes");
        if workspace_git::private_parent(&parent).is_err() {
            return false;
        }
        let Ok(config) = workspace_git::OwnedDir::create(&parent.join(catalog::id())) else {
            return false;
        };
        let available = matches!(cli(config.path(), &strs(&["version","--format","{{.Server.Version}}"]),Duration::from_secs(10),None).await,Ok(ref o) if o.ok())
            && matches!(cli(config.path(),&strs(&["image","inspect","--format","{{.Id}}",IMAGE]),Duration::from_secs(10),None).await,Ok(ref o) if o.ok() && std::str::from_utf8(&o.stdout).ok().and_then(|s|s.trim().strip_prefix("sha256:")).is_some_and(hex_id));
        config.rollback().is_ok() && available
    }
}
impl Database {
    /// Intent only. The worker observes it and confirms the exact container stopped.
    pub async fn request_cancel_sandbox_job(
        &self,
        execution: &str,
        claim: &str,
        job: &str,
    ) -> Result<bool> {
        if ![execution, claim, job].into_iter().all(broker::valid_id) {
            return Err(BrokerError::ScopeDenied);
        }
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        // SNAPSHOT_READY is still unstarted. CREATING/RUNNING must be stopped by the worker.
        let n=sqlx::query("UPDATE sandbox_jobs SET cancel_requested=1,status=CASE WHEN status='SNAPSHOT_READY' THEN 'FAILED' ELSE status END,stopped_confirmed=CASE WHEN status='SNAPSHOT_READY' THEN 1 ELSE stopped_confirmed END,error_code=CASE WHEN status='SNAPSHOT_READY' THEN 'CANCELLED' ELSE error_code END,finished_at=CASE WHEN status='SNAPSHOT_READY' THEN ? ELSE finished_at END,updated_at=? WHERE id=? AND execution_id=? AND claim_token=? AND status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING')").bind(catalog::now()).bind(catalog::now()).bind(job).bind(execution).bind(claim).execute(&mut *tx).await?.rows_affected();
        tx.commit().await?;
        Ok(n == 1)
    }
    /// Recheck the durable intent, then detach a managed worker so dropping the caller
    /// cannot abandon its owned container. On process restart the durable job is interrupted.
    pub async fn run_prepared_check(&self, p: PreparedCheck) -> Result<CheckResult> {
        self.verify_prepared_check(&p).await?;
        let db = self.clone();
        tokio::spawn(async move { db.run_docker_worker(p).await })
            .await
            .map_err(|_| BrokerError::Unavailable)?
    }
    async fn fail_before_create(&self, p: &PreparedCheck, code: &str) -> Result<CheckResult> {
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let n=sqlx::query("UPDATE sandbox_jobs SET status='FAILED',stopped_confirmed=1,error_code=?,finished_at=?,updated_at=? WHERE id=? AND execution_id=? AND claim_token=? AND status='SNAPSHOT_READY' AND container_id IS NULL").bind(code).bind(catalog::now()).bind(catalog::now()).bind(&p.id).bind(&p.execution_id).bind(&p.claim_token).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(BrokerError::Conflict);
        }
        tx.commit().await?;
        Ok(CheckResult {
            job_id: p.id.clone(),
            status: "FAILED".into(),
            exit_code: None,
            passed: false,
            stopped_confirmed: true,
            error_code: Some(code.into()),
            stdout_hash: None,
            stderr_hash: None,
            truncated: false,
        })
    }
    async fn interrupted_check(&self, p: &PreparedCheck, code: &str) -> Result<CheckResult> {
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let n=sqlx::query("UPDATE sandbox_jobs SET interrupted_from=status,status='INTERRUPTED',error_code=?,updated_at=? WHERE id=? AND execution_id=? AND claim_token=? AND status IN ('CREATING','CREATED','RUNNING')").bind(code).bind(catalog::now()).bind(&p.id).bind(&p.execution_id).bind(&p.claim_token).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(BrokerError::Conflict);
        }
        let row=sqlx::query("SELECT task_id,revision FROM executions WHERE id=? AND claim_token=? AND status IN ('RUNNING','VERIFYING','FIXING','STOPPING','INTERRUPTED') AND stopped_confirmed=0").bind(&p.execution_id).bind(&p.claim_token).fetch_optional(&mut *tx).await?.ok_or(BrokerError::ScopeDenied)?;
        let task: String = row.try_get("task_id")?;
        let rev: i64 = row.try_get("revision")?;
        sqlx::query("UPDATE executions SET status='INTERRUPTED',failure_reason=?,revision=revision+1,updated_at=? WHERE id=? AND claim_token=?").bind(code).bind(catalog::now()).bind(&p.execution_id).bind(&p.claim_token).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE tasks SET status='INTERRUPTED',revision=revision+1,updated_at=? WHERE id=?",
        )
        .bind(catalog::now())
        .bind(&task)
        .execute(&mut *tx)
        .await?;
        execution_record(
            &mut tx,
            &task,
            &p.execution_id,
            rev + 1,
            "sandbox.interrupted",
            json!({"sandboxJobId":p.id,"reason":code,"locksRetained":true}),
        )
        .await?;
        tx.commit().await?;
        Ok(CheckResult {
            job_id: p.id.clone(),
            status: "INTERRUPTED".into(),
            exit_code: None,
            passed: false,
            stopped_confirmed: false,
            error_code: Some(code.into()),
            stdout_hash: None,
            stderr_hash: None,
            truncated: true,
        })
    }
    async fn finish_check(
        &self,
        p: &PreparedCheck,
        id: &str,
        exit: Option<i32>,
        mut code: Option<&str>,
        output: Output,
        repos: Vec<String>,
    ) -> Result<CheckResult> {
        // Re-hash frozen input after the owned container was stopped and removed.
        let path = p.snapshot_path.clone();
        let key = p.snapshot_key.clone();
        let digest = p.snapshot_digest.clone();
        let frozen = tokio::task::spawn_blocking(move || {
            let manifest = crate::broker_fs::verify_manifest(&path, &key, &repos)?;
            Ok::<_, BrokerError>(canonical_hash(&manifest.entries)? == digest)
        })
        .await;
        if !matches!(frozen, Ok(Ok(true))) {
            code = Some("SNAPSHOT_CHANGED")
        }
        let logs = store_logs(p, &output);
        if logs.is_err() {
            code = Some("LOG_PERSIST_FAILED")
        }
        let (stdout_hash, stderr_hash) = logs
            .map(|(a, b)| (Some(a), Some(b)))
            .unwrap_or((None, None));
        let status = if code.is_none() { "FINISHED" } else { "FAILED" };
        let now = catalog::now();
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let n=sqlx::query("UPDATE sandbox_jobs SET status=?,stopped_confirmed=1,exit_code=?,error_code=?,stdout_hash=?,stderr_hash=?,stdout_bytes=?,stderr_bytes=?,truncated=?,updated_at=?,finished_at=? WHERE id=? AND execution_id=? AND claim_token=? AND container_id=? AND status IN ('CREATED','RUNNING')")
            .bind(status).bind(exit).bind(code).bind(&stdout_hash).bind(&stderr_hash).bind(output.stdout.len() as i64).bind(output.stderr.len() as i64).bind(output.truncated).bind(&now).bind(&now).bind(&p.id).bind(&p.execution_id).bind(&p.claim_token).bind(id).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(BrokerError::Conflict);
        }
        tx.commit().await?;
        Ok(CheckResult {
            job_id: p.id.clone(),
            status: status.into(),
            exit_code: exit,
            passed: code.is_none() && exit == Some(p.spec.expected_exit_code) && !output.truncated,
            stopped_confirmed: true,
            error_code: code.map(str::to_owned),
            stdout_hash,
            stderr_hash,
            truncated: output.truncated,
        })
    }
    async fn run_docker_worker(&self, p: PreparedCheck) -> Result<CheckResult> {
        if !cfg!(target_os = "linux") {
            return self.fail_before_create(&p, "SANDBOX_UNAVAILABLE").await;
        }
        let args = match docker_args(&p) {
            Ok(a) => a,
            Err(_) => return self.fail_before_create(&p, "SANDBOX_UNAVAILABLE").await,
        };
        let root = p.snapshot_path.parent().ok_or(BrokerError::Unavailable)?;
        let config = root.join("docker-config");
        if std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&config)
            .is_err()
        {
            return self.fail_before_create(&p, "SANDBOX_UNAVAILABLE").await;
        }
        if !matches!(cli(&config,&strs(&["version","--format","{{.Server.Version}}"]),Duration::from_secs(10),None).await,Ok(ref o) if o.ok())
        {
            return self.fail_before_create(&p, "SANDBOX_UNAVAILABLE").await;
        }
        if !matches!(cli(&config,&strs(&["image","inspect","--format","{{.Id}}",IMAGE]),Duration::from_secs(10),None).await,Ok(ref o) if o.ok() && std::str::from_utf8(&o.stdout).ok().and_then(|s|s.trim().strip_prefix("sha256:")).is_some_and(hex_id))
        {
            return self
                .fail_before_create(&p, "SANDBOX_IMAGE_UNAVAILABLE")
                .await;
        }
        // Exact authority again after runtime preflight, before persisting create intent.
        self.verify_prepared_check(&p).await?;
        let gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let (auth, spec) = broker::authorize_check(
            &mut tx,
            &p.execution_id,
            &p.claim_token,
            &p.step_run_id,
            &p.spec.id,
        )
        .await?;
        if auth.goal_hash != p.goal_hash
            || canonical_hash(&spec)? != canonical_hash(&p.spec)?
            || workspace_git::workspace_key(&p.snapshot_path)
                .map_err(|_| BrokerError::Unavailable)?
                != p.snapshot_key
        {
            return Err(BrokerError::ScopeDenied);
        }
        let repos = auth
            .envelope
            .repositories
            .iter()
            .map(|r| r.repository_id.clone())
            .collect::<Vec<_>>();
        let n=sqlx::query("UPDATE sandbox_jobs SET status='CREATING',updated_at=? WHERE id=? AND execution_id=? AND claim_token=? AND goal_hash=? AND status='SNAPSHOT_READY' AND cancel_requested=0 AND snapshot_digest=? AND snapshot_key=?").bind(catalog::now()).bind(&p.id).bind(&p.execution_id).bind(&p.claim_token).bind(&p.goal_hash).bind(&p.snapshot_digest).bind(&p.snapshot_key).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(BrokerError::Conflict);
        }
        tx.commit().await?;
        drop(gate);
        let created = match cli(&config, &args, Duration::from_secs(30), None).await {
            Ok(o) if o.ok() => o,
            _ => {
                return self
                    .interrupted_check(&p, "CONTAINER_CREATE_UNCERTAIN")
                    .await;
            }
        };
        let id = match std::str::from_utf8(&created.stdout) {
            Ok(s) if hex_id(s.trim()) => s.trim().to_owned(),
            _ => return self.interrupted_check(&p, "CONTAINER_ID_UNCERTAIN").await,
        };
        let boundary = match inspect(&config, &p, &id).await {
            Ok(c) if c.state.stopped() && c.state.status == "created" => c.boundary_matches(&p),
            _ => {
                return self
                    .interrupted_check(&p, "CONTAINER_OWNERSHIP_UNCERTAIN")
                    .await;
            }
        };

        // The verified ID is durable before any start request.
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let n=sqlx::query("UPDATE sandbox_jobs SET status='CREATED',container_id=?,updated_at=? WHERE id=? AND claim_token=? AND status='CREATING' AND container_id IS NULL").bind(&id).bind(catalog::now()).bind(&p.id).bind(&p.claim_token).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(BrokerError::Conflict);
        }
        tx.commit().await?;
        if !boundary {
            if stop_remove(&config, &p, &id).await.is_err() {
                return self.interrupted_check(&p, "CONTAINER_STOP_UNCERTAIN").await;
            }
            return self
                .finish_check(
                    &p,
                    &id,
                    None,
                    Some("CONTAINER_BOUNDARY_MISMATCH"),
                    Output {
                        stdout: vec![],
                        stderr: vec![],
                        truncated: false,
                        exit: None,
                        end: End::Io,
                    },
                    repos,
                )
                .await;
        }
        // Cancel before start and recheck that this approved step is still active.
        let gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let permitted = broker::authorize_check(
            &mut tx,
            &p.execution_id,
            &p.claim_token,
            &p.step_run_id,
            &p.spec.id,
        )
        .await
        .is_ok();
        let changed = if permitted {
            sqlx::query("UPDATE sandbox_jobs SET status='RUNNING',updated_at=? WHERE id=? AND claim_token=? AND container_id=? AND status='CREATED' AND cancel_requested=0").bind(catalog::now()).bind(&p.id).bind(&p.claim_token).bind(&id).execute(&mut *tx).await?.rows_affected()
        } else {
            0
        };
        tx.commit().await?;
        drop(gate);
        if changed != 1 {
            if stop_remove(&config, &p, &id).await.is_err() {
                return self.interrupted_check(&p, "CONTAINER_STOP_UNCERTAIN").await;
            }
            return self
                .finish_check(
                    &p,
                    &id,
                    None,
                    Some("CANCELLED"),
                    Output {
                        stdout: vec![],
                        stderr: vec![],
                        truncated: false,
                        exit: None,
                        end: End::Cancelled,
                    },
                    repos,
                )
                .await;
        }
        let output = match cli(
            &config,
            &strs(&["container", "start", "--attach", &id]),
            Duration::from_secs(p.spec.timeout_seconds as u64),
            Some((self, &p)),
        )
        .await
        {
            Ok(o) => o,
            Err(_) => Output {
                stdout: vec![],
                stderr: vec![],
                truncated: true,
                exit: None,
                end: End::Io,
            },
        };
        let state = match stop_remove(&config, &p, &id).await {
            Ok(s) => s,
            Err(_) => return self.interrupted_check(&p, "CONTAINER_STOP_UNCERTAIN").await,
        };
        let code = match output.end {
            End::Timeout => Some("CHECK_TIMEOUT"),
            End::Cancelled => Some("CANCELLED"),
            End::Io => Some("CHECK_ATTACH_FAILED"),
            End::Completed
                if state.status != "exited" || (state.exit_code == 0 && output.exit != Some(0)) =>
            {
                Some("CHECK_START_OR_EXIT_UNCONFIRMED")
            }
            End::Completed => None,
        };
        let exit = (state.status == "exited").then_some(state.exit_code);
        self.finish_check(&p, &id, exit, code, output, repos).await
    }
}

/// Recovery uses only durable manager-owned full container IDs and exact labels.
/// A successful daemon list is necessary to establish absence, never a failed inspect.
pub(crate) async fn reconcile_container(
    db: &Database,
    p: &PreparedCheck,
    id: &str,
    action: atm_application::tasks::ReconcileAction,
) -> bool {
    use atm_application::tasks::ReconcileAction;
    if !cfg!(target_os = "linux")
        || !hex_id(id)
        || !broker::valid_id(&p.id)
        || !broker::valid_id(&p.execution_id)
        || p.container_name != format!("atm-check-{}", p.id)
        || workspace_git::workspace_key(&db.data_root).ok().as_deref() != Some(&db.data_root_key)
    {
        return false;
    }
    let parent = db.data_root.join("dispatch-probes");
    if workspace_git::private_parent(&parent).is_err() {
        return false;
    }
    let Ok(config) = workspace_git::OwnedDir::create(&parent.join(catalog::id())) else {
        return false;
    };
    let args = vec![
        "container".into(),
        "ls".into(),
        "-a".into(),
        "--no-trunc".into(),
        "--filter".into(),
        format!("id={id}"),
        "--format".into(),
        "{{.ID}}".into(),
    ];
    let result = async {
        let out = cli(config.path(), &args, Duration::from_secs(10), None)
            .await
            .ok()?;
        if !out.ok() {
            return None;
        }
        let ids = std::str::from_utf8(&out.stdout)
            .ok()?
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Some(true);
        }
        if ids != [id] {
            return None;
        }
        let c = inspect(config.path(), p, id).await.ok()?;
        if action == ReconcileAction::Inspect {
            return Some(false);
        }
        if !c.state.stopped() && action != ReconcileAction::TerminateOwned {
            return Some(false);
        }
        // Reinspect in stop_remove; only this immutable full ID and owner labels
        // may be targeted. No numeric PID from disk is ever signalled.
        stop_remove(config.path(), p, id).await.ok()?;
        Some(true)
    }
    .await
    .unwrap_or(false);
    config.rollback().is_ok() && result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture_command() -> PreparedCheck {
        PreparedCheck {
            id: "job".into(),
            execution_id: "run".into(),
            step_run_id: "step".into(),
            spec: atm_application::catalog::CheckSpec {
                id: "check".into(),
                repository_id: "repo".into(),
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    "echo approved".into(),
                    "--privileged".into(),
                ],
                cwd_relative: "src".into(),
                timeout_seconds: 10,
                expected_exit_code: 0,
                required: true,
            },
            snapshot_digest: "digest".into(),
            snapshot_path: std::path::PathBuf::from("/tmp/atm-snapshot"),
            claim_token: "claim".into(),
            goal_hash: "hash".into(),
            container_name: "atm-check-job".into(),
            ownership_nonce: "owner".into(),
            snapshot_key: "key".into(),
        }
    }
    #[test]
    fn command_flags_are_fixed_and_approved_argv_follows_image() {
        let p = fixture_command();
        if crate::effective_uid() == 0 {
            assert!(docker_args(&p).is_err());
            return;
        }
        let argv = docker_args(&p).unwrap();
        let i = argv.iter().position(|a| a == IMAGE).unwrap();
        assert_eq!(&argv[i + 1..], &["-c", "echo approved", "--privileged"]);
        for flag in [
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--pull=never",
            "--security-opt=no-new-privileges",
            "--workdir=/workspace/repo/src",
            "--entrypoint=sh",
            "--log-opt=max-size=1m",
        ] {
            assert!(argv[..i].iter().any(|a| a == flag), "{flag}")
        }
        assert!(!argv[..i].iter().any(|a| a == "--privileged"));
        assert_eq!(argv.iter().filter(|a| a.starts_with("--mount=")).count(), 1);
        assert!(
            argv.iter()
                .any(|a| a
                    == "--mount=type=bind,source=/tmp/atm-snapshot,target=/workspace,readonly")
        );
    }
    #[test]
    fn inspected_container_must_match_exact_approved_boundary() {
        let p = fixture_command();
        let uid = crate::effective_uid();
        let gid = unsafe { libc::getegid() };
        let template = json!({
            "Id":"a".repeat(64),"Name":"/atm-check-job",
            "Config":{"Labels":{},"User":format!("{uid}:{gid}"),"WorkingDir":"/workspace/repo/src","Entrypoint":["sh"],"Cmd":["-c","echo approved","--privileged"]},
            "State":{"Running":false,"Restarting":false,"Pid":0,"Status":"created","ExitCode":0},
            "HostConfig":{"Privileged":false,"ReadonlyRootfs":true,"NetworkMode":"none","CapDrop":["ALL"],"CapAdd":null,"SecurityOpt":["no-new-privileges"],"Memory":536870912,"NanoCpus":1000000000,"PidsLimit":128,"PidMode":"","IpcMode":"private","Tmpfs":{"/tmp":"rw,nosuid,nodev,noexec,size=64m"},"RestartPolicy":{"Name":"no"},"Devices":[],"DeviceRequests":null},
            "Mounts":[{"Type":"bind","Source":"/tmp/atm-snapshot","Destination":"/workspace","RW":false}]
        });
        let parsed: Container = serde_json::from_value(template.clone()).unwrap();
        assert!(parsed.boundary_matches(&p));
        for (path, value) in [
            ("/HostConfig/NetworkMode", json!("host")),
            ("/HostConfig/Privileged", json!(true)),
            ("/Mounts/0/RW", json!(true)),
            ("/Config/Cmd", json!(["-c", "another command"])),
            ("/Config/User", json!("0:0")),
        ] {
            let mut altered = template.clone();
            *altered.pointer_mut(path).unwrap() = value;
            let parsed: Container = serde_json::from_value(altered).unwrap();
            assert!(!parsed.boundary_matches(&p), "{path}");
        }
    }
    #[tokio::test]
    async fn output_capture_drains_and_reports_truncation() {
        let mut source = tokio::io::repeat(7).take((MAX_LOG + 100) as u64);
        let mut data = Vec::new();
        let mut truncated = false;
        drain(&mut source, &mut data, &mut truncated).await.unwrap();
        assert_eq!(data.len(), MAX_LOG);
        assert!(truncated);
    }
}
