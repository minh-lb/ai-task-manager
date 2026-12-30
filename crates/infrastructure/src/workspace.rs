//! Fenced workspace provisioning saga. No runtime process/agent or public endpoint.
use crate::{
    Database,
    catalog::{self, CatalogError},
    scheduler::{ClaimedRepository, execution_record},
    tasks::task_tx,
    workspace_git::{self, Failure, OwnedDir},
};
use atm_application::{
    goals::{GoalEnvelope, GoalSource},
    tasks::TaskStatus,
};
use atm_domain::Id;
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
type Result<T> = std::result::Result<T, CatalogError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionOutcome {
    Ready,
    Failed,
    Interrupted,
}
struct Saga {
    id: String,
    task_id: String,
    claim_token: String,
    token: String,
    repositories: Vec<ClaimedRepository>,
    timeout: std::time::Duration,
}
fn canonical_id(id: &str) -> bool {
    id.parse::<Id>().is_ok_and(|p| p.to_string() == id)
}
async fn fence(tx: &mut Transaction<'_, Sqlite>, s: &Saga) -> Result<i64> {
    let row=sqlx::query("SELECT revision FROM executions WHERE id=? AND task_id=? AND claim_token=? AND provisioning_token=? AND status='PREPARING' AND runner_id IS NULL AND stopped_confirmed=0 AND provisioned_at IS NULL").bind(&s.id).bind(&s.task_id).bind(&s.claim_token).bind(&s.token).fetch_optional(&mut **tx).await?.ok_or(CatalogError::InUse)?;
    let locks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repo_locks WHERE execution_id=? AND claim_token=?",
    )
    .bind(&s.id)
    .bind(&s.claim_token)
    .fetch_one(&mut **tx)
    .await?;
    if locks != s.repositories.len() as i64 {
        return Err(CatalogError::InUse);
    }
    for r in &s.repositories {
        let n:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM repo_locks WHERE execution_id=? AND claim_token=? AND common_dir_key=?)").bind(&s.id).bind(&s.claim_token).bind(&r.common_dir_key).fetch_one(&mut **tx).await?;
        if n != 1 {
            return Err(CatalogError::InUse);
        }
    }
    Ok(row.try_get("revision")?)
}
impl Database {
    async fn reserve_provisioning(&self, id: &str, claim: &str) -> Result<Saga> {
        if !canonical_id(id) || !canonical_id(claim) {
            return Err(CatalogError::Invalid);
        }
        let mut tx = self.begin().await?;
        let row=sqlx::query("SELECT task_id,goal_id,goal_hash,snapshot_json,revision FROM executions WHERE id=? AND claim_token=? AND status='PREPARING' AND provisioning_token IS NULL AND provisioned_at IS NULL AND runner_id IS NULL AND stopped_confirmed=0").bind(id).bind(claim).fetch_optional(&mut *tx).await?.ok_or(CatalogError::InUse)?;
        let task_id: String = row.try_get("task_id")?;
        let goal_id: String = row.try_get("goal_id")?;
        let goal_hash: String = row.try_get("goal_hash")?;
        let env: GoalEnvelope = serde_json::from_str(&row.try_get::<String, _>("snapshot_json")?)?;
        if env.schema_version != 1 || env.task_id != task_id || env.hash()? != goal_hash {
            return Err(CatalogError::GoalStale);
        }
        let task = task_tx(&mut tx, &task_id).await?;
        let matches = |g: &atm_application::tasks::GoalSummary| {
            g.id == goal_id && g.hash == goal_hash && g.approved
        };
        if task.status != TaskStatus::Running
            || !task.current_goal.as_ref().is_some_and(matches)
            || !task.effective_goal.as_ref().is_some_and(matches)
        {
            return Err(CatalogError::GoalStale);
        }
        let v = crate::goal_versions::version(
            &mut tx,
            &task_id,
            task.current_goal
                .as_ref()
                .ok_or(CatalogError::GoalStale)?
                .version,
        )
        .await?;
        if v.source == GoalSource::DevelopmentFixture
            || v.hash != goal_hash
            || v.id != goal_id
            || !v.approved
            || !v.current
        {
            return Err(CatalogError::GoalStale);
        }
        let repositories = self.claim_paths(id, &env)?;
        if repositories.is_empty() {
            return Err(CatalogError::Invalid);
        }
        let n: i64 =
            sqlx::query_scalar("SELECT count(*) FROM execution_repositories WHERE execution_id=?")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if n != repositories.len() as i64 {
            return Err(CatalogError::InUse);
        }
        for r in &repositories {
            let n:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM execution_repositories WHERE execution_id=? AND repository_id=? AND canonical_path=? AND common_dir_key=? AND source_branch=? AND base_commit=? AND working_branch=? AND workspace_path=? AND provisioning_status='PENDING')").bind(id).bind(&r.repository_id).bind(&r.canonical_path).bind(&r.common_dir_key).bind(&r.source_branch).bind(&r.base_commit).bind(&r.working_branch).bind(r.workspace_path.to_str().ok_or(CatalogError::Invalid)?).fetch_one(&mut *tx).await?;
            if n != 1 {
                return Err(CatalogError::InUse);
            }
        }
        let token = catalog::id();
        let revision: i64 = row.try_get("revision")?;
        sqlx::query("UPDATE executions SET provisioning_token=?,revision=revision+1,updated_at=? WHERE id=?").bind(&token).bind(catalog::now()).bind(id).execute(&mut *tx).await?;
        let general_raw: String =
            sqlx::query_scalar("SELECT value_json FROM settings WHERE key='general'")
                .fetch_one(&mut *tx)
                .await?;
        let general: atm_application::settings::GeneralSettings =
            serde_json::from_str(&general_raw)?;
        if !general.valid() {
            return Err(CatalogError::Invalid);
        }
        let saga = Saga {
            id: id.into(),
            task_id,
            claim_token: claim.into(),
            token,
            repositories,
            timeout: std::time::Duration::from_secs(general.run_timeout_seconds as u64),
        };
        fence(&mut tx, &saga).await?;
        execution_record(
            &mut tx,
            &saga.task_id,
            id,
            revision + 1,
            "execution.provisioning_started",
            json!({"repositoryCount":saga.repositories.len()}),
        )
        .await?;
        tx.commit().await?;
        Ok(saga)
    }
    async fn mark_created(
        &self,
        s: &Saga,
        repo: &str,
        workspace_key: &str,
        baseline: &workspace_git::BaseManifest,
    ) -> Result<()> {
        let manifest = serde_json::to_string(baseline)?;
        if manifest.len() > 64 * 1024 * 1024 {
            return Err(CatalogError::Invalid);
        }
        let hash = atm_application::definitions::canonical_hash(baseline)?;
        let mut tx = self.begin().await?;
        let rev = fence(&mut tx, s).await?;
        let n=sqlx::query("UPDATE execution_repositories SET provisioning_status='CREATED',workspace_key=?,base_manifest_json=?,base_manifest_hash=? WHERE execution_id=? AND repository_id=? AND provisioning_status='PENDING'").bind(workspace_key).bind(manifest).bind(hash).bind(&s.id).bind(repo).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(CatalogError::InUse);
        }
        sqlx::query("UPDATE executions SET revision=revision+1,updated_at=? WHERE id=?")
            .bind(catalog::now())
            .bind(&s.id)
            .execute(&mut *tx)
            .await?;
        execution_record(
            &mut tx,
            &s.task_id,
            &s.id,
            rev + 1,
            "execution.repository_provisioned",
            json!({"repositoryId":repo}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    async fn mark_provisioned(&self, s: &Saga) -> Result<()> {
        let mut tx = self.begin().await?;
        let rev = fence(&mut tx, s).await?;
        let created:i64=sqlx::query_scalar("SELECT count(*) FROM execution_repositories WHERE execution_id=? AND provisioning_status='CREATED'").bind(&s.id).fetch_one(&mut *tx).await?;
        if created != s.repositories.len() as i64 {
            return Err(CatalogError::InUse);
        }
        let now = catalog::now();
        sqlx::query(
            "UPDATE executions SET provisioned_at=?,revision=revision+1,updated_at=? WHERE id=?",
        )
        .bind(&now)
        .bind(&now)
        .bind(&s.id)
        .execute(&mut *tx)
        .await?;
        execution_record(
            &mut tx,
            &s.task_id,
            &s.id,
            rev + 1,
            "execution.provisioned",
            json!({"repositoryCount":created}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    async fn failed_provision(
        &self,
        s: &Saga,
        root: Option<&OwnedDir>,
        failure: Failure,
    ) -> Result<ProvisionOutcome> {
        // Only automatically discard a root this exact saga created, with every trusted child
        // known stopped and no possible runtime writer. An uncertain path/process retains locks.
        let mut uncertain = failure.uncertain;
        let mut code = failure.code;
        if !uncertain {
            // Verify database claim before cleanup; no SQLite write transaction over filesystem.
            let mut read = self.pool().begin().await?;
            fence(&mut read, s).await?;
            let created:Vec<String>=sqlx::query_scalar("SELECT repository_id FROM execution_repositories WHERE execution_id=? AND provisioning_status='CREATED'").bind(&s.id).fetch_all(&mut *read).await?;
            read.commit().await?;
            match root {
                Some(r) => {
                    let mut check = r.verify_entries(&s.repositories);
                    if check.is_ok() {
                        for repo in s
                            .repositories
                            .iter()
                            .filter(|r| created.contains(&r.repository_id))
                        {
                            if let Err(e) = workspace_git::verify_clean(r, repo).await {
                                check = Err(e);
                                break;
                            }
                        }
                    }
                    if let Err(e) = check.and_then(|_| r.rollback()) {
                        uncertain = true;
                        code = e.code
                    }
                }
                None => {
                    uncertain = true;
                    code = "WORKSPACE_CLEANUP_NEEDED"
                }
            }
        }
        let mut tx = self.begin().await?;
        let rev = fence(&mut tx, s).await?;
        let task = task_tx(&mut tx, &s.task_id).await?;
        let now = catalog::now();
        let status = if uncertain { "INTERRUPTED" } else { "FAILED" };
        if uncertain {
            sqlx::query("UPDATE execution_repositories SET provisioning_status='CLEANUP_NEEDED' WHERE execution_id=?").bind(&s.id).execute(&mut *tx).await?;
        } else {
            sqlx::query("UPDATE execution_repositories SET provisioning_status=CASE WHEN provisioning_status='CREATED' THEN 'REMOVED' ELSE 'FAILED' END WHERE execution_id=?").bind(&s.id).execute(&mut *tx).await?;
            let n = sqlx::query("DELETE FROM repo_locks WHERE execution_id=? AND claim_token=?")
                .bind(&s.id)
                .bind(&s.claim_token)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if n != s.repositories.len() as u64 {
                return Err(CatalogError::InUse);
            }
        }
        sqlx::query("UPDATE executions SET status=?,stopped_confirmed=?,failure_reason=?,revision=revision+1,updated_at=?,finished_at=? WHERE id=?").bind(status).bind(!uncertain).bind(code).bind(&now).bind((!uncertain).then_some(&now)).bind(&s.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE tasks SET status=?,revision=revision+1,updated_at=? WHERE id=?")
            .bind(status)
            .bind(&now)
            .bind(&s.task_id)
            .execute(&mut *tx)
            .await?;
        execution_record(&mut tx,&s.task_id,&s.id,rev+1,"execution.provisioning_failed",json!({"reason":code,"status":status,"locksRetained":uncertain,"taskRevision":task.revision+1})).await?;
        tx.commit().await?;
        Ok(if uncertain {
            ProvisionOutcome::Interrupted
        } else {
            ProvisionOutcome::Failed
        })
    }
    /// Consume the persisted PREPARING intent once. No model, sandbox writer, or user
    /// repository write takes place; successful completion remains PREPARING until M5.
    pub async fn provision_claim(&self, id: &str, claim_token: &str) -> Result<ProvisionOutcome> {
        let s = self.reserve_provisioning(id, claim_token).await?;
        let parent = self.data_root.join("workspaces");
        if let Err(e) = workspace_git::private_parent(&parent) {
            return self.failed_provision(&s, None, e).await;
        }
        let root = match OwnedDir::create(&parent.join(id)) {
            Ok(r) => r,
            Err(e) => return self.failed_provision(&s, None, e).await,
        };
        let deadline = tokio::time::Instant::now() + s.timeout;
        let mut budget = workspace_git::Budget::default();
        for repo in &s.repositories {
            let attempt = tokio::time::timeout_at(
                deadline,
                workspace_git::materialize(&root, repo, &mut budget),
            )
            .await
            .unwrap_or(Err(Failure::uncertain("PROVISIONING_TIMEOUT")));
            let baseline = match attempt {
                Ok(baseline) => baseline,
                Err(e) => return self.failed_provision(&s, Some(&root), e).await,
            };
            // A database/fencing failure after FS work leaves the durable intent and locks
            // intact for startup reconciliation. Never erase work after losing authority.
            let key = match workspace_git::workspace_key(&repo.workspace_path) {
                Ok(key) => key,
                Err(e) => return self.failed_provision(&s, Some(&root), e).await,
            };
            self.mark_created(&s, &repo.repository_id, &key, &baseline)
                .await?;
        }
        if let Err(e) = root.check() {
            return self.failed_provision(&s, Some(&root), e).await;
        }
        self.mark_provisioned(&s).await?;
        Ok(ProvisionOutcome::Ready)
    }
}
