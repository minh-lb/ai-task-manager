use atm_application::{
    catalog::{CatalogQuery, CheckInput, CreateProject, RepositoryInput},
    definitions::{
        AgentConfig, DEVELOPER_POLICY, OnFail, REVIEWER_POLICY, RetryPolicy, StepKind,
        WorkflowSpec, WorkflowStep, text_hash,
    },
};
use atm_infrastructure::{DataDirectory, Database, catalog::CatalogError};
use std::{path::Path, process::Command};
use tempfile::tempdir;
fn run(dir: &Path, args: &[&str]) {
    let r = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
}
#[tokio::test]
async fn trusted_skill_import_is_bounded_text_only_and_immutable() {
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let folder = t.path().join("sample");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("SKILL.md");
    std::fs::write(&path, "# Trusted\nRead only text.").unwrap();
    assert!(matches!(
        db.import_skill(&path, false).await,
        Err(CatalogError::Invalid)
    ));
    let one = db.import_skill(&path, true).await.unwrap();
    assert_eq!(one.name, "sample");
    assert_eq!(one.version, 1);
    assert_eq!(one.content_hash, text_hash(b"# Trusted\nRead only text."));
    assert_eq!(db.import_skill(&path, true).await.unwrap().id, one.id);
    std::fs::write(&path, "# Revised\nNo execution.").unwrap();
    let two = db.import_skill(&path, true).await.unwrap();
    assert_eq!(two.version, 2);
    assert_ne!(one.id, two.id);
    let page = db
        .list_skills(CatalogQuery {
            cursor: None,
            limit: 1,
            include_archived: false,
            q: Some("sample".into()),
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.next_cursor.is_some());
    let next = db
        .list_skills(CatalogQuery {
            cursor: page.next_cursor,
            limit: 1,
            include_archived: false,
            q: Some("sample".into()),
        })
        .await
        .unwrap();
    assert_ne!(page.items[0].id, next.items[0].id);
    assert!(next.next_cursor.is_none());
    assert!(
        sqlx::query("UPDATE skill_contents SET content='changed' WHERE content_hash=?")
            .bind(&one.content_hash)
            .execute(db.pool())
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM skill_versions WHERE id=?")
            .bind(&one.id)
            .execute(db.pool())
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE tool_policies SET policy_json='{}' WHERE id=?")
            .bind(DEVELOPER_POLICY)
            .execute(db.pool())
            .await
            .is_err()
    );
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    assert!(matches!(
        db.import_skill(&path, true).await,
        Err(CatalogError::Invalid)
    ));
    std::fs::write(&path, vec![b'x'; 65537]).unwrap();
    assert!(matches!(
        db.import_skill(&path, true).await,
        Err(CatalogError::Invalid)
    ));
    #[cfg(unix)]
    {
        let link = folder.join("link.md");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(matches!(
            db.import_skill(&link, true).await,
            Err(CatalogError::Invalid)
        ));
    }
}
#[tokio::test]
async fn workflow_check_and_repair_references_are_validated() {
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let p = db
        .create_provider(
            atm_application::settings::ProviderInput {
                name: "Fixture".into(),
                kind: atm_application::settings::ProviderKind::Openai,
                endpoint: "https://api.openai.com/v1".into(),
                model: "gpt-5.2".into(),
            },
            "p",
        )
        .await
        .unwrap();
    let skill = t.path().join("trusted.md");
    std::fs::write(&skill, "Trusted prompt.").unwrap();
    let skill = db.import_skill(&skill, true).await.unwrap();
    let agent = db
        .create_agent(
            AgentConfig {
                name: "Developer".into(),
                provider_id: p.id.clone(),
                model: "gpt-5.2".into(),
                system_prompt: "Implement".into(),
                skill_version_ids: vec![skill.id.clone()],
                tool_policy_id: DEVELOPER_POLICY.into(),
                timeout_seconds: 600,
            },
            "a",
        )
        .await
        .unwrap();
    let reviewer = db
        .create_agent(
            AgentConfig {
                name: "Reviewer".into(),
                provider_id: p.id,
                model: "gpt-5.2".into(),
                system_prompt: "Review".into(),
                skill_version_ids: vec![],
                tool_policy_id: REVIEWER_POLICY.into(),
                timeout_seconds: 600,
            },
            "r",
        )
        .await
        .unwrap();
    let project = db
        .create_project(CreateProject { name: "P".into() }, "project")
        .await
        .unwrap();
    let source = t.path().join("repo");
    std::fs::create_dir(&source).unwrap();
    run(&source, &["init", "-b", "main"]);
    std::fs::write(source.join("f"), "base").unwrap();
    run(&source, &["add", "f"]);
    run(
        &source,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "base",
        ],
    );
    let r = db
        .create_repository(
            &project.id,
            RepositoryInput {
                name: "Repo".into(),
                path: source.to_str().unwrap().into(),
                default_branch: "main".into(),
                checks: vec![CheckInput {
                    id: None,
                    argv: vec!["true".into()],
                    cwd_relative: ".".into(),
                    timeout_seconds: 10,
                    expected_exit_code: 0,
                    required: true,
                }],
            },
            "repo",
        )
        .await
        .unwrap();
    let mut w = WorkflowSpec {
        name: "Ship".into(),
        steps: vec![
            WorkflowStep {
                id: "dev".into(),
                name: "Develop".into(),
                kind: StepKind::Agent,
                agent_version_id: Some(agent.latest_version.id.clone()),
                check_ids: vec![],
                depends_on: vec![],
                required: true,
                timeout_seconds: 60,
                on_fail: OnFail::Fail,
            },
            WorkflowStep {
                id: "test".into(),
                name: "Test".into(),
                kind: StepKind::Check,
                agent_version_id: None,
                check_ids: vec![r.checks[0].id.clone()],
                depends_on: vec!["dev".into()],
                required: true,
                timeout_seconds: 60,
                on_fail: OnFail::Fix,
            },
            WorkflowStep {
                id: "verify".into(),
                name: "Verify Goal".into(),
                kind: StepKind::VerifyGoal,
                agent_version_id: None,
                check_ids: vec![],
                depends_on: vec!["test".into()],
                required: true,
                timeout_seconds: 60,
                on_fail: OnFail::Fail,
            },
        ],
        retry_policy: RetryPolicy {
            max_transient_retries: 3,
            max_fix_rounds: 2,
        },
        manual_acceptance: true,
        repair_agent_version_id: Some(agent.latest_version.id.clone()),
    };
    let mut bad = w.clone();
    bad.repair_agent_version_id = Some(reviewer.latest_version.id.clone());
    assert!(matches!(
        db.create_workflow(bad, "bad-repair").await,
        Err(CatalogError::Invalid)
    ));
    let mut bad = w.clone();
    bad.steps[1].check_ids = vec![atm_domain::Id::new().to_string()];
    assert!(matches!(
        db.create_workflow(bad, "bad-check").await,
        Err(CatalogError::Invalid)
    ));
    let mut bad = w.clone();
    bad.steps[2].depends_on = vec!["dev".into()];
    assert!(matches!(
        db.create_workflow(bad, "missing-required").await,
        Err(CatalogError::Invalid)
    ));
    let mut bad = w.clone();
    bad.steps[1].depends_on = vec!["test".into()];
    assert!(matches!(
        db.create_workflow(bad, "self-cycle").await,
        Err(CatalogError::Invalid)
    ));
    w.steps.push(WorkflowStep {
        id: "optional".into(),
        name: "Optional review".into(),
        kind: StepKind::Agent,
        agent_version_id: Some(reviewer.latest_version.id),
        check_ids: vec![],
        depends_on: vec!["dev".into()],
        required: false,
        timeout_seconds: 60,
        on_fail: OnFail::Fail,
    });
    let valid = db.create_workflow(w, "good").await.unwrap();
    assert_eq!(valid.latest_version.config.steps.len(), 4);
    let task = atm_domain::Id::new().to_string();
    let stamp = "2026-12-29T00:00:00.000Z";
    sqlx::query("INSERT INTO tasks(id,project_id,title,instructions,mode,workflow_version_id,status,created_at,updated_at) VALUES(?,?, 'Fixture','Goal pending','workflow',?,'DRAFT',?,?)")
        .bind(&task).bind(&project.id).bind(&valid.latest_version.id).bind(stamp).bind(stamp).execute(db.pool()).await.unwrap();
    assert!(matches!(
        db.archive_workflow(
            &valid.id,
            atm_application::catalog::ArchiveRequest { revision: 1 }
        )
        .await,
        Err(CatalogError::InUse)
    ));
    assert!(matches!(
        db.archive_agent(
            &agent.id,
            atm_application::catalog::ArchiveRequest { revision: 1 }
        )
        .await,
        Err(CatalogError::InUse)
    ));
    sqlx::query("UPDATE tasks SET status='STOPPED' WHERE id=?")
        .bind(&task)
        .execute(db.pool())
        .await
        .unwrap();
    db.archive_workflow(
        &valid.id,
        atm_application::catalog::ArchiveRequest { revision: 1 },
    )
    .await
    .unwrap();
    db.archive_agent(
        &agent.id,
        atm_application::catalog::ArchiveRequest { revision: 1 },
    )
    .await
    .unwrap();

    assert!(
        sqlx::query("UPDATE workflow_versions SET spec_json='{}' WHERE id=?")
            .bind(&valid.latest_version.id)
            .execute(db.pool())
            .await
            .is_err()
    );
}
