//! Transactional immutable definitions and trusted text-only skill import.
use crate::{
    Database, DbError,
    catalog::{self, CatalogError},
};
use atm_application::{
    catalog::{ArchiveRequest, CatalogDetail, CatalogPage, CatalogQuery},
    definitions::*,
    settings::ProviderConfig,
};
use serde::{Serialize, de::DeserializeOwned};
use sqlx::{Row, Sqlite, Transaction, sqlite::SqliteRow};
use std::{fs::OpenOptions, io::Read, path::Path};
type Result<T> = std::result::Result<T, CatalogError>;

#[derive(Clone, Copy)]
enum Kind {
    Agent,
    Workflow,
}
impl Kind {
    fn names(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ) {
        match self {
            Self::Agent => (
                "agents",
                "agent_versions",
                "agent_id",
                "config_json",
                "agent",
            ),
            Self::Workflow => (
                "workflows",
                "workflow_versions",
                "workflow_id",
                "spec_json",
                "workflow",
            ),
        }
    }
}
pub(crate) fn version<T: DeserializeOwned + Serialize>(
    row: SqliteRow,
    col: &str,
) -> Result<DefinitionVersion<T>> {
    let config: T = serde_json::from_str(&row.try_get::<String, _>(col)?)?;
    let content_hash: String = row.try_get("content_hash")?;
    if canonical_hash(&config)? != content_hash {
        return Err(CatalogError::Invalid);
    }
    Ok(DefinitionVersion {
        id: row.try_get("id")?,
        version: row.try_get("version")?,
        content_hash,
        config,
        created_at: row.try_get("created_at")?,
    })
}
async fn definition<T: DeserializeOwned + Serialize>(
    tx: &mut Transaction<'_, Sqlite>,
    kind: Kind,
    id: &str,
) -> Result<Definition<T>> {
    let (table, versions, fk, col, _) = kind.names();
    let row = sqlx::query(&format!("SELECT * FROM {table} WHERE id=?"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CatalogError::NotFound)?;
    let latest = sqlx::query(&format!(
        "SELECT * FROM {versions} WHERE {fk}=? ORDER BY version DESC LIMIT 1"
    ))
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Definition {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        revision: row.try_get("revision")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        archived_at: row.try_get("archived_at")?,
        latest_version: version(latest, col)?,
    })
}
async fn insert_version<T: Serialize>(
    tx: &mut Transaction<'_, Sqlite>,
    kind: Kind,
    parent: &str,
    n: i64,
    config: &T,
    at: &str,
) -> Result<()> {
    let (_, versions, fk, col, _) = kind.names();
    sqlx::query(&format!(
        "INSERT INTO {versions}(id,{fk},version,{col},content_hash,created_at) VALUES(?,?,?,?,?,?)"
    ))
    .bind(catalog::id())
    .bind(parent)
    .bind(n)
    .bind(serde_json::to_string(config)?)
    .bind(canonical_hash(config)?)
    .bind(at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
async fn create<T: Serialize + DeserializeOwned>(
    tx: &mut Transaction<'_, Sqlite>,
    kind: Kind,
    name: &str,
    config: &T,
    key: &str,
    digest: &str,
) -> Result<Definition<T>> {
    let (table, _, _, _, label) = kind.names();
    let parent = catalog::id();
    let at = catalog::now();
    sqlx::query(&format!(
        "INSERT INTO {table}(id,name,created_at,updated_at) VALUES(?,?,?,?)"
    ))
    .bind(&parent)
    .bind(name)
    .bind(&at)
    .bind(&at)
    .execute(&mut **tx)
    .await
    .map_err(catalog::unique)?;
    insert_version(tx, kind, &parent, 1, config, &at).await?;
    let result = definition(tx, kind, &parent).await?;
    catalog::record(tx, &parent, &format!("{label}.created"), 1).await?;
    catalog::save_replay(tx, &format!("{label}.create"), key, digest, &result).await?;
    Ok(result)
}
async fn patch<T: Serialize + DeserializeOwned>(
    tx: &mut Transaction<'_, Sqlite>,
    kind: Kind,
    old: Definition<T>,
    name: &str,
    config: &T,
) -> Result<Definition<T>> {
    let (table, _, _, _, label) = kind.names();
    let at = catalog::now();
    sqlx::query(&format!(
        "UPDATE {table} SET name=?,revision=revision+1,updated_at=? WHERE id=?"
    ))
    .bind(name)
    .bind(&at)
    .bind(&old.id)
    .execute(&mut **tx)
    .await
    .map_err(catalog::unique)?;
    insert_version(
        tx,
        kind,
        &old.id,
        old.latest_version.version + 1,
        config,
        &at,
    )
    .await?;
    let result: Definition<T> = definition(tx, kind, &old.id).await?;
    catalog::record(tx, &old.id, &format!("{label}.updated"), result.revision).await?;
    Ok(result)
}
pub(crate) async fn policy(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<ToolPolicy> {
    let row = sqlx::query("SELECT * FROM tool_policies WHERE id=?")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CatalogError::Invalid)?;
    let spec: ToolPolicySpec = serde_json::from_str(&row.try_get::<String, _>("policy_json")?)?;
    let hash: String = row.try_get("content_hash")?;
    let (_, name, expected) = bundled_policies()
        .into_iter()
        .find(|(pid, _, _)| *pid == id)
        .ok_or(CatalogError::Invalid)?;
    if spec != expected
        || canonical_hash(&spec)? != hash
        || row.try_get::<String, _>("name")? != name
    {
        return Err(CatalogError::Invalid);
    }
    Ok(ToolPolicy {
        id: id.into(),
        name: name.into(),
        policy: spec,
        content_hash: hash,
        created_at: row.try_get("created_at")?,
    })
}
async fn validate_agent(tx: &mut Transaction<'_, Sqlite>, config: &mut AgentConfig) -> Result<()> {
    if !config.normalize() {
        return Err(CatalogError::Invalid);
    }
    let row = sqlx::query("SELECT config_json,archived_at FROM providers WHERE id=?")
        .bind(&config.provider_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CatalogError::Invalid)?;
    catalog::active(&row.try_get("archived_at")?)?;
    let provider: ProviderConfig = serde_json::from_str(&row.try_get::<String, _>("config_json")?)?;
    if !provider.valid()
        || !provider
            .kind
            .capability()
            .models
            .contains(&config.model.as_str())
    {
        return Err(CatalogError::Invalid);
    }
    policy(tx, &config.tool_policy_id).await?;
    for id in &config.skill_version_ids {
        let row=sqlx::query("SELECT s.content_hash,s.trusted_content_ref,c.content FROM skill_versions s JOIN skill_contents c ON c.content_hash=s.content_hash WHERE s.id=?").bind(id).fetch_optional(&mut **tx).await?.ok_or(CatalogError::Invalid)?;
        let hash: String = row.try_get("content_hash")?;
        let content: String = row.try_get("content")?;
        if !valid_skill_text(&content)
            || text_hash(content.as_bytes()) != hash
            || row.try_get::<String, _>("trusted_content_ref")? != format!("sha256:{hash}")
        {
            return Err(CatalogError::Invalid);
        }
    }
    Ok(())
}
pub(crate) async fn active_agent_version(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
) -> Result<AgentConfig> {
    let row=sqlx::query("SELECT av.*,a.archived_at FROM agent_versions av JOIN agents a ON a.id=av.agent_id WHERE av.id=?").bind(id).fetch_optional(&mut **tx).await?.ok_or(CatalogError::Invalid)?;
    catalog::active(&row.try_get("archived_at")?)?;
    let v: DefinitionVersion<AgentConfig> = version(row, "config_json")?;
    let mut config = v.config;
    validate_agent(tx, &mut config).await?;
    Ok(config)
}
pub(crate) async fn validate_workflow(
    tx: &mut Transaction<'_, Sqlite>,
    spec: &mut WorkflowSpec,
) -> Result<()> {
    if !spec.normalize() {
        return Err(CatalogError::Invalid);
    }
    for step in &spec.steps {
        if let Some(id) = &step.agent_version_id {
            active_agent_version(tx, id).await?;
        }
        for id in &step.check_ids {
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM repositories r JOIN projects p ON p.id=r.project_id JOIN json_each(r.checks_json) c WHERE r.archived_at IS NULL AND p.archived_at IS NULL AND json_extract(c.value,'$.id')=?").bind(id).fetch_one(&mut **tx).await?;
            if count != 1 {
                return Err(CatalogError::Invalid);
            }
        }
    }
    if let Some(id) = &spec.repair_agent_version_id {
        let a = active_agent_version(tx, id).await?;
        if !policy(tx, &a.tool_policy_id)
            .await?
            .policy
            .write_approved_scope
        {
            return Err(CatalogError::Invalid);
        }
    }
    Ok(())
}
async fn agent_busy(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<bool> {
    let busy:i64=sqlx::query_scalar("WITH owned AS (SELECT id FROM agent_versions WHERE agent_id=?), live_tasks AS (SELECT t.* FROM tasks t WHERE t.status NOT IN ('COMPLETED','FAILED','STOPPED') OR EXISTS(SELECT 1 FROM executions e WHERE e.task_id=t.id AND e.status NOT IN ('COMPLETED','FAILED','STOPPED')) OR EXISTS(SELECT 1 FROM jobs j WHERE j.task_id=t.id AND j.status IN ('QUEUED','RUNNING'))), live_workflows AS (SELECT wv.id,wv.spec_json FROM workflow_versions wv JOIN workflows w ON w.id=wv.workflow_id WHERE w.archived_at IS NULL UNION SELECT wv.id,wv.spec_json FROM workflow_versions wv JOIN live_tasks t ON t.workflow_version_id=wv.id), refs AS (SELECT agent_version_id FROM live_tasks UNION SELECT sr.agent_version_id FROM step_runs sr JOIN executions e ON e.id=sr.execution_id WHERE e.status NOT IN ('COMPLETED','FAILED','STOPPED') UNION SELECT json_extract(s.value,'$.agentVersionId') FROM live_workflows lw JOIN json_each(lw.spec_json,'$.steps') s UNION SELECT json_extract(spec_json,'$.repairAgentVersionId') FROM live_workflows UNION SELECT c.agent_version_id FROM chat_sessions c JOIN jobs j ON j.chat_session_id=c.id WHERE j.status IN ('QUEUED','RUNNING')) SELECT EXISTS(SELECT 1 FROM refs r JOIN owned o ON o.id=r.agent_version_id)").bind(id).fetch_one(&mut **tx).await?;
    Ok(busy != 0)
}
async fn workflow_busy(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<bool> {
    let busy:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tasks t JOIN workflow_versions w ON w.id=t.workflow_version_id WHERE w.workflow_id=? AND (t.status NOT IN ('COMPLETED','FAILED','STOPPED') OR EXISTS(SELECT 1 FROM executions e WHERE e.task_id=t.id AND e.status NOT IN ('COMPLETED','FAILED','STOPPED')) OR EXISTS(SELECT 1 FROM jobs j WHERE j.task_id=t.id AND j.status IN ('QUEUED','RUNNING'))))").bind(id).fetch_one(&mut **tx).await?;
    Ok(busy != 0)
}
async fn archive<T: Serialize + DeserializeOwned>(
    tx: &mut Transaction<'_, Sqlite>,
    kind: Kind,
    id: &str,
    revision: i64,
) -> Result<()> {
    let old: Definition<T> = definition(tx, kind, id).await?;
    catalog::ensure_revision(old.revision, revision)?;
    catalog::active(&old.archived_at)?;
    let busy = match kind {
        Kind::Agent => agent_busy(tx, id).await?,
        Kind::Workflow => workflow_busy(tx, id).await?,
    };
    if busy {
        return Err(CatalogError::InUse);
    }
    let (table, _, _, _, label) = kind.names();
    let at = catalog::now();
    sqlx::query(&format!(
        "UPDATE {table} SET archived_at=?,updated_at=?,revision=revision+1 WHERE id=?"
    ))
    .bind(&at)
    .bind(&at)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    catalog::record(tx, id, &format!("{label}.archived"), revision + 1).await?;
    Ok(())
}

impl Database {
    pub(crate) async fn initialize_policies(&self) -> std::result::Result<(), DbError> {
        let mut tx = self.begin().await?;
        for (id, name, spec) in bundled_policies() {
            sqlx::query("INSERT OR IGNORE INTO tool_policies(id,name,policy_json,content_hash,created_at) VALUES(?,?,?,?,?)")
              .bind(id).bind(name).bind(serde_json::to_string(&spec)?).bind(canonical_hash(&spec)?).bind(catalog::now()).execute(&mut *tx).await?;
            policy(&mut tx, id)
                .await
                .map_err(|_| DbError::Io(std::io::Error::other("invalid bundled tool policy")))?;
        }
        tx.commit().await?;
        Ok(())
    }
    pub async fn tool_policies(&self) -> Result<Vec<ToolPolicy>> {
        let mut tx = self.pool().begin().await?;
        let mut list = Vec::new();
        for (id, _, _) in bundled_policies() {
            list.push(policy(&mut tx, id).await?);
        }
        tx.commit().await?;
        Ok(list)
    }
    pub async fn create_agent(
        &self,
        mut config: AgentConfig,
        key: &str,
    ) -> Result<Definition<AgentConfig>> {
        let digest = catalog::hash(&config)?;
        let mut tx = self.begin().await?;
        if let Some(a) = catalog::replay(&mut tx, "agent.create", key, &digest).await? {
            return Ok(a);
        }
        validate_agent(&mut tx, &mut config).await?;
        let a = create(&mut tx, Kind::Agent, &config.name, &config, key, &digest).await?;
        tx.commit().await?;
        Ok(a)
    }
    pub async fn patch_agent(
        &self,
        id: &str,
        input: PatchDefinition<AgentConfig>,
    ) -> Result<Definition<AgentConfig>> {
        let mut tx = self.begin().await?;
        let old = definition(&mut tx, Kind::Agent, id).await?;
        catalog::ensure_revision(old.revision, input.revision)?;
        catalog::active(&old.archived_at)?;
        let mut config = input.config;
        validate_agent(&mut tx, &mut config).await?;
        let a = patch(&mut tx, Kind::Agent, old, &config.name, &config).await?;
        tx.commit().await?;
        Ok(a)
    }
    pub async fn create_workflow(
        &self,
        mut spec: WorkflowSpec,
        key: &str,
    ) -> Result<Definition<WorkflowSpec>> {
        let digest = catalog::hash(&spec)?;
        let mut tx = self.begin().await?;
        if let Some(a) = catalog::replay(&mut tx, "workflow.create", key, &digest).await? {
            return Ok(a);
        }
        validate_workflow(&mut tx, &mut spec).await?;
        let w = create(&mut tx, Kind::Workflow, &spec.name, &spec, key, &digest).await?;
        tx.commit().await?;
        Ok(w)
    }
    pub async fn patch_workflow(
        &self,
        id: &str,
        input: PatchDefinition<WorkflowSpec>,
    ) -> Result<Definition<WorkflowSpec>> {
        let mut tx = self.begin().await?;
        let old = definition(&mut tx, Kind::Workflow, id).await?;
        catalog::ensure_revision(old.revision, input.revision)?;
        catalog::active(&old.archived_at)?;
        let mut spec = input.config;
        validate_workflow(&mut tx, &mut spec).await?;
        let w = patch(&mut tx, Kind::Workflow, old, &spec.name, &spec).await?;
        tx.commit().await?;
        Ok(w)
    }
    pub async fn archive_agent(&self, id: &str, input: ArchiveRequest) -> Result<()> {
        let mut tx = self.begin().await?;
        archive::<AgentConfig>(&mut tx, Kind::Agent, id, input.revision).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn archive_workflow(&self, id: &str, input: ArchiveRequest) -> Result<()> {
        let mut tx = self.begin().await?;
        archive::<WorkflowSpec>(&mut tx, Kind::Workflow, id, input.revision).await?;
        tx.commit().await?;
        Ok(())
    }
    async fn get_definition<T: Serialize + DeserializeOwned>(
        &self,
        kind: Kind,
        id: &str,
    ) -> Result<CatalogDetail<Definition<T>>> {
        let mut tx = self.pool().begin().await?;
        let item = definition(&mut tx, kind, id).await?;
        let event_cursor = catalog::high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(CatalogDetail { item, event_cursor })
    }
    pub async fn get_agent(&self, id: &str) -> Result<CatalogDetail<Definition<AgentConfig>>> {
        self.get_definition(Kind::Agent, id).await
    }
    pub async fn get_workflow(&self, id: &str) -> Result<CatalogDetail<Definition<WorkflowSpec>>> {
        self.get_definition(Kind::Workflow, id).await
    }
    async fn list_definitions<T: Serialize + DeserializeOwned>(
        &self,
        kind: Kind,
        q: CatalogQuery,
    ) -> Result<CatalogPage<Definition<T>>> {
        let (table, _, _, _, _) = kind.names();
        let (time, id) = catalog::cursor(&q)?.unwrap_or_default();
        let mut tx = self.pool().begin().await?;
        let ids:Vec<String>=sqlx::query_scalar(&format!("SELECT id FROM {table} WHERE (? OR archived_at IS NULL) AND instr(lower(name),lower(?))>0 AND (?='' OR updated_at<? OR (updated_at=? AND id>?)) ORDER BY updated_at DESC,id LIMIT ?"))
          .bind(q.include_archived).bind(q.q.as_deref().unwrap_or("")).bind(&time).bind(&time).bind(&time).bind(&id).bind(q.limit+1).fetch_all(&mut *tx).await?;
        let mut items = Vec::new();
        for id in ids {
            items.push(definition(&mut tx, kind, &id).await?);
        }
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
    pub async fn list_agents(
        &self,
        q: CatalogQuery,
    ) -> Result<CatalogPage<Definition<AgentConfig>>> {
        self.list_definitions(Kind::Agent, q).await
    }
    pub async fn list_workflows(
        &self,
        q: CatalogQuery,
    ) -> Result<CatalogPage<Definition<WorkflowSpec>>> {
        self.list_definitions(Kind::Workflow, q).await
    }
    async fn versions<T: Serialize + DeserializeOwned>(
        &self,
        kind: Kind,
        id: &str,
        cursor: Option<i64>,
        limit: i64,
    ) -> Result<VersionPage<T>> {
        if !(1..=100).contains(&limit) || cursor.is_some_and(|v| v < 1) {
            return Err(CatalogError::Cursor);
        }
        let (table, versions, fk, col, _) = kind.names();
        let mut tx = self.pool().begin().await?;
        let exists: i64 =
            sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=?)"))
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if exists == 0 {
            return Err(CatalogError::NotFound);
        }
        let rows=sqlx::query(&format!("SELECT * FROM {versions} WHERE {fk}=? AND (? IS NULL OR version<?) ORDER BY version DESC LIMIT ?"))
            .bind(id).bind(cursor).bind(cursor).bind(limit+1).fetch_all(&mut *tx).await?;
        let mut items = rows
            .into_iter()
            .map(|r| version(r, col))
            .collect::<Result<Vec<_>>>()?;
        let next_cursor = if items.len() > limit as usize {
            items.pop();
            Some(items.last().ok_or(CatalogError::Cursor)?.version)
        } else {
            None
        };
        let event_cursor = catalog::high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(VersionPage {
            items,
            next_cursor,
            event_cursor,
        })
    }
    pub async fn agent_versions(
        &self,
        id: &str,
        cursor: Option<i64>,
        limit: i64,
    ) -> Result<VersionPage<AgentConfig>> {
        self.versions(Kind::Agent, id, cursor, limit).await
    }
    pub async fn workflow_versions(
        &self,
        id: &str,
        cursor: Option<i64>,
        limit: i64,
    ) -> Result<VersionPage<WorkflowSpec>> {
        self.versions(Kind::Workflow, id, cursor, limit).await
    }
    /// CLI only, explicitly trusted single UTF-8 text file; no executable loading or discovery.
    pub async fn import_skill(&self, path: &Path, trusted: bool) -> Result<SkillVersion> {
        if !trusted
            || !path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| matches!(x, "md" | "txt"))
        {
            return Err(CatalogError::Invalid);
        }
        let stem = path
            .file_stem()
            .and_then(|x| x.to_str())
            .ok_or(CatalogError::Invalid)?;
        let name = if stem == "SKILL" {
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|x| x.to_str())
                .unwrap_or(stem)
        } else {
            stem
        };
        let name = catalog::name(name)?;
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = opts.open(path).map_err(|_| CatalogError::Invalid)?;
        let m = file.metadata().map_err(|_| CatalogError::Invalid)?;
        if !m.is_file() || m.len() > 65536 {
            return Err(CatalogError::Invalid);
        }
        let mut content = String::new();
        file.take(65537)
            .read_to_string(&mut content)
            .map_err(|_| CatalogError::Invalid)?;
        if !valid_skill_text(&content) {
            return Err(CatalogError::Invalid);
        }
        let hash = text_hash(content.as_bytes());
        let mut tx = self.begin().await?;
        if let Some(row)=sqlx::query("SELECT * FROM skill_versions WHERE name=? AND content_hash=? ORDER BY version DESC LIMIT 1").bind(&name).bind(&hash).fetch_optional(&mut *tx).await?{
            let s=skill(row)?;
            let stored:String=sqlx::query_scalar("SELECT content FROM skill_contents WHERE content_hash=?").bind(&s.content_hash).fetch_one(&mut *tx).await?;
            if stored != content { return Err(CatalogError::Invalid); }
            tx.commit().await?;return Ok(s);
        }
        sqlx::query("INSERT OR IGNORE INTO skill_contents(content_hash,content) VALUES(?,?)")
            .bind(&hash)
            .bind(&content)
            .execute(&mut *tx)
            .await?;
        let stored: String =
            sqlx::query_scalar("SELECT content FROM skill_contents WHERE content_hash=?")
                .bind(&hash)
                .fetch_one(&mut *tx)
                .await?;
        if stored != content {
            return Err(CatalogError::Invalid);
        }
        let n: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version),0)+1 FROM skill_versions WHERE name=?",
        )
        .bind(&name)
        .fetch_one(&mut *tx)
        .await?;
        let id = catalog::id();
        let at = catalog::now();
        sqlx::query("INSERT INTO skill_versions(id,name,version,trusted_content_ref,content_hash,created_at) VALUES(?,?,?,?,?,?)").bind(&id).bind(&name).bind(n).bind(format!("sha256:{hash}")).bind(&hash).bind(&at).execute(&mut *tx).await?;
        catalog::record(&mut tx, &id, "skill.imported", n).await?;
        tx.commit().await?;
        Ok(SkillVersion {
            id,
            name,
            version: n,
            content_hash: hash,
            created_at: at,
        })
    }
    pub async fn list_skills(&self, q: CatalogQuery) -> Result<CatalogPage<SkillVersion>> {
        let (time, id) = catalog::cursor(&q)?.unwrap_or_default();
        let mut tx = self.pool().begin().await?;
        let rows=sqlx::query("SELECT * FROM skill_versions WHERE instr(lower(name),lower(?))>0 AND (?='' OR created_at<? OR (created_at=? AND id>?)) ORDER BY created_at DESC,id LIMIT ?")
            .bind(q.q.as_deref().unwrap_or("")).bind(&time).bind(&time).bind(&time).bind(&id).bind(q.limit+1).fetch_all(&mut *tx).await?;
        let mut items = rows.into_iter().map(skill).collect::<Result<Vec<_>>>()?;
        let next_cursor = if items.len() > q.limit as usize {
            items.pop();
            let last = items.last().ok_or(CatalogError::Cursor)?;
            Some(catalog::next_cursor(&last.created_at, &last.id)?)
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
}
fn skill(row: SqliteRow) -> Result<SkillVersion> {
    Ok(SkillVersion {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        version: row.try_get("version")?,
        content_hash: row.try_get("content_hash")?,
        created_at: row.try_get("created_at")?,
    })
}
