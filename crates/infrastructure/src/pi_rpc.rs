//! Low-level, single-flight transport for the pinned Pi RPC contract.
//! Only a trusted manager launcher may construct the Command. This module
//! does not grant tool access, authorize a provider, or persist acceptance.
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, timeout_at},
};

const MAX_FRAME: usize = 1024 * 1024;
const QUEUE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    #[error("Pi launch failed")]
    Launch,
    #[error("Pi transport failed")]
    Transport,
    #[error("Pi protocol violation")]
    Protocol,
    #[error("Pi record exceeds limit")]
    FrameLimit,
    #[error("Pi command rejected")]
    Rejected,
    #[error("Pi agent did not finish successfully")]
    AgentFailed,
    #[error("Pi session timed out")]
    Timeout,
    #[error("Pi exited before completion")]
    UnexpectedExit,
}
#[derive(Debug, PartialEq, Eq)]
pub enum PromptResult {
    Completed(String),
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownProof {
    Stopped,
    Uncertain,
}

async fn frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<Value>, RpcError> {
    let mut bytes = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(|_| RpcError::Transport)?;
        if available.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err(RpcError::Protocol)
            };
        }
        let lf = available.iter().position(|b| *b == b'\n');
        let size = lf.map_or(available.len(), |i| i + 1);
        if bytes.len() + size > MAX_FRAME {
            return Err(RpcError::FrameLimit);
        }
        bytes.extend_from_slice(&available[..size]);
        reader.consume(size);
        if lf.is_some() {
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| RpcError::Protocol)?;
            if !value.is_object() || value["type"].as_str().is_none() {
                return Err(RpcError::Protocol);
            }
            return Ok(Some(value));
        }
    }
}

pub struct PiSession {
    child: Child,
    pid: i32,
    stdin: Option<ChildStdin>,
    records: mpsc::Receiver<Result<Value, RpcError>>,
    reader: JoinHandle<()>,
    stderr: JoinHandle<()>,
    seq: u64,
    selection: Option<(String, String)>,
    poisoned: bool,
}
impl PiSession {
    /// Accepts a manager-constructed command, NEVER a model/repository command.
    /// The caller must persist process identity before prompting and supervise
    /// shutdown even after cancellation. The transport is not a sandbox.
    pub fn spawn_trusted(mut command: Command) -> Result<Self, RpcError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|_| RpcError::Launch)?;
        let pid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or(RpcError::Launch)?;
        let stdin = child.stdin.take().ok_or(RpcError::Launch)?;
        let stdout = child.stdout.take().ok_or(RpcError::Launch)?;
        let mut err = child.stderr.take().ok_or(RpcError::Launch)?;
        let (tx, records) = mpsc::channel(QUEUE);
        let reader = tokio::spawn(async move {
            let mut read = BufReader::new(stdout);
            loop {
                match frame(&mut read).await {
                    Ok(Some(value)) => {
                        if tx.send(Ok(value)).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                        break;
                    }
                }
            }
        });
        // Stderr may contain raw provider errors or credentials. Drain, never
        // parse as protocol, return to the model, store or print it.
        let stderr = tokio::spawn(async move {
            let _ = tokio::io::copy(&mut err, &mut tokio::io::sink()).await;
        });
        Ok(Self {
            child,
            pid,
            stdin: Some(stdin),
            records,
            reader,
            stderr,
            seq: 0,
            selection: None,
            poisoned: false,
        })
    }

    pub fn process_group(&self) -> i32 {
        self.pid
    }
    pub fn runtime_identity(&self) -> Result<crate::process_identity::RuntimeIdentity, RpcError> {
        if self.child.id().and_then(|id| i32::try_from(id).ok()) != Some(self.pid) {
            return Err(RpcError::UnexpectedExit);
        }
        crate::process_identity::RuntimeIdentity::capture_owned(self.pid)
            .map_err(|_| RpcError::Transport)
    }

    async fn send(
        &mut self,
        kind: &str,
        mut body: Value,
        deadline: Instant,
    ) -> Result<String, RpcError> {
        self.seq = self.seq.checked_add(1).ok_or(RpcError::Protocol)?;
        let id = format!("atm-{}", self.seq);
        body["id"] = json!(id);
        body["type"] = json!(kind);
        let mut bytes = serde_json::to_vec(&body).map_err(|_| RpcError::Protocol)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_FRAME {
            return Err(RpcError::FrameLimit);
        }
        let stdin = self.stdin.as_mut().ok_or(RpcError::Transport)?;
        timeout_at(deadline, stdin.write_all(&bytes))
            .await
            .map_err(|_| RpcError::Timeout)?
            .map_err(|_| RpcError::Transport)?;
        Ok(id)
    }
    async fn next(&mut self, deadline: Instant) -> Result<Value, RpcError> {
        timeout_at(deadline, self.records.recv())
            .await
            .map_err(|_| RpcError::Timeout)?
            .ok_or(RpcError::UnexpectedExit)?
    }
    fn response(value: &Value, id: &str, kind: &str) -> Result<(), RpcError> {
        if value["id"] != id || value["command"] != kind {
            return Err(RpcError::Protocol);
        }
        match value["success"].as_bool() {
            Some(true) => Ok(()),
            Some(false) => Err(RpcError::Rejected),
            None => Err(RpcError::Protocol),
        }
    }
    fn check_event(value: &Value) -> Result<(), RpcError> {
        match value["type"].as_str() {
            Some("extension_error") => Err(RpcError::AgentFailed),
            Some("extension_ui_request" | "response") | None => Err(RpcError::Protocol),
            _ => Ok(()),
        }
    }
    async fn request(&mut self, kind: &str, deadline: Instant) -> Result<Value, RpcError> {
        let id = self.send(kind, json!({}), deadline).await?;
        loop {
            let v = self.next(deadline).await?;
            if v["type"] == "response" {
                Self::response(&v, &id, kind)?;
                return Ok(v);
            }
            Self::check_event(&v)?;
            if v["type"] == "agent_settled" || v["type"] == "agent_start" {
                return Err(RpcError::Protocol);
            }
        }
    }
    fn idle(state: &Value, provider: &str, model: &str) -> bool {
        let data = &state["data"];
        data["model"]["provider"] == provider
            && data["model"]["id"] == model
            && data["isStreaming"] == false
            && data["isCompacting"] == false
            && data["pendingMessageCount"] == 0
    }
    pub async fn handshake(
        &mut self,
        provider: &str,
        model: &str,
        limit: Duration,
    ) -> Result<(), RpcError> {
        if self.poisoned || self.selection.is_some() {
            return Err(RpcError::Protocol);
        }
        self.poisoned = true;
        let state = self.request("get_state", Instant::now() + limit).await?;
        if !Self::idle(&state, provider, model) {
            return Err(RpcError::Protocol);
        }
        self.selection = Some((provider.into(), model.into()));
        self.poisoned = false;
        Ok(())
    }

    pub async fn prompt(
        &mut self,
        message: &str,
        limit: Duration,
    ) -> Result<PromptResult, RpcError> {
        let (_tx, rx) = watch::channel(false);
        self.prompt_cancellable(message, limit, rx).await
    }
    /// The caller must not drop this future to cancel a run; signal the watch
    /// and wait for the result and separate shutdown proof.
    pub async fn prompt_cancellable(
        &mut self,
        message: &str,
        limit: Duration,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<PromptResult, RpcError> {
        if self.poisoned || self.selection.is_none() {
            return Err(RpcError::Protocol);
        }
        if *cancel.borrow() {
            return Ok(PromptResult::Cancelled);
        }
        self.poisoned = true;
        let deadline = Instant::now() + limit;
        let prompt = self
            .send("prompt", json!({"message":message}), deadline)
            .await?;
        let (mut started, mut settled, mut abort_id, mut abort_ack) = (false, None, None, false);
        let mut last_stop = None;
        let mut cancel_open = true;
        loop {
            if abort_id.is_none() && *cancel.borrow() {
                abort_id = Some(self.send("abort", json!({}), deadline).await?);
            }
            if started && settled.is_some() && (abort_id.is_none() || abort_ack) {
                break;
            }
            let value = tokio::select! {
                v=self.next(deadline)=>v?,
                changed=cancel.changed(), if abort_id.is_none() && cancel_open=>{
                    cancel_open=changed.is_ok();
                    continue;
                },
            };
            match value["type"].as_str() {
                Some("response") => {
                    if value["id"] == prompt && !started {
                        Self::response(&value, &prompt, "prompt")?;
                        if value["data"]["disposition"] != "started" {
                            return Err(RpcError::Rejected);
                        }
                        started = true;
                    } else if let Some(id) = &abort_id
                        && !abort_ack
                        && value["id"] == *id
                    {
                        Self::response(&value, id, "abort")?;
                        abort_ack = true;
                    } else {
                        return Err(RpcError::Protocol);
                    }
                }
                Some("agent_settled") => {
                    if settled.is_some() {
                        return Err(RpcError::Protocol);
                    }
                    settled = Some(value["aborted"].as_bool().ok_or(RpcError::Protocol)?);
                }
                Some("message_end") if value["message"]["role"] == "assistant" => {
                    let reason = value["message"]["stopReason"]
                        .as_str()
                        .ok_or(RpcError::Protocol)?;
                    last_stop = Some(reason == "stop");
                }
                _ => Self::check_event(&value)?,
            }
        }
        let state = self.request("get_state", deadline).await?;
        let (provider, model) = self.selection.as_ref().ok_or(RpcError::Protocol)?;
        if !Self::idle(&state, provider, model) {
            return Err(RpcError::Protocol);
        }
        if abort_id.is_some() {
            self.poisoned = false;
            return Ok(PromptResult::Cancelled);
        }
        if settled != Some(false) || last_stop != Some(true) {
            return Err(RpcError::AgentFailed);
        }
        let answer = self.request("get_last_assistant_text", deadline).await?;
        let text = answer["data"]["text"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(RpcError::AgentFailed)?
            .to_owned();
        if self
            .child
            .try_wait()
            .map_err(|_| RpcError::Transport)?
            .is_some()
        {
            return Err(RpcError::UnexpectedExit);
        }
        self.poisoned = false;
        Ok(PromptResult::Completed(text))
    }

    /// EOF first; force-stop only the process group created by this child
    /// while the leader is still owned. Never target a PID recovered from disk.
    /// A survivor after leader exit is uncertain (do not reuse its numeric ID).
    pub async fn shutdown(mut self, grace: Duration) -> ShutdownProof {
        self.stdin.take();
        self.records.close();
        let end = Instant::now() + grace;
        if timeout_at(end, self.child.wait()).await.is_err() {
            if matches!(self.child.try_wait(), Ok(None)) {
                // SAFETY: pid is the positive process-group leader of the
                // live, unreaped child we created exclusively for this run.
                unsafe {
                    libc::kill(-self.pid, libc::SIGKILL);
                }
                if !matches!(
                    timeout_at(Instant::now() + grace, self.child.wait()).await,
                    Ok(Ok(_))
                ) {
                    return ShutdownProof::Uncertain;
                }
            } else if !matches!(self.child.try_wait(), Ok(Some(_))) {
                return ShutdownProof::Uncertain;
            }
        } else if !matches!(self.child.try_wait(), Ok(Some(_))) {
            return ShutdownProof::Uncertain;
        }
        // A successful wait alone is not proof that group descendants exited.
        // SAFETY: signal zero observes without signaling a live process.
        let absent = unsafe { libc::kill(-self.pid, 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if absent {
            ShutdownProof::Stopped
        } else {
            ShutdownProof::Uncertain
        }
    }
}
impl Drop for PiSession {
    fn drop(&mut self) {
        self.reader.abort();
        self.stderr.abort();
        // Child kill-on-drop is only a fallback, never a durable stop proof.
    }
}
