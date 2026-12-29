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
async fn agent_and_workflow_versions_are_immutable_and_references_guarded() {
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db.clone()).await;
    let (status, policies) = c
        .call("GET", "/settings/tool-policies", Value::Null, None)
        .await;
    assert_eq!(status, 200, "{policies}");
    let policy = policies
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "Developer")
        .unwrap();
    assert_eq!(policy["policy"]["network"], false);
    let (status, templates) = c
        .call("GET", "/settings/agent-templates", Value::Null, None)
        .await;
    assert_eq!(status, 200);
    assert_eq!(templates.as_array().unwrap().len(), 3);
    let(status,p)=c.call("POST","/settings/providers",json!({"name":"Fixture","kind":"openai","model":"gpt-5.2","endpoint":"https://api.openai.com/v1"}),Some("p")).await;
    assert_eq!(status, 201);
    let cfg = json!({"name":"Developer","providerId":p["id"],"model":"gpt-5.2","systemPrompt":"Implement only approved scope.","skillVersionIds":[],"toolPolicyId":policy["id"],"timeoutSeconds":600});
    let (status, a) = c.call("POST", "/agents", cfg.clone(), Some("a")).await;
    assert_eq!(status, 201, "{a}");
    assert_eq!(a["latestVersion"]["version"], 1);
    assert_eq!(
        a["latestVersion"]["contentHash"].as_str().unwrap().len(),
        64
    );
    assert_eq!(
        c.call("POST", "/agents", cfg.clone(), Some("a")).await,
        (201, a.clone())
    );
    let mut invalid = cfg.clone();
    invalid["name"] = json!("Bad");
    invalid["model"] = json!("not-supported");
    assert_eq!(
        c.call("POST", "/agents", invalid, Some("bad-model"))
            .await
            .0,
        422
    );
    let path = format!("/agents/{}", a["id"].as_str().unwrap());
    let mut edited = cfg.clone();
    edited["systemPrompt"] = json!("Updated prompt.");
    let (status, b) = c
        .call("PATCH", &path, json!({"revision":1,"config":edited}), None)
        .await;
    assert_eq!(status, 200, "{b}");
    assert_eq!(b["latestVersion"]["version"], 2);
    assert_ne!(
        b["latestVersion"]["contentHash"],
        a["latestVersion"]["contentHash"]
    );
    assert_eq!(
        c.call("PATCH", &path, json!({"revision":1,"config":cfg}), None)
            .await
            .0,
        409
    );
    let (_, versions) = c
        .call("GET", &format!("{path}/versions"), Value::Null, None)
        .await;
    assert_eq!(versions["items"].as_array().unwrap().len(), 2);
    let first = versions["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["version"] == 1)
        .unwrap();
    assert_eq!(first, &a["latestVersion"]);
    let (_, page) = c
        .call(
            "GET",
            &format!("{path}/versions?limit=1"),
            Value::Null,
            None,
        )
        .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["nextCursor"], 2);
    let (_, page2) = c
        .call(
            "GET",
            &format!("{path}/versions?cursor=2&limit=1"),
            Value::Null,
            None,
        )
        .await;
    assert_eq!(page2["items"][0], a["latestVersion"]);
    assert!(page2["nextCursor"].is_null());

    let wf = json!({"name":"Implement","steps":[
        {"id":"dev","name":"Develop","kind":"agent","agentVersionId":a["latestVersion"]["id"],"dependsOn":[],"required":true,"timeoutSeconds":600,"onFail":"fail"},
        {"id":"verify","name":"Verify Goal","kind":"verify_goal","dependsOn":["dev"],"required":true,"timeoutSeconds":600,"onFail":"fail"}
    ],"retryPolicy":{"maxTransientRetries":3,"maxFixRounds":0},"manualAcceptance":false});
    let (status, w) = c.call("POST", "/workflows", wf.clone(), Some("w")).await;
    assert_eq!(status, 201, "{w}");
    let mut bad = wf.clone();
    bad["name"] = json!("Cycle");
    bad["steps"][0]["dependsOn"] = json!(["verify"]);
    assert_eq!(
        c.call("POST", "/workflows", bad, Some("cycle")).await.0,
        422
    );
    let mut bad = wf.clone();
    bad["name"] = json!("Unknown");
    bad["steps"][1]["dependsOn"] = json!(["not-found"]);
    assert_eq!(
        c.call("POST", "/workflows", bad, Some("missing")).await.0,
        422
    );
    let mut bad = wf.clone();
    bad["name"] = json!("Optional");
    bad["steps"][0]["required"] = json!(false);
    assert_eq!(
        c.call("POST", "/workflows", bad, Some("optional")).await.0,
        422
    );
    let mut bad = wf.clone();
    bad["name"] = json!("No verify");
    bad["steps"].as_array_mut().unwrap().pop();
    assert_eq!(
        c.call("POST", "/workflows", bad, Some("no-verify")).await.0,
        422
    );
    assert_eq!(
        c.call(
            "POST",
            &format!("{path}/archive"),
            json!({"revision":2}),
            None
        )
        .await
        .0,
        409
    );
    let wp = format!("/workflows/{}", w["id"].as_str().unwrap());
    let mut revised = wf.clone();
    revised["manualAcceptance"] = json!(true);
    let (status, w2) = c
        .call("PATCH", &wp, json!({"revision":1,"config":revised}), None)
        .await;
    assert_eq!(status, 200, "{w2}");
    assert_eq!(w2["latestVersion"]["version"], 2);
    assert_eq!(
        c.call(
            "POST",
            &format!("{wp}/archive"),
            json!({"revision":2}),
            None
        )
        .await
        .0,
        204
    );
    assert_eq!(
        c.call(
            "POST",
            &format!("{path}/archive"),
            json!({"revision":2}),
            None
        )
        .await
        .0,
        204
    );
    let mut bad = wf.clone();
    bad["name"] = json!("Archived agent");
    assert_eq!(
        c.call("POST", "/workflows", bad, Some("archived")).await.0,
        409
    );
    let (_, versions) = c
        .call("GET", &format!("{wp}/versions"), Value::Null, None)
        .await;
    assert_eq!(versions["items"].as_array().unwrap().len(), 2);
    assert_eq!(db.integrity().await.unwrap(), "ok");
}
