//! Trusted file-tool capability boundary. No HTTP filesystem endpoint or arbitrary host command.
//! Each call revalidates exact current execution, approval, provisioned root and running agent attempt.
use crate::{
    Database, broker_fs::ScopedRoot, catalog::CatalogError, definitions, goal_versions,
    tasks::task_tx,
};
use atm_application::{
    definitions::{StepKind, ToolPolicySpec, canonical_hash},
    goals::{GoalEnvelope, GoalSource},
    tasks::TaskStatus,
};
use atm_domain::Id;
use serde::{Deserialize, Serialize};
use sqlx::{Row, Sqlite, Transaction};
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BrokerError {
    #[error("SCOPE_DENIED")]
    ScopeDenied,
    #[error("CONTENT_CONFLICT")]
    Conflict,
    #[error("LIMIT_EXCEEDED")]
    LimitExceeded,
    #[error("BROKER_UNAVAILABLE")]
    Unavailable,
}
impl From<sqlx::Error> for BrokerError {
    fn from(_: sqlx::Error) -> Self {
        Self::Unavailable
    }
}
impl From<serde_json::Error> for BrokerError {
    fn from(_: serde_json::Error) -> Self {
        Self::Unavailable
    }
}
impl From<CatalogError> for BrokerError {
    fn from(e: CatalogError) -> Self {
        match e {
            CatalogError::Sql(_) | CatalogError::Db(_) | CatalogError::Json(_) => Self::Unavailable,
            _ => Self::ScopeDenied,
        }
    }
}
type Result<T> = std::result::Result<T, BrokerError>;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteExpectation {
    Absent,
    Sha256(String),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileData {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub executable: bool,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
}
#[derive(Clone, PartialEq, Eq)]
struct Binding {
    task_id: String,
    goal_hash: String,
    step_id: String,
    attempt: i64,
    fix_round: i64,
    agent_id: String,
    agent_hash: String,
    policy_id: String,
    policy_hash: String,
}
struct Authorized {
    binding: Binding,
    policy: ToolPolicySpec,
    envelope: GoalEnvelope,
}
pub(crate) struct RepoAccess {
    pub key: String,
    pub prefixes: Vec<String>,
}
#[derive(Clone)]
pub struct ToolBroker {
    db: Database,
    execution: String,
    claim_token: String,
    step_run: String,
    binding: Binding,
    write_allowed: bool,
    checks_allowed: bool,
    provider: atm_application::goals::MaterialProvider,
}
pub(crate) fn valid_id(id: &str) -> bool {
    id.parse::<Id>().is_ok_and(|i| i.to_string() == id)
}
pub(crate) struct ExecutionAuthority {
    pub task_id: String,
    pub goal_hash: String,
    pub envelope: GoalEnvelope,
}
pub(crate) async fn authorize_execution(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
) -> Result<ExecutionAuthority> {
    authorize_execution_phase(tx, execution, claim, false).await
}
/// Exact known-stopped idle candidate only; never used for model/tool authority.
pub(crate) async fn authorize_idle_candidate(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
) -> Result<ExecutionAuthority> {
    authorize_execution_phase(tx, execution, claim, true).await
}
async fn authorize_execution_phase(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    idle: bool,
) -> Result<ExecutionAuthority> {
    let row=sqlx::query("SELECT task_id,goal_id,goal_hash,snapshot_json,status FROM executions WHERE id=? AND claim_token=? AND ((?=0 AND status IN ('RUNNING','VERIFYING','FIXING') AND stopped_confirmed=0) OR (?=1 AND status='AWAITING_ACCEPTANCE' AND stopped_confirmed=1 AND candidate_digest IS NOT NULL AND workspace_digest IS NOT NULL)) AND provisioned_at IS NOT NULL AND provisioning_token IS NOT NULL").bind(execution).bind(claim).bind(idle).bind(idle).fetch_optional(&mut **tx).await?.ok_or(BrokerError::ScopeDenied)?;
    let task_id: String = row.try_get("task_id")?;
    let goal_id: String = row.try_get("goal_id")?;
    let goal_hash: String = row.try_get("goal_hash")?;
    let status: String = row.try_get("status")?;
    let envelope: GoalEnvelope = serde_json::from_str(&row.try_get::<String, _>("snapshot_json")?)?;
    if envelope.schema_version != 1
        || envelope.task_id != task_id
        || envelope.hash()? != goal_hash
        || !envelope.goal.questions.is_empty()
    {
        return Err(BrokerError::ScopeDenied);
    }
    let t = task_tx(tx, &task_id).await?;
    if (idle && t.status != TaskStatus::AwaitingAcceptance)
        || (!idle
            && !matches!(
                t.status,
                TaskStatus::Running | TaskStatus::Verifying | TaskStatus::Fixing
            ))
        || t.status.as_str() != status
    {
        return Err(BrokerError::ScopeDenied);
    }
    let current = t
        .current_goal
        .as_ref()
        .filter(|g| g.approved && g.id == goal_id && g.hash == goal_hash)
        .ok_or(BrokerError::ScopeDenied)?;
    if !t
        .effective_goal
        .as_ref()
        .is_some_and(|g| g.approved && g.id == goal_id && g.hash == goal_hash)
    {
        return Err(BrokerError::ScopeDenied);
    }
    let v = goal_versions::version(tx, &task_id, current.version).await?;
    if v.source == GoalSource::DevelopmentFixture
        || !v.approved
        || !v.current
        || v.id != goal_id
        || v.hash != goal_hash
    {
        return Err(BrokerError::ScopeDenied);
    }
    let owned:i64=sqlx::query_scalar("SELECT count(*) FROM execution_repositories r JOIN repo_locks l ON l.execution_id=r.execution_id AND l.common_dir_key=r.common_dir_key WHERE r.execution_id=? AND r.provisioning_status='CREATED' AND r.workspace_key IS NOT NULL AND l.claim_token=?").bind(execution).bind(claim).fetch_one(&mut **tx).await?;
    if envelope.repositories.is_empty() || owned != envelope.repositories.len() as i64 {
        return Err(BrokerError::ScopeDenied);
    }
    for repo in &envelope.repositories {
        let exists:i64=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM execution_repositories r JOIN repo_locks l ON l.execution_id=r.execution_id AND l.common_dir_key=r.common_dir_key WHERE r.execution_id=? AND r.repository_id=? AND r.canonical_path=? AND r.common_dir_key=? AND r.source_branch=? AND r.base_commit=? AND r.provisioning_status='CREATED' AND r.workspace_key IS NOT NULL AND l.claim_token=?)")
            .bind(execution).bind(&repo.repository_id).bind(&repo.canonical_path).bind(&repo.common_dir_key).bind(&repo.source_branch).bind(&repo.base_commit).bind(claim).fetch_one(&mut **tx).await?;
        if exists != 1 {
            return Err(BrokerError::ScopeDenied);
        }
    }
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repo_locks WHERE execution_id=? AND claim_token=?",
    )
    .bind(execution)
    .bind(claim)
    .fetch_one(&mut **tx)
    .await?;
    if total != owned {
        return Err(BrokerError::ScopeDenied);
    }
    Ok(ExecutionAuthority {
        task_id,
        goal_hash,
        envelope,
    })
}
async fn authorize(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    step: &str,
) -> Result<Authorized> {
    let ExecutionAuthority {
        task_id,
        goal_hash,
        envelope,
    } = authorize_execution(tx, execution, claim).await?;
    let row=sqlx::query("SELECT step_id,attempt,fix_round,agent_version_id,kind FROM step_runs WHERE execution_id=? AND id=? AND status='RUNNING' AND kind IN ('agent','repair')").bind(execution).bind(step).fetch_optional(&mut **tx).await?.ok_or(BrokerError::ScopeDenied)?;
    let step_id: String = row.try_get("step_id")?;
    let agent_id: String = row.try_get("agent_version_id")?;
    let attempt: i64 = row.try_get("attempt")?;
    let fix_round: i64 = row.try_get("fix_round")?;
    let repair = row.try_get::<String, _>("kind")? == "repair";
    if repair {
        crate::repair::approved_repair_step(tx, execution, claim, step, &envelope.execution)
            .await
            .map_err(|_| BrokerError::ScopeDenied)?;
    } else if attempt < 1
        || fix_round < 0
        || !envelope.execution.steps.iter().any(|s| {
            s.id == step_id
                && s.kind == StepKind::Agent
                && s.agent_version_id.as_deref() == Some(&agent_id)
        })
    {
        return Err(BrokerError::ScopeDenied);
    }
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM step_runs WHERE execution_id=? AND status='RUNNING'",
    )
    .bind(execution)
    .fetch_one(&mut **tx)
    .await?;
    if running != 1 {
        return Err(BrokerError::ScopeDenied);
    }
    let agent = envelope
        .execution
        .agents
        .iter()
        .find(|a| a.agent_version_id == agent_id)
        .ok_or(BrokerError::ScopeDenied)?;
    let config = definitions::active_agent_version(tx, &agent_id).await?;
    if canonical_hash(&config)? != agent.content_hash
        || config.tool_policy_id != agent.tool_policy_id
    {
        return Err(BrokerError::ScopeDenied);
    }
    let policy = definitions::policy(tx, &agent.tool_policy_id).await?;
    if (repair && (!policy.policy.write_approved_scope || policy.policy.approved_checks))
        || !envelope
            .policies
            .tool_policies
            .iter()
            .any(|p| p.id == policy.id && p.hash == policy.content_hash)
        || !policy.policy.read_approved_scope
        || policy.policy.network
        || policy.policy.arbitrary_shell
    {
        return Err(BrokerError::ScopeDenied);
    }
    Ok(Authorized {
        binding: Binding {
            task_id,
            goal_hash,
            step_id,
            attempt,
            fix_round,
            agent_id,
            agent_hash: agent.content_hash.clone(),
            policy_id: policy.id,
            policy_hash: policy.content_hash,
        },
        policy: policy.policy,
        envelope,
    })
}
/// Manager-only read authority for an exact approved Reviewer step.
pub(crate) async fn authorize_reviewer(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    step: &str,
) -> Result<ExecutionAuthority> {
    let a = authorize(tx, execution, claim, step).await?;
    if a.binding.policy_id != atm_application::definitions::REVIEWER_POLICY
        || a.policy.write_approved_scope
        || a.policy.approved_checks
    {
        return Err(BrokerError::ScopeDenied);
    }
    Ok(ExecutionAuthority {
        task_id: a.binding.task_id,
        goal_hash: a.binding.goal_hash,
        envelope: a.envelope,
    })
}
pub(crate) async fn repository(
    tx: &mut Transaction<'_, Sqlite>,
    envelope: &GoalEnvelope,
    execution: &str,
    repo: &str,
    data: &std::path::Path,
) -> Result<RepoAccess> {
    if !valid_id(repo)
        || !envelope
            .repositories
            .iter()
            .any(|r| r.repository_id == repo)
    {
        return Err(BrokerError::ScopeDenied);
    }
    let scope = envelope
        .goal
        .scope
        .iter()
        .find(|s| s.repository_id == repo)
        .ok_or(BrokerError::ScopeDenied)?;
    let r=sqlx::query("SELECT workspace_path,workspace_key,working_branch FROM execution_repositories WHERE execution_id=? AND repository_id=? AND provisioning_status='CREATED'").bind(execution).bind(repo).fetch_optional(&mut **tx).await?.ok_or(BrokerError::ScopeDenied)?;
    let path: String = r.try_get("workspace_path")?;
    let key: Option<String> = r.try_get("workspace_key")?;
    let branch: String = r.try_get("working_branch")?;
    if std::path::Path::new(&path) != data.join("workspaces").join(execution).join(repo)
        || branch != format!("atm/{execution}/{repo}")
    {
        return Err(BrokerError::ScopeDenied);
    }
    Ok(RepoAccess {
        key: key.ok_or(BrokerError::ScopeDenied)?,
        prefixes: scope.allowed_prefixes.clone(),
    })
}
impl Database {
    /// Runtime coordinator must also take this gate before revoking, moving, cleaning or
    /// freezing candidate workspaces. Never give a model the gate or claim token.
    pub async fn exclusive_tool_gate(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.tool_gate.clone().lock_owned().await
    }
    pub async fn open_tool_broker(
        &self,
        execution: &str,
        claim_token: &str,
        step_run: &str,
    ) -> Result<ToolBroker> {
        if !valid_id(execution) || !valid_id(claim_token) || !valid_id(step_run) {
            return Err(BrokerError::ScopeDenied);
        }
        let _gate = self.exclusive_tool_gate().await;
        let mut tx = self.pool().begin().await?;
        let auth = authorize(&mut tx, execution, claim_token, step_run).await?;
        let agent = auth
            .envelope
            .execution
            .agents
            .iter()
            .find(|a| a.agent_version_id == auth.binding.agent_id)
            .ok_or(BrokerError::ScopeDenied)?;
        let provider = auth
            .envelope
            .policies
            .providers
            .iter()
            .find(|p| p.provider_id == agent.provider_id && p.model == agent.model)
            .cloned()
            .ok_or(BrokerError::ScopeDenied)?;
        tx.commit().await?;
        Ok(ToolBroker {
            db: self.clone(),
            execution: execution.into(),
            claim_token: claim_token.into(),
            step_run: step_run.into(),
            binding: auth.binding,
            write_allowed: auth.policy.write_approved_scope,
            checks_allowed: auth.policy.approved_checks && !auth.policy.write_approved_scope,
            provider,
        })
    }
}
impl ToolBroker {
    pub(crate) fn write_allowed(&self) -> bool {
        self.write_allowed
    }
    pub(crate) fn checks_allowed(&self) -> bool {
        self.checks_allowed
    }
    pub async fn run_check(
        &self,
        check_id: &str,
        deadline: tokio::time::Instant,
        stop: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<crate::docker_check::CheckResult> {
        if !self.checks_allowed || !valid_id(check_id) {
            return Err(BrokerError::ScopeDenied);
        }
        self.db
            .supervise_approved_check(
                &self.execution,
                &self.claim_token,
                &self.step_run,
                check_id,
                deadline,
                stop,
            )
            .await
    }
    pub(crate) fn approved_provider(&self) -> &atm_application::goals::MaterialProvider {
        &self.provider
    }
    async fn operate<T: Send + 'static>(
        &self,
        repo: &str,
        mutation: Option<(&str, u64)>,
        operation: impl FnOnce(ScopedRoot) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let gate = self.db.exclusive_tool_gate().await;
        let mut tx = self.db.pool().begin().await?;
        let auth = authorize(&mut tx, &self.execution, &self.claim_token, &self.step_run).await?;
        if auth.binding != self.binding || (mutation.is_some() && !auth.policy.write_approved_scope)
        {
            return Err(BrokerError::ScopeDenied);
        }
        let access = repository(
            &mut tx,
            &auth.envelope,
            &self.execution,
            repo,
            &self.db.data_root,
        )
        .await?;
        tx.commit().await?;
        if let Some((path, bytes)) = mutation {
            crate::broker_fs::validate_mutation(&access.prefixes, path)?;
            if bytes > crate::broker_fs::MAX_FILE {
                return Err(BrokerError::LimitExceeded);
            }
            // Durable conservative reservation; never refund a failed or interrupted mutation.
            // This bounds cumulative growth even when an agent repeatedly replaces files.
            let mut quota = self
                .db
                .begin()
                .await
                .map_err(|_| BrokerError::Unavailable)?;
            let changed=sqlx::query("UPDATE executions SET broker_written_bytes=broker_written_bytes+?,broker_mutations=broker_mutations+1 WHERE id=? AND claim_token=? AND status IN ('RUNNING','VERIFYING','FIXING') AND broker_written_bytes+?<=1073741824 AND broker_mutations<100000")
                .bind(bytes as i64).bind(&self.execution).bind(&self.claim_token).bind(bytes as i64).execute(&mut *quota).await?.rows_affected();
            if changed != 1 {
                return Err(BrokerError::LimitExceeded);
            }
            quota.commit().await?;
        }
        let data = self.db.data_root.clone();
        let data_key = self.db.data_root_key.clone();
        let run = self.execution.clone();
        let repo = repo.to_owned();
        // Carry the owned gate INTO blocking work. If the caller cancels, the gate
        // stays held until the filesystem operation actually returns.
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            let root =
                ScopedRoot::open(&data, &data_key, &run, &repo, &access.key, access.prefixes)?;
            operation(root)
        })
        .await
        .map_err(|_| BrokerError::Unavailable)?
    }
    pub async fn read(&self, repo: &str, path: &str) -> Result<FileData> {
        let path = path.to_owned();
        self.operate(repo, None, move |root| root.read(&path)).await
    }
    pub async fn list(&self, repo: &str, path: &str) -> Result<Vec<FileEntry>> {
        let path = path.to_owned();
        self.operate(repo, None, move |root| root.list(&path)).await
    }
    pub async fn write(
        &self,
        repo: &str,
        path: &str,
        bytes: Vec<u8>,
        expected: WriteExpectation,
    ) -> Result<String> {
        let path = path.to_owned();
        self.operate(repo, Some((path.as_str(), bytes.len() as u64)), {
            let path = path.clone();
            move |root| root.write(&path, &bytes, expected)
        })
        .await
    }
    pub async fn delete(&self, repo: &str, path: &str, expected: &str) -> Result<()> {
        let path = path.to_owned();
        let expected = expected.to_owned();
        self.operate(repo, Some((path.as_str(), 0)), {
            let path = path.clone();
            move |root| root.delete(&path, &expected)
        })
        .await
    }
    pub async fn mkdir(&self, repo: &str, path: &str) -> Result<()> {
        let path = path.to_owned();
        self.operate(repo, Some((path.as_str(), 0)), {
            let path = path.clone();
            move |root| root.mkdir(&path)
        })
        .await
    }
}

pub(crate) async fn authorize_check(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    step: &str,
    check: &str,
) -> Result<(ExecutionAuthority, atm_application::catalog::CheckSpec)> {
    let auth = authorize_execution(tx, execution, claim).await?;
    let s=sqlx::query("SELECT step_id,kind,attempt,fix_round,agent_version_id FROM step_runs WHERE execution_id=? AND id=? AND status='RUNNING'").bind(execution).bind(step).fetch_optional(&mut **tx).await?.ok_or(BrokerError::ScopeDenied)?;
    let step_id: String = s.try_get("step_id")?;
    let kind: String = s.try_get("kind")?;
    let attempt: i64 = s.try_get("attempt")?;
    let round: i64 = s.try_get("fix_round")?;
    let agent: Option<String> = s.try_get("agent_version_id")?;
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM step_runs WHERE execution_id=? AND status='RUNNING'",
    )
    .bind(execution)
    .fetch_one(&mut **tx)
    .await?;
    if attempt < 1 || round < 0 || running != 1 {
        return Err(BrokerError::ScopeDenied);
    }
    if kind == "check" {
        if agent.is_some()
            || !auth.envelope.execution.steps.iter().any(|s| {
                s.id == step_id
                    && s.kind == StepKind::Check
                    && s.agent_version_id.is_none()
                    && s.check_ids.iter().any(|c| c == check)
            })
        {
            return Err(BrokerError::ScopeDenied);
        }
    } else if kind == "verify_goal" {
        let state: String =
            sqlx::query_scalar("SELECT status FROM executions WHERE id=? AND claim_token=?")
                .bind(execution)
                .bind(claim)
                .fetch_one(&mut **tx)
                .await?;
        if state != "VERIFYING"
            || agent.is_some()
            || !auth
                .envelope
                .execution
                .steps
                .iter()
                .any(|s| s.id == step_id && s.kind == StepKind::VerifyGoal && s.required)
            || !crate::verification::required_checks(&auth.envelope)
                .iter()
                .any(|s| s.id == check)
        {
            return Err(BrokerError::ScopeDenied);
        }
    } else if kind == "agent" {
        let agent_auth = authorize(tx, execution, claim, step).await?;
        if !agent_auth.policy.approved_checks || agent_auth.policy.write_approved_scope {
            return Err(BrokerError::ScopeDenied);
        }
    } else {
        return Err(BrokerError::ScopeDenied);
    }
    let mut found = auth
        .envelope
        .repositories
        .iter()
        .flat_map(|r| {
            r.checks
                .iter()
                .filter(move |c| c.repository_id == r.repository_id)
        })
        .filter(|c| c.id == check);
    let spec = found.next().cloned().ok_or(BrokerError::ScopeDenied)?;
    if found.next().is_some()
        || spec.argv.is_empty()
        || spec.expected_exit_code != 0
        || !(1..=7200).contains(&spec.timeout_seconds)
    {
        return Err(BrokerError::ScopeDenied);
    }
    let scope = auth
        .envelope
        .goal
        .scope
        .iter()
        .find(|r| r.repository_id == spec.repository_id)
        .ok_or(BrokerError::ScopeDenied)?;
    if !atm_application::catalog::valid_relative(&spec.cwd_relative)
        || !scope
            .allowed_prefixes
            .iter()
            .any(|p| atm_application::goals::prefix_contains(p, &spec.cwd_relative))
    {
        return Err(BrokerError::ScopeDenied);
    }
    Ok((auth, spec))
}
