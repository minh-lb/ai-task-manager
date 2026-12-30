use crate::{
    Database, DbError,
    catalog::{self, CatalogError},
};
use atm_application::{
    catalog::{ArchiveRequest, CatalogDetail, CatalogPage, CatalogQuery},
    settings::*,
};
use sqlx::{Row, Sqlite, Transaction, sqlite::SqliteRow};
use std::collections::HashSet;

type Result<T> = std::result::Result<T, CatalogError>;
fn io(e: std::io::Error) -> CatalogError {
    CatalogError::Db(DbError::Io(e))
}
impl Database {
    pub(crate) async fn initialize_settings(&self) -> std::result::Result<(), DbError> {
        sqlx::query(
            "INSERT OR IGNORE INTO settings(key,value_json,updated_at) VALUES('general',?,?)",
        )
        .bind(serde_json::to_string(&GeneralSettings::default())?)
        .bind(catalog::now())
        .execute(self.pool())
        .await?;
        Ok(())
    }
    pub(crate) async fn reconcile_secrets(&self) -> std::result::Result<(), DbError> {
        let refs: Vec<String> = sqlx::query_scalar(
            "SELECT credential_ref FROM providers WHERE credential_ref IS NOT NULL",
        )
        .fetch_all(self.pool())
        .await?;
        self.secrets
            .prune_unreferenced(&refs.into_iter().collect::<HashSet<_>>())?;
        Ok(())
    }
    pub async fn general_settings(&self) -> Result<GeneralResponse> {
        let mut tx = self.pool().begin().await?;
        let response = general(&mut tx).await?;
        tx.commit().await?;
        Ok(response)
    }
    pub async fn patch_general_settings(&self, input: PatchGeneral) -> Result<GeneralResponse> {
        if !input.settings.valid() {
            return Err(CatalogError::Invalid);
        }
        let mut tx = self.begin().await?;
        let old = general(&mut tx).await?;
        catalog::ensure_revision(old.revision, input.revision)?;
        sqlx::query(
            "UPDATE settings SET value_json=?,revision=revision+1,updated_at=? WHERE key='general'",
        )
        .bind(serde_json::to_string(&input.settings)?)
        .bind(catalog::now())
        .execute(&mut *tx)
        .await?;
        catalog::record(&mut tx, SETTINGS_ID, "settings.updated", old.revision + 1).await?;
        if input.settings.max_fix_rounds < old.settings.max_fix_rounds {
            // A lower operator-wide limit may make a queued repair ineligible.
            // Retire only the known-stopped intent, never its workspace, lock or history.
            let exhausted = sqlx::query("SELECT id,task_id,revision FROM executions WHERE status='BLOCKED' AND stopped_confirmed=1 AND failure_reason='WAITING_FOR_SLOT' AND pending_repair_json IS NOT NULL AND fix_rounds>=?")
                .bind(input.settings.max_fix_rounds).fetch_all(&mut *tx).await?;
            for row in exhausted {
                let id: String = row.try_get("id")?;
                let task_id: String = row.try_get("task_id")?;
                let revision: i64 = row.try_get("revision")?;
                let now = catalog::now();
                sqlx::query("UPDATE executions SET pending_repair_json=NULL,failure_reason='REPAIR_BUDGET_EXHAUSTED',revision=revision+1,updated_at=? WHERE id=? AND status='BLOCKED' AND stopped_confirmed=1 AND revision=?")
                    .bind(&now).bind(&id).bind(revision).execute(&mut *tx).await?;
                let n=sqlx::query("UPDATE tasks SET revision=revision+1,updated_at=? WHERE id=? AND status='BLOCKED'")
                    .bind(&now).bind(&task_id).execute(&mut *tx).await?.rows_affected();
                if n != 1 {
                    return Err(CatalogError::InUse);
                }
                crate::scheduler::execution_record(
                    &mut tx,
                    &task_id,
                    &id,
                    revision + 1,
                    "execution.repair_budget_exhausted",
                    serde_json::json!({"reason":"GENERAL_LIMIT_REDUCED","locksRetained":true}),
                )
                .await?;
            }
        }
        let response = general(&mut tx).await?;
        tx.commit().await?;
        Ok(response)
    }
    pub async fn create_provider(&self, input: ProviderInput, key: &str) -> Result<Provider> {
        let digest = catalog::hash(&input)?;
        let mut tx = self.begin().await?;
        if let Some(p) = catalog::replay(&mut tx, "provider.create", key, &digest).await? {
            return Ok(p);
        }
        let name = catalog::name(&input.name)?;
        let config = input.config();
        if !config.valid() {
            return Err(CatalogError::Invalid);
        }
        let id = catalog::id();
        let now = catalog::now();
        sqlx::query(
            "INSERT INTO providers(id,name,config_json,created_at,updated_at) VALUES(?,?,?,?,?)",
        )
        .bind(&id)
        .bind(name)
        .bind(serde_json::to_string(&config)?)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(catalog::unique)?;
        let (p, _) = self.provider_tx(&mut tx, &id).await?;
        catalog::record(&mut tx, &id, "provider.created", 1).await?;
        catalog::save_replay(&mut tx, "provider.create", key, &digest, &p).await?;
        tx.commit().await?;
        Ok(p)
    }
    async fn provider_tx(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        id: &str,
    ) -> Result<(Provider, Option<String>)> {
        let row = sqlx::query("SELECT * FROM providers WHERE id=?")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(CatalogError::NotFound)?;
        self.provider_row(row)
    }
    fn provider_row(&self, row: SqliteRow) -> Result<(Provider, Option<String>)> {
        let config: ProviderConfig =
            serde_json::from_str(&row.try_get::<String, _>("config_json")?)?;
        if !config.valid() {
            return Err(CatalogError::Invalid);
        }
        let reference: Option<String> = row.try_get("credential_ref")?;
        let archived_at: Option<String> = row.try_get("archived_at")?;
        let p = Provider {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            kind: config.kind,
            endpoint: config.endpoint,
            model: config.model,
            configured: archived_at.is_none()
                && reference
                    .as_deref()
                    .is_some_and(|r| self.secrets.configured(r)),
            execution_available: false,
            revision: row.try_get("revision")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            archived_at,
        };
        Ok((p, reference))
    }
    pub async fn get_provider(&self, id: &str) -> Result<CatalogDetail<Provider>> {
        let mut tx = self.pool().begin().await?;
        let (item, _) = self.provider_tx(&mut tx, id).await?;
        let event_cursor = catalog::high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogDetail { item, event_cursor })
    }
    pub async fn list_providers(&self, q: CatalogQuery) -> Result<CatalogPage<Provider>> {
        let (time, id) = catalog::cursor(&q)?.unwrap_or_default();
        let mut tx = self.pool().begin().await?;
        let rows=sqlx::query("SELECT * FROM providers WHERE (? OR archived_at IS NULL) AND instr(lower(name),lower(?))>0 AND (?='' OR updated_at<? OR (updated_at=? AND id>?)) ORDER BY updated_at DESC,id LIMIT ?")
          .bind(q.include_archived).bind(q.q.as_deref().unwrap_or("")).bind(&time).bind(&time).bind(&time).bind(&id).bind(q.limit+1).fetch_all(&mut *tx).await?;
        let mut items = rows
            .into_iter()
            .map(|r| self.provider_row(r).map(|(p, _)| p))
            .collect::<Result<Vec<_>>>()?;
        let next_cursor = if items.len() > q.limit as usize {
            items.pop();
            let last = items.last().ok_or(CatalogError::Cursor)?;
            Some(catalog::next_cursor(&last.updated_at, &last.id)?)
        } else {
            None
        };
        let event_cursor = catalog::high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogPage {
            items,
            next_cursor,
            event_cursor,
        })
    }
    pub async fn patch_provider(&self, id: &str, input: PatchProvider) -> Result<Provider> {
        let name = catalog::name(&input.name)?;
        let config = input.config();
        if !config.valid() {
            return Err(CatalogError::Invalid);
        }
        let mut tx = self.begin().await?;
        let (old, reference) = self.provider_tx(&mut tx, id).await?;
        catalog::ensure_revision(old.revision, input.revision)?;
        catalog::active(&old.archived_at)?;
        let material =
            old.kind != config.kind || old.endpoint != config.endpoint || old.model != config.model;
        // Never carry an existing credential to a different provider/endpoint.
        if (reference.is_some() && (old.kind != config.kind || old.endpoint != config.endpoint))
            || (material && provider_busy(&mut tx, id).await?)
        {
            return Err(CatalogError::InUse);
        }
        sqlx::query(
            "UPDATE providers SET name=?,config_json=?,revision=revision+1,updated_at=? WHERE id=?",
        )
        .bind(name)
        .bind(serde_json::to_string(&config)?)
        .bind(catalog::now())
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(catalog::unique)?;
        let (p, _) = self.provider_tx(&mut tx, id).await?;
        catalog::record(&mut tx, id, "provider.updated", p.revision).await?;
        tx.commit().await?;
        Ok(p)
    }
    pub async fn archive_provider(&self, id: &str, input: ArchiveRequest) -> Result<()> {
        let mut tx = self.begin().await?;
        let (old, reference) = self.provider_tx(&mut tx, id).await?;
        catalog::ensure_revision(old.revision, input.revision)?;
        catalog::active(&old.archived_at)?;
        if provider_busy(&mut tx, id).await? {
            return Err(CatalogError::InUse);
        }
        let now = catalog::now();
        sqlx::query("UPDATE providers SET archived_at=?,updated_at=?,credential_ref=NULL,revision=revision+1 WHERE id=?").bind(&now).bind(&now).bind(id).execute(&mut *tx).await?;
        catalog::record(&mut tx, id, "provider.archived", old.revision + 1).await?;
        tx.commit().await?;
        if let Some(r) = reference {
            self.secrets.remove(&r).map_err(io)?;
        }
        Ok(())
    }
    pub async fn set_provider_credential(
        &self,
        id: &str,
        input: CredentialInput,
    ) -> Result<Provider> {
        if !valid_credential(&input.credential) {
            return Err(CatalogError::Invalid);
        }
        // Check before staging; check again in the immediate transaction so stale writes cannot win.
        let mut read = self.pool().begin().await?;
        let (old, _) = self.provider_tx(&mut read, id).await?;
        catalog::ensure_revision(old.revision, input.revision)?;
        catalog::active(&old.archived_at)?;
        read.commit().await?;
        let staged = self.secrets.stage(&input.credential).map_err(io)?;
        let prepared = async {
            let mut tx = self.begin().await?;
            let (old, prior) = self.provider_tx(&mut tx, id).await?;
            catalog::ensure_revision(old.revision, input.revision)?;
            catalog::active(&old.archived_at)?;
            sqlx::query(
                "UPDATE providers SET credential_ref=?,revision=revision+1,updated_at=? WHERE id=?",
            )
            .bind(&staged)
            .bind(catalog::now())
            .bind(id)
            .execute(&mut *tx)
            .await?;
            catalog::record(&mut tx, id, "provider.credential_set", old.revision + 1).await?;
            let (p, _) = self.provider_tx(&mut tx, id).await?;
            Ok::<_, CatalogError>((tx, p, prior))
        }
        .await;
        let (tx, p, prior) = match prepared {
            Ok(v) => v,
            Err(e) => {
                self.secrets.remove(&staged).map_err(io)?;
                return Err(e);
            }
        };
        // If commit fails with uncertain outcome, retain staged file; startup reconciliation
        // removes only unreferenced files. Never delete a potentially committed secret.
        tx.commit().await?;
        if let Some(r) = prior {
            self.secrets.remove(&r).map_err(io)?;
        }
        Ok(p)
    }
    pub async fn remove_provider_credential(&self, id: &str, revision: i64) -> Result<Provider> {
        let mut tx = self.begin().await?;
        let (old, reference) = self.provider_tx(&mut tx, id).await?;
        catalog::ensure_revision(old.revision, revision)?;
        catalog::active(&old.archived_at)?;
        sqlx::query(
            "UPDATE providers SET credential_ref=NULL,revision=revision+1,updated_at=? WHERE id=?",
        )
        .bind(catalog::now())
        .bind(id)
        .execute(&mut *tx)
        .await?;
        catalog::record(&mut tx, id, "provider.credential_removed", old.revision + 1).await?;
        let (p, _) = self.provider_tx(&mut tx, id).await?;
        tx.commit().await?;
        if let Some(r) = reference {
            self.secrets.remove(&r).map_err(io)?;
        }
        Ok(p)
    }
}
async fn general(tx: &mut Transaction<'_, Sqlite>) -> Result<GeneralResponse> {
    let row =
        sqlx::query("SELECT value_json,revision,updated_at FROM settings WHERE key='general'")
            .fetch_one(&mut **tx)
            .await?;
    let settings: GeneralSettings = serde_json::from_str(&row.try_get::<String, _>("value_json")?)?;
    if !settings.valid() {
        return Err(CatalogError::Invalid);
    }
    let event_cursor = catalog::high_water(tx).await?;
    Ok(GeneralResponse {
        id: SETTINGS_ID.into(),
        settings,
        revision: row.try_get("revision")?,
        updated_at: row.try_get("updated_at")?,
        event_cursor,
        runtime: "pi-1.12.0".into(),
        execution_available: false,
    })
}
/// Block use by live catalog versions and queued/active work, including immutable older workflow versions.
async fn provider_busy(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<bool> {
    let busy:i64=sqlx::query_scalar("WITH live_tasks AS (SELECT t.* FROM tasks t WHERE t.status NOT IN ('COMPLETED','FAILED','STOPPED') OR EXISTS(SELECT 1 FROM executions e WHERE e.task_id=t.id AND e.status NOT IN ('COMPLETED','FAILED','STOPPED')) OR EXISTS(SELECT 1 FROM jobs j WHERE j.task_id=t.id AND j.status IN ('QUEUED','RUNNING'))), live_workflows AS (SELECT wv.id,wv.spec_json FROM workflow_versions wv JOIN workflows w ON w.id=wv.workflow_id WHERE w.archived_at IS NULL UNION SELECT wv.id,wv.spec_json FROM workflow_versions wv JOIN live_tasks t ON t.workflow_version_id=wv.id), used_agents AS (SELECT av.id FROM agent_versions av JOIN agents a ON a.id=av.agent_id WHERE a.archived_at IS NULL UNION SELECT agent_version_id FROM live_tasks WHERE agent_version_id IS NOT NULL UNION SELECT sr.agent_version_id FROM step_runs sr JOIN executions e ON e.id=sr.execution_id WHERE e.status NOT IN ('COMPLETED','FAILED','STOPPED') UNION SELECT json_extract(s.value,'$.agentVersionId') FROM live_workflows lw JOIN json_each(lw.spec_json,'$.steps') s UNION SELECT json_extract(spec_json,'$.repairAgentVersionId') FROM live_workflows UNION SELECT c.agent_version_id FROM chat_sessions c JOIN jobs j ON j.chat_session_id=c.id WHERE j.status IN ('QUEUED','RUNNING')) SELECT EXISTS(SELECT 1 FROM used_agents u JOIN agent_versions av ON av.id=u.id WHERE json_extract(av.config_json,'$.providerId')=?)")
        .bind(id).fetch_one(&mut **tx).await?;
    Ok(busy != 0)
}
