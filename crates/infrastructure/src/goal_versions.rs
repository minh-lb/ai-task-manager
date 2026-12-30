//! Immutable Goal history, durable read-only proposals and atomic approval. No writer or scheduler.
use crate::{
    Database,
    catalog::{self, CatalogError},
    goal_material,
    tasks::{task_record, task_tx},
};
use atm_application::{
    AuditActor,
    definitions::canonical_hash,
    goals::*,
    tasks::{GoalSummary, Priority, StartMode, Task, TaskStatus},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
type Result<T> = std::result::Result<T, CatalogError>;
#[path = "goal_runtime.rs"]
pub(crate) mod runtime;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Proposal {
    revision: i64,
    base_goal_id: Option<String>,
    material: MaterialContext,
    feedback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prior_goal: Option<Goal>,
}
pub(crate) async fn version(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    number: i64,
) -> Result<GoalVersion> {
    let r=sqlx::query("SELECT g.*, t.current_goal_id=g.id AS is_current,a.approved_at FROM goal_versions g JOIN tasks t ON t.id=g.task_id LEFT JOIN goal_approvals a ON a.goal_id=g.id WHERE g.task_id=? AND g.version=?").bind(id).bind(number).fetch_optional(&mut **tx).await?.ok_or(CatalogError::NotFound)?;
    let approved_at: Option<String> = r.try_get("approved_at")?;
    let value = GoalVersion {
        id: r.try_get("id")?,
        version: r.try_get("version")?,
        hash: r.try_get("content_hash")?,
        envelope: serde_json::from_str(&r.try_get::<String, _>("content_json")?)?,
        source: serde_json::from_value(json!(r.try_get::<String, _>("source")?))?,
        current: r.try_get::<Option<i64>, _>("is_current")?.unwrap_or(0) != 0,
        approved: approved_at.is_some(),
        approved_at,
        created_at: r.try_get("created_at")?,
    };
    if value.envelope.schema_version != 1
        || value.envelope.task_id != id
        || value.envelope.hash()? != value.hash
    {
        return Err(CatalogError::GoalStale);
    }
    Ok(value)
}
pub(crate) async fn job(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<GoalJob> {
    let r =
        sqlx::query("SELECT * FROM jobs WHERE id=? AND kind IN ('goal_generate','goal_revise')")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(CatalogError::NotFound)?;
    Ok(GoalJob {
        id: r.try_get("id")?,
        kind: r.try_get("kind")?,
        status: r.try_get("status")?,
        task_id: r.try_get("task_id")?,
        base_revision: serde_json::from_str::<serde_json::Value>(
            &r.try_get::<String, _>("request_json")?,
        )?
        .get("revision")
        .and_then(|v| v.as_i64())
        .and_then(|v| v.checked_sub(1)),
        result: r
            .try_get::<Option<String>, _>("result_json")?
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
        error: r.try_get("error_code")?,
    })
}
fn check_draft(t: &Task, revision: i64, base: Option<i64>) -> Result<()> {
    catalog::ensure_revision(t.revision, revision)?;
    match base {
        None if t.status == TaskStatus::Draft && t.current_goal.is_none() => Ok(()),
        Some(v)
            if t.status == TaskStatus::AwaitingApproval
                && t.current_goal.as_ref().is_some_and(|g| g.version == v) =>
        {
            Ok(())
        }
        Some(_) if t.status == TaskStatus::AwaitingApproval => Err(CatalogError::GoalStale),
        _ => Err(CatalogError::InUse),
    }
}
pub(crate) async fn require_material(
    tx: &mut Transaction<'_, Sqlite>,
    t: &Task,
    ctx: &MaterialContext,
) -> Result<()> {
    match goal_material::unchanged_db(tx, t, ctx).await {
        Ok(true) => Ok(()),
        Ok(false)
        | Err(
            CatalogError::Invalid
            | CatalogError::InUse
            | CatalogError::NotFound
            | CatalogError::Revision,
        ) => Err(CatalogError::MaterialChanged),
        Err(error) => Err(error),
    }
}
async fn append(
    tx: &mut Transaction<'_, Sqlite>,
    t: &Task,
    env: &GoalEnvelope,
    source: GoalSource,
    feedback: Option<&str>,
    actor: AuditActor,
) -> Result<Task> {
    let id = catalog::id();
    let number: i64 =
        sqlx::query_scalar("SELECT coalesce(max(version),0)+1 FROM goal_versions WHERE task_id=?")
            .bind(&t.id)
            .fetch_one(&mut **tx)
            .await?;
    let hash = env.hash()?;
    let now = catalog::now();
    sqlx::query("INSERT INTO goal_versions(id,task_id,version,content_json,content_hash,revision_request,created_at,source) VALUES(?,?,?,?,?,?,?,?)").bind(&id).bind(&t.id).bind(number).bind(serde_json::to_string(env)?).bind(&hash).bind(feedback).bind(&now).bind(source.as_str()).execute(&mut **tx).await?;
    for c in &env.goal.acceptance_criteria {
        sqlx::query("INSERT INTO goal_criteria(goal_id,criterion_id,method,description,expected,required,check_ids_json) VALUES(?,?,?,?,?,?,?)").bind(&id).bind(&c.id).bind(c.method.as_str()).bind(&c.description).bind(&c.expected).bind(c.required).bind(serde_json::to_string(&c.check_ids)?).execute(&mut **tx).await?;
    }
    sqlx::query("UPDATE tasks SET current_goal_id=?,effective_goal_id=NULL,status='AWAITING_APPROVAL',revision=revision+1,updated_at=? WHERE id=?").bind(&id).bind(now).bind(&t.id).execute(&mut **tx).await?;
    task_record(
        tx,
        &t.id,
        "goal.version_created",
        t.revision + 1,
        actor,
        json!({"goalId":id,"version":number,"hash":hash,"source":source}),
    )
    .await?;
    task_tx(tx, &t.id).await
}
async fn restore(
    tx: &mut Transaction<'_, Sqlite>,
    t: &Task,
    job_id: &str,
    status: &str,
    code: &str,
    actor: AuditActor,
) -> Result<()> {
    sqlx::query("UPDATE jobs SET status=?,error_code=?,updated_at=? WHERE id=?")
        .bind(status)
        .bind(code)
        .bind(catalog::now())
        .bind(job_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE tasks SET status=CASE WHEN current_goal_id IS NULL THEN 'DRAFT' ELSE 'AWAITING_APPROVAL' END, revision=revision+1,updated_at=? WHERE id=?").bind(catalog::now()).bind(&t.id).execute(&mut **tx).await?;
    task_record(
        tx,
        &t.id,
        "goal.job_ended",
        t.revision + 1,
        actor,
        json!({"jobId":job_id,"status":status,"error":code}),
    )
    .await
}
impl Database {
    pub async fn get_goal_version(&self, id: &str, number: i64) -> Result<GoalVersion> {
        let mut tx = self.pool().begin().await?;
        let v = version(&mut tx, id, number).await?;
        tx.commit().await?;
        Ok(v)
    }
    pub async fn list_goal_versions(&self, id: &str, q: GoalHistoryQuery) -> Result<GoalHistory> {
        let limit = q.limit.unwrap_or(50);
        let before = q.before.unwrap_or(i64::MAX);
        if !(1..=100).contains(&limit) || before < 1 {
            return Err(CatalogError::Cursor);
        }
        let mut tx = self.pool().begin().await?;
        task_tx(&mut tx, id).await?;
        let numbers:Vec<i64>=sqlx::query_scalar("SELECT version FROM goal_versions WHERE task_id=? AND version<? ORDER BY version DESC LIMIT ?").bind(id).bind(before).bind(limit+1).fetch_all(&mut *tx).await?;
        let mut items = Vec::new();
        for n in numbers.iter().take(limit as usize) {
            items.push(version(&mut tx, id, *n).await?)
        }
        let next_cursor = (numbers.len() > limit as usize).then(|| items.last().unwrap().version);
        let event_cursor = catalog::high_water(&mut tx).await?;
        tx.commit().await?;
        Ok(GoalHistory {
            items,
            next_cursor,
            event_cursor,
        })
    }
    /// Internal read-only broker fence: the durable running proposal and exact
    /// material, task revision, base Goal and configuration must still match.
    pub(crate) async fn goal_read_context(&self, jid: &str) -> Result<(MaterialContext, String)> {
        let mut tx = self.pool().begin().await?;
        let row=sqlx::query("SELECT task_id,request_json FROM jobs WHERE id=? AND kind IN ('goal_generate','goal_revise') AND status='RUNNING' AND cancel_requested=0")
            .bind(jid).fetch_optional(&mut *tx).await?.ok_or(CatalogError::InUse)?;
        let task_id: String = row.try_get("task_id")?;
        let req: Proposal = serde_json::from_str(&row.try_get::<String, _>("request_json")?)?;
        let task = task_tx(&mut tx, &task_id).await?;
        if req.material.task_id != task_id
            || task.status != TaskStatus::GeneratingGoal
            || task.revision != req.revision
            || task.current_goal.as_ref().map(|g| &g.id) != req.base_goal_id.as_ref()
        {
            return Err(CatalogError::Revision);
        }
        require_material(&mut tx, &task, &req.material).await?;
        let hash = canonical_hash(&req)?;
        tx.commit().await?;
        Ok((req.material, hash))
    }
    pub async fn get_goal_job(&self, id: &str) -> Result<GoalJob> {
        let mut tx = self.pool().begin().await?;
        let j = job(&mut tx, id).await?;
        tx.commit().await?;
        Ok(j)
    }
    pub async fn start_goal_job(
        &self,
        id: &str,
        revision: i64,
        base: Option<i64>,
        mut feedback: Option<String>,
        key: &str,
        fixture: bool,
    ) -> Result<GoalJob> {
        if let Some(f) = &mut feedback {
            *f = f.trim().into();
            if f.is_empty() || f.len() > 32768 || f.contains('\0') {
                return Err(CatalogError::Invalid);
            }
        }
        let op = format!(
            "goal.{}:{id}",
            if base.is_some() { "revise" } else { "generate" }
        );
        let digest =
            canonical_hash(&json!({"revision":revision,"baseVersion":base,"feedback":feedback}))?;
        let mut read = self.pool().begin().await?;
        if let Some(j) = catalog::replay(&mut read, &op, key, &digest).await? {
            return Ok(j);
        }
        let t = task_tx(&mut read, id).await?;
        check_draft(&t, revision, base)?;
        read.commit().await?;
        let runtime = if fixture {
            None
        } else {
            Some(
                self.pi_runtime
                    .get()
                    .cloned()
                    .ok_or(CatalogError::RuntimeUnavailable)?,
            )
        };
        let (t, material) = match self.resolve_goal_material(id).await {
            Ok(resolved) => resolved,
            Err(error) => {
                let mut read = self.pool().begin().await?;
                if let Some(j) = catalog::replay(&mut read, &op, key, &digest).await? {
                    return Ok(j);
                }
                return Err(error);
            }
        };
        let mut tx = self.begin().await?;
        if let Some(j) = catalog::replay(&mut tx, &op, key, &digest).await? {
            return Ok(j);
        }
        let current = task_tx(&mut tx, id).await?;
        check_draft(&current, revision, base)?;
        require_material(&mut tx, &current, &material).await?;
        let active: i64 =
            sqlx::query_scalar("SELECT count(*) FROM jobs WHERE status IN ('QUEUED','RUNNING') OR (runtime_kind='pi' AND stopped_confirmed=0)")
                .fetch_one(&mut *tx)
                .await?;
        if active >= 2 {
            return Err(CatalogError::JobLimit);
        }
        let unresolved:i64=sqlx::query_scalar("SELECT count(*) FROM jobs WHERE task_id=? AND runtime_kind='pi' AND stopped_confirmed=0").bind(id).fetch_one(&mut *tx).await?;
        if unresolved != 0 {
            return Err(CatalogError::InUse);
        }
        let general_json: String =
            sqlx::query_scalar("SELECT value_json FROM settings WHERE key='general'")
                .fetch_one(&mut *tx)
                .await?;
        let general: atm_application::settings::GeneralSettings =
            serde_json::from_str(&general_json)?;
        if !general.valid() {
            return Err(CatalogError::Invalid);
        }
        let timeout = std::time::Duration::from_secs(general.generation_timeout_seconds as u64);
        let grace = std::time::Duration::from_secs(general.cancel_grace_seconds as u64);
        let provider_revision = if fixture {
            None
        } else {
            let provider = crate::readonly_git::selected_goal_provider(&material)
                .map_err(|_| CatalogError::RuntimeUnavailable)?;
            Some(
                self.selected_provider_revision(&mut tx, &provider)
                    .await
                    .map_err(|_| CatalogError::RuntimeUnavailable)?,
            )
        };
        let prior_goal = if let Some(number) = base {
            Some(version(&mut tx, id, number).await?.envelope.goal)
        } else {
            None
        };
        let jid = catalog::id();
        let now = catalog::now();
        let req = Proposal {
            revision: revision + 1,
            base_goal_id: t.current_goal.map(|g| g.id),
            material,
            feedback: feedback.or(t.scope_feedback),
            provider_revision,
            prior_goal,
        };
        sqlx::query("INSERT INTO jobs(id,task_id,kind,status,request_json,created_at,updated_at,runtime_kind) VALUES(?,?,?,'QUEUED',?,?,?,?)").bind(&jid).bind(id).bind(if base.is_none(){"goal_generate"}else{"goal_revise"}).bind(serde_json::to_string(&req)?).bind(&now).bind(&now).bind(if fixture{"fixture"}else{"pi"}).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE tasks SET status='GENERATING_GOAL',revision=revision+1,updated_at=? WHERE id=?",
        )
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        task_record(
            &mut tx,
            id,
            "goal.job_queued",
            revision + 1,
            AuditActor::Operator,
            json!({"jobId":jid}),
        )
        .await?;
        let j = job(&mut tx, &jid).await?;
        catalog::save_replay_status(&mut tx, &op, key, &digest, 202, &j).await?;
        tx.commit().await?;
        // Only explicitly enabled development fixture; no provider calls or repository writes.
        let db = self.clone();
        tokio::spawn(async move {
            let Ok(_slot) = db.goal_slots.acquire().await else {
                return;
            };
            if let Some(runtime) = runtime {
                db.run_pi_goal_job(&jid, req, runtime, timeout, grace).await;
                return;
            }
            let outcome = tokio::select! {
                r=db.finish_fixture_job(&jid,req)=>r.map_err(|_|"PROPOSAL_FAILED"),
                _=db.goal_job_cancelled(&jid)=>Ok(()),
                _=tokio::time::sleep(timeout)=>Err("PROPOSAL_TIMEOUT"),
            };
            if let Err(code) = outcome {
                let _ = db.fail_goal_job(&jid, code).await;
            }
        });
        Ok(j)
    }
    async fn goal_job_cancelled(&self, jid: &str) {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            match self.get_goal_job(jid).await {
                Ok(j) if matches!(j.status.as_str(), "QUEUED" | "RUNNING") => {}
                Ok(_) | Err(CatalogError::NotFound) => return,
                Err(_) => {}
            }
        }
    }
    async fn fail_goal_job(&self, jid: &str, code: &str) -> Result<()> {
        let mut tx = self.begin().await?;
        let j = job(&mut tx, jid).await?;
        if matches!(j.status.as_str(), "QUEUED" | "RUNNING") {
            let t = task_tx(&mut tx, &j.task_id).await?;
            if t.status == TaskStatus::GeneratingGoal {
                restore(&mut tx, &t, jid, "FAILED", code, AuditActor::System).await?
            }
        }
        tx.commit().await?;
        Ok(())
    }
    async fn finish_fixture_job(&self, jid: &str, req: Proposal) -> Result<()> {
        let mut tx = self.begin().await?;
        let j = job(&mut tx, jid).await?;
        if j.status != "QUEUED" {
            return Ok(());
        }
        sqlx::query("UPDATE jobs SET status='RUNNING',updated_at=? WHERE id=?")
            .bind(catalog::now())
            .bind(jid)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let goal=Goal {
            objective:req.material.instructions.clone(),
            scope:req.material.repositories.iter().map(|r|GoalScope{
                repository_id:r.repository_id.clone(),allowed_prefixes:vec![".".into()]
            }).collect(),
            acceptance_criteria:vec![Criterion{
                id:"manual".into(),description:"Development fixture: review against instructions".into(),
                expected:"Operator verifies exact result".into(),method:CriterionMethod::Manual,required:true,check_ids:vec![]
            }],
            constraints:vec!["DEVELOPMENT FIXTURE ONLY: not a provider-generated proposal or real execution authorization".into()],
            assumptions:vec![],questions:vec![]
        };
        let env = req
            .material
            .clone()
            .envelope(goal)
            .ok_or(CatalogError::Invalid)?;
        goal_material::validate_committed_scope(&env).await?;
        if !goal_material::unchanged_git(&req.material).await {
            return Err(CatalogError::MaterialChanged);
        }
        let mut tx = self.begin().await?;
        let j = job(&mut tx, jid).await?;
        if j.status != "RUNNING" {
            return Ok(());
        }
        let t = task_tx(&mut tx, &j.task_id).await?;
        if t.status != TaskStatus::GeneratingGoal
            || t.revision != req.revision
            || t.current_goal.as_ref().map(|g| &g.id) != req.base_goal_id.as_ref()
        {
            return Err(CatalogError::Revision);
        }
        require_material(&mut tx, &t, &req.material).await?;
        let updated = append(
            &mut tx,
            &t,
            &env,
            GoalSource::DevelopmentFixture,
            req.feedback.as_deref(),
            AuditActor::System,
        )
        .await?;
        let summary = updated.current_goal.ok_or(CatalogError::Invalid)?;
        sqlx::query("UPDATE jobs SET status='SUCCEEDED',result_json=?,updated_at=? WHERE id=?")
            .bind(serde_json::to_string(&summary)?)
            .bind(catalog::now())
            .bind(jid)
            .execute(&mut *tx)
            .await?;
        task_record(
            &mut tx,
            &t.id,
            "goal.job_succeeded",
            updated.revision,
            AuditActor::System,
            json!({"jobId":jid,"goalId":summary.id,"version":summary.version}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn edit_goal(&self, id: &str, input: EditGoal, key: &str) -> Result<Task> {
        let op = format!("goal.revise:{id}");
        let digest = canonical_hash(&input)?;
        let mut read = self.pool().begin().await?;
        if let Some(t) = catalog::replay(&mut read, &op, key, &digest).await? {
            return Ok(t);
        }
        check_draft(
            &task_tx(&mut read, id).await?,
            input.revision,
            Some(input.base_version),
        )?;
        read.commit().await?;
        let (resolved, ctx) = match self.resolve_goal_material(id).await {
            Ok(resolved) => resolved,
            Err(error) => {
                let mut read = self.pool().begin().await?;
                if let Some(t) = catalog::replay(&mut read, &op, key, &digest).await? {
                    return Ok(t);
                }
                return Err(error);
            }
        };
        if resolved.revision != input.revision {
            let mut read = self.pool().begin().await?;
            if let Some(t) = catalog::replay(&mut read, &op, key, &digest).await? {
                return Ok(t);
            }
            return Err(CatalogError::Revision);
        }
        let env = ctx
            .clone()
            .envelope(input.goal)
            .ok_or(CatalogError::Invalid)?;
        goal_material::validate_committed_scope(&env).await?;
        let mut tx = self.begin().await?;
        if let Some(t) = catalog::replay(&mut tx, &op, key, &digest).await? {
            return Ok(t);
        }
        let t = task_tx(&mut tx, id).await?;
        check_draft(&t, input.revision, Some(input.base_version))?;
        require_material(&mut tx, &t, &ctx).await?;
        let updated = append(
            &mut tx,
            &t,
            &env,
            GoalSource::Manual,
            None,
            AuditActor::Operator,
        )
        .await?;
        catalog::save_replay_status(&mut tx, &op, key, &digest, 200, &updated).await?;
        tx.commit().await?;
        Ok(updated)
    }
    pub async fn approve_goal(&self, id: &str, input: ApproveGoal, key: &str) -> Result<Task> {
        let op = format!("goal.approve:{id}");
        let digest = canonical_hash(&input)?;
        let mut read = self.pool().begin().await?;
        if let Some(t) = catalog::replay(&mut read, &op, key, &digest).await? {
            return Ok(t);
        }
        let t = task_tx(&mut read, id).await?;
        check_draft(&t, input.revision, Some(input.version))?;
        let v = version(&mut read, id, input.version).await?;
        if !v.current || v.hash != input.hash || v.envelope.hash()? != v.hash {
            return Err(CatalogError::GoalStale);
        }
        if !v.envelope.goal.questions.is_empty() {
            return Err(CatalogError::Invalid);
        }
        // A fixture cannot be approved for real execution. Explicit operator edit creates a manual version.
        if v.source == GoalSource::DevelopmentFixture {
            return Err(CatalogError::RuntimeUnavailable);
        }
        read.commit().await?;
        let ctx = v.envelope.context();
        if !goal_material::unchanged_git(&ctx).await {
            return Err(CatalogError::MaterialChanged);
        }
        goal_material::validate_committed_scope(&v.envelope).await?;
        let mut tx = self.begin().await?;
        if let Some(t) = catalog::replay(&mut tx, &op, key, &digest).await? {
            return Ok(t);
        }
        let t = task_tx(&mut tx, id).await?;
        check_draft(&t, input.revision, Some(input.version))?;
        if t.current_goal
            .as_ref()
            .is_none_or(|g| g.id != v.id || g.hash != v.hash)
        {
            return Err(CatalogError::GoalStale);
        }
        require_material(&mut tx, &t, &ctx).await?;
        let now = catalog::now();
        sqlx::query("INSERT INTO goal_approvals(task_id,goal_id,content_hash,actor,approved_at) VALUES(?,?,?,'operator',?)").bind(id).bind(&v.id).bind(&v.hash).bind(&now).execute(&mut *tx).await?;
        sqlx::query("UPDATE tasks SET effective_goal_id=current_goal_id,status='QUEUED',revision=revision+1,updated_at=? WHERE id=?").bind(&now).bind(id).execute(&mut *tx).await?;
        enqueue(
            &mut tx,
            &t,
            &GoalSummary {
                id: v.id,
                version: v.version,
                hash: v.hash.clone(),
                approved: true,
            },
            t.start_mode == StartMode::Auto,
        )
        .await?;
        task_record(
            &mut tx,
            id,
            "goal.approved",
            t.revision + 1,
            AuditActor::Operator,
            json!({"version":v.version,"hash":v.hash}),
        )
        .await?;
        let updated = task_tx(&mut tx, id).await?;
        catalog::save_replay_status(&mut tx, &op, key, &digest, 200, &updated).await?;
        tx.commit().await?;
        Ok(updated)
    }
    pub(crate) async fn reconcile_goal_jobs(&self) -> Result<()> {
        let mut tx = self.begin().await?;
        let rows=sqlx::query("SELECT id,task_id FROM jobs WHERE kind IN ('goal_generate','goal_revise') AND status IN ('QUEUED','RUNNING')").fetch_all(&mut *tx).await?;
        for r in rows {
            let id: String = r.try_get("id")?;
            let task: String = r.try_get("task_id")?;
            let t = task_tx(&mut tx, &task).await?;
            if t.status == TaskStatus::GeneratingGoal {
                restore(
                    &mut tx,
                    &t,
                    &id,
                    "INTERRUPTED",
                    "PROCESS_RESTART",
                    AuditActor::System,
                )
                .await?
            } else {
                return Err(CatalogError::Invalid);
            }
        }
        tx.commit().await?;
        self.reconcile_interrupted_pi_jobs().await?;
        Ok(())
    }
}
pub(crate) async fn enqueue(
    tx: &mut Transaction<'_, Sqlite>,
    t: &Task,
    g: &GoalSummary,
    enabled: bool,
) -> Result<()> {
    let now = catalog::now();
    let priority = match t.priority {
        Priority::Low => 0,
        Priority::Normal => 1,
        Priority::High => 2,
    };
    sqlx::query("INSERT INTO queue_entries(task_id,goal_id,goal_hash,enabled,priority,enqueued_at,not_before) VALUES(?,?,?,?,?,?,?)").bind(&t.id).bind(&g.id).bind(&g.hash).bind(enabled).bind(priority).bind(&now).bind(&now).execute(&mut **tx).await?;
    Ok(())
}

use atm_application::tasks::{ScopeRevision, TaskCommand, TaskCreate};
async fn no_writer(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<()> {
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM executions WHERE task_id=? AND (status NOT IN ('STOPPED','FAILED','COMPLETED') OR stopped_confirmed=0 OR EXISTS(SELECT 1 FROM repo_locks WHERE execution_id=executions.id))").bind(id).fetch_one(&mut **tx).await?;
    if n != 0 {
        return Err(CatalogError::InUse);
    }
    Ok(())
}
fn command_valid(c: &TaskCommand) -> bool {
    c.revision > 0
        && c.reason
            .as_ref()
            .is_none_or(|r| r.len() <= 4096 && !r.contains('\0'))
}
impl Database {
    pub async fn queue_command(
        &self,
        id: &str,
        cmd: TaskCommand,
        key: &str,
        retry: bool,
    ) -> Result<Task> {
        if !command_valid(&cmd) {
            return Err(CatalogError::Invalid);
        }
        let op = format!("task.{}:{id}", if retry { "retry" } else { "run" });
        let digest = canonical_hash(&cmd)?;
        let mut read = self.pool().begin().await?;
        if let Some(t) = catalog::replay(&mut read, &op, key, &digest).await? {
            return Ok(t);
        }
        let t = task_tx(&mut read, id).await?;
        catalog::ensure_revision(t.revision, cmd.revision)?;
        let g = t
            .effective_goal
            .as_ref()
            .filter(|g| {
                g.approved
                    && t.current_goal
                        .as_ref()
                        .is_some_and(|c| c.id == g.id && c.hash == g.hash)
            })
            .ok_or(CatalogError::ApprovalRequired)?;
        if (retry
            && !matches!(
                t.status,
                TaskStatus::Stopped | TaskStatus::Failed | TaskStatus::Blocked
            ))
            || (!retry && t.status != TaskStatus::Queued)
        {
            return Err(CatalogError::InUse);
        }
        no_writer(&mut read, id).await?;
        let v = version(&mut read, id, g.version).await?;
        if v.source == GoalSource::DevelopmentFixture
            || v.hash != g.hash
            || v.envelope.hash()? != g.hash
            || !v.envelope.goal.questions.is_empty()
        {
            return Err(CatalogError::GoalStale);
        }
        read.commit().await?;
        let ctx = v.envelope.context();
        if !goal_material::unchanged_git(&ctx).await {
            return Err(CatalogError::MaterialChanged);
        }
        goal_material::validate_committed_scope(&v.envelope).await?;
        let mut tx = self.begin().await?;
        if let Some(t) = catalog::replay(&mut tx, &op, key, &digest).await? {
            return Ok(t);
        }
        let current = task_tx(&mut tx, id).await?;
        catalog::ensure_revision(current.revision, cmd.revision)?;
        no_writer(&mut tx, id).await?;
        require_material(&mut tx, &current, &ctx).await?;
        if retry {
            sqlx::query("DELETE FROM queue_entries WHERE task_id=?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE tasks SET status='QUEUED',revision=revision+1,updated_at=? WHERE id=?",
            )
            .bind(catalog::now())
            .bind(id)
            .execute(&mut *tx)
            .await?;
            enqueue(&mut tx, &current, g, true).await?;
        } else {
            let changed=sqlx::query("UPDATE queue_entries SET enabled=1, blocked_reason=NULL WHERE task_id=? AND enabled=0").bind(id).execute(&mut *tx).await?.rows_affected();
            if changed == 0 {
                let enabled: Option<i64> =
                    sqlx::query_scalar("SELECT enabled FROM queue_entries WHERE task_id=?")
                        .bind(id)
                        .fetch_optional(&mut *tx)
                        .await?;
                if enabled != Some(1) {
                    return Err(CatalogError::InUse);
                }
                catalog::save_replay_status(&mut tx, &op, key, &digest, 200, &current).await?;
                tx.commit().await?;
                return Ok(current);
            }
            sqlx::query("UPDATE tasks SET revision=revision+1,updated_at=? WHERE id=?")
                .bind(catalog::now())
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        task_record(
            &mut tx,
            id,
            if retry {
                "task.retry_queued"
            } else {
                "task.run_enabled"
            },
            current.revision + 1,
            AuditActor::Operator,
            json!({"goalId":g.id}),
        )
        .await?;
        let updated = task_tx(&mut tx, id).await?;
        catalog::save_replay_status(&mut tx, &op, key, &digest, 200, &updated).await?;
        tx.commit().await?;
        Ok(updated)
    }
    pub async fn stop_task(&self, id: &str, cmd: TaskCommand, key: &str) -> Result<Task> {
        if !command_valid(&cmd) {
            return Err(CatalogError::Invalid);
        }
        let op = format!("task.stop:{id}");
        let digest = canonical_hash(&cmd)?;
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.begin().await?;
        if let Some(t) = catalog::replay(&mut tx, &op, key, &digest).await? {
            return Ok(t);
        }
        let t = task_tx(&mut tx, id).await?;
        catalog::ensure_revision(t.revision, cmd.revision)?;
        if matches!(
            t.status,
            TaskStatus::Running
                | TaskStatus::Verifying
                | TaskStatus::Fixing
                | TaskStatus::Stopping
                | TaskStatus::Blocked
                | TaskStatus::AwaitingAcceptance
        ) {
            let row=sqlx::query("SELECT id,claim_token FROM executions WHERE task_id=? AND status IN ('PREPARING','RUNNING','VERIFYING','FIXING','STOPPING','BLOCKED','AWAITING_ACCEPTANCE')")
                .bind(id).fetch_optional(&mut *tx).await?.ok_or(CatalogError::InUse)?;
            let execution: String = row.try_get("id")?;
            let claim: String = row.try_get("claim_token")?;
            crate::coordinator::request_stop_tx(&mut tx, &execution, &claim, "OPERATOR_CANCELLED")
                .await?;
            let updated = task_tx(&mut tx, id).await?;
            task_record(
                &mut tx,
                id,
                "task.stop_requested",
                updated.revision,
                AuditActor::Operator,
                json!({"executionId":execution}),
            )
            .await?;
            catalog::save_replay_status(&mut tx, &op, key, &digest, 202, &updated).await?;
            tx.commit().await?;
            return Ok(updated);
        }
        no_writer(&mut tx, id).await?;
        match t.status {
            TaskStatus::GeneratingGoal => {
                let row=sqlx::query("SELECT id,runtime_kind,status,cancel_requested FROM jobs WHERE task_id=? AND kind IN ('goal_generate','goal_revise') AND status IN ('QUEUED','RUNNING')").bind(id).fetch_one(&mut *tx).await?;
                let jid: String = row.try_get("id")?;
                let runtime_kind: String = row.try_get("runtime_kind")?;
                let status: String = row.try_get("status")?;
                let cancelled: i64 = row.try_get("cancel_requested")?;
                if runtime_kind == "pi" {
                    if cancelled == 0 {
                        sqlx::query("UPDATE jobs SET cancel_requested=1,updated_at=? WHERE id=?")
                            .bind(catalog::now())
                            .bind(&jid)
                            .execute(&mut *tx)
                            .await?;
                        if status == "QUEUED" {
                            // No launch intent or child can exist for a queued job.
                            restore(
                                &mut tx,
                                &t,
                                &jid,
                                "CANCELLED",
                                "OPERATOR_CANCELLED",
                                AuditActor::Operator,
                            )
                            .await?;
                        } else {
                            // Running worker owns actual abort/settle, child and
                            // bridge termination. Keep generating until proof.
                            sqlx::query(
                                "UPDATE tasks SET revision=revision+1,updated_at=? WHERE id=?",
                            )
                            .bind(catalog::now())
                            .bind(id)
                            .execute(&mut *tx)
                            .await?;
                            task_record(
                                &mut tx,
                                id,
                                "goal.job_cancel_requested",
                                t.revision + 1,
                                AuditActor::Operator,
                                json!({"jobId":jid}),
                            )
                            .await?;
                        }
                    }
                } else {
                    // Fixture has no process; stale callback is fenced.
                    restore(
                        &mut tx,
                        &t,
                        &jid,
                        "CANCELLED",
                        "OPERATOR_CANCELLED",
                        AuditActor::Operator,
                    )
                    .await?;
                }
            }
            TaskStatus::Queued => {
                sqlx::query("DELETE FROM queue_entries WHERE task_id=?")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "UPDATE tasks SET status='STOPPED',revision=revision+1,updated_at=? WHERE id=?",
                )
                .bind(catalog::now())
                .bind(id)
                .execute(&mut *tx)
                .await?;
                task_record(
                    &mut tx,
                    id,
                    "task.stopped",
                    t.revision + 1,
                    AuditActor::Operator,
                    json!({}),
                )
                .await?;
            }
            _ => return Err(CatalogError::InUse),
        }
        let updated = task_tx(&mut tx, id).await?;
        catalog::save_replay_status(&mut tx, &op, key, &digest, 202, &updated).await?;
        tx.commit().await?;
        Ok(updated)
    }
    pub async fn revise_scope(&self, id: &str, input: ScopeRevision, key: &str) -> Result<Task> {
        let mut read = self.pool().begin().await?;
        let old = task_tx(&mut read, id).await?;
        let mut candidate = TaskCreate {
            title: old.title.clone(),
            instructions: input.instructions,
            project_id: old.project_id.clone(),
            repository_ids: input.repository_ids,
            execution: input.execution,
            priority: old.priority,
            start_mode: old.start_mode,
        };
        if !candidate.normalize()
            || input
                .feedback
                .as_ref()
                .is_some_and(|s| s.len() > 32768 || s.contains('\0'))
        {
            return Err(CatalogError::Invalid);
        }
        let op = format!("task.scope:{id}");
        let digest = canonical_hash(
            &json!({"revision":input.revision,"candidate":candidate,"feedback":input.feedback}),
        )?;
        if let Some(t) = catalog::replay(&mut read, &op, key, &digest).await? {
            return Ok(t);
        }
        catalog::ensure_revision(old.revision, input.revision)?;
        if !matches!(
            old.status,
            TaskStatus::Draft
                | TaskStatus::AwaitingApproval
                | TaskStatus::Queued
                | TaskStatus::Blocked
                | TaskStatus::Stopped
                | TaskStatus::Failed
                | TaskStatus::Interrupted
        ) {
            return Err(CatalogError::InUse);
        }
        no_writer(&mut read, id).await?;
        let repos = crate::tasks::selection(
            &mut read,
            &old.project_id,
            &candidate.repository_ids,
            &candidate.execution,
        )
        .await?;
        read.commit().await?;
        for r in &repos {
            let found = crate::git::inspect(&r.canonical_path, &r.default_branch)
                .await
                .map_err(|_| CatalogError::MaterialChanged)?;
            if found.root != r.canonical_path || found.common_dir_key != r.common_dir_key {
                return Err(CatalogError::MaterialChanged);
            }
        }
        let mut tx = self.begin().await?;
        if let Some(t) = catalog::replay(&mut tx, &op, key, &digest).await? {
            return Ok(t);
        }
        let t = task_tx(&mut tx, id).await?;
        catalog::ensure_revision(t.revision, input.revision)?;
        no_writer(&mut tx, id).await?;
        let current = crate::tasks::selection(
            &mut tx,
            &t.project_id,
            &candidate.repository_ids,
            &candidate.execution,
        )
        .await?;
        if current.iter().zip(&repos).any(|(a, b)| {
            a.id != b.id || a.revision != b.revision || a.common_dir_key != b.common_dir_key
        }) {
            return Err(CatalogError::MaterialChanged);
        }
        sqlx::query("DELETE FROM queue_entries WHERE task_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM task_repositories WHERE task_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for rid in &candidate.repository_ids {
            sqlx::query(
                "INSERT INTO task_repositories(task_id,project_id,repository_id) VALUES(?,?,?)",
            )
            .bind(id)
            .bind(&t.project_id)
            .bind(rid)
            .execute(&mut *tx)
            .await?;
        }
        let (mode, agent, workflow) = candidate.execution.database_fields();
        sqlx::query("UPDATE tasks SET instructions=?,mode=?,agent_version_id=?,workflow_version_id=?,scope_feedback=?,status='DRAFT',current_goal_id=NULL,effective_goal_id=NULL,revision=revision+1,updated_at=? WHERE id=?").bind(&candidate.instructions).bind(mode).bind(agent).bind(workflow).bind(&input.feedback).bind(catalog::now()).bind(id).execute(&mut *tx).await?;
        task_record(
            &mut tx,
            id,
            "task.scope_revised",
            t.revision + 1,
            AuditActor::Operator,
            json!({"repositoryIds":candidate.repository_ids}),
        )
        .await?;
        let updated = task_tx(&mut tx, id).await?;
        catalog::save_replay_status(&mut tx, &op, key, &digest, 200, &updated).await?;
        tx.commit().await?;
        Ok(updated)
    }
}
