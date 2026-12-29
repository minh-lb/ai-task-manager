//! Read-only material snapshot and drift comparison. No queue/workspace/writer authority.
use crate::{
    Database,
    catalog::CatalogError,
    definitions, git,
    tasks::{selection, task_tx},
};
use atm_application::{
    definitions::{
        AgentConfig, DefinitionVersion, OnFail, RetryPolicy, StepKind, WorkflowSpec, canonical_hash,
    },
    goals::*,
    settings::{GeneralSettings, ProviderConfig},
    tasks::{ExecutionSelection, Task},
};
use sqlx::{Row, Sqlite, Transaction};
use std::collections::{BTreeMap, BTreeSet};
type Result<T> = std::result::Result<T, CatalogError>;

fn step_from(s: &atm_application::definitions::WorkflowStep) -> MaterialStep {
    MaterialStep {
        id: s.id.clone(),
        kind: s.kind,
        agent_version_id: s.agent_version_id.clone(),
        check_ids: s.check_ids.clone(),
        depends_on: s.depends_on.clone(),
        required: s.required,
        timeout_seconds: s.timeout_seconds,
        on_fail: s.on_fail,
    }
}
async fn agent_material(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<MaterialAgent> {
    let validated = definitions::active_agent_version(tx, id).await?;
    let row = sqlx::query("SELECT * FROM agent_versions WHERE id=?")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CatalogError::Invalid)?;
    let v: DefinitionVersion<AgentConfig> = definitions::version(row, "config_json")?;
    Ok(MaterialAgent {
        agent_version_id: v.id,
        version: v.version,
        content_hash: v.content_hash,
        provider_id: validated.provider_id,
        model: validated.model,
        system_prompt: validated.system_prompt,
        skill_version_ids: validated.skill_version_ids,
        tool_policy_id: validated.tool_policy_id,
        timeout_seconds: validated.timeout_seconds,
    })
}
async fn execution_material(
    tx: &mut Transaction<'_, Sqlite>,
    selection: &ExecutionSelection,
) -> Result<MaterialExecution> {
    match selection {
        ExecutionSelection::SingleAgent { agent_version_id } => {
            let agent = agent_material(tx, agent_version_id).await?;
            let raw: String =
                sqlx::query_scalar("SELECT value_json FROM settings WHERE key='general'")
                    .fetch_one(&mut **tx)
                    .await?;
            let general: GeneralSettings = serde_json::from_str(&raw)?;
            if !general.valid() {
                return Err(CatalogError::Invalid);
            }
            let steps = vec![
                MaterialStep {
                    id: "agent".into(),
                    kind: StepKind::Agent,
                    agent_version_id: Some(agent.agent_version_id.clone()),
                    check_ids: vec![],
                    depends_on: vec![],
                    required: true,
                    timeout_seconds: agent.timeout_seconds,
                    on_fail: OnFail::Fail,
                },
                MaterialStep {
                    id: "verify_goal".into(),
                    kind: StepKind::VerifyGoal,
                    agent_version_id: None,
                    check_ids: vec![],
                    depends_on: vec!["agent".into()],
                    required: true,
                    timeout_seconds: general.step_timeout_seconds,
                    on_fail: OnFail::Fail,
                },
            ];
            Ok(MaterialExecution {
                selection: selection.clone(),
                selected_version: agent.version,
                selected_content_hash: agent.content_hash.clone(),
                steps,
                agents: vec![agent],
                retry_policy: RetryPolicy {
                    max_transient_retries: general.max_transient_retries,
                    max_fix_rounds: 0,
                },
                manual_acceptance: false,
                repair_agent_version_id: None,
            })
        }
        ExecutionSelection::Workflow {
            workflow_version_id,
        } => {
            let row=sqlx::query("SELECT wv.*,w.archived_at FROM workflow_versions wv JOIN workflows w ON w.id=wv.workflow_id WHERE wv.id=?").bind(workflow_version_id).fetch_optional(&mut **tx).await?.ok_or(CatalogError::Invalid)?;
            crate::catalog::active(&row.try_get("archived_at")?)?;
            let v: DefinitionVersion<WorkflowSpec> = definitions::version(row, "spec_json")?;
            let mut spec = v.config;
            definitions::validate_workflow(tx, &mut spec).await?;
            let mut ids: BTreeSet<String> = spec
                .steps
                .iter()
                .filter_map(|s| s.agent_version_id.clone())
                .collect();
            if let Some(id) = &spec.repair_agent_version_id {
                ids.insert(id.clone());
            }
            let mut agents = Vec::new();
            for id in ids {
                agents.push(agent_material(tx, &id).await?);
            }
            Ok(MaterialExecution {
                selection: selection.clone(),
                selected_version: v.version,
                selected_content_hash: v.content_hash,
                steps: spec.steps.iter().map(step_from).collect(),
                agents,
                retry_policy: spec.retry_policy,
                manual_acceptance: spec.manual_acceptance,
                repair_agent_version_id: spec.repair_agent_version_id,
            })
        }
    }
}
async fn policies(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &MaterialExecution,
) -> Result<MaterialPolicies> {
    let mut providers = BTreeMap::new();
    let mut tools = BTreeMap::new();
    let mut skills = BTreeMap::new();
    for a in &execution.agents {
        let row = sqlx::query("SELECT config_json,archived_at FROM providers WHERE id=?")
            .bind(&a.provider_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(CatalogError::Invalid)?;
        crate::catalog::active(&row.try_get("archived_at")?)?;
        let raw: String = row.try_get("config_json")?;
        let config: ProviderConfig = serde_json::from_str(&raw)?;
        if !config.valid() || !config.kind.capability().models.contains(&a.model.as_str()) {
            return Err(CatalogError::Invalid);
        }
        providers.insert(
            (a.provider_id.clone(), a.model.clone()),
            MaterialProvider {
                provider_id: a.provider_id.clone(),
                kind: config.kind,
                endpoint: config.endpoint,
                model: a.model.clone(),
            },
        );
        let p = definitions::policy(tx, &a.tool_policy_id).await?;
        tools.insert(
            p.id.clone(),
            MaterialHashRef {
                id: p.id,
                hash: p.content_hash,
            },
        );
        for id in &a.skill_version_ids {
            let hash: String =
                sqlx::query_scalar("SELECT content_hash FROM skill_versions WHERE id=?")
                    .bind(id)
                    .fetch_one(&mut **tx)
                    .await?;
            skills.insert(
                id.clone(),
                MaterialHashRef {
                    id: id.clone(),
                    hash,
                },
            );
        }
    }
    Ok(MaterialPolicies {
        providers: providers.into_values().collect(),
        tool_policies: tools.into_values().collect(),
        skills: skills.into_values().collect(),
    })
}
async fn snapshot_db(tx: &mut Transaction<'_, Sqlite>, task: &Task) -> Result<MaterialContext> {
    snapshot_context(
        tx,
        &task.id,
        &task.instructions,
        &task.project_id,
        &task.repository_ids,
        &task.execution,
    )
    .await
}
/// Selected material for a trusted Task or a read-only Chat session. No fake
/// task record is created, and no writer authority follows from this context.
pub(crate) async fn snapshot_context(
    tx: &mut Transaction<'_, Sqlite>,
    context_id: &str,
    instructions: &str,
    project_id: &str,
    repository_ids: &[String],
    selection_kind: &ExecutionSelection,
) -> Result<MaterialContext> {
    let selected = selection(tx, project_id, repository_ids, selection_kind).await?;
    let mut repos = Vec::with_capacity(selected.len());
    for r in selected {
        let mut checks = r.checks;
        checks.sort_by(|a, b| a.id.cmp(&b.id));
        repos.push(MaterialRepository {
            repository_id: r.id,
            canonical_path: r.canonical_path,
            common_dir_key: r.common_dir_key,
            source_branch: r.default_branch,
            base_commit: String::new(),
            checks,
        });
    }
    repos.sort_by(|a, b| a.repository_id.cmp(&b.repository_id));
    let execution = execution_material(tx, selection_kind).await?;
    let policies = policies(tx, &execution).await?;
    Ok(MaterialContext {
        task_id: context_id.into(),
        instructions: instructions.into(),
        repositories: repos,
        execution,
        policies,
    })
}
pub(crate) fn db_context_hash(ctx: &MaterialContext) -> Result<String> {
    let mut ctx = ctx.clone();
    for r in &mut ctx.repositories {
        r.base_commit.clear();
    }
    Ok(canonical_hash(&ctx)?)
}
/// Re-read immutable/config material inside the write transaction after the read-only Git preflight.
pub async fn unchanged_db(
    tx: &mut Transaction<'_, Sqlite>,
    task: &Task,
    expected: &MaterialContext,
) -> Result<bool> {
    let actual = snapshot_db(tx, task).await?;
    Ok(db_context_hash(&actual)? == db_context_hash(expected)?)
}
pub(crate) async fn pin_context(ctx: &mut MaterialContext) -> Result<()> {
    for r in &mut ctx.repositories {
        let found = git::inspect(&r.canonical_path, &r.source_branch)
            .await
            .map_err(|_| CatalogError::Invalid)?;
        if found.root != r.canonical_path || found.common_dir_key != r.common_dir_key {
            return Err(CatalogError::Revision);
        }
        r.base_commit = found.base_commit;
    }
    Ok(())
}
impl Database {
    pub async fn resolve_goal_material(&self, id: &str) -> Result<(Task, MaterialContext)> {
        let mut tx = self.pool().begin().await?;
        let task = task_tx(&mut tx, id).await?;
        let mut ctx = snapshot_db(&mut tx, &task).await?;
        tx.commit().await?;
        pin_context(&mut ctx).await?;
        // Read transaction has ended before Git access. Revalidate revision/material in a fresh snapshot.
        let mut tx = self.pool().begin().await?;
        let current = task_tx(&mut tx, id).await?;
        if task.revision != current.revision || !unchanged_db(&mut tx, &current, &ctx).await? {
            return Err(CatalogError::Revision);
        }
        tx.commit().await?;
        Ok((current, ctx))
    }
}
pub async fn validate_committed_scope(envelope: &GoalEnvelope) -> Result<()> {
    for scope in &envelope.goal.scope {
        let r = envelope
            .repositories
            .iter()
            .find(|r| r.repository_id == scope.repository_id)
            .ok_or(CatalogError::Invalid)?;
        for prefix in &scope.allowed_prefixes {
            git::prefix_safe_at_commit(&r.canonical_path, &r.base_commit, prefix)
                .await
                .map_err(|_| CatalogError::Invalid)?;
        }
    }
    Ok(())
}
/// Approval/dispatch preflight: any branch SHA or physical identity drift invalidates current material.
pub async fn unchanged_git(ctx: &MaterialContext) -> bool {
    for r in &ctx.repositories {
        match git::inspect(&r.canonical_path, &r.source_branch).await {
            Ok(actual)
                if actual.root == r.canonical_path
                    && actual.common_dir_key == r.common_dir_key
                    && actual.base_commit == r.base_commit => {}
            _ => return false,
        }
    }
    true
}
