use super::{
    ApiError, AppState, ErrorResponse,
    catalog::{id, json, key},
};
use atm_application::{chat::JobDetail, goals::*, tasks::Task};
use atm_infrastructure::catalog::CatalogError;
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/tasks/{id}/goal/generate", post(generate))
        .route("/api/v1/tasks/{id}/goals", get(history))
        .route("/api/v1/tasks/{id}/goals/{version}", get(detail))
        .route("/api/v1/tasks/{id}/goals/revise", post(revise))
        .route("/api/v1/tasks/{id}/goals/approve", post(approve))
        .route("/api/v1/jobs/{id}", get(get_job))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/goal/generate",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=GenerateGoal,responses((status=202,body=GoalJob),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=429,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn generate(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<GenerateGoal>, JsonRejection>,
) -> Result<(StatusCode, Json<GoalJob>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(
            s.db.start_goal_job(
                &id(&raw)?,
                json(input)?.revision,
                None,
                None,
                key(&h)?,
                s.dev_fake_goals,
            )
            .await?,
        ),
    ))
}
#[utoipa::path(get,path="/api/v1/tasks/{id}/goals",params(("id"=String,Path),("before"=Option<i64>,Query),("limit"=Option<i64>,Query)),responses((status=200,body=GoalHistory),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn history(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    q: Result<Query<GoalHistoryQuery>, QueryRejection>,
) -> Result<Json<GoalHistory>, ApiError> {
    Ok(Json(
        s.db.list_goal_versions(&id(&raw)?, q.map_err(|_| CatalogError::Cursor)?.0)
            .await?,
    ))
}
#[utoipa::path(get,path="/api/v1/tasks/{id}/goals/{version}",params(("id"=String,Path),("version"=i64,Path)),responses((status=200,body=GoalVersion),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn detail(
    State(s): State<AppState>,
    Path((raw, version)): Path<(String, i64)>,
) -> Result<Json<GoalVersion>, ApiError> {
    Ok(Json(s.db.get_goal_version(&id(&raw)?, version).await?))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/goals/revise",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=GoalRevision,responses((status=200,body=Task),(status=202,body=GoalJob),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=429,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn revise(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<GoalRevision>, JsonRejection>,
) -> Result<Response, ApiError> {
    let id = id(&raw)?;
    let key = key(&h)?;
    Ok(match json(input)? {
        GoalRevision::Edit(edit) => Json(s.db.edit_goal(&id, edit, key).await?).into_response(),
        GoalRevision::Feedback(rev) => (
            StatusCode::ACCEPTED,
            Json(
                s.db.start_goal_job(
                    &id,
                    rev.revision,
                    Some(rev.base_version),
                    Some(rev.feedback),
                    key,
                    s.dev_fake_goals,
                )
                .await?,
            ),
        )
            .into_response(),
    })
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/goals/approve",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=ApproveGoal,responses((status=200,body=Task),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn approve(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<ApproveGoal>, JsonRejection>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        s.db.approve_goal(&id(&raw)?, json(input)?, key(&h)?)
            .await?,
    ))
}
#[utoipa::path(get,path="/api/v1/jobs/{id}",params(("id"=String,Path)),responses((status=200,body=JobDetail),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_job(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<JobDetail>, ApiError> {
    Ok(Json(s.db.get_any_job(&id(&raw)?).await?))
}
