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
async fn deny_before_goal_gate(
    s: AppState,
    raw: String,
    h: HeaderMap,
    input: Result<Json<TaskCommand>, JsonRejection>,
) -> ApiError {
    let validation = async {
        let _ = key(&h)?;
        let command = json(input)?;
        if command.revision < 1
            || command
                .reason
                .as_ref()
                .is_some_and(|r| r.len() > 4096 || r.contains('\0'))
        {
            return Err::<ApiError, ApiError>(CatalogError::Invalid.into());
        }
        let t = s.db.get_task(&id(&raw)?).await?.item;
        if t.revision != command.revision {
            return Err(CatalogError::Revision.into());
        }
        if t.effective_goal.is_none() {
            return Ok(ApiError::new(
                StatusCode::CONFLICT,
                "GOAL_APPROVAL_REQUIRED",
                "An effective operator-approved Goal is required",
            ));
        }
        Ok(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "RUNTIME_UNAVAILABLE",
            "Execution is not enabled",
        ))
    }
    .await;
    match validation {
        Ok(e) | Err(e) => e,
    }
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/run",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=TaskCommand,responses((status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn run_task(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<TaskCommand>, JsonRejection>,
) -> ApiError {
    deny_before_goal_gate(s, raw, h, input).await
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/retry",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=TaskCommand,responses((status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn retry_task(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<TaskCommand>, JsonRejection>,
) -> ApiError {
    deny_before_goal_gate(s, raw, h, input).await
}
