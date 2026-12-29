use atm_infrastructure::{DataDirectory, Database};
use atm_server::{AppState, router};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::{Value, json};
use std::{path::Path, process::Command};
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
fn git(dir: &Path, args: &[&str]) {
    let result = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
fn fixture(dir: &Path) {
    std::fs::create_dir(dir).unwrap();
    git(dir, &["init", "-b", "main"]);
    std::fs::write(dir.join("file"), "committed").unwrap();
    git(dir, &["add", "file"]);
    git(
        dir,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "fixture",
        ],
    );
    std::fs::write(dir.join("file"), "dirty").unwrap();
}
#[tokio::test]
async fn projects_idempotency_revision_cursor_and_archive() {
    let temp = tempdir().unwrap();
    let dir = DataDirectory::open(&temp.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let client = Client::new(db.clone()).await;
    let no_auth = client
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/projects")
                .header("host", "127.0.0.1:9913")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_auth.status(), 401);
    let no_csrf = client
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/projects")
                .header("host", "127.0.0.1:9913")
                .header("origin", "http://127.0.0.1:9913")
                .header("cookie", &client.cookie)
                .header("content-type", "application/json")
                .header("idempotency-key", "denied")
                .body(Body::from(json!({"name":"Denied"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), 403);
    assert_eq!(
        client
            .call(
                "POST",
                "/projects",
                json!({"name":"Extra","unexpected":true}),
                Some("extra")
            )
            .await
            .0,
        422
    );
    assert_eq!(
        client
            .call("POST", "/projects", json!({"name":"No key"}), None)
            .await
            .0,
        422
    );
    let (status, p) = client
        .call(
            "POST",
            "/projects",
            json!({"name":" Web "}),
            Some("create-web"),
        )
        .await;
    assert_eq!(status, 201, "{p}");
    assert_eq!(p["name"], "Web");
    assert_eq!(p["revision"], 1);
    assert_eq!(
        client
            .call(
                "POST",
                "/projects",
                json!({"name":" Web "}),
                Some("create-web")
            )
            .await,
        (201, p.clone())
    );
    assert_eq!(
        client
            .call(
                "POST",
                "/projects",
                json!({"name":"different"}),
                Some("create-web")
            )
            .await
            .0,
        409
    );
    assert_eq!(
        client
            .call("POST", "/projects", json!({"name":" "}), Some("blank"))
            .await
            .0,
        422
    );
    assert_eq!(
        client
            .call("POST", "/projects", json!({"name":"Web"}), Some("dup"))
            .await
            .0,
        409
    );
    assert_eq!(
        client
            .call("POST", "/projects", json!({"name":"Other"}), Some("other"))
            .await
            .0,
        201
    );
    let path = format!("/projects/{}", p["id"].as_str().unwrap());
    assert_eq!(
        client
            .call("PATCH", &path, json!({"name":"Changed","revision":1}), None)
            .await
            .0,
        200
    );
    assert_eq!(
        client
            .call("PATCH", &path, json!({"name":"Stale","revision":1}), None)
            .await
            .0,
        409
    );
    let (status, page) = client
        .call("GET", "/projects?limit=1", Value::Null, None)
        .await;
    assert_eq!(status, 200);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let cursor = page["nextCursor"].as_str().unwrap();
    let (_, page2) = client
        .call(
            "GET",
            &format!("/projects?limit=1&cursor={cursor}"),
            Value::Null,
            None,
        )
        .await;
    assert_ne!(page["items"][0]["id"], page2["items"][0]["id"]);
    assert!(page2["nextCursor"].is_null());
    assert_eq!(
        client
            .call("GET", "/projects?cursor=bad", Value::Null, None)
            .await
            .0,
        400
    );
    assert_eq!(
        client
            .call(
                "POST",
                &format!("{path}/archive"),
                json!({"revision":2}),
                None
            )
            .await
            .0,
        204
    );
    let (_, active) = client.call("GET", "/projects", Value::Null, None).await;
    assert_eq!(active["items"].as_array().unwrap().len(), 1);
    let (_, archived) = client.call("GET", &path, Value::Null, None).await;
    assert!(archived["archivedAt"].is_string());
    assert_eq!(archived["eventCursor"], 4);
    // Two creates, one update, one archive; conflict/replay are not business writes.
    assert_eq!(db.events(0, 100).await.unwrap().items.len(), 4);
    drop(client);
    db.close().await;
    let reopened = Database::open(dir.path()).await.unwrap();
    let client = Client::new(reopened).await;
    assert_eq!(
        client
            .call(
                "POST",
                "/projects",
                json!({"name":" Web "}),
                Some("create-web")
            )
            .await,
        (201, p)
    );
}
#[tokio::test]
async fn real_git_registration_preserves_dirty_source_and_rejects_aliases() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("repo");
    fixture(&root);
    let dir = DataDirectory::open(&temp.path().join("data")).unwrap();
    let client = Client::new(Database::open(dir.path()).await.unwrap()).await;
    let (_, p) = client
        .call("POST", "/projects", json!({"name":"Multi"}), Some("p"))
        .await;
    let path = format!("/projects/{}/repositories", p["id"].as_str().unwrap());
    let body = json!({"name":"Frontend","path":root,"defaultBranch":"main","checks":[{"argv":["cargo","test"],"cwdRelative":".","timeoutSeconds":60,"expectedExitCode":0,"required":true}]});
    let (status, r) = client.call("POST", &path, body.clone(), Some("repo")).await;
    assert_eq!(status, 201, "{r}");
    assert_eq!(
        r["canonicalPath"],
        root.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(r["accessStatus"], "available");
    assert_eq!(r["checks"][0]["repositoryId"], r["id"]);
    assert_eq!(
        client.call("POST", &path, body.clone(), Some("repo")).await,
        (201, r.clone())
    );
    assert_eq!(
        client
            .call("POST", &path, body.clone(), Some("dup"))
            .await
            .0,
        409
    );
    #[cfg(unix)]
    {
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let mut b = body.clone();
        b["path"] = json!(alias);
        assert_eq!(client.call("POST", &path, b, Some("alias")).await.0, 409);
    }
    let mut invalid = body.clone();
    invalid["defaultBranch"] = json!("missing");
    assert_eq!(
        client.call("POST", &path, invalid, Some("missing")).await.0,
        422
    );
    let mut invalid = body.clone();
    invalid["path"] = json!(temp.path());
    assert_eq!(
        client.call("POST", &path, invalid, Some("non-git")).await.0,
        422
    );
    let mut invalid = body.clone();
    invalid["checks"][0]["cwdRelative"] = json!("../outside");
    assert_eq!(
        client
            .call("POST", &path, invalid, Some("bad-check"))
            .await
            .0,
        422
    );
    assert_eq!(std::fs::read_to_string(root.join("file")).unwrap(), "dirty");
    let rp = format!("/repositories/{}", r["id"].as_str().unwrap());
    let mut patch = body.clone();
    patch["revision"] = json!(1);
    patch["name"] = json!("Renamed");
    patch["checks"][0]["id"] = r["checks"][0]["id"].clone();
    let (status, updated) = client.call("PATCH", &rp, patch.clone(), None).await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["checks"][0]["id"], r["checks"][0]["id"]);
    assert_eq!(client.call("PATCH", &rp, patch, None).await.0, 409);
    // A missing git identity is observable without changing persisted configuration.
    let moved = temp.path().join("moved");
    std::fs::rename(&root, &moved).unwrap();
    let (_, missing) = client.call("GET", &rp, Value::Null, None).await;
    assert_eq!(missing["accessStatus"], "unavailable");
    std::fs::rename(&moved, &root).unwrap();

    assert_eq!(
        client
            .call(
                "POST",
                &format!("{rp}/archive"),
                json!({"revision":2}),
                None
            )
            .await
            .0,
        204
    );
    assert!(root.join("file").exists());
    let (_, list) = client.call("GET", &path, Value::Null, None).await;
    assert!(list["items"].as_array().unwrap().is_empty());
}
