use atm_infrastructure::{DataDirectory, Database};
use atm_server::{AppState, openapi, router, router_with_web};
use axum::http::HeaderValue;
use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
};
fn default_data_dir() -> Result<PathBuf, Box<dyn Error>> {
    if cfg!(target_os = "macos") {
        return Ok(
            PathBuf::from(std::env::var_os("HOME").ok_or("HOME missing")?)
                .join("Library/Application Support/AI Task Manager"),
        );
    }
    if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
        return Ok(PathBuf::from(p).join("ai-task-manager"));
    }
    Ok(
        PathBuf::from(std::env::var_os("HOME").ok_or("HOME missing")?)
            .join(".local/share/ai-task-manager"),
    )
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|x| x == "--openapi") {
        println!("{}", serde_json::to_string_pretty(&openapi())?);
        return Ok(());
    }
    let mut data = None;
    let mut web = None;
    let mut port = 0u16;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => data = Some(PathBuf::from(args.next().ok_or("missing data dir")?)),
            "--web-dir" => web = Some(PathBuf::from(args.next().ok_or("missing web dir")?)),
            "--port" => port = args.next().ok_or("missing port")?.parse()?,
            _ => {
                return Err(
                    "usage: atm-server [--data-dir DIR] [--web-dir DIR] [--port PORT] | --openapi"
                        .into(),
                );
            }
        }
    }
    let data = DataDirectory::open(&match data {
        Some(p) => p,
        None => default_data_dir()?,
    })?;
    let db = Database::open(data.path()).await?;
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?;
    let addr = listener.local_addr()?;
    let (state, token) = AppState::new(db.clone(), addr);
    let app = match web {
        Some(dir) => {
            let csp = HeaderValue::from_str(std::fs::read_to_string(dir.join("csp.txt"))?.trim())?;
            router_with_web(state, &dir, csp)
        }
        None => router(state),
    };
    // Fragment is consumed once by the same-origin browser UI, never sent as a URL query.
    println!("http://{addr}/#token={token}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    db.close().await;
    Ok(())
}
