//! Durable outbox WebSocket. SQLite is the replay/live source of truth;
//! no producer waits for a socket and no client can issue commands here.
use super::{ApiError, AppState, ErrorResponse, EventResponse, one};
use atm_application::EventPage;
use atm_infrastructure::DbError;
use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::{
    sync::Semaphore,
    time::{Instant, MissedTickBehavior, interval, timeout},
};

const BATCH: i64 = 32;
const MAX_BACKLOG: i64 = 4096;
const MAX_FRAME: usize = 256 * 1024;
const SEND_LIMIT: Duration = Duration::from_secs(2);
const HEARTBEAT: Duration = Duration::from_secs(20);
static SLOTS: Semaphore = Semaphore::const_new(8);

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Subscribe { after: i64 },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    Subscribed {
        #[serde(rename = "highWater")]
        high_water: i64,
    },
    Event {
        event: Box<EventResponse>,
    },
    Ready {
        cursor: i64,
    },
    Heartbeat {
        cursor: i64,
    },
    ResyncRequired,
}
#[utoipa::path(get,path="/api/v1/events/ws",operation_id="subscribe_events_websocket",responses((status=101,description="Operator WebSocket upgrade; subscribe with an after cursor"),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=429,body=ErrorResponse)))]
pub async fn upgrade(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // The shared router guard already checks Host/cookie; require explicit
    // same-origin even for GET upgrades (ordinary GET does not require Origin).
    if one(&headers, "origin") != Some(state.origin.as_str()) {
        return Err(ApiError::forbidden());
    }
    state.session(&headers, false)?;
    if *state.shutdown_signal().borrow() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "RUNTIME_UNAVAILABLE",
            "Manager is stopping",
        ));
    }
    let permit = SLOTS.try_acquire().map_err(|_| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "LIMIT_EXCEEDED",
            "Event stream limit reached",
        )
    })?;
    Ok(ws
        .max_message_size(4096)
        .max_frame_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_FRAME * 2)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            stream(socket, state, headers).await;
        }))
}

async fn send(socket: &mut WebSocket, frame: Frame) -> bool {
    let Ok(text) = serde_json::to_string(&frame) else {
        return false;
    };
    if text.len() > MAX_FRAME {
        return false;
    }
    matches!(
        timeout(SEND_LIMIT, socket.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}

async fn resync(socket: &mut WebSocket) {
    // A stalled socket might not accept this frame. Either way disconnect so
    // the browser can replay HTTP or take a fresh snapshot after reconnect.
    let _ = send(socket, Frame::ResyncRequired).await;
    let _ = timeout(SEND_LIMIT, socket.send(Message::Close(None))).await;
}

async fn page(state: &AppState, cursor: i64) -> Result<EventPage, DbError> {
    let page = state.db.events(cursor, BATCH).await?;
    if page.latest_cursor.saturating_sub(cursor) > MAX_BACKLOG {
        return Err(DbError::Cursor);
    }
    Ok(page)
}

/// Drain a persisted page through the given replay high-water (or live latest).
/// Sequence discontinuities, excessive payloads and stalled writes never
/// advance the cursor: disconnect and demand a fresh snapshot instead.
async fn emit(
    socket: &mut WebSocket,
    cursor: &mut i64,
    page: EventPage,
    through: i64,
    state: &AppState,
    headers: &HeaderMap,
) -> bool {
    for event in page.items.into_iter().take_while(|e| e.seq <= through) {
        let seq = event.seq;
        if state.session(headers, false).is_err() || cursor.checked_add(1) != Some(seq) {
            return false;
        }
        if !send(
            socket,
            Frame::Event {
                event: Box::new(event.into()),
            },
        )
        .await
        {
            return false;
        }
        *cursor = seq;
    }
    true
}

async fn stream(mut socket: WebSocket, state: AppState, headers: HeaderMap) {
    let mut shutdown = state.shutdown_signal().subscribe();
    // Replay/live transport is read-only and durable outbox remains authoritative.
    // Interrupt all phases on manager shutdown, including clients that never subscribe.
    let stopped = tokio::select! {biased;_=shutdown.wait_for(|stop|*stop)=>true,_=stream_events(&mut socket,state,headers)=>false};
    if stopped {
        let _ = timeout(SEND_LIMIT, socket.send(Message::Close(None))).await;
    }
}
async fn stream_events(socket: &mut WebSocket, state: AppState, headers: HeaderMap) {
    let first = match timeout(Duration::from_secs(5), socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<Request>(&text),
        _ => return,
    };
    let mut cursor = match first {
        Ok(Request::Subscribe { after }) if after >= 0 => after,
        _ => {
            resync(socket).await;
            return;
        }
    };
    if state.session(&headers, false).is_err() {
        return;
    }
    let mut batch = match page(&state, cursor).await {
        Ok(batch) => batch,
        Err(_) => {
            resync(socket).await;
            return;
        }
    };
    // Fixed high-water from the first database snapshot. Later commits are
    // retained in SQLite and drained in order only after the replay boundary.
    let high_water = batch.latest_cursor;
    if !send(socket, Frame::Subscribed { high_water }).await {
        return;
    }
    while cursor < high_water {
        if state.session(&headers, false).is_err() {
            return;
        }
        let before = cursor;
        if !emit(socket, &mut cursor, batch, high_water, &state, &headers).await || cursor == before
        {
            resync(socket).await;
            return;
        }
        if cursor < high_water {
            batch = match page(&state, cursor).await {
                Ok(batch) => batch,
                Err(_) => {
                    resync(socket).await;
                    return;
                }
            };
        } else {
            break;
        }
    }
    if !send(socket, Frame::Ready { cursor }).await {
        return;
    }
    let mut poll = interval(Duration::from_millis(500));
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_heartbeat = Instant::now();
    let mut awaiting_pong = false;
    loop {
        tokio::select! {
            input=socket.recv()=>match input {
                Some(Ok(Message::Ping(_)))=>{},
                Some(Ok(Message::Pong(_)))=>{awaiting_pong=false;},
                // No second subscription and no commands. Any other input
                // closes the read-only socket; POST routes remain the authority.
                _=>return,
            },
            _=poll.tick()=>{
                if state.session(&headers,false).is_err(){return;}
                let batch=match page(&state,cursor).await{
                    Ok(batch)=>batch,
                    Err(_)=>{resync(socket).await;return;}
                };
                let through=batch.latest_cursor;
                let before=cursor;
                if !emit(socket,&mut cursor,batch,through,&state,&headers).await || (through>before && before==cursor){
                    resync(socket).await;return;
                }
                if last_heartbeat.elapsed()>=HEARTBEAT {
                    if awaiting_pong{return;}
                    if !send(socket,Frame::Heartbeat{cursor}).await{return;}
                    if !matches!(timeout(SEND_LIMIT,socket.send(Message::Ping(Vec::new().into()))).await,Ok(Ok(()))){return;}
                    awaiting_pong=true;
                    last_heartbeat=Instant::now();
                }
            }
        }
    }
}
