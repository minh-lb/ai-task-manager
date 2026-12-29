use super::{ApiError, AppState, ErrorResponse, one};
use atm_application::catalog::*;
use atm_domain::Id;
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

impl From<CatalogError> for ApiError {
    fn from(e: CatalogError) -> Self {
        let (status, code, message) = match e {
            CatalogError::Invalid => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "VALIDATION_FAILED",
                "Invalid input or resource configuration",
            ),
            CatalogError::Cursor => (
                StatusCode::BAD_REQUEST,
                "INVALID_CURSOR",
                "Invalid list cursor or limit",
            ),
            CatalogError::NotFound => (
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Catalog resource not found",
            ),
            CatalogError::Revision => (
                StatusCode::CONFLICT,
                "REVISION_CONFLICT",
                "Refresh resource before editing",
            ),
            CatalogError::Duplicate => (
                StatusCode::CONFLICT,
                "DUPLICATE_RESOURCE",
                "Name or repository already registered",
            ),
            CatalogError::InUse => (
                StatusCode::CONFLICT,
                "INVALID_STATE",
                "Archived resource or resource used by queued/active work",
            ),
            CatalogError::ReplayConflict => (
                StatusCode::CONFLICT,
                "IDEMPOTENCY_CONFLICT",
                "Idempotency key was used with different input",
            ),
            CatalogError::GoalStale => (StatusCode::CONFLICT, "GOAL_STALE", "Refresh current Goal"),
            CatalogError::MaterialChanged => (
                StatusCode::CONFLICT,
                "MATERIAL_CHANGED",
                "Approved repository or execution material changed",
            ),
            CatalogError::RuntimeUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "RUNTIME_UNAVAILABLE",
                "Goal runtime is not enabled",
            ),
            CatalogError::ApprovalRequired => (
                StatusCode::CONFLICT,
                "GOAL_APPROVAL_REQUIRED",
                "An effective operator-approved Goal is required",
            ),
            CatalogError::JobLimit => (
                StatusCode::TOO_MANY_REQUESTS,
                "LIMIT_EXCEEDED",
                "Read-only job limit reached",
            ),
            _ => return Self::unavailable(),
        };
        Self::new(status, code, message)
    }
}
pub(super) fn json<T>(input: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    input
        .map(|Json(v)| v)
        .map_err(|e| ApiError::new(e.status(), "VALIDATION_FAILED", "Invalid request body"))
}
pub(super) fn query(
    input: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<CatalogQuery, ApiError> {
    input
        .map(|Query(q)| q)
        .map_err(|_| CatalogError::Cursor.into())
}
pub(super) fn id(raw: &str) -> Result<String, ApiError> {
    raw.parse::<Id>().map(|v| v.to_string()).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "VALIDATION_FAILED",
            "Invalid resource ID",
        )
    })
}
pub(super) fn key(headers: &HeaderMap) -> Result<&str, ApiError> {
    one(headers, "idempotency-key")
        .filter(|k| {
            !k.is_empty()
                && k.len() <= 128
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        })
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "VALIDATION_FAILED",
                "Idempotency-Key is required (1–128 safe ASCII characters)",
            )
        })
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/projects", get(list_projects).post(create_project))
        .route(
            "/api/v1/projects/{id}",
            get(get_project).patch(patch_project),
        )
        .route("/api/v1/projects/{id}/archive", post(archive_project))
        .route(
            "/api/v1/projects/{id}/repositories",
            get(list_repositories).post(create_repository),
        )
        .route(
            "/api/v1/repositories/{id}",
            get(get_repository).patch(patch_repository),
        )
        .route(
            "/api/v1/repositories/{id}/archive",
            post(archive_repository),
        )
}
#[utoipa::path(get,path="/api/v1/projects",params(("cursor"=Option<String>,Query),("limit"=Option<i64>,Query),("includeArchived"=Option<bool>,Query),("q"=Option<String>,Query)),responses((status=200,body=CatalogPage<Project>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse)))]
pub async fn list_projects(
    State(s): State<AppState>,
    q: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<Project>>, ApiError> {
    Ok(Json(s.db.list_projects(query(q)?).await?))
}
#[utoipa::path(post,path="/api/v1/projects",params(("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=CreateProject,responses((status=201,body=Project),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn create_project(
    State(s): State<AppState>,
    h: HeaderMap,
    input: Result<Json<CreateProject>, JsonRejection>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(s.db.create_project(json(input)?, key(&h)?).await?),
    ))
}
#[utoipa::path(get,path="/api/v1/projects/{id}",params(("id"=String,Path)),responses((status=200,body=CatalogDetail<Project>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse)))]
pub async fn get_project(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<CatalogDetail<Project>>, ApiError> {
    Ok(Json(s.db.get_project(&id(&raw)?).await?))
}
#[utoipa::path(patch,path="/api/v1/projects/{id}",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=PatchProject,responses((status=200,body=Project),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn patch_project(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<PatchProject>, JsonRejection>,
) -> Result<Json<Project>, ApiError> {
    Ok(Json(s.db.patch_project(&id(&raw)?, json(input)?).await?))
}
#[utoipa::path(post,path="/api/v1/projects/{id}/archive",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=ArchiveRequest,responses((status=204),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn archive_project(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<ArchiveRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    s.db.archive_project(&id(&raw)?, json(input)?.revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(get,path="/api/v1/projects/{id}/repositories",params(("id"=String,Path),("cursor"=Option<String>,Query),("limit"=Option<i64>,Query),("includeArchived"=Option<bool>,Query),("q"=Option<String>,Query)),responses((status=200,body=CatalogPage<Repository>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse)))]
pub async fn list_repositories(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    q: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<Repository>>, ApiError> {
    Ok(Json(s.db.list_repositories(&id(&raw)?, query(q)?).await?))
}
#[utoipa::path(post,path="/api/v1/projects/{id}/repositories",params(("id"=String,Path),("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=RepositoryInput,responses((status=201,body=Repository),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn create_repository(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    h: HeaderMap,
    input: Result<Json<RepositoryInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Repository>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(
            s.db.create_repository(&id(&raw)?, json(input)?, key(&h)?)
                .await?,
        ),
    ))
}
#[utoipa::path(get,path="/api/v1/repositories/{id}",params(("id"=String,Path)),responses((status=200,body=CatalogDetail<Repository>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse)))]
pub async fn get_repository(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<CatalogDetail<Repository>>, ApiError> {
    Ok(Json(s.db.get_repository(&id(&raw)?).await?))
}
#[utoipa::path(patch,path="/api/v1/repositories/{id}",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=PatchRepository,responses((status=200,body=Repository),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn patch_repository(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<PatchRepository>, JsonRejection>,
) -> Result<Json<Repository>, ApiError> {
    Ok(Json(s.db.patch_repository(&id(&raw)?, json(input)?).await?))
}
#[utoipa::path(post,path="/api/v1/repositories/{id}/archive",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=ArchiveRequest,responses((status=204),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse)))]
pub async fn archive_repository(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<ArchiveRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    s.db.archive_repository(&id(&raw)?, json(input)?.revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
