use atm_domain::Id;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Outbox event to persist in the same transaction as its business mutation.
pub struct NewEvent {
    pub event_type: String,
    pub entity_id: Id,
    pub task_id: Option<Id>,
    pub execution_id: Option<Id>,
    pub step_run_id: Option<Id>,
    pub revision: Option<i64>,
    pub payload: Value,
}
impl NewEvent {
    pub fn new(event_type: &str, entity_id: Id, payload: Value) -> Self {
        Self {
            event_type: event_type.into(),
            entity_id,
            task_id: None,
            execution_id: None,
            step_run_id: None,
            revision: None,
            payload,
        }
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub seq: i64,
    pub event_id: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub entity_id: String,
    pub task_id: Option<String>,
    pub execution_id: Option<String>,
    pub step_run_id: Option<String>,
    pub revision: Option<i64>,
    pub payload: Value,
    pub time: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPage {
    pub items: Vec<Event>,
    pub next_cursor: i64,
    pub oldest_cursor: i64,
    pub latest_cursor: i64,
}

#[derive(Clone, Copy)]
pub enum AuditActor {
    Operator,
    System,
}
impl AuditActor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::System => "system",
        }
    }
}
pub struct NewAudit {
    pub actor: AuditActor,
    pub event_type: String,
    pub entity_id: Id,
    pub correlation_id: Id,
    pub payload: Value,
}

pub mod catalog;

pub mod settings;

pub mod definitions;

pub mod tasks;

pub mod goals;

pub mod chat;

pub mod execution_read;
