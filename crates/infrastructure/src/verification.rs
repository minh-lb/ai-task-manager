//! Deterministic final candidate checks. No model can authorize this gate.
use crate::{
    Database,
    broker::BrokerError,
    candidate::{self, CandidateManifest},
    catalog,
    docker_check::CheckResult,
};
use atm_application::{
    catalog::CheckSpec,
    definitions::{canonical_hash, text_hash},
    goals::{CriterionMethod, GoalEnvelope},
};
use serde_json::{Value, json};
use sqlx::Row;
use std::{io::Read, time::Duration};
use tokio::time::Instant;

type Result<T> = std::result::Result<T, BrokerError>;

pub(crate) fn required_checks(envelope: &GoalEnvelope) -> Vec<CheckSpec> {
    let mut checks: Vec<_> = envelope
        .repositories
        .iter()
        .flat_map(|r| &r.checks)
        .filter(|c| {
            c.required
                || envelope.goal.acceptance_criteria.iter().any(|criterion| {
                    criterion.required
                        && criterion.method == CriterionMethod::Command
                        && criterion.check_ids.contains(&c.id)
                })
        })
        .cloned()
        .collect();
    checks.sort_by(|a, b| a.id.cmp(&b.id));
    checks
}

// Only manager-derived components, owner-only directory FDs and regular single-link files.
pub(crate) fn read_private(
    db: &Database,
    components: &[&str],
    name: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    use rustix::fs::{self, FileType, Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut fd =
        fs::open(&db.data_root, flags, Mode::empty()).map_err(|_| BrokerError::ScopeDenied)?;
    let root = fs::fstat(&fd).map_err(|_| BrokerError::Unavailable)?;
    if format!("{}:{}", root.st_dev, root.st_ino) != db.data_root_key {
        return Err(BrokerError::Conflict);
    }
    for component in components {
        if component.is_empty()
            || *component == "."
            || *component == ".."
            || component.contains('/')
        {
            return Err(BrokerError::ScopeDenied);
        }
        let st = fs::fstat(&fd).map_err(|_| BrokerError::Unavailable)?;
        if st.st_uid != crate::effective_uid() || st.st_mode & 0o077 != 0 {
            return Err(BrokerError::ScopeDenied);
        }
        fd = fs::openat(&fd, *component, flags, Mode::empty())
            .map_err(|_| BrokerError::ScopeDenied)?;
    }
    let st = fs::fstat(&fd).map_err(|_| BrokerError::Unavailable)?;
    if st.st_uid != crate::effective_uid() || st.st_mode & 0o077 != 0 {
        return Err(BrokerError::ScopeDenied);
    }
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(BrokerError::ScopeDenied);
    }
    let fd = fs::openat(
        &fd,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| BrokerError::ScopeDenied)?;
    let before = fs::fstat(&fd).map_err(|_| BrokerError::Unavailable)?;
    if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile
        || before.st_uid != crate::effective_uid()
        || before.st_nlink != 1
        || before.st_mode & 0o077 != 0
        || before.st_size < 0
        || before.st_size as u64 > limit as u64
    {
        return Err(BrokerError::ScopeDenied);
    }
    let mut file = std::fs::File::from(fd);
    let mut bytes = Vec::new();
    file.by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BrokerError::Unavailable)?;
    let after = fs::fstat(&file).map_err(|_| BrokerError::Unavailable)?;
    if bytes.len() != before.st_size as usize
        || bytes.len() > limit
        || before.st_size != after.st_size
        || before.st_mtime != after.st_mtime
        || before.st_mtime_nsec != after.st_mtime_nsec
        || before.st_ctime != after.st_ctime
        || before.st_ctime_nsec != after.st_ctime_nsec
    {
        return Err(BrokerError::Conflict);
    }
    Ok(bytes)
}

impl Database {
    async fn record_verified_check(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
        spec: &CheckSpec,
        result: &CheckResult,
        candidate: &CandidateManifest,
    ) -> Result<bool> {
        if !crate::broker::valid_id(&result.job_id) {
            return Err(BrokerError::ScopeDenied);
        }
        let (current, gate) = self.collect_locked(execution, claim, step).await?;
        if current.workspace_digest != candidate.workspace_digest {
            return Err(BrokerError::Conflict);
        }
        let mut tx = self.pool().begin().await?;
        let auth = candidate::verifier_authority(&mut tx, execution, claim, step).await?;
        let snapshot = candidate.check_snapshot_digest(&auth.envelope)?;
        let row = sqlx::query(
            "SELECT goal_id FROM executions WHERE id=? AND claim_token=? AND workspace_digest=?",
        )
        .bind(execution)
        .bind(claim)
        .bind(&candidate.workspace_digest)
        .fetch_one(&mut *tx)
        .await?;
        let goal_id: String = row.try_get("goal_id")?;
        let job = sqlx::query("SELECT status,exit_code,error_code,stdout_hash,stderr_hash,stdout_bytes,stderr_bytes,truncated,snapshot_digest FROM sandbox_jobs WHERE id=? AND execution_id=? AND claim_token=? AND step_run_id=? AND check_id=? AND goal_hash=? AND stopped_confirmed=1")
            .bind(&result.job_id).bind(execution).bind(claim).bind(step).bind(&spec.id).bind(&auth.goal_hash)
            .fetch_optional(&mut *tx).await?.ok_or(BrokerError::Conflict)?;
        tx.commit().await?;
        let status: String = job.try_get("status")?;
        let exit: Option<i32> = job.try_get("exit_code")?;
        let error: Option<String> = job.try_get("error_code")?;
        let truncated: bool = job.try_get("truncated")?;
        let recorded_snapshot: Option<String> = job.try_get("snapshot_digest")?;
        let stdout: Option<String> = job.try_get("stdout_hash")?;
        let stderr: Option<String> = job.try_get("stderr_hash")?;
        if status != result.status
            || exit != result.exit_code
            || error != result.error_code
            || truncated != result.truncated
            || stdout != result.stdout_hash
            || stderr != result.stderr_hash
            || recorded_snapshot.as_deref() != Some(&snapshot)
            || !result.stopped_confirmed
        {
            return Err(BrokerError::Conflict);
        }
        let mut logs_valid = true;
        for (name, expected, size) in [
            (
                "stdout.bin",
                &stdout,
                job.try_get::<Option<i64>, _>("stdout_bytes")?,
            ),
            (
                "stderr.bin",
                &stderr,
                job.try_get::<Option<i64>, _>("stderr_bytes")?,
            ),
        ] {
            if let (Some(hash), Some(size)) = (expected, size) {
                let db = self.clone();
                let (eid, jid) = (execution.to_owned(), result.job_id.clone());
                let bytes = tokio::task::spawn_blocking(move || {
                    read_private(&db, &["sandboxes", &eid, &jid], name, 1024 * 1024)
                })
                .await
                .map_err(|_| BrokerError::Unavailable)??;
                if bytes.len() as i64 != size || text_hash(&bytes) != *hash {
                    return Err(BrokerError::Conflict);
                }
            } else {
                logs_valid = false;
            }
        }
        let passed = status == "FINISHED"
            && exit == Some(0)
            && error.is_none()
            && !truncated
            && logs_valid
            && result.passed;
        let outcome = if passed {
            "pass"
        } else if status == "FINISHED" && logs_valid && !truncated && exit.is_some() {
            "fail"
        } else {
            "blocked"
        };
        let metadata = json!({"checkId":spec.id,"repositoryId":spec.repository_id,"jobId":result.job_id,
            "argvHash":canonical_hash(&spec.argv)?,"cwd":spec.cwd_relative,"snapshotDigest":snapshot,
            "exitCode":exit,"status":status,"stdoutHash":stdout,"stderrHash":stderr,"truncated":truncated,
            "errorCode":error,"stoppedConfirmed":true});
        let artifact = catalog::id();
        let evidence = catalog::id();
        let name = format!("{artifact}.json");
        let payload = serde_json::to_vec(&metadata)?;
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
        let fresh = candidate::verifier_authority(&mut tx, execution, claim, step).await?;
        if fresh.goal_hash != auth.goal_hash {
            return Err(BrokerError::Conflict);
        }
        let now = catalog::now();
        sqlx::query("INSERT INTO artifacts(id,execution_id,relative_path,sha256,byte_size,media_type,created_at) VALUES(?,?,?,?,?,'application/json',?)")
            .bind(&artifact).bind(execution).bind(format!("{execution}/{name}")).bind(&sha).bind(len as i64).bind(&now).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO evidence(id,execution_id,step_run_id,goal_id,goal_hash,workspace_digest,artifact_id,type,result,source,metadata_json,created_at) VALUES(?,?,?,?,?,?,?,'command',?,'trusted_verifier',?,?)")
            .bind(&evidence).bind(execution).bind(step).bind(&goal_id).bind(&auth.goal_hash).bind(&candidate.workspace_digest).bind(&artifact).bind(outcome).bind(metadata.to_string()).bind(&now).execute(&mut *tx).await?;
        for criterion in auth
            .envelope
            .goal
            .acceptance_criteria
            .iter()
            .filter(|c| c.method == CriterionMethod::Command && c.check_ids.contains(&spec.id))
        {
            sqlx::query(
                "INSERT INTO criterion_evidence(goal_id,criterion_id,evidence_id) VALUES(?,?,?)",
            )
            .bind(&goal_id)
            .bind(&criterion.id)
            .bind(&evidence)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(passed)
    }

    pub(crate) async fn run_candidate_checks(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
        timeout: u64,
    ) -> Result<bool> {
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let initial = self
            .record_candidate_manifest(execution, claim, step)
            .await?;
        let candidate = self.collect_candidate(execution, claim, step).await?;
        if initial.workspace_digest != candidate.workspace_digest {
            return Err(BrokerError::Conflict);
        }
        let mut tx = self.pool().begin().await?;
        let auth = candidate::verifier_authority(&mut tx, execution, claim, step).await?;
        tx.commit().await?;
        for spec in required_checks(&auth.envelope) {
            let before = self.collect_candidate(execution, claim, step).await?;
            if before.workspace_digest != candidate.workspace_digest {
                return Err(BrokerError::Conflict);
            }
            let result = self
                .supervise_approved_check(execution, claim, step, &spec.id, deadline, None)
                .await?;
            if !self
                .record_verified_check(execution, claim, step, &spec, &result, &candidate)
                .await?
            {
                return Ok(false);
            }
        }
        let (current, _gate) = self.collect_locked(execution, claim, step).await?;
        if current.workspace_digest != candidate.workspace_digest {
            return Err(BrokerError::Conflict);
        }
        let digest = self
            .verified_candidate_digest(
                execution,
                claim,
                step,
                &candidate,
                candidate::ManifestAuthority::Verify,
            )
            .await?;
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let fresh = candidate::verifier_authority(&mut tx, execution, claim, step).await?;
        let n = sqlx::query("UPDATE executions SET candidate_digest=?,updated_at=? WHERE id=? AND claim_token=? AND status='VERIFYING' AND goal_hash=? AND workspace_digest=?")
            .bind(digest).bind(catalog::now()).bind(execution).bind(claim).bind(&fresh.goal_hash).bind(&candidate.workspace_digest).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(BrokerError::Conflict);
        }
        tx.commit().await?;
        Ok(true)
    }
    /// Re-read all trusted evidence under the caller's exclusive candidate gate.
    pub(crate) async fn verified_candidate_digest(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
        candidate: &CandidateManifest,
        mode: candidate::ManifestAuthority<'_>,
    ) -> Result<String> {
        let mut tx = self.pool().begin().await?;
        let auth = candidate::manifest_authority(&mut tx, execution, claim, step, mode).await?;
        let mut attempts = Vec::new();
        for s in
            auth.envelope.execution.steps.iter().filter(|s| {
                s.required && s.kind != atm_application::definitions::StepKind::VerifyGoal
            })
        {
            let r = sqlx::query("SELECT id,attempt,fix_round FROM step_runs WHERE execution_id=? AND step_id=? ORDER BY fix_round DESC,attempt DESC LIMIT 1")
                .bind(execution).bind(&s.id).fetch_one(&mut *tx).await?;
            attempts.push(json!({"stepId":s.id,"stepRunId":r.try_get::<String,_>("id")?,"attempt":r.try_get::<i64,_>("attempt")?,"fixRound":r.try_get::<i64,_>("fix_round")?}));
        }
        attempts.sort_by(|a, b| a["stepId"].as_str().cmp(&b["stepId"].as_str()));
        let mut review_steps = std::collections::BTreeSet::new();
        let mut rows = sqlx::query("SELECT e.id,e.step_run_id,e.type,e.result,e.source,e.metadata_json,e.artifact_id,a.sha256,a.byte_size,a.relative_path FROM evidence e JOIN artifacts a ON a.id=e.artifact_id AND a.execution_id=e.execution_id WHERE e.execution_id=? AND e.step_run_id=? AND e.goal_hash=? AND e.workspace_digest=? ORDER BY e.id")
            .bind(execution).bind(step).bind(&auth.goal_hash).bind(&candidate.workspace_digest).fetch_all(&mut *tx).await?;
        for s in auth.envelope.execution.steps.iter().filter(|s| {
            auth.envelope.execution.agents.iter().any(|a| {
                s.agent_version_id.as_deref() == Some(&a.agent_version_id)
                    && a.tool_policy_id == atm_application::definitions::REVIEWER_POLICY
            })
        }) {
            let r=sqlx::query("SELECT id,status,failure_reason FROM step_runs WHERE execution_id=? AND step_id=? ORDER BY fix_round DESC,attempt DESC LIMIT 1").bind(execution).bind(&s.id).fetch_optional(&mut *tx).await?.ok_or(BrokerError::Conflict)?;
            let sid: String = r.try_get("id")?;
            let status: String = r.try_get("status")?;
            let reason: Option<String> = r.try_get("failure_reason")?;
            if status == "PASSED" {
                // A passed review of older bytes can never justify this candidate.
                let review_rows=sqlx::query("SELECT e.id,e.step_run_id,e.type,e.result,e.source,e.metadata_json,e.artifact_id,a.sha256,a.byte_size,a.relative_path FROM evidence e JOIN artifacts a ON a.id=e.artifact_id AND a.execution_id=e.execution_id WHERE e.execution_id=? AND e.step_run_id=? AND e.goal_hash=? AND e.workspace_digest=? AND e.type='review' AND e.source='structured_reviewer'")
                    .bind(execution).bind(&sid).bind(&auth.goal_hash).bind(&candidate.workspace_digest).fetch_all(&mut *tx).await?;
                if review_rows.len() != 1 {
                    return Err(BrokerError::Conflict);
                }
                review_steps.insert(sid);
                rows.extend(review_rows);
            } else if s.required || reason.as_deref() == Some("REVIEW_MATERIAL_FINDINGS") {
                return Err(BrokerError::Conflict);
            }
        }
        let review_links=sqlx::query("SELECT c.criterion_id,c.evidence_id FROM criterion_evidence c JOIN evidence e ON e.id=c.evidence_id AND e.goal_id=c.goal_id WHERE e.execution_id=? AND e.goal_hash=? AND e.workspace_digest=? AND e.type IN ('review','command')")
            .bind(execution).bind(&auth.goal_hash).bind(&candidate.workspace_digest).fetch_all(&mut *tx).await?;
        let links: std::collections::BTreeSet<(String, String)> = review_links
            .into_iter()
            .map(|r| Ok((r.try_get("criterion_id")?, r.try_get("evidence_id")?)))
            .collect::<std::result::Result<_, sqlx::Error>>()?;
        tx.commit().await?;
        let mut evidence: Vec<Value> = Vec::new();
        let mut checked = std::collections::BTreeSet::new();
        let mut diff_count = 0;
        let mut reviewed = std::collections::BTreeSet::new();
        let mut review_criteria = std::collections::BTreeSet::new();

        for r in rows {
            let id: String = r.try_get("artifact_id")?;
            let hash: String = r.try_get("sha256")?;
            let size: i64 = r.try_get("byte_size")?;
            let name = format!("{id}.json");
            if !crate::broker::valid_id(&id)
                || r.try_get::<String, _>("relative_path")? != format!("{execution}/{name}")
            {
                return Err(BrokerError::Conflict);
            }
            let kind: String = r.try_get("type")?;
            let source: String = r.try_get("source")?;
            let metadata: Value = serde_json::from_str(&r.try_get::<String, _>("metadata_json")?)?;
            match (kind.as_str(), source.as_str()) {
                ("diff", "trusted_scope_verifier") => diff_count += 1,
                ("command", "trusted_verifier") => {
                    let check = metadata["checkId"].as_str().ok_or(BrokerError::Conflict)?;
                    if !required_checks(&auth.envelope)
                        .iter()
                        .any(|c| c.id == check)
                        || !checked.insert(check.to_owned())
                    {
                        return Err(BrokerError::Conflict);
                    }
                }
                ("review", "structured_reviewer") => {
                    let sid: String = r.try_get("step_run_id")?;
                    if !review_steps.contains(&sid)
                        || !reviewed.insert(sid)
                        || metadata["advisory"] != true
                    {
                        return Err(BrokerError::Conflict);
                    }
                }
                _ => return Err(BrokerError::Conflict),
            }
            // Files are bounded and private; do not persist or expose their bytes.
            let db = self.clone();
            let eid = execution.to_owned();
            let bytes = tokio::task::spawn_blocking(move || {
                read_private(&db, &["artifacts", &eid], &name, 64 * 1024 * 1024)
            })
            .await
            .map_err(|_| BrokerError::Unavailable)??;
            if bytes.len() as i64 != size
                || text_hash(&bytes) != hash
                || r.try_get::<String, _>("result")? != "pass"
            {
                return Err(BrokerError::Conflict);
            }
            let evidence_id: String = r.try_get("id")?;
            if kind == "command" {
                let check = metadata["checkId"].as_str().ok_or(BrokerError::Conflict)?;
                let spec = required_checks(&auth.envelope)
                    .into_iter()
                    .find(|c| c.id == check)
                    .ok_or(BrokerError::Conflict)?;
                if serde_json::from_slice::<Value>(&bytes)? != metadata
                    || metadata["argvHash"] != canonical_hash(&spec.argv)?
                    || metadata["cwd"] != spec.cwd_relative
                    || metadata["repositoryId"] != spec.repository_id
                    || metadata["snapshotDigest"]
                        != candidate.check_snapshot_digest(&auth.envelope)?
                    || metadata["exitCode"] != 0
                    || metadata["status"] != "FINISHED"
                    || metadata["stoppedConfirmed"] != true
                    || metadata["truncated"] != false
                    || !metadata["errorCode"].is_null()
                {
                    return Err(BrokerError::Conflict);
                }
                for c in auth.envelope.goal.acceptance_criteria.iter().filter(|c| {
                    c.required
                        && c.method == CriterionMethod::Command
                        && c.check_ids.contains(&spec.id)
                }) {
                    if !links.contains(&(c.id.clone(), evidence_id.clone())) {
                        return Err(BrokerError::Conflict);
                    }
                }
                let jid = metadata["jobId"]
                    .as_str()
                    .filter(|id| crate::broker::valid_id(id))
                    .ok_or(BrokerError::Conflict)?;
                let row=sqlx::query("SELECT stdout_hash,stderr_hash,stdout_bytes,stderr_bytes FROM sandbox_jobs WHERE id=? AND execution_id=? AND claim_token=? AND step_run_id=? AND check_id=? AND goal_hash=? AND status='FINISHED' AND exit_code=0 AND stopped_confirmed=1 AND truncated=0 AND error_code IS NULL AND snapshot_digest=?")
                    .bind(jid).bind(execution).bind(claim).bind(step).bind(&spec.id).bind(&auth.goal_hash).bind(candidate.check_snapshot_digest(&auth.envelope)?).fetch_optional(self.pool()).await?.ok_or(BrokerError::Conflict)?;
                for (filename, hash_col, size_col, meta_key) in [
                    ("stdout.bin", "stdout_hash", "stdout_bytes", "stdoutHash"),
                    ("stderr.bin", "stderr_hash", "stderr_bytes", "stderrHash"),
                ] {
                    let hash: String = row.try_get(hash_col)?;
                    let size: i64 = row.try_get(size_col)?;
                    let db = self.clone();
                    let eid = execution.to_owned();
                    let job = jid.to_owned();
                    let output = tokio::task::spawn_blocking(move || {
                        read_private(&db, &["sandboxes", &eid, &job], filename, 1024 * 1024)
                    })
                    .await
                    .map_err(|_| BrokerError::Unavailable)??;
                    if metadata[meta_key] != hash
                        || output.len() as i64 != size
                        || text_hash(&output) != hash
                    {
                        return Err(BrokerError::Conflict);
                    }
                }
            }
            if kind == "diff"
                && serde_json::from_slice::<Value>(&bytes)? != serde_json::to_value(candidate)?
            {
                return Err(BrokerError::Conflict);
            }
            if kind == "review" {
                for criterion in crate::review_evidence::verified_review_criteria(
                    &bytes,
                    &auth.envelope,
                    &candidate,
                )? {
                    if !links.contains(&(criterion.clone(), evidence_id.clone())) {
                        return Err(BrokerError::Conflict);
                    }
                    review_criteria.insert(criterion);
                }
            }
            evidence.push(
                json!({"id":evidence_id,"type":kind,"result":"pass","artifactId":id,"sha256":hash}),
            );
        }
        if diff_count != 1
            || checked.len() != required_checks(&auth.envelope).len()
            || reviewed != review_steps
            || auth.envelope.goal.acceptance_criteria.iter().any(|c| {
                c.required
                    && c.method == CriterionMethod::Review
                    && !review_criteria.contains(&c.id)
            })
        {
            return Err(BrokerError::Conflict);
        }
        evidence.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let digest = canonical_hash(
            &json!({"goalHash":auth.goal_hash,"workspaceDigest":candidate.workspace_digest,"mandatoryAttempts":attempts,"evidence":evidence}),
        )?;
        Ok(digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn private_evidence_reader_rejects_aliases_and_oversize() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let db = Database::open(dir.path()).await.unwrap();
        let execution = catalog::id();
        let name = format!("{}.json", catalog::id());
        candidate::write_artifact(&db, &execution, &name, b"proof").unwrap();
        assert_eq!(
            read_private(&db, &["artifacts", &execution], &name, 5).unwrap(),
            b"proof"
        );
        assert!(read_private(&db, &["artifacts", &execution], &name, 4).is_err());
        assert!(read_private(&db, &["artifacts", ".."], &name, 5).is_err());
        let root = dir.path().join("artifacts").join(&execution);
        std::fs::hard_link(root.join(&name), root.join("alias")).unwrap();
        assert!(read_private(&db, &["artifacts", &execution], &name, 5).is_err());
        std::fs::remove_file(root.join("alias")).unwrap();
        std::os::unix::fs::symlink(root.join(&name), root.join("link")).unwrap();
        assert!(read_private(&db, &["artifacts", &execution], "link", 5).is_err());
    }
}
