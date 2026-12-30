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

async fn broker_fixture(
    f: &Fixture,
    repo_index: usize,
    policy: &str,
    prefix: &str,
) -> (atm_infrastructure::scheduler::Claim, String) {
    broker_fixture_options(f, repo_index, policy, prefix, false).await
}
async fn broker_fixture_options(
    f: &Fixture,
    repo_index: usize,
    policy: &str,
    prefix: &str,
    repair: bool,
) -> (atm_infrastructure::scheduler::Claim, String) {
    broker_fixture_policy(f, repo_index, policy, prefix, repair, false).await
}
async fn broker_fixture_policy(
    f: &Fixture,
    repo_index: usize,
    policy: &str,
    prefix: &str,
    repair: bool,
    retry: bool,
) -> (atm_infrastructure::scheduler::Claim, String) {
    let source = f.temp.path().join(format!("repo{repo_index}"));
    std::fs::create_dir(source.join("src")).unwrap();
    std::fs::create_dir(source.join("src2")).unwrap();
    std::fs::write(source.join("src/file"), b"original").unwrap();
    std::fs::write(source.join("src2/secret"), b"out-of-scope").unwrap();
    git(&source, &["add", "."]);
    commit(&source, "broker fixture");
    let provider: String = sqlx::query_scalar("SELECT id FROM providers LIMIT 1")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    let key = format!("broker-agent-{repo_index}");
    let agent =
        f.db.create_agent(
            AgentConfig {
                name: key.clone(),
                provider_id: provider,
                model: "gpt-5.2".into(),
                system_prompt: "Use only approved tools".into(),
                skill_version_ids: vec![],
                tool_policy_id: policy.into(),
                timeout_seconds: 600,
            },
            &key,
        )
        .await
        .unwrap()
        .latest_version
        .id;
    let execution = if repair || retry {
        use atm_application::definitions::{
            OnFail, RetryPolicy, StepKind, WorkflowSpec, WorkflowStep,
        };
        let w =
            f.db.create_workflow(
                WorkflowSpec {
                    name: "Repair acceptance".into(),
                    steps: vec![
                        WorkflowStep {
                            id: "agent".into(),
                            name: "Agent".into(),
                            kind: StepKind::Agent,
                            agent_version_id: Some(agent.clone()),
                            check_ids: vec![],
                            depends_on: vec![],
                            required: true,
                            timeout_seconds: 60,
                            on_fail: if retry { OnFail::Retry } else { OnFail::Fail },
                        },
                        WorkflowStep {
                            id: "verify_goal".into(),
                            name: "Verify".into(),
                            kind: StepKind::VerifyGoal,
                            agent_version_id: None,
                            check_ids: vec![],
                            depends_on: vec!["agent".into()],
                            required: true,
                            timeout_seconds: 60,
                            on_fail: if repair { OnFail::Fix } else { OnFail::Fail },
                        },
                    ],
                    retry_policy: RetryPolicy {
                        max_transient_retries: i64::from(retry),
                        max_fix_rounds: i64::from(repair),
                    },
                    manual_acceptance: true,
                    repair_agent_version_id: repair.then(|| agent.clone()),
                },
                "repair-workflow",
            )
            .await
            .unwrap();
        ExecutionSelection::Workflow {
            workflow_version_id: w.latest_version.id,
        }
    } else {
        ExecutionSelection::SingleAgent {
            agent_version_id: agent.clone(),
        }
    };
    let title = format!("broker-task-{repo_index}");
    let t =
        f.db.create_task(
            TaskCreate {
                title: title.clone(),
                instructions: "Fixture".into(),
                project_id: f.project.clone(),
                repository_ids: vec![f.repos[repo_index].clone()],
                execution,
                priority: Priority::High,
                start_mode: StartMode::Auto,
            },
            &title,
        )
        .await
        .unwrap();
    let j =
        f.db.start_goal_job(&t.id, 1, None, None, &title, true)
            .await
            .unwrap();
    for _ in 0..250 {
        let j = f.db.get_goal_job(&j.id).await.unwrap();
        if j.status == "SUCCEEDED" {
            break;
        }
        assert!(matches!(j.status.as_str(), "QUEUED" | "RUNNING"), "{j:?}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let v = f.db.get_goal_version(&t.id, 1).await.unwrap();
    let mut goal = v.envelope.goal;
    goal.constraints = vec![];
    goal.scope[0].allowed_prefixes = vec![prefix.into()];
    f.db.edit_goal(
        &t.id,
        EditGoal {
            revision: 3,
            base_version: 1,
            goal,
        },
        &title,
    )
    .await
    .unwrap();
    let v = f.db.get_goal_version(&t.id, 2).await.unwrap();
    f.db.approve_goal(
        &t.id,
        ApproveGoal {
            revision: 4,
            version: 2,
            hash: v.hash,
        },
        &title,
    )
    .await
    .unwrap();
    let c =
        f.db.claim_next(Utc::now() + Duration::seconds(1))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(c.task_id, t.id);
    assert_eq!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    // Trusted coordinator transition is injected only in this fixture, not via an HTTP route.
    sqlx::query("UPDATE executions SET status='RUNNING' WHERE id=?")
        .bind(&c.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    let step = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,agent_version_id,status) VALUES(?,?,'agent',1,'agent',?,'RUNNING')").bind(&step).bind(&c.id).bind(&agent).execute(f.db.pool()).await.unwrap();
    (c, step)
}
#[tokio::test]
async fn broker_developer_scoped_files_exact_hash_and_revocation() {
    use atm_infrastructure::broker::{BrokerError, WriteExpectation};
    let f = Fixture::new().await;
    let (c, step) = broker_fixture(&f, 0, DEVELOPER_POLICY, "src").await;
    let rid = &f.repos[0];
    let b =
        f.db.open_tool_broker(&c.id, &c.claim_token, &step)
            .await
            .unwrap();
    assert!(f.db.open_tool_broker(&c.id, "wrong", &step).await.is_err());
    let listing = b.list(rid, ".").await.unwrap();
    assert_eq!(
        listing.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        vec!["src"]
    );
    let read = b.read(rid, "src/file").await.unwrap();
    assert_eq!(read.bytes, b"original");
    assert!(matches!(
        b.read(rid, "src2/secret").await,
        Err(BrokerError::ScopeDenied)
    ));
    for invalid in [
        "../file",
        "/etc/passwd",
        "src/../src2/secret",
        "src/／file",
        "src/.git/config",
        "src/．git/config",
        "SRC/file",
    ] {
        assert!(b.read(rid, invalid).await.is_err(), "{invalid}");
    }
    assert!(b.read(&f.repos[1], "src/file").await.is_err());
    assert!(matches!(
        b.write(rid, "src/file", b"wrong".to_vec(), WriteExpectation::Absent)
            .await,
        Err(BrokerError::Conflict)
    ));
    assert!(matches!(
        b.write(
            rid,
            "src/file",
            b"wrong".to_vec(),
            WriteExpectation::Sha256("0".repeat(64))
        )
        .await,
        Err(BrokerError::Conflict)
    ));
    let changed = b
        .write(
            rid,
            "src/file",
            b"updated".to_vec(),
            WriteExpectation::Sha256(read.sha256),
        )
        .await
        .unwrap();
    assert_eq!(b.read(rid, "src/file").await.unwrap().bytes, b"updated");
    assert!(b.delete(rid, "src/file", &"0".repeat(64)).await.is_err());
    b.delete(rid, "src/file", &changed).await.unwrap();
    b.mkdir(rid, "src/newdir").await.unwrap();
    b.write(
        rid,
        "src/newdir/new",
        b"new".to_vec(),
        WriteExpectation::Absent,
    )
    .await
    .unwrap();
    assert!(
        b.write(
            rid,
            "src2/secret",
            b"evil".to_vec(),
            WriteExpectation::Sha256("0".repeat(64))
        )
        .await
        .is_err()
    );
    let w = &c.repositories[0].workspace_path;
    assert_eq!(
        std::fs::read(w.join("src2/secret")).unwrap(),
        b"out-of-scope"
    );
    std::os::unix::fs::symlink(w.join("src2/secret"), w.join("src/link")).unwrap();
    std::fs::hard_link(w.join("src2/secret"), w.join("src/hard")).unwrap();
    assert!(b.read(rid, "src/link").await.is_err());
    assert!(b.read(rid, "src/hard").await.is_err());
    assert!(
        b.write(rid, "src/link", b"evil".to_vec(), WriteExpectation::Absent)
            .await
            .is_err()
    );
    assert!(
        b.delete(
            rid,
            "src/hard",
            &atm_application::definitions::text_hash(b"out-of-scope")
        )
        .await
        .is_err()
    );
    std::fs::rename(w.join("src/newdir"), w.join("src/old")).unwrap();
    std::os::unix::fs::symlink(w.join("src2"), w.join("src/newdir")).unwrap();
    assert!(b.read(rid, "src/newdir/secret").await.is_err());
    // Concurrent compare-and-swap under the manager gate: one update, one conflict.
    let hash = b.read(rid, "src/old/new").await.unwrap().sha256;
    let (a, b_result) = tokio::join!(
        b.write(
            rid,
            "src/old/new",
            b"one".to_vec(),
            WriteExpectation::Sha256(hash.clone())
        ),
        b.write(
            rid,
            "src/old/new",
            b"two".to_vec(),
            WriteExpectation::Sha256(hash)
        )
    );
    assert_eq!([a, b_result].iter().filter(|r| r.is_ok()).count(), 1);
    b.write(rid, "src/Case", b"case".to_vec(), WriteExpectation::Absent)
        .await
        .unwrap();
    assert!(
        b.write(
            rid,
            "src/case",
            b"collision".to_vec(),
            WriteExpectation::Absent
        )
        .await
        .is_err()
    );
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(w.join("src/Case"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let original = b.read(rid, "src/Case").await.unwrap();
    assert!(original.executable);
    b.write(
        rid,
        "src/Case",
        b"replacement".to_vec(),
        WriteExpectation::Sha256(original.sha256),
    )
    .await
    .unwrap();
    assert!(b.read(rid, "src/Case").await.unwrap().executable);
    assert!(matches!(
        b.write(
            rid,
            "src/large",
            vec![0; 1024 * 1024 + 1],
            WriteExpectation::Absent
        )
        .await,
        Err(BrokerError::LimitExceeded)
    ));
    assert!(!w.join("src/large").exists());
    sqlx::query("UPDATE executions SET broker_mutations=100000 WHERE id=?")
        .bind(&c.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    assert!(matches!(
        b.write(rid, "src/limited", b"no".to_vec(), WriteExpectation::Absent)
            .await,
        Err(BrokerError::LimitExceeded)
    ));
    assert!(!w.join("src/limited").exists());

    assert_eq!(
        std::fs::read(w.join("src2/secret")).unwrap(),
        b"out-of-scope"
    );
    let _guard = f.db.exclusive_tool_gate().await;
    sqlx::query("UPDATE step_runs SET status='CANCELLED' WHERE id=?")
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    drop(_guard);
    assert!(b.read(rid, "src/old/new").await.is_err());
    assert!(
        sqlx::query("UPDATE step_runs SET status='RUNNING' WHERE id=?")
            .bind(&step)
            .execute(f.db.pool())
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE step_runs SET attempt=2 WHERE id=?")
            .bind(&step)
            .execute(f.db.pool())
            .await
            .is_err()
    );
}
#[tokio::test]
async fn broker_read_only_policies_and_workspace_root_fence() {
    use atm_application::definitions::{REVIEWER_POLICY, TESTER_POLICY};
    let f = Fixture::new().await;
    let (c, step) = broker_fixture(&f, 0, REVIEWER_POLICY, ".").await;
    let b =
        f.db.open_tool_broker(&c.id, &c.claim_token, &step)
            .await
            .unwrap();
    let r = b.read(&f.repos[0], "src/file").await.unwrap();
    assert!(
        b.write(
            &f.repos[0],
            "src/file",
            b"bad".to_vec(),
            atm_infrastructure::broker::WriteExpectation::Sha256(r.sha256.clone())
        )
        .await
        .is_err()
    );
    assert!(b.delete(&f.repos[0], "src/file", &r.sha256).await.is_err());
    assert!(b.read(&f.repos[0], ".git").await.is_err());
    let entries = b.list(&f.repos[0], ".").await.unwrap();
    assert!(!entries.iter().any(|e| e.name == ".git"));

    let (c2, s2) = broker_fixture(&f, 1, TESTER_POLICY, ".").await;
    let b2 =
        f.db.open_tool_broker(&c2.id, &c2.claim_token, &s2)
            .await
            .unwrap();
    assert_eq!(
        b2.read(&f.repos[1], "src/file").await.unwrap().bytes,
        b"original"
    );
    assert!(b2.mkdir(&f.repos[1], "new").await.is_err());
    let w = &c2.repositories[0].workspace_path;
    std::fs::rename(w, w.with_extension("moved")).unwrap();
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(w).unwrap();
    std::fs::write(w.join("sentinel"), b"replacement").unwrap();
    assert!(b2.read(&f.repos[1], "sentinel").await.is_err());
    assert!(
        f.db.open_tool_broker(&c2.id, &c2.claim_token, &step)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(w.join("sentinel")).unwrap(), b"replacement");
}

async fn approved_check_claim_fixture(
    f: &Fixture,
    script: &str,
    timeout: i64,
) -> (atm_infrastructure::scheduler::Claim, String, String) {
    approved_check_claim_with_criterion(f, script, timeout, None).await
}
async fn approved_check_claim_with_criterion(
    f: &Fixture,
    script: &str,
    timeout: i64,
    final_only: Option<&str>,
) -> (atm_infrastructure::scheduler::Claim, String, String) {
    approved_check_claim_with_options(f, script, timeout, final_only, true).await
}
async fn approved_check_claim_with_options(
    f: &Fixture,
    script: &str,
    timeout: i64,
    final_only: Option<&str>,
    manual: bool,
) -> (atm_infrastructure::scheduler::Claim, String, String) {
    approved_check_claim_with_repair(f, script, timeout, final_only, manual, false).await
}
async fn approved_check_claim_with_repair(
    f: &Fixture,
    script: &str,
    timeout: i64,
    final_only: Option<&str>,
    manual: bool,
    repair: bool,
) -> (atm_infrastructure::scheduler::Claim, String, String) {
    use atm_application::{
        catalog::{CheckInput, PatchRepository},
        definitions::{OnFail, RetryPolicy, StepKind, WorkflowSpec, WorkflowStep},
    };
    for i in [0, 1] {
        let root = f.temp.path().join(format!("repo{i}"));
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::create_dir(root.join("src2")).unwrap();
        std::fs::write(root.join("src/ok"), b"visible").unwrap();
        std::fs::write(root.join("src2/secret"), b"not approved").unwrap();
        git(&root, &["add", "."]);
        commit(&root, "check fixture");
    }
    let orig = f.db.get_repository(&f.repos[0]).await.unwrap().item;
    let repo =
        f.db.patch_repository(
            &orig.id,
            PatchRepository {
                name: orig.name,
                path: orig.canonical_path,
                default_branch: orig.default_branch,
                revision: orig.revision,
                checks: vec![
                    CheckInput {
                        id: None,
                        argv: vec!["sh".into(), "-c".into(), script.into()],
                        cwd_relative: "src".into(),
                        timeout_seconds: timeout,
                        expected_exit_code: 0,
                        required: true,
                    },
                    CheckInput {
                        id: None,
                        argv: final_only
                            .map(|script| vec!["sh".into(), "-c".into(), script.into()])
                            .unwrap_or_else(|| vec!["true".into()]),
                        cwd_relative: "src".into(),
                        timeout_seconds: 10,
                        expected_exit_code: 0,
                        required: false,
                    },
                ],
            },
        )
        .await
        .unwrap();
    let check = repo.checks[0].id.clone();
    let other = repo.checks[1].id.clone();
    let workflow =
        f.db.create_workflow(
            WorkflowSpec {
                name: "Approved check".into(),
                steps: vec![
                    WorkflowStep {
                        id: "check".into(),
                        name: "Check".into(),
                        kind: StepKind::Check,
                        agent_version_id: None,
                        check_ids: vec![check.clone()],
                        depends_on: vec![],
                        required: true,
                        timeout_seconds: timeout,
                        on_fail: if repair { OnFail::Fix } else { OnFail::Fail },
                    },
                    WorkflowStep {
                        id: "verify".into(),
                        name: "Verify".into(),
                        kind: StepKind::VerifyGoal,
                        agent_version_id: None,
                        check_ids: vec![],
                        depends_on: vec!["check".into()],
                        required: true,
                        timeout_seconds: 60,
                        on_fail: if repair { OnFail::Fix } else { OnFail::Fail },
                    },
                ],
                retry_policy: RetryPolicy {
                    max_transient_retries: 0,
                    max_fix_rounds: i64::from(repair),
                },
                manual_acceptance: manual,
                repair_agent_version_id: repair.then(|| f.agent.clone()),
            },
            "check-workflow",
        )
        .await
        .unwrap();
    let t =
        f.db.create_task(
            TaskCreate {
                title: "check".into(),
                instructions: "Verify approved files".into(),
                project_id: f.project.clone(),
                repository_ids: vec![f.repos[0].clone(), f.repos[1].clone()],
                execution: ExecutionSelection::Workflow {
                    workflow_version_id: workflow.latest_version.id,
                },
                priority: Priority::High,
                start_mode: StartMode::Auto,
            },
            "check-task",
        )
        .await
        .unwrap();
    let j =
        f.db.start_goal_job(&t.id, 1, None, None, "check-job", true)
            .await
            .unwrap();
    for _ in 0..250 {
        let j = f.db.get_goal_job(&j.id).await.unwrap();
        if j.status == "SUCCEEDED" {
            break;
        }
        assert!(matches!(j.status.as_str(), "QUEUED" | "RUNNING"), "{j:?}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut goal = f.db.get_goal_version(&t.id, 1).await.unwrap().envelope.goal;
    goal.constraints = vec![];
    if !manual {
        goal.acceptance_criteria.clear();
    }
    if final_only.is_some() {
        goal.acceptance_criteria
            .push(atm_application::goals::Criterion {
                id: "final-check".into(),
                description: "Verify final candidate".into(),
                expected: "Exit zero".into(),
                method: atm_application::goals::CriterionMethod::Command,
                required: true,
                check_ids: vec![check.clone(), other.clone()],
            });
    }
    for scope in &mut goal.scope {
        scope.allowed_prefixes = vec!["src".into()]
    }
    f.db.edit_goal(
        &t.id,
        EditGoal {
            revision: 3,
            base_version: 1,
            goal,
        },
        "check-edit",
    )
    .await
    .unwrap();
    let v = f.db.get_goal_version(&t.id, 2).await.unwrap();
    f.db.approve_goal(
        &t.id,
        ApproveGoal {
            revision: 4,
            version: 2,
            hash: v.hash,
        },
        "check-approve",
    )
    .await
    .unwrap();
    let c =
        f.db.claim_next(Utc::now() + Duration::seconds(1))
            .await
            .unwrap()
            .unwrap();
    (c, check, other)
}
async fn check_fixture(
    f: &Fixture,
    script: &str,
    timeout: i64,
) -> (atm_infrastructure::scheduler::Claim, String, String, String) {
    let (c, check, other) = approved_check_claim_fixture(f, script, timeout).await;
    assert_eq!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    sqlx::query("UPDATE executions SET status='RUNNING' WHERE id=?")
        .bind(&c.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    let step = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'check',1,'check','RUNNING')").bind(&step).bind(&c.id).execute(f.db.pool()).await.unwrap();
    (c, step, check, other)
}
#[tokio::test]
async fn check_snapshot_only_approved_scope_and_exact_command_and_restart() {
    let f = Fixture::new().await;
    let (c, step, check, other) = check_fixture(&f, "test -f ok", 10).await;
    assert!(
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &other)
            .await
            .is_err()
    );
    assert!(
        f.db.prepare_approved_check(&c.id, "wrong", &step, &check)
            .await
            .is_err()
    );
    let p =
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
            .await
            .unwrap();
    assert_eq!(p.spec.argv, vec!["sh", "-c", "test -f ok"]);
    assert_eq!(p.spec.cwd_relative, "src");
    assert_eq!(p.snapshot_digest.len(), 64);
    for rid in &f.repos[..2] {
        let root = p.snapshot_path.join(rid);
        assert_eq!(std::fs::read(root.join("src/ok")).unwrap(), b"visible");
        assert!(!root.join("src2").exists());
        assert!(!root.join(".git").exists());
    }
    f.db.verify_prepared_check(&p).await.unwrap();
    std::fs::write(
        c.repositories[0].workspace_path.join("src/ok"),
        b"candidate changed later",
    )
    .unwrap();
    f.db.verify_prepared_check(&p).await.unwrap(); // frozen snapshot unaffected; final verifier compares candidate digest
    assert!(
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
            .await
            .is_err()
    );
    std::fs::write(p.snapshot_path.join(&f.repos[0]).join("src/ok"), b"bad").unwrap();
    assert!(f.db.verify_prepared_check(&p).await.is_err());
    f.db.close().await;
    let db = Database::open(f.dir.path()).await.unwrap();
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM sandbox_jobs WHERE status='INTERRUPTED' AND stopped_confirmed=0"
        )
        .await,
        1
    );
    assert_eq!(count(&db, "SELECT count(*) FROM repo_locks").await, 2);
}

#[tokio::test]
async fn docker_missing_or_prestart_cancel_never_runs_host_command() {
    let f = Fixture::new().await;
    let (c, step, check, _) = check_fixture(&f, "echo forbidden > ok", 10).await;
    let p =
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
            .await
            .unwrap();
    let id = p.id.clone();
    let docker_exists = Command::new("docker")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !cfg!(target_os = "linux") || !docker_exists {
        let r = f.db.run_prepared_check(p).await.unwrap();
        assert_eq!(r.error_code.as_deref(), Some("SANDBOX_UNAVAILABLE"));
        assert!(!r.passed && r.stopped_confirmed && r.exit_code.is_none());
    } else {
        // Ordinary native tests do not execute containers. Prove cancellation before any create.
        assert!(
            f.db.request_cancel_sandbox_job(&c.id, &c.claim_token, &p.id)
                .await
                .unwrap()
        );
        assert!(f.db.run_prepared_check(p).await.is_err());
    }
    let container: Option<String> =
        sqlx::query_scalar("SELECT container_id FROM sandbox_jobs WHERE id=?")
            .bind(id)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    assert!(container.is_none());
    for repo in &c.repositories {
        assert_eq!(
            std::fs::read(repo.workspace_path.join("src/ok")).unwrap(),
            b"visible"
        );
    }
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
}

#[tokio::test]
async fn docker_production_approved_check_boundary() {
    if std::env::var_os("ATM_TEST_DOCKER").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    assert_eq!(
        std::env::consts::OS,
        "linux",
        "actual Docker verification is Linux only"
    );
    let f = Fixture::new().await;
    let script = r#"set -eu
test "$(id -u)" != 0
test "$(cat ok)" = visible
test ! -e ../src2
test ! -e ../.git
test ! -e /var/run/docker.sock
test "$(ls /sys/class/net)" = lo
if wget -q -T 2 -O - http://192.0.2.1/; then exit 23; fi
test "$(grep '^CapEff:' /proc/self/status | awk '{print $2}')" = 0000000000000000
test "$(grep '^NoNewPrivs:' /proc/self/status | awk '{print $2}')" = 1
if (echo changed > ok) 2>/dev/null; then exit 21; fi
if (echo changed > /etc/atm-test) 2>/dev/null; then exit 22; fi
echo CHECK_OK"#;
    let (c, step, check, _) = check_fixture(&f, script, 20).await;
    let p =
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
            .await
            .unwrap();
    let dir = p.snapshot_path.parent().unwrap().to_owned();
    let id = p.id.clone();
    let r = f.db.run_prepared_check(p).await.unwrap();
    assert!(r.passed && r.stopped_confirmed, "{r:?}");
    assert_eq!(r.exit_code, Some(0));
    let output = std::fs::read(dir.join("stdout.bin")).unwrap();
    assert!(String::from_utf8_lossy(&output).contains("CHECK_OK"));
    assert_eq!(
        r.stdout_hash,
        Some(atm_application::definitions::text_hash(&output))
    );
    assert_eq!(
        r.stderr_hash,
        Some(atm_application::definitions::text_hash(
            &std::fs::read(dir.join("stderr.bin")).unwrap()
        ))
    );
    let container: String = sqlx::query_scalar("SELECT container_id FROM sandbox_jobs WHERE id=?")
        .bind(id)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    assert!(
        !Command::new("docker")
            .args([
                "--host=unix:///var/run/docker.sock",
                "container",
                "inspect",
                &container
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    for repo in &c.repositories {
        assert_eq!(
            std::fs::read(repo.workspace_path.join("src/ok")).unwrap(),
            b"visible"
        )
    }
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
}
#[tokio::test]
async fn docker_production_timeout_and_cancel_stop_owned_descendants() {
    if std::env::var_os("ATM_TEST_DOCKER").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    for cancel in [false, true] {
        let f = Fixture::new().await;
        let (c, step, check, _) = check_fixture(
            &f,
            "sleep 600 & echo DESCENDANT_READY; wait",
            if cancel { 30 } else { 5 },
        )
        .await;
        let p =
            f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
                .await
                .unwrap();
        let job_dir = p.snapshot_path.parent().unwrap().to_owned();
        let id = p.id.clone();
        let db = f.db.clone();
        let worker = tokio::spawn(async move { db.run_prepared_check(p).await });
        if cancel {
            let mut running = false;
            for _ in 0..150 {
                let row: (String, Option<String>) =
                    sqlx::query_as("SELECT status,container_id FROM sandbox_jobs WHERE id=?")
                        .bind(&id)
                        .fetch_one(f.db.pool())
                        .await
                        .unwrap();
                assert!(
                    matches!(
                        row.0.as_str(),
                        "SNAPSHOT_READY" | "CREATING" | "CREATED" | "RUNNING"
                    ),
                    "{row:?}"
                );
                if row.0 == "RUNNING"
                    && let Some(cid) = row.1
                {
                    let output = Command::new("docker")
                        .args([
                            "--host=unix:///var/run/docker.sock",
                            "container",
                            "inspect",
                            "--format",
                            "{{.State.Running}}",
                            &cid,
                        ])
                        .output()
                        .unwrap();
                    if output.status.success()
                        && String::from_utf8_lossy(&output.stdout).trim() == "true"
                    {
                        running = true;
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            assert!(running, "container never entered running state");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            assert!(
                f.db.request_cancel_sandbox_job(&c.id, &c.claim_token, &id)
                    .await
                    .unwrap()
            );
        }
        let r = tokio::time::timeout(std::time::Duration::from_secs(90), worker)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!r.passed && r.stopped_confirmed, "{r:?}");
        assert_eq!(
            r.error_code.as_deref(),
            Some(if cancel { "CANCELLED" } else { "CHECK_TIMEOUT" })
        );
        let row: (String, i64) =
            sqlx::query_as("SELECT container_id,stopped_confirmed FROM sandbox_jobs WHERE id=?")
                .bind(&id)
                .fetch_one(f.db.pool())
                .await
                .unwrap();
        assert_eq!(row.1, 1);
        let log = std::fs::read(job_dir.join("stdout.bin")).unwrap();
        assert!(
            String::from_utf8_lossy(&log).contains("DESCENDANT_READY"),
            "actual descendant never started: {r:?}"
        );

        assert!(
            !Command::new("docker")
                .args([
                    "--host=unix:///var/run/docker.sock",
                    "container",
                    "inspect",
                    &row.0
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    }
}

#[tokio::test]
async fn docker_prestart_cancel_and_mutable_command_denied() {
    let f = Fixture::new().await;
    let (c, step, check, _) = check_fixture(&f, "true", 10).await;
    let mut p =
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
            .await
            .unwrap();
    let id = p.id.clone();
    p.spec.argv = vec!["sh".into(), "-c".into(), "echo BAD > ok".into()];
    assert!(f.db.run_prepared_check(p).await.is_err());
    assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='SNAPSHOT_READY' AND container_id IS NULL").await,1);
    assert!(
        f.db.request_cancel_sandbox_job(&c.id, &c.claim_token, &id)
            .await
            .unwrap()
    );
    let row: (String, i64, Option<String>) =
        sqlx::query_as("SELECT status,stopped_confirmed,container_id FROM sandbox_jobs WHERE id=?")
            .bind(id)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    assert_eq!(row, ("FAILED".into(), 1, None));
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
}

#[tokio::test]
async fn docker_production_nonzero_exit_is_not_pass() {
    if std::env::var_os("ATM_TEST_DOCKER").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    let f = Fixture::new().await;
    let (c, step, check, _) = check_fixture(&f, "echo FAILURE_FIXTURE >&2; exit 7", 10).await;
    let p =
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
            .await
            .unwrap();
    let dir = p.snapshot_path.parent().unwrap().to_owned();
    let r = f.db.run_prepared_check(p).await.unwrap();
    assert!(!r.passed && r.stopped_confirmed, "{r:?}");
    assert_eq!(r.status, "FINISHED");
    assert_eq!(r.exit_code, Some(7));
    assert!(
        String::from_utf8_lossy(&std::fs::read(dir.join("stderr.bin")).unwrap())
            .contains("FAILURE_FIXTURE")
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
}

#[tokio::test]
async fn bridge_production_exact_broker_policy_and_revocation() {
    // Hosted CI requires actual filesystem Unix socket. Local sandbox does not
    // permit bind; ordinary cargo tests cover transport via UnixStream::pair.
    if std::env::var_os("ATM_TEST_PI_SOCKET").is_none() {
        return;
    }
    use atm_application::definitions::REVIEWER_POLICY;
    use atm_infrastructure::pi_bridge::Bridge;
    let f = Fixture::new().await;
    let (claim, step) = broker_fixture(&f, 0, DEVELOPER_POLICY, "src").await;
    let broker =
        f.db.open_tool_broker(&claim.id, &claim.claim_token, &step)
            .await
            .unwrap();
    let bridge = Bridge::for_execution(
        broker,
        &atm_domain::Id::new().to_string(),
        std::time::Duration::from_secs(30),
    )
    .unwrap();
    assert_eq!(
        bridge.tool_names(),
        "atm_read,atm_list,atm_write,atm_delete,atm_mkdir"
    );
    bridge.verify_readable(&f.repos[0]).await.unwrap();
    assert!(bridge.verify_readable(&f.repos[1]).await.is_err());
    // Actual durable step fence invalidates even a previously live capability.
    let gate = f.db.exclusive_tool_gate().await;
    sqlx::query("UPDATE step_runs SET status='CANCELLED' WHERE id=?")
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    drop(gate);
    assert!(bridge.verify_readable(&f.repos[0]).await.is_err());
    bridge.revoke().await.unwrap();
    let (claim, step) = broker_fixture(&f, 1, REVIEWER_POLICY, "src").await;
    let broker =
        f.db.open_tool_broker(&claim.id, &claim.claim_token, &step)
            .await
            .unwrap();
    let bridge = Bridge::for_execution(
        broker,
        &atm_domain::Id::new().to_string(),
        std::time::Duration::from_secs(30),
    )
    .unwrap();
    assert_eq!(bridge.tool_names(), "atm_read,atm_list");
    bridge.verify_readable(&f.repos[1]).await.unwrap();
    bridge.revoke().await.unwrap();
}

async fn running_goal_read_fixture(f: &Fixture) -> (String, String) {
    running_goal_read_fixture_kind(f, false).await
}
async fn running_goal_read_fixture_kind(f: &Fixture, real: bool) -> (String, String) {
    let source = f.temp.path().join("repo0");
    std::fs::write(source.join("committed.txt"), "committed context").unwrap();
    git(&source, &["add", "committed.txt"]);
    commit(&source, "goal context");
    let t =
        f.db.create_task(
            TaskCreate {
                title: "Goal read-only fixture".into(),
                instructions: "Inspect committed context".into(),
                project_id: f.project.clone(),
                repository_ids: vec![f.repos[0].clone()],
                execution: ExecutionSelection::SingleAgent {
                    agent_version_id: f.agent.clone(),
                },
                priority: Priority::Normal,
                start_mode: StartMode::Manual,
            },
            "goal-read-fixture",
        )
        .await
        .unwrap();
    let (_, material) = f.db.resolve_goal_material(&t.id).await.unwrap();
    let id = atm_domain::Id::new().to_string();
    // This is trusted synthetic test setup, not an API or provider runtime.
    // Production starts a durable job via the proposal coordinator.
    let mut tx = f.db.begin().await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO jobs(id,task_id,kind,status,request_json,created_at,updated_at,runtime_kind) VALUES(?,?,'goal_generate',?,?,?,?,?)")
        .bind(&id).bind(&t.id).bind(if real{"QUEUED"}else{"RUNNING"}).bind(serde_json::json!({"revision":t.revision+1,"baseGoalId":null,"material":material,"feedback":null}).to_string()).bind(&now).bind(&now).bind(if real{"pi"}else{"fixture"}).execute(&mut *tx).await.unwrap();
    if real {
        sqlx::query("UPDATE jobs SET status='RUNNING' WHERE id=?")
            .bind(&id)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE tasks SET status='GENERATING_GOAL',revision=revision+1 WHERE id=?")
        .bind(&t.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    (t.id, id)
}
#[tokio::test]
async fn goal_read_broker_fences_durable_job_and_selected_commit() {
    use atm_infrastructure::readonly_git::GoalReadBroker;
    let f = Fixture::new().await;
    let (_task, jid) = running_goal_read_fixture(&f).await;
    assert!(
        GoalReadBroker::open(&f.db, &atm_domain::Id::new().to_string())
            .await
            .is_err()
    );
    let broker = GoalReadBroker::open(&f.db, &jid).await.unwrap();
    let source = f.temp.path().join("repo0");
    std::fs::write(source.join("committed.txt"), "dirty later").unwrap();
    assert_eq!(
        broker
            .read(&f.repos[0], "committed.txt")
            .await
            .unwrap()
            .bytes,
        b"committed context"
    );
    assert!(broker.read(&f.repos[1], "committed.txt").await.is_err());
    assert!(broker.read(&f.repos[0], ".git/config").await.is_err());
    assert!(GoalReadBroker::open(&f.db, &jid).await.is_err()); // one-use snapshot
    sqlx::query("UPDATE jobs SET status='CANCELLED' WHERE id=?")
        .bind(&jid)
        .execute(f.db.pool())
        .await
        .unwrap();
    assert!(broker.read(&f.repos[0], "committed.txt").await.is_err());
    assert!(broker.list(&f.repos[0], ".").await.is_err());
    drop(broker);
    assert!(!f.dir.path().join("read-snapshots").join(&jid).exists());
}
#[tokio::test]
async fn goal_bridge_production_requires_live_readonly_job() {
    if std::env::var_os("ATM_TEST_PI_SOCKET").is_none() {
        return;
    }
    use atm_infrastructure::{pi_bridge::Bridge, readonly_git::GoalReadBroker};
    let f = Fixture::new().await;
    let (_task, jid) = running_goal_read_fixture(&f).await;
    let broker = GoalReadBroker::open(&f.db, &jid).await.unwrap();
    let bridge = Bridge::for_goal(broker, std::time::Duration::from_secs(30)).unwrap();
    assert_eq!(bridge.tool_names(), "atm_read,atm_list");
    bridge.verify_readable(&f.repos[0]).await.unwrap();
    assert!(bridge.verify_readable(&f.repos[1]).await.is_err());
    sqlx::query("UPDATE jobs SET status='CANCELLED' WHERE id=?")
        .bind(&jid)
        .execute(f.db.pool())
        .await
        .unwrap();
    assert!(bridge.verify_readable(&f.repos[0]).await.is_err());
    bridge.revoke().await.unwrap();
    assert!(!f.dir.path().join("read-snapshots").join(&jid).exists());
}

struct OwnedTestProcess(std::process::Child);
impl Drop for OwnedTestProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[tokio::test]
async fn real_goal_cancel_request_and_restart_retain_process_proof() {
    use atm_application::tasks::TaskCommand;
    use atm_infrastructure::{
        pi_rpc::ShutdownProof,
        process_identity::{RuntimeIdentity, StopObservation},
        readonly_git::GoalReadBroker,
    };
    use std::os::unix::process::CommandExt;
    let f = Fixture::new().await;
    let (task, jid) = running_goal_read_fixture_kind(&f, true).await;
    f.db.begin_pi_job_launch(&jid).await.unwrap();
    assert!(f.db.begin_pi_job_launch(&jid).await.is_err());
    let mut process = OwnedTestProcess(
        std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let identity = RuntimeIdentity::capture_owned(process.0.id() as i32).unwrap();
    f.db.persist_pi_job_identity(&jid, &identity).await.unwrap();
    assert!(f.db.persist_pi_job_identity(&jid, &identity).await.is_err());
    let t = f.db.get_task(&task).await.unwrap().item;
    let updated =
        f.db.stop_task(
            &task,
            TaskCommand {
                revision: t.revision,
                reason: None,
            },
            "cancel-pi",
        )
        .await
        .unwrap();
    assert_eq!(
        updated.status,
        atm_application::tasks::TaskStatus::GeneratingGoal
    );
    let pending: i64 = sqlx::query_scalar("SELECT cancel_requested FROM jobs WHERE id=?")
        .bind(&jid)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    assert_eq!(pending, 1);
    assert!(GoalReadBroker::open(&f.db, &jid).await.is_err());
    assert!(
        f.db.confirm_pi_job_stopped(&jid, ShutdownProof::Uncertain, true)
            .await
            .is_err()
    );
    assert!(
        f.db.confirm_pi_job_stopped(&jid, ShutdownProof::Stopped, false)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE jobs SET status='CANCELLED' WHERE id=?")
            .bind(&jid)
            .execute(f.db.pool())
            .await
            .is_err()
    );
    // Restart observes but never kills this still-live process or frees capacity.
    f.db.close().await;
    let reopened = Database::open(f.dir.path()).await.unwrap();
    let row: (String, i64) = sqlx::query_as("SELECT status,stopped_confirmed FROM jobs WHERE id=?")
        .bind(&jid)
        .fetch_one(reopened.pool())
        .await
        .unwrap();
    assert_eq!(row, ("INTERRUPTED".into(), 0));
    assert_eq!(identity.observe_stop(), StopObservation::Uncertain);
    process.0.kill().unwrap();
    process.0.wait().unwrap();
    assert_eq!(identity.observe_stop(), StopObservation::Stopped);
    reopened.close().await;
    let reopened = Database::open(f.dir.path()).await.unwrap();
    let row: (String, i64) = sqlx::query_as("SELECT status,stopped_confirmed FROM jobs WHERE id=?")
        .bind(&jid)
        .fetch_one(reopened.pool())
        .await
        .unwrap();
    assert_eq!(row, ("INTERRUPTED".into(), 1));
    reopened.close().await;
}

#[tokio::test]
async fn configured_real_goal_job_never_uses_fixture_or_ambient_provider() {
    use atm_application::settings::CredentialInput;
    use atm_infrastructure::catalog::CatalogError;
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await;
    let task =
        f.db.create_task(
            TaskCreate {
                title: "Real goal runtime test".into(),
                instructions: "Plan only".into(),
                project_id: f.project.clone(),
                repository_ids: vec![f.repos[0].clone()],
                execution: ExecutionSelection::SingleAgent {
                    agent_version_id: f.agent.clone(),
                },
                priority: Priority::Normal,
                start_mode: StartMode::Manual,
            },
            "real-goal-test",
        )
        .await
        .unwrap();
    assert!(matches!(
        f.db.start_goal_job(&task.id, task.revision, None, None, "no-runtime", false)
            .await,
        Err(CatalogError::RuntimeUnavailable)
    ));
    // Test-only inert executable/package. It implements version probing and
    // exits without inference, even if Unix socket binding is available on CI.
    let runtime = f.temp.path().join("test-runtime");
    let pkg = runtime.join("node_modules/@earendil-works/pi-coding-agent");
    std::fs::create_dir_all(pkg.join("dist/bundle")).unwrap();
    std::fs::write(pkg.join("package.json"),r#"{"name":"@earendil-works/pi-coding-agent","version":"1.12.0","bin":{"pi":"dist/bundle/cli.js"}}"#).unwrap();
    std::fs::write(pkg.join("dist/bundle/cli.js"), "// inert fixture").unwrap();
    std::fs::write(runtime.join("bridge.ts"), "// inert fixture").unwrap();
    let node = runtime.join("node");
    std::fs::write(
        &node,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then printf 'v24.24.0\n'; else exit 42; fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
    f.db.configure_pi_runtime(&node, &runtime).await.unwrap();
    assert!(matches!(
        f.db.start_goal_job(&task.id, task.revision, None, None, "no-credential", false)
            .await,
        Err(CatalogError::RuntimeUnavailable)
    ));
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    assert_eq!(before, 0);
    let provider: (String, i64) = sqlx::query_as("SELECT id,revision FROM providers LIMIT 1")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    f.db.set_provider_credential(
        &provider.0,
        CredentialInput {
            revision: provider.1,
            credential: "fixture-not-a-secret".into(),
        },
    )
    .await
    .unwrap();
    let job =
        f.db.start_goal_job(
            &task.id,
            task.revision,
            None,
            None,
            "real-runtime-failure",
            false,
        )
        .await
        .unwrap();
    let replay =
        f.db.start_goal_job(
            &task.id,
            task.revision,
            None,
            None,
            "real-runtime-failure",
            false,
        )
        .await
        .unwrap();
    assert_eq!(job.id, replay.id);
    let mut terminal = None;
    for _ in 0..400 {
        let value = f.db.get_goal_job(&job.id).await.unwrap();
        if !matches!(value.status.as_str(), "QUEUED" | "RUNNING") {
            terminal = Some(value);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let terminal = terminal.expect("inert test job should finish");
    assert!(matches!(terminal.status.as_str(), "FAILED" | "INTERRUPTED"));
    let kind: String = sqlx::query_scalar("SELECT runtime_kind FROM jobs WHERE id=?")
        .bind(&job.id)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    assert_eq!(kind, "pi");
    let current = f.db.get_task(&task.id).await.unwrap().item;
    assert!(current.current_goal.is_none());
    let secrets_in_job:i64=sqlx::query_scalar("SELECT count(*) FROM jobs WHERE request_json LIKE '%fixture-not-a-secret%' OR result_json LIKE '%fixture-not-a-secret%' OR error_code LIKE '%fixture-not-a-secret%'").fetch_one(f.db.pool()).await.unwrap();
    assert_eq!(secrets_in_job, 0);
}

#[tokio::test]
async fn chat_session_scope_history_and_readonly_fixture() {
    use atm_application::chat::{
        ChatMessageQuery, ChatSend, ChatSessionCreate, ChatSessionQuery, JobDetail,
    };
    use atm_infrastructure::catalog::CatalogError;
    let f = Fixture::new().await;
    let selection = |ids: Vec<String>| ChatSessionCreate {
        project_id: f.project.clone(),
        repository_ids: ids,
        agent_version_id: f.agent.clone(),
    };
    assert!(
        f.db.create_chat_session(
            selection(vec![f.repos[0].clone(), f.repos[0].clone()]),
            "chat-dup"
        )
        .await
        .is_err()
    );
    assert!(
        f.db.create_chat_session(
            selection(vec![f.repos[0].clone(), f.alias.clone()]),
            "chat-alias"
        )
        .await
        .is_err()
    );
    let s =
        f.db.create_chat_session(
            selection(vec![f.repos[0].clone(), f.repos[1].clone()]),
            "chat-create",
        )
        .await
        .unwrap();
    let same =
        f.db.create_chat_session(
            selection(vec![f.repos[1].clone(), f.repos[0].clone()]),
            "chat-create",
        )
        .await
        .unwrap();
    assert_eq!(s.id, same.id);
    assert!(
        f.db.create_chat_session(selection(vec![f.repos[2].clone()]), "chat-create")
            .await
            .is_err()
    );
    let count =
        f.db.list_chat_sessions(ChatSessionQuery {
            project_id: Some(f.project.clone()),
            cursor: None,
            limit: Some(1),
        })
        .await
        .unwrap()
        .items
        .len();
    assert_eq!(count, 1);
    assert!(matches!(
        f.db.start_chat_job(
            &s.id,
            ChatSend {
                text: "inspect".into()
            },
            "chat-real",
            false
        )
        .await,
        Err(CatalogError::RuntimeUnavailable)
    ));
    assert!(
        f.db.list_chat_messages(
            &s.id,
            ChatMessageQuery {
                before: None,
                limit: None
            }
        )
        .await
        .unwrap()
        .items
        .is_empty()
    );
    let job =
        f.db.start_chat_job(
            &s.id,
            ChatSend {
                text: "inspect".into(),
            },
            "chat-send",
            true,
        )
        .await
        .unwrap();
    let replay =
        f.db.start_chat_job(
            &s.id,
            ChatSend {
                text: "inspect".into(),
            },
            "chat-send",
            true,
        )
        .await
        .unwrap();
    assert_eq!(job.id, replay.id);
    assert!(
        f.db.start_chat_job(
            &s.id,
            ChatSend {
                text: "different".into()
            },
            "chat-send",
            true
        )
        .await
        .is_err()
    );
    for _ in 0..200 {
        if f.db.get_chat_job(&job.id).await.unwrap().status == "SUCCEEDED" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let result = f.db.get_chat_job(&job.id).await.unwrap();
    assert_eq!(result.status, "SUCCEEDED");
    assert!(
        result
            .result
            .unwrap()
            .content
            .contains("Development fixture only")
    );
    assert!(matches!(
        f.db.get_any_job(&job.id).await.unwrap(),
        JobDetail::Chat(_)
    ));
    let messages =
        f.db.list_chat_messages(
            &s.id,
            ChatMessageQuery {
                before: None,
                limit: None,
            },
        )
        .await
        .unwrap()
        .items;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[0].content, "inspect");
    assert_eq!(messages[1].role, "assistant");
    assert_eq!(messages[1].status, "completed");
    let page =
        f.db.list_chat_messages(
            &s.id,
            ChatMessageQuery {
                before: None,
                limit: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(page.items[0].sequence, 2);
    let earlier =
        f.db.list_chat_messages(
            &s.id,
            ChatMessageQuery {
                before: page.next_before,
                limit: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(earlier.items[0].sequence, 1);
    assert!(
        sqlx::query("UPDATE chat_sessions SET selected_repos_json='[]' WHERE id=?")
            .bind(&s.id)
            .execute(f.db.pool())
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE chat_messages SET content='rewritten' WHERE id=?")
            .bind(&messages[0].id)
            .execute(f.db.pool())
            .await
            .is_err()
    );
    let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    assert_eq!(tasks, 0);
    // Changing an existing repository's branch/config cannot silently expand
    // a session's fixed physical scope; the user must create a new session.
    git(&f.temp.path().join("repo0"), &["branch", "new-scope"]);
    sqlx::query(
        "UPDATE repositories SET default_branch='new-scope',revision=revision+1 WHERE id=?",
    )
    .bind(&f.repos[0])
    .execute(f.db.pool())
    .await
    .unwrap();
    assert!(matches!(
        f.db.start_chat_job(
            &s.id,
            ChatSend {
                text: "new scope?".into()
            },
            "chat-changed-scope",
            true
        )
        .await,
        Err(CatalogError::MaterialChanged)
    ));
    assert_eq!(
        f.db.list_chat_messages(
            &s.id,
            ChatMessageQuery {
                before: None,
                limit: None
            }
        )
        .await
        .unwrap()
        .items
        .len(),
        2
    );
}
#[tokio::test]
async fn chat_cancel_and_restart_preserve_pending_history() {
    use atm_application::chat::{ChatMessageQuery, ChatSessionCreate};
    let f = Fixture::new().await;
    let s =
        f.db.create_chat_session(
            ChatSessionCreate {
                project_id: f.project.clone(),
                repository_ids: vec![f.repos[0].clone()],
                agent_version_id: f.agent.clone(),
            },
            "chat-cancel-session",
        )
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    let jid = atm_domain::Id::new().to_string();
    let assistant = atm_domain::Id::new().to_string();
    // Explicit durable test setup, no real provider process.
    sqlx::query("INSERT INTO jobs(id,chat_session_id,kind,status,request_json,created_at,updated_at,runtime_kind) VALUES(?,?,'chat','QUEUED','{}',?,?,'pi')").bind(&jid).bind(&s.id).bind(&now).bind(&now).execute(f.db.pool()).await.unwrap();
    sqlx::query("INSERT INTO chat_messages(id,session_id,sequence,role,content,created_at,status,job_id) VALUES(?,?,1,'assistant','',?,'pending',?)").bind(&assistant).bind(&s.id).bind(&now).bind(&jid).execute(f.db.pool()).await.unwrap();
    let canceled = f.db.cancel_chat_job(&s.id, "chat-cancel").await.unwrap();
    assert_eq!(canceled.status, "CANCELLED");
    assert_eq!(
        f.db.cancel_chat_job(&s.id, "chat-cancel").await.unwrap().id,
        jid
    );
    assert!(
        sqlx::query("UPDATE chat_messages SET status='completed',content='late result' WHERE id=?")
            .bind(&assistant)
            .execute(f.db.pool())
            .await
            .is_err()
    );
    let second = atm_domain::Id::new().to_string();
    let assistant2 = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO jobs(id,chat_session_id,kind,status,request_json,created_at,updated_at,runtime_kind) VALUES(?,?,'chat','QUEUED','{}',?,?,'pi')").bind(&second).bind(&s.id).bind(&now).bind(&now).execute(f.db.pool()).await.unwrap();
    sqlx::query("INSERT INTO chat_messages(id,session_id,sequence,role,content,created_at,status,job_id) VALUES(?,?,2,'assistant','',?,'pending',?)").bind(&assistant2).bind(&s.id).bind(&now).bind(&second).execute(f.db.pool()).await.unwrap();
    sqlx::query("UPDATE jobs SET status='RUNNING' WHERE id=?")
        .bind(&second)
        .execute(f.db.pool())
        .await
        .unwrap();
    f.db.begin_pi_job_launch(&second).await.unwrap();
    f.db.close().await;
    let reopened = Database::open(f.dir.path()).await.unwrap();
    let history = reopened
        .list_chat_messages(
            &s.id,
            ChatMessageQuery {
                before: None,
                limit: None,
            },
        )
        .await
        .unwrap()
        .items;
    assert_eq!(history[0].status, "cancelled");
    assert_eq!(history[1].status, "interrupted");
    assert!(history[1].content.is_empty());
    let runtime: (String, i64) =
        sqlx::query_as("SELECT status,stopped_confirmed FROM jobs WHERE id=?")
            .bind(&second)
            .fetch_one(reopened.pool())
            .await
            .unwrap();
    assert_eq!(runtime, ("INTERRUPTED".into(), 0));
    assert!(sqlx::query("INSERT INTO jobs(id,chat_session_id,kind,status,request_json,created_at,updated_at,runtime_kind) VALUES(?,?,'chat','QUEUED','{}',?,?,'pi')").bind(atm_domain::Id::new().to_string()).bind(&s.id).bind(&now).bind(&now).execute(reopened.pool()).await.is_err());
}

#[tokio::test]
async fn chat_bridge_production_live_read_only_job() {
    use atm_application::chat::ChatSessionCreate;
    use atm_infrastructure::{pi_bridge::Bridge, readonly_git::ChatReadBroker};
    let f = Fixture::new().await;
    let source = f.temp.path().join("repo0");
    std::fs::write(source.join("context.txt"), "chat committed").unwrap();
    git(&source, &["add", "context.txt"]);
    commit(&source, "chat");
    let s =
        f.db.create_chat_session(
            ChatSessionCreate {
                project_id: f.project.clone(),
                repository_ids: vec![f.repos[0].clone()],
                agent_version_id: f.agent.clone(),
            },
            "chat-broker-session",
        )
        .await
        .unwrap();
    // Reuse the same canonical material builder in this isolated test fixture.
    let t =
        f.db.create_task(
            TaskCreate {
                title: "material fixture".into(),
                instructions: "chat context".into(),
                project_id: f.project.clone(),
                repository_ids: vec![f.repos[0].clone()],
                execution: ExecutionSelection::SingleAgent {
                    agent_version_id: f.agent.clone(),
                },
                priority: Priority::Normal,
                start_mode: StartMode::Manual,
            },
            "chat-material-fixture",
        )
        .await
        .unwrap();
    let (_, mut material) = f.db.resolve_goal_material(&t.id).await.unwrap();
    material.task_id = s.id.clone();
    let jid = atm_domain::Id::new().to_string();
    let user = atm_domain::Id::new().to_string();
    let assistant = atm_domain::Id::new().to_string();
    let now = Utc::now().to_rfc3339();
    let req = serde_json::json!({"sessionId":s.id,"userMessageId":user,"assistantMessageId":assistant,"material":material,"providerRevision":null,"history":[]});
    sqlx::query("INSERT INTO jobs(id,chat_session_id,kind,status,request_json,created_at,updated_at) VALUES(?,?,'chat','QUEUED',?,?,?)").bind(&jid).bind(&s.id).bind(req.to_string()).bind(&now).bind(&now).execute(f.db.pool()).await.unwrap();
    sqlx::query("INSERT INTO chat_messages(id,session_id,sequence,role,content,created_at,status,job_id) VALUES(?,?,1,'user','chat context',?,'completed',?)").bind(&user).bind(&s.id).bind(&now).bind(&jid).execute(f.db.pool()).await.unwrap();
    sqlx::query("INSERT INTO chat_messages(id,session_id,sequence,role,content,created_at,status,job_id) VALUES(?,?,2,'assistant','',?,'pending',?)").bind(&assistant).bind(&s.id).bind(&now).bind(&jid).execute(f.db.pool()).await.unwrap();
    sqlx::query("UPDATE jobs SET status='RUNNING' WHERE id=?")
        .bind(&jid)
        .execute(f.db.pool())
        .await
        .unwrap();
    let broker = ChatReadBroker::open_until(
        &f.db,
        &jid,
        tokio::time::Instant::now() + std::time::Duration::from_secs(30),
    )
    .await
    .unwrap();
    std::fs::write(source.join("context.txt"), "dirty").unwrap();
    assert_eq!(
        broker.read(&f.repos[0], "context.txt").await.unwrap().bytes,
        b"chat committed"
    );
    assert!(broker.read(&f.repos[1], "context.txt").await.is_err());
    if std::env::var_os("ATM_TEST_PI_SOCKET").is_some() {
        let bridge = Bridge::for_chat(broker, std::time::Duration::from_secs(30)).unwrap();
        assert_eq!(bridge.tool_names(), "atm_read,atm_list"); // even Developer selection
        bridge.verify_readable(&f.repos[0]).await.unwrap();
        assert!(bridge.verify_readable(&f.repos[1]).await.is_err());
        f.db.cancel_chat_job(&s.id, "chat-close").await.unwrap();
        assert!(bridge.verify_readable(&f.repos[0]).await.is_err());
        bridge.revoke().await.unwrap();
    } else {
        f.db.cancel_chat_job(&s.id, "chat-close").await.unwrap();
        assert!(broker.read(&f.repos[0], "context.txt").await.is_err());
        drop(broker);
    }
    assert_eq!(std::fs::read(source.join("context.txt")).unwrap(), b"dirty");
    assert_eq!(
        f.db.get_task(&t.id).await.unwrap().item.revision,
        t.revision
    );
}

#[tokio::test]
async fn workflow_plan_requires_provision_and_preserves_final_gate() {
    use atm_infrastructure::workflow::StepAdvance;
    let f = Fixture::new().await;
    let task = f
        .task(
            "plan",
            &f.project,
            vec![f.repos[0].clone()],
            Priority::Normal,
            StartMode::Auto,
        )
        .await;
    let c = f.db.claim_next(chrono::Utc::now()).await.unwrap().unwrap();
    assert_eq!(c.task_id, task.id);
    assert!(
        f.db.initialize_workflow(&c.id, &c.claim_token)
            .await
            .is_err()
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM step_runs").await, 0);
    assert!(matches!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    ));
    assert!(f.db.initialize_workflow(&c.id, "wrong").await.is_err());
    f.db.initialize_workflow(&c.id, &c.claim_token)
        .await
        .unwrap();
    assert!(
        f.db.initialize_workflow(&c.id, &c.claim_token)
            .await
            .is_err()
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM step_runs WHERE status='PENDING'"
        )
        .await,
        2
    );
    let (first, second) = tokio::join!(
        f.db.advance_workflow(&c.id, &c.claim_token),
        f.db.advance_workflow(&c.id, &c.claim_token),
    );
    let step = match (first.unwrap(), second.unwrap()) {
        (StepAdvance::Started(step), StepAdvance::Busy)
        | (StepAdvance::Busy, StepAdvance::Started(step)) => step,
        _ => panic!("exactly one start expected"),
    };
    assert_eq!(
        step.step.kind,
        atm_application::definitions::StepKind::Agent
    );
    assert_eq!(
        step.step.agent_version_id.as_deref(),
        Some(f.agent.as_str())
    );
    assert!(matches!(
        f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap(),
        StepAdvance::Busy
    ));
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    // Simulate a trusted runtime terminal callback; the real runtime owns this proof.
    sqlx::query("UPDATE step_runs SET status='PASSED',finished_at=? WHERE id=?")
        .bind(chrono::Utc::now().to_rfc3339())
        .bind(&step.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    let StepAdvance::Started(final_step) =
        f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("final step expected")
    };
    assert_eq!(
        final_step.step.kind,
        atm_application::definitions::StepKind::VerifyGoal
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='VERIFYING'"
        )
        .await,
        1
    );
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM tasks WHERE status='VERIFYING'").await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='COMPLETED'"
        )
        .await,
        0
    );
    assert!(matches!(
        f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap(),
        StepAdvance::Busy
    ));
}

#[tokio::test]
async fn workflow_required_failure_never_starts_verify_and_stale_claim_denied() {
    use atm_infrastructure::workflow::StepAdvance;
    let f = Fixture::new().await;
    f.task(
        "failed-step",
        &f.project,
        vec![f.repos[0].clone()],
        Priority::Normal,
        StartMode::Auto,
    )
    .await;
    let c = f.db.claim_next(chrono::Utc::now()).await.unwrap().unwrap();
    assert_eq!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    f.db.initialize_workflow(&c.id, &c.claim_token)
        .await
        .unwrap();
    assert!(f.db.advance_workflow(&c.id, "stale").await.is_err());
    let StepAdvance::Started(step) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("agent expected")
    };
    sqlx::query("UPDATE step_runs SET status='FAILED',failure_reason='TEST_FIXTURE',finished_at=? WHERE id=?")
        .bind(chrono::Utc::now().to_rfc3339()).bind(&step.id).execute(f.db.pool()).await.unwrap();
    assert!(matches!(
        f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap(),
        StepAdvance::Blocked
    ));
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM step_runs WHERE kind='verify_goal' AND status='PENDING'"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    sqlx::query("UPDATE executions SET status='STOPPING' WHERE id=?")
        .bind(&c.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    assert!(f.db.advance_workflow(&c.id, &c.claim_token).await.is_err());
}

#[tokio::test]
async fn supervised_agent_step_without_runtime_fails_closed_and_no_false_pass() {
    use atm_infrastructure::{step_runtime::AgentStepResult, workflow::StepAdvance};
    let f = Fixture::new().await;
    f.task(
        "agent-runtime",
        &f.project,
        vec![f.repos[0].clone()],
        Priority::Normal,
        StartMode::Auto,
    )
    .await;
    let c = f.db.claim_next(chrono::Utc::now()).await.unwrap().unwrap();
    assert_eq!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    f.db.initialize_workflow(&c.id, &c.claim_token)
        .await
        .unwrap();
    let StepAdvance::Started(step) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("agent expected")
    };
    assert!(sqlx::query("UPDATE step_runs SET runtime_kind='pi',session_id=?,launch_intent=1,stopped_confirmed=0 WHERE id=?").bind(atm_domain::Id::new().to_string()).bind(&step.id).execute(f.db.pool()).await.is_err());
    assert!(
        f.db.run_agent_step(&c.id, "foreign", &step.id)
            .await
            .is_err()
    );
    assert_eq!(
        f.db.run_agent_step(&c.id, &c.claim_token, &step.id)
            .await
            .unwrap(),
        AgentStepResult::Failed
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM step_runs WHERE status='FAILED' AND runtime_kind='pi' AND launch_intent=0 AND stopped_confirmed=1 AND failure_reason='AGENT_RUNTIME_UNAVAILABLE'").await, 1);
    assert!(
        f.db.run_agent_step(&c.id, &c.claim_token, &step.id)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
            .bind(&step.id)
            .execute(f.db.pool())
            .await
            .is_err()
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM step_runs WHERE kind='verify_goal' AND status='PENDING'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn supervised_agent_inert_process_has_no_model_success_and_preserves_identity() {
    use atm_application::settings::CredentialInput;
    use atm_infrastructure::{step_runtime::AgentStepResult, workflow::StepAdvance};
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await;
    let runtime = f.temp.path().join("step-test-runtime");
    let pkg = runtime.join("node_modules/@earendil-works/pi-coding-agent");
    std::fs::create_dir_all(pkg.join("dist/bundle")).unwrap();
    std::fs::write(pkg.join("package.json"),r#"{"name":"@earendil-works/pi-coding-agent","version":"1.12.0","bin":{"pi":"dist/bundle/cli.js"}}"#).unwrap();
    std::fs::write(pkg.join("dist/bundle/cli.js"), "// inert fixture").unwrap();
    std::fs::write(runtime.join("bridge.ts"), "// inert fixture").unwrap();
    let node = runtime.join("node");
    std::fs::write(&node, "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf 'v24.24.0\\n'; else IFS= read -r line; exit 42; fi\n").unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
    f.db.configure_pi_runtime(&node, &runtime).await.unwrap();
    let provider: (String, i64) = sqlx::query_as("SELECT id,revision FROM providers LIMIT 1")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    f.db.set_provider_credential(
        &provider.0,
        CredentialInput {
            revision: provider.1,
            credential: "fixture-step-not-real-key".into(),
        },
    )
    .await
    .unwrap();
    f.task(
        "inert-agent",
        &f.project,
        vec![f.repos[0].clone()],
        Priority::Normal,
        StartMode::Auto,
    )
    .await;
    let c = f.db.claim_next(chrono::Utc::now()).await.unwrap().unwrap();
    assert_eq!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    f.db.initialize_workflow(&c.id, &c.claim_token)
        .await
        .unwrap();
    let StepAdvance::Started(step) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("agent expected")
    };
    let (a, b) = tokio::join!(
        f.db.run_agent_step(&c.id, &c.claim_token, &step.id),
        f.db.run_agent_step(&c.id, &c.claim_token, &step.id)
    );
    assert!(
        matches!(
            (&a, &b),
            (Ok(AgentStepResult::Failed), Err(_)) | (Err(_), Ok(AgentStepResult::Failed))
        ),
        "{a:?} {b:?}"
    );
    let row: (i64,i64,Option<String>,String) = sqlx::query_as("SELECT launch_intent,stopped_confirmed,runtime_identity_json,failure_reason FROM step_runs WHERE id=?").bind(&step.id).fetch_one(f.db.pool()).await.unwrap();
    assert_eq!(row.1, 1);
    if std::env::var("ATM_TEST_PI_SOCKET").as_deref() == Ok("1") {
        assert_eq!(row.0, 1, "{row:?}");
        let identity: atm_infrastructure::process_identity::RuntimeIdentity =
            serde_json::from_str(row.2.as_ref().expect("actual spawned identity")).unwrap();
        assert_eq!(
            identity.observe_stop(),
            atm_infrastructure::process_identity::StopObservation::Stopped
        );
    } else if row.0 == 0 {
        assert_eq!(row.3, "AGENT_BRIDGE_UNAVAILABLE");
    }
    assert!(!row.3.contains("fixture-step-not-real-key"));
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM step_runs WHERE status='PASSED'"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn supervised_workflow_check_requires_actual_success_and_stops_without_unlocking() {
    use atm_infrastructure::step_runtime::AgentStepResult;
    let f = Fixture::new().await;
    let (c, step, _, _) = check_fixture(&f, "exit 7", 60).await;
    let (a, b) = tokio::join!(
        f.db.run_check_step(&c.id, &c.claim_token, &step),
        f.db.run_check_step(&c.id, &c.claim_token, &step)
    );
    assert!(
        matches!(
            (&a, &b),
            (Ok(AgentStepResult::Failed), Err(_)) | (Err(_), Ok(AgentStepResult::Failed))
        ),
        "{a:?} {b:?}"
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM step_runs WHERE status='FAILED' AND kind='check'"
        )
        .await,
        1
    );
    // FINISHED means the container exited and its result was captured, not
    // that the check passed. Exit 7 must remain FINISHED with real evidence.
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM sandbox_jobs WHERE stopped_confirmed=1 AND ((status='FINISHED' AND exit_code=7 AND error_code IS NULL AND truncated=0 AND stdout_hash IS NOT NULL AND stderr_hash IS NOT NULL) OR (status='FAILED' AND error_code IS NOT NULL))"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    assert!(
        f.db.run_check_step(&c.id, &c.claim_token, &step)
            .await
            .is_err()
    );
    if std::env::var("ATM_TEST_DOCKER").as_deref() == Ok("1") {
        assert_eq!(
            count(
                &f.db,
                "SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND exit_code=7 AND stopped_confirmed=1 AND error_code IS NULL AND truncated=0 AND stdout_hash IS NOT NULL AND stderr_hash IS NOT NULL"
            )
            .await,
            1
        );
    }
}

#[tokio::test]
async fn supervised_workflow_check_pass_requires_real_container_evidence() {
    use atm_infrastructure::step_runtime::AgentStepResult;
    let f = Fixture::new().await;
    let (c, step, _, _) = check_fixture(&f, "test -f ok", 60).await;
    let result =
        f.db.run_check_step(&c.id, &c.claim_token, &step)
            .await
            .unwrap();
    if std::env::var("ATM_TEST_DOCKER").as_deref() == Ok("1") {
        assert_eq!(result, AgentStepResult::Passed);
        assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND stopped_confirmed=1 AND exit_code=0 AND stdout_hash IS NOT NULL AND stderr_hash IS NOT NULL").await,1);
    } else if result == AgentStepResult::Passed {
        assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND stopped_confirmed=1 AND exit_code=0").await,1);
    } else {
        assert_eq!(result, AgentStepResult::Failed);
    }
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='COMPLETED'"
        )
        .await,
        0
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
}

#[tokio::test]
async fn tester_broker_check_id_only_and_actual_result() {
    use atm_application::{
        catalog::{CheckInput, PatchRepository},
        definitions::TESTER_POLICY,
    };
    use atm_infrastructure::{broker::BrokerError, pi_bridge::Bridge};
    let f = Fixture::new().await;
    let orig = f.db.get_repository(&f.repos[0]).await.unwrap().item;
    let repo =
        f.db.patch_repository(
            &orig.id,
            PatchRepository {
                name: orig.name,
                path: orig.canonical_path,
                default_branch: orig.default_branch,
                revision: orig.revision,
                checks: vec![CheckInput {
                    id: None,
                    argv: vec!["sh".into(), "-c".into(), "test -f src/file".into()],
                    cwd_relative: ".".into(),
                    timeout_seconds: 10,
                    expected_exit_code: 0,
                    required: true,
                }],
            },
        )
        .await
        .unwrap();
    let id = repo.checks[0].id.clone();
    let (c, step) = broker_fixture(&f, 0, TESTER_POLICY, ".").await;
    let b =
        f.db.open_tool_broker(&c.id, &c.claim_token, &step)
            .await
            .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    assert!(matches!(
        b.run_check("sh -c true", deadline, None).await,
        Err(BrokerError::ScopeDenied)
    ));
    assert!(matches!(
        b.run_check(&atm_domain::Id::new().to_string(), deadline, None)
            .await,
        Err(BrokerError::ScopeDenied)
    ));
    let result = b.run_check(&id, deadline, None).await.unwrap();
    assert!(result.stopped_confirmed);
    if std::env::var("ATM_TEST_DOCKER").as_deref() == Ok("1") {
        assert!(result.passed, "{result:?}");
    }
    if std::env::var("ATM_TEST_PI_SOCKET").as_deref() == Ok("1") {
        let bridge = Bridge::for_execution(
            b.clone(),
            &atm_domain::Id::new().to_string(),
            std::time::Duration::from_secs(60),
        )
        .unwrap();
        assert_eq!(bridge.tool_names(), "atm_read,atm_list,atm_run_check");
        bridge.verify_readable(&f.repos[0]).await.unwrap();
        assert!(
            bridge
                .run_approved_check(&atm_domain::Id::new().to_string())
                .await
                .is_err()
        );
        let result = bridge.run_approved_check(&id).await.unwrap();
        assert!(result.stopped_confirmed);
        if std::env::var("ATM_TEST_DOCKER").as_deref() == Ok("1") {
            assert!(result.passed, "{result:?}");
        }
        bridge.revoke().await.unwrap();
        assert_eq!(count(&f.db, "SELECT count(*) FROM sandbox_jobs").await, 2);
    }
    let (dev, dev_step) = broker_fixture(&f, 1, DEVELOPER_POLICY, ".").await;
    let dev_b =
        f.db.open_tool_broker(&dev.id, &dev.claim_token, &dev_step)
            .await
            .unwrap();
    assert!(matches!(
        dev_b.run_check(&id, deadline, None).await,
        Err(BrokerError::ScopeDenied)
    ));
    if std::env::var("ATM_TEST_PI_SOCKET").as_deref() == Ok("1") {
        let bridge = Bridge::for_execution(
            dev_b,
            &atm_domain::Id::new().to_string(),
            std::time::Duration::from_secs(30),
        )
        .unwrap();
        assert!(!bridge.tool_names().contains("atm_run_check"));
        assert!(bridge.run_approved_check(&id).await.is_err());
        bridge.revoke().await.unwrap();
    }
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM sandbox_jobs").await,
        if std::env::var("ATM_TEST_PI_SOCKET").as_deref() == Ok("1") {
            2
        } else {
            1
        }
    );
}

#[tokio::test]
async fn supervised_workflow_check_stop_cancels_owned_container() {
    if std::env::var("ATM_TEST_DOCKER").as_deref() != Ok("1") {
        return;
    }
    use atm_infrastructure::step_runtime::AgentStepResult;
    let f = Fixture::new().await;
    let (c, step, _, _) = check_fixture(&f, "sleep 60", 90).await;
    let db = f.db.clone();
    let eid = c.id.clone();
    let claim = c.claim_token.clone();
    let sid = step.clone();
    let worker = tokio::spawn(async move { db.run_check_step(&eid, &claim, &sid).await });
    let mut running = false;
    for _ in 0..400 {
        if count(
            &f.db,
            "SELECT count(*) FROM sandbox_jobs WHERE status='RUNNING'",
        )
        .await
            == 1
        {
            running = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(running, "actual owned container didn't start");
    // Trusted coordinator request transition, not a simulated container result.
    {
        let _gate = f.db.exclusive_tool_gate().await;
        let mut tx = f.db.begin().await.unwrap();
        sqlx::query("UPDATE executions SET status='STOPPING' WHERE id=? AND claim_token=?")
            .bind(&c.id)
            .bind(&c.claim_token)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE tasks SET status='STOPPING' WHERE id=?")
            .bind(&c.task_id)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result, AgentStepResult::Cancelled);
    assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE cancel_requested=1 AND stopped_confirmed=1 AND status='FAILED'").await,1);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
}

#[tokio::test]
async fn active_stop_fences_claim_and_retry_uses_fresh_workspace() {
    use atm_application::tasks::{TaskCommand, TaskStatus};
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    let task = f
        .task(
            "stop-active",
            &f.project,
            vec![f.repos[0].clone()],
            Priority::Normal,
            StartMode::Auto,
        )
        .await;
    let c = f.db.claim_next(Utc::now()).await.unwrap().unwrap();
    let current = f.db.get_task(&task.id).await.unwrap().item;
    let cmd = TaskCommand {
        revision: current.revision,
        reason: None,
    };
    let stopped =
        f.db.stop_task(&task.id, cmd.clone(), "stop-active")
            .await
            .unwrap();
    assert_eq!(stopped.status, TaskStatus::Stopping);
    let replay = f.db.stop_task(&task.id, cmd, "stop-active").await.unwrap();
    assert_eq!(replay.revision, stopped.revision);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert!(
        f.db.queue_command(
            &task.id,
            TaskCommand {
                revision: stopped.revision,
                reason: None
            },
            "early-retry",
            true
        )
        .await
        .is_err()
    );
    assert_eq!(
        f.db.execute_claim(c).await.unwrap(),
        ExecutionOutcome::Stopped
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
    let current = f.db.get_task(&task.id).await.unwrap().item;
    assert_eq!(current.status, TaskStatus::Stopped);
    f.db.queue_command(
        &task.id,
        TaskCommand {
            revision: current.revision,
            reason: None,
        },
        "retry-fresh",
        true,
    )
    .await
    .unwrap();
    let second = f.db.claim_next(Utc::now()).await.unwrap().unwrap();
    assert_eq!(second.run_number, 2);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='STOPPED'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(DISTINCT workspace_path) FROM execution_repositories"
        )
        .await,
        2
    );
}

#[tokio::test]
async fn coordinator_real_missing_runtime_failure_is_not_completion() {
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    f.task(
        "run-fail",
        &f.project,
        vec![f.repos[0].clone()],
        Priority::Normal,
        StartMode::Auto,
    )
    .await;
    assert!(f.db.claim_ready_work(Utc::now()).await.unwrap().is_none());
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
    // Inject exact internal claim in test to exercise actual coordinator without a provider.
    let c = f.db.claim_next(Utc::now()).await.unwrap().unwrap();
    assert_eq!(
        f.db.execute_claim(c).await.unwrap(),
        ExecutionOutcome::Failed
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='FAILED' AND stopped_confirmed=1"
        )
        .await,
        1
    );
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM tasks WHERE status='COMPLETED'").await,
        0
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
}

#[tokio::test]
async fn coordinator_check_only_real_runner_never_completes_without_verifier() {
    use atm_application::tasks::{TaskCommand, TaskStatus};
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    let (c, _, _) = approved_check_claim_with_criterion(&f, "test -f ok", 60, Some("true")).await;
    let task_id = c.task_id.clone();
    let result = f.db.execute_claim(c).await.unwrap();
    if std::env::var("ATM_TEST_DOCKER").as_deref() == Ok("1") {
        assert_eq!(result, ExecutionOutcome::AwaitingAcceptance);
        assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND exit_code=0 AND stopped_confirmed=1").await,3);
        assert_eq!(count(&f.db, "SELECT count(*) FROM evidence WHERE type='command' AND result='pass' AND source='trusted_verifier'").await,2);
        assert_eq!(
            count(
                &f.db,
                "SELECT count(*) FROM criterion_evidence WHERE criterion_id='final-check'"
            )
            .await,
            2
        );
        assert_eq!(count(&f.db, "SELECT count(*) FROM executions WHERE candidate_digest IS NOT NULL AND workspace_digest IS NOT NULL").await,1);
        assert_eq!(
            count(
                &f.db,
                "SELECT count(*) FROM step_runs WHERE kind='verify_goal' AND status='RUNNING'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                &f.db,
                "SELECT count(*) FROM executions WHERE status='AWAITING_ACCEPTANCE' AND stopped_confirmed=1"
            )
            .await,
            1
        );
        assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
        let task = f.db.get_task(&task_id).await.unwrap().item;
        assert_eq!(task.status, TaskStatus::AwaitingAcceptance);
        let stopped =
            f.db.stop_task(
                &task_id,
                TaskCommand {
                    revision: task.revision,
                    reason: None,
                },
                "idle-stop",
            )
            .await
            .unwrap();
        assert_eq!(stopped.status, TaskStatus::Stopped);
        assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
    } else {
        assert!(matches!(
            result,
            ExecutionOutcome::Failed | ExecutionOutcome::Blocked
        ));
    }
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM tasks WHERE status='COMPLETED'").await,
        0
    );
}

#[tokio::test]
async fn coordinator_operator_stop_cancels_real_check_and_releases_only_after_proof() {
    if std::env::var("ATM_TEST_DOCKER").as_deref() != Ok("1") {
        return;
    }
    use atm_application::tasks::{TaskCommand, TaskStatus};
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    let (c, _, _) = approved_check_claim_fixture(&f, "sleep 60", 90).await;
    let task_id = c.task_id.clone();
    let db = f.db.clone();
    let worker = tokio::spawn(async move { db.execute_claim(c).await });
    let mut running = false;
    for _ in 0..400 {
        if count(
            &f.db,
            "SELECT count(*) FROM sandbox_jobs WHERE status='RUNNING'",
        )
        .await
            == 1
        {
            running = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(running);
    let task = f.db.get_task(&task_id).await.unwrap().item;
    let stop =
        f.db.stop_task(
            &task_id,
            TaskCommand {
                revision: task.revision,
                reason: None,
            },
            "active-check-stop",
        )
        .await
        .unwrap();
    assert_eq!(stop.status, TaskStatus::Stopping);
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result, ExecutionOutcome::Stopped);
    assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE stopped_confirmed=1 AND cancel_requested=1 AND status='FAILED'").await,1);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='STOPPED' AND stopped_confirmed=1"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
}

#[tokio::test]
async fn actual_coordinator_keeps_queue_without_runtime_and_shuts_down() {
    let f = Fixture::new().await;
    f.task(
        "background-not-ready",
        &f.project,
        vec![f.repos[0].clone()],
        Priority::Normal,
        StartMode::Auto,
    )
    .await;
    let (stop, worker) = f.db.start_coordinator();
    let mut reason = false;
    for _ in 0..100 {
        if count(&f.db,"SELECT count(*) FROM queue_entries WHERE enabled=1 AND blocked_reason='RUNTIME_UNAVAILABLE'").await==1{reason=true;break;}
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(reason);
    assert_eq!(count(&f.db, "SELECT count(*) FROM executions").await, 0);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
    stop.send_replace(true);
    tokio::time::timeout(std::time::Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn coordinator_unknown_agent_identity_retains_lock_after_stop() {
    use atm_application::tasks::{TaskCommand, TaskStatus};
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    let (c, step) = broker_fixture(&f, 0, DEVELOPER_POLICY, ".").await;
    // Model the durable crash window after intent but before observed identity;
    // no fake process-exit proof is inserted.
    sqlx::query("UPDATE step_runs SET runtime_kind='pi',session_id=? WHERE id=?")
        .bind(atm_domain::Id::new().to_string())
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE step_runs SET launch_intent=1,stopped_confirmed=0 WHERE id=?")
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    let task = f.db.get_task(&c.task_id).await.unwrap().item;
    let stopped =
        f.db.stop_task(
            &task.id,
            TaskCommand {
                revision: task.revision,
                reason: None,
            },
            "unknown-step-stop",
        )
        .await
        .unwrap();
    assert_eq!(stopped.status, TaskStatus::Stopping);
    assert_eq!(
        f.db.execute_claim(c).await.unwrap(),
        ExecutionOutcome::Interrupted
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='INTERRUPTED' AND stopped_confirmed=0"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    let current = f.db.get_task(&task.id).await.unwrap().item;
    assert_eq!(current.status, TaskStatus::Interrupted);
    assert!(
        f.db.queue_command(
            &task.id,
            TaskCommand {
                revision: current.revision,
                reason: None
            },
            "unknown-no-retry",
            true
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn verifier_manifest_covers_ignored_modes_and_rejects_out_of_scope() {
    use atm_infrastructure::{broker::WriteExpectation, workflow::StepAdvance};
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await;
    let (c, step) = broker_fixture(&f, 0, DEVELOPER_POLICY, "src").await;
    let root = &c.repositories[0].workspace_path;
    let rid = &f.repos[0];
    let b =
        f.db.open_tool_broker(&c.id, &c.claim_token, &step)
            .await
            .unwrap();
    let file = b.read(rid, "src/file").await.unwrap();
    b.write(
        rid,
        "src/file",
        b"updated".to_vec(),
        WriteExpectation::Sha256(file.sha256),
    )
    .await
    .unwrap();
    b.write(rid, "src/new", b"new".to_vec(), WriteExpectation::Absent)
        .await
        .unwrap();
    b.write(
        rid,
        "src/.gitignore",
        b"ignored.tmp\n".to_vec(),
        WriteExpectation::Absent,
    )
    .await
    .unwrap();
    b.write(
        rid,
        "src/ignored.tmp",
        b"ignored but in digest".to_vec(),
        WriteExpectation::Absent,
    )
    .await
    .unwrap();
    // Seed previous step only to test the trusted verifier, not a fake production inference.
    sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    let verify = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'verify_goal',1,'verify_goal','PENDING')").bind(&verify).bind(&c.id).execute(f.db.pool()).await.unwrap();
    let StepAdvance::Started(gate) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify expected")
    };
    assert_eq!(gate.id, verify);
    let first =
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap();
    assert_eq!(
        first.workspace_digest,
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap()
            .workspace_digest
    );
    for p in ["src/new", "src/file", "src/ignored.tmp"] {
        assert!(first.changes.iter().any(|v| v.path == p));
    }
    let recorded =
        f.db.record_candidate_manifest(&c.id, &c.claim_token, &verify)
            .await
            .unwrap();
    assert_eq!(recorded.workspace_digest, first.workspace_digest);
    let ar: (String, String, i64) =
        sqlx::query_as("SELECT relative_path,sha256,byte_size FROM artifacts WHERE id=?")
            .bind(&recorded.artifact_id)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    let bytes = std::fs::read(f.dir.path().join("artifacts").join(&ar.0)).unwrap();
    assert_eq!(atm_application::definitions::text_hash(&bytes), ar.1);
    assert_eq!(bytes.len() as i64, ar.2);
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("ignored but in digest")
    );
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM criterion_evidence").await,
        0
    );
    assert!(
        sqlx::query("UPDATE execution_repositories SET base_manifest_hash=? WHERE execution_id=?")
            .bind("b".repeat(64))
            .bind(&c.id)
            .execute(f.db.pool())
            .await
            .is_err()
    );
    std::fs::set_permissions(root.join("src/new"), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_ne!(
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap()
            .workspace_digest,
        first.workspace_digest
    );
    std::fs::write(root.join("src2/untracked"), "outside").unwrap();
    std::fs::set_permissions(
        root.join("src2/untracked"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert!(
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .is_err()
    );
    std::fs::remove_file(root.join("src2/untracked")).unwrap();
    let pointer = std::fs::read(root.join(".git")).unwrap();
    std::fs::write(root.join(".git"), "gitdir: /tmp/unapproved\n").unwrap();
    assert!(
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .is_err()
    );
    std::fs::write(root.join(".git"), pointer).unwrap();
    std::os::unix::fs::symlink("../src2/secret", root.join("src/link")).unwrap();
    assert!(
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .is_err()
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='COMPLETED'"
        )
        .await,
        0
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(
        std::fs::read(f.temp.path().join("repo0/src/file")).unwrap(),
        b"original"
    );
}
#[tokio::test]
async fn verifier_manifest_compares_all_repos_to_pinned_raw_base() {
    use atm_infrastructure::workflow::StepAdvance;
    let f = Fixture::new().await;
    let (c, first, _, _) = check_fixture(&f, "true", 60).await;
    sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
        .bind(&first)
        .execute(f.db.pool())
        .await
        .unwrap();
    let verify = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'verify',1,'verify_goal','PENDING')").bind(&verify).bind(&c.id).execute(f.db.pool()).await.unwrap();
    let StepAdvance::Started(gate) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify")
    };
    assert_eq!(gate.id, verify);
    let original =
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap();
    assert!(original.changes.is_empty());
    for repo in &c.repositories {
        std::fs::write(
            repo.workspace_path.join("src/ok"),
            format!("changed-{}", repo.repository_id),
        )
        .unwrap();
    }
    let source = f.temp.path().join("repo0");
    std::fs::write(source.join("src/ok"), "source-only").unwrap();
    git(&source, &["add", "."]);
    commit(&source, "source drift");
    let changed =
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap();
    assert_eq!(changed.changes.len(), 2);
    assert_ne!(changed.workspace_digest, original.workspace_digest);
    std::fs::remove_file(c.repositories[0].workspace_path.join("src/ok")).unwrap();
    assert!(
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap()
            .changes
            .iter()
            .any(|v| v.kind == "deleted")
    );
}

#[tokio::test]
async fn final_verifier_required_criterion_failure_is_not_completion() {
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    let (c, _, _) = approved_check_claim_with_criterion(&f, "true", 60, Some("exit 7")).await;
    let outcome = f.db.execute_claim(c).await.unwrap();
    if std::env::var("ATM_TEST_DOCKER").as_deref() == Ok("1") {
        assert_eq!(outcome, ExecutionOutcome::Blocked);
        assert_eq!(count(&f.db,"SELECT count(*) FROM evidence WHERE type='command' AND result='fail' AND source='trusted_verifier'").await,1);
        assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND exit_code=7 AND stopped_confirmed=1").await,1);
        assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    } else {
        assert!(matches!(
            outcome,
            ExecutionOutcome::Blocked | ExecutionOutcome::Failed
        ));
    }
    assert_eq!(count(&f.db,"SELECT count(*) FROM executions WHERE candidate_digest IS NOT NULL OR status='COMPLETED'").await,0);
}

#[tokio::test]
async fn final_verifier_scope_can_snapshot_only_required_check_ids() {
    use atm_infrastructure::workflow::StepAdvance;
    let f = Fixture::new().await;
    let (c, first, required, optional) = check_fixture(&f, "true", 60).await;
    sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
        .bind(&first)
        .execute(f.db.pool())
        .await
        .unwrap();
    let verify = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'verify',1,'verify_goal','PENDING')")
        .bind(&verify).bind(&c.id).execute(f.db.pool()).await.unwrap();
    let StepAdvance::Started(gate) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify")
    };
    assert_eq!(gate.id, verify);
    let manifest =
        f.db.record_candidate_manifest(&c.id, &c.claim_token, &verify)
            .await
            .unwrap();
    assert!(
        f.db.prepare_approved_check(&c.id, &c.claim_token, &verify, &optional)
            .await
            .is_err()
    );
    assert!(
        f.db.prepare_approved_check(&c.id, "wrong", &verify, &required)
            .await
            .is_err()
    );
    let prepared =
        f.db.prepare_approved_check(&c.id, &c.claim_token, &verify, &required)
            .await
            .unwrap();
    assert!(
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .is_err()
    );
    assert!(
        f.db.request_cancel_sandbox_job(&c.id, &c.claim_token, &prepared.id)
            .await
            .unwrap()
    );
    assert_eq!(
        f.db.collect_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap()
            .workspace_digest,
        manifest.workspace_digest
    );
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM evidence WHERE type='command'").await,
        0
    );
    assert_eq!(count(&f.db,"SELECT count(*) FROM executions WHERE candidate_digest IS NOT NULL OR status='COMPLETED'").await,0);
}

#[tokio::test]
async fn supervised_reviewer_structured_rpc_fixture_requires_real_scope_and_stop_proof() {
    use atm_application::{
        definitions::{REVIEWER_POLICY, text_hash},
        settings::CredentialInput,
    };
    use atm_infrastructure::step_runtime::AgentStepResult;
    use std::os::unix::fs::PermissionsExt;
    for rationale in ["matches_criterion", "missing_test"] {
        let f = Fixture::new().await;
        let (c, step) = broker_fixture(&f, 0, REVIEWER_POLICY, "src").await;
        let runtime = f.temp.path().join("review-test-runtime");
        let pkg = runtime.join("node_modules/@earendil-works/pi-coding-agent");
        std::fs::create_dir_all(pkg.join("dist/bundle")).unwrap();
        std::fs::write(pkg.join("package.json"),r#"{"name":"@earendil-works/pi-coding-agent","version":"1.12.0","bin":{"pi":"dist/bundle/cli.js"}}"#).unwrap();
        std::fs::write(pkg.join("dist/bundle/cli.js"), "// protocol fixture").unwrap();
        std::fs::write(runtime.join("bridge.ts"), "// protocol fixture").unwrap();
        let answer=serde_json::json!({"assessments":[{"criterionId":"manual","rationale":rationale,"references":[{"repositoryId":f.repos[0],"path":"src/file","sha256":text_hash(b"original")}]}]}).to_string();
        // Test-only RPC process, never a provider. It is actually started,
        // handshaken, awaited, and stopped through the production supervisor.
        // Use POSIX shell builtins only. In particular, /usr/bin/python3 on
        // macOS can be an Xcode launcher and is not safe for the 5s version probe.
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then printf 'v24.24.0\n'; exit 0; fi
n=0
while IFS= read -r line; do
    n=$((n+1))
    case "$n:$line" in
        1:*'"id":"atm-1"'*'"type":"get_state"'*)
            printf '%s\n' '{{"type":"response","id":"atm-1","command":"get_state","success":true,"data":{{"model":{{"provider":"openai","id":"gpt-5.2"}},"isStreaming":false,"isCompacting":false,"pendingMessageCount":0}}}}';;
        2:*'"id":"atm-2"'*'"type":"prompt"'*)
            printf '%s\n' '{{"type":"response","id":"atm-2","command":"prompt","success":true,"data":{{"disposition":"started"}}}}' '{{"type":"message_end","message":{{"role":"assistant","stopReason":"stop"}}}}' '{{"type":"agent_settled","aborted":false}}';;
        3:*'"id":"atm-3"'*'"type":"get_state"'*)
            printf '%s\n' '{{"type":"response","id":"atm-3","command":"get_state","success":true,"data":{{"model":{{"provider":"openai","id":"gpt-5.2"}},"isStreaming":false,"isCompacting":false,"pendingMessageCount":0}}}}';;
        4:*'"id":"atm-4"'*'"type":"get_last_assistant_text"'*)
            printf '%s\n' '{{"type":"response","id":"atm-4","command":"get_last_assistant_text","success":true,"data":{{"text":{}}}}}';;
        *) exit 3;;
    esac
done
"#,
            serde_json::to_string(&answer).unwrap()
        );
        let node = runtime.join("node");
        std::fs::write(&node, script).unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        f.db.configure_pi_runtime(&node, &runtime).await.unwrap();
        let provider: (String, i64) = sqlx::query_as("SELECT id,revision FROM providers LIMIT 1")
            .fetch_one(f.db.pool())
            .await
            .unwrap();
        f.db.set_provider_credential(
            &provider.0,
            CredentialInput {
                revision: provider.1,
                credential: "review-fixture-not-real-key".into(),
            },
        )
        .await
        .unwrap();
        let result =
            f.db.run_agent_step(&c.id, &c.claim_token, &step)
                .await
                .unwrap();
        let launched: i64 = sqlx::query_scalar("SELECT launch_intent FROM step_runs WHERE id=?")
            .bind(&step)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
        if std::env::var("ATM_TEST_PI_SOCKET").as_deref() == Ok("1") || launched == 1 {
            assert_eq!(
                result,
                if rationale == "matches_criterion" {
                    AgentStepResult::Passed
                } else {
                    AgentStepResult::Blocked
                }
            );
            let row:(String,String,String)=sqlx::query_as("SELECT e.result,e.source,e.workspace_digest FROM evidence e WHERE e.step_run_id=? AND e.type='review'").bind(&step).fetch_one(f.db.pool()).await.unwrap();
            assert_eq!(
                row.0,
                if rationale == "matches_criterion" {
                    "pass"
                } else {
                    "fail"
                }
            );
            assert_eq!(row.1, "structured_reviewer");
            assert_eq!(row.2.len(), 64);
        } else {
            assert!(matches!(
                result,
                AgentStepResult::Failed | AgentStepResult::Blocked
            ));
            assert_eq!(
                count(&f.db, "SELECT count(*) FROM evidence WHERE type='review'").await,
                0
            );
        }
        assert_eq!(
            count(
                &f.db,
                "SELECT count(*) FROM executions WHERE status='COMPLETED'"
            )
            .await,
            0
        );
        assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    }
}

async fn manual_candidate_fixture(
    f: &Fixture,
) -> (
    atm_infrastructure::scheduler::Claim,
    atm_application::tasks::AcceptanceDetail,
) {
    use atm_infrastructure::{coordinator::ExecutionOutcome, workflow::StepAdvance};
    let (c, step) = broker_fixture(f, 0, DEVELOPER_POLICY, "src").await;
    // Seed only the predecessor in this fixture; final candidate proof is real.
    sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    let verify = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'verify_goal',1,'verify_goal','PENDING')").bind(&verify).bind(&c.id).execute(f.db.pool()).await.unwrap();
    let StepAdvance::Started(gate) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify expected")
    };
    assert_eq!(verify, gate.id);
    assert!(
        f.db.run_candidate_checks(&c.id, &c.claim_token, &verify, 30)
            .await
            .unwrap()
    );
    assert_eq!(
        f.db.publish_verified_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap(),
        ExecutionOutcome::AwaitingAcceptance
    );
    let detail = f.db.get_acceptance(&c.task_id).await.unwrap();
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(detail.pending_criteria.len(), 1);
    assert_eq!(detail.pending_criteria[0].id, "manual");
    assert_eq!(detail.evidence.len(), 1);
    (c, detail)
}
#[tokio::test]
async fn acceptance_exact_digest_stale_file_artifact_and_idempotent_completion() {
    use atm_application::tasks::{AcceptanceCommand, AcceptanceDecision, TaskStatus};
    let f = Fixture::new().await;
    let (c, detail) = manual_candidate_fixture(&f).await;
    let cmd = AcceptanceCommand {
        revision: detail.revision,
        execution_id: detail.execution_id.clone(),
        goal_hash: detail.goal_hash.clone(),
        candidate_digest: detail.candidate_digest.clone(),
        decision: AcceptanceDecision::Accept,
        reason: None,
    };
    let mut bad = cmd.clone();
    bad.revision -= 1;
    assert!(
        f.db.decide_candidate(&c.task_id, bad, "wrong-revision")
            .await
            .is_err()
    );
    let mut bad = cmd.clone();
    bad.candidate_digest = "a".repeat(64);
    assert!(
        f.db.decide_candidate(&c.task_id, bad, "wrong-digest")
            .await
            .is_err()
    );
    let path = c.repositories[0].workspace_path.join("src/file");
    std::fs::write(&path, b"tampered").unwrap();
    assert!(f.db.get_acceptance(&c.task_id).await.is_err());
    assert!(
        f.db.decide_candidate(&c.task_id, cmd.clone(), "stale-workspace")
            .await
            .is_err()
    );
    std::fs::write(&path, b"original").unwrap();
    let artifact = f
        .dir
        .path()
        .join("artifacts")
        .join(&c.id)
        .join(format!("{}.json", detail.evidence[0].artifact_id));
    let bytes = std::fs::read(&artifact).unwrap();
    std::fs::write(&artifact, b"tampered").unwrap();
    assert!(
        f.db.decide_candidate(&c.task_id, cmd.clone(), "stale-artifact")
            .await
            .is_err()
    );
    std::fs::write(&artifact, bytes).unwrap();
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM manual_acceptances").await,
        0
    );
    assert!(
        f.db.open_tool_broker(&c.id, &c.claim_token, "invalid")
            .await
            .is_err()
    );
    let (a, b) = tokio::join!(
        f.db.decide_candidate(&c.task_id, cmd.clone(), "accept-exact"),
        f.db.decide_candidate(&c.task_id, cmd.clone(), "accept-exact")
    );
    assert_eq!(a.unwrap().status, TaskStatus::Completed);
    assert_eq!(b.unwrap().status, TaskStatus::Completed);
    assert_eq!(
        f.db.decide_candidate(&c.task_id, cmd, "accept-exact")
            .await
            .unwrap()
            .progress_percent,
        100
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM manual_acceptances WHERE decision='accept'"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db,"SELECT count(*) FROM criterion_evidence c JOIN evidence e ON e.id=c.evidence_id WHERE c.criterion_id='manual' AND e.type='manual' AND e.result='pass'").await,1);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM step_runs WHERE kind='verify_goal' AND status='PASSED'"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
}
#[tokio::test]
async fn acceptance_rejection_retains_locks_and_cannot_complete() {
    use atm_application::tasks::{AcceptanceCommand, AcceptanceDecision, TaskStatus};
    let f = Fixture::new().await;
    let (c, d) = manual_candidate_fixture(&f).await;
    let cmd = AcceptanceCommand {
        revision: d.revision,
        execution_id: d.execution_id,
        goal_hash: d.goal_hash,
        candidate_digest: d.candidate_digest,
        decision: AcceptanceDecision::Reject,
        reason: Some("Not ready".into()),
    };
    let mut bad = cmd.clone();
    bad.reason = None;
    assert!(
        f.db.decide_candidate(&c.task_id, bad, "empty-reject")
            .await
            .is_err()
    );
    assert_eq!(
        f.db.decide_candidate(&c.task_id, cmd.clone(), "reject")
            .await
            .unwrap()
            .status,
        TaskStatus::Blocked
    );
    assert_eq!(
        f.db.decide_candidate(&c.task_id, cmd, "reject")
            .await
            .unwrap()
            .status,
        TaskStatus::Blocked
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM manual_acceptances WHERE decision='reject'"
        )
        .await,
        1
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(count(&f.db,"SELECT count(*) FROM executions WHERE candidate_digest IS NOT NULL OR status='COMPLETED'").await,0);
}
#[tokio::test]
async fn coordinator_machine_only_actual_checks_complete_without_manual_decision() {
    if std::env::var("ATM_TEST_DOCKER").as_deref() != Ok("1") {
        return;
    }
    use atm_application::tasks::TaskStatus;
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    let (c, _, _) = approved_check_claim_with_options(&f, "true", 60, Some("true"), false).await;
    let task = c.task_id.clone();
    assert_eq!(
        f.db.execute_claim(c).await.unwrap(),
        ExecutionOutcome::Completed
    );
    assert_eq!(
        f.db.get_task(&task).await.unwrap().item.status,
        TaskStatus::Completed
    );
    assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND exit_code=0 AND stopped_confirmed=1").await,3);
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM manual_acceptances").await,
        0
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
}
#[tokio::test]
async fn coordinator_native_command_acceptance_rechecks_job_output() {
    if std::env::var("ATM_TEST_DOCKER").as_deref() != Ok("1") {
        return;
    }
    use atm_application::tasks::{AcceptanceCommand, AcceptanceDecision, TaskStatus};
    use atm_infrastructure::coordinator::ExecutionOutcome;
    let f = Fixture::new().await;
    let (c, _, _) =
        approved_check_claim_with_criterion(&f, "printf output", 60, Some("true")).await;
    let task = c.task_id.clone();
    let execution = c.id.clone();
    assert_eq!(
        f.db.execute_claim(c).await.unwrap(),
        ExecutionOutcome::AwaitingAcceptance
    );
    let d = f.db.get_acceptance(&task).await.unwrap();
    let cmd = AcceptanceCommand {
        revision: d.revision,
        execution_id: d.execution_id,
        goal_hash: d.goal_hash,
        candidate_digest: d.candidate_digest,
        decision: AcceptanceDecision::Accept,
        reason: None,
    };
    let job:String=sqlx::query_scalar("SELECT j.id FROM sandbox_jobs j JOIN step_runs s ON s.id=j.step_run_id WHERE j.execution_id=? AND s.kind='verify_goal' AND j.stdout_bytes>0").bind(&execution).fetch_one(f.db.pool()).await.unwrap();
    let output = f
        .dir
        .path()
        .join("sandboxes")
        .join(&execution)
        .join(job)
        .join("stdout.bin");
    let bytes = std::fs::read(&output).unwrap();
    std::fs::write(&output, b"tampered").unwrap();
    assert!(
        f.db.decide_candidate(&task, cmd.clone(), "bad-output")
            .await
            .is_err()
    );
    std::fs::write(&output, bytes).unwrap();
    assert_eq!(
        f.db.decide_candidate(&task, cmd, "accept")
            .await
            .unwrap()
            .status,
        TaskStatus::Completed
    );
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
}

#[tokio::test]
async fn reconcile_exact_process_group_requires_actual_stop_and_never_resumes() {
    use atm_application::tasks::{ReconcileAction, ReconcileCommand, TaskStatus};
    use atm_infrastructure::process_identity::RuntimeIdentity;
    use std::os::unix::process::CommandExt;
    let f = Fixture::new().await;
    let (c, step) = broker_fixture(&f, 0, DEVELOPER_POLICY, "src").await;
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .unwrap();
    let identity = RuntimeIdentity::capture_owned(child.id() as i32).unwrap();
    sqlx::query("UPDATE step_runs SET runtime_kind='pi',session_id=? WHERE id=?")
        .bind(atm_domain::Id::new().to_string())
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE step_runs SET launch_intent=1,stopped_confirmed=0 WHERE id=?")
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE step_runs SET runtime_identity_json=? WHERE id=?")
        .bind(serde_json::to_string(&identity).unwrap())
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    f.db.close().await;
    let db = Database::open(f.dir.path()).await.unwrap();
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
        .bind(&c.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let inspect = db
        .reconcile_execution(
            &c.id,
            ReconcileCommand {
                revision,
                action: ReconcileAction::Inspect,
            },
            "inspect",
        )
        .await
        .unwrap();
    assert_eq!(inspect.status, "INTERRUPTED");
    assert!(!inspect.blockers.is_empty());
    let live = db
        .reconcile_execution(
            &c.id,
            ReconcileCommand {
                revision,
                action: ReconcileAction::TerminateOwned,
            },
            "live",
        )
        .await
        .unwrap();
    assert!(!live.stopped_confirmed);
    assert!(
        child.try_wait().unwrap().is_none(),
        "recovery never signals stale numeric PID"
    );
    assert_eq!(count(&db, "SELECT count(*) FROM repo_locks").await, 1);
    child.kill().unwrap();
    child.wait().unwrap();
    let confirm = ReconcileCommand {
        revision,
        action: ReconcileAction::ConfirmStopped,
    };
    let stopped = db
        .reconcile_execution(&c.id, confirm.clone(), "confirm")
        .await
        .unwrap();
    assert_eq!(stopped.status, "STOPPED");
    assert!(stopped.stopped_confirmed);
    assert_eq!(
        db.reconcile_execution(&c.id, confirm, "confirm")
            .await
            .unwrap()
            .revision,
        stopped.revision
    );
    assert_eq!(count(&db, "SELECT count(*) FROM repo_locks").await, 0);
    assert_eq!(count(&db, "SELECT count(*) FROM queue_entries").await, 0);
    assert_eq!(
        db.get_task(&c.task_id).await.unwrap().item.status,
        TaskStatus::Stopped
    );
}
#[tokio::test]
async fn reconcile_unknown_launch_retains_lock_but_precreate_snapshot_can_retire() {
    use atm_application::tasks::{ReconcileAction, ReconcileCommand};
    let f = Fixture::new().await;
    let (c, step) = broker_fixture(&f, 0, DEVELOPER_POLICY, "src").await;
    sqlx::query("UPDATE step_runs SET runtime_kind='pi',session_id=? WHERE id=?")
        .bind(atm_domain::Id::new().to_string())
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE step_runs SET launch_intent=1,stopped_confirmed=0 WHERE id=?")
        .bind(&step)
        .execute(f.db.pool())
        .await
        .unwrap();
    f.db.close().await;
    let db = Database::open(f.dir.path()).await.unwrap();
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
        .bind(&c.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let uncertain = db
        .reconcile_execution(
            &c.id,
            ReconcileCommand {
                revision,
                action: ReconcileAction::ConfirmStopped,
            },
            "unknown",
        )
        .await
        .unwrap();
    assert!(!uncertain.stopped_confirmed);
    assert_eq!(count(&db, "SELECT count(*) FROM repo_locks").await, 1);
    db.close().await;

    let f = Fixture::new().await;
    let (c, step, check, _) = check_fixture(&f, "true", 30).await;
    let p =
        f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
            .await
            .unwrap();
    f.db.close().await;
    let db = Database::open(f.dir.path()).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT interrupted_from FROM sandbox_jobs WHERE id=?")
            .bind(&p.id)
            .fetch_one(db.pool())
            .await
            .unwrap(),
        "SNAPSHOT_READY"
    );
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
        .bind(&c.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let result = db
        .reconcile_execution(
            &c.id,
            ReconcileCommand {
                revision,
                action: ReconcileAction::ConfirmStopped,
            },
            "retire-precreate",
        )
        .await
        .unwrap();
    assert!(result.stopped_confirmed);
    assert_eq!(count(&db, "SELECT count(*) FROM repo_locks").await, 0);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM sandbox_jobs WHERE status='FAILED' AND stopped_confirmed=1"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn docker_production_reconcile_only_exact_owned_container() {
    if std::env::var("ATM_TEST_DOCKER").as_deref() != Ok("1") {
        return;
    }
    use atm_application::tasks::{ReconcileAction, ReconcileCommand};
    use std::process::Command;
    fn docker(args: &[&str]) -> std::process::Output {
        Command::new("docker")
            .args(["--host=unix:///var/run/docker.sock"])
            .args(args)
            .output()
            .unwrap()
    }
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = docker(&["container", "rm", "-f", &self.0]);
        }
    }
    for owned in [false, true] {
        let f = Fixture::new().await;
        let (c, step, check, _) = check_fixture(&f, "true", 30).await;
        let p =
            f.db.prepare_approved_check(&c.id, &c.claim_token, &step, &check)
                .await
                .unwrap();
        let (name, nonce): (String, String) =
            sqlx::query_as("SELECT container_name,ownership_nonce FROM sandbox_jobs WHERE id=?")
                .bind(&p.id)
                .fetch_one(f.db.pool())
                .await
                .unwrap();
        let label_job = format!("com.atm.job={}", p.id);
        let label_execution = format!("com.atm.execution={}", c.id);
        let label_nonce = format!(
            "com.atm.nonce={}",
            if owned { &nonce } else { "wrong-fixture-nonce" }
        );
        let made = docker(&[
            "container",
            "create",
            "--name",
            &name,
            "--label",
            &label_job,
            "--label",
            &label_execution,
            "--label",
            &label_nonce,
            "--network",
            "none",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--entrypoint",
            "/bin/sleep",
            atm_infrastructure::docker_check::IMAGE,
            "60",
        ]);
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let id = String::from_utf8(made.stdout).unwrap().trim().to_owned();
        let _cleanup = Cleanup(id.clone());
        sqlx::query("UPDATE sandbox_jobs SET status='CREATING' WHERE id=?")
            .bind(&p.id)
            .execute(f.db.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE sandbox_jobs SET status='CREATED',container_id=? WHERE id=?")
            .bind(&id)
            .bind(&p.id)
            .execute(f.db.pool())
            .await
            .unwrap();
        assert!(docker(&["container", "start", &id]).status.success());
        sqlx::query("UPDATE sandbox_jobs SET status='RUNNING' WHERE id=?")
            .bind(&p.id)
            .execute(f.db.pool())
            .await
            .unwrap();
        f.db.close().await;
        let db = Database::open(f.dir.path()).await.unwrap();
        let revision: i64 = sqlx::query_scalar("SELECT revision FROM executions WHERE id=?")
            .bind(&c.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
        let inspection = db
            .reconcile_execution(
                &c.id,
                ReconcileCommand {
                    revision,
                    action: ReconcileAction::ConfirmStopped,
                },
                "confirm-live",
            )
            .await
            .unwrap();
        assert!(!inspection.stopped_confirmed);
        assert!(docker(&["container", "inspect", &id]).status.success());
        let result = db
            .reconcile_execution(
                &c.id,
                ReconcileCommand {
                    revision,
                    action: ReconcileAction::TerminateOwned,
                },
                "terminate-owned",
            )
            .await
            .unwrap();
        assert_eq!(result.stopped_confirmed, owned, "{result:?}");
        assert_eq!(
            docker(&["container", "inspect", &id]).status.success(),
            !owned
        );
        assert_eq!(
            count(&db, "SELECT count(*) FROM repo_locks").await,
            if owned { 0 } else { 2 }
        );
    }
}

async fn configure_repair_rpc_fixture(f: &Fixture) {
    configure_repair_rpc_fixture_mode(f, false).await
}
async fn configure_repair_rpc_fixture_mode(f: &Fixture, inert: bool) {
    use atm_application::settings::CredentialInput;
    use std::os::unix::fs::PermissionsExt;
    let runtime = f.temp.path().join("repair-test-runtime");
    let pkg = runtime.join("node_modules/@earendil-works/pi-coding-agent");
    std::fs::create_dir_all(pkg.join("dist/bundle")).unwrap();
    std::fs::write(pkg.join("package.json"),r#"{"name":"@earendil-works/pi-coding-agent","version":"1.12.0","bin":{"pi":"dist/bundle/cli.js"}}"#).unwrap();
    std::fs::write(pkg.join("dist/bundle/cli.js"), "// protocol fixture").unwrap();
    std::fs::write(runtime.join("bridge.ts"), "// protocol fixture").unwrap();
    let answer = "Fixture response, not provider inference.";
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then printf 'v24.24.0\n'; exit 0; fi
n=0
while IFS= read -r line; do
    n=$((n+1))
    case "$n:$line" in
        1:*'"id":"atm-1"'*'"type":"get_state"'*)
            printf '%s\n' '{{"type":"response","id":"atm-1","command":"get_state","success":true,"data":{{"model":{{"provider":"openai","id":"gpt-5.2"}},"isStreaming":false,"isCompacting":false,"pendingMessageCount":0}}}}';;
        2:*'"id":"atm-2"'*'"type":"prompt"'*)
            printf '%s\n' '{{"type":"response","id":"atm-2","command":"prompt","success":true,"data":{{"disposition":"started"}}}}' '{{"type":"message_end","message":{{"role":"assistant","stopReason":"stop"}}}}' '{{"type":"agent_settled","aborted":false}}';;
        3:*'"id":"atm-3"'*'"type":"get_state"'*)
            printf '%s\n' '{{"type":"response","id":"atm-3","command":"get_state","success":true,"data":{{"model":{{"provider":"openai","id":"gpt-5.2"}},"isStreaming":false,"isCompacting":false,"pendingMessageCount":0}}}}';;
        4:*'"id":"atm-4"'*'"type":"get_last_assistant_text"'*)
            printf '%s\n' '{{"type":"response","id":"atm-4","command":"get_last_assistant_text","success":true,"data":{{"text":{}}}}}';;
        *) exit 3;;
    esac
done
"#,
        serde_json::to_string(&answer).unwrap()
    );

    let script = if inert {
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then printf 'v24.24.0\n'; else IFS= read -r line; exit 42; fi
"#
        .to_owned()
    } else {
        script
    };
    let node = runtime.join("node");
    std::fs::write(&node, script).unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
    f.db.configure_pi_runtime(&node, &runtime).await.unwrap();
    let provider: (String, i64) = sqlx::query_as("SELECT id,revision FROM providers LIMIT 1")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    f.db.set_provider_credential(
        &provider.0,
        CredentialInput {
            revision: provider.1,
            credential: "repair-fixture-not-real-key".into(),
        },
    )
    .await
    .unwrap();
}
#[tokio::test]
async fn repair_unknown_failure_does_not_spend_budget() {
    // This locally succeeds by failing closed when Docker is unavailable. In
    // native Docker the known nonzero failure has an actual repair proof instead.
    if std::env::var("ATM_TEST_DOCKER").as_deref() == Ok("1") {
        return;
    }
    use atm_infrastructure::{step_runtime::AgentStepResult, workflow::StepAdvance};
    let f = Fixture::new().await;
    let (c, _, _) = approved_check_claim_with_repair(&f, "exit 7", 30, None, true, true).await;
    assert_eq!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    f.db.initialize_workflow(&c.id, &c.claim_token)
        .await
        .unwrap();
    let StepAdvance::Started(check) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("check")
    };
    assert_eq!(
        f.db.run_check_step(&c.id, &c.claim_token, &check.id)
            .await
            .unwrap(),
        AgentStepResult::Failed
    );
    assert_eq!(
        f.db.begin_corrective_repair(&c.id, &c.claim_token, &check.id)
            .await
            .unwrap(),
        atm_infrastructure::CorrectiveRepair::NotEligible
    );
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM executions WHERE fix_rounds>0").await,
        0
    );
}
#[tokio::test]
async fn docker_production_repair_scoped_agent_and_full_reverification() {
    if std::env::var("ATM_TEST_DOCKER").as_deref() != Ok("1") {
        return;
    }
    use atm_infrastructure::{
        broker::WriteExpectation, coordinator::ExecutionOutcome, step_runtime::AgentStepResult,
        workflow::StepAdvance,
    };
    let f = Fixture::new().await;
    let (c, _, _) =
        approved_check_claim_with_repair(&f, "test -f repaired", 60, None, true, true).await;
    configure_repair_rpc_fixture(&f).await;
    assert_eq!(
        f.db.provision_claim(&c.id, &c.claim_token).await.unwrap(),
        atm_infrastructure::workspace::ProvisionOutcome::Ready
    );
    f.db.initialize_workflow(&c.id, &c.claim_token)
        .await
        .unwrap();
    let StepAdvance::Started(check) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("check")
    };
    assert_eq!(
        f.db.run_check_step(&c.id, &c.claim_token, &check.id)
            .await
            .unwrap(),
        AgentStepResult::Failed
    );
    let atm_infrastructure::CorrectiveRepair::Started(repair) =
        f.db.begin_corrective_repair(&c.id, &c.claim_token, &check.id)
            .await
            .unwrap()
    else {
        panic!("exact stopped nonzero");
    };
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='FIXING' AND fix_rounds=1"
        )
        .await,
        1
    );
    assert!(
        f.db.begin_corrective_repair(&c.id, &c.claim_token, &check.id)
            .await
            .is_err()
    );
    let tool =
        f.db.open_tool_broker(&c.id, &c.claim_token, &repair)
            .await
            .unwrap();
    assert!(
        tool.write(
            &f.repos[0],
            "src2/outside",
            b"x".to_vec(),
            WriteExpectation::Absent
        )
        .await
        .is_err()
    );
    // Test fixture performs the actual typed scoped write. The synthetic RPC
    // process still must acquire real bridge authority, finish and stop.
    tool.write(
        &f.repos[0],
        "src/repaired",
        b"actual scoped fixture change".to_vec(),
        WriteExpectation::Absent,
    )
    .await
    .unwrap();
    assert_eq!(
        f.db.run_agent_step(&c.id, &c.claim_token, &repair)
            .await
            .unwrap(),
        AgentStepResult::Passed
    );
    f.db.finish_corrective_repair(&c.id, &c.claim_token, &repair)
        .await
        .unwrap();
    assert!(tool.read(&f.repos[0], "src/repaired").await.is_err());
    let StepAdvance::Started(new_check) =
        f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("fresh check")
    };
    assert_ne!(new_check.id, check.id);
    assert_eq!(
        f.db.run_check_step(&c.id, &c.claim_token, &new_check.id)
            .await
            .unwrap(),
        AgentStepResult::Passed
    );
    let StepAdvance::Started(verify) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify")
    };
    assert!(
        f.db.run_candidate_checks(&c.id, &c.claim_token, &verify.id, 60)
            .await
            .unwrap()
    );
    assert_eq!(
        f.db.publish_verified_candidate(&c.id, &c.claim_token, &verify.id)
            .await
            .unwrap(),
        ExecutionOutcome::AwaitingAcceptance
    );
    assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND exit_code=0 AND stopped_confirmed=1").await,2);
    assert_eq!(count(&f.db,"SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND exit_code!=0 AND stopped_confirmed=1").await,1);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
}

async fn rejected_repair_fixture(
    f: &Fixture,
) -> (
    atm_infrastructure::scheduler::Claim,
    atm_application::tasks::Task,
) {
    use atm_application::tasks::{AcceptanceCommand, AcceptanceDecision};
    use atm_infrastructure::{coordinator::ExecutionOutcome, workflow::StepAdvance};
    let (c, agent) = broker_fixture_options(f, 0, DEVELOPER_POLICY, "src", true).await;
    sqlx::query("UPDATE step_runs SET status='PASSED' WHERE id=?")
        .bind(&agent)
        .execute(f.db.pool())
        .await
        .unwrap();
    let verify = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'verify_goal',1,'verify_goal','PENDING')").bind(&verify).bind(&c.id).execute(f.db.pool()).await.unwrap();
    let StepAdvance::Started(start) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("verify")
    };
    assert_eq!(start.id, verify);
    assert!(
        f.db.run_candidate_checks(&c.id, &c.claim_token, &verify, 30)
            .await
            .unwrap()
    );
    assert_eq!(
        f.db.publish_verified_candidate(&c.id, &c.claim_token, &verify)
            .await
            .unwrap(),
        ExecutionOutcome::AwaitingAcceptance
    );
    let d = f.db.get_acceptance(&c.task_id).await.unwrap();
    let cmd = AcceptanceCommand {
        revision: d.revision,
        execution_id: d.execution_id,
        goal_hash: d.goal_hash,
        candidate_digest: d.candidate_digest,
        decision: AcceptanceDecision::Reject,
        reason: Some("Repair approved result".into()),
    };
    let rejected =
        f.db.decide_candidate(&c.task_id, cmd, "reject-queue")
            .await
            .unwrap();
    (c, rejected)
}

#[tokio::test]
async fn lowering_global_repair_limit_retires_waiting_intent_without_unlocking() {
    let f = Fixture::new().await;
    let (c, rejected) = rejected_repair_fixture(&f).await;
    assert_eq!(rejected.blocked_reason.as_deref(), Some("WAITING_FOR_SLOT"));
    let mut general = f.db.general_settings().await.unwrap();
    general.settings.max_fix_rounds = 0;
    f.db.patch_general_settings(PatchGeneral {
        revision: general.revision,
        settings: general.settings,
    })
    .await
    .unwrap();
    let task = f.db.get_task(&c.task_id).await.unwrap().item;
    assert_eq!(
        task.blocked_reason.as_deref(),
        Some("REPAIR_BUDGET_EXHAUSTED")
    );
    assert_eq!(task.revision, rejected.revision + 1);
    assert_eq!(count(&f.db,"SELECT count(*) FROM executions WHERE status='BLOCKED' AND stopped_confirmed=1 AND pending_repair_json IS NULL").await,1);
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 1);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM manual_acceptances WHERE decision='reject'"
        )
        .await,
        1
    );
    assert!(f.db.claim_pending_repair().await.unwrap().is_none());
}

#[tokio::test]
async fn rejected_candidate_repair_waits_for_prior_worker_and_capacity_then_claims_once() {
    use atm_application::tasks::TaskStatus;
    let f = Fixture::new().await;
    let (c, rejected) = rejected_repair_fixture(&f).await;
    assert_eq!(rejected.status, TaskStatus::Blocked);
    assert_eq!(rejected.blocked_reason.as_deref(), Some("WAITING_FOR_SLOT"));
    assert!(
        f.db.claim_pending_repair().await.unwrap().is_none(),
        "must wait for previous coordinator drain"
    );
    // Trusted test-only simulation of the prior supervisor releasing the idle run.
    sqlx::query("UPDATE executions SET coordinator_released=1 WHERE id=?")
        .bind(&c.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    let (_other, _step) = broker_fixture(&f, 1, DEVELOPER_POLICY, "src").await;
    // Set one active slot, occupied by unrelated execution. Existing idle lock stays held.
    sqlx::query(
        "UPDATE settings SET value_json=json_set(value_json,'$.concurrency',1) WHERE key='general'",
    )
    .execute(f.db.pool())
    .await
    .unwrap();
    assert!(f.db.claim_pending_repair().await.unwrap().is_none());
    assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 2);
    sqlx::query(
        "UPDATE settings SET value_json=json_set(value_json,'$.concurrency',2) WHERE key='general'",
    )
    .execute(f.db.pool())
    .await
    .unwrap();
    let (a, b) = tokio::join!(f.db.claim_pending_repair(), f.db.claim_pending_repair());
    let ((claim, repair), _) = match (a.unwrap(), b.unwrap()) {
        (Some(a), None) => (a, ()),
        (None, Some(b)) => (b, ()),
        _ => panic!("exactly one repair claim"),
    };
    assert_eq!(claim.id, c.id);
    assert_eq!(claim.claim_token, c.claim_token);
    assert_eq!(count(&f.db,"SELECT count(*) FROM executions WHERE status='FIXING' AND fix_rounds=1 AND candidate_digest IS NULL AND coordinator_released=0").await,1);
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM manual_acceptances WHERE decision='reject'"
        )
        .await,
        1
    );
    assert!(
        f.db.open_tool_broker(&c.id, &c.claim_token, &repair)
            .await
            .is_ok()
    );
    assert!(f.db.claim_pending_repair().await.unwrap().is_none());
}

async fn stopped_preprompt_fixture(db: &Database, step: &str, baseline: i64) {
    use atm_infrastructure::process_identity::RuntimeIdentity;
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let identity = RuntimeIdentity::capture_owned(child.id() as i32).unwrap();
    sqlx::query(
        "UPDATE step_runs SET runtime_kind='pi',session_id=?,mutation_baseline=? WHERE id=?",
    )
    .bind(atm_domain::Id::new().to_string())
    .bind(baseline)
    .bind(step)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE step_runs SET launch_intent=1,stopped_confirmed=0 WHERE id=?")
        .bind(step)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE step_runs SET runtime_identity_json=? WHERE id=?")
        .bind(serde_json::to_string(&identity).unwrap())
        .bind(step)
        .execute(db.pool())
        .await
        .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    // Isolated test-only failure marker, actual owned group proof above.
    sqlx::query("UPDATE step_runs SET status='FAILED',stopped_confirmed=1,failure_reason='PREPROMPT_TRANSPORT_TRANSIENT',finished_at='2026-01-01T00:00:00Z' WHERE id=?").bind(step).execute(db.pool()).await.unwrap();
}
#[tokio::test]
async fn retry_proven_preprompt_is_bounded_fenced_and_waits() {
    use atm_infrastructure::workflow::StepAdvance;
    let f = Fixture::new().await;
    let (c, step) = broker_fixture_policy(&f, 0, DEVELOPER_POLICY, "src", false, true).await;
    stopped_preprompt_fixture(&f.db, &step, 0).await;
    let verify = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'verify_goal',1,'verify_goal','PENDING')").bind(&verify).bind(&c.id).execute(f.db.pool()).await.unwrap();
    let (a, b) = tokio::join!(
        f.db.queue_proven_transient_retry(&c.id, &c.claim_token, &step),
        f.db.queue_proven_transient_retry(&c.id, &c.claim_token, &step)
    );
    assert_eq!(usize::from(a.unwrap()) + usize::from(b.unwrap()), 1);
    assert!(matches!(
        f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap(),
        StepAdvance::Wait(_)
    ));
    tokio::time::sleep(std::time::Duration::from_millis(2300)).await;
    let StepAdvance::Started(next) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("retry")
    };
    assert_ne!(next.id, step);
    stopped_preprompt_fixture(&f.db, &next.id, 0).await;
    assert!(
        !f.db
            .queue_proven_transient_retry(&c.id, &c.claim_token, &next.id)
            .await
            .unwrap()
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM step_runs WHERE step_id='agent'"
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='COMPLETED'"
        )
        .await,
        0
    );
    let f = Fixture::new().await;
    let (c, step) = broker_fixture_policy(&f, 0, DEVELOPER_POLICY, "src", false, true).await;
    stopped_preprompt_fixture(&f.db, &step, 0).await;
    sqlx::query("UPDATE executions SET broker_mutations=1 WHERE id=?")
        .bind(&c.id)
        .execute(f.db.pool())
        .await
        .unwrap();
    assert!(
        !f.db
            .queue_proven_transient_retry(&c.id, &c.claim_token, &step)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn supervised_retry_preprompt_actual_owned_transport_is_classified() {
    if std::env::var("ATM_TEST_PI_SOCKET").as_deref() != Ok("1") {
        return;
    }
    use atm_infrastructure::{step_runtime::AgentStepResult, workflow::StepAdvance};
    let f = Fixture::new().await;
    let (c, step) = broker_fixture_policy(&f, 0, DEVELOPER_POLICY, "src", false, true).await;
    configure_repair_rpc_fixture_mode(&f, true).await;
    assert_eq!(
        f.db.run_agent_step(&c.id, &c.claim_token, &step)
            .await
            .unwrap(),
        AgentStepResult::Failed
    );
    let reason: String = sqlx::query_scalar("SELECT failure_reason FROM step_runs WHERE id=?")
        .bind(&step)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    assert_eq!(reason, "PREPROMPT_TRANSPORT_TRANSIENT");
    let verify = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO step_runs(id,execution_id,step_id,attempt,kind,status) VALUES(?,?,'verify_goal',1,'verify_goal','PENDING')").bind(&verify).bind(&c.id).execute(f.db.pool()).await.unwrap();
    assert!(
        f.db.queue_proven_transient_retry(&c.id, &c.claim_token, &step)
            .await
            .unwrap()
    );
    assert!(matches!(
        f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap(),
        StepAdvance::Wait(_)
    ));
    tokio::time::sleep(std::time::Duration::from_millis(2300)).await;
    let StepAdvance::Started(next) = f.db.advance_workflow(&c.id, &c.claim_token).await.unwrap()
    else {
        panic!("retry")
    };
    assert_eq!(
        f.db.run_agent_step(&c.id, &c.claim_token, &next.id)
            .await
            .unwrap(),
        AgentStepResult::Failed
    );
    assert!(
        !f.db
            .queue_proven_transient_retry(&c.id, &c.claim_token, &next.id)
            .await
            .unwrap()
    );
    assert_eq!(count(&f.db,"SELECT count(*) FROM step_runs WHERE kind='agent' AND stopped_confirmed=1 AND runtime_identity_json IS NOT NULL").await,2);
}

#[tokio::test]
async fn docker_production_exhausted_corrective_round_fails_and_releases_stopped_locks() {
    if std::env::var("ATM_TEST_DOCKER").as_deref() != Ok("1") {
        return;
    }
    use atm_application::tasks::TaskStatus;
    use atm_infrastructure::coordinator::ExecutionOutcome;
    // Exercise both the workflow check failure and the final verifier failure.
    // The actual stopped Docker check keeps failing after one settled repair.
    for (script, final_only) in [("exit 7", None), ("true", Some("exit 7"))] {
        let f = Fixture::new().await;
        let (c, _, _) =
            approved_check_claim_with_repair(&f, script, 60, final_only, true, true).await;
        configure_repair_rpc_fixture(&f).await;
        let task_id = c.task_id.clone();
        assert_eq!(
            f.db.execute_claim(c).await.unwrap(),
            ExecutionOutcome::Failed
        );
        let task = f.db.get_task(&task_id).await.unwrap().item;
        assert_eq!(task.status, TaskStatus::Failed);
        assert_eq!(count(&f.db, "SELECT count(*) FROM executions WHERE fix_rounds=1 AND status='FAILED' AND stopped_confirmed=1 AND failure_reason='REPAIR_BUDGET_EXHAUSTED'").await, 1);
        assert_eq!(
            count(
                &f.db,
                "SELECT count(*) FROM step_runs WHERE kind='repair' AND status='PASSED'"
            )
            .await,
            1
        );
        assert_eq!(count(&f.db, "SELECT count(*) FROM sandbox_jobs WHERE status='FINISHED' AND stopped_confirmed=1 AND exit_code=7").await, 2);
        assert_eq!(count(&f.db, "SELECT count(*) FROM repo_locks").await, 0);
        assert_eq!(
            count(&f.db, "SELECT count(*) FROM manual_acceptances").await,
            0
        );
    }
}

#[tokio::test]
async fn cleanup_terminal_workspace_requires_exact_revision_and_dirty_confirmation() {
    use atm_application::tasks::{
        AcceptanceCommand, AcceptanceDecision, CleanupCommand, TaskStatus,
    };
    let f = Fixture::new().await;
    let (c, d) = manual_candidate_fixture(&f).await;
    let revision = |eid: String| {
        let db = f.db.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT revision FROM executions WHERE id=?")
                .bind(eid)
                .fetch_one(db.pool())
                .await
                .unwrap()
        }
    };
    let workspace = c.repositories[0].workspace_path.clone();
    let active = CleanupCommand {
        revision: revision(c.id.clone()).await,
        confirm_dirty: true,
    };
    assert!(
        f.db.cleanup_execution(&c.id, active, "active-cleanup")
            .await
            .is_err()
    );
    assert!(workspace.is_dir());
    let accept = AcceptanceCommand {
        revision: d.revision,
        execution_id: d.execution_id,
        goal_hash: d.goal_hash,
        candidate_digest: d.candidate_digest,
        decision: AcceptanceDecision::Accept,
        reason: None,
    };
    assert_eq!(
        f.db.decide_candidate(&c.task_id, accept, "accept-cleanup")
            .await
            .unwrap()
            .status,
        TaskStatus::Completed
    );
    let rev = revision(c.id.clone()).await;
    let artifact_id = &d.evidence[0].artifact_id;
    let artifact = f.db.acceptance_artifact(artifact_id).await.unwrap();
    // A local operator may create ordinary mode-0644 files inside the private
    // manager worktree. Cleanup must ask before discarding real unsaved bytes.
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    std::fs::DirBuilder::new()
        .mode(0o755)
        .create(workspace.join("src/operator-dir"))
        .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(workspace.join("src/operator-dir/new"))
        .unwrap()
        .write_all(b"unsaved operator changes")
        .unwrap();
    let preview =
        f.db.cleanup_execution(
            &c.id,
            CleanupCommand {
                revision: rev,
                confirm_dirty: false,
            },
            "preview-cleanup",
        )
        .await
        .unwrap();
    assert!(!preview.cleaned);
    assert_eq!(
        preview.dirty_repository_ids,
        vec![c.repositories[0].repository_id.clone()]
    );
    assert!(workspace.join("src/operator-dir/new").exists());
    assert!(
        f.db.cleanup_execution(
            &c.id,
            CleanupCommand {
                revision: rev - 1,
                confirm_dirty: true
            },
            "stale-cleanup"
        )
        .await
        .is_err()
    );
    let cmd = CleanupCommand {
        revision: rev,
        confirm_dirty: true,
    };
    let first =
        f.db.cleanup_execution(&c.id, cmd.clone(), "confirm-cleanup")
            .await
            .unwrap();
    assert!(first.cleaned);
    assert_eq!(
        first.removed_repository_ids,
        vec![c.repositories[0].repository_id.clone()]
    );
    assert_eq!(first.revision, rev + 1);
    assert_eq!(
        f.db.cleanup_execution(&c.id, cmd, "confirm-cleanup")
            .await
            .unwrap()
            .revision,
        first.revision
    );
    assert!(!workspace.exists());
    assert!(
        std::path::Path::new(&c.repositories[0].canonical_path)
            .join("src/file")
            .exists()
    );
    assert_eq!(
        f.db.acceptance_artifact(artifact_id).await.unwrap(),
        artifact
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM execution_repositories WHERE provisioning_status='REMOVED'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM manual_acceptances WHERE decision='accept'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &f.db,
            "SELECT count(*) FROM executions WHERE status='COMPLETED'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn diagnostics_retention_prunes_only_expired_unreferenced_owned_artifact_files() {
    use atm_application::tasks::{AcceptanceCommand, AcceptanceDecision};
    use std::os::unix::fs::{OpenOptionsExt, symlink};
    let f = Fixture::new().await;
    let (c, d) = manual_candidate_fixture(&f).await;
    let artifact = d.evidence[0].artifact_id.clone();
    let evidence = f.db.acceptance_artifact(&artifact).await.unwrap();
    let dir = f.dir.path().join("artifacts").join(&c.id);
    // Actual opaque names in manager-owned artifact directory; no generated artifact bytes are guessed.
    let name = || format!("{}.json", atm_domain::Id::new());
    let old = dir.join(name());
    let recent = dir.join(name());
    let linked = dir.join(name());
    let symlink_path = dir.join(name());
    let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86400);
    for (path, age) in [(&old, true), (&recent, false), (&linked, true)] {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        if age {
            file.set_modified(old_time).unwrap();
        }
    }
    let external = f.temp.path().join("external-diagnostic");
    std::fs::hard_link(&linked, &external).unwrap();
    symlink(&external, &symlink_path).unwrap();
    let existing = dir.join(format!("{artifact}.json"));
    std::fs::OpenOptions::new()
        .write(true)
        .open(&existing)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    assert_eq!(
        f.db.prune_unreferenced_diagnostics(chrono::Utc::now())
            .await
            .unwrap(),
        0,
        "awaiting acceptance retains all files"
    );
    f.db.decide_candidate(
        &c.task_id,
        AcceptanceCommand {
            revision: d.revision,
            execution_id: d.execution_id,
            goal_hash: d.goal_hash,
            candidate_digest: d.candidate_digest,
            decision: AcceptanceDecision::Accept,
            reason: None,
        },
        "retention-accept",
    )
    .await
    .unwrap();
    assert_eq!(
        f.db.prune_unreferenced_diagnostics(chrono::Utc::now())
            .await
            .unwrap(),
        1
    );
    assert!(!old.exists());
    assert!(recent.exists());
    assert!(linked.exists());
    assert!(external.exists());
    assert!(symlink_path.is_symlink());
    assert!(existing.exists());
    assert_eq!(f.db.acceptance_artifact(&artifact).await.unwrap(), evidence);
    assert_eq!(
        f.db.prune_unreferenced_diagnostics(chrono::Utc::now())
            .await
            .unwrap(),
        0
    );
}

async fn completed_cleanup_fixture(
    f: &Fixture,
) -> (atm_infrastructure::scheduler::Claim, i64, String) {
    use atm_application::tasks::{AcceptanceCommand, AcceptanceDecision, TaskStatus};
    let (c, d) = manual_candidate_fixture(f).await;
    let artifact = d.evidence[0].artifact_id.clone();
    assert_eq!(
        f.db.decide_candidate(
            &c.task_id,
            AcceptanceCommand {
                revision: d.revision,
                execution_id: d.execution_id,
                goal_hash: d.goal_hash,
                candidate_digest: d.candidate_digest,
                decision: AcceptanceDecision::Accept,
                reason: None
            },
            "cleanup-fixture-accept"
        )
        .await
        .unwrap()
        .status,
        TaskStatus::Completed
    );
    let revision = sqlx::query_scalar::<_, i64>("SELECT revision FROM executions WHERE id=?")
        .bind(&c.id)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    (c, revision, artifact)
}
#[tokio::test]
async fn cleanup_never_follows_replaced_workspace_or_unrecognized_run_entry() {
    use atm_application::tasks::CleanupCommand;
    use std::os::unix::fs::symlink;
    let f = Fixture::new().await;
    let (c, revision, artifact) = completed_cleanup_fixture(&f).await;
    let p = &c.repositories[0].workspace_path;
    let parent = p.parent().unwrap();
    let outside = f.temp.path().join("outside-cleanup");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("preserve"), b"external").unwrap();
    let parked = f.temp.path().join("parked-worktree");
    std::fs::rename(p, &parked).unwrap();
    symlink(&outside, p).unwrap();
    let cmd = CleanupCommand {
        revision,
        confirm_dirty: true,
    };
    assert!(
        f.db.cleanup_execution(&c.id, cmd.clone(), "replacement")
            .await
            .is_err()
    );
    assert!(outside.join("preserve").exists());
    assert!(parked.exists());
    std::fs::remove_file(p).unwrap();
    std::fs::rename(&parked, p).unwrap();
    let tomb = parent.parent().unwrap().join(format!(".cleanup-{}", c.id));
    std::fs::create_dir(&tomb).unwrap();
    assert!(
        f.db.cleanup_execution(&c.id, cmd.clone(), "unknown-tomb")
            .await
            .is_err()
    );
    assert!(tomb.exists());
    assert!(p.exists());
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM workspace_cleanup_intents").await,
        0
    );
    std::fs::remove_dir(&tomb).unwrap();
    let unknown = parent.join("unknown-dir");
    std::fs::create_dir(&unknown).unwrap();
    assert!(
        f.db.cleanup_execution(&c.id, cmd.clone(), "unknown")
            .await
            .is_err()
    );
    assert!(unknown.exists());
    assert!(p.exists());
    std::fs::remove_dir(&unknown).unwrap();
    let link = p.join("src/external");
    symlink(&outside, &link).unwrap();
    assert!(
        f.db.cleanup_execution(&c.id, cmd.clone(), "symlink")
            .await
            .is_err()
    );
    assert!(link.is_symlink());
    assert!(outside.join("preserve").exists());
    assert_eq!(
        count(&f.db, "SELECT count(*) FROM workspace_cleanup_intents").await,
        0
    );
    std::fs::remove_file(&link).unwrap();
    assert!(
        f.db.cleanup_execution(&c.id, cmd, "valid")
            .await
            .unwrap()
            .cleaned
    );
    assert!(f.db.acceptance_artifact(&artifact).await.is_ok());
    assert!(outside.join("preserve").exists());
}

#[tokio::test]
async fn cleanup_recovers_durable_intent_after_detach_or_removal() {
    use atm_application::{definitions::canonical_hash, tasks::CleanupCommand};
    use std::os::unix::fs::MetadataExt;
    for already_removed in [false, true] {
        let f = Fixture::new().await;
        let (c, revision, artifact) = completed_cleanup_fixture(&f).await;
        let root = c.repositories[0].workspace_path.parent().unwrap();
        let tomb = root.parent().unwrap().join(format!(".cleanup-{}", c.id));
        let m = std::fs::symlink_metadata(root).unwrap();
        let root_key = format!("{}:{}", m.dev(), m.ino());
        let cmd = CleanupCommand {
            revision,
            confirm_dirty: false,
        };
        // Test-only crash boundary: durable exact intent, real filesystem rename,
        // and optionally finished removal before the final SQLite transaction.
        sqlx::query("INSERT INTO workspace_cleanup_intents(execution_id,execution_revision,request_hash,root_key,dirty_repositories_json,status,created_at) VALUES(?,?,?,?,'[]','PENDING','2026-01-01T00:00:00Z')").bind(&c.id).bind(revision).bind(canonical_hash(&cmd).unwrap()).bind(root_key).execute(f.db.pool()).await.unwrap();
        std::fs::rename(root, &tomb).unwrap();
        if already_removed {
            std::fs::remove_dir_all(&tomb).unwrap();
        }
        let result =
            f.db.cleanup_execution(&c.id, cmd, "resume-cleanup")
                .await
                .unwrap();
        assert!(result.cleaned);
        assert!(!root.exists());
        assert!(!tomb.exists());
        assert_eq!(result.revision, revision + 1);
        assert_eq!(
            count(
                &f.db,
                "SELECT count(*) FROM workspace_cleanup_intents WHERE status='REMOVED'"
            )
            .await,
            1
        );
        assert!(f.db.acceptance_artifact(&artifact).await.is_ok());
    }
}

#[tokio::test]
async fn offline_backup_restore_preserves_history_and_inert_workspace_disables_dispatch() {
    use atm_application::{
        settings::CredentialInput,
        tasks::{Priority, StartMode, TaskStatus},
    };
    use atm_infrastructure::backup::{backup_data, restore_data};
    let f = Fixture::new().await;
    let (c, _, artifact) = completed_cleanup_fixture(&f).await;
    let source = f.dir.path().to_owned();
    let archive = f.temp.path().join("backup");
    let restored = f.temp.path().join("restored");
    let proof = f.db.acceptance_artifact(&artifact).await.unwrap();
    let queued = f
        .task(
            "restore queued",
            &f.project,
            vec![f.repos[1].clone()],
            Priority::Normal,
            StartMode::Auto,
        )
        .await;
    let provider: (String, i64) = sqlx::query_as("SELECT id,revision FROM providers LIMIT 1")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    f.db.set_provider_credential(
        &provider.0,
        CredentialInput {
            revision: provider.1,
            credential: "synthetic-fixture-key-not-real".into(),
        },
    )
    .await
    .unwrap();
    let original = c.repositories[0].workspace_path.join("src/inert");
    std::fs::write(&original, b"retained operator bytes").unwrap();
    assert!(
        backup_data(&source, &archive, false).await.is_err(),
        "live singleton lock must block backup"
    );
    assert!(!archive.exists());
    f.db.close().await;
    drop(f.dir);
    let summary = backup_data(&source, &archive, false).await.unwrap();
    assert!(!summary.credentials_included);
    assert!(archive.join("manifest.json").exists());
    assert!(!archive.join("data/secrets").exists());
    let result = restore_data(&archive, &restored).await.unwrap();
    assert_eq!(result.disabled_queue_entries, 1);
    assert_eq!(result.cleared_credentials, 1);
    let restored_ws = restored
        .join("restored-workspaces/current")
        .join(&c.id)
        .join(&c.repositories[0].repository_id)
        .join("src/inert");
    assert_eq!(
        std::fs::read(restored_ws).unwrap(),
        b"retained operator bytes"
    );
    assert!(!restored.join("workspaces").exists());
    assert!(original.exists());
    let guard = DataDirectory::open(&restored).unwrap();
    let db = Database::open(guard.path()).await.unwrap();
    assert_eq!(db.integrity().await.unwrap(), "ok");
    assert_eq!(db.acceptance_artifact(&artifact).await.unwrap(), proof);
    assert_eq!(
        db.get_task(&c.task_id).await.unwrap().item.status,
        TaskStatus::Completed
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM execution_repositories WHERE provisioning_status='CLEANUP_NEEDED'"
        )
        .await,
        1
    );
    assert_eq!(
        db.get_task(&queued.id).await.unwrap().item.status,
        TaskStatus::Queued
    );
    assert!(
        db.get_task(&queued.id)
            .await
            .unwrap()
            .item
            .allowed_commands
            .contains(&"run".to_owned())
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM queue_entries WHERE enabled=1").await,
        0
    );
    assert!(db.claim_next(chrono::Utc::now()).await.unwrap().is_none());
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM providers WHERE credential_ref IS NOT NULL"
        )
        .await,
        0
    );
    db.close().await;
    drop(guard);
    assert!(
        restore_data(&archive, &restored).await.is_err(),
        "never overwrite an existing target"
    );
    let tamper = f.temp.path().join("tampered-restore");
    std::fs::write(
        archive
            .join("data/artifacts")
            .join(&c.id)
            .join(format!("{artifact}.json")),
        b"changed",
    )
    .unwrap();
    assert!(restore_data(&archive, &tamper).await.is_err());
    assert!(!tamper.exists());
}
#[tokio::test]
async fn offline_backup_rejects_unreconciled_execution_even_after_lock_release() {
    use atm_infrastructure::backup::backup_data;
    let f = Fixture::new().await;
    let (_c, _step) = broker_fixture(&f, 0, DEVELOPER_POLICY, "src").await;
    let source = f.dir.path().to_owned();
    let dest = f.temp.path().join("uncertain-backup");
    f.db.close().await;
    drop(f.dir);
    assert!(backup_data(&source, &dest, false).await.is_err());
    assert!(!dest.exists());
}

#[tokio::test]
async fn offline_backup_credentials_are_explicit_and_migration_tamper_is_rejected() {
    use atm_application::settings::CredentialInput;
    use atm_infrastructure::backup::{backup_data, restore_data};
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await;
    let provider: (String, i64) = sqlx::query_as("SELECT id,revision FROM providers LIMIT 1")
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    f.db.set_provider_credential(
        &provider.0,
        CredentialInput {
            revision: provider.1,
            credential: "synthetic-backup-opt-in".into(),
        },
    )
    .await
    .unwrap();
    let reference: String = sqlx::query_scalar("SELECT credential_ref FROM providers WHERE id=?")
        .bind(&provider.0)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    let source = f.dir.path().to_owned();
    let archive = f.temp.path().join("private-credential-backup");
    let restored = f.temp.path().join("private-restored");
    f.db.close().await;
    drop(f.dir);
    let backup = backup_data(&source, &archive, true).await.unwrap();
    assert!(backup.credentials_included);
    let secret = archive.join("data/secrets").join(&reference);
    assert_eq!(
        std::fs::symlink_metadata(&secret)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let restored_result = restore_data(&archive, &restored).await.unwrap();
    assert!(restored_result.credentials_included);
    assert_eq!(restored_result.cleared_credentials, 0);
    let guard = DataDirectory::open(&restored).unwrap();
    let db = Database::open(guard.path()).await.unwrap();
    assert!(db.get_provider(&provider.0).await.unwrap().item.configured);
    db.close().await;
    drop(guard);
    // A structurally intact SQLite file with a corrupted applied migration checksum is not accepted as an app backup.
    let original = DataDirectory::open(&source).unwrap();
    let db = Database::open(original.path()).await.unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET checksum=x'00' WHERE version=(SELECT MIN(version) FROM _sqlx_migrations)").execute(db.pool()).await.unwrap();
    db.close().await;
    drop(original);
    let bad = f.temp.path().join("corrupted-ledger-backup");
    assert!(backup_data(&source, &bad, false).await.is_err());
    assert!(!bad.exists());
}
