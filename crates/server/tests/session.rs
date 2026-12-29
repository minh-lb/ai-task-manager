use atm_infrastructure::{DataDirectory, Database};
use atm_server::{AppState, router};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
use tower::ServiceExt;

async fn app() -> (Router, String, TempDir, DataDirectory) {
    let tmp = tempdir().unwrap();
    let dir = DataDirectory::open(&tmp.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let (state, token) = AppState::new(db, "127.0.0.1:9912".parse().unwrap());
    (router(state), token, tmp, dir)
}
#[allow(clippy::too_many_arguments)] // Test request builder enumerates each trust-boundary input.
async fn call(
    app: &Router,
    method: &str,
    path: &str,
    host: &str,
    origin: Option<&str>,
    cookie: Option<&str>,
    csrf: Option<&str>,
    body: Value,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host);
    if let Some(v) = origin {
        b = b.header("origin", v)
    }
    if let Some(v) = cookie {
        b = b.header("cookie", v)
    }
    if let Some(v) = csrf {
        b = b.header("x-csrf-token", v)
    }
    let response = app
        .clone()
        .oneshot(
            b.header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, value)
}
const HOST: &str = "127.0.0.1:9912";
const ORIGIN: &str = "http://127.0.0.1:9912";
#[tokio::test]
async fn one_time_bootstrap_refresh_and_origin_guard() {
    let (app, token, _tmp, _dir) = app().await;
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/health",
            "evil.test",
            None,
            None,
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/events",
            HOST,
            None,
            None,
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/v1/session/bootstrap",
            HOST,
            Some("http://evil.test"),
            None,
            None,
            json!({"token":token})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, h, data) = call(
        &app,
        "POST",
        "/api/v1/session/bootstrap",
        HOST,
        Some(ORIGIN),
        None,
        None,
        json!({"token":token}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let set = h["set-cookie"].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"));
    assert!(!set.contains(&token));
    let cookie = set.split(';').next().unwrap();
    let csrf = data["csrfToken"].as_str().unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/v1/session/bootstrap",
            HOST,
            Some(ORIGIN),
            None,
            None,
            json!({"token":token})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/session",
            HOST,
            None,
            Some(cookie),
            None,
            Value::Null
        )
        .await
        .2["csrfToken"],
        csrf
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/events",
            HOST,
            Some(ORIGIN),
            Some(cookie),
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/v1/session/logout",
            HOST,
            Some(ORIGIN),
            Some(cookie),
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/v1/session/logout",
            HOST,
            Some(ORIGIN),
            Some(cookie),
            Some(csrf),
            Value::Null
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/session",
            HOST,
            None,
            Some(cookie),
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn cross_site_fetch_metadata_and_duplicate_host_denied() {
    let (app, _token, _tmp, _dir) = app().await;
    let req = Request::builder()
        .uri("/api/v1/health")
        .header("host", HOST)
        .header("sec-fetch-site", "same-site")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let req = Request::builder()
        .uri("/api/v1/health")
        .header("host", HOST)
        .header("host", HOST)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}
