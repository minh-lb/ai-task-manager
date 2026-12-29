use atm_application::{AuditActor, NewAudit, NewEvent};
use atm_infrastructure::{DataDirectory, Database};
use serde_json::json;
use tempfile::tempdir;

#[tokio::test]
async fn migration_outbox_and_rollback() {
    let tmp = tempdir().unwrap();
    let dir = DataDirectory::open(&tmp.path().join("data")).unwrap();
    assert!(DataDirectory::open(dir.path()).is_err());
    let db = Database::open(dir.path()).await.unwrap();
    assert_eq!(db.integrity().await.unwrap(), "ok");
    let mut tx = db.begin().await.unwrap();
    let id = atm_domain::Id::new();
    Database::append_event(
        &mut tx,
        NewEvent::new("fixture.created", id, json!({"safe":true})),
    )
    .await
    .unwrap();
    Database::append_audit(
        &mut tx,
        NewAudit {
            actor: AuditActor::Operator,
            event_type: "fixture.created".into(),
            entity_id: id,
            correlation_id: id,
            payload: json!({}),
        },
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    let audits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(audits, 0);
    assert!(db.events(0, 50).await.unwrap().items.is_empty());
    let mut tx = db.begin().await.unwrap();
    Database::append_event(&mut tx, NewEvent::new("fixture.created", id, json!({})))
        .await
        .unwrap();
    Database::append_audit(
        &mut tx,
        NewAudit {
            actor: AuditActor::Operator,
            event_type: "fixture.created".into(),
            entity_id: id,
            correlation_id: id,
            payload: json!({}),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let audits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(audits, 1);
    let page = db.events(0, 50).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].entity_id, id.to_string());
    assert_eq!(page.next_cursor, page.latest_cursor);
    assert!(
        db.events(page.next_cursor, 50)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    db.close().await;
    drop(dir);
    let dir = DataDirectory::open(&tmp.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    assert_eq!(db.events(0, 50).await.unwrap().items.len(), 1);
}

#[test]
#[cfg(unix)]
fn unsafe_directory_and_symlink_denied() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempdir().unwrap();
    let unsafe_path = tmp.path().join("unsafe");
    std::fs::create_dir(&unsafe_path).unwrap();
    std::fs::set_permissions(&unsafe_path, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(DataDirectory::open(&unsafe_path).is_err());
    let link = tmp.path().join("link");
    symlink(&unsafe_path, &link).unwrap();
    assert!(DataDirectory::open(&link).is_err());
}

#[tokio::test]
async fn failed_migration_rolls_back_schema_change() {
    use sqlx::migrate::Migrator;
    let tmp = tempdir().unwrap();
    let dir = DataDirectory::open(&tmp.path().join("data")).unwrap();
    let db = Database::open(dir.path()).await.unwrap();
    let mig = tmp.path().join("migrations");
    std::fs::create_dir(&mig).unwrap();
    std::fs::write(
        mig.join("0001_baseline.sql"),
        include_str!("../../../migrations/0001_baseline.sql"),
    )
    .unwrap();
    std::fs::write(
        mig.join("0002_failure.sql"),
        "CREATE TABLE rollback_probe(id INTEGER); INSERT INTO missing_table VALUES(1);",
    )
    .unwrap();
    let migrator = Migrator::new(mig.as_path()).await.unwrap();
    assert!(migrator.run(db.pool()).await.is_err());
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name='rollback_probe'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(count, 0);
    assert_eq!(db.integrity().await.unwrap(), "ok");
}
