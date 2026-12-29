use super::{
    ApiError, AppState, ErrorResponse,
    catalog::{id, json, key},
};
use atm_application::{catalog::CatalogPage, chat::*};
use atm_infrastructure::catalog::CatalogError;
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/chat/sessions",
            get(list_sessions).post(create_session),
        )
        .route(
            "/api/v1/chat/sessions/{id}/messages",
            get(list_messages).post(send_message),
        )
        .route("/api/v1/chat/sessions/{id}/cancel", post(cancel))
}
#[utoipa::path(get,path="/api/v1/chat/sessions",params(("projectId"=Option<String>,Query),("cursor"=Option<String>,Query),("limit"=Option<i64>,Query)),responses((status=200,body=CatalogPage<ChatSession>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_sessions(
    State(s): State<AppState>,
    q: Result<Query<ChatSessionQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<ChatSession>>, ApiError> {
    Ok(Json(
        s.db.list_chat_sessions(q.map_err(|_| CatalogError::Cursor)?.0)
            .await?,
    ))
}
#[utoipa::path(post,path="/api/v1/chat/sessions",params(("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=ChatSessionCreate,responses((status=201,body=ChatSession),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn create_session(
    State(s): State<AppState>,
    h: HeaderMap,
    input: Result<Json<ChatSessionCreate>, JsonRejection>,
) -> Result<(StatusCode, Json<ChatSession>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(s.db.create_chat_session(json(input)?, key(&h)?).await?),
    ))
}
#[utoipa::path(get,path="/api/v1/chat/sessions/{id}/messages",params(("id"=String,Path),("before"=Option<i64>,Query),("limit"=Option<i64>,Query)),responses((status=200,body=ChatMessagePage),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_messages(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    q: Result<Query<ChatMessageQuery>, QueryRejection>,
) -> Result<Json<ChatMessagePage>, ApiError> {
    Ok(Json(
        s.db.list_chat_messages(&id(&raw)?, q.map_err(|_| CatalogError::Cursor)?.0)
            .await?,
    ))
}
#[utoipa::path(post,path="/api/v1/chat/sessions/{id}/messages",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=ChatSend,responses((status=202,body=ChatJob),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=429,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn send_message(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<ChatSend>, JsonRejection>,
) -> Result<(StatusCode, Json<ChatJob>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(
            s.db.start_chat_job(&id(&raw)?, json(input)?, key(&h)?, false)
                .await?,
        ),
    ))
}
#[utoipa::path(post,path="/api/v1/chat/sessions/{id}/cancel",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),responses((status=202,body=ChatJob),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn cancel(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
) -> Result<(StatusCode, Json<ChatJob>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(s.db.cancel_chat_job(&id(&raw)?, key(&h)?).await?),
    ))
}
