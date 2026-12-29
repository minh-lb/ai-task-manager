use serde_json::{Value, json};
use std::{
    error::Error,
    io::{self, BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
const MAX_FRAME: usize = 1024 * 1024;
type Result<T> = std::result::Result<T, Box<dyn Error>>;
fn frame(input: &mut impl BufRead) -> Result<Option<Value>> {
    let mut bytes = Vec::new();
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err("unterminated record".into())
            };
        }
        let end = buf.iter().position(|b| *b == b'\n');
        let n = end.map_or(buf.len(), |i| i + 1);
        if bytes.len() + n > MAX_FRAME {
            return Err("oversized record".into());
        }
        bytes.extend_from_slice(&buf[..n]);
        input.consume(n);
        if end.is_some() {
            return Ok(Some(serde_json::from_slice(&bytes)?));
        }
    }
}
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn send(child: &mut Child, payload: Value) -> Result<()> {
    let stdin = child.stdin.as_mut().ok_or("stdin closed")?;
    serde_json::to_writer(&mut *stdin, &payload)?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    Ok(())
}
fn record(rx: &Receiver<std::result::Result<Value, String>>, deadline: Instant) -> Result<Value> {
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?
        .map_err(Into::into)
}
fn response(
    rx: &Receiver<std::result::Result<Value, String>>,
    id: &str,
    deadline: Instant,
) -> Result<Value> {
    loop {
        let event = record(rx, deadline)?;
        if event["type"] == "response" && event["id"] == id {
            if event["success"] != true {
                return Err(format!("command {id} failed: {}", event["error"]).into());
            }
            return Ok(event);
        }
    }
}
fn rpc(args: &[String]) -> Result<()> {
    let mut child = ChildGuard(
        Command::new(&args[0])
            .args(&args[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    let stdout = child.0.stdout.take().ok_or("stdout unavailable")?;
    let (tx, rx) = mpsc::sync_channel(256);
    std::thread::spawn(move || {
        let mut read = BufReader::new(stdout);
        loop {
            match frame(&mut read) {
                Ok(Some(v)) => {
                    if tx.send(Ok(v)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    send(&mut child.0, json!({"id":"state","type":"get_state"}))?;
    let state = response(&rx, "state", deadline)?;
    if state["data"]["model"]["id"] != "atm-fixture" || state["data"]["isStreaming"] != false {
        return Err("unexpected initial state".into());
    }
    send(
        &mut child.0,
        json!({"id":"p","type":"prompt","message":"fixture-probe"}),
    )?;
    let (mut ack, mut settled) = (false, false);
    while !(ack && settled) {
        let e = record(&rx, deadline)?;
        if e["type"] == "response" && e["id"] == "p" {
            if e["success"] != true || e["data"]["disposition"] != "started" {
                return Err("prompt not started".into());
            }
            ack = true;
        }
        if e["type"] == "agent_settled" {
            settled = true;
        }
    }
    send(
        &mut child.0,
        json!({"id":"answer","type":"get_last_assistant_text"}),
    )?;
    if response(&rx, "answer", deadline)?["data"]["text"] != "ATM_FINAL_OK" {
        return Err("unexpected fixture result".into());
    }
    send(
        &mut child.0,
        json!({"id":"slow","type":"prompt","message":"fixture-abort"}),
    )?;
    // Await a provider request marker (not merely an ack), then abort in-flight.
    let marker = std::env::var("ATM_SLOW_MARKER")?;
    while !std::path::Path::new(&marker).is_file() {
        if Instant::now() >= deadline {
            return Err("slow provider never started".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&mut child.0, json!({"id":"abort","type":"abort"}))?;
    let (mut ack, mut settled) = (false, false);
    while !(ack && settled) {
        let e = record(&rx, deadline)?;
        if e["type"] == "response" && e["id"] == "abort" {
            if e["success"] != true {
                return Err("abort failed".into());
            }
            ack = true;
        }
        if e["type"] == "agent_settled" {
            settled = true
        }
    }
    send(&mut child.0, json!({"id":"idle","type":"get_state"}))?;
    if response(&rx, "idle", deadline)?["data"]["isStreaming"] != false {
        return Err("not idle after abort".into());
    }
    drop(child.0.stdin.take());
    loop {
        if let Some(status) = child.0.try_wait()? {
            if !status.success() {
                return Err("Pi exited unsuccessfully".into());
            }
            break;
        }
        if Instant::now() >= deadline {
            return Err("Pi did not exit".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("PASS: real Pi handshake, tool roundtrip, settled, in-flight abort, orderly exit");
    Ok(())
}
// Disposable static export smoke only: serve fixed path, never bind a public address.
fn serve(path: &str) -> Result<()> {
    let body = std::fs::read(std::path::Path::new(path).join("tasks/index.html"))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    println!("{}", listener.local_addr()?);
    io::stdout().flush()?;
    let (mut socket, _) = listener.accept()?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(&socket);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    if !first.starts_with("GET /tasks/ HTTP/") {
        return Err("unexpected request".into());
    }
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    socket.write_all(&body)?;
    Ok(())
}
fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        Some("rpc") if args.len() > 1 => rpc(&args[1..]),
        Some("serve") if args.len() == 2 => serve(&args[1]),
        _ => Err("usage: atm-m0 rpc <pi> <args...> | serve <next-out>".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lf_only_and_crlf() {
        let mut input = std::io::Cursor::new(
            "{\"type\":\"event\",\"text\":\"a\u{2028}b\"}\r\n{\"type\":\"response\"}\n".as_bytes(),
        );
        let first = frame(&mut input).unwrap().unwrap();
        assert_eq!(first["text"], "a\u{2028}b");
        assert_eq!(frame(&mut input).unwrap().unwrap()["type"], "response");
        assert!(frame(&mut input).unwrap().is_none());
    }
    #[test]
    fn rejects_overlong_and_unterminated() {
        let mut huge = std::io::Cursor::new(vec![b'x'; MAX_FRAME + 1]);
        assert!(frame(&mut huge).is_err());
        let mut incomplete = std::io::Cursor::new(b"{}");
        assert!(frame(&mut incomplete).is_err());
    }
}
