//! Operator-only execution projections. Runtime authority, secret references and raw logs
//! are deliberately absent from these read models.
use crate::goals::{Goal, GoalJob};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionView {
    pub id: String,
    pub task_id: String,
    pub goal_id: String,
    pub goal_version: i64,
    pub goal_hash: String,
    pub run_number: i64,
    pub status: String,
    pub revision: i64,
    pub stopped_confirmed: bool,
    pub failure_reason: Option<String>,
    pub progress_percent: u8,
    pub workspace_digest: Option<String>,
    pub candidate_digest: Option<String>,
    pub repository_locks_retained: bool,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueView {
    pub enabled: bool,
    /// Position in the scheduler's ready ordering, not an execution/start-time promise.
    pub position: Option<i64>,
    pub reason: String,
    pub not_before: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionHistory {
    pub items: Vec<ExecutionView>,
    /// Run number of the last returned item (newest first); null if exhausted.
    pub next_cursor: Option<i64>,
    pub queue: Option<QueueView>,
    pub latest_goal_job: Option<GoalJob>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub id: String,
    pub step_id: String,
    pub kind: String,
    pub attempt: i64,
    pub fix_round: i64,
    pub status: String,
    pub agent_version_id: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub failure_reason: Option<String>,
    pub stopped_confirmed: bool,
    pub required: bool,
    pub retry_not_before: Option<String>,
}
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct StepList {
    pub items: Vec<StepView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceView {
    pub id: String,
    pub execution_id: String,
    pub step_run_id: String,
    pub goal_id: String,
    pub goal_hash: String,
    pub workspace_digest: String,
    #[serde(rename = "type")]
    pub evidence_type: String,
    pub result: String,
    pub source: String,
    pub artifact_id: String,
    pub sha256: String,
    pub byte_size: i64,
    pub media_type: String,
    pub criterion_ids: Vec<String>,
    pub created_at: String,
}
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct EvidenceList {
    pub items: Vec<EvidenceView>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionRepositoryView {
    pub repository_id: String,
    pub source_branch: String,
    pub base_commit: String,
    pub working_branch: String,
    pub workspace_path: String,
    pub provisioning_status: String,
    pub result_commit: Option<String>,
    pub diff_digest: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MandatoryCheckView {
    pub check_id: String,
    pub repository_id: String,
    pub expected_exit_code: i32,
    pub evidence_ids: Vec<String>,
    pub latest_job: Option<CheckJobView>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckJobView {
    pub id: String,
    pub step_run_id: String,
    pub status: String,
    pub stopped_confirmed: bool,
    pub exit_code: Option<i32>,
    pub error_code: Option<String>,
    pub truncated: bool,
    pub stdout_hash: Option<String>,
    pub stderr_hash: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionSummary {
    pub execution: ExecutionView,
    pub goal: Goal,
    pub repositories: Vec<ExecutionRepositoryView>,
    pub steps: Vec<StepView>,
    pub evidence: Vec<EvidenceView>,
    pub mandatory_checks: Vec<MandatoryCheckView>,
    /// Non-secret diagnostic codes, not a claim of successful verification.
    pub risks: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionLogEntry {
    pub seq: i64,
    #[serde(rename = "type")]
    pub event_type: String,
    pub time: String,
    pub step_run_id: Option<String>,
    pub revision: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionLogPage {
    pub items: Vec<ExecutionLogEntry>,
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionReadQuery {
    #[serde(default)]
    pub after: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
}
const fn default_limit() -> i64 {
    50
}
impl ExecutionReadQuery {
    pub fn valid(&self) -> bool {
        self.after >= 0 && (1..=100).contains(&self.limit)
    }
}
