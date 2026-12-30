//! Per-session private model-tool IPC. Only a manager-authorized ToolBroker
//! can create a production endpoint; each dispatch revalidates durable scope.
use crate::broker::{self, BrokerError, ToolBroker, WriteExpectation};
use atm_application::goals::MaterialProvider;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::watch,
    task::JoinHandle,
    time::{Instant, timeout},
};
use zeroize::{Zeroize, Zeroizing};

const MAX_FRAME: usize = 1024 * 1024;
const MAX_TEXT: usize = 128 * 1024;
const MAX_CALLS: usize = 4096;
const IO_LIMIT: Duration = Duration::from_secs(5);
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    #[error("Private tool endpoint unavailable")]
    Unavailable,
    #[error("Tool capability revoked or expired")]
    Revoked,
    #[error("Tool endpoint did not drain")]
    Uncertain,
}
type Result<T> = std::result::Result<T, BridgeError>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    token: String,
    request: ToolRequest,
}
impl Drop for Request {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum ToolRequest {
    Read {
        repo: String,
        path: String,
    },
    List {
        repo: String,
        path: String,
    },
    Write {
        repo: String,
        path: String,
        text: String,
        expected: String,
    },
    Delete {
        repo: String,
        path: String,
        expected: String,
    },
    Mkdir {
        repo: String,
        path: String,
    },
    RunCheck {
        check_id: String,
    },
}
impl ToolRequest {
    fn writes(&self) -> bool {
        matches!(
            self,
            Self::Write { .. } | Self::Delete { .. } | Self::Mkdir { .. }
        )
    }
}
enum Authority {
    Execution(Box<ToolBroker>),
    Goal(Box<crate::readonly_git::GoalReadBroker>),
    Chat(Box<crate::readonly_git::ChatReadBroker>),
    #[cfg(test)]
    Fixture,
}
fn denied(code: &str) -> Value {
    json!({"ok":false,"code":code})
}
fn success(value: Value) -> Value {
    json!({"ok":true,"result":value})
}
fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn error(e: BrokerError) -> Value {
    denied(match e {
        BrokerError::ScopeDenied => "SCOPE_DENIED",
        BrokerError::Conflict => "CONTENT_CONFLICT",
        BrokerError::LimitExceeded => "LIMIT_EXCEEDED",
        BrokerError::Unavailable => "BROKER_UNAVAILABLE",
    })
}
impl Authority {
    fn cleanup(self) -> Result<()> {
        match self {
            Self::Goal(b) => b.cleanup().map_err(|_| BridgeError::Uncertain),
            Self::Chat(b) => b.cleanup().map_err(|_| BridgeError::Uncertain),
            _ => Ok(()),
        }
    }
    async fn execute(
        &self,
        request: &ToolRequest,
        expiry: Instant,
        stop: watch::Receiver<bool>,
    ) -> Value {
        let result = match self {
            Self::Execution(b) => match request {
                ToolRequest::Read { repo, path } => match b.read(repo, path).await {
                    Ok(file) if file.bytes.len() <= MAX_TEXT => match String::from_utf8(file.bytes)
                    {
                        Ok(text) => Ok(
                            json!({"text":text,"sha256":file.sha256,"executable":file.executable}),
                        ),
                        Err(_) => return denied("NON_TEXT_FILE"),
                    },
                    Ok(_) => return denied("LIMIT_EXCEEDED"),
                    Err(e) => Err(e),
                },
                ToolRequest::List { repo, path } => b
                    .list(repo, path)
                    .await
                    .map(|entries| json!({"entries":entries})),
                ToolRequest::Write {
                    repo,
                    path,
                    text,
                    expected,
                } => {
                    if text.len() > MAX_TEXT {
                        return denied("LIMIT_EXCEEDED");
                    }
                    let expectation = if expected == "absent" {
                        WriteExpectation::Absent
                    } else if hash(expected) {
                        WriteExpectation::Sha256(expected.clone())
                    } else {
                        return denied("INVALID_REQUEST");
                    };
                    b.write(repo, path, text.as_bytes().to_vec(), expectation)
                        .await
                        .map(|sha| json!({"sha256":sha}))
                }
                ToolRequest::Delete {
                    repo,
                    path,
                    expected,
                } => {
                    if !hash(expected) {
                        return denied("INVALID_REQUEST");
                    }
                    b.delete(repo, path, expected).await.map(|_| json!({}))
                }
                ToolRequest::Mkdir { repo, path } => b.mkdir(repo, path).await.map(|_| json!({})),
                ToolRequest::RunCheck { check_id } => b
                    .run_check(check_id, expiry, Some(stop))
                    .await
                    .map(|result| json!(result)),
            },
            Self::Goal(b) => match request {
                ToolRequest::Read { repo, path } => match b.read(repo, path).await {
                    Ok(file) => match String::from_utf8(file.bytes) {
                        Ok(text) => Ok(
                            json!({"text":text,"sha256":file.sha256,"executable":file.executable}),
                        ),
                        Err(_) => return denied("NON_TEXT_FILE"),
                    },
                    Err(e) => Err(e),
                },
                ToolRequest::List { repo, path } => b
                    .list(repo, path)
                    .await
                    .map(|entries| json!({"entries":entries})),
                _ => Err(BrokerError::ScopeDenied),
            },
            Self::Chat(b) => match request {
                ToolRequest::Read { repo, path } => match b.read(repo, path).await {
                    Ok(file) => match String::from_utf8(file.bytes) {
                        Ok(text) => Ok(
                            json!({"text":text,"sha256":file.sha256,"executable":file.executable}),
                        ),
                        Err(_) => return denied("NON_TEXT_FILE"),
                    },
                    Err(e) => Err(e),
                },
                ToolRequest::List { repo, path } => b
                    .list(repo, path)
                    .await
                    .map(|entries| json!({"entries":entries})),
                _ => Err(BrokerError::ScopeDenied),
            },
            #[cfg(test)]
            Self::Fixture => match request {
                ToolRequest::Read { repo, path }
                    if repo == "00000000-0000-4000-8000-000000000001" && path == "src/file" =>
                {
                    Ok(
                        json!({"text":"fixture","sha256":atm_application::definitions::text_hash(b"fixture"),"executable":false}),
                    )
                }
                _ => Err(BrokerError::ScopeDenied),
            },
        };
        match result {
            Ok(value) => success(value),
            Err(e) => error(e),
        }
    }
}
fn key(m: &fs::Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}
struct SocketRoot {
    root: PathBuf,
    root_key: (u64, u64),
    socket: PathBuf,
    socket_key: Option<(u64, u64)>,
}
impl SocketRoot {
    fn create() -> Result<Self> {
        // Short manager-created random private path works with macOS sockaddr_un
        // even if the data directory is under a long Application Support path.
        let root = Path::new("/tmp").join(format!("atm-pi-{}", atm_domain::Id::new()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(|_| BridgeError::Unavailable)?;
        let meta = fs::symlink_metadata(&root).map_err(|_| BridgeError::Unavailable)?;
        let socket = root.join("broker.sock");
        if socket.as_os_str().as_bytes().len() >= 100
            || !meta.is_dir()
            || meta.uid() != crate::effective_uid()
            || meta.permissions().mode() & 0o077 != 0
        {
            return Err(BridgeError::Unavailable);
        }
        Ok(Self {
            root,
            root_key: key(&meta),
            socket,
            socket_key: None,
        })
    }
    fn bind(&mut self) -> Result<UnixListener> {
        let listener = UnixListener::bind(&self.socket).map_err(|_| BridgeError::Unavailable)?;
        let meta = fs::symlink_metadata(&self.socket).map_err(|_| BridgeError::Unavailable)?;
        if !meta.file_type().is_socket() || meta.uid() != crate::effective_uid() {
            return Err(BridgeError::Unavailable);
        }
        self.socket_key = Some(key(&meta));
        fs::set_permissions(&self.socket, fs::Permissions::from_mode(0o600))
            .map_err(|_| BridgeError::Unavailable)?;
        Ok(listener)
    }
}
impl Drop for SocketRoot {
    fn drop(&mut self) {
        // Never recursively remove, or unlink a replacement socket/directory.
        if fs::symlink_metadata(&self.root).is_ok_and(|m| {
            m.is_dir() && key(&m) == self.root_key && m.uid() == crate::effective_uid()
        }) {
            if fs::symlink_metadata(&self.socket).is_ok_and(|m| {
                m.file_type().is_socket()
                    && Some(key(&m)) == self.socket_key
                    && m.uid() == crate::effective_uid()
            }) {
                let _ = fs::remove_file(&self.socket);
            }
            let _ = fs::remove_dir(&self.root);
        }
    }
}
pub(crate) struct BridgeGrant {
    pub(crate) path: PathBuf,
    pub(crate) token: Zeroizing<String>,
    pub(crate) write: bool,
    checks: bool,
    pub(crate) session_id: String,
    pub(crate) provider: Option<MaterialProvider>,
    expiry: Instant,
    live: watch::Receiver<bool>,
}
impl BridgeGrant {
    #[cfg(test)]
    pub(crate) fn unavailable_fixture(session_id: &str) -> Self {
        let (_tx, live) = watch::channel(false);
        Self {
            path: Path::new("/tmp")
                .join(format!("atm-pi-unavailable-{}", atm_domain::Id::new()))
                .join("broker.sock"),
            token: Zeroizing::new("fixture-capability-not-a-secret".into()),
            write: false,
            checks: false,
            session_id: session_id.into(),
            provider: None,
            expiry: Instant::now() + Duration::from_secs(60),
            live,
        }
    }
    #[cfg(test)]
    pub(crate) fn unavailable_tester_fixture(session_id: &str) -> Self {
        let mut grant = Self::unavailable_fixture(session_id);
        grant.checks = true;
        grant
    }
    pub(crate) fn check(&self, session: &str, material: Option<&MaterialProvider>) -> Result<()> {
        if self.session_id != session
            || *self.live.borrow()
            || self.live.has_changed().is_err()
            || Instant::now() >= self.expiry
        {
            return Err(BridgeError::Revoked);
        }
        match (&self.provider, material) {
            (Some(a), Some(b))
                if a.provider_id == b.provider_id
                    && a.kind == b.kind
                    && a.endpoint == b.endpoint
                    && a.model == b.model =>
            {
                Ok(())
            }
            #[cfg(test)]
            (None, None) => Ok(()),
            _ => Err(BridgeError::Revoked),
        }
    }
    pub(crate) fn tools(&self) -> &'static str {
        if self.write {
            "atm_read,atm_list,atm_write,atm_delete,atm_mkdir"
        } else if self.checks {
            "atm_read,atm_list,atm_run_check"
        } else {
            "atm_read,atm_list"
        }
    }
    pub(crate) fn mode(&self) -> &'static str {
        if self.write {
            "developer"
        } else if self.checks {
            "tester"
        } else {
            "reader"
        }
    }
}
pub struct Bridge {
    pub(crate) grant: BridgeGrant,
    stop: watch::Sender<bool>,
    worker: Option<JoinHandle<Result<()>>>,
}
impl Bridge {
    /// Exact authorized execution step and exact manager-created session ID.
    /// Only the approved Tester policy adds a typed check ID; no shell/argv tool.
    pub fn for_execution(broker: ToolBroker, session_id: &str, lifetime: Duration) -> Result<Self> {
        if !broker::valid_id(session_id) {
            return Err(BridgeError::Unavailable);
        }
        let write = broker.write_allowed();
        let provider = broker.approved_provider().clone();
        Self::start_bound(
            Authority::Execution(Box::new(broker)),
            write,
            session_id,
            Some(provider),
            lifetime,
        )
    }
    /// Goal generation/revision only. Authority is opened from a running
    /// persisted job, never arbitrary repository paths or a model selection.
    pub fn for_goal(
        broker: crate::readonly_git::GoalReadBroker,
        lifetime: Duration,
    ) -> Result<Self> {
        let session_id = broker.job_id().to_owned();
        let provider = broker.provider().clone();
        Self::start_bound(
            Authority::Goal(Box::new(broker)),
            false,
            &session_id,
            Some(provider),
            lifetime,
        )
    }
    pub fn for_chat(
        broker: crate::readonly_git::ChatReadBroker,
        lifetime: Duration,
    ) -> Result<Self> {
        let id = broker.job_id().to_owned();
        let provider = broker.provider().clone();
        Self::start_bound(
            Authority::Chat(Box::new(broker)),
            false,
            &id,
            Some(provider),
            lifetime,
        )
    }
    #[cfg(test)]
    pub(crate) fn fixture(session_id: &str, lifetime: Duration) -> Result<Self> {
        Self::start_bound(Authority::Fixture, false, session_id, None, lifetime)
    }
    #[cfg(test)]
    fn start(authority: Authority, write: bool, lifetime: Duration) -> Result<Self> {
        Self::start_bound(authority, write, "fixture", None, lifetime)
    }
    fn start_bound(
        authority: Authority,
        write: bool,
        session_id: &str,
        provider: Option<MaterialProvider>,
        lifetime: Duration,
    ) -> Result<Self> {
        if lifetime.is_zero() || lifetime > Duration::from_secs(24 * 3600) {
            return Err(BridgeError::Unavailable);
        }
        let checks = matches!(&authority, Authority::Execution(b) if b.checks_allowed());
        let mut root = SocketRoot::create()?;
        let listener = root.bind()?;
        let path = root.socket.clone();
        let token = Zeroizing::new(format!(
            "{}{}",
            atm_domain::Id::new(),
            atm_domain::Id::new()
        ));
        let expiry = Instant::now() + lifetime;
        let (stop, rx) = watch::channel(false);
        let worker_stop = stop.clone();
        let worker_token = token.clone();
        let worker_rx = rx.clone();
        let worker = tokio::spawn(async move {
            let result = serve(
                root,
                listener,
                authority,
                write,
                worker_token,
                expiry,
                worker_rx,
            )
            .await;
            worker_stop.send_replace(true);
            result
        });
        Ok(Self {
            grant: BridgeGrant {
                path,
                token,
                write,
                checks,
                session_id: session_id.into(),
                provider,
                expiry,
                live: rx,
            },
            stop,
            worker: Some(worker),
        })
    }
    pub fn tool_names(&self) -> &'static str {
        self.grant.tools()
    }
    /// Trusted manager request through the same private protocol as Pi.
    async fn request_bound(&self, request: Value, limit: Duration) -> Result<Value> {
        if *self.grant.live.borrow() || Instant::now() >= self.grant.expiry {
            return Err(BridgeError::Revoked);
        }
        let probe = async {
            let mut stream = UnixStream::connect(&self.grant.path)
                .await
                .map_err(|_| BridgeError::Unavailable)?;
            let mut bytes = Zeroizing::new(
                serde_json::to_vec(&json!({"token":self.grant.token.as_str(),"request":request}))
                    .map_err(|_| BridgeError::Unavailable)?,
            );
            bytes.push(b'\n');
            stream
                .write_all(&bytes)
                .await
                .map_err(|_| BridgeError::Unavailable)?;
            let response = frame(&mut BufReader::new(stream))
                .await
                .map_err(|_| BridgeError::Unavailable)?;
            let value: Value =
                serde_json::from_slice(&response).map_err(|_| BridgeError::Unavailable)?;
            if value["ok"] != true {
                return Err(BridgeError::Unavailable);
            }
            value.get("result").cloned().ok_or(BridgeError::Unavailable)
        };
        timeout(limit, probe)
            .await
            .map_err(|_| BridgeError::Unavailable)?
    }
    /// Manager preflight through the same socket and actual durable authority.
    /// Does not reveal file data or capability.
    pub async fn verify_readable(&self, repository_id: &str) -> Result<()> {
        if !broker::valid_id(repository_id) {
            return Err(BridgeError::Revoked);
        }
        let result = self
            .request_bound(
                json!({"op":"list","repo":repository_id,"path":"."}),
                IO_LIMIT,
            )
            .await?;
        if !result["entries"].is_array() {
            return Err(BridgeError::Unavailable);
        }
        Ok(())
    }
    /// Manager-controlled invocation for the approved Tester bridge. The same
    /// exact typed request is available to Pi; neither path accepts argv or paths.
    pub async fn run_approved_check(
        &self,
        check_id: &str,
    ) -> Result<crate::docker_check::CheckResult> {
        if !self.grant.checks || !broker::valid_id(check_id) {
            return Err(BridgeError::Revoked);
        }
        let limit = self.grant.expiry.saturating_duration_since(Instant::now());
        let result = self
            .request_bound(json!({"op":"run_check","check_id":check_id}), limit)
            .await?;
        serde_json::from_value(result).map_err(|_| BridgeError::Unavailable)
    }
    /// Stop accepting then await all accepted operations. No task abort: file
    /// operations may be blocking and the coordinator must retain locks until
    /// this returns, then take the broker gate before persisting revocation.
    pub async fn revoke(mut self) -> Result<()> {
        self.stop.send_replace(true);
        self.worker
            .take()
            .ok_or(BridgeError::Uncertain)?
            .await
            .map_err(|_| BridgeError::Uncertain)?
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.send_replace(true); /* detached worker drains; no stop proof */
    }
}
async fn frame(reader: &mut BufReader<UnixStream>) -> std::result::Result<Vec<u8>, ()> {
    let mut bytes = Vec::new();
    loop {
        let buf = reader.fill_buf().await.map_err(|_| ())?;
        if buf.is_empty() {
            return Err(());
        }
        let lf = buf.iter().position(|b| *b == b'\n');
        let n = lf.map_or(buf.len(), |i| i + 1);
        if bytes.len() + n > MAX_FRAME {
            return Err(());
        }
        bytes.extend_from_slice(&buf[..n]);
        reader.consume(n);
        if lf.is_some() {
            return Ok(bytes);
        }
    }
}
async fn handle(
    stream: UnixStream,
    authority: &Authority,
    write: bool,
    token: &str,
    expiry: Instant,
    stop: &mut watch::Receiver<bool>,
) {
    let mut reader = BufReader::new(stream);
    let bytes = tokio::select! {
        result=timeout(IO_LIMIT,frame(&mut reader))=> match result{Ok(Ok(bytes))=>Zeroizing::new(bytes),_=>return},
        _=stop.changed()=>return,
        _=tokio::time::sleep_until(expiry)=>return,
    };
    let request = serde_json::from_slice::<Request>(&bytes);
    let value = match request {
        Err(_) => denied("INVALID_REQUEST"),
        Ok(r)
            if *stop.borrow()
                || Instant::now() >= expiry
                || !bool::from(r.token.as_bytes().ct_eq(token.as_bytes()))
                || (r.request.writes() && !write) =>
        {
            denied("SCOPE_DENIED")
        }
        Ok(r) => authority.execute(&r.request, expiry, stop.clone()).await, // accepted operation must drain
    };
    let mut response = serde_json::to_vec(&value).unwrap_or_default();
    if response.is_empty() || response.len() >= MAX_FRAME {
        response = b"{\"ok\":false,\"code\":\"LIMIT_EXCEEDED\"}".to_vec();
    }
    response.push(b'\n');
    let mut socket = reader.into_inner();
    let _ = timeout(IO_LIMIT, socket.write_all(&response)).await;
}
async fn serve(
    _root: SocketRoot,
    listener: UnixListener,
    authority: Authority,
    write: bool,
    token: Zeroizing<String>,
    expiry: Instant,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    for _ in 0..MAX_CALLS {
        if *stop.borrow() || Instant::now() >= expiry {
            break;
        }
        let stream = tokio::select! {
            result=listener.accept()=>match result{Ok((stream,_))=>stream,Err(_)=>break},
            _=stop.changed()=>break,
            _=tokio::time::sleep_until(expiry)=>break,
        };
        handle(stream, &authority, write, &token, expiry, &mut stop).await;
    }
    authority.cleanup()
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    async fn request(bridge: &Bridge, token: &str, op: Value) -> Value {
        let mut stream = UnixStream::connect(&bridge.grant.path).await.unwrap();
        let mut data = serde_json::to_vec(&json!({"token":token,"request":op})).unwrap();
        data.push(b'\n');
        stream.write_all(&data).await.unwrap();
        let mut reader = BufReader::new(stream);
        serde_json::from_slice(&frame(&mut reader).await.unwrap()).unwrap()
    }
    async fn pair_request(token: &str, op: Value, write: bool) -> Value {
        let (mut client, server) = UnixStream::pair().unwrap();
        let (_stop, mut rx) = watch::channel(false);
        let worker = tokio::spawn(async move {
            handle(
                server,
                &Authority::Fixture,
                write,
                "valid-token",
                Instant::now() + Duration::from_secs(5),
                &mut rx,
            )
            .await;
        });
        let mut data = serde_json::to_vec(&json!({"token":token,"request":op})).unwrap();
        data.push(b'\n');
        client.write_all(&data).await.unwrap();
        let value =
            serde_json::from_slice(&frame(&mut BufReader::new(client)).await.unwrap()).unwrap();
        worker.await.unwrap();
        value
    }
    #[tokio::test]
    async fn strict_protocol_and_scope_over_private_socket_pair() {
        let read =
            json!({"op":"read","repo":"00000000-0000-4000-8000-000000000001","path":"src/file"});
        assert_eq!(
            pair_request(
                "valid-token",
                json!({"op":"run_check","check_id":"00000000-0000-4000-8000-000000000001"}),
                false
            )
            .await["code"],
            "SCOPE_DENIED"
        );
        assert_eq!(pair_request("valid-token",json!({"op":"run_check","check_id":"00000000-0000-4000-8000-000000000001","argv":["sh"]}),false).await["code"],"INVALID_REQUEST");
        assert_eq!(
            pair_request("bad", read.clone(), false).await["code"],
            "SCOPE_DENIED"
        );
        assert_eq!(
            pair_request("valid-token", read, false).await["result"]["text"],
            "fixture"
        );
        assert_eq!(pair_request("valid-token",json!({"op":"write","repo":"00000000-0000-4000-8000-000000000001","path":"src/file","text":"bad","expected":"absent"}),false).await["code"],"SCOPE_DENIED");
        assert_eq!(
            pair_request(
                "valid-token",
                json!({"op":"read","repo":"00000000-0000-4000-8000-000000000001","path":"../secret"}),
                false
            )
            .await["code"],
            "SCOPE_DENIED"
        );
        assert_eq!(
            pair_request(
                "valid-token",
                json!({"op":"read","repo":"00000000-0000-4000-8000-000000000001","path":"src/file","argv":["sh"]}),
                false
            )
            .await["code"],
            "INVALID_REQUEST"
        );
        let (mut a, b) = UnixStream::pair().unwrap();
        let writer = tokio::spawn(async move {
            let _ = a.write_all(&vec![b'x'; MAX_FRAME + 1]).await;
        });
        assert!(frame(&mut BufReader::new(b)).await.is_err());
        writer.await.unwrap();
    }
    #[tokio::test]
    async fn endpoint_available_or_explicitly_fail_closed() {
        match Bridge::fixture("fixture", Duration::from_secs(1)) {
            Ok(bridge) => bridge.revoke().await.unwrap(),
            Err(BridgeError::Unavailable) => {} // sandbox may forbid bind; CI mandates socket test separately
            Err(error) => panic!("unexpected endpoint error: {error}"),
        }
    }
    #[tokio::test]
    async fn capability_scope_expiry_and_revocation() {
        if std::env::var_os("ATM_TEST_PI_SOCKET").is_none() {
            return;
        }
        let bridge = Bridge::start(Authority::Fixture, false, Duration::from_secs(5)).unwrap();
        let valid =
            json!({"op":"read","repo":"00000000-0000-4000-8000-000000000001","path":"src/file"});
        assert_eq!(
            request(&bridge, "foreign", valid.clone()).await["code"],
            "SCOPE_DENIED"
        );
        assert_eq!(
            request(&bridge, &bridge.grant.token, valid.clone()).await["result"]["text"],
            "fixture"
        );
        assert_eq!(request(&bridge,&bridge.grant.token,json!({"op":"write","repo":"00000000-0000-4000-8000-000000000001","path":"src/file","text":"bad","expected":"absent"})).await["code"],"SCOPE_DENIED");
        assert_eq!(
            request(
                &bridge,
                &bridge.grant.token,
                json!({"op":"read","repo":"00000000-0000-4000-8000-000000000001","path":"../secret"})
            )
            .await["code"],
            "SCOPE_DENIED"
        );
        assert_eq!(
            request(
                &bridge,
                &bridge.grant.token,
                json!({"op":"read","repo":"00000000-0000-4000-8000-000000000001","path":"src/file","argv":["sh"]})
            )
            .await["code"],
            "INVALID_REQUEST"
        );
        let socket = bridge.grant.path.clone();
        assert_eq!(
            std::fs::symlink_metadata(&socket)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        bridge.revoke().await.unwrap();
        assert!(!socket.exists());
        let bridge = Bridge::start(Authority::Fixture, false, Duration::from_millis(30)).unwrap();
        let socket = bridge.grant.path.clone();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(UnixStream::connect(&socket).await.is_err());
        bridge.revoke().await.unwrap();
    }
}
