use atm_infrastructure::{DataDirectory, Database};
use atm_server::{AppState, router};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tower::ServiceExt;

struct Client {
    app: Router,
    cookie: String,
    csrf: String,
}
impl Client {
    async fn new(db: Database) -> Self {
        let (state, token) = AppState::new(db, "127.0.0.1:9913".parse().unwrap());
        let mut client = Self {
            app: router(state),
            cookie: String::new(),
            csrf: String::new(),
        };
        let response = client
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/session/bootstrap")
                    .header("host", "127.0.0.1:9913")
                    .header("origin", "http://127.0.0.1:9913")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"token":token}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        client.cookie = response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        client.csrf = body["csrfToken"].as_str().unwrap().to_string();
        client
    }
    async fn call(&self, method: &str, path: &str, body: Value, key: Option<&str>) -> (u16, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("host", "127.0.0.1:9913")
            .header("origin", "http://127.0.0.1:9913")
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .header("content-type", "application/json");
        if let Some(key) = key {
            req = req.header("idempotency-key", key);
        }
        let resp = self
            .app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}
#[tokio::test]
async fn settings_defaults_validation_revision_persist() {
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db.clone()).await;
    let (status, defaults) = c.call("GET", "/settings", Value::Null, None).await;
    assert_eq!(status, 200, "{defaults}");
    assert_eq!(defaults["revision"], 1);
    assert_eq!(defaults["settings"]["concurrency"], 3);
    assert_eq!(defaults["settings"]["readOnlyConcurrency"], 2);
    assert_eq!(defaults["settings"]["maxFixRounds"], 5);
    assert_eq!(defaults["settings"]["locale"], "vi");
    let mut cfg = defaults["settings"].clone();
    cfg["concurrency"] = json!(11);
    assert_eq!(
        c.call(
            "PATCH",
            "/settings",
            json!({"revision":1,"settings":cfg}),
            None
        )
        .await
        .0,
        422
    );
    cfg["concurrency"] = json!(1);
    cfg["runTimeoutSeconds"] = json!(10);
    assert_eq!(
        c.call(
            "PATCH",
            "/settings",
            json!({"revision":1,"settings":cfg}),
            None
        )
        .await
        .0,
        422
    );
    cfg["runTimeoutSeconds"] = json!(3600);
    cfg["theme"] = json!("light");
    let (status, edited) = c
        .call(
            "PATCH",
            "/settings",
            json!({"revision":1,"settings":cfg}),
            None,
        )
        .await;
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited["revision"], 2);
    assert_eq!(edited["settings"]["concurrency"], 1);
    assert_eq!(edited["settings"]["theme"], "light");
    assert_eq!(
        c.call(
            "PATCH",
            "/settings",
            json!({"revision":1,"settings":cfg}),
            None
        )
        .await
        .0,
        409
    );
    assert_eq!(db.events(0, 100).await.unwrap().items.len(), 1);
    drop(c);
    db.close().await;
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db).await;
    let (_, persisted) = c.call("GET", "/settings", Value::Null, None).await;
    assert_eq!(persisted["settings"], edited["settings"]);
    assert_eq!(persisted["revision"], 2);
}
#[tokio::test]
async fn provider_config_is_allowlisted_and_credential_write_only() {
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db.clone()).await;
    let input = json!({"name":"Fixture","kind":"openai","model":"gpt-5.2","endpoint":"https://api.openai.com/v1"});
    let (status, caps) = c
        .call("GET", "/settings/provider-capabilities", Value::Null, None)
        .await;
    assert_eq!(status, 200);
    assert_eq!(caps.as_array().unwrap().len(), 3);
    assert!(
        caps.as_array()
            .unwrap()
            .iter()
            .all(|v| v["executionAvailable"] == false
                && v["endpoint"].as_str().unwrap().starts_with("https://"))
    );
    let mut invalid_model = input.clone();
    invalid_model["model"] = json!("not-in-pinned-catalog");
    assert_eq!(
        c.call(
            "POST",
            "/settings/providers",
            invalid_model,
            Some("invalid-model")
        )
        .await
        .0,
        422
    );
    let mut invalid_header = input.clone();
    invalid_header["headers"] = json!({"Authorization":"secret"});
    assert_eq!(
        c.call(
            "POST",
            "/settings/providers",
            invalid_header,
            Some("invalid-header")
        )
        .await
        .0,
        422
    );
    let mut bad = input.clone();
    bad["endpoint"] = json!("https://evil.example/v1");
    assert_eq!(
        c.call("POST", "/settings/providers", bad, Some("bad"))
            .await
            .0,
        422
    );
    let (status, p) = c
        .call(
            "POST",
            "/settings/providers",
            input.clone(),
            Some("provider"),
        )
        .await;
    assert_eq!(status, 201, "{p}");
    assert_eq!(p["configured"], false);
    assert_eq!(p["executionAvailable"], false);
    assert_eq!(
        c.call("POST", "/settings/providers", input, Some("provider"))
            .await,
        (201, p.clone())
    );
    let path = format!("/settings/providers/{}", p["id"].as_str().unwrap());
    let secret = "synthetic-test-credential-DO-NOT-USE";
    for invalid in ["!command", "$ENV", "space key", ""] {
        assert_eq!(
            c.call(
                "POST",
                &format!("{path}/credential"),
                json!({"revision":1,"credential":invalid}),
                None
            )
            .await
            .0,
            422
        );
    }

    let (status, configured) = c
        .call(
            "POST",
            &format!("{path}/credential"),
            json!({"revision":1,"credential":secret}),
            None,
        )
        .await;
    assert_eq!(status, 200, "{configured}");
    assert_eq!(configured["configured"], true);
    assert_eq!(configured["revision"], 2);
    assert!(!configured.to_string().contains(secret));
    let (_, detail) = c.call("GET", &path, Value::Null, None).await;
    assert!(detail["configured"].as_bool().unwrap());
    assert!(!detail.to_string().contains(secret));
    assert_eq!(
        c.call("GET", &format!("{path}/credential"), Value::Null, None)
            .await
            .0,
        405
    );
    assert_eq!(
        c.call(
            "POST",
            &format!("{path}/credential"),
            json!({"revision":1,"credential":"stale"}),
            None
        )
        .await
        .0,
        409
    );
    let (status, rotated) = c
        .call(
            "POST",
            &format!("{path}/credential"),
            json!({"revision":2,"credential":"synthetic-rotated"}),
            None,
        )
        .await;
    assert_eq!(status, 200, "{rotated}");
    assert_eq!(rotated["revision"], 3);
    assert_eq!(
        std::fs::read_dir(dir.path().join("secrets"))
            .unwrap()
            .count(),
        1
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let entry = std::fs::read_dir(dir.path().join("secrets"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(
            entry.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(dir.path().join("secrets"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    assert!(
        !serde_json::to_string(&db.events(0, 100).await.unwrap())
            .unwrap()
            .contains(secret)
    );
    drop(c);
    db.close().await;
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db).await;
    let (_, detail) = c.call("GET", &path, Value::Null, None).await;
    assert_eq!(detail["configured"], true);
    let (status, removed) = c
        .call(
            "DELETE",
            &format!("{path}/credential"),
            json!({"revision":3}),
            None,
        )
        .await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["configured"], false);
    assert_eq!(
        std::fs::read_dir(dir.path().join("secrets"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        c.call(
            "POST",
            &format!("{path}/archive"),
            json!({"revision":4}),
            None
        )
        .await
        .0,
        204
    );
    assert_eq!(
        c.call(
            "POST",
            &format!("{path}/credential"),
            json!({"revision":5,"credential":secret}),
            None
        )
        .await
        .0,
        409
    );
}
#[test]
fn generated_credential_contract_is_write_only() {
    let doc = serde_json::to_value(atm_server::openapi()).unwrap();
    let route = &doc["paths"]["/api/v1/settings/providers/{id}/credential"];
    assert!(
        route.get("get").is_none() && route.get("post").is_some() && route.get("delete").is_some()
    );
    let schemas = &doc["components"]["schemas"];
    assert_eq!(
        schemas["CredentialInput"]["properties"]["credential"]["writeOnly"],
        true
    );
    assert!(
        schemas["Provider"]["properties"]
            .get("credential")
            .is_none()
    );
    assert!(
        schemas["Provider"]["properties"]
            .get("credentialRef")
            .is_none()
    );
}
