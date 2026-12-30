use atm_application::{Event, EventPage};
use atm_domain::Id;
use atm_infrastructure::{Database, DbError};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Query, Request, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

mod catalog;
mod chat;
mod definitions;
mod event_stream;
mod execution_read;
mod goals;
mod settings;
mod tasks;

const BOOTSTRAP_TTL: Duration = Duration::from_secs(300);
const SESSION_TTL: Duration = Duration::from_secs(8 * 60 * 60);
fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn equal(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
struct Session {
    cookie: String,
    csrf: String,
    deadline: Instant,
    expires_at: String,
}
struct Auth {
    bootstrap: Option<(String, Instant)>,
    session: Option<Session>,
}
#[derive(Clone)]
pub struct AppState {
    db: Database,
    dev_fake_goals: bool,
    host: String,
    origin: String,
    cookie_name: String,
    auth: Arc<Mutex<Auth>>,
    shutdown: tokio::sync::watch::Sender<bool>,
}
impl AppState {
    pub fn new(db: Database, addr: SocketAddr) -> (Self, String) {
        assert!(addr.ip().is_loopback());
        let secret = token();
        let host = addr.to_string();
        let state = Self {
            db,
            dev_fake_goals: false,
            origin: format!("http://{host}"),
            host,
            cookie_name: format!("atm_session_{}", addr.port()),
            shutdown: tokio::sync::watch::channel(false).0,
            auth: Arc::new(Mutex::new(Auth {
                bootstrap: Some((secret.clone(), Instant::now() + BOOTSTRAP_TTL)),
                session: None,
            })),
        };
        (state, secret)
    }
    /// Used only by the trusted local manager to drain read-only event sockets.
    pub fn shutdown_signal(&self) -> tokio::sync::watch::Sender<bool> {
        self.shutdown.clone()
    }
    pub fn with_dev_fake_goals(mut self, enabled: bool) -> Self {
        self.dev_fake_goals = enabled;
        self
    }
    fn session(&self, headers: &HeaderMap, csrf: bool) -> Result<SessionResponse, ApiError> {
        let cookie = cookie_value(headers, &self.cookie_name).ok_or_else(ApiError::unauthorized)?;
        let auth = self.auth.lock().map_err(|_| ApiError::unavailable())?;
        let session = auth
            .session
            .as_ref()
            .filter(|s| s.deadline > Instant::now() && equal(&s.cookie, cookie))
            .ok_or_else(ApiError::unauthorized)?;
        if csrf && !one(headers, "x-csrf-token").is_some_and(|v| equal(v, &session.csrf)) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "CSRF_DENIED",
                "Invalid CSRF token",
            ));
        }
        Ok(SessionResponse {
            csrf_token: session.csrf.clone(),
            expires_at: session.expires_at.clone(),
        })
    }
}
fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        None
    } else {
        Some(first)
    }
}
fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut value = None;
    for raw in headers.get_all(header::COOKIE).iter() {
        for part in raw.to_str().ok()?.split(';') {
            if let Some((key, v)) = part.trim().split_once('=')
                && key == name
            {
                if value.is_some() {
                    return None;
                }
                value = Some(v);
            }
        }
    }
    value
}
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ErrorDetail {
    code: String,
    message: String,
    details: Value,
    request_id: String,
}
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorResponse {
    error: ErrorDetail,
}
#[derive(Debug)]
pub struct ApiError(StatusCode, ErrorResponse);
impl ApiError {
    pub fn new(status: StatusCode, code: &str, message: &str) -> Self {
        Self(
            status,
            ErrorResponse {
                error: ErrorDetail {
                    code: code.into(),
                    message: message.into(),
                    details: Value::Null,
                    request_id: Id::new().to_string(),
                },
            },
        )
    }
    fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "SESSION_EXPIRED",
            "Operator session required",
        )
    }
    fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "RUNTIME_UNAVAILABLE",
            "Local service unavailable",
        )
    }
    fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "SCOPE_DENIED",
            "Request origin or host is not allowed",
        )
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}
impl From<DbError> for ApiError {
    fn from(e: DbError) -> Self {
        match e {
            DbError::Cursor => Self::new(
                StatusCode::BAD_REQUEST,
                "INVALID_CURSOR",
                "Invalid event cursor or limit",
            ),
            _ => Self::unavailable(),
        }
    }
}
#[derive(Serialize, ToSchema)]
pub struct HealthResponse {
    ready: bool,
    build: String,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BootstrapRequest {
    token: String,
}
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    csrf_token: String,
    expires_at: String,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EventsQuery {
    #[serde(default)]
    after: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}
fn default_limit() -> i64 {
    50
}
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventResponse {
    seq: i64,
    event_id: String,
    #[serde(rename = "type")]
    event_type: String,
    entity_id: String,
    task_id: Option<String>,
    execution_id: Option<String>,
    step_run_id: Option<String>,
    revision: Option<i64>,
    payload: Value,
    time: String,
}
impl From<Event> for EventResponse {
    fn from(e: Event) -> Self {
        Self {
            seq: e.seq,
            event_id: e.event_id,
            event_type: e.event_type,
            entity_id: e.entity_id,
            task_id: e.task_id,
            execution_id: e.execution_id,
            step_run_id: e.step_run_id,
            revision: e.revision,
            payload: e.payload,
            time: e.time,
        }
    }
}
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventsResponse {
    items: Vec<EventResponse>,
    next_cursor: i64,
    oldest_cursor: i64,
    latest_cursor: i64,
}
impl From<EventPage> for EventsResponse {
    fn from(p: EventPage) -> Self {
        Self {
            items: p.items.into_iter().map(Into::into).collect(),
            next_cursor: p.next_cursor,
            oldest_cursor: p.oldest_cursor,
            latest_cursor: p.latest_cursor,
        }
    }
}

#[utoipa::path(get,path="/api/v1/health",responses((status=200,body=HealthResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
async fn health(State(state): State<AppState>) -> Result<Json<HealthResponse>, ApiError> {
    state.db.ready().await?;
    Ok(Json(HealthResponse {
        ready: true,
        build: env!("CARGO_PKG_VERSION").into(),
    }))
}
#[utoipa::path(post,path="/api/v1/session/bootstrap",request_body=BootstrapRequest,responses((status=200,body=SessionResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=422,body=ErrorResponse)))]
async fn bootstrap(
    State(state): State<AppState>,
    input: Result<Json<BootstrapRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(input) = input
        .map_err(|e| ApiError::new(e.status(), "VALIDATION_FAILED", "Invalid bootstrap body"))?;
    let mut auth = state.auth.lock().map_err(|_| ApiError::unavailable())?;
    if !auth
        .bootstrap
        .as_ref()
        .is_some_and(|(v, expires)| *expires > Instant::now() && equal(v, &input.token))
    {
        return Err(ApiError::unauthorized());
    }
    auth.bootstrap = None;
    let session = Session {
        cookie: token(),
        csrf: token(),
        deadline: Instant::now() + SESSION_TTL,
        expires_at: (Utc::now() + chrono::Duration::hours(8))
            .to_rfc3339_opts(SecondsFormat::Secs, true),
    };
    let value = format!(
        "{}={}; Path=/api/v1; HttpOnly; SameSite=Strict; Max-Age={}",
        state.cookie_name,
        session.cookie,
        SESSION_TTL.as_secs()
    );
    let result = SessionResponse {
        csrf_token: session.csrf.clone(),
        expires_at: session.expires_at.clone(),
    };
    auth.session = Some(session);
    Ok((
        [(
            header::SET_COOKIE,
            HeaderValue::from_str(&value).map_err(|_| ApiError::unavailable())?,
        )],
        Json(result),
    )
        .into_response())
}
#[utoipa::path(get,path="/api/v1/session",responses((status=200,body=SessionResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse)))]
async fn session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<SessionResponse>, ApiError> {
    Ok(Json(state.session(&headers, false)?))
}
#[utoipa::path(post,path="/api/v1/session/logout",params(("X-CSRF-Token"=String,Header,description="Session-bound CSRF token")),responses((status=204),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse)))]
async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    state.session(&headers, true)?;
    state
        .auth
        .lock()
        .map_err(|_| ApiError::unavailable())?
        .session = None;
    let value = format!(
        "{}=; Path=/api/v1; HttpOnly; SameSite=Strict; Max-Age=0",
        state.cookie_name
    );
    Ok((
        StatusCode::NO_CONTENT,
        [(
            header::SET_COOKIE,
            HeaderValue::from_str(&value).map_err(|_| ApiError::unavailable())?,
        )],
    )
        .into_response())
}
#[utoipa::path(get,path="/api/v1/events",params(("after"=Option<i64>,Query),("limit"=Option<i64>,Query)),responses((status=200,body=EventsResponse),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse)))]
async fn events(
    State(state): State<AppState>,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Result<Json<EventsResponse>, ApiError> {
    let Query(q) = query.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "INVALID_CURSOR",
            "Invalid event query",
        )
    })?;
    Ok(Json(state.db.events(q.after, q.limit).await?.into()))
}
async fn api_not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "NOT_FOUND", "Unknown API route")
}
async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let mutation = !matches!(*req.method(), Method::GET | Method::HEAD);
    let origin = one(headers, "origin");
    let fetch = one(headers, "sec-fetch-site");
    if one(headers, "host") != Some(state.host.as_str())
        || (headers.contains_key("origin") && origin != Some(state.origin.as_str()))
        || (headers.contains_key("sec-fetch-site")
            && !matches!(fetch, Some("same-origin" | "none")))
        || (mutation && origin != Some(state.origin.as_str()))
    {
        return ApiError::forbidden().into_response();
    }
    let path = req.uri().path();
    let is_api = path == "/api" || path.starts_with("/api/");
    let public = (req.method() == Method::GET && path == "/api/v1/health")
        || (req.method() == Method::POST && path == "/api/v1/session/bootstrap");
    if is_api
        && !public
        && let Err(e) = state.session(headers, mutation)
    {
        return e.into_response();
    }
    let mut response = next.run(req).await;
    if is_api {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}
fn base_router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/session/bootstrap", post(bootstrap))
        .route("/api/v1/session", get(session))
        .route("/api/v1/session/logout", post(logout))
        .route("/api/v1/events", get(events))
        .route("/api/v1/events/ws", get(event_stream::upgrade))
        .merge(catalog::routes())
        .merge(settings::routes())
        .merge(definitions::routes())
        .merge(tasks::routes())
        .merge(execution_read::routes())
        .merge(goals::routes())
        .merge(chat::routes())
        .route("/api/{*rest}", get(api_not_found).post(api_not_found))
        .layer(DefaultBodyLimit::max(256 * 1024))
}
pub fn router(state: AppState) -> Router {
    base_router()
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}
/// Same-origin static assets, not user-provided content. Guard also covers fallback.
pub fn router_with_web(state: AppState, web: &std::path::Path, csp: HeaderValue) -> Router {
    use tower_http::{services::ServeDir, set_header::SetResponseHeaderLayer};
    base_router()
        .fallback_service(ServeDir::new(web))
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            csp,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}
#[derive(OpenApi)]
#[openapi(
    paths(
        health,
        bootstrap,
        session,
        logout,
        events,
        event_stream::upgrade,
        catalog::list_projects,
        catalog::create_project,
        catalog::get_project,
        catalog::patch_project,
        catalog::archive_project,
        catalog::list_repositories,
        catalog::create_repository,
        catalog::get_repository,
        catalog::patch_repository,
        catalog::archive_repository,
        settings::get_general,
        settings::patch_general,
        settings::provider_capabilities,
        settings::list_providers,
        settings::create_provider,
        settings::get_provider,
        settings::patch_provider,
        settings::archive_provider,
        settings::set_credential,
        settings::remove_credential,
        definitions::list_policies,
        definitions::list_templates,
        definitions::list_skills,
        definitions::list_agents,
        definitions::create_agent,
        definitions::get_agent,
        definitions::patch_agent,
        definitions::archive_agent,
        definitions::agent_versions,
        definitions::list_workflows,
        definitions::create_workflow,
        definitions::get_workflow,
        definitions::patch_workflow,
        definitions::archive_workflow,
        definitions::workflow_versions,
        tasks::list_tasks,
        tasks::create_task,
        tasks::get_task,
        tasks::run_task,
        tasks::retry_task,
        tasks::stop_task,
        tasks::get_acceptance,
        tasks::get_artifact,
        tasks::reconcile_execution,
        tasks::cleanup_execution,
        tasks::decide_acceptance,
        tasks::revise_scope,
        execution_read::history,
        execution_read::detail,
        execution_read::steps,
        execution_read::step_evidence,
        execution_read::evidence,
        execution_read::summary,
        execution_read::logs,
        goals::generate,
        goals::history,
        goals::detail,
        goals::revise,
        goals::approve,
        goals::get_job,
        chat::list_sessions,
        chat::create_session,
        chat::list_messages,
        chat::send_message,
        chat::cancel
    ),
    components(schemas(
        HealthResponse,
        BootstrapRequest,
        SessionResponse,
        ErrorResponse,
        ErrorDetail,
        EventResponse,
        EventsResponse
    ))
)]
pub struct ApiDoc;
pub fn openapi() -> utoipa::openapi::OpenApi {
    ApiDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_cookie_rejected() {
        let mut h = HeaderMap::new();
        h.append(header::COOKIE, HeaderValue::from_static("a=one"));
        h.append(header::COOKIE, HeaderValue::from_static("a=two"));
        assert!(cookie_value(&h, "a").is_none());
    }
}
