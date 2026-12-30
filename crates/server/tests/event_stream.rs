use atm_application::NewEvent;
use atm_domain::Id;
use atm_infrastructure::{DataDirectory, Database};
use atm_server::{AppState, router};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{net::SocketAddr, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message, client::IntoClientRequest, http::HeaderValue},
};
use tower::ServiceExt;

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn bootstrap(app: &Router, addr: SocketAddr, token: &str) -> (String, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/bootstrap")
                .header("host", addr.to_string())
                .header("origin", format!("http://{addr}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"token":token}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let json: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    (cookie, json["csrfToken"].as_str().unwrap().into())
}

async fn connect(
    addr: SocketAddr,
    cookie: Option<&str>,
    origin: Option<&str>,
) -> Result<Client, Error> {
    let mut req = format!("ws://{addr}/api/v1/events/ws")
        .into_client_request()
        .unwrap();
    if let Some(cookie) = cookie {
        req.headers_mut()
            .insert("cookie", HeaderValue::from_str(cookie).unwrap());
    }
    if let Some(origin) = origin {
        req.headers_mut()
            .insert("origin", HeaderValue::from_str(origin).unwrap());
    }
    connect_async(req).await.map(|(socket, _)| socket)
}

fn denied(result: Result<Client, Error>, status: u16) {
    match result {
        Err(Error::Http(response)) => assert_eq!(response.status().as_u16(), status),
        other => panic!("unexpected socket response: {other:?}"),
    }
}

async fn add(db: &Database, name: &str) -> i64 {
    let mut tx = db.begin().await.unwrap();
    let seq = Database::append_event(
        &mut tx,
        NewEvent::new("fixture.changed", Id::new(), json!({"name":name})),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    seq
}

async fn next(client: &mut Client) -> Value {
    loop {
        let received = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match received {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Ping(data) => client.send(Message::Pong(data)).await.unwrap(),
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}
async fn subscribe(client: &mut Client, after: i64) {
    client
        .send(Message::Text(
            json!({"type":"subscribe","after":after}).to_string().into(),
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn websocket_requires_operator_origin_replays_then_live_and_reconnects_without_gap() {
    let tmp = tempfile::tempdir().unwrap();
    let data = DataDirectory::open(&tmp.path().join("data")).unwrap();
    let db = Database::open(data.path()).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let (state, token) = AppState::new(db.clone(), addr);
    let app = router(state);
    let (cookie, csrf) = bootstrap(&app, addr, &token).await;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    denied(connect(addr, None, Some(&origin)).await, 401);
    denied(
        connect(addr, Some(&cookie), Some("https://foreign.invalid")).await,
        403,
    );
    denied(connect(addr, Some(&cookie), None).await, 403);

    let mut initial = Vec::new();
    for i in 0..40 {
        initial.push(add(&db, &format!("replay-{i}")).await);
    }
    let mut ws = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    subscribe(&mut ws, initial[0] - 1).await;
    let subscribed = next(&mut ws).await;
    assert_eq!(
        subscribed,
        json!({"type":"subscribed","highWater":initial[39]})
    );
    let live = add(&db, "during-replay").await;
    for seq in initial {
        let frame = next(&mut ws).await;
        assert_eq!(frame["type"], "event");
        assert_eq!(frame["event"]["seq"], seq);
    }
    assert_eq!(next(&mut ws).await, json!({"type":"ready","cursor":live-1}));
    let frame = next(&mut ws).await;
    assert_eq!(frame["event"]["seq"], live);
    assert_eq!(frame["event"]["payload"]["name"], "during-replay");
    ws.close(None).await.unwrap();

    let missed = add(&db, "missed-after-close").await;
    let mut reconnect = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    subscribe(&mut reconnect, live).await;
    assert_eq!(
        next(&mut reconnect).await,
        json!({"type":"subscribed","highWater":missed})
    );
    assert_eq!(next(&mut reconnect).await["event"]["seq"], missed);
    assert_eq!(
        next(&mut reconnect).await,
        json!({"type":"ready","cursor":missed})
    );
    // Attempting a mutation over the socket simply closes it; no event or DB
    // command is accepted through this read-only transport.
    reconnect
        .send(Message::Text(
            r#"{"type":"stop_task","id":"anything"}"#.into(),
        ))
        .await
        .unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(5), reconnect.next())
        .await
        .unwrap();
    assert!(!matches!(closed, Some(Ok(Message::Text(_)))));

    let mut stale = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    subscribe(&mut stale, missed + 1).await;
    assert_eq!(next(&mut stale).await, json!({"type":"resync_required"}));

    // Simulate a retention gap by deleting the oldest prefix. No nonexistent
    // event may be silently skipped for a client with an expired cursor.
    sqlx::query("DELETE FROM events WHERE seq<?")
        .bind(missed)
        .execute(db.pool())
        .await
        .unwrap();
    let mut expired = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    subscribe(&mut expired, 0).await;
    assert_eq!(next(&mut expired).await, json!({"type":"resync_required"}));

    // A persisted event too large for the bounded socket frame triggers
    // resync rather than truncation, unbounded buffering or cursor advance.
    let oversized = add(&db, &"x".repeat(300 * 1024)).await;
    let mut limited = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    subscribe(&mut limited, missed).await;
    assert_eq!(
        next(&mut limited).await,
        json!({"type":"subscribed","highWater":oversized})
    );
    assert_eq!(next(&mut limited).await, json!({"type":"resync_required"}));

    // Logout uses the same shared AppState; an open websocket rechecks session
    // before each poll and must cease delivering events after revocation.
    let mut active = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    subscribe(&mut active, oversized).await;
    assert_eq!(
        next(&mut active).await,
        json!({"type":"subscribed","highWater":oversized})
    );
    assert_eq!(
        next(&mut active).await,
        json!({"type":"ready","cursor":oversized})
    );
    // The heartbeat is exercised on a genuine idle socket, not a fake timer.
    let idle_since = tokio::time::Instant::now();
    let heartbeat = tokio::time::timeout(Duration::from_secs(23), active.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(text) = heartbeat else {
        panic!("expected heartbeat text");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"type":"heartbeat","cursor":oversized})
    );
    assert!(idle_since.elapsed() >= Duration::from_secs(19));
    let ping = tokio::time::timeout(Duration::from_secs(2), active.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Ping(data) = ping else {
        panic!("expected WS ping");
    };
    active.send(Message::Pong(data)).await.unwrap();
    // HTTP logout via a real TCP request (no external service).
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut http = TcpStream::connect(addr).await.unwrap();
    http.write_all(format!("POST /api/v1/session/logout HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nCookie: {cookie}\r\nX-CSRF-Token: {csrf}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut response = Vec::new();
    http.read_to_end(&mut response).await.unwrap();
    assert!(response.starts_with(b"HTTP/1.1 204"));
    add(&db, "after-logout").await;
    let closed = tokio::time::timeout(Duration::from_secs(5), active.next())
        .await
        .unwrap();
    assert!(!matches!(closed, Some(Ok(Message::Text(_)))));
    server.abort();
}

#[tokio::test]
async fn manager_shutdown_closes_live_and_unsubscribed_event_sockets() {
    let tmp = tempfile::tempdir().unwrap();
    let data = DataDirectory::open(&tmp.path().join("data")).unwrap();
    let db = Database::open(data.path()).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let (state, token) = AppState::new(db.clone(), addr);
    let stop = state.shutdown_signal();
    let mut signal = stop.subscribe();
    let app = router(state);
    let (cookie, _) = bootstrap(&app, addr, &token).await;
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = signal.wait_for(|stop| *stop).await;
            })
            .await
            .unwrap()
    });
    let mut live = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    subscribe(&mut live, 0).await;
    assert_eq!(next(&mut live).await["type"], "subscribed");
    assert_eq!(next(&mut live).await["type"], "ready");
    let mut waiting = connect(addr, Some(&cookie), Some(&origin)).await.unwrap();
    stop.send_replace(true);
    for stream in [&mut live, &mut waiting] {
        let closed = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .unwrap();
        assert!(
            matches!(closed, Some(Ok(Message::Close(_))) | None),
            "{closed:?}"
        );
    }
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    db.close().await;
}
