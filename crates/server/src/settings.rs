use super::{
    ApiError, AppState, ErrorResponse,
    catalog::{id, json, key, query},
};
use atm_application::{
    catalog::{ArchiveRequest, CatalogDetail, CatalogPage, CatalogQuery},
    settings::*,
};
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
        .route("/api/v1/settings", get(get_general).patch(patch_general))
        .route(
            "/api/v1/settings/provider-capabilities",
            get(provider_capabilities),
        )
        .route(
            "/api/v1/settings/providers",
            get(list_providers).post(create_provider),
        )
        .route(
            "/api/v1/settings/providers/{id}",
            get(get_provider).patch(patch_provider),
        )
        .route(
            "/api/v1/settings/providers/{id}/archive",
            post(archive_provider),
        )
        .route(
            "/api/v1/settings/providers/{id}/credential",
            post(set_credential).delete(remove_credential),
        )
}
#[utoipa::path(get,path="/api/v1/settings",responses((status=200,body=GeneralResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_general(State(s): State<AppState>) -> Result<Json<GeneralResponse>, ApiError> {
    Ok(Json(s.db.general_settings().await?))
}
#[utoipa::path(patch,path="/api/v1/settings",params(("X-CSRF-Token"=String,Header)),request_body=PatchGeneral,responses((status=200,body=GeneralResponse),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn patch_general(
    State(s): State<AppState>,
    input: Result<Json<PatchGeneral>, JsonRejection>,
) -> Result<Json<GeneralResponse>, ApiError> {
    Ok(Json(s.db.patch_general_settings(json(input)?).await?))
}
#[utoipa::path(get,path="/api/v1/settings/provider-capabilities",responses((status=200,body=Vec<ProviderCapability>),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse)))]
pub async fn provider_capabilities() -> Json<Vec<ProviderCapability>> {
    Json(capabilities())
}
#[utoipa::path(get,path="/api/v1/settings/providers",params(("cursor"=Option<String>,Query),("limit"=Option<i64>,Query),("includeArchived"=Option<bool>,Query),("q"=Option<String>,Query)),responses((status=200,body=CatalogPage<Provider>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn list_providers(
    State(s): State<AppState>,
    q: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<Json<CatalogPage<Provider>>, ApiError> {
    Ok(Json(s.db.list_providers(query(q)?).await?))
}
#[utoipa::path(post,path="/api/v1/settings/providers",params(("Idempotency-Key"=String,Header),("X-CSRF-Token"=String,Header)),request_body=ProviderInput,responses((status=201,body=Provider),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn create_provider(
    State(s): State<AppState>,
    h: HeaderMap,
    input: Result<Json<ProviderInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Provider>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(s.db.create_provider(json(input)?, key(&h)?).await?),
    ))
}
#[utoipa::path(get,path="/api/v1/settings/providers/{id}",params(("id"=String,Path)),responses((status=200,body=CatalogDetail<Provider>),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_provider(
    State(s): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Json<CatalogDetail<Provider>>, ApiError> {
    Ok(Json(s.db.get_provider(&id(&raw)?).await?))
}
#[utoipa::path(patch,path="/api/v1/settings/providers/{id}",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=PatchProvider,responses((status=200,body=Provider),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn patch_provider(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<PatchProvider>, JsonRejection>,
) -> Result<Json<Provider>, ApiError> {
    Ok(Json(s.db.patch_provider(&id(&raw)?, json(input)?).await?))
}
#[utoipa::path(post,path="/api/v1/settings/providers/{id}/archive",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=ArchiveRequest,responses((status=204),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn archive_provider(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<ArchiveRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    s.db.archive_provider(&id(&raw)?, json(input)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(post,path="/api/v1/settings/providers/{id}/credential",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=CredentialInput,responses((status=200,body=Provider),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn set_credential(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<CredentialInput>, JsonRejection>,
) -> Result<Json<Provider>, ApiError> {
    Ok(Json(
        s.db.set_provider_credential(&id(&raw)?, json(input)?)
            .await?,
    ))
}
#[utoipa::path(delete,path="/api/v1/settings/providers/{id}/credential",params(("id"=String,Path),("X-CSRF-Token"=String,Header)),request_body=ArchiveRequest,responses((status=200,body=Provider),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse),(status=409,body=ErrorResponse),(status=422,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn remove_credential(
    State(s): State<AppState>,
    Path(raw): Path<String>,
    input: Result<Json<ArchiveRequest>, JsonRejection>,
) -> Result<Json<Provider>, ApiError> {
    Ok(Json(
        s.db.remove_provider_credential(&id(&raw)?, json(input)?.revision)
            .await?,
    ))
}
