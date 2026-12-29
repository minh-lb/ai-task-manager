use atm_application::catalog::{CatalogQuery, CreateProject, PatchRepository, RepositoryInput};
use atm_infrastructure::{DataDirectory, Database, catalog::CatalogError, git};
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
fn repo(dir: &Path) {
    std::fs::create_dir(dir).unwrap();
    run(dir, &["init", "-b", "main"]);
    std::fs::write(dir.join("f"), "base").unwrap();
    run(dir, &["add", "f"]);
    run(
        dir,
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
}
fn input(path: &Path, name: &str) -> RepositoryInput {
    RepositoryInput {
        name: name.into(),
        path: path.to_str().unwrap().into(),
        default_branch: "main".into(),
        checks: vec![],
    }
}
#[tokio::test]
async fn independent_repo_identity_and_archive_guards() {
    let t = tempdir().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    repo(&a);
    repo(&b);
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let p = db
        .create_project(CreateProject { name: "P".into() }, "p")
        .await
        .unwrap();
    let other = db
        .create_project(
            CreateProject {
                name: "Other".into(),
            },
            "other",
        )
        .await
        .unwrap();
    let r = db
        .create_repository(&p.id, input(&a, "A"), "a")
        .await
        .unwrap();
    let second = db
        .create_repository(&p.id, input(&b, "B"), "b")
        .await
        .unwrap();
    let alias = db
        .create_repository(&other.id, input(&a, "shared"), "alias")
        .await
        .unwrap();
    assert_eq!(r.common_dir_key, alias.common_dir_key);
    assert_ne!(r.common_dir_key, second.common_dir_key);
    let page = db
        .list_repositories(
            &p.id,
            CatalogQuery {
                cursor: None,
                limit: 50,
                include_archived: false,
                q: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(
        db.get_project(&p.id).await.unwrap().item.repository_count,
        2
    );
    // Seed a future-lifecycle read-only job and its task with valid FK resources.
    let stamp = "2026-12-29T00:00:00.000Z";
    let agent = atm_domain::Id::new().to_string();
    let version = atm_domain::Id::new().to_string();
    let task = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO agents(id,name,created_at,updated_at) VALUES(?,?,?,?)")
        .bind(&agent)
        .bind("fixture")
        .bind(stamp)
        .bind(stamp)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_versions(id,agent_id,version,config_json,content_hash,created_at) VALUES(?,?,1,'{}',?,?)").bind(&version).bind(&agent).bind("0".repeat(64)).bind(stamp).execute(db.pool()).await.unwrap();
    sqlx::query("INSERT INTO tasks(id,project_id,title,instructions,mode,agent_version_id,status,created_at,updated_at) VALUES(?,?, 'Fixture','read only','single_agent',?,'GENERATING_GOAL',?,?)").bind(&task).bind(&p.id).bind(&version).bind(stamp).bind(stamp).execute(db.pool()).await.unwrap();
    sqlx::query("INSERT INTO task_repositories(task_id,project_id,repository_id) VALUES(?,?,?)")
        .bind(&task)
        .bind(&p.id)
        .bind(&r.id)
        .execute(db.pool())
        .await
        .unwrap();
    assert!(matches!(
        db.archive_project(&p.id, 1).await,
        Err(CatalogError::InUse)
    ));
    assert!(matches!(
        db.archive_repository(&r.id, 1).await,
        Err(CatalogError::InUse)
    ));
    let patch = PatchRepository {
        name: "Changed".into(),
        path: a.to_str().unwrap().into(),
        default_branch: "main".into(),
        checks: vec![],
        revision: 1,
    };
    assert!(matches!(
        db.patch_repository(&r.id, patch).await,
        Err(CatalogError::InUse)
    ));
    db.archive_repository(&second.id, 1).await.unwrap();
    assert!(b.exists());
    // Inactive historical task must survive archive. No physical remove.
    sqlx::query("UPDATE tasks SET status='STOPPED' WHERE id=?")
        .bind(&task)
        .execute(db.pool())
        .await
        .unwrap();
    db.archive_repository(&r.id, 1).await.unwrap();
    db.archive_project(&p.id, 1).await.unwrap();
    assert!(
        db.get_project(&p.id)
            .await
            .unwrap()
            .item
            .archived_at
            .is_some()
    );
    assert!(
        db.get_repository(&r.id)
            .await
            .unwrap()
            .item
            .archived_at
            .is_some()
    );
    assert_eq!(db.integrity().await.unwrap(), "ok");
}
#[tokio::test]
async fn git_inspection_fails_closed_for_unsupported_roots() {
    let t = tempdir().unwrap();
    let a = t.path().join("a");
    repo(&a);
    let base = git::inspect(a.to_str().unwrap(), "main").await.unwrap();
    let nested = a.join("nested");
    std::fs::create_dir(&nested).unwrap();
    assert!(
        git::inspect(nested.to_str().unwrap(), "main")
            .await
            .is_err()
    );
    let bare = t.path().join("bare");
    std::fs::create_dir(&bare).unwrap();
    run(&bare, &["init", "--bare"]);
    assert!(git::inspect(bare.to_str().unwrap(), "main").await.is_err());
    let linked = t.path().join("linked");
    run(
        &a,
        &["worktree", "add", "-b", "other", linked.to_str().unwrap()],
    );
    assert!(
        git::inspect(linked.to_str().unwrap(), "other")
            .await
            .is_err()
    );
    assert!(git::inspect(a.to_str().unwrap(), "--help").await.is_err());
    assert!(git::inspect(a.to_str().unwrap(), "missing").await.is_err());
    assert_eq!(
        git::inspect(a.to_str().unwrap(), "main").await.unwrap(),
        base
    );
}
