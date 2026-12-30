//! Trusted full candidate hashing and scope proof, separate from model claims.
use crate::{
    Database,
    broker::{self, BrokerError},
    broker_fs::{ManifestEntry, ScopedRoot, SnapshotBudget},
    catalog,
    workspace_git::{self, BaseManifest},
};
use atm_application::{
    definitions::{StepKind, canonical_hash, text_hash},
    goals::prefix_contains,
};
use serde::Serialize;
use serde_json::json;
use sqlx::{Row, Sqlite, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
type Result<T> = std::result::Result<T, BrokerError>;
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryManifest {
    repository_id: String,
    base_commit: String,
    entries: Vec<ManifestEntry>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateChange {
    pub repository_id: String,
    pub path: String,
    pub kind: &'static str,
    before: Option<ManifestEntry>,
    after: Option<ManifestEntry>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateManifest {
    pub workspace_digest: String,
    pub changes: Vec<CandidateChange>,
    repositories: Vec<RepositoryManifest>,
}
#[derive(Debug, Clone)]
pub struct RecordedManifest {
    pub workspace_digest: String,
    pub artifact_id: String,
    pub evidence_id: String,
}
impl CandidateManifest {
    // Exact projection that the scoped check snapshot is allowed to contain.
    pub(crate) fn check_snapshot_digest(
        &self,
        envelope: &atm_application::goals::GoalEnvelope,
    ) -> Result<String> {
        let mut entries = Vec::new();
        for repo in &self.repositories {
            let scope = envelope
                .goal
                .scope
                .iter()
                .find(|s| s.repository_id == repo.repository_id)
                .ok_or(BrokerError::ScopeDenied)?;
            entries.extend(repo.entries.iter().filter(|e| {
                scope
                    .allowed_prefixes
                    .iter()
                    .any(|p| prefix_contains(p, &e.path) || prefix_contains(&e.path, p))
            }));
        }
        Ok(canonical_hash(&entries)?)
    }
}
#[derive(Clone, Copy)]
pub(crate) enum ManifestAuthority<'a> {
    Verify,
    Idle,
    Reviewer { session: &'a str, after_stop: bool },
}
pub(crate) async fn manifest_authority(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    step: &str,
    mode: ManifestAuthority<'_>,
) -> Result<broker::ExecutionAuthority> {
    match mode {
        ManifestAuthority::Verify => verifier_authority(tx, execution, claim, step).await,
        ManifestAuthority::Idle => verifier_authority_phase(tx, execution, claim, step, true).await,
        ManifestAuthority::Reviewer {
            session,
            after_stop,
        } => {
            let auth = broker::authorize_reviewer(tx, execution, claim, step).await?;
            let n:i64 = sqlx::query_scalar("SELECT count(*) FROM step_runs s JOIN executions e ON e.id=s.execution_id WHERE s.id=? AND s.execution_id=? AND s.session_id=? AND s.status='RUNNING' AND s.runtime_kind='pi' AND e.claim_token=? AND e.status IN ('RUNNING','FIXING') AND ((?=0 AND s.launch_intent=0 AND s.stopped_confirmed=1) OR (?=1 AND s.launch_intent=1 AND s.runtime_identity_json IS NOT NULL))")
                .bind(step).bind(execution).bind(session).bind(claim).bind(after_stop).bind(after_stop).fetch_one(&mut **tx).await?;
            let others:i64=sqlx::query_scalar("SELECT count(*) FROM step_runs WHERE execution_id=? AND id!=? AND (status='RUNNING' OR stopped_confirmed=0)").bind(execution).bind(step).fetch_one(&mut **tx).await?;
            let sandbox:i64=sqlx::query_scalar("SELECT count(*) FROM sandbox_jobs WHERE execution_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))").bind(execution).fetch_one(&mut **tx).await?;
            if n != 1 || others != 0 || sandbox != 0 {
                return Err(BrokerError::ScopeDenied);
            }
            if after_stop {
                let raw:String=sqlx::query_scalar("SELECT runtime_identity_json FROM step_runs WHERE id=? AND execution_id=? AND session_id=?").bind(step).bind(execution).bind(session).fetch_one(&mut **tx).await?;
                let identity: crate::process_identity::RuntimeIdentity =
                    serde_json::from_str(&raw)?;
                if identity.observe_stop() != crate::process_identity::StopObservation::Stopped {
                    return Err(BrokerError::ScopeDenied);
                }
            }
            Ok(auth)
        }
    }
}
impl CandidateManifest {
    pub(crate) fn has_file(&self, repo: &str, path: &str, sha: &str) -> bool {
        self.repositories
            .iter()
            .find(|r| r.repository_id == repo)
            .is_some_and(|r| {
                r.entries
                    .iter()
                    .any(|e| e.path == path && e.sha256.as_deref() == Some(sha))
            })
    }
}
struct CandidateSource {
    id: String,
    workspace: PathBuf,
    bare: PathBuf,
    key: String,
    baseline: BaseManifest,
    prefixes: Vec<String>,
}
pub(crate) async fn verifier_authority(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    step: &str,
) -> Result<broker::ExecutionAuthority> {
    verifier_authority_phase(tx, execution, claim, step, false).await
}
async fn verifier_authority_phase(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &str,
    claim: &str,
    step: &str,
    idle: bool,
) -> Result<broker::ExecutionAuthority> {
    let authority = if idle {
        broker::authorize_idle_candidate(tx, execution, claim).await?
    } else {
        broker::authorize_execution(tx, execution, claim).await?
    };
    let state: String =
        sqlx::query_scalar("SELECT status FROM executions WHERE id=? AND claim_token=?")
            .bind(execution)
            .bind(claim)
            .fetch_one(&mut **tx)
            .await?;
    if state
        != (if idle {
            "AWAITING_ACCEPTANCE"
        } else {
            "VERIFYING"
        })
    {
        return Err(BrokerError::ScopeDenied);
    }
    let step_id:String=sqlx::query_scalar("SELECT step_id FROM step_runs WHERE id=? AND execution_id=? AND kind='verify_goal' AND status='RUNNING' AND agent_version_id IS NULL AND runtime_kind='none' AND session_id IS NULL AND launch_intent=0 AND stopped_confirmed=1 AND NOT EXISTS(SELECT 1 FROM step_runs newer WHERE newer.execution_id=step_runs.execution_id AND newer.step_id=step_runs.step_id AND (newer.fix_round>step_runs.fix_round OR (newer.fix_round=step_runs.fix_round AND newer.attempt>step_runs.attempt)))").bind(step).bind(execution).fetch_optional(&mut **tx).await?.ok_or(BrokerError::ScopeDenied)?;
    if !authority
        .envelope
        .execution
        .steps
        .iter()
        .any(|s| s.kind == StepKind::VerifyGoal && s.id == step_id)
    {
        return Err(BrokerError::ScopeDenied);
    }
    let others:i64=sqlx::query_scalar("SELECT count(*) FROM step_runs WHERE execution_id=? AND id!=? AND (status='RUNNING' OR stopped_confirmed=0)").bind(execution).bind(step).fetch_one(&mut **tx).await?;
    let sandbox:i64=sqlx::query_scalar("SELECT count(*) FROM sandbox_jobs WHERE execution_id=? AND (stopped_confirmed=0 OR status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))").bind(execution).fetch_one(&mut **tx).await?;
    if others != 0 || sandbox != 0 {
        return Err(BrokerError::ScopeDenied);
    }
    for required in authority
        .envelope
        .execution
        .steps
        .iter()
        .filter(|s| s.required && s.kind != StepKind::VerifyGoal)
    {
        let status:Option<String>=sqlx::query_scalar("SELECT status FROM step_runs WHERE execution_id=? AND step_id=? ORDER BY fix_round DESC,attempt DESC LIMIT 1").bind(execution).bind(&required.id).fetch_optional(&mut **tx).await?;
        if status.as_deref() != Some("PASSED") {
            return Err(BrokerError::ScopeDenied);
        }
    }
    Ok(authority)
}
fn compare(repo: &CandidateSource, entries: &[ManifestEntry]) -> Result<Vec<CandidateChange>> {
    let base: BTreeMap<&str, &ManifestEntry> = repo
        .baseline
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e))
        .collect();
    let current: BTreeMap<&str, &ManifestEntry> =
        entries.iter().map(|e| (e.path.as_str(), e)).collect();
    if base.len() != repo.baseline.entries.len()
        || current.len() != entries.len()
        || base.values().any(|e| e.repository_id != repo.id)
        || current.values().any(|e| e.repository_id != repo.id)
    {
        return Err(BrokerError::Conflict);
    }
    let paths: BTreeSet<_> = base.keys().chain(current.keys()).copied().collect();
    let mut changes = Vec::new();
    for path in paths {
        let old = base.get(path).copied();
        let new = current.get(path).copied();
        if old == new {
            continue;
        }
        let directory =
            old.is_none_or(|e| e.mode == "040000") && new.is_none_or(|e| e.mode == "040000");
        if !repo
            .prefixes
            .iter()
            .any(|p| prefix_contains(p, path) || (directory && prefix_contains(path, p)))
        {
            return Err(BrokerError::ScopeDenied);
        }
        changes.push(CandidateChange {
            repository_id: repo.id.clone(),
            path: path.into(),
            kind: match (old, new) {
                (None, Some(_)) => "added",
                (Some(_), None) => "deleted",
                _ => "modified",
            },
            before: old.cloned(),
            after: new.cloned(),
        });
    }
    Ok(changes)
}
/// Trusted artifact collector uses only private no-follow children of exact manager root.
pub(crate) fn write_artifact(
    db: &Database,
    execution: &str,
    name: &str,
    payload: &[u8],
) -> Result<()> {
    use rustix::{
        fd::OwnedFd,
        fs::{self, FileType, Mode, OFlags},
        io::Errno,
    };
    use std::io::Write;
    if !broker::valid_id(execution)
        || name.len() > 64
        || !name.ends_with(".json")
        || !broker::valid_id(name.trim_end_matches(".json"))
    {
        return Err(BrokerError::ScopeDenied);
    }
    fn private_dir(fd: &OwnedFd) -> Result<rustix::fs::Stat> {
        let st = fs::fstat(fd).map_err(|_| BrokerError::Unavailable)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory
            || st.st_uid != crate::effective_uid()
            || st.st_mode & 0o077 != 0
        {
            return Err(BrokerError::ScopeDenied);
        }
        Ok(st)
    }
    fn child(parent: &OwnedFd, name: &str) -> Result<OwnedFd> {
        match fs::mkdirat(parent, name, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(_) => return Err(BrokerError::Unavailable),
        }
        let fd = fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| BrokerError::ScopeDenied)?;
        private_dir(&fd)?;
        Ok(fd)
    }
    let root = fs::open(
        &db.data_root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| BrokerError::ScopeDenied)?;
    let st = private_dir(&root)?;
    if format!("{}:{}", st.st_dev, st.st_ino) != db.data_root_key {
        return Err(BrokerError::ScopeDenied);
    }
    let artifacts = child(&root, "artifacts")?;
    let run = child(&artifacts, execution)?;
    let fd = fs::openat(
        &run,
        name,
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(|_| BrokerError::Unavailable)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(payload)
        .and_then(|_| file.sync_all())
        .map_err(|_| BrokerError::Unavailable)?;
    fs::fsync(&run).map_err(|_| BrokerError::Unavailable)?;
    Ok(())
}
impl Database {
    pub(crate) async fn collect_locked(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
    ) -> Result<(CandidateManifest, tokio::sync::OwnedMutexGuard<()>)> {
        self.collect_with_authority(execution, claim, step, ManifestAuthority::Verify)
            .await
    }
    pub(crate) async fn collect_with_authority(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
        mode: ManifestAuthority<'_>,
    ) -> Result<(CandidateManifest, tokio::sync::OwnedMutexGuard<()>)> {
        let gate = self.exclusive_tool_gate().await;
        let mut tx = self.pool().begin().await?;
        let authority = manifest_authority(&mut tx, execution, claim, step, mode).await?;
        let expected_hash = authority.goal_hash;
        let mut sources = Vec::new();
        for repo in &authority.envelope.repositories {
            let access = broker::repository(
                &mut tx,
                &authority.envelope,
                execution,
                &repo.repository_id,
                &self.data_root,
            )
            .await?;
            let row=sqlx::query("SELECT base_manifest_json,base_manifest_hash FROM execution_repositories WHERE execution_id=? AND repository_id=? AND provisioning_status='CREATED'").bind(execution).bind(&repo.repository_id).fetch_one(&mut *tx).await?;
            let raw: String = row
                .try_get::<Option<String>, _>("base_manifest_json")?
                .ok_or(BrokerError::ScopeDenied)?;
            if raw.len() > 64 * 1024 * 1024 {
                return Err(BrokerError::LimitExceeded);
            }
            let baseline: BaseManifest = serde_json::from_str(&raw)?;
            if baseline.base_commit != repo.base_commit
                || row
                    .try_get::<Option<String>, _>("base_manifest_hash")?
                    .as_deref()
                    != Some(&canonical_hash(&baseline)?)
            {
                return Err(BrokerError::Conflict);
            }
            let root = self.data_root.join("workspaces").join(execution);
            sources.push(CandidateSource {
                id: repo.repository_id.clone(),
                workspace: root.join(&repo.repository_id),
                bare: root.join(format!("{}.git", repo.repository_id)),
                key: access.key,
                baseline,
                prefixes: access.prefixes,
            });
        }
        tx.commit().await?;
        sources.sort_by(|a, b| a.id.cmp(&b.id));
        for source in &sources {
            workspace_git::verify_runtime_metadata(
                &source.workspace,
                &source.bare,
                &source.baseline,
            )
            .await
            .map_err(|_| BrokerError::Conflict)?;
        }
        let db = self.clone();
        let eid = execution.to_owned();
        let (candidate, sources, gate) = tokio::task::spawn_blocking(move || {
            let mut budget = SnapshotBudget::new();
            let mut repos = Vec::new();
            let mut changes = Vec::new();
            for source in &sources {
                let start = budget.entries.len();
                let root = ScopedRoot::open(
                    &db.data_root,
                    &db.data_root_key,
                    &eid,
                    &source.id,
                    &source.key,
                    vec![".".into()],
                )?;
                root.candidate_manifest(&source.id, &mut budget)?;
                let mut entries = budget.entries[start..].to_vec();
                entries.sort_by(|a, b| a.path.cmp(&b.path));
                changes.extend(compare(source, &entries)?);
                repos.push(RepositoryManifest {
                    repository_id: source.id.clone(),
                    base_commit: source.baseline.base_commit.clone(),
                    entries,
                });
            }
            let workspace_digest = canonical_hash(&repos)?;
            Ok::<_, BrokerError>((
                CandidateManifest {
                    workspace_digest,
                    changes,
                    repositories: repos,
                },
                sources,
                gate,
            ))
        })
        .await
        .map_err(|_| BrokerError::Unavailable)??;
        for source in &sources {
            workspace_git::verify_runtime_metadata(
                &source.workspace,
                &source.bare,
                &source.baseline,
            )
            .await
            .map_err(|_| BrokerError::Conflict)?;
        }
        let mut tx = self.pool().begin().await?;
        let current = manifest_authority(&mut tx, execution, claim, step, mode).await?;
        if current.goal_hash != expected_hash {
            return Err(BrokerError::Conflict);
        }
        tx.commit().await?;
        Ok((candidate, gate))
    }
    pub async fn collect_candidate(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
    ) -> Result<CandidateManifest> {
        let (manifest, _gate) = self.collect_locked(execution, claim, step).await?;
        Ok(manifest)
    }
    /// Hash-only scope proof, not semantic acceptance.
    pub async fn record_candidate_manifest(
        &self,
        execution: &str,
        claim: &str,
        step: &str,
    ) -> Result<RecordedManifest> {
        if !broker::valid_id(execution) {
            return Err(BrokerError::ScopeDenied);
        }
        let (manifest, gate) = self.collect_locked(execution, claim, step).await?;
        let payload = serde_json::to_vec(&manifest)?;
        if payload.len() > 64 * 1024 * 1024 {
            return Err(BrokerError::LimitExceeded);
        }
        let sha = text_hash(&payload);
        let artifact = catalog::id();
        let evidence = catalog::id();
        let name = format!("{artifact}.json");
        let db = self.clone();
        let eid = execution.to_owned();
        let filename = name.clone();
        let len = payload.len();
        let _gate = tokio::task::spawn_blocking(move || {
            write_artifact(&db, &eid, &filename, &payload)?;
            Ok::<_, BrokerError>(gate)
        })
        .await
        .map_err(|_| BrokerError::Unavailable)??;
        let mut tx = self.begin().await.map_err(|_| BrokerError::Unavailable)?;
        let auth = verifier_authority(&mut tx, execution, claim, step).await?;
        let goal_id: String =
            sqlx::query_scalar("SELECT goal_id FROM executions WHERE id=? AND claim_token=?")
                .bind(execution)
                .bind(claim)
                .fetch_one(&mut *tx)
                .await?;
        let now = catalog::now();
        sqlx::query("INSERT INTO artifacts(id,execution_id,relative_path,sha256,byte_size,media_type,created_at) VALUES(?,?,?,?,?,'application/json',?)").bind(&artifact).bind(execution).bind(format!("{execution}/{name}")).bind(&sha).bind(len as i64).bind(&now).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO evidence(id,execution_id,step_run_id,goal_id,goal_hash,workspace_digest,artifact_id,type,result,source,metadata_json,created_at) VALUES(?,?,?,?,?,?,?,'diff','pass','trusted_scope_verifier',?,?)").bind(&evidence).bind(execution).bind(step).bind(&goal_id).bind(&auth.goal_hash).bind(&manifest.workspace_digest).bind(&artifact).bind(json!({"changeCount":manifest.changes.len(),"scopeChecked":true,"semanticJudgment":false}).to_string()).bind(&now).execute(&mut *tx).await?;
        sqlx::query("UPDATE executions SET workspace_digest=?,candidate_digest=NULL,updated_at=? WHERE id=? AND claim_token=? AND status='VERIFYING'").bind(&manifest.workspace_digest).bind(&now).bind(execution).bind(claim).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(RecordedManifest {
            workspace_digest: manifest.workspace_digest,
            artifact_id: artifact,
            evidence_id: evidence,
        })
    }
}

#[cfg(test)]
pub(crate) fn reviewer_test_manifest() -> CandidateManifest {
    let entries = ["src/file", "src2/file"]
        .into_iter()
        .map(|p| ManifestEntry {
            repository_id: "repo".into(),
            path: p.into(),
            mode: "100644".into(),
            bytes: 8,
            sha256: Some(text_hash(b"original")),
        })
        .collect();
    CandidateManifest {
        workspace_digest: "fixture".into(),
        changes: vec![],
        repositories: vec![RepositoryManifest {
            repository_id: "repo".into(),
            base_commit: "fixture".into(),
            entries,
        }],
    }
}
