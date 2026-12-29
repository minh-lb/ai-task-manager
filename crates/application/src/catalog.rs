//! Catalog use-case contracts and pure validation. Filesystem and persistence stay in infrastructure.
use atm_domain::Id;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub repository_count: i64,
    pub task_count: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub canonical_path: String,
    pub common_dir_key: String,
    pub default_branch: String,
    pub checks: Vec<CheckSpec>,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub access_status: AccessStatus,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccessStatus {
    Available,
    Unavailable,
    IdentityChanged,
    Archived,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckSpec {
    pub id: String,
    pub repository_id: String,
    pub argv: Vec<String>,
    pub cwd_relative: String,
    pub timeout_seconds: i64,
    pub expected_exit_code: i32,
    pub required: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckInput {
    pub id: Option<String>,
    pub argv: Vec<String>,
    pub cwd_relative: String,
    pub timeout_seconds: i64,
    pub expected_exit_code: i32,
    pub required: bool,
}
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateProject {
    pub name: String,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchProject {
    pub name: String,
    pub revision: i64,
}
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryInput {
    pub name: String,
    pub path: String,
    pub default_branch: String,
    pub checks: Vec<CheckInput>,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchRepository {
    pub name: String,
    pub path: String,
    pub default_branch: String,
    pub checks: Vec<CheckInput>,
    pub revision: i64,
}
impl PatchRepository {
    pub fn into_input(self) -> RepositoryInput {
        RepositoryInput {
            name: self.name,
            path: self.path,
            default_branch: self.default_branch,
            checks: self.checks,
        }
    }
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchiveRequest {
    pub revision: i64,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogQuery {
    pub cursor: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub include_archived: bool,
    pub q: Option<String>,
}
fn default_limit() -> i64 {
    50
}
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
    pub event_cursor: i64,
}
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogDetail<T> {
    #[serde(flatten)]
    pub item: T,
    pub event_cursor: i64,
}
pub fn valid_name(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty() && s.chars().count() <= 200 && !s.chars().any(char::is_control))
        .then(|| s.to_owned())
}
/// "." or normal relative POSIX components only. Actual filesystem scope is rechecked by the broker.
pub fn valid_relative(s: &str) -> bool {
    s == "."
        || (!s.is_empty()
            && s.len() <= 4096
            && !s.contains('\\')
            && !s.chars().any(char::is_control)
            && s.split('/')
                .all(|p| !matches!(p, "" | "." | "..") && !p.eq_ignore_ascii_case(".git")))
}
pub fn validate_checks(
    inputs: Vec<CheckInput>,
    repo: &str,
    known: &[CheckSpec],
) -> Option<Vec<CheckSpec>> {
    if inputs.len() > 100 {
        return None;
    }
    let mut ids = HashSet::new();
    let mut checks = Vec::with_capacity(inputs.len());
    for input in inputs {
        let id = match input.id {
            Some(id) if known.iter().any(|c| c.id == id) => id,
            Some(_) => return None,
            None => Id::new().to_string(),
        };
        if !ids.insert(id.clone())
            || input.argv.is_empty()
            || input.argv.len() > 64
            || input
                .argv
                .iter()
                .any(|a| a.trim().is_empty() || a.len() > 4096 || a.contains('\0'))
            || !valid_relative(&input.cwd_relative)
            || !(1..=7200).contains(&input.timeout_seconds)
            || input.expected_exit_code != 0
        {
            return None;
        }
        checks.push(CheckSpec {
            id,
            repository_id: repo.to_owned(),
            argv: input.argv,
            cwd_relative: input.cwd_relative,
            timeout_seconds: input.timeout_seconds,
            expected_exit_code: 0,
            required: input.required,
        });
    }
    // Bound stored configurations, not just transport size.
    (serde_json::to_vec(&checks).ok()?.len() <= 64 * 1024).then_some(checks)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relative_components() {
        for bad in [
            "",
            "/",
            "/tmp",
            "a//b",
            "../a",
            "a/../b",
            "a/.",
            ".git",
            "a/.GIT/config",
            "a\\b",
        ] {
            assert!(!valid_relative(bad), "{bad}");
        }
        for good in [".", "src", "a/b"] {
            assert!(valid_relative(good));
        }
    }
}
