//! Structured advisory review; a model cannot accept a Goal.
use crate::{
    Database,
    broker::BrokerError,
    candidate::{self, CandidateManifest, ManifestAuthority},
    catalog,
};
use atm_application::{
    catalog::valid_relative,
    definitions::text_hash,
    goals::{GoalEnvelope, prefix_contains},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use std::collections::BTreeSet;

type Result<T> = std::result::Result<T, BrokerError>;

pub(crate) const PROMPT: &str = r#"Review the candidate against EVERY required criterion. Return only JSON: {"assessments":[{"criterionId":"approved-id","rationale":"matches_criterion","references":[{"repositoryId":"approved-id","path":"relative/file","sha256":"64 lowercase hex from atm_read"}]}]}. Use rationale matches_criterion only if supported by concrete references; otherwise use missing_behavior, incorrect_behavior, missing_test, insufficient_evidence, regression, security_issue or scope_issue. Every rationale other than matches_criterion is a blocking finding. Include each required criterion exactly once and at least one actual scoped file reference per assessment. Do not quote file contents, secrets, or private paths. This is advisory; operator acceptance is separate."#;

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Rationale {
    MatchesCriterion,
    MissingBehavior,
    IncorrectBehavior,
    MissingTest,
    InsufficientEvidence,
    Regression,
    SecurityIssue,
    ScopeIssue,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reference {
    repository_id: String,
    path: String,
    sha256: String,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Assessment {
    criterion_id: String,
    rationale: Rationale,
    references: Vec<Reference>,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Review {
    assessments: Vec<Assessment>,
}

fn validate(
    text: &str,
    goal: &atm_application::goals::Goal,
    candidate: &CandidateManifest,
) -> Result<(Review, bool)> {
    if text.len() > 128 * 1024 {
        return Err(BrokerError::LimitExceeded);
    }
    let mut review: Review = serde_json::from_str(text)?;
    if review.assessments.is_empty() || review.assessments.len() > goal.acceptance_criteria.len() {
        return Err(BrokerError::ScopeDenied);
    }
    let mut seen = BTreeSet::new();
    let mut clear = true;
    for entry in &mut review.assessments {
        if !goal
            .acceptance_criteria
            .iter()
            .any(|c| c.id == entry.criterion_id)
            || !seen.insert(entry.criterion_id.clone())
            || entry.references.is_empty()
            || entry.references.len() > 32
        {
            return Err(BrokerError::ScopeDenied);
        }
        let mut refs = BTreeSet::new();
        for r in &entry.references {
            if !valid_relative(&r.path)
                || r.sha256.len() != 64
                || !r
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || !refs.insert((r.repository_id.clone(), r.path.clone()))
                || !goal.scope.iter().any(|s| {
                    s.repository_id == r.repository_id
                        && s.allowed_prefixes
                            .iter()
                            .any(|p| prefix_contains(p, &r.path))
                })
                || !candidate.has_file(&r.repository_id, &r.path, &r.sha256)
            {
                return Err(BrokerError::ScopeDenied);
            }
        }
        entry
            .references
            .sort_by(|a, b| (&a.repository_id, &a.path).cmp(&(&b.repository_id, &b.path)));
        clear &= entry.rationale == Rationale::MatchesCriterion;
    }
    if goal
        .acceptance_criteria
        .iter()
        .any(|c| c.required && !seen.contains(&c.id))
    {
        return Err(BrokerError::ScopeDenied);
    }
    review
        .assessments
        .sort_by(|a, b| a.criterion_id.cmp(&b.criterion_id));
    Ok((review, clear))
}

pub(crate) fn verified_review_criteria(
    bytes: &[u8],
    goal: &GoalEnvelope,
    candidate: &CandidateManifest,
) -> Result<Vec<String>> {
    let text = std::str::from_utf8(bytes).map_err(|_| BrokerError::Conflict)?;
    let (review, clear) = validate(text, &goal.goal, candidate)?;
    if !clear {
        return Err(BrokerError::Conflict);
    }
    Ok(review
        .assessments
        .into_iter()
        .filter(|a| {
            goal.goal.acceptance_criteria.iter().any(|c| {
                c.id == a.criterion_id
                    && c.method == atm_application::goals::CriterionMethod::Review
            })
        })
        .map(|a| a.criterion_id)
        .collect())
}

impl Database {
    /// Called only after actual stopped proof and bridge drain from the trusted supervisor.
    pub(crate) async fn record_reviewer_evidence(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
        session: &str,
        before: &CandidateManifest,
        text: &str,
    ) -> Result<bool> {
        let mode = ManifestAuthority::Reviewer {
            session,
            after_stop: true,
        };
        let (current, gate) = self
            .collect_with_authority(execution, claim, step, mode)
            .await?;
        if current.workspace_digest != before.workspace_digest {
            return Err(BrokerError::Conflict);
        }
        let mut tx = self.pool().begin().await?;
        let auth = candidate::manifest_authority(&mut tx, execution, claim, step, mode).await?;
        tx.commit().await?;
        let (review, clear) = validate(text, &auth.envelope.goal, &current)?;
        let artifact = catalog::id();
        let evidence = catalog::id();
        let name = format!("{artifact}.json");
        let payload = serde_json::to_vec(&review)?;
        let sha = text_hash(&payload);
        let len = payload.len();
        let db = self.clone();
        let eid = execution.to_owned();
        let filename = name.clone();
        let _gate = tokio::task::spawn_blocking(move || {
            candidate::write_artifact(&db, &eid, &filename, &payload)?;
            Ok::<_, BrokerError>(gate)
        })
        .await
        .map_err(|_| BrokerError::Unavailable)??;
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let fresh = candidate::manifest_authority(&mut tx, execution, claim, step, mode).await?;
        if fresh.goal_hash != auth.goal_hash {
            return Err(BrokerError::Conflict);
        }
        let goal_id: String =
            sqlx::query("SELECT goal_id FROM executions WHERE id=? AND claim_token=?")
                .bind(execution)
                .bind(claim)
                .fetch_one(&mut *tx)
                .await?
                .try_get("goal_id")?;
        let now = catalog::now();
        sqlx::query("INSERT INTO artifacts(id,execution_id,relative_path,sha256,byte_size,media_type,created_at) VALUES(?,?,?,?,?,'application/json',?)")
            .bind(&artifact).bind(execution).bind(format!("{execution}/{name}")).bind(&sha).bind(len as i64).bind(&now).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO evidence(id,execution_id,step_run_id,goal_id,goal_hash,workspace_digest,artifact_id,type,result,source,metadata_json,created_at) VALUES(?,?,?,?,?,?,?,'review',?,'structured_reviewer',?,?)")
            .bind(&evidence).bind(execution).bind(step).bind(&goal_id).bind(&auth.goal_hash).bind(&current.workspace_digest).bind(&artifact)
            .bind(if clear{"pass"}else{"fail"}).bind(json!({"advisory":true,"assessmentCount":review.assessments.len(),"blockingFindings":review.assessments.iter().filter(|a|a.rationale!=Rationale::MatchesCriterion).collect::<Vec<_>>()}).to_string()).bind(&now).execute(&mut *tx).await?;
        for a in &review.assessments {
            if auth.envelope.goal.acceptance_criteria.iter().any(|c| {
                c.id == a.criterion_id
                    && c.method == atm_application::goals::CriterionMethod::Review
            }) {
                sqlx::query("INSERT INTO criterion_evidence(goal_id,criterion_id,evidence_id) VALUES(?,?,?)").bind(&goal_id).bind(&a.criterion_id).bind(&evidence).execute(&mut *tx).await?;
            }
        }
        tx.commit().await?;
        Ok(clear)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atm_application::goals::{Criterion, CriterionMethod, Goal, GoalScope};
    #[test]
    fn strict_review_rejects_unknown_fields_wrong_hash_outside_scope_missing_and_duplicate_criteria()
     {
        let goal = Goal {
            objective: "fixture".into(),
            scope: vec![GoalScope {
                repository_id: "repo".into(),
                allowed_prefixes: vec!["src".into()],
            }],
            acceptance_criteria: vec![Criterion {
                id: "review".into(),
                description: "fixture".into(),
                expected: "fixture".into(),
                method: CriterionMethod::Review,
                required: true,
                check_ids: vec![],
            }],
            constraints: vec![],
            assumptions: vec![],
            questions: vec![],
        };
        let manifest = crate::candidate::reviewer_test_manifest();
        let good = json!({"assessments":[{"criterionId":"review","rationale":"matches_criterion","references":[{"repositoryId":"repo","path":"src/file","sha256":text_hash(b"original")}]}]});
        assert!(validate(&good.to_string(), &goal, &manifest).unwrap().1);
        let mut blocking = good.clone();
        blocking["assessments"][0]["rationale"] = json!("missing_test");
        assert!(!validate(&blocking.to_string(), &goal, &manifest).unwrap().1);
        for (field, value) in [
            ("sha256", json!("a".repeat(64))),
            ("path", json!("src2/file")),
            ("path", json!("../file")),
            ("repositoryId", json!("unknown")),
        ] {
            let mut bad = good.clone();
            bad["assessments"][0]["references"][0][field] = value;
            assert!(validate(&bad.to_string(), &goal, &manifest).is_err());
        }
        let mut bad = good.clone();
        bad["assessments"][0]["detail"] = json!("unbounded arbitrary text");
        assert!(validate(&bad.to_string(), &goal, &manifest).is_err());
        let mut bad = good.clone();
        bad["assessments"]
            .as_array_mut()
            .unwrap()
            .push(good["assessments"][0].clone());
        assert!(validate(&bad.to_string(), &goal, &manifest).is_err());
        assert!(validate(r#"{"assessments":[]}"#, &goal, &manifest).is_err());
    }
}
