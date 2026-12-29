//! T-15/T-14: actual SQLite, registered real Git fixtures, no runtime process.
use atm_application::{
    catalog::{CreateProject, RepositoryInput},
    definitions::{AgentConfig, DEVELOPER_POLICY},
    goals::{ApproveGoal, EditGoal},
    settings::{PatchGeneral, ProviderInput, ProviderKind},
    tasks::{ExecutionSelection, Priority, StartMode, Task, TaskCreate},
};
use atm_infrastructure::{DataDirectory, Database};
use chrono::{Duration, Utc};
use std::{path::Path, process::Command};
use tempfile::TempDir;

fn git(path: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
fn commit(path: &Path, message: &str) {
    git(
        path,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            message,
        ],
    );
}
struct Fixture {
    temp: TempDir,
    dir: DataDirectory,
    db: Database,
    project: String,
    other: String,
    agent: String,
    repos: Vec<String>,
    alias: String,
}
impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = DataDirectory::open(&temp.path().join("data")).unwrap();
        let db = Database::open(dir.path()).await.unwrap();
        let project = db
            .create_project(
                CreateProject {
                    name: "Main".into(),
                },
                "p",
            )
            .await
            .unwrap()
            .id;
        let other = db
            .create_project(
                CreateProject {
                    name: "Other".into(),
                },
                "p2",
            )
            .await
            .unwrap()
            .id;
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
                    name: "Developer".into(),
                    provider_id: provider.id,
                    model: "gpt-5.2".into(),
                    system_prompt: "Implement approved changes".into(),
                    skill_version_ids: vec![],
                    tool_policy_id: DEVELOPER_POLICY.into(),
                    timeout_seconds: 600,
                },
                "agent",
            )
            .await
            .unwrap()
            .latest_version
            .id;
        let mut repos = vec![];
        for i in 0..4 {
            let p = temp.path().join(format!("repo{i}"));
            std::fs::create_dir(&p).unwrap();
            git(&p, &["init", "-b", "main"]);
            commit(&p, "base");
            let r = db
                .create_repository(
                    &project,
                    RepositoryInput {
                        name: format!("Repo {i}"),
                        path: p.to_str().unwrap().into(),
                        default_branch: "main".into(),
                        checks: vec![],
                    },
                    &format!("repo{i}"),
                )
                .await
                .unwrap();
            repos.push(r.id);
        }
        let alias = db
            .create_repository(
                &other,
                RepositoryInput {
                    name: "Physical alias".into(),
                    path: temp.path().join("repo0").to_str().unwrap().into(),
                    default_branch: "main".into(),
                    checks: vec![],
                },
                "alias",
            )
            .await
            .unwrap()
            .id;
        Self {
            temp,
            dir,
            db,
            project,
            other,
            agent,
            repos,
            alias,
        }
    }
    async fn task(
        &self,
        title: &str,
        project: &str,
        repos: Vec<String>,
        priority: Priority,
        start_mode: StartMode,
    ) -> Task {
        let t = self
            .db
            .create_task(
                TaskCreate {
                    title: title.into(),
                    instructions: "Implement a small change".into(),
                    project_id: project.into(),
                    repository_ids: repos,
                    execution: ExecutionSelection::SingleAgent {
                        agent_version_id: self.agent.clone(),
                    },
                    priority,
                    start_mode,
                },
                title,
            )
            .await
            .unwrap();
        let job = self
            .db
            .start_goal_job(&t.id, 1, None, None, title, true)
            .await
            .unwrap();
        for _ in 0..250 {
            let j = self.db.get_goal_job(&job.id).await.unwrap();
            if j.status == "SUCCEEDED" {
                break;
            }
            assert!(matches!(j.status.as_str(), "QUEUED" | "RUNNING"), "{j:?}");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let g = self.db.get_goal_version(&t.id, 1).await.unwrap();
        let mut goal = g.envelope.goal;
        goal.constraints = vec![];
        self.db
            .edit_goal(
                &t.id,
                EditGoal {
                    revision: 3,
                    base_version: 1,
                    goal,
                },
                title,
            )
            .await
            .unwrap();
        let v = self.db.get_goal_version(&t.id, 2).await.unwrap();
        self.db
            .approve_goal(
                &t.id,
                ApproveGoal {
                    revision: 4,
                    version: 2,
                    hash: v.hash,
                },
                title,
            )
            .await
            .unwrap()
    }
    async fn cap(&self, n: i64) {
        let mut general = self.db.general_settings().await.unwrap();
        general.settings.concurrency = n;
        self.db
            .patch_general_settings(PatchGeneral {
                revision: general.revision,
                settings: general.settings,
            })
            .await
            .unwrap();
    }
}
async fn count(db: &Database, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}
#[tokio::test]
async fn priority_aging_manual_disabled_and_atomic_physical_locking() {
    let f = Fixture::new().await;
    let a = f
        .task(
            "old low",
            &f.project,
            vec![f.repos[0].clone(), f.repos[1].clone()],
            Priority::Low,
            StartMode::Auto,
        )
        .await;
    let b = f
        .task(
            "alias",
            &f.other,
            vec![f.alias.clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let c = f
        .task(
            "unrelated",
            &f.project,
            vec![f.repos[2].clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let manual = f
        .task(
            "manual",
            &f.project,
            vec![f.repos[3].clone()],
            Priority::High,
            StartMode::Manual,
        )
        .await;
    let now = Utc::now() + Duration::seconds(1);
    sqlx::query("UPDATE queue_entries SET enqueued_at=? WHERE task_id=?")
        .bind((now - Duration::minutes(61)).to_rfc3339())
        .bind(&a.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    f.cap(2).await;
    let first = f.db.claim_next(now).await.unwrap().unwrap();
    assert_eq!(first.task_id, a.id);
    assert_eq!(first.repositories.len(), 2);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    let second = f.db.claim_next(now).await.unwrap().unwrap();
    assert_eq!(second.task_id, c.id);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 3);
    assert!(f.db.claim_next(now).await.unwrap().is_none());
    assert_eq!(
        f.db.get_task(&b.id).await.unwrap().item.status.as_str(),
        "QUEUED"
    );
    assert_eq!(
        f.db.get_task(&manual.id)
            .await
            .unwrap()
            .item
            .status
            .as_str(),
        "QUEUED"
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='PREPARING'"
        )
        .await,
        2
    );
    assert!(
        first
            .repositories
            .iter()
            .all(|r| !r.workspace_path.exists())
    );
    // No process, no filesystem provisioning, no source modification by a claim.
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM execution_repositories WHERE provisioning_status='PENDING'"
        )
        .await,
        3
    );
    assert!(
        !f.db
            .heartbeat_claim(&first.id, "bad-token", now)
            .await
            .unwrap()
    );
    assert!(
        f.db.heartbeat_claim(&first.id, &first.claim_token, now)
            .await
            .unwrap()
    );
    assert_eq!(f.db.integrity().await.unwrap(), "ok");
}
#[tokio::test]
async fn competing_claims_capacity_reduction_and_restart_retain_uncertain_locks() {
    let f = Fixture::new().await;
    let a = f
        .task(
            "one",
            &f.project,
            vec![f.repos[0].clone(), f.repos[1].clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let b = f
        .task(
            "two",
            &f.project,
            vec![f.repos[1].clone(), f.repos[2].clone()],
            Priority::Normal,
            StartMode::Auto,
        )
        .await;
    let c = f
        .task(
            "three",
            &f.project,
            vec![f.repos[3].clone()],
            Priority::Low,
            StartMode::Auto,
        )
        .await;
    f.cap(1).await;
    let now = Utc::now() + Duration::seconds(1);
    let (x, y) = tokio::join!(f.db.claim_next(now), f.db.claim_next(now));
    let winners = [x.unwrap(), y.unwrap()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(winners.len(), 1);
    assert_eq!(winners[0].task_id, a.id);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    f.cap(2).await;
    let other = f.db.claim_next(now).await.unwrap().unwrap();
    assert_eq!(other.task_id, c.id);
    f.cap(1).await;
    assert!(f.db.claim_next(now).await.unwrap().is_none());
    f.db.close().await;
    let db = Database::open(f.dir.path()).await.unwrap();
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM executions WHERE status='INTERRUPTED' AND stopped_confirmed=0"
        )
        .await,
        2
    );
    assert_eq!(count(&db, "SELECT count(*) FROM repo_locks").await, 3);
    assert_eq!(
        db.get_task(&a.id).await.unwrap().item.status.as_str(),
        "INTERRUPTED"
    );
    assert_eq!(
        db.get_task(&b.id).await.unwrap().item.status.as_str(),
        "QUEUED"
    );
    assert!(
        !db.heartbeat_claim(&winners[0].id, &winners[0].claim_token, now)
            .await
            .unwrap()
    );
    assert!(db.claim_next(now).await.unwrap().is_none());
    assert_eq!(db.integrity().await.unwrap(), "ok");
}
#[tokio::test]
async fn drift_blocks_without_provision_and_unrelated_candidate_can_claim() {
    let f = Fixture::new().await;
    let a = f
        .task(
            "stale",
            &f.project,
            vec![f.repos[0].clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let b = f
        .task(
            "fresh",
            &f.project,
            vec![f.repos[1].clone()],
            Priority::Normal,
            StartMode::Auto,
        )
        .await;
    commit(&f.temp.path().join("repo0"), "advance");
    let now = Utc::now() + Duration::seconds(1);
    let claimed = f.db.claim_next(now).await.unwrap().unwrap();
    assert_eq!(claimed.task_id, b.id);
    let stale = f.db.get_task(&a.id).await.unwrap().item;
    assert_eq!(stale.status.as_str(), "BLOCKED");
    assert_eq!(stale.blocked_reason.as_deref(), Some("MATERIAL_CHANGED"));
    assert_eq!(count(&f.db,"SELECT count(*) FROM queue_entries WHERE enabled=0 AND blocked_reason='MATERIAL_CHANGED'").await,1);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(count(&f.db, "SELECT count(*) FROM executions").await, 1);
}
#[tokio::test]
async fn idle_confirmed_slot_released_but_lock_retained_and_not_before_respected() {
    let f = Fixture::new().await;
    let one = f
        .task(
            "idle",
            &f.project,
            vec![f.repos[0].clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let other = f
        .task(
            "other",
            &f.other,
            vec![f.alias.clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let delayed = f
        .task(
            "delayed",
            &f.project,
            vec![f.repos[2].clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let eventual = f
        .task(
            "manual",
            &f.project,
            vec![f.repos[3].clone()],
            Priority::Low,
            StartMode::Manual,
        )
        .await;
    f.cap(1).await;
    let now = Utc::now() + Duration::seconds(1);
    sqlx::query("UPDATE queue_entries SET not_before=? WHERE task_id=?")
        .bind((now + Duration::minutes(10)).to_rfc3339())
        .bind(&delayed.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    let a = f.db.claim_next(now).await.unwrap().unwrap();
    assert_eq!(a.task_id, one.id);
    assert!(
        !f.db
            .heartbeat_claim(&a.id, &a.claim_token, now - Duration::seconds(1))
            .await
            .unwrap()
    );
    // A later verifier has confirmed no writer; keep its physical lock while idle.
    sqlx::query(
        "UPDATE executions SET status='AWAITING_ACCEPTANCE',stopped_confirmed=1 WHERE id=?",
    )
    .bind(&a.id)
    .execute(f.db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE tasks SET status='AWAITING_ACCEPTANCE' WHERE id=?")
        .bind(&one.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    assert!(f.db.claim_next(now).await.unwrap().is_none());
    f.db.queue_command(
        &eventual.id,
        atm_application::tasks::TaskCommand {
            revision: eventual.revision,
            reason: None,
        },
        "enable-manual",
        false,
    )
    .await
    .unwrap();
    // Run enqueues using actual clock; advance test clock slightly to avoid fixture timing.
    let b =
        f.db.claim_next(Utc::now() + Duration::seconds(2))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(b.task_id, eventual.id);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    assert_eq!(
        f.db.get_task(&other.id).await.unwrap().item.status.as_str(),
        "QUEUED"
    );
    assert_eq!(
        f.db.get_task(&delayed.id)
            .await
            .unwrap()
            .item
            .status
            .as_str(),
        "QUEUED"
    );
}
