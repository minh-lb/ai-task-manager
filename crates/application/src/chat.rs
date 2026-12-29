use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatSessionCreate {
    pub project_id: String,
    pub repository_ids: Vec<String>,
    pub agent_version_id: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatSession {
    pub id: String,
    pub project_id: String,
    pub repository_ids: Vec<String>,
    pub agent_version_id: String,
    pub created_at: String,
    pub updated_at: String,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatSessionQuery {
    pub project_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatSend {
    pub text: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub session_id: String,
    pub sequence: i64,
    pub role: String,
    pub status: String,
    pub content: String,
    pub created_at: String,
    pub job_id: Option<String>,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatMessageQuery {
    pub before: Option<i64>,
    pub limit: Option<i64>,
}
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessagePage {
    pub items: Vec<ChatMessage>,
    pub next_before: Option<i64>,
    pub event_cursor: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatJob {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub chat_session_id: String,
    pub result: Option<ChatMessage>,
    pub error: Option<String>,
    pub cancel_requested: bool,
}
#[derive(Debug, Serialize, ToSchema)]
#[serde(untagged)]
pub enum JobDetail {
    Goal(crate::goals::GoalJob),
    Chat(ChatJob),
}
