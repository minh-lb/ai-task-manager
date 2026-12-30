use super::{ApiError, AppState, ErrorResponse, catalog::id};
use atm_application::execution_read::*;
use atm_infrastructure::catalog::CatalogError;
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    routing::get,
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/tasks/{id}/executions", get(history))
        .route("/api/v1/executions/{id}", get(detail))
        .route("/api/v1/executions/{id}/steps", get(steps))
        .route("/api/v1/steps/{id}/evidence", get(step_evidence))
        .route("/api/v1/evidence/{id}", get(evidence))
        .route("/api/v1/executions/{id}/summary", get(summary))
        .route("/api/v1/executions/{id}/logs", get(logs))
}
#[utoipa::path(get,path="/api/v1/tasks/{id}/executions",operation_id="list_task_executions",params(("id"=String,Path),("after"=Option<i64>,Query,description="Run number cursor, newest first"),("limit"=Option<i64>,Query)),responses((status=200,body=ExecutionHistory),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn history(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    q: Result<Query<ExecutionReadQuery>, QueryRejection>,
) -> Result<Json<ExecutionHistory>, ApiError> {
    let Query(q) = q.map_err(|_| CatalogError::Cursor)?;
    Ok(Json(s.db.execution_history(&id(&raw)?, q).await?))
}

#[utoipa::path(get,path="/api/v1/executions/{id}",operation_id="get_execution",params(("id"=String,Path)),responses((status=200,body=ExecutionView),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn detail(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<ExecutionView>, ApiError> {
    Ok(Json(s.db.execution_detail(&id(&raw)?).await?))
}

#[utoipa::path(get,path="/api/v1/executions/{id}/steps",operation_id="list_execution_steps",params(("id"=String,Path)),responses((status=200,body=StepList),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn steps(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<StepList>, ApiError> {
    Ok(Json(s.db.execution_steps(&id(&raw)?).await?))
}

#[utoipa::path(get,path="/api/v1/steps/{id}/evidence",operation_id="list_step_evidence",params(("id"=String,Path)),responses((status=200,body=EvidenceList),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn step_evidence(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<EvidenceList>, ApiError> {
    Ok(Json(s.db.step_evidence(&id(&raw)?).await?))
}

#[utoipa::path(get,path="/api/v1/evidence/{id}",operation_id="get_evidence",params(("id"=String,Path)),responses((status=200,body=EvidenceView),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn evidence(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<EvidenceView>, ApiError> {
    Ok(Json(s.db.evidence_detail(&id(&raw)?).await?))
}

#[utoipa::path(get,path="/api/v1/executions/{id}/summary",operation_id="get_execution_summary",params(("id"=String,Path)),responses((status=200,body=ExecutionSummary),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn summary(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<ExecutionSummary>, ApiError> {
    Ok(Json(s.db.execution_summary(&id(&raw)?).await?))
}

#[utoipa::path(get,path="/api/v1/executions/{id}/logs",operation_id="list_execution_logs",params(("id"=String,Path),("after"=Option<i64>,Query,description="Event sequence cursor"),("limit"=Option<i64>,Query)),responses((status=200,body=ExecutionLogPage),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn logs(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    q: Result<Query<ExecutionReadQuery>, QueryRejection>,
) -> Result<Json<ExecutionLogPage>, ApiError> {
    let Query(q) = q.map_err(|_| CatalogError::Cursor)?;
    Ok(Json(s.db.execution_logs(&id(&raw)?, q).await?))
}
