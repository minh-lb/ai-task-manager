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
    assert_eq!(db.integrity().await.unwrap(), "ok");
    drop(c);
    db.close().await;
    let db = Database::open(dir.path()).await.unwrap();
    let c = Client::new(db).await;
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
