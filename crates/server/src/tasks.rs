use super::{
    ApiError, AppState, ErrorResponse,
    catalog::{id, json, key},
};
use atm_application::{
    catalog::{CatalogDetail, CatalogPage},
    tasks::*,
};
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
        .route("/api/v1/tasks", get(list_tasks).post(create_task))
        .route("/api/v1/tasks/{id}", get(get_task))
        .route("/api/v1/tasks/{id}/run", post(run_task))
        .route("/api/v1/tasks/{id}/retry", post(retry_task))
        .route("/api/v1/tasks/{id}/stop", post(stop_task))
        .route("/api/v1/artifacts/{id}", get(get_artifact))
        .route("/api/v1/executions/{id}/cleanup", post(cleanup_execution))
        .route(
            "/api/v1/executions/{id}/reconcile",
            post(reconcile_execution),
        )
        .route(
            "/api/v1/tasks/{id}/acceptance",
            get(get_acceptance).post(decide_acceptance),
        )
        .route("/api/v1/tasks/{id}/scope-revision", post(revise_scope))
}
#[utoipa::path(get,path="/api/v1/tasks",params(("cursor"=Option<String>,Query),("limit"=Option<i64>,Query),("q"=Option<String>,Query),("projectId"=Option<String>,Query),("status"=Option<TaskStatus>,Query)),responses((status=200,body=CatalogPage<Task>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_tasks(
    State(s): State<AppState>,
    q: Result<Query<TaskQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<Task>>, ApiError> {
    let Query(q) = q.map_err(|_| CatalogError::Cursor)?;
    Ok(Json(s.db.list_tasks(q).await?))
}
#[utoipa::path(post,path="/api/v1/tasks",params(("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=TaskCreate,responses((status=201,body=Task),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn create_task(
    State(s): State<AppState>,
    h: HeaderMap,
    input: Result<Json<TaskCreate>, JsonRejection>,
) -> Result<(StatusCode, Json<Task>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(s.db.create_task(json(input)?, key(&h)?).await?),
    ))
}
#[utoipa::path(get,path="/api/v1/tasks/{id}",params(("id"=String,Path)),responses((status=200,body=CatalogDetail<Task>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_task(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<CatalogDetail<Task>>, ApiError> {
    Ok(Json(s.db.get_task(&id(&raw)?).await?))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/run",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=TaskCommand,responses((status=200,body=Task),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn run_task(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<TaskCommand>, JsonRejection>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        s.db.queue_command(&id(&raw)?, json(input)?, key(&h)?, false)
            .await?,
    ))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/retry",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=TaskCommand,responses((status=200,body=Task),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn retry_task(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<TaskCommand>, JsonRejection>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        s.db.queue_command(&id(&raw)?, json(input)?, key(&h)?, true)
            .await?,
    ))
}

#[utoipa::path(post,path="/api/v1/tasks/{id}/stop",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=TaskCommand,responses((status=202,body=Task),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn stop_task(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<TaskCommand>, JsonRejection>,
) -> Result<(StatusCode, Json<Task>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(s.db.stop_task(&id(&raw)?, json(input)?, key(&h)?).await?),
    ))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/scope-revision",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=ScopeRevision,responses((status=200,body=Task),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn revise_scope(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<ScopeRevision>, JsonRejection>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        s.db.revise_scope(&id(&raw)?, json(input)?, key(&h)?)
            .await?,
    ))
}

#[utoipa::path(get,path="/api/v1/tasks/{id}/acceptance",params(("id"=String,Path)),responses((status=200,body=AcceptanceDetail),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_acceptance(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<AcceptanceDetail>, ApiError> {
    Ok(Json(s.db.get_acceptance(&id(&raw)?).await?))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/acceptance",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=AcceptanceCommand,responses((status=200,body=Task),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn decide_acceptance(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<AcceptanceCommand>, JsonRejection>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        s.db.decide_candidate(&id(&raw)?, json(input)?, key(&h)?)
            .await?,
    ))
}

#[utoipa::path(get,path="/api/v1/artifacts/{id}",params(("id"=String,Path)),responses((status=200,body=String,content_type="application/json"),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_artifact(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let artifact = id(&raw)?;
    let bytes = s.db.acceptance_artifact(&artifact).await?;
    let headers = [
        (
            axum::http::header::CONTENT_TYPE,
            "application/json".to_owned(),
        ),
        (
            axum::http::header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{artifact}.json\""),
        ),
    ];
    Ok((headers, bytes))
}

#[utoipa::path(post,path="/api/v1/executions/{id}/reconcile",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=ReconcileCommand,responses((status=200,body=ReconcileDetail),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn reconcile_execution(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<ReconcileCommand>, JsonRejection>,
) -> Result<Json<ReconcileDetail>, ApiError> {
    Ok(Json(
        s.db.reconcile_execution(&id(&raw)?, json(input)?, key(&h)?)
            .await?,
    ))
}

#[utoipa::path(post,path="/api/v1/executions/{id}/cleanup",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=CleanupCommand,responses((status=200,body=CleanupDetail),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn cleanup_execution(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<CleanupCommand>, JsonRejection>,
) -> Result<Json<CleanupDetail>, ApiError> {
    Ok(Json(
        s.db.cleanup_execution(&id(&raw)?, json(input)?, key(&h)?)
            .await?,
    ))
}
