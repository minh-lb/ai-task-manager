use atm_application::{
    catalog::ArchiveRequest,
    settings::{CredentialInput, PatchProvider, ProviderInput, ProviderKind},
};
use atm_infrastructure::{DataDirectory, Database, catalog::CatalogError};
use tempfile::tempdir;
fn provider() -> ProviderInput {
    ProviderInput {
        name: "Test".into(),
        kind: ProviderKind::Openai,
        endpoint: "https://api.openai.com/v1".into(),
        model: "gpt-5.2".into(),
    }
}
#[tokio::test]
async fn provider_archive_and_material_edit_block_active_agent_references() {
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let p = db.create_provider(provider(), "provider").await.unwrap();
    let a = atm_domain::Id::new().to_string();
    let v = atm_domain::Id::new().to_string();
    let at = "2026-12-29T00:00:00.000Z";
    sqlx::query("INSERT INTO agents(id,name,created_at,updated_at) VALUES(?,?,?,?)")
        .bind(&a)
        .bind("fixture")
        .bind(at)
        .bind(at)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_versions(id,agent_id,version,config_json,content_hash,created_at) VALUES(?,?,1,?,?,?)")
      .bind(&v).bind(&a).bind(serde_json::json!({"providerId":p.id}).to_string()).bind("a".repeat(64)).bind(at).execute(db.pool()).await.unwrap();
    assert!(matches!(
        db.archive_provider(&p.id, ArchiveRequest { revision: 1 })
            .await,
        Err(CatalogError::InUse)
    ));
    let patch = PatchProvider {
        name: "Test".into(),
        kind: ProviderKind::Openai,
        endpoint: "https://api.openai.com/v1".into(),
        model: "gpt-6-luna".into(),
        revision: 1,
    };
    assert!(matches!(
        db.patch_provider(&p.id, patch).await,
        Err(CatalogError::InUse)
    ));
    // Rotation is allowed without altering endpoint/model/material.
    let p = db
        .set_provider_credential(
            &p.id,
            CredentialInput {
                revision: 1,
                credential: "synthetic-only-key".into(),
            },
        )
        .await
        .unwrap();
    assert!(p.configured);
    sqlx::query("UPDATE agents SET archived_at=? WHERE id=?")
        .bind(at)
        .bind(&a)
        .execute(db.pool())
        .await
        .unwrap();
    let w = atm_domain::Id::new().to_string();
    let wv = atm_domain::Id::new().to_string();
    sqlx::query("INSERT INTO workflows(id,name,created_at,updated_at) VALUES(?,?,?,?)")
        .bind(&w)
        .bind("Workflow fixture")
        .bind(at)
        .bind(at)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO workflow_versions(id,workflow_id,version,spec_json,content_hash,created_at) VALUES(?,?,1,?,?,?)").bind(&wv).bind(&w).bind(serde_json::json!({"steps":[{"agentVersionId":v}]}).to_string()).bind("a".repeat(64)).bind(at).execute(db.pool()).await.unwrap();
    assert!(matches!(
        db.archive_provider(&p.id, ArchiveRequest { revision: 2 })
            .await,
        Err(CatalogError::InUse)
    ));
    sqlx::query("UPDATE workflows SET archived_at=? WHERE id=?")
        .bind(at)
        .bind(&w)
        .execute(db.pool())
        .await
        .unwrap();
    let patch = PatchProvider {
        name: "Test".into(),
        kind: ProviderKind::Anthropic,
        endpoint: "https://api.anthropic.com".into(),
        model: "claude-sonnet-4-6".into(),
        revision: 2,
    };
    assert!(matches!(
        db.patch_provider(&p.id, patch).await,
        Err(CatalogError::InUse)
    ));
    db.archive_provider(&p.id, ArchiveRequest { revision: 2 })
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_dir(dir.path().join("secrets"))
            .unwrap()
            .count(),
        0
    );
    assert!(
        db.get_provider(&p.id)
            .await
            .unwrap()
            .item
            .archived_at
            .is_some()
    );
    assert_eq!(db.integrity().await.unwrap(), "ok");
}
#[cfg(unix)]
#[tokio::test]
async fn credential_rotation_is_revision_fenced_and_startup_prunes_orphans() {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let p = db.create_provider(provider(), "p").await.unwrap();
    let a = db.set_provider_credential(
        &p.id,
        CredentialInput {
            revision: 1,
            credential: "synthetic-A-do-not-log".into(),
        },
    );
    let b = db.set_provider_credential(
        &p.id,
        CredentialInput {
            revision: 1,
            credential: "synthetic-B-do-not-log".into(),
        },
    );
    let (a, b) = tokio::join!(a, b);
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert!(
        a.as_ref()
            .err()
            .or(b.as_ref().err())
            .is_some_and(|e| matches!(e, CatalogError::Revision))
    );
    let path = dir.path().join("secrets");
    assert_eq!(std::fs::read_dir(&path).unwrap().count(), 1);
    let opaque: String = sqlx::query_scalar("SELECT credential_ref FROM providers WHERE id=?")
        .bind(&p.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(opaque.parse::<atm_domain::Id>().is_ok());
    for filename in ["atm.sqlite3", "atm.sqlite3-wal"] {
        if let Ok(bytes) = std::fs::read(dir.path().join(filename)) {
            assert!(
                !bytes
                    .windows("synthetic-A-do-not-log".len())
                    .any(|b| b == b"synthetic-A-do-not-log" || b == b"synthetic-B-do-not-log")
            );
        }
    }
    let orphan = path.join(atm_domain::Id::new().to_string());
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&orphan)
        .unwrap()
        .write_all(b"orphan-fixture")
        .unwrap();
    db.close().await;
    let db = Database::open(dir.path()).await.unwrap();
    assert!(!orphan.exists());
    assert!(db.get_provider(&p.id).await.unwrap().item.configured);
    let live = path.join(&opaque);
    std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!db.get_provider(&p.id).await.unwrap().item.configured);
    std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o600)).unwrap();
    db.remove_provider_credential(&p.id, 2).await.unwrap();
    assert!(!live.exists());
}
#[cfg(unix)]
#[tokio::test]
async fn unsafe_secret_directory_and_orphan_symlinks_fail_closed() {
    use std::os::unix::fs::symlink;
    let t = tempdir().unwrap();
    let dir = DataDirectory::open(&t.path().join("data")).unwrap();
    let target = t.path().join("external");
    std::fs::create_dir(&target).unwrap();
    let path = dir.path().join("secrets");
    symlink(&target, &path).unwrap();
    assert!(Database::open(dir.path()).await.is_err());
    std::fs::remove_file(&path).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    db.close().await;
    let sentinel = target.join("sentinel");
    std::fs::write(&sentinel, "unchanged").unwrap();
    let unsafe_orphan = path.join(atm_domain::Id::new().to_string());
    symlink(&sentinel, &unsafe_orphan).unwrap();
    assert!(Database::open(dir.path()).await.is_err());
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "unchanged");
    assert!(
        std::fs::symlink_metadata(&unsafe_orphan)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}
