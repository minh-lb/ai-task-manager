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

#[tokio::test]
async fn private_worktrees_pin_base_and_never_touch_dirty_sources() {
    use atm_infrastructure::workspace::ProvisionOutcome;
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await;
    let original = f.temp.path().join("repo0");
    std::fs::create_dir(original.join("src")).unwrap();
    std::fs::write(original.join("src/raw.bin"), [0, 255, 13, 10, 7]).unwrap();
    std::fs::write(original.join("src/run.sh"), b"#!/bin/sh\necho fixture\n").unwrap();
    std::fs::set_permissions(
        original.join("src/run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(
        original.join(".gitattributes"),
        b"*.bin filter=fixture -text\n",
    )
    .unwrap();
    git(&original, &["add", "."]);
    commit(&original, "content");
    // Source smudge filter is deliberately configured after committing, and must never run.
    let sentinel = f.temp.path().join("filter-ran");
    git(
        &original,
        &[
            "config",
            "filter.fixture.smudge",
            &format!("touch {}; cat", sentinel.to_str().unwrap()),
        ],
    );

    let t = f
        .task(
            "workspaces",
            &f.project,
            vec![f.repos[0].clone(), f.repos[1].clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let now = Utc::now() + Duration::seconds(1);
    let c = f.db.claim_next(now).await.unwrap().unwrap();
    let pinned = c
        .repositories
        .iter()
        .find(|r| r.repository_id == f.repos[0])
        .unwrap();
    // Source advances AFTER claim; dirty and untracked bytes must never enter the worktree.
    commit(&original, "later branch");
    git(&original, &["branch", "-m", "moved-after-claim"]);
    std::fs::write(original.join("src/raw.bin"), b"dirty original").unwrap();
    std::fs::write(original.join("untracked"), b"private working copy").unwrap();
    let before = Command::new("git")
        .arg("-C")
        .arg(&original)
        .args(["status", "--porcelain=v1", "-z"])
        .output()
        .unwrap()
        .stdout;
    assert!(f.db.provision_claim(&c.id, "wrong-token").await.is_err());
    let outcome = f.db.provision_claim(&c.id, &c.claim_token).await.unwrap();
    assert_eq!(outcome, ProvisionOutcome::Ready);
    assert_eq!(
        std::fs::read(pinned.workspace_path.join("src/raw.bin")).unwrap(),
        [0, 255, 13, 10, 7]
    );
    assert_ne!(
        std::fs::metadata(pinned.workspace_path.join("src/run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o100,
        0
    );
    assert!(!pinned.workspace_path.join("untracked").exists());
    assert!(!sentinel.exists());
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        std::fs::metadata(pinned.workspace_path.join("src/raw.bin"))
            .unwrap()
            .nlink(),
        1
    );
    let private_status = Command::new("git")
        .arg("-C")
        .arg(&pinned.workspace_path)
        .args(["status", "--porcelain=v1", "-z"])
        .output()
        .unwrap();
    assert!(private_status.status.success() && private_status.stdout.is_empty());

    let head = Command::new("git")
        .arg("-C")
        .arg(&pinned.workspace_path)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(head.stdout).unwrap().trim(),
        pinned.base_commit
    );
    let branch = Command::new("git")
        .arg("-C")
        .arg(&pinned.workspace_path)
        .args(["branch", "--show-current"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(branch.stdout).unwrap().trim(),
        pinned.working_branch
    );
    let status = Command::new("git")
        .arg("-C")
        .arg(&original)
        .args(["status", "--porcelain=v1", "-z"])
        .output()
        .unwrap()
        .stdout;
    assert_eq!(before, status);
    assert_eq!(
        std::fs::read(original.join("src/raw.bin")).unwrap(),
        b"dirty original"
    );
    let branches = Command::new("git")
        .arg("-C")
        .arg(&original)
        .args(["branch", "--list", "atm/*"])
        .output()
        .unwrap();
    assert!(branches.stdout.is_empty());
    assert_eq!(
        f.db.get_task(&t.id).await.unwrap().item.status.as_str(),
        "RUNNING"
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM execution_repositories WHERE provisioning_status='CREATED'"
        )
        .await,
        2
    );
    assert_eq!(count(&f.db,"SELECT count(*) FROM executions WHERE provisioned_at IS NOT NULL AND status='PREPARING'").await,1);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    assert!(f.db.provision_claim(&c.id, &c.claim_token).await.is_err());
    assert_eq!(f.db.integrity().await.unwrap(), "ok");
    f.db.close().await;
    let reopened = Database::open(f.dir.path()).await.unwrap();
    assert_eq!(
        reopened.get_task(&t.id).await.unwrap().item.status.as_str(),
        "INTERRUPTED"
    );
    assert_eq!(count(&reopened, "SELECT count(*) FROM repo_locks").await, 2);
    assert!(pinned.workspace_path.exists());
}
#[tokio::test]
async fn second_repository_symlink_failure_rolls_back_only_owned_artifacts() {
    use atm_infrastructure::workspace::ProvisionOutcome;
    let f = Fixture::new().await;
    // Determine physical order so the second repository is the failing one.
    let keys: Vec<(String, String)> = sqlx::query_as(
        "SELECT id,common_dir_key FROM repositories WHERE project_id=? ORDER BY common_dir_key",
    )
    .bind(&f.project)
    .fetch_all(f.db.pool())
    .await
    .unwrap();
    let first = keys[0].0.clone();
    let second = keys[1].0.clone();
    let source: String = sqlx::query_scalar("SELECT canonical_path FROM repositories WHERE id=?")
        .bind(&second)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    std::os::unix::fs::symlink(
        "/nonexistent/fixture",
        Path::new(&source).join("unsafe-link"),
    )
    .unwrap();
    git(Path::new(&source), &["add", "unsafe-link"]);
    commit(Path::new(&source), "link");
    let t = f
        .task(
            "rollback",
            &f.project,
            vec![first, second],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let c =
        f.db.claim_next(Utc::now() + Duration::seconds(1))
            .await
            .unwrap()
            .unwrap();
    let root = c.repositories[0]
        .workspace_path
        .parent()
        .unwrap()
        .to_owned();
    let outcome = f.db.provision_claim(&c.id, &c.claim_token).await.unwrap();
    assert_eq!(outcome, ProvisionOutcome::Failed);
    assert!(!root.exists());
    assert!(
        Path::new(&source)
            .join("unsafe-link")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM execution_repositories WHERE provisioning_status='REMOVED'"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE stopped_confirmed=1 AND status='FAILED'"
        )
        .await,
        1
    );
    assert_eq!(
        f.db.get_task(&t.id).await.unwrap().item.status.as_str(),
        "FAILED"
    );
}
#[tokio::test]
async fn preexisting_workspace_preserved_and_concurrent_provision_is_fenced() {
    use atm_infrastructure::workspace::ProvisionOutcome;
    use std::os::unix::fs::DirBuilderExt;
    let f = Fixture::new().await;
    let t = f
        .task(
            "preserve",
            &f.project,
            vec![f.repos[0].clone()],
            Priority::High,
            StartMode::Auto,
        )
        .await;
    let c =
        f.db.claim_next(Utc::now() + Duration::seconds(1))
            .await
            .unwrap()
            .unwrap();
    let root = c.repositories[0].workspace_path.parent().unwrap();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)
        .unwrap();
    std::fs::write(root.join("sentinel"), b"unknown ownership").unwrap();
    let (a, b) = tokio::join!(
        f.db.provision_claim(&c.id, &c.claim_token),
        f.db.provision_claim(&c.id, &c.claim_token)
    );
    let results = [a, b];
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Ok(ProvisionOutcome::Interrupted)))
            .count(),
        1
    );
    assert_eq!(results.iter().filter(|r| r.is_err()).count(), 1);
    assert_eq!(
        std::fs::read(root.join("sentinel")).unwrap(),
        b"unknown ownership"
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(
        f.db.get_task(&t.id).await.unwrap().item.status.as_str(),
        "INTERRUPTED"
    );
}
