//! Private, per-instance local control. The data-directory lock is held by main.
use serde::Deserialize;
use serde_json::json;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::watch,
    task::JoinHandle,
};
const LIMIT: u64 = 4096;
fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe local control endpoint",
    )
}
#[derive(Clone, Copy)]
enum Kind {
    Socket,
    Descriptor,
}
fn safe(m: &fs::Metadata, uid: u32, kind: Kind) -> bool {
    m.uid() == uid
        && m.permissions().mode() & 0o077 == 0
        && match kind {
            Kind::Socket => m.file_type().is_socket(),
            Kind::Descriptor => m.is_file() && m.nlink() == 1,
        }
}
fn remove_stale(path: &Path, uid: u32, kind: Kind) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if safe(&m, uid, kind) => fs::remove_file(path),
        Ok(_) => Err(denied()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
struct OwnedEndpoint {
    path: PathBuf,
    dev: u64,
    ino: u64,
}
impl OwnedEndpoint {
    fn capture(path: PathBuf, uid: u32, kind: Kind) -> io::Result<Self> {
        let m = fs::symlink_metadata(&path)?;
        if !safe(&m, uid, kind) {
            return Err(denied());
        }
        Ok(Self {
            path,
            dev: m.dev(),
            ino: m.ino(),
        })
    }
}
impl Drop for OwnedEndpoint {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.dev() == self.dev && m.ino() == self.ino)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    token: String,
    action: String,
}
async fn request(
    stream: &mut UnixStream,
    token: &str,
    url: &str,
    stop: &watch::Sender<bool>,
) -> io::Result<()> {
    let mut input = Vec::new();
    BufReader::new((&mut *stream).take(LIMIT + 1))
        .read_until(b'\n', &mut input)
        .await?;
    let parsed = if input.len() as u64 <= LIMIT && input.ends_with(b"\n") {
        serde_json::from_slice::<Request>(&input).ok()
    } else {
        None
    };
    let action = parsed
        .as_ref()
        .filter(|r| bool::from(token.as_bytes().ct_eq(r.token.as_bytes())))
        .map(|r| r.action.as_str());
    let result = match action {
        Some("status") => json!({"ok":true,"url":url,"stopping":*stop.borrow()}),
        Some("stop") => json!({"ok":true,"stopping":true}),
        _ => json!({"ok":false}),
    };
    stream
        .write_all(serde_json::to_string(&result)?.as_bytes())
        .await?;
    stream.shutdown().await?;
    if action == Some("stop") {
        stop.send_replace(true);
    }
    Ok(())
}
pub struct ControlServer {
    task: Option<JoinHandle<()>>,
    _descriptor: OwnedEndpoint,
    _socket: OwnedEndpoint,
}
impl ControlServer {
    /// The caller must already own the singleton DataDirectory lock. No stale
    /// process ID is ever signalled. The endpoint stays until shutdown drains.
    pub fn start(data: &Path, url: String, stop: watch::Sender<bool>) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(data)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(denied());
        }
        let uid = metadata.uid();
        let socket_path = data.join("control.sock");
        let descriptor_path = data.join("control.json");
        remove_stale(&descriptor_path, uid, Kind::Descriptor)?;
        remove_stale(&socket_path, uid, Kind::Socket)?;
        let listener = UnixListener::bind(&socket_path)?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;
        let socket = OwnedEndpoint::capture(socket_path, uid, Kind::Socket)?;
        let token = uuid::Uuid::new_v4().to_string();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&descriptor_path)?;
        let descriptor = OwnedEndpoint::capture(descriptor_path, uid, Kind::Descriptor)?;
        file.write_all(serde_json::to_string(&json!({"version":1,"token":token}))?.as_bytes())?;
        file.sync_all()?;
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    request(&mut stream, &token, &url, &stop),
                )
                .await;
            }
        });
        Ok(Self {
            task: Some(task),
            _descriptor: descriptor,
            _socket: socket,
        })
    }
    pub async fn close(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}
impl Drop for ControlServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn send(path: &Path, token: &str, action: &str) -> serde_json::Value {
        let mut s = tokio::net::UnixStream::connect(path).await.unwrap();
        s.write_all(format!("{}\n", serde_json::json!({"token":token,"action":action})).as_bytes())
            .await
            .unwrap();
        let mut response = vec![];
        s.read_to_end(&mut response).await.unwrap();
        serde_json::from_slice(&response).unwrap()
    }
    #[tokio::test]
    async fn status_and_stop_require_exact_private_instance_token() {
        // Hosted native CI explicitly enables socket tests; some code sandboxes
        // deny Unix bind. The independent path safety test always runs.
        if std::env::var("ATM_TEST_CONTROL_SOCKET").as_deref() != Ok("1") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (stop, rx) = tokio::sync::watch::channel(false);
        let control =
            ControlServer::start(temp.path(), "http://127.0.0.1:12345".into(), stop).unwrap();
        let descriptor = temp.path().join("control.json");
        let socket = temp.path().join("control.sock");
        assert_eq!(
            std::fs::symlink_metadata(&descriptor)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::symlink_metadata(&socket)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let info: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&descriptor).unwrap()).unwrap();
        let token = info["token"].as_str().unwrap();
        assert_eq!(send(&socket, "wrong", "stop").await["ok"], false);
        assert!(!*rx.borrow());
        let status = send(&socket, token, "status").await;
        assert_eq!(status["url"], "http://127.0.0.1:12345");
        assert_eq!(status["stopping"], false);
        assert_eq!(send(&socket, token, "arbitrary-command").await["ok"], false);
        assert!(!*rx.borrow());
        assert_eq!(send(&socket, token, "stop").await["ok"], true);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            let mut rx = rx;
            rx.wait_for(|v| *v).await.unwrap();
        })
        .await
        .unwrap();
        control.close().await;
        assert!(!descriptor.exists());
        assert!(!socket.exists());
    }
    #[tokio::test]
    async fn cannot_replace_foreign_or_symlink_control_endpoint() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let external = temp.path().join("preserve");
        std::fs::write(&external, b"preserve").unwrap();
        std::os::unix::fs::symlink(&external, temp.path().join("control.json")).unwrap();
        let (stop, _rx) = tokio::sync::watch::channel(false);
        assert!(ControlServer::start(temp.path(), "http://127.0.0.1:12345".into(), stop).is_err());
        assert_eq!(std::fs::read(&external).unwrap(), b"preserve");
        assert!(temp.path().join("control.json").is_symlink());
    }
}
