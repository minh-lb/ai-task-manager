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
async fn task_creation_is_atomic_scoped_idempotent_and_cannot_run() {
    use atm_application::{
        catalog::{CheckInput, CreateProject, RepositoryInput},
        definitions::{AgentConfig, DEVELOPER_POLICY},
        settings::{ProviderInput, ProviderKind},
    };
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db.clone()).await;
    let p = db
        .create_project(
            CreateProject {
                name: "Product".into(),
            },
            "p",
        )
        .await
        .unwrap();
    let q = db
        .create_project(
            CreateProject {
                name: "Other".into(),
            },
            "q",
        )
        .await
        .unwrap();
    let mut repos = Vec::new();
    for name in ["frontend", "backend", "docs", "foreign"] {
        let path = t.path().join(name);
        git_repo(&path);
        let project = if name == "foreign" { &q.id } else { &p.id };
        let r = db
            .create_repository(
                project,
                RepositoryInput {
                    name: name.into(),
                    path: path.to_str().unwrap().into(),
                    default_branch: "main".into(),
                    checks: if name == "docs" {
                        vec![CheckInput {
                            id: None,
                            argv: vec!["true".into()],
                            cwd_relative: ".".into(),
                            timeout_seconds: 10,
                            expected_exit_code: 0,
                            required: true,
                        }]
                    } else {
                        vec![]
                    },
                },
                name,
            )
            .await
            .unwrap();
        repos.push(r);
    }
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
    db.set_provider_credential(
        &provider.id,
        atm_application::settings::CredentialInput {
            revision: 1,
            credential: "synthetic-only-goal-credential".into(),
        },
    )
    .await
    .unwrap();
    let agent = db
        .create_agent(
            AgentConfig {
                name: "Developer".into(),
                provider_id: provider.id,
                model: "gpt-5.2".into(),
                system_prompt: "Implement approved Goal".into(),
                skill_version_ids: vec![],
                tool_policy_id: DEVELOPER_POLICY.into(),
                timeout_seconds: 600,
            },
            "agent",
        )
        .await
        .unwrap();
    let input = json!({"title":"  Ship feature  ","instructions":"  Edit frontend and backend.  ","projectId":p.id,"repositoryIds":[repos[0].id,repos[1].id],"execution":{"mode":"single_agent","agentVersionId":agent.latest_version.id}});
    let (status, task) = c.call("POST", "/tasks", input.clone(), Some("task")).await;
    assert_eq!(status, 201, "{task}");
    assert_eq!(task["title"], "Ship feature");
    assert_eq!(task["instructions"], "Edit frontend and backend.");
    assert_eq!(task["status"], "DRAFT");
    assert_eq!(task["priority"], "normal");
    assert_eq!(task["startMode"], "manual");
    assert_eq!(task["repositoryIds"].as_array().unwrap().len(), 2);
    assert!(
        task["repositoryIds"]
            .as_array()
            .unwrap()
            .contains(&json!(repos[0].id))
    );
    assert!(
        task["repositoryIds"]
            .as_array()
            .unwrap()
            .contains(&json!(repos[1].id))
    );
    assert!(
        !task["repositoryIds"]
            .as_array()
            .unwrap()
            .contains(&json!(repos[2].id))
    );
    assert!(task["effectiveGoal"].is_null());
    assert!(
        !task["allowedCommands"]
            .as_array()
            .unwrap()
            .contains(&json!("run"))
    );
    assert_eq!(
        c.call("POST", "/tasks", input.clone(), Some("task")).await,
        (201, task.clone())
    );
    let mut reversed = input.clone();
    reversed["repositoryIds"].as_array_mut().unwrap().reverse();
    assert_eq!(
        c.call("POST", "/tasks", reversed, Some("task")).await,
        (201, task.clone())
    );
    let mut changed = input.clone();
    changed["title"] = json!("Different");
    assert_eq!(c.call("POST", "/tasks", changed, Some("task")).await.0, 409);
    let mut bad = input.clone();
    bad["repositoryIds"] = json!([repos[3].id]);
    assert_eq!(c.call("POST", "/tasks", bad, Some("foreign")).await.0, 422);
    let mut bad = input.clone();
    bad["repositoryIds"] = json!([repos[0].id, repos[0].id]);
    assert_eq!(c.call("POST", "/tasks", bad, Some("dup")).await.0, 422);
    let mut bad = input.clone();
    bad["repositoryIds"] = json!([]);
    assert_eq!(c.call("POST", "/tasks", bad, Some("empty")).await.0, 422);
    let mut bad = input.clone();
    bad["status"] = json!("COMPLETED");
    assert_eq!(c.call("POST", "/tasks", bad, Some("forged")).await.0, 422);
    let mut bad = input.clone();
    bad["execution"]["workflowVersionId"] = json!(atm_domain::Id::new().to_string());
    assert_eq!(c.call("POST", "/tasks", bad, Some("mixed")).await.0, 422);
    // Material is resolved against committed trees and exact versioned configuration.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../outside", t.path().join("frontend/escape")).unwrap();
        let r = std::process::Command::new("git")
            .arg("-C")
            .arg(t.path().join("frontend"))
            .args(["add", "escape"])
            .output()
            .unwrap();
        assert!(r.status.success());
        let r = std::process::Command::new("git")
            .arg("-C")
            .arg(t.path().join("frontend"))
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "symlink fixture",
            ])
            .output()
            .unwrap();
        assert!(r.status.success());
    }
    let (_, material) = db
        .resolve_goal_material(task["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(material.repositories.len(), 2);
    assert!(
        material
            .repositories
            .iter()
            .all(|r| !r.base_commit.is_empty())
    );
    assert_eq!(material.execution.steps.len(), 2);
    assert_eq!(
        material.execution.steps.last().unwrap().kind,
        atm_application::definitions::StepKind::VerifyGoal
    );
    assert!(
        !serde_json::to_string(&material)
            .unwrap()
            .contains("synthetic-only-goal-credential")
    );
    use atm_application::goals::{Criterion, CriterionMethod, Goal, GoalScope};
    let g = Goal {
        objective: "Make approved change".into(),
        scope: material
            .repositories
            .iter()
            .map(|r| GoalScope {
                repository_id: r.repository_id.clone(),
                allowed_prefixes: vec![".".into()],
            })
            .collect(),
        acceptance_criteria: vec![Criterion {
            id: "manual".into(),
            description: "Review exact result".into(),
            expected: "Operator accepts".into(),
            method: CriterionMethod::Manual,
            required: true,
            check_ids: vec![],
        }],
        constraints: vec![],
        assumptions: vec![],
        questions: vec![],
    };
    let env = material.clone().envelope(g.clone()).unwrap();
    let hash = env.hash().unwrap();
    let mut reversed = g.clone();
    reversed.scope.reverse();
    assert_eq!(
        material.clone().envelope(reversed).unwrap().hash().unwrap(),
        hash
    );
    assert!(atm_infrastructure::goal_material::unchanged_git(&material).await);
    atm_infrastructure::goal_material::validate_committed_scope(&env)
        .await
        .unwrap();
    #[cfg(unix)]
    {
        let mut bad = g.clone();
        bad.scope
            .iter_mut()
            .find(|s| s.repository_id == repos[0].id)
            .unwrap()
            .allowed_prefixes = vec!["escape/file".into()];
        let bad = material.clone().envelope(bad).unwrap();
        assert!(
            atm_infrastructure::goal_material::validate_committed_scope(&bad)
                .await
                .is_err()
        );
    }
    let r = std::process::Command::new("git")
        .arg("-C")
        .arg(t.path().join("frontend"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "advance",
        ])
        .output()
        .unwrap();
    assert!(r.status.success());
    assert!(!atm_infrastructure::goal_material::unchanged_git(&material).await);
    let (_, fresh) = db
        .resolve_goal_material(task["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_ne!(fresh.envelope(g).unwrap().hash().unwrap(), hash);
    let path = format!("/tasks/{}", task["id"].as_str().unwrap());
    let (status, detail) = c.call("GET", &path, Value::Null, None).await;
    assert_eq!(status, 200);
    assert_eq!(detail["repositoryIds"], task["repositoryIds"]);
    for action in ["run", "retry"] {
        let (status, body) = c
            .call(
                "POST",
                &format!("{path}/{action}"),
                json!({"revision":1}),
                Some(action),
            )
            .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["error"]["code"], "GOAL_APPROVAL_REQUIRED");
    }
    let (_, list) = c
        .call(
            "GET",
            &format!("/tasks?projectId={}&status=DRAFT&q=Ship", p.id),
            Value::Null,
            None,
        )
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let (_, other) = c
        .call(
            "GET",
            &format!("/tasks?projectId={}", q.id),
            Value::Null,
            None,
        )
        .await;
    assert_eq!(other["items"].as_array().unwrap().len(), 0);
    let (status,w)=c.call("POST","/workflows",json!({"name":"Docs","steps":[
        {"id":"check-docs","name":"Check docs","kind":"check","checkIds":[repos[2].checks[0].id],"dependsOn":[],"required":true,"timeoutSeconds":10,"onFail":"fail"},
        {"id":"verify","name":"Verify Goal","kind":"verify_goal","dependsOn":["check-docs"],"required":true,"timeoutSeconds":10,"onFail":"fail"}],
        "retryPolicy":{"maxTransientRetries":0,"maxFixRounds":0},"manualAcceptance":true}),Some("workflow")).await;
    assert_eq!(status, 201, "{w}");
    let mut bad = input.clone();
    bad["execution"] = json!({"mode":"workflow","workflowVersionId":w["latestVersion"]["id"]});
    assert_eq!(
        c.call("POST", "/tasks", bad, Some("out-of-scope-check"))
            .await
            .0,
        422
    );
    std::fs::rename(t.path().join("docs"), t.path().join("moved-docs")).unwrap();
    let mut bad = input.clone();
    bad["repositoryIds"] = json!([repos[2].id]);
    assert_eq!(
        c.call("POST", "/tasks", bad, Some("missing-path")).await.0,
        422
    );
    let tasks: i64 = sqlx_count(&db, "SELECT count(*) FROM tasks").await;
    assert_eq!(tasks, 1);
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM task_repositories").await,
        2
    );
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries").await,
        0
    );
    assert_eq!(sqlx_count(&db, "SELECT count(*) FROM executions").await, 0);
    let mut auto = input.clone();
    auto["title"] = json!("Auto intent");
    auto["startMode"] = json!("auto");
    let (status, auto) = c.call("POST", "/tasks", auto, Some("auto")).await;
    assert_eq!(status, 201, "{auto}");
    assert_eq!(auto["status"], "DRAFT");
    assert_eq!(auto["startMode"], "auto");
    assert!(auto["effectiveGoal"].is_null());
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries").await,
        0
    );
    let generate_path = format!("{path}/goal/generate");
    assert_eq!(
        c.call(
            "POST",
            &generate_path,
            json!({"revision":1}),
            Some("unavailable")
        )
        .await
        .0,
        503
    );
    let fixture = Client::with_fixture(db.clone(), true).await;
    let (status, job) = fixture
        .call(
            "POST",
            &generate_path,
            json!({"revision":1}),
            Some("proposal"),
        )
        .await;
    assert_eq!(status, 202, "{job}");
    let job_path = format!("/jobs/{}", job["id"].as_str().unwrap());
    let mut terminal = Value::Null;
    for _ in 0..200 {
        terminal = fixture.call("GET", &job_path, Value::Null, None).await.1;
        if terminal["status"] == "SUCCEEDED" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(terminal["status"], "SUCCEEDED", "{terminal}");
    assert_eq!(
        fixture
            .call(
                "POST",
                &generate_path,
                json!({"revision":1}),
                Some("proposal")
            )
            .await,
        (202, job)
    );
    let (_, version) = fixture
        .call("GET", &format!("{path}/goals/1"), Value::Null, None)
        .await;
    assert_eq!(version["source"], "development_fixture");
    assert_eq!(version["current"], true);
    assert_eq!(version["approved"], false);
    assert!(sqlx::query("INSERT INTO goal_approvals(task_id,goal_id,content_hash,actor,approved_at) VALUES(?,?,?,'operator','2026-01-01')")
        .bind(task["id"].as_str().unwrap()).bind(version["id"].as_str().unwrap()).bind(version["hash"].as_str().unwrap()).execute(db.pool()).await.is_err());

    assert_eq!(
        fixture
            .call(
                "POST",
                &format!("{path}/goals/approve"),
                json!({"revision":3,"version":1,"hash":version["hash"]}),
                Some("fixture-approval")
            )
            .await
            .0,
        503
    );
    let mut manual = version["envelope"]["goal"].clone();
    manual["questions"] = json!(["Unresolved?"]);
    let revise = format!("{path}/goals/revise");
    let (status, draft) = fixture
        .call(
            "POST",
            &revise,
            json!({"revision":3,"baseVersion":1,"goal":manual}),
            Some("revise"),
        )
        .await;
    assert_eq!(status, 200, "{draft}");
    let (_, v2) = fixture
        .call("GET", &format!("{path}/goals/2"), Value::Null, None)
        .await;
    assert_eq!(v2["source"], "manual");
    let conflict = fixture
        .call(
            "POST",
            &revise,
            json!({"revision":4,"baseVersion":2,"feedback":"different command shape"}),
            Some("revise"),
        )
        .await;
    assert_eq!(conflict.0, 409);
    assert_eq!(conflict.1["error"]["code"], "IDEMPOTENCY_CONFLICT");

    let approve = format!("{path}/goals/approve");
    assert_eq!(
        fixture
            .call(
                "POST",
                &approve,
                json!({"revision":4,"version":2,"hash":v2["hash"]}),
                Some("questions")
            )
            .await
            .0,
        422
    );
    manual["questions"] = json!([]);
    let (status, draft) = fixture
        .call(
            "POST",
            &revise,
            json!({"revision":4,"baseVersion":2,"goal":manual}),
            Some("revise-clear"),
        )
        .await;
    assert_eq!(status, 200, "{draft}");
    let (_, v3) = fixture
        .call("GET", &format!("{path}/goals/3"), Value::Null, None)
        .await;
    let body = json!({"revision":5,"version":3,"hash":v3["hash"]});
    let (first, second) = tokio::join!(
        fixture.call("POST", &approve, body.clone(), Some("approved")),
        fixture.call("POST", &approve, body.clone(), Some("approved"))
    );
    let (status, approved) = first;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(second, (200, approved.clone()));
    assert_eq!(approved["status"], "QUEUED");
    assert_eq!(
        fixture
            .call("POST", &approve, body, Some("other-key"))
            .await
            .0,
        409
    );
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM goal_approvals").await,
        1
    );
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries WHERE enabled=0").await,
        1
    );
    let run = format!("{path}/run");
    let stop = format!("{path}/stop");
    let retry = format!("{path}/retry");
    let (status, running_intent) = fixture
        .call("POST", &run, json!({"revision":6}), Some("enable"))
        .await;
    assert_eq!(status, 200, "{running_intent}");
    assert_eq!(running_intent["status"], "QUEUED");
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries WHERE enabled=1").await,
        1
    );
    let (status, stopped) = fixture
        .call("POST", &stop, json!({"revision":7}), Some("stop"))
        .await;
    assert_eq!(status, 202, "{stopped}");
    assert_eq!(stopped["status"], "STOPPED");
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries").await,
        0
    );
    let (status, requeued) = fixture
        .call(
            "POST",
            &retry,
            json!({"revision":8}),
            Some("retry-approved"),
        )
        .await;
    assert_eq!(status, 200, "{requeued}");
    assert_eq!(requeued["status"], "QUEUED");
    // Branch drift cannot be silently accepted by Run, Retry or approval.
    let r = std::process::Command::new("git")
        .arg("-C")
        .arg(t.path().join("frontend"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "second advance",
        ])
        .output()
        .unwrap();
    assert!(r.status.success());
    let (status, error) = fixture
        .call("POST", &run, json!({"revision":9}), Some("drift"))
        .await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(error["error"]["code"], "MATERIAL_CHANGED");
    let scope = format!("{path}/scope-revision");
    let (status,updated)=fixture.call("POST",&scope,json!({"revision":9,"repositoryIds":[repos[1].id],"instructions":"New scope","execution":input["execution"],"feedback":"Only backend"}),Some("scope")).await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["status"], "DRAFT");
    assert!(updated["currentGoal"].is_null() && updated["effectiveGoal"].is_null());
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries").await,
        0
    );
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM goal_approvals").await,
        1
    );
    assert_eq!(sqlx_count(&db, "SELECT count(*) FROM executions").await, 0);
    let (_, history) = fixture
        .call("GET", &format!("{path}/goals?limit=2"), Value::Null, None)
        .await;
    assert_eq!(history["items"].as_array().unwrap().len(), 2);
    assert_eq!(history["items"][0]["approved"], true);
    assert_eq!(history["items"][0]["current"], false);
    assert_eq!(history["nextCursor"], 2);
    assert_eq!(
        fixture
            .call("GET", &format!("{path}/goals?before=2"), Value::Null, None)
            .await
            .1["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Simulate a persisted read-only job at process exit; startup must not resume it.
    let auto_id = auto["id"].as_str().unwrap();
    let abandoned = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO jobs(id,task_id,kind,status,request_json,created_at,updated_at) VALUES(?,?,'goal_generate','RUNNING','{}','2026-01-01','2026-01-01')")
        .bind(&abandoned).bind(auto_id).execute(db.pool()).await.unwrap();
    sqlx::query("UPDATE tasks SET status='GENERATING_GOAL',revision=revision+1 WHERE id=?")
        .bind(auto_id)
        .execute(db.pool())
        .await
        .unwrap();
    drop(fixture);
    let cancelled = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO jobs(id,task_id,kind,status,request_json,created_at,updated_at) VALUES(?,?,'goal_generate','QUEUED','{}','2026-01-01','2026-01-01')")
        .bind(&cancelled).bind(task["id"].as_str().unwrap()).execute(db.pool()).await.unwrap();
    sqlx::query("UPDATE tasks SET status='GENERATING_GOAL',revision=revision+1 WHERE id=?")
        .bind(task["id"].as_str().unwrap())
        .execute(db.pool())
        .await
        .unwrap();
    let (status, cancelled_task) = c
        .call(
            "POST",
            &stop,
            json!({"revision":11}),
            Some("cancel-proposal"),
        )
        .await;
    assert_eq!(status, 202, "{cancelled_task}");
    assert_eq!(cancelled_task["status"], "DRAFT");
    assert_eq!(
        c.call("GET", &format!("/jobs/{cancelled}"), Value::Null, None)
            .await
            .1["status"],
        "CANCELLED"
    );
    assert_eq!(db.integrity().await.unwrap(), "ok");
    drop(c);
    db.close().await;
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db.clone()).await;
    assert_eq!(
        c.call("GET", &format!("/jobs/{abandoned}"), Value::Null, None)
            .await
            .1["status"],
        "INTERRUPTED"
    );
    assert_eq!(
        db.get_task(auto_id).await.unwrap().item.status,
        atm_application::tasks::TaskStatus::Draft
    );
    let fixture = Client::with_fixture(db.clone(), true).await;
    let auto_path = format!("/tasks/{auto_id}");
    let (status, new_job) = fixture
        .call(
            "POST",
            &format!("{auto_path}/goal/generate"),
            json!({"revision":3}),
            Some("new-after-restart"),
        )
        .await;
    assert_eq!(status, 202, "{new_job}");
    let new_jid = new_job["id"].as_str().unwrap();
    for _ in 0..200 {
        let job = fixture
            .call("GET", &format!("/jobs/{new_jid}"), Value::Null, None)
            .await
            .1;
        if job["status"] == "SUCCEEDED" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (_, draft) = fixture
        .call("GET", &format!("{auto_path}/goals/1"), Value::Null, None)
        .await;
    assert_eq!(draft["source"], "development_fixture");
    let (status, manual_draft) = fixture
        .call(
            "POST",
            &format!("{auto_path}/goals/revise"),
            json!({"revision":5,"baseVersion":1,"goal":draft["envelope"]["goal"]}),
            Some("auto-manual"),
        )
        .await;
    assert_eq!(status, 200, "{manual_draft}");
    let (_, draft) = fixture
        .call("GET", &format!("{auto_path}/goals/2"), Value::Null, None)
        .await;
    let approve_path = format!("{auto_path}/goals/approve");
    let wrong = fixture
        .call(
            "POST",
            &approve_path,
            json!({"revision":6,"version":2,"hash":"a".repeat(64)}),
            Some("wrong-hash"),
        )
        .await;
    assert_eq!(wrong.0, 409);
    assert_eq!(wrong.1["error"]["code"], "GOAL_STALE");
    let r = std::process::Command::new("git")
        .arg("-C")
        .arg(t.path().join("frontend"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "third advance",
        ])
        .output()
        .unwrap();
    assert!(r.status.success());
    let drift = fixture
        .call(
            "POST",
            &approve_path,
            json!({"revision":6,"version":2,"hash":draft["hash"]}),
            Some("stale-hash"),
        )
        .await;
    assert_eq!(drift.0, 409);
    assert_eq!(drift.1["error"]["code"], "MATERIAL_CHANGED");
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries").await,
        0
    );
    let (status, refreshed) = fixture
        .call(
            "POST",
            &format!("{auto_path}/goals/revise"),
            json!({"revision":6,"baseVersion":2,"goal":draft["envelope"]["goal"]}),
            Some("fresh-auto"),
        )
        .await;
    assert_eq!(status, 200, "{refreshed}");
    let (_, draft) = fixture
        .call("GET", &format!("{auto_path}/goals/3"), Value::Null, None)
        .await;
    let (status, auto_approved) = fixture
        .call(
            "POST",
            &approve_path,
            json!({"revision":7,"version":3,"hash":draft["hash"]}),
            Some("auto-approved"),
        )
        .await;
    assert_eq!(status, 200, "{auto_approved}");
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM queue_entries WHERE enabled=1").await,
        1
    );
    assert_eq!(sqlx_count(&db, "SELECT count(*) FROM executions").await, 0);
    assert_eq!(
        c.call("POST", "/tasks", input, Some("task")).await,
        (201, task)
    );
}
async fn sqlx_count(db: &Database, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}
#[test]
fn generated_task_selection_matches_camel_case_wire_contract() {
    let d = serde_json::to_value(atm_server::openapi()).unwrap();
    let variants = d["components"]["schemas"]["ExecutionSelection"]["oneOf"]
        .as_array()
        .unwrap();
    assert!(
        variants
            .iter()
            .any(|v| v["properties"].get("agentVersionId").is_some())
    );
    assert!(
        variants
            .iter()
            .any(|v| v["properties"].get("workflowVersionId").is_some())
    );
    assert!(
        variants
            .iter()
            .all(|v| v["properties"].get("agent_version_id").is_none()
                && v["properties"].get("workflow_version_id").is_none())
    );
}

#[tokio::test]
async fn chat_http_is_authenticated_scoped_and_readonly() {
    use atm_application::{
        catalog::{CreateProject, RepositoryInput},
        chat::ChatSend,
        definitions::{AgentConfig, DEVELOPER_POLICY},
        settings::{ProviderInput, ProviderKind},
    };
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let project = db
        .create_project(
            CreateProject {
                name: "Chat fixture".into(),
            },
            "cp",
        )
        .await
        .unwrap();
    let source = t.path().join("repo");
    git_repo(&source);
    let repo = db
        .create_repository(
            &project.id,
            RepositoryInput {
                name: "Repo".into(),
                path: source.to_str().unwrap().into(),
                default_branch: "main".into(),
                checks: vec![],
            },
            "cr",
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
            "cpv",
        )
        .await
        .unwrap();
    let agent = db
        .create_agent(
            AgentConfig {
                name: "Developer".into(),
                provider_id: provider.id,
                model: "gpt-5.2".into(),
                system_prompt: "fixture".into(),
                skill_version_ids: vec![],
                tool_policy_id: DEVELOPER_POLICY.into(),
                timeout_seconds: 60,
            },
            "ca",
        )
        .await
        .unwrap()
        .latest_version;
    let c = Client::new(db.clone()).await;
    let unauth = c
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/chat/sessions")
                .header("host", "127.0.0.1:9913")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);
    let body = json!({"projectId":project.id,"repositoryIds":[repo.id],"agentVersionId":agent.id});
    let bad = c
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat/sessions")
                .header("host", "127.0.0.1:9913")
                .header("origin", "http://127.0.0.1:9913")
                .header("cookie", &c.cookie)
                .header("content-type", "application/json")
                .header("idempotency-key", "bad")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), 403);
    let (status, session) = c
        .call("POST", "/chat/sessions", body.clone(), Some("chat-http"))
        .await;
    assert_eq!(status, 201, "{session}");
    let id = session["id"].as_str().unwrap();
    let (status, replay) = c
        .call("POST", "/chat/sessions", body, Some("chat-http"))
        .await;
    assert_eq!(status, 201);
    assert_eq!(replay["id"], id);
    let (status, _) = c
        .call(
            "POST",
            &format!("/chat/sessions/{id}/messages"),
            json!({"text":"read"}),
            Some("no-runtime"),
        )
        .await;
    assert_eq!(status, 503);
    let (status, empty) = c
        .call(
            "GET",
            &format!("/chat/sessions/{id}/messages"),
            Value::Null,
            None,
        )
        .await;
    assert_eq!(status, 200);
    assert!(empty["items"].as_array().unwrap().is_empty());
    // Explicit test fixture is only invoked through the trusted DB test path,
    // never the production chat HTTP endpoint.
    let job = db
        .start_chat_job(
            id,
            ChatSend {
                text: "inspect".into(),
            },
            "chat-fixture",
            true,
        )
        .await
        .unwrap();
    for _ in 0..200 {
        if db.get_chat_job(&job.id).await.unwrap().status == "SUCCEEDED" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (status, detail) = c
        .call("GET", &format!("/jobs/{}", job.id), Value::Null, None)
        .await;
    assert_eq!(status, 200);
    assert_eq!(detail["chatSessionId"], id);
    assert_eq!(detail["status"], "SUCCEEDED");
    assert!(detail.get("taskId").is_none());
    let (status, history) = c
        .call(
            "GET",
            &format!("/chat/sessions/{id}/messages"),
            Value::Null,
            None,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(history["items"].as_array().unwrap().len(), 2);
    assert_eq!(sqlx_count(&db, "SELECT count(*) FROM tasks").await, 0);
}

#[tokio::test]
async fn candidate_acceptance_http_requires_operator_and_exact_frozen_digest() {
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
    let c = db
        .claim_next(chrono::Utc::now() + chrono::Duration::seconds(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    db.initialize_workflow(&c.id, &c.claim_token).await.unwrap();
    use atm_infrastructure::workflow::StepAdvance;
    let StepAdvance::Started(agent) = db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("agent")
    };
    // Trusted predecessor fixture only; no fake provider inference.
    sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
        .bind(&agent.id)
        .execute(db.pool())
        .await
        .unwrap();
    let StepAdvance::Started(verify) = db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify")
    };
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
    let client = Client::new(db.clone()).await;
    let path = format!("/tasks/{}/acceptance", t.id);
    let uri = format!("/api/v1{path}");
    let unauthorized = client
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&uri)
                .header("host", "127.0.0.1:9913")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), 401);
    let (status, d) = client.call("GET", &path, Value::Null, None).await;
    assert_eq!(status, 200, "{d}");
    assert_eq!(d["pendingCriteria"][0]["id"], "manual");
    let artifact = d["evidence"][0]["artifactId"].as_str().unwrap();
    let download = client
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/artifacts/{artifact}"))
                .header("host", "127.0.0.1:9913")
                .header("cookie", &client.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(download.status(), 200);
    assert!(
        download.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    let bytes = to_bytes(download.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(
        atm_application::definitions::text_hash(&bytes),
        d["evidence"][0]["sha256"].as_str().unwrap()
    );

    let body = json!({"revision":d["revision"],"executionId":d["executionId"],"goalHash":d["goalHash"],"candidateDigest":d["candidateDigest"],"decision":"accept"});
    let missing_csrf = client
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(&uri)
                .header("host", "127.0.0.1:9913")
                .header("origin", "http://127.0.0.1:9913")
                .header("cookie", &client.cookie)
                .header("content-type", "application/json")
                .header("idempotency-key", "no-csrf")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_csrf.status(), 403);
    let mut wrong = body.clone();
    wrong["candidateDigest"] = json!("a".repeat(64));
    assert_eq!(
        client
            .call("POST", &path, wrong, Some("wrong-digest"))
            .await
            .0,
        409
    );
    let (status, done) = client
        .call("POST", &path, body.clone(), Some("accept"))
        .await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["status"], "COMPLETED");
    assert_eq!(
        client.call("POST", &path, body, Some("accept")).await,
        (200, done)
    );
    assert_eq!(
        sqlx_count(&db, "SELECT count(*) FROM manual_acceptances").await,
        1
    );
    assert_eq!(sqlx_count(&db, "SELECT count(*) FROM repo_locks").await, 0);
    let execution_revision: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
        .bind(&c.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let cleanup_path = format!("/executions/{}/cleanup", c.id);
    let cleanup_body = json!({"revision":execution_revision,"confirmDirty":false});
    for (cookie, expected) in [(None, 401), (Some(client.cookie.as_str()), 403)] {
        let mut request = Request::builder()
            .method("POST")
            .uri(format!("/api/v1{cleanup_path}"))
            .header("host", "127.0.0.1:9913")
            .header("origin", "http://127.0.0.1:9913")
            .header("content-type", "application/json")
            .header("idempotency-key", "cleanup-unauthorized");
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        let result = client
            .app
            .clone()
            .oneshot(request.body(Body::from(cleanup_body.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(result.status(), expected);
    }
    assert!(c.repositories[0].workspace_path.exists());
    let (status, cleaned) = client
        .call(
            "POST",
            &cleanup_path,
            cleanup_body.clone(),
            Some("cleanup-authorized"),
        )
        .await;
    assert_eq!(status, 200, "{cleaned}");
    assert_eq!(cleaned["cleaned"], true);
    assert_eq!(
        client
            .call(
                "POST",
                &cleanup_path,
                cleanup_body,
                Some("cleanup-authorized")
            )
            .await,
        (200, cleaned)
    );
    assert!(!c.repositories[0].workspace_path.exists());
    assert!(repo_path.exists());
    assert_eq!(
        db.acceptance_artifact(artifact).await.unwrap(),
        bytes.as_ref()
    );
}
