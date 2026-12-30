mod control;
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
    let mut skill_command = None;
    let mut dev_fake_goals = false;
    let mut pi_runtime = None;
    let mut pi_node = None;
    let mut offline_command = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => data = Some(PathBuf::from(args.next().ok_or("missing data dir")?)),
            "--web-dir" => web = Some(PathBuf::from(args.next().ok_or("missing web dir")?)),
            "--dev-fake-goals" => dev_fake_goals = true,
            "--pi-runtime" => {
                pi_runtime = Some(PathBuf::from(args.next().ok_or("missing Pi runtime dir")?))
            }
            "--pi-node" => {
                pi_node = Some(PathBuf::from(args.next().ok_or("missing Pi Node path")?))
            }
            "--port" => port = args.next().ok_or("missing port")?.parse()?,
            "backup" => {
                let target = PathBuf::from(args.next().ok_or("missing backup destination")?);
                let include = match args.next().as_deref() {
                    None => false,
                    Some("--include-credentials") if args.next().is_none() => true,
                    _ => return Err(
                        "usage: atm-server [--data-dir DIR] backup DEST [--include-credentials]"
                            .into(),
                    ),
                };
                offline_command = Some((false, target, include));
                break;
            }
            "restore" => {
                let archive = PathBuf::from(args.next().ok_or("missing backup archive")?);
                if args.next().is_some() {
                    return Err("usage: atm-server --data-dir FRESH_DIR restore ARCHIVE".into());
                }
                offline_command = Some((true, archive, false));
                break;
            }
            "skill" => {
                let action = args.next().ok_or("missing skill action")?;
                match action.as_str() {
                    "import" => {
                        let path = PathBuf::from(args.next().ok_or("missing skill text path")?);
                        if args.next().as_deref() != Some("--trust") || args.next().is_some() {
                            return Err(
                                "usage: atm-server [--data-dir DIR] skill import PATH --trust"
                                    .into(),
                            );
                        }
                        skill_command = Some(Some(path));
                    }
                    "list" if args.next().is_none() => skill_command = Some(None),
                    _ => return Err(
                        "usage: atm-server [--data-dir DIR] skill import PATH --trust | skill list"
                            .into(),
                    ),
                }
                break;
            }
            _ => {
                return Err(
                    "usage: atm-server [--data-dir DIR] [--web-dir DIR] [--port PORT] [--dev-fake-goals | --pi-runtime DIR --pi-node PATH] | --openapi"
                        .into(),
                );
            }
        }
    }
    if let Some((restore, archive, include)) = offline_command {
        if web.is_some()
            || port != 0
            || pi_runtime.is_some()
            || pi_node.is_some()
            || dev_fake_goals
            || skill_command.is_some()
        {
            return Err("Offline backup/restore does not accept runtime/server flags".into());
        }
        if restore {
            let target = data.ok_or("Restore requires an explicit fresh --data-dir")?;
            let result = atm_infrastructure::backup::restore_data(&archive, &target).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else {
            let source = match data {
                Some(p) => p,
                None => default_data_dir()?,
            };
            let result =
                atm_infrastructure::backup::backup_data(&source, &archive, include).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        return Ok(());
    }
    let data = DataDirectory::open(&match data {
        Some(p) => p,
        None => default_data_dir()?,
    })?;
    let db = Database::open(data.path()).await?;
    if let Some(command) = skill_command {
        match command {
            Some(path) => println!(
                "{}",
                serde_json::to_string_pretty(&db.import_skill(&path, true).await?)?
            ),
            None => {
                let mut cursor = None;
                let mut items = Vec::new();
                loop {
                    let page = db
                        .list_skills(atm_application::catalog::CatalogQuery {
                            cursor,
                            limit: 100,
                            include_archived: false,
                            q: None,
                        })
                        .await?;
                    items.extend(page.items);
                    cursor = page.next_cursor;
                    if cursor.is_none() {
                        break;
                    }
                }
                println!("{}", serde_json::to_string_pretty(&items)?);
            }
        }
        db.close().await;
        return Ok(());
    }
    match (pi_runtime, pi_node, dev_fake_goals) {
        (Some(runtime), Some(node), false) => db.configure_pi_runtime(&node, &runtime).await?,
        (None, None, _) => {}
        _ => {
            return Err("Specify both --pi-runtime and --pi-node, without --dev-fake-goals".into());
        }
    }
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?;
    let addr = listener.local_addr()?;
    let (state, token) = AppState::new(db.clone(), addr);
    let state = state.with_dev_fake_goals(dev_fake_goals);
    let app_shutdown = state.shutdown_signal();
    let app = match web {
        Some(dir) => {
            let csp = HeaderValue::from_str(std::fs::read_to_string(dir.join("csp.txt"))?.trim())?;
            router_with_web(state, &dir, csp)
        }
        None => router(state),
    };
    let (control_stop, mut control_rx) = tokio::sync::watch::channel(false);
    let control =
        control::ControlServer::start(data.path(), format!("http://{addr}"), control_stop.clone())?;
    // Fragment is consumed once by the same-origin browser UI, never sent as a URL query.
    println!("http://{addr}/#token={token}");
    let (dispatch_stop, dispatcher) = db.start_coordinator();
    let stopping = dispatch_stop.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {_=tokio::signal::ctrl_c()=>{}, _=control_rx.wait_for(|stop|*stop)=>{}}
            control_stop.send_replace(true);
            app_shutdown.send_replace(true);
            stopping.send_replace(true);
        })
        .await?;
    dispatch_stop.send_replace(true);
    let grace = std::time::Duration::from_secs(30);
    if tokio::time::timeout(grace, dispatcher).await.is_err() {
        eprintln!("Workflow shutdown proof unavailable; durable fences retained for recovery.");
    }
    let (goal_stopped, chat_stopped) =
        tokio::join!(db.drain_pi_goal_jobs(grace), db.drain_pi_chat_jobs(grace));
    if !goal_stopped.unwrap_or(false) || !chat_stopped.unwrap_or(false) {
        eprintln!(
            "Some read-only runtime jobs have no confirmed stop; restart recovery will retain their fences."
        );
    }
    db.close().await;
    control.close().await;
    Ok(())
}
