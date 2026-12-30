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
        Self::with_fixture(db, false).await
    }
    async fn with_fixture(db: Database, fixture: bool) -> Self {
        let (state, token) = AppState::new(db, "127.0.0.1:9913".parse().unwrap());
        let mut client = Self {
            app: router(state.with_dev_fake_goals(fixture)),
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
fn git_repo(dir: &std::path::Path) {
    use std::process::Command;
    std::fs::create_dir(dir).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    ] {
        let r = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    }
}
#[tokio::test]
async fn execution_read_routes_are_authenticated_and_snapshot_bound() {
    use atm_application::{
        catalog::{CreateProject, RepositoryInput},
        definitions::{AgentConfig, DEVELOPER_POLICY},
        goals::{ApproveGoal, EditGoal},
        settings::{ProviderInput, ProviderKind},
        tasks::{ExecutionSelection, Priority, StartMode, TaskCreate},
    };
    let temp = tempdir().unwrap();
    let data = DataDirectory::open(&temp.path().join("data")).unwrap();
    let db = Database::open(data.path()).await.unwrap();
    let p = db
        .create_project(
            CreateProject {
                name: "Acceptance".into(),
            },
            "project",
        )
        .await
        .unwrap();
    let repo_path = temp.path().join("repo");
    git_repo(&repo_path);
    let repo = db
        .create_repository(
            &p.id,
            RepositoryInput {
                name: "Repo".into(),
                path: repo_path.to_str().unwrap().into(),
                default_branch: "main".into(),
                checks: vec![],
            },
            "repo",
        )
        .await
        .unwrap();
    let provider = db
        .create_provider(
            ProviderInput {
                name: "Fixture".into(),
                kind: ProviderKind::Openai,
                endpoint: "https://api.openai.com/v1".into(),
                model: "gpt-5.2".into(),
            },
            "provider",
        )
        .await
        .unwrap();
    let agent = db
        .create_agent(
            AgentConfig {
                name: "Fixture".into(),
                provider_id: provider.id,
                model: "gpt-5.2".into(),
                system_prompt: "Fixture".into(),
                skill_version_ids: vec![],
                tool_policy_id: DEVELOPER_POLICY.into(),
                timeout_seconds: 600,
            },
            "agent",
        )
        .await
        .unwrap();
    let t = db
        .create_task(
            TaskCreate {
                title: "Acceptance".into(),
                instructions: "Confirm the exact candidate".into(),
                project_id: p.id,
                repository_ids: vec![repo.id],
                execution: ExecutionSelection::SingleAgent {
                    agent_version_id: agent.latest_version.id,
                },
                priority: Priority::Normal,
                start_mode: StartMode::Auto,
            },
            "task",
        )
        .await
        .unwrap();
    let j = db
        .start_goal_job(&t.id, 1, None, None, "job", true)
        .await
        .unwrap();
    for _ in 0..250 {
        if db.get_goal_job(&j.id).await.unwrap().status == "SUCCEEDED" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut goal = db.get_goal_version(&t.id, 1).await.unwrap().envelope.goal;
    goal.constraints = vec![];
    db.edit_goal(
        &t.id,
        EditGoal {
            revision: 3,
            base_version: 1,
            goal,
        },
        "edit",
    )
    .await
    .unwrap();
    let v = db.get_goal_version(&t.id, 2).await.unwrap();
    db.approve_goal(
        &t.id,
        ApproveGoal {
            revision: 4,
            version: 2,
            hash: v.hash,
        },
        "approve",
    )
    .await
    .unwrap();

    let client = Client::new(db.clone()).await;
    let history = format!("/tasks/{}/executions", t.id);
    let (status, queued) = client.call("GET", &history, Value::Null, None).await;
    assert_eq!(status, 200, "{queued}");
    assert_eq!(queued["items"], json!([]));
    assert_eq!(queued["latestGoalJob"]["id"], j.id);
    assert_eq!(queued["latestGoalJob"]["status"], "SUCCEEDED");
    assert!(queued["latestGoalJob"].get("requestJson").is_none());
    assert_eq!(queued["queue"]["enabled"], true);
    assert_eq!(queued["queue"]["position"], 1);
    assert_eq!(queued["queue"]["reason"], "WAITING_FOR_DISPATCH");

    let c = db
        .claim_next(chrono::Utc::now() + chrono::Duration::seconds(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.task_id, t.id);
    let history_result = client.call("GET", &history, Value::Null, None).await;
    assert_eq!(history_result.0, 200);
    let first = &history_result.1["items"][0];
    assert_eq!(first["id"], c.id);
    assert_eq!(first["goalHash"], c.goal_hash);
    assert_eq!(first["status"], "PREPARING");
    assert_eq!(first["repositoryLocksRetained"], true);
    assert_eq!(first["progressPercent"], 0);
    assert!(history_result.1["queue"].is_null());
    assert!(history_result.1["nextCursor"].is_null());
    assert_eq!(
        client
            .call("GET", &format!("{history}?after=1"), Value::Null, None)
            .await
            .1["items"],
        json!([])
    );
    assert_eq!(
        client
            .call("GET", &format!("{history}?limit=101"), Value::Null, None)
            .await
            .0,
        400
    );
    assert_eq!(
        client
            .call("GET", &format!("{history}?after=-1"), Value::Null, None)
            .await
            .0,
        400
    );

    let exec_path = format!("/executions/{}", c.id);
    let step_path = format!("{exec_path}/steps");
    let log_path = format!("{exec_path}/logs");
    let summary_path = format!("{exec_path}/summary");
    // All read routes share the session/same-origin guard.
    for path in [&history, &exec_path, &step_path, &log_path, &summary_path] {
        let unauthorized = client
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1{path}"))
                    .header("host", "127.0.0.1:9913")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), 401);
    }
    assert_eq!(
        client.call("GET", &exec_path, Value::Null, None).await.1["revision"],
        1
    );
    assert_eq!(
        client.call("GET", &step_path, Value::Null, None).await.1["items"],
        json!([])
    );

    // Real isolated workspace and persisted workflow steps; trusted predecessor
    // fixture only. No provider inference or arbitrary external command.
    assert_eq!(
        db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    db.initialize_workflow(&c.id, &c.claim_token).await.unwrap();
    use atm_infrastructure::workflow::StepAdvance;
    let StepAdvance::Started(agent) = db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("agent");
    };
    let step_before = client.call("GET", &step_path, Value::Null, None).await.1;
    assert_eq!(step_before["items"][0]["id"], agent.id);
    assert_eq!(step_before["items"][0]["status"], "RUNNING");
    assert_eq!(step_before["items"][1]["kind"], "verify_goal");
    sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
        .bind(&agent.id)
        .execute(db.pool())
        .await
        .unwrap();
    let StepAdvance::Started(verify) = db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify");
    };
    let progress = client.call("GET", &exec_path, Value::Null, None).await.1;
    assert_eq!(progress["progressPercent"], 50);
    let task = client
        .call("GET", &format!("/tasks/{}", t.id), Value::Null, None)
        .await
        .1;
    // CatalogDetail wraps the task under item; retain exact read contract assertion.
    let task = task["item"]
        .as_object()
        .unwrap_or_else(|| task.as_object().unwrap());
    assert_eq!(task["progressPercent"], 50);
    assert!(
        db.run_candidate_checks(&c.id, &c.claim_token, &verify.id, 30)
            .await
            .unwrap()
    );
    assert_eq!(
        db.publish_verified_candidate(&c.id, &c.claim_token, &verify.id)
            .await
            .unwrap(),
        atm_infrastructure::coordinator::ExecutionOutcome::AwaitingAcceptance
    );
    let summary = client.call("GET", &summary_path, Value::Null, None).await;
    assert_eq!(summary.0, 200, "{}", summary.1);
    assert_eq!(summary.1["execution"]["status"], "AWAITING_ACCEPTANCE");
    assert_eq!(summary.1["execution"]["goalVersion"], 2);
    assert_eq!(
        summary.1["repositories"][0]["baseCommit"],
        c.repositories[0].base_commit
    );
    assert_eq!(
        summary.1["repositories"][0]["provisioningStatus"],
        "CREATED"
    );
    assert_eq!(summary.1["goal"]["objective"], c.envelope.goal.objective);
    assert_eq!(summary.1["evidence"][0]["type"], "diff");
    let step_evidence = format!("/steps/{}/evidence", verify.id);
    let ev = client.call("GET", &step_evidence, Value::Null, None).await;
    assert_eq!(ev.0, 200);
    assert_eq!(ev.1["items"][0]["stepRunId"], verify.id);
    let evidence_path = format!("/evidence/{}", ev.1["items"][0]["id"].as_str().unwrap());
    let detail = client.call("GET", &evidence_path, Value::Null, None).await;
    assert_eq!(detail.0, 200);
    assert_eq!(detail.1, ev.1["items"][0]);
    assert_eq!(detail.1["goalHash"], c.goal_hash);
    assert_eq!(detail.1["sha256"].as_str().unwrap().len(), 64);
    assert!(detail.1.get("relativePath").is_none());
    assert!(detail.1.get("metadataJson").is_none());

    // Inject an untrusted payload into a committed lifecycle event. The read log
    // must include only normalized metadata, exclude raw output/token/path.
    let mut tx = db.begin().await.unwrap();
    let mut event = atm_application::NewEvent::new(
        "execution.step_finished",
        c.id.parse().unwrap(),
        json!({"stepRunId":verify.id,"stdout":"SYNTHETIC_SECRET_MARKER","filename":"/outside/private"}),
    );
    event.execution_id = Some(c.id.parse().unwrap());
    event.task_id = Some(t.id.parse().unwrap());
    Database::append_event(&mut tx, event).await.unwrap();
    tx.commit().await.unwrap();
    let mut cursor = 0;
    let mut saw_redacted = false;
    loop {
        let (status, page) = client
            .call(
                "GET",
                &format!("{log_path}?limit=2&after={cursor}"),
                Value::Null,
                None,
            )
            .await;
        assert_eq!(status, 200);
        assert!(!page.to_string().contains("SYNTHETIC_SECRET_MARKER"));
        assert!(!page.to_string().contains("/outside/private"));
        for item in page["items"].as_array().unwrap() {
            let seq = item["seq"].as_i64().unwrap();
            assert!(seq > cursor);
            cursor = seq;
            if item["type"] == "execution.step_finished" && item["stepRunId"] == verify.id {
                saw_redacted = true;
            }
            assert!(item.get("payload").is_none());
        }
        if page["nextCursor"].is_null() {
            break;
        }
        assert_eq!(page["nextCursor"], cursor);
    }
    assert!(saw_redacted);
    for path in [&step_evidence, &evidence_path] {
        let unauthorized = client
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1{path}"))
                    .header("host", "127.0.0.1:9913")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), 401);
    }
    let absent = atm_domain::Id::new().to_string();
    for path in [
        format!("/tasks/{absent}/executions"),
        format!("/executions/{absent}"),
        format!("/executions/{absent}/steps"),
        format!("/executions/{absent}/logs"),
        format!("/executions/{absent}/summary"),
        format!("/steps/{absent}/evidence"),
        format!("/evidence/{absent}"),
    ] {
        assert_eq!(
            client.call("GET", &path, Value::Null, None).await.0,
            404,
            "{path}"
        );
    }
    let (_, accept) = client
        .call(
            "GET",
            &format!("/tasks/{}/acceptance", t.id),
            Value::Null,
            None,
        )
        .await;
    let body = json!({"revision":accept["revision"],"executionId":accept["executionId"],"goalHash":accept["goalHash"],"candidateDigest":accept["candidateDigest"],"decision":"accept"});
    assert_eq!(
        client
            .call(
                "POST",
                &format!("/tasks/{}/acceptance", t.id),
                body,
                Some("accept")
            )
            .await
            .0,
        200
    );
    let final_view = client.call("GET", &exec_path, Value::Null, None).await.1;
    assert_eq!(final_view["progressPercent"], 100);
    assert_eq!(final_view["repositoryLocksRetained"], false);
    assert_eq!(final_view["stoppedConfirmed"], true);
}
