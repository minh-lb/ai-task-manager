//! Canonical Goal material; operator approval binds exactly these typed fields.
use crate::{
    catalog::{CheckSpec, valid_relative},
    definitions::{OnFail, RetryPolicy, StepKind, canonical_hash},
    settings::ProviderKind,
    tasks::ExecutionSelection,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalScope {
    pub repository_id: String,
    pub allowed_prefixes: Vec<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CriterionMethod {
    Command,
    Diff,
    Review,
    Manual,
}
impl CriterionMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Diff => "diff",
            Self::Review => "review",
            Self::Manual => "manual",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Criterion {
    pub id: String,
    pub description: String,
    pub expected: String,
    pub method: CriterionMethod,
    pub required: bool,
    #[serde(default)]
    pub check_ids: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Goal {
    pub objective: String,
    pub scope: Vec<GoalScope>,
    pub acceptance_criteria: Vec<Criterion>,
    pub constraints: Vec<String>,
    pub assumptions: Vec<String>,
    pub questions: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialRepository {
    pub repository_id: String,
    pub canonical_path: String,
    pub common_dir_key: String,
    pub source_branch: String,
    pub base_commit: String,
    pub checks: Vec<CheckSpec>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialAgent {
    pub agent_version_id: String,
    pub version: i64,
    pub content_hash: String,
    pub provider_id: String,
    pub model: String,
    pub system_prompt: String,
    pub skill_version_ids: Vec<String>,
    pub tool_policy_id: String,
    pub timeout_seconds: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialStep {
    pub id: String,
    pub kind: StepKind,
    pub agent_version_id: Option<String>,
    pub check_ids: Vec<String>,
    pub depends_on: Vec<String>,
    pub required: bool,
    pub timeout_seconds: i64,
    pub on_fail: OnFail,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialExecution {
    pub selection: ExecutionSelection,
    pub selected_version: i64,
    pub selected_content_hash: String,
    pub steps: Vec<MaterialStep>,
    pub agents: Vec<MaterialAgent>,
    pub retry_policy: RetryPolicy,
    pub manual_acceptance: bool,
    pub repair_agent_version_id: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialProvider {
    pub provider_id: String,
    pub kind: ProviderKind,
    pub endpoint: String,
    pub model: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialHashRef {
    pub id: String,
    pub hash: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialPolicies {
    pub providers: Vec<MaterialProvider>,
    pub tool_policies: Vec<MaterialHashRef>,
    pub skills: Vec<MaterialHashRef>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialContext {
    pub task_id: String,
    pub instructions: String,
    pub repositories: Vec<MaterialRepository>,
    pub execution: MaterialExecution,
    pub policies: MaterialPolicies,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalEnvelope {
    pub schema_version: u32,
    pub task_id: String,
    pub instructions: String,
    pub goal: Goal,
    pub repositories: Vec<MaterialRepository>,
    pub execution: MaterialExecution,
    pub policies: MaterialPolicies,
}
fn text(value: &mut String, max: usize) -> bool {
    *value = value.trim().to_owned();
    !value.is_empty() && value.len() <= max && !value.contains('\0')
}
fn text_list(values: &mut [String]) -> bool {
    values.len() <= 100 && values.iter_mut().all(|v| text(v, 8192))
}
/// Component-aware containment: "src" does not grant "src2".
pub fn prefix_contains(prefix: &str, path: &str) -> bool {
    prefix == "."
        || path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|tail| tail.starts_with('/'))
}
/// Conservative alias projection: canonical/compatibility Unicode normalization and case folding.
pub fn portable_alias(path: &str) -> String {
    path.nfkc()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .nfkc()
        .collect()
}
impl Goal {
    pub fn normalize(&mut self, repos: &[MaterialRepository]) -> bool {
        if !text(&mut self.objective, 32 * 1024)
            || !text_list(&mut self.constraints)
            || !text_list(&mut self.assumptions)
            || !text_list(&mut self.questions)
            || self.scope.len() != repos.len()
            || !(1..=100).contains(&self.acceptance_criteria.len())
            || !self.acceptance_criteria.iter().any(|c| c.required)
        {
            return false;
        }
        let expected: HashSet<&str> = repos.iter().map(|r| r.repository_id.as_str()).collect();
        let mut selected = HashSet::new();
        let mut scopes = HashMap::new();
        for s in &mut self.scope {
            if !expected.contains(s.repository_id.as_str())
                || !selected.insert(s.repository_id.clone())
                || !(1..=100).contains(&s.allowed_prefixes.len())
                || s.allowed_prefixes.iter().any(|p| !valid_relative(p))
            {
                return false;
            }
            s.allowed_prefixes.sort();
            // Fail closed for overlapping scopes and case aliases, even on case-sensitive hosts.
            for (i, p) in s.allowed_prefixes.iter().enumerate() {
                let p = portable_alias(p);
                if s.allowed_prefixes.iter().skip(i + 1).any(|q| {
                    let q = portable_alias(q);
                    prefix_contains(&p, &q) || prefix_contains(&q, &p)
                }) {
                    return false;
                }
            }
            scopes.insert(s.repository_id.clone(), s.allowed_prefixes.clone());
        }
        self.scope
            .sort_by(|a, b| a.repository_id.cmp(&b.repository_id));
        let mut known = HashSet::new();
        for r in repos {
            let Some(prefixes) = scopes.get(&r.repository_id) else {
                return false;
            };
            for check in &r.checks {
                if !known.insert(check.id.clone()) || check.repository_id != r.repository_id {
                    return false;
                }
                if check.required
                    && !prefixes
                        .iter()
                        .any(|p| prefix_contains(p, &check.cwd_relative))
                {
                    return false;
                }
            }
        }
        let mut ids = HashSet::new();
        for c in &mut self.acceptance_criteria {
            if c.id.is_empty()
                || c.id.len() > 128
                || !c
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                || !ids.insert(c.id.clone())
                || !text(&mut c.description, 8192)
                || !text(&mut c.expected, 8192)
                || c.check_ids.len() > 100
                || c.check_ids.iter().collect::<HashSet<_>>().len() != c.check_ids.len()
            {
                return false;
            }
            if c.method == CriterionMethod::Command {
                if c.check_ids.is_empty() || c.check_ids.iter().any(|id| !known.contains(id)) {
                    return false;
                }
                for r in repos {
                    if r.checks.iter().any(|check| {
                        c.check_ids.contains(&check.id)
                            && !scopes[&r.repository_id]
                                .iter()
                                .any(|p| prefix_contains(p, &check.cwd_relative))
                    }) {
                        return false;
                    }
                }
            } else if !c.check_ids.is_empty() {
                return false;
            }
            c.check_ids.sort();
        }
        self.acceptance_criteria.sort_by(|a, b| a.id.cmp(&b.id));
        serde_json::to_vec(self).is_ok_and(|v| v.len() <= 128 * 1024)
    }
}
impl MaterialContext {
    pub fn envelope(self, mut goal: Goal) -> Option<GoalEnvelope> {
        if !goal.normalize(&self.repositories) {
            return None;
        }
        // Every workflow check must also execute inside the approved repo prefixes.
        for step in &self.execution.steps {
            for id in &step.check_ids {
                let permitted = self.repositories.iter().any(|r| {
                    r.checks.iter().any(|c| {
                        &c.id == id
                            && goal.scope.iter().any(|s| {
                                s.repository_id == r.repository_id
                                    && s.allowed_prefixes
                                        .iter()
                                        .any(|p| prefix_contains(p, &c.cwd_relative))
                            })
                    })
                });
                if !permitted {
                    return None;
                }
            }
        }
        Some(GoalEnvelope {
            schema_version: 1,
            task_id: self.task_id,
            instructions: self.instructions,
            goal,
            repositories: self.repositories,
            execution: self.execution,
            policies: self.policies,
        })
    }
}
impl GoalEnvelope {
    pub fn hash(&self) -> Result<String, serde_json::Error> {
        canonical_hash(self)
    }
    pub fn context(&self) -> MaterialContext {
        MaterialContext {
            task_id: self.task_id.clone(),
            instructions: self.instructions.clone(),
            repositories: self.repositories.clone(),
            execution: self.execution.clone(),
            policies: self.policies.clone(),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GoalSource {
    Manual,
    DevelopmentFixture,
    Pi,
}
impl GoalSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::DevelopmentFixture => "development_fixture",
            Self::Pi => "pi",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoalVersion {
    pub id: String,
    pub version: i64,
    pub hash: String,
    pub envelope: GoalEnvelope,
    pub source: GoalSource,
    pub current: bool,
    pub approved: bool,
    pub approved_at: Option<String>,
    pub created_at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerateGoal {
    pub revision: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditGoal {
    pub revision: i64,
    pub base_version: i64,
    pub goal: Goal,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviseGoal {
    pub revision: i64,
    pub base_version: i64,
    pub feedback: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum GoalRevision {
    Edit(EditGoal),
    Feedback(ReviseGoal),
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApproveGoal {
    pub revision: i64,
    pub version: i64,
    pub hash: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoalJob {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub task_id: String,
    pub base_revision: Option<i64>,
    pub result: Option<crate::tasks::GoalSummary>,
    pub error: Option<String>,
}
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalHistoryQuery {
    pub before: Option<i64>,
    pub limit: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoalHistory {
    pub items: Vec<GoalVersion>,
    pub next_cursor: Option<i64>,
    pub event_cursor: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn repo() -> MaterialRepository {
        MaterialRepository {
            repository_id: "repo".into(),
            canonical_path: "/fixture".into(),
            common_dir_key: "1:2".into(),
            source_branch: "main".into(),
            base_commit: "0123".into(),
            checks: vec![],
        }
    }
    fn goal(prefixes: Vec<&str>) -> Goal {
        Goal {
            objective: "Fix".into(),
            scope: vec![GoalScope {
                repository_id: "repo".into(),
                allowed_prefixes: prefixes.into_iter().map(str::to_owned).collect(),
            }],
            acceptance_criteria: vec![Criterion {
                id: "manual".into(),
                description: "Review".into(),
                expected: "Approved".into(),
                method: CriterionMethod::Manual,
                required: true,
                check_ids: vec![],
            }],
            constraints: vec![],
            assumptions: vec![],
            questions: vec![],
        }
    }
    #[test]
    fn scope_components_aliases_and_required_criteria() {
        for invalid in [
            vec![".", "src"],
            vec!["src", "SRC"],
            vec!["é", "e\u{301}"],
            vec!["Straße", "STRASSE"],
            vec!["src", "src/lib"],
            vec!["../a"],
            vec!["/etc"],
            vec![".git/config"],
            vec![],
        ] {
            assert!(!goal(invalid).normalize(&[repo()]));
        }
        assert!(goal(vec!["src", "src2"]).normalize(&[repo()]));
        assert!(goal(vec!["."]).normalize(&[repo()]));
        assert!(!prefix_contains("src", "src2/file"));
        assert!(prefix_contains("src", "src/file"));
        let mut g = goal(vec!["."]);
        g.acceptance_criteria[0].required = false;
        assert!(!g.normalize(&[repo()]));
    }
}
