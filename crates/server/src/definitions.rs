use super::{
    ApiError, AppState, ErrorResponse,
    catalog::{id, json, key, query},
};
use atm_application::{
    catalog::{ArchiveRequest, CatalogDetail, CatalogPage, CatalogQuery},
    definitions::*,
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
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionQuery {
    cursor: Option<i64>,
    #[serde(default = "default_limit")]
    limit: i64,
}
fn default_limit() -> i64 {
    50
}
fn version_query(q: Result<Query<VersionQuery>, QueryRejection>) -> Result<VersionQuery, ApiError> {
    q.map(|Query(q)| q).map_err(|_| CatalogError::Cursor.into())
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/settings/tool-policies", get(list_policies))
        .route("/api/v1/settings/agent-templates", get(list_templates))
        .route("/api/v1/settings/skills", get(list_skills))
        .route("/api/v1/agents", get(list_agents).post(create_agent))
        .route("/api/v1/agents/{id}", get(get_agent).patch(patch_agent))
        .route("/api/v1/agents/{id}/archive", post(archive_agent))
        .route("/api/v1/agents/{id}/versions", get(agent_versions))
        .route(
            "/api/v1/workflows",
            get(list_workflows).post(create_workflow),
        )
        .route(
            "/api/v1/workflows/{id}",
            get(get_workflow).patch(patch_workflow),
        )
        .route("/api/v1/workflows/{id}/archive", post(archive_workflow))
        .route("/api/v1/workflows/{id}/versions", get(workflow_versions))
}
#[utoipa::path(get,path="/api/v1/settings/tool-policies",responses((status=200,body=Vec<ToolPolicy>),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_policies(State(s): State<AppState>) -> Result<Json<Vec<ToolPolicy>>, ApiError> {
    Ok(Json(s.db.tool_policies().await?))
}
#[utoipa::path(get,path="/api/v1/settings/agent-templates",responses((status=200,body=Vec<AgentTemplate>),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse)))]
pub async fn list_templates() -> Json<Vec<AgentTemplate>> {
    Json(agent_templates())
}
#[utoipa::path(get,path="/api/v1/settings/skills",params(("cursor"=Option<String>,Query),("limit"=Option<i64>,Query),("q"=Option<String>,Query)),responses((status=200,body=CatalogPage<SkillVersion>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_skills(
    State(s): State<AppState>,
    q: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<SkillVersion>>, ApiError> {
    Ok(Json(s.db.list_skills(query(q)?).await?))
}

#[utoipa::path(get,path="/api/v1/agents",params(("cursor"=Option<String>,Query),("limit"=Option<i64>,Query),("includeArchived"=Option<bool>,Query),("q"=Option<String>,Query)),responses((status=200,body=CatalogPage<Definition<AgentConfig>>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_agents(
    State(s): State<AppState>,
    q: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<Definition<AgentConfig>>>, ApiError> {
    Ok(Json(s.db.list_agents(query(q)?).await?))
}
#[utoipa::path(post,path="/api/v1/agents",params(("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=AgentConfig,responses((status=201,body=Definition<AgentConfig>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse), (status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn create_agent(
    State(s): State<AppState>,
    h: HeaderMap,
    input: Result<Json<AgentConfig>, JsonRejection>,
) -> Result<(StatusCode, Json<Definition<AgentConfig>>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(s.db.create_agent(json(input)?, key(&h)?).await?),
    ))
}
#[utoipa::path(get,path="/api/v1/agents/{id}",params(("id"=String,Path)),responses((status=200,body=CatalogDetail<Definition<AgentConfig>>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse)))]
pub async fn get_agent(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<CatalogDetail<Definition<AgentConfig>>>, ApiError> {
    Ok(Json(s.db.get_agent(&id(&raw)?).await?))
}
#[utoipa::path(patch,path="/api/v1/agents/{id}",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=PatchDefinition<AgentConfig>,responses((status=200,body=Definition<AgentConfig>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse), (status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn patch_agent(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<PatchDefinition<AgentConfig>>, JsonRejection>,
) -> Result<Json<Definition<AgentConfig>>, ApiError> {
    Ok(Json(s.db.patch_agent(&id(&raw)?, json(input)?).await?))
}
#[utoipa::path(post,path="/api/v1/agents/{id}/archive",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=ArchiveRequest,responses((status=204),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse), (status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn archive_agent(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<ArchiveRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    s.db.archive_agent(&id(&raw)?, json(input)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(get,path="/api/v1/agents/{id}/versions",params(("id"=String,Path),("cursor"=Option<i64>,Query),("limit"=Option<i64>,Query)),responses((status=200,body=VersionPage<AgentConfig>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse)))]
pub async fn agent_versions(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    q: Result<Query<VersionQuery>, QueryRejection>,
) -> Result<Json<VersionPage<AgentConfig>>, ApiError> {
    let q = version_query(q)?;
    Ok(Json(
        s.db.agent_versions(&id(&raw)?, q.cursor, q.limit).await?,
    ))
}

#[utoipa::path(get,path="/api/v1/workflows",params(("cursor"=Option<String>,Query),("limit"=Option<i64>,Query),("includeArchived"=Option<bool>,Query),("q"=Option<String>,Query)),responses((status=200,body=CatalogPage<Definition<WorkflowSpec>>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_workflows(
    State(s): State<AppState>,
    q: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<Definition<WorkflowSpec>>>, ApiError> {
    Ok(Json(s.db.list_workflows(query(q)?).await?))
}
#[utoipa::path(post,path="/api/v1/workflows",params(("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=WorkflowSpec,responses((status=201,body=Definition<WorkflowSpec>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse), (status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn create_workflow(
    State(s): State<AppState>,
    h: HeaderMap,
    input: Result<Json<WorkflowSpec>, JsonRejection>,
) -> Result<(StatusCode, Json<Definition<WorkflowSpec>>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(s.db.create_workflow(json(input)?, key(&h)?).await?),
    ))
}
#[utoipa::path(get,path="/api/v1/workflows/{id}",params(("id"=String,Path)),responses((status=200,body=CatalogDetail<Definition<WorkflowSpec>>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse)))]
pub async fn get_workflow(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<CatalogDetail<Definition<WorkflowSpec>>>, ApiError> {
    Ok(Json(s.db.get_workflow(&id(&raw)?).await?))
}
#[utoipa::path(patch,path="/api/v1/workflows/{id}",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=PatchDefinition<WorkflowSpec>,responses((status=200,body=Definition<WorkflowSpec>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse), (status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn patch_workflow(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<PatchDefinition<WorkflowSpec>>, JsonRejection>,
) -> Result<Json<Definition<WorkflowSpec>>, ApiError> {
    Ok(Json(s.db.patch_workflow(&id(&raw)?, json(input)?).await?))
}
#[utoipa::path(post,path="/api/v1/workflows/{id}/archive",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=ArchiveRequest,responses((status=204),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse), (status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn archive_workflow(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<ArchiveRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    s.db.archive_workflow(&id(&raw)?, json(input)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(get,path="/api/v1/workflows/{id}/versions",params(("id"=String,Path),("cursor"=Option<i64>,Query),("limit"=Option<i64>,Query)),responses((status=200,body=VersionPage<WorkflowSpec>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse), (status=404,body=ErrorResponse)))]
pub async fn workflow_versions(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    q: Result<Query<VersionQuery>, QueryRejection>,
) -> Result<Json<VersionPage<WorkflowSpec>>, ApiError> {
    let q = version_query(q)?;
    Ok(Json(
        s.db.workflow_versions(&id(&raw)?, q.cursor, q.limit)
            .await?,
    ))
}
