//! Task catalog and typed selection. M3 goal gate is the sole authority to enqueue.
use crate::{catalog::valid_name, definitions::valid_id};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}
impl Priority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    #[default]
    Manual,
    Auto,
}
impl StartMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExecutionSelection {
    SingleAgent {
        #[serde(rename = "agentVersionId")]
        agent_version_id: String,
    },
    Workflow {
        #[serde(rename = "workflowVersionId")]
        workflow_version_id: String,
    },
}
impl ExecutionSelection {
    pub fn valid(&self) -> bool {
        match self {
            Self::SingleAgent { agent_version_id } => valid_id(agent_version_id),
            Self::Workflow {
                workflow_version_id,
            } => valid_id(workflow_version_id),
        }
    }
    pub fn database_fields(&self) -> (&'static str, Option<&str>, Option<&str>) {
        match self {
            Self::SingleAgent { agent_version_id } => {
                ("single_agent", Some(agent_version_id), None)
            }
            Self::Workflow {
                workflow_version_id,
            } => ("workflow", None, Some(workflow_version_id)),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskStatus {
    Draft,
    GeneratingGoal,
    AwaitingApproval,
    Queued,
    Running,
    Verifying,
    Fixing,
    AwaitingAcceptance,
    Blocked,
    Stopping,
    Stopped,
    Interrupted,
    Completed,
    Failed,
}
impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::GeneratingGoal => "GENERATING_GOAL",
            Self::AwaitingApproval => "AWAITING_APPROVAL",
            Self::Queued => "QUEUED",
            Self::Running => "RUNNING",
            Self::Verifying => "VERIFYING",
            Self::Fixing => "FIXING",
            Self::AwaitingAcceptance => "AWAITING_ACCEPTANCE",
            Self::Blocked => "BLOCKED",
            Self::Stopping => "STOPPING",
            Self::Stopped => "STOPPED",
            Self::Interrupted => "INTERRUPTED",
            Self::Completed => "COMPLETED",
            Self::Failed => "FAILED",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskCreate {
    pub title: String,
    pub instructions: String,
    pub project_id: String,
    pub repository_ids: Vec<String>,
    pub execution: ExecutionSelection,
    #[serde(default)]
    pub priority: Priority,
    #[serde(default)]
    pub start_mode: StartMode,
}
impl TaskCreate {
    pub fn normalize(&mut self) -> bool {
        let Some(title) = valid_name(&self.title) else {
            return false;
        };
        self.title = title;
        self.instructions = self.instructions.trim().to_owned();
        if self.instructions.is_empty()
            || self.instructions.len() > 32 * 1024
            || self.instructions.contains('\0')
            || !valid_id(&self.project_id)
            || !self.execution.valid()
            || !(1..=20).contains(&self.repository_ids.len())
            || self.repository_ids.iter().any(|id| !valid_id(id))
            || self.repository_ids.iter().collect::<HashSet<_>>().len() != self.repository_ids.len()
        {
            return false;
        }
        self.repository_ids.sort();
        true
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoalSummary {
    pub id: String,
    pub version: i64,
    pub hash: String,
    pub approved: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    pub instructions: String,
    pub project_id: String,
    pub repository_ids: Vec<String>,
    pub execution: ExecutionSelection,
    pub priority: Priority,
    pub start_mode: StartMode,
    pub status: TaskStatus,
    pub revision: i64,
    pub scope_feedback: Option<String>,
    pub current_goal: Option<GoalSummary>,
    pub effective_goal: Option<GoalSummary>,
    pub allowed_commands: Vec<String>,
    pub blocked_reason: Option<String>,
    pub progress_percent: u8,
    pub created_at: String,
    pub updated_at: String,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskQuery {
    pub cursor: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: i64,
    pub q: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<TaskStatus>,
}
fn default_limit() -> i64 {
    50
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskCommand {
    pub revision: i64,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScopeRevision {
    pub revision: i64,
    pub repository_ids: Vec<String>,
    pub instructions: String,
    pub execution: ExecutionSelection,
    pub feedback: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceDecision {
    Accept,
    Reject,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptanceCommand {
    pub revision: i64,
    pub execution_id: String,
    pub goal_hash: String,
    pub candidate_digest: String,
    pub decision: AcceptanceDecision,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcceptanceRepository {
    pub repository_id: String,
    pub workspace_path: String,
    pub working_branch: String,
    pub base_commit: String,
    pub result_commit: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcceptanceEvidence {
    pub id: String,
    pub step_run_id: String,
    #[serde(rename = "type")]
    pub evidence_type: String,
    pub result: String,
    pub artifact_id: String,
    pub sha256: String,
    pub byte_size: i64,
    pub criterion_ids: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcceptanceDetail {
    pub task_id: String,
    pub revision: i64,
    pub execution_id: String,
    pub goal_hash: String,
    pub candidate_digest: String,
    pub workspace_digest: String,
    pub pending_criteria: Vec<crate::goals::Criterion>,
    pub repositories: Vec<AcceptanceRepository>,
    pub evidence: Vec<AcceptanceEvidence>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileAction {
    Inspect,
    ConfirmStopped,
    TerminateOwned,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconcileCommand {
    pub revision: i64,
    pub action: ReconcileAction,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileDetail {
    pub execution_id: String,
    pub task_id: String,
    pub revision: i64,
    pub status: String,
    pub stopped_confirmed: bool,
    pub blockers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupCommand {
    pub revision: i64,
    pub confirm_dirty: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CleanupDetail {
    pub execution_id: String,
    pub revision: i64,
    pub cleaned: bool,
    pub dirty_repository_ids: Vec<String>,
    pub removed_repository_ids: Vec<String>,
}
