//! Non-secret operator configuration. Real provider execution remains gated.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub const SETTINGS_ID: &str = "00000000-0000-4000-8000-000000000001";
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Locale {
    Vi,
    En,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    Dark,
    Light,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeneralSettings {
    pub concurrency: i64,
    pub read_only_concurrency: i64,
    pub generation_timeout_seconds: i64,
    pub step_timeout_seconds: i64,
    pub run_timeout_seconds: i64,
    pub cancel_grace_seconds: i64,
    pub max_transient_retries: i64,
    pub max_fix_rounds: i64,
    pub retention_days: i64,
    pub locale: Locale,
    pub theme: Theme,
}
impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            concurrency: 3,
            read_only_concurrency: 2,
            generation_timeout_seconds: 120,
            step_timeout_seconds: 600,
            run_timeout_seconds: 7200,
            cancel_grace_seconds: 10,
            max_transient_retries: 3,
            max_fix_rounds: 5,
            retention_days: 30,
            locale: Locale::Vi,
            theme: Theme::Dark,
        }
    }
}
impl GeneralSettings {
    pub fn valid(&self) -> bool {
        (1..=10).contains(&self.concurrency)
            && self.read_only_concurrency == 2
            && (1..=7200).contains(&self.run_timeout_seconds)
            && [
                self.generation_timeout_seconds,
                self.step_timeout_seconds,
                self.cancel_grace_seconds,
            ]
            .into_iter()
            .all(|v| (1..=self.run_timeout_seconds).contains(&v))
            && (0..=3).contains(&self.max_transient_retries)
            && (0..=5).contains(&self.max_fix_rounds)
            && (1..=365).contains(&self.retention_days)
    }
}
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GeneralResponse {
    pub id: String,
    pub settings: GeneralSettings,
    pub revision: i64,
    pub updated_at: String,
    pub event_cursor: i64,
    pub runtime: String,
    pub execution_available: bool,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchGeneral {
    pub revision: i64,
    pub settings: GeneralSettings,
}

/// Only pinned built-in API-key providers; custom endpoints, headers and OAuth are out of scope until verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Openai,
    Anthropic,
    Google,
}
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCapability {
    pub kind: ProviderKind,
    pub endpoint: &'static str,
    pub models: &'static [&'static str],
    pub execution_available: bool,
}
impl ProviderKind {
    pub fn capability(self) -> ProviderCapability {
        let (endpoint, models) = match self {
            Self::Openai => ("https://api.openai.com/v1", OPENAI),
            Self::Anthropic => ("https://api.anthropic.com", ANTHROPIC),
            Self::Google => ("https://generativelanguage.googleapis.com/v1beta", GOOGLE),
        };
        ProviderCapability {
            kind: self,
            endpoint,
            models,
            execution_available: false,
        }
    }
}
// Curated general chat-model IDs from the pinned Pi 1.12.0 bundled catalog;
// CI compares each entry and endpoint against the exact installed package.
const OPENAI: &[&str] = &[
    "gpt-4.1",
    "gpt-4.1-mini",
    "gpt-4o",
    "gpt-4o-mini",
    "gpt-5.1",
    "gpt-5.2",
    "gpt-5.2-pro",
    "gpt-5.3-codex",
    "gpt-5.4",
    "gpt-5.4-mini",
    "gpt-5.4-nano",
    "gpt-5.4-pro",
    "gpt-5.5",
    "gpt-5.5-pro",
    "gpt-5.6-luna",
    "gpt-5.6-sol",
    "gpt-5.6-terra",
    "gpt-6-astra",
    "gpt-6-luna",
    "gpt-6-sol",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6.3-astra",
];
const ANTHROPIC: &[&str] = &[
    "claude-haiku-4-5",
    "claude-haiku-5-5",
    "claude-opus-4-5",
    "claude-opus-4-6",
    "claude-opus-4-7",
    "claude-opus-4-8",
    "claude-opus-5",
    "claude-opus-5-5",
    "claude-opus-5-6",
    "claude-sonnet-4-6",
    "claude-sonnet-5",
    "claude-sonnet-5-5",
    "claude-sonnet-5-6",
];
const GOOGLE: &[&str] = &[
    "gemini-2.5-flash",
    "gemini-2.5-flash-lite",
    "gemini-2.5-pro",
    "gemini-3-flash-preview",
    "gemini-3.1-flash-lite",
    "gemini-3.1-pro-preview",
    "gemini-3.5-flash",
    "gemini-3.5-flash-lite",
    "gemini-3.6-flash",
    "gemini-3.7-flash",
    "gemini-3.8-flash",
    "gemini-4-argon",
    "gemini-4-carbon",
    "gemini-4-hydrogen",
    "gemini-4-neon",
    "gemini-helium",
];
pub fn capabilities() -> Vec<ProviderCapability> {
    [
        ProviderKind::Openai,
        ProviderKind::Anthropic,
        ProviderKind::Google,
    ]
    .into_iter()
    .map(ProviderKind::capability)
    .collect()
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub endpoint: String,
    pub model: String,
}
impl ProviderConfig {
    pub fn valid(&self) -> bool {
        let c = self.kind.capability();
        self.endpoint == c.endpoint && c.models.contains(&self.model.as_str())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderInput {
    pub name: String,
    pub kind: ProviderKind,
    pub endpoint: String,
    pub model: String,
}
impl ProviderInput {
    pub fn config(&self) -> ProviderConfig {
        ProviderConfig {
            kind: self.kind,
            endpoint: self.endpoint.clone(),
            model: self.model.clone(),
        }
    }
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchProvider {
    pub name: String,
    pub kind: ProviderKind,
    pub endpoint: String,
    pub model: String,
    pub revision: i64,
}
impl PatchProvider {
    pub fn config(&self) -> ProviderConfig {
        ProviderConfig {
            kind: self.kind,
            endpoint: self.endpoint.clone(),
            model: self.model.clone(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub endpoint: String,
    pub model: String,
    pub configured: bool,
    pub execution_available: bool,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
}
/// Intentionally no Debug/Serialize implementation; this DTO is accepted only by credential write.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialInput {
    pub revision: i64,
    #[schema(write_only)]
    pub credential: String,
}
pub fn valid_credential(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 4096
        && s.bytes().all(|b| b.is_ascii_graphic())
        && !s.starts_with('!')
        && !s.starts_with('$')
}
impl Drop for CredentialInput {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.credential.zeroize();
    }
}
