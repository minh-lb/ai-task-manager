-- AI Task Manager design contract, revision 0.2 (not yet a production migration).
-- Execute foreign_keys on each connection; configure WAL / busy_timeout / durability in server startup.
PRAGMA foreign_keys = ON;

CREATE TABLE projects (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE CHECK(length(trim(name)) > 0),
  revision INTEGER NOT NULL DEFAULT 1 CHECK(revision > 0),
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT
);
CREATE TABLE repositories (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  name TEXT NOT NULL, canonical_path TEXT NOT NULL, common_dir_key TEXT NOT NULL,
  default_branch TEXT NOT NULL, checks_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(checks_json)),
  revision INTEGER NOT NULL DEFAULT 1 CHECK(revision > 0),
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT,
  UNIQUE(project_id,canonical_path), UNIQUE(project_id,id)
);
CREATE INDEX repo_physical_idx ON repositories(common_dir_key);
CREATE TABLE providers (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, config_json TEXT NOT NULL CHECK(json_valid(config_json)),
  credential_ref TEXT, revision INTEGER NOT NULL DEFAULT 1, updated_at TEXT NOT NULL, archived_at TEXT, created_at TEXT NOT NULL DEFAULT ''
);
-- Provider credential_ref is an opaque keyring identifier, never an API key.
CREATE TABLE tool_policies (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, policy_json TEXT NOT NULL CHECK(json_valid(policy_json)),
  content_hash TEXT NOT NULL CHECK(length(content_hash)=64), created_at TEXT NOT NULL
);
CREATE TABLE skill_versions (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, version INTEGER NOT NULL CHECK(version>0),
  trusted_content_ref TEXT NOT NULL, content_hash TEXT NOT NULL CHECK(length(content_hash)=64),
  created_at TEXT NOT NULL, UNIQUE(name,version)
);
CREATE TABLE agents (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, revision INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT);
CREATE TABLE agent_versions (
  id TEXT PRIMARY KEY, agent_id TEXT NOT NULL REFERENCES agents(id),
  version INTEGER NOT NULL CHECK(version>0), config_json TEXT NOT NULL CHECK(json_valid(config_json)),
  content_hash TEXT NOT NULL CHECK(length(content_hash)=64), created_at TEXT NOT NULL,
  UNIQUE(agent_id,version)
);
CREATE TABLE workflows (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, revision INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT);
CREATE TABLE workflow_versions (
  id TEXT PRIMARY KEY, workflow_id TEXT NOT NULL REFERENCES workflows(id),
  version INTEGER NOT NULL CHECK(version>0), spec_json TEXT NOT NULL CHECK(json_valid(spec_json)),
  content_hash TEXT NOT NULL CHECK(length(content_hash)=64), created_at TEXT NOT NULL,
  UNIQUE(workflow_id,version)
);

CREATE TABLE tasks (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 200), instructions TEXT NOT NULL,
  mode TEXT NOT NULL CHECK(mode IN ('single_agent','workflow')),
  agent_version_id TEXT REFERENCES agent_versions(id), workflow_version_id TEXT REFERENCES workflow_versions(id),
  priority TEXT NOT NULL DEFAULT 'normal' CHECK(priority IN ('low','normal','high')),
  start_mode TEXT NOT NULL DEFAULT 'manual' CHECK(start_mode IN ('manual','auto')),
  status TEXT NOT NULL CHECK(status IN ('DRAFT','GENERATING_GOAL','AWAITING_APPROVAL','QUEUED','RUNNING',
    'VERIFYING','FIXING','AWAITING_ACCEPTANCE','BLOCKED','STOPPING','STOPPED','INTERRUPTED','COMPLETED','FAILED')),
  current_goal_id TEXT, effective_goal_id TEXT, scope_feedback TEXT,
  revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0),
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  UNIQUE(project_id,id),
  CHECK((mode='single_agent' AND agent_version_id IS NOT NULL AND workflow_version_id IS NULL)
     OR (mode='workflow' AND workflow_version_id IS NOT NULL AND agent_version_id IS NULL)),
  FOREIGN KEY(id,current_goal_id) REFERENCES goal_versions(task_id,id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY(id,effective_goal_id) REFERENCES goal_approvals(task_id,goal_id) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX task_list_idx ON tasks(updated_at DESC,id);
CREATE INDEX task_project_status_idx ON tasks(project_id,status,updated_at DESC,id);
CREATE TABLE task_repositories (
  task_id TEXT NOT NULL, project_id TEXT NOT NULL, repository_id TEXT NOT NULL,
  PRIMARY KEY(task_id,repository_id),
  FOREIGN KEY(project_id,task_id) REFERENCES tasks(project_id,id),
  FOREIGN KEY(project_id,repository_id) REFERENCES repositories(project_id,id)
);
CREATE TABLE goal_versions (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id),
  version INTEGER NOT NULL CHECK(version>0),
  content_json TEXT NOT NULL CHECK(json_valid(content_json)),  -- Goal + approved execution/check/scope material
  content_hash TEXT NOT NULL CHECK(length(content_hash)=64),
  revision_request TEXT, created_at TEXT NOT NULL,
  source TEXT NOT NULL DEFAULT 'manual' CHECK(source IN ('manual','development_fixture','pi')),
  UNIQUE(task_id,version), UNIQUE(task_id,id), UNIQUE(task_id,id,content_hash)
);
CREATE TABLE goal_criteria (
  goal_id TEXT NOT NULL REFERENCES goal_versions(id), criterion_id TEXT NOT NULL,
  method TEXT NOT NULL CHECK(method IN ('command','diff','review','manual')),
  description TEXT NOT NULL, expected TEXT NOT NULL, required INTEGER NOT NULL CHECK(required IN (0,1)),
  check_ids_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(check_ids_json)),
  PRIMARY KEY(goal_id,criterion_id)
);
CREATE TABLE goal_approvals (
  task_id TEXT NOT NULL, goal_id TEXT NOT NULL UNIQUE, content_hash TEXT NOT NULL,
  actor TEXT NOT NULL CHECK(actor='operator'), approved_at TEXT NOT NULL,
  PRIMARY KEY(task_id,goal_id), UNIQUE(task_id,goal_id,content_hash),
  FOREIGN KEY(task_id,goal_id,content_hash) REFERENCES goal_versions(task_id,id,content_hash)
);
CREATE TABLE queue_entries (
  task_id TEXT PRIMARY KEY REFERENCES tasks(id), goal_id TEXT NOT NULL, goal_hash TEXT NOT NULL,
  enabled INTEGER NOT NULL CHECK(enabled IN (0,1)), priority INTEGER NOT NULL CHECK(priority BETWEEN 0 AND 2),
  enqueued_at TEXT NOT NULL, not_before TEXT NOT NULL, blocked_reason TEXT,
  FOREIGN KEY(task_id,goal_id,goal_hash) REFERENCES goal_approvals(task_id,goal_id,content_hash)
);
CREATE INDEX queue_claim_idx ON queue_entries(enabled,priority DESC,not_before,enqueued_at,task_id);

CREATE TABLE executions (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id),
  goal_id TEXT NOT NULL, goal_hash TEXT NOT NULL, run_number INTEGER NOT NULL CHECK(run_number>0),
  snapshot_json TEXT NOT NULL CHECK(json_valid(snapshot_json)),
  status TEXT NOT NULL CHECK(status IN ('PREPARING','RUNNING','VERIFYING','FIXING','AWAITING_ACCEPTANCE',
    'BLOCKED','STOPPING','STOPPED','INTERRUPTED','COMPLETED','FAILED')),
  runner_id TEXT, claim_token TEXT NOT NULL UNIQUE, runner_identity_json TEXT CHECK(runner_identity_json IS NULL OR json_valid(runner_identity_json)),
  heartbeat_at TEXT, provisioning_token TEXT, provisioned_at TEXT,
  broker_written_bytes INTEGER NOT NULL DEFAULT 0 CHECK(broker_written_bytes BETWEEN 0 AND 1073741824),
  broker_mutations INTEGER NOT NULL DEFAULT 0 CHECK(broker_mutations BETWEEN 0 AND 100000), stopped_confirmed INTEGER NOT NULL DEFAULT 0 CHECK(stopped_confirmed IN (0,1)),
  fix_rounds INTEGER NOT NULL DEFAULT 0 CHECK(fix_rounds>=0), workspace_digest TEXT, candidate_digest TEXT, failure_reason TEXT,
  pending_repair_json TEXT CHECK(pending_repair_json IS NULL OR json_valid(pending_repair_json)),
  revision INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT,
  coordinator_token TEXT,
  coordinator_released INTEGER NOT NULL DEFAULT 0 CHECK(coordinator_released IN (0,1)),
  UNIQUE(task_id,run_number), UNIQUE(id,goal_id), UNIQUE(id,goal_id,goal_hash), UNIQUE(id,goal_hash), UNIQUE(id,claim_token),
  FOREIGN KEY(task_id,goal_id,goal_hash) REFERENCES goal_approvals(task_id,goal_id,content_hash),
  CHECK(status NOT IN ('COMPLETED','STOPPED','FAILED') OR stopped_confirmed=1)
);
CREATE UNIQUE INDEX task_one_active_execution ON executions(task_id)
  WHERE status IN ('PREPARING','RUNNING','VERIFYING','FIXING','AWAITING_ACCEPTANCE','BLOCKED','STOPPING','INTERRUPTED');
CREATE INDEX execution_capacity_idx ON executions(status);
CREATE UNIQUE INDEX execution_provisioning_token ON executions(provisioning_token) WHERE provisioning_token IS NOT NULL;
CREATE TABLE repo_locks (
  common_dir_key TEXT PRIMARY KEY, execution_id TEXT NOT NULL REFERENCES executions(id),
  claim_token TEXT NOT NULL, acquired_at TEXT NOT NULL, heartbeat_at TEXT,
  FOREIGN KEY(execution_id,claim_token) REFERENCES executions(id,claim_token)
);
CREATE TABLE execution_repositories (
  execution_id TEXT NOT NULL REFERENCES executions(id), repository_id TEXT NOT NULL REFERENCES repositories(id),
  canonical_path TEXT NOT NULL, common_dir_key TEXT NOT NULL, source_branch TEXT NOT NULL,
  base_commit TEXT NOT NULL, working_branch TEXT NOT NULL, workspace_path TEXT NOT NULL UNIQUE, workspace_key TEXT,
  provisioning_status TEXT NOT NULL CHECK(provisioning_status IN ('PENDING','CREATED','FAILED','CLEANUP_NEEDED','REMOVED')),
  base_manifest_json TEXT CHECK(base_manifest_json IS NULL OR json_valid(base_manifest_json)),
  base_manifest_hash TEXT CHECK(base_manifest_hash IS NULL OR length(base_manifest_hash)=64),
  result_commit TEXT, diff_digest TEXT, PRIMARY KEY(execution_id,repository_id)
);
CREATE TABLE step_runs (
  id TEXT PRIMARY KEY, execution_id TEXT NOT NULL REFERENCES executions(id),
  step_id TEXT NOT NULL, attempt INTEGER NOT NULL CHECK(attempt>0), fix_round INTEGER NOT NULL DEFAULT 0 CHECK(fix_round>=0),
  kind TEXT NOT NULL CHECK(kind IN ('agent','check','verify_goal','repair')),
  agent_version_id TEXT REFERENCES agent_versions(id),
  status TEXT NOT NULL CHECK(status IN ('PENDING','RUNNING','PASSED','FAILED','BLOCKED','CANCELLED','SKIPPED')),
  session_id TEXT, runtime_identity_json TEXT CHECK(runtime_identity_json IS NULL OR json_valid(runtime_identity_json)),
  started_at TEXT, finished_at TEXT, exit_code INTEGER, failure_reason TEXT,
  runtime_kind TEXT NOT NULL DEFAULT 'none' CHECK(runtime_kind IN ('none','pi')),
  launch_intent INTEGER NOT NULL DEFAULT 0 CHECK(launch_intent IN (0,1)),
  stopped_confirmed INTEGER NOT NULL DEFAULT 1 CHECK(stopped_confirmed IN (0,1)),
  mutation_baseline INTEGER CHECK(mutation_baseline IS NULL OR mutation_baseline>=0), retry_not_before TEXT,
  UNIQUE(execution_id,step_id,fix_round,attempt), UNIQUE(execution_id,id)
);
CREATE TABLE log_chunks (
  execution_id TEXT NOT NULL REFERENCES executions(id), sequence INTEGER NOT NULL,
  step_run_id TEXT, relative_path TEXT NOT NULL, sha256 TEXT NOT NULL CHECK(length(sha256)=64),
  byte_size INTEGER NOT NULL CHECK(byte_size>=0), created_at TEXT NOT NULL,
  PRIMARY KEY(execution_id,sequence), UNIQUE(execution_id,relative_path),
  FOREIGN KEY(execution_id,step_run_id) REFERENCES step_runs(execution_id,id)
);
CREATE TABLE artifacts (
  id TEXT PRIMARY KEY, execution_id TEXT NOT NULL REFERENCES executions(id),
  relative_path TEXT NOT NULL, sha256 TEXT NOT NULL CHECK(length(sha256)=64),
  byte_size INTEGER NOT NULL CHECK(byte_size>=0), media_type TEXT NOT NULL, created_at TEXT NOT NULL,
  UNIQUE(execution_id,relative_path), UNIQUE(execution_id,id)
);
CREATE TABLE evidence (
  id TEXT PRIMARY KEY, execution_id TEXT NOT NULL, step_run_id TEXT NOT NULL,
  goal_id TEXT NOT NULL, goal_hash TEXT NOT NULL, workspace_digest TEXT NOT NULL,
  artifact_id TEXT NOT NULL,
  type TEXT NOT NULL CHECK(type IN ('command','diff','review','manual')),
  result TEXT NOT NULL CHECK(result IN ('pass','fail','blocked')),
  source TEXT NOT NULL, metadata_json TEXT NOT NULL CHECK(json_valid(metadata_json)), created_at TEXT NOT NULL,
  UNIQUE(goal_id,id),
  FOREIGN KEY(execution_id,step_run_id) REFERENCES step_runs(execution_id,id),
  FOREIGN KEY(execution_id,artifact_id) REFERENCES artifacts(execution_id,id),
  FOREIGN KEY(execution_id,goal_id,goal_hash) REFERENCES executions(id,goal_id,goal_hash)
);
CREATE TABLE criterion_evidence (
  goal_id TEXT NOT NULL, criterion_id TEXT NOT NULL, evidence_id TEXT NOT NULL,
  PRIMARY KEY(goal_id,criterion_id,evidence_id),
  FOREIGN KEY(goal_id,criterion_id) REFERENCES goal_criteria(goal_id,criterion_id),
  FOREIGN KEY(goal_id,evidence_id) REFERENCES evidence(goal_id,id)
);
CREATE TABLE manual_acceptances (
  id TEXT PRIMARY KEY, execution_id TEXT NOT NULL REFERENCES executions(id),
  goal_hash TEXT NOT NULL, evidence_digest TEXT NOT NULL, decision TEXT NOT NULL CHECK(decision IN ('accept','reject')),
  reason TEXT, actor TEXT NOT NULL CHECK(actor='operator'), created_at TEXT NOT NULL,
  CHECK(decision!='reject' OR length(trim(coalesce(reason,'')))>0),
  FOREIGN KEY(execution_id,goal_hash) REFERENCES executions(id,goal_hash)
);
CREATE TABLE jobs (
  id TEXT PRIMARY KEY, task_id TEXT REFERENCES tasks(id), chat_session_id TEXT REFERENCES chat_sessions(id),
  kind TEXT NOT NULL CHECK(kind IN ('goal_generate','goal_revise','chat')),
  status TEXT NOT NULL CHECK(status IN ('QUEUED','RUNNING','SUCCEEDED','FAILED','CANCELLED','INTERRUPTED')),
  request_json TEXT NOT NULL CHECK(json_valid(request_json)), result_json TEXT CHECK(result_json IS NULL OR json_valid(result_json)),
  error_code TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  runtime_kind TEXT NOT NULL DEFAULT 'fixture' CHECK(runtime_kind IN ('fixture','pi')),
  cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0,1)),
  launch_intent INTEGER NOT NULL DEFAULT 0 CHECK(launch_intent IN (0,1)),
  runtime_identity_json TEXT CHECK(runtime_identity_json IS NULL OR json_valid(runtime_identity_json)),
  stopped_confirmed INTEGER NOT NULL DEFAULT 1 CHECK(stopped_confirmed IN (0,1)),
  CHECK((kind='chat' AND chat_session_id IS NOT NULL AND task_id IS NULL)
     OR (kind!='chat' AND task_id IS NOT NULL AND chat_session_id IS NULL))
);
CREATE UNIQUE INDEX one_active_goal_job ON jobs(task_id)
  WHERE kind IN ('goal_generate','goal_revise') AND status IN ('QUEUED','RUNNING');
CREATE UNIQUE INDEX one_active_chat_job ON jobs(chat_session_id)
  WHERE kind='chat' AND status IN ('QUEUED','RUNNING');
CREATE TABLE chat_sessions (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  agent_version_id TEXT NOT NULL REFERENCES agent_versions(id),
  selected_repos_json TEXT NOT NULL CHECK(json_valid(selected_repos_json)), created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  scope_hash TEXT CHECK(scope_hash IS NULL OR length(scope_hash)=64)
);
CREATE TABLE chat_messages (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES chat_sessions(id),
  sequence INTEGER NOT NULL, role TEXT NOT NULL CHECK(role IN ('user','assistant','system')),
  content TEXT NOT NULL, created_at TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'completed' CHECK(status IN ('pending','completed','failed','cancelled','interrupted')),
  job_id TEXT REFERENCES jobs(id), UNIQUE(session_id,sequence)
);
CREATE TABLE settings (
  key TEXT PRIMARY KEY, value_json TEXT NOT NULL CHECK(json_valid(value_json)),
  revision INTEGER NOT NULL DEFAULT 1, updated_at TEXT NOT NULL
);
-- Secret store external; only nonsecret references/configured flags in settings.
CREATE TABLE audit_events (
  id TEXT PRIMARY KEY, actor TEXT NOT NULL, event_type TEXT NOT NULL, entity_id TEXT NOT NULL,
  correlation_id TEXT NOT NULL, payload_json TEXT NOT NULL CHECK(json_valid(payload_json)), created_at TEXT NOT NULL
);
CREATE TABLE events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, event_id TEXT NOT NULL UNIQUE,
  type TEXT NOT NULL, entity_id TEXT NOT NULL, task_id TEXT REFERENCES tasks(id),
  execution_id TEXT REFERENCES executions(id), step_run_id TEXT REFERENCES step_runs(id),
  revision INTEGER, payload_json TEXT NOT NULL CHECK(json_valid(payload_json)), created_at TEXT NOT NULL
);
CREATE INDEX events_task_idx ON events(task_id,seq);
CREATE TABLE idempotency_keys (
  operation TEXT NOT NULL, key TEXT NOT NULL, request_hash TEXT NOT NULL,
  response_status INTEGER NOT NULL, response_json TEXT NOT NULL CHECK(json_valid(response_json)), created_at TEXT NOT NULL,
  PRIMARY KEY(operation,key)
);

-- Immutable version records. Authorization/complete predicate/queue eligibility still application-level.
CREATE TRIGGER goal_version_no_update BEFORE UPDATE ON goal_versions BEGIN SELECT RAISE(ABORT,'goal version immutable'); END;
CREATE TRIGGER goal_version_no_delete BEFORE DELETE ON goal_versions BEGIN SELECT RAISE(ABORT,'goal history immutable'); END;
CREATE TRIGGER goal_approval_no_update BEFORE UPDATE ON goal_approvals BEGIN SELECT RAISE(ABORT,'approval immutable'); END;
CREATE TRIGGER goal_approval_no_delete BEFORE DELETE ON goal_approvals BEGIN SELECT RAISE(ABORT,'approval immutable'); END;
CREATE TRIGGER agent_version_no_update BEFORE UPDATE ON agent_versions BEGIN SELECT RAISE(ABORT,'agent version immutable'); END;
CREATE TRIGGER workflow_version_no_update BEFORE UPDATE ON workflow_versions BEGIN SELECT RAISE(ABORT,'workflow version immutable'); END;
CREATE TRIGGER queue_requires_current_approval BEFORE INSERT ON queue_entries
WHEN NOT EXISTS(SELECT 1 FROM tasks t WHERE t.id=NEW.task_id AND t.status='QUEUED'
  AND t.current_goal_id=NEW.goal_id AND t.effective_goal_id=NEW.goal_id)
BEGIN SELECT RAISE(ABORT,'queue requires current approval'); END;
CREATE TRIGGER execution_requires_current_approval BEFORE INSERT ON executions
WHEN NOT EXISTS(SELECT 1 FROM tasks t WHERE t.id=NEW.task_id AND t.status='QUEUED'
  AND t.current_goal_id=NEW.goal_id AND t.effective_goal_id=NEW.goal_id)
BEGIN SELECT RAISE(ABORT,'execution requires current approval'); END;
CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit_events BEGIN SELECT RAISE(ABORT,'audit immutable'); END;
CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit_events BEGIN SELECT RAISE(ABORT,'audit immutable'); END;

CREATE TRIGGER goal_criteria_no_update BEFORE UPDATE ON goal_criteria BEGIN SELECT RAISE(ABORT,'criterion immutable'); END;
CREATE TRIGGER goal_criteria_no_delete BEFORE DELETE ON goal_criteria BEGIN SELECT RAISE(ABORT,'criterion immutable'); END;
CREATE TRIGGER goal_criteria_no_insert_after_approval BEFORE INSERT ON goal_criteria
WHEN EXISTS(SELECT 1 FROM goal_approvals WHERE goal_id=NEW.goal_id)
BEGIN SELECT RAISE(ABORT,'approved criteria immutable'); END;
CREATE TRIGGER queue_update_requires_approval BEFORE UPDATE ON queue_entries
WHEN NOT EXISTS(SELECT 1 FROM tasks t WHERE t.id=NEW.task_id AND t.status='QUEUED'
  AND t.current_goal_id=NEW.goal_id AND t.effective_goal_id=NEW.goal_id)
BEGIN SELECT RAISE(ABORT,'queue requires current approval'); END;
CREATE TRIGGER tool_policy_no_update BEFORE UPDATE ON tool_policies BEGIN SELECT RAISE(ABORT,'policy version immutable'); END;
CREATE TRIGGER skill_version_no_update BEFORE UPDATE ON skill_versions BEGIN SELECT RAISE(ABORT,'skill version immutable'); END;

-- Approval must precede transition to QUEUED in the same transaction.
CREATE TRIGGER approve_current_draft BEFORE INSERT ON goal_approvals
WHEN NOT EXISTS (SELECT 1 FROM tasks t WHERE t.id=NEW.task_id
  AND t.status='AWAITING_APPROVAL' AND t.current_goal_id=NEW.goal_id)
BEGIN SELECT RAISE(ABORT,'approval requires current draft'); END;
CREATE TRIGGER execution_snapshot_no_update
BEFORE UPDATE OF id,task_id,goal_id,goal_hash,run_number,snapshot_json,claim_token
ON executions BEGIN SELECT RAISE(ABORT,'execution snapshot immutable'); END;
CREATE TRIGGER agent_version_no_delete BEFORE DELETE ON agent_versions BEGIN SELECT RAISE(ABORT,'agent history immutable'); END;
CREATE TRIGGER workflow_version_no_delete BEFORE DELETE ON workflow_versions BEGIN SELECT RAISE(ABORT,'workflow history immutable'); END;
CREATE TRIGGER tool_policy_no_delete BEFORE DELETE ON tool_policies BEGIN SELECT RAISE(ABORT,'policy history immutable'); END;
CREATE TRIGGER skill_version_no_delete BEFORE DELETE ON skill_versions BEGIN SELECT RAISE(ABORT,'skill history immutable'); END;

CREATE TRIGGER no_fixture_goal_approval BEFORE INSERT ON goal_approvals
WHEN EXISTS(SELECT 1 FROM goal_versions WHERE id=NEW.goal_id AND source='development_fixture')
BEGIN SELECT RAISE(ABORT,'development fixture cannot authorize execution'); END;

CREATE TRIGGER step_run_identity_immutable
BEFORE UPDATE OF id,execution_id,step_id,attempt,fix_round,kind,agent_version_id ON step_runs
BEGIN SELECT RAISE(ABORT,'step run identity is immutable'); END;
CREATE TRIGGER step_run_no_reactivation
BEFORE UPDATE OF status ON step_runs
WHEN OLD.status IN ('PASSED','FAILED','BLOCKED','CANCELLED','SKIPPED') AND NEW.status IN ('PENDING','RUNNING')
BEGIN SELECT RAISE(ABORT,'terminal step run cannot be reactivated'); END;
CREATE TRIGGER workspace_key_immutable
BEFORE UPDATE OF workspace_key ON execution_repositories WHEN OLD.workspace_key IS NOT NULL AND NEW.workspace_key IS NOT OLD.workspace_key
BEGIN SELECT RAISE(ABORT,'workspace identity is immutable'); END;

-- Imported skills are immutable UTF-8 text, never an executable extension or path.
CREATE TABLE skill_contents (
  content_hash TEXT PRIMARY KEY CHECK(length(content_hash)=64),
  content TEXT NOT NULL CHECK(length(CAST(content AS BLOB)) BETWEEN 1 AND 65536)
);
CREATE TRIGGER skill_content_no_update BEFORE UPDATE ON skill_contents BEGIN SELECT RAISE(ABORT,'skill content immutable'); END;
CREATE TRIGGER skill_content_no_delete BEFORE DELETE ON skill_contents BEGIN SELECT RAISE(ABORT,'skill content immutable'); END;
CREATE TRIGGER skill_version_content_required BEFORE INSERT ON skill_versions WHEN NEW.trusted_content_ref <> 'sha256:' || NEW.content_hash OR NOT EXISTS(SELECT 1 FROM skill_contents WHERE content_hash=NEW.content_hash) BEGIN SELECT RAISE(ABORT,'trusted skill content required'); END;
-- Durable proof boundary for approved check snapshots and owned local containers.
CREATE TABLE sandbox_jobs (
  id TEXT PRIMARY KEY, execution_id TEXT NOT NULL, claim_token TEXT NOT NULL, goal_hash TEXT NOT NULL,
  step_run_id TEXT NOT NULL, check_id TEXT NOT NULL, snapshot_path TEXT NOT NULL UNIQUE,
  snapshot_key TEXT, snapshot_digest TEXT CHECK(snapshot_digest IS NULL OR length(snapshot_digest)=64),
  container_name TEXT NOT NULL UNIQUE, ownership_nonce TEXT NOT NULL UNIQUE, container_id TEXT UNIQUE,
  status TEXT NOT NULL CHECK(status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','FINISHED','FAILED','INTERRUPTED')),
  stopped_confirmed INTEGER NOT NULL DEFAULT 0 CHECK(stopped_confirmed IN (0,1)),
  exit_code INTEGER, error_code TEXT, stdout_hash TEXT, stderr_hash TEXT, stdout_bytes INTEGER, stderr_bytes INTEGER,
  truncated INTEGER NOT NULL DEFAULT 0 CHECK(truncated IN (0,1)),
  cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0,1)),
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT,
  interrupted_from TEXT CHECK(interrupted_from IS NULL OR interrupted_from IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING')),
  FOREIGN KEY(execution_id,claim_token) REFERENCES executions(id,claim_token),
  FOREIGN KEY(execution_id,goal_hash) REFERENCES executions(id,goal_hash),
  FOREIGN KEY(execution_id,step_run_id) REFERENCES step_runs(execution_id,id),
  CHECK(status NOT IN ('FINISHED','FAILED') OR stopped_confirmed=1)
);
CREATE UNIQUE INDEX one_active_sandbox_job ON sandbox_jobs(execution_id)
  WHERE status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED');
CREATE TRIGGER sandbox_job_identity_immutable
BEFORE UPDATE OF id,execution_id,claim_token,goal_hash,step_run_id,check_id,snapshot_path,container_name,ownership_nonce
ON sandbox_jobs BEGIN SELECT RAISE(ABORT,'sandbox job identity is immutable'); END;
CREATE TRIGGER sandbox_snapshot_immutable BEFORE UPDATE OF snapshot_digest,snapshot_key ON sandbox_jobs
WHEN (OLD.snapshot_digest IS NOT NULL AND NEW.snapshot_digest IS NOT OLD.snapshot_digest) OR (OLD.snapshot_key IS NOT NULL AND NEW.snapshot_key IS NOT OLD.snapshot_key)
BEGIN SELECT RAISE(ABORT,'sandbox snapshot is immutable'); END;
CREATE TRIGGER sandbox_container_immutable BEFORE UPDATE OF container_id ON sandbox_jobs
WHEN OLD.container_id IS NOT NULL AND NEW.container_id IS NOT OLD.container_id
BEGIN SELECT RAISE(ABORT,'sandbox container is immutable'); END;

CREATE TRIGGER sandbox_job_no_reactivation BEFORE UPDATE OF status ON sandbox_jobs
WHEN OLD.status IN ('FINISHED','FAILED','INTERRUPTED') AND NEW.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING')
BEGIN SELECT RAISE(ABORT,'terminal sandbox job cannot be reactivated'); END;
CREATE TRIGGER sandbox_cancel_monotonic BEFORE UPDATE OF cancel_requested ON sandbox_jobs
WHEN OLD.cancel_requested=1 AND NEW.cancel_requested=0
BEGIN SELECT RAISE(ABORT,'sandbox cancellation cannot be revoked'); END;

CREATE UNIQUE INDEX one_unresolved_goal_runtime ON jobs(task_id)
WHERE kind IN ('goal_generate','goal_revise') AND (status IN ('QUEUED','RUNNING') OR (runtime_kind='pi' AND stopped_confirmed=0));
CREATE UNIQUE INDEX one_unresolved_chat_runtime ON jobs(chat_session_id)
WHERE kind='chat' AND (status IN ('QUEUED','RUNNING') OR (runtime_kind='pi' AND stopped_confirmed=0));
CREATE TRIGGER job_runtime_insert_guard BEFORE INSERT ON jobs
WHEN NEW.launch_intent!=0 OR NEW.runtime_identity_json IS NOT NULL OR NEW.stopped_confirmed!=1 OR NEW.cancel_requested!=0
 OR (NEW.runtime_kind='pi' AND NEW.status!='QUEUED')
BEGIN SELECT RAISE(ABORT,'runtime job must begin without a process'); END;
CREATE TRIGGER job_runtime_update_guard BEFORE UPDATE ON jobs
WHEN NEW.runtime_kind!=OLD.runtime_kind OR NEW.kind!=OLD.kind OR NEW.task_id IS NOT OLD.task_id OR NEW.chat_session_id IS NOT OLD.chat_session_id OR NEW.request_json!=OLD.request_json
 OR (OLD.status IN ('SUCCEEDED','FAILED','CANCELLED','INTERRUPTED') AND NEW.status!=OLD.status)
 OR NEW.cancel_requested<OLD.cancel_requested OR NEW.launch_intent<OLD.launch_intent
 OR (OLD.runtime_identity_json IS NOT NULL AND NEW.runtime_identity_json IS NOT OLD.runtime_identity_json)
 OR (NEW.runtime_kind='fixture' AND (NEW.launch_intent!=0 OR NEW.runtime_identity_json IS NOT NULL OR NEW.stopped_confirmed!=1))
 OR (OLD.launch_intent=0 AND NEW.launch_intent=1 AND (NEW.status!='RUNNING' OR NEW.stopped_confirmed!=0 OR OLD.status!='RUNNING' OR NEW.runtime_identity_json IS NOT NULL OR NEW.cancel_requested=1))
 OR (OLD.stopped_confirmed=1 AND NEW.stopped_confirmed=0 AND NOT (OLD.launch_intent=0 AND NEW.launch_intent=1))
 OR (NEW.runtime_identity_json IS NOT NULL AND (NEW.launch_intent!=1 OR coalesce(json_type(NEW.runtime_identity_json),'')!='object'
  OR coalesce(json_type(NEW.runtime_identity_json,'$.pid'),'')!='integer' OR coalesce(json_extract(NEW.runtime_identity_json,'$.pid'),0)<=0
  OR coalesce(json_extract(NEW.runtime_identity_json,'$.processGroup'),0)!=json_extract(NEW.runtime_identity_json,'$.pid')))
 OR (OLD.runtime_identity_json IS NULL AND NEW.runtime_identity_json IS NOT NULL AND (OLD.launch_intent!=1 OR NEW.stopped_confirmed!=0 OR NEW.status!='RUNNING'))
 OR (NEW.runtime_kind='pi' AND NEW.status IN ('SUCCEEDED','FAILED','CANCELLED') AND NEW.stopped_confirmed!=1)
 OR (NEW.runtime_kind='pi' AND NEW.status='SUCCEEDED' AND (NEW.launch_intent!=1 OR NEW.runtime_identity_json IS NULL OR NEW.cancel_requested!=0))
 OR (NEW.runtime_kind='pi' AND NEW.status='CANCELLED' AND NEW.cancel_requested!=1)
BEGIN SELECT RAISE(ABORT,'runtime job fence violated'); END;

CREATE UNIQUE INDEX chat_message_job_role ON chat_messages(job_id,role) WHERE job_id IS NOT NULL;
CREATE INDEX chat_session_updated ON chat_sessions(updated_at DESC,id);
CREATE TRIGGER chat_session_scope_immutable BEFORE UPDATE ON chat_sessions
WHEN NEW.project_id!=OLD.project_id OR NEW.agent_version_id!=OLD.agent_version_id OR NEW.selected_repos_json!=OLD.selected_repos_json OR NEW.created_at!=OLD.created_at OR NEW.scope_hash IS NOT OLD.scope_hash
BEGIN SELECT RAISE(ABORT,'chat scope immutable'); END;
CREATE TRIGGER chat_message_job_insert BEFORE INSERT ON chat_messages
WHEN NEW.job_id IS NULL OR NOT EXISTS(SELECT 1 FROM jobs j WHERE j.id=NEW.job_id AND j.kind='chat' AND j.chat_session_id=NEW.session_id AND j.status='QUEUED')
 OR (NEW.role='user' AND (NEW.status!='completed' OR length(trim(NEW.content))=0))
 OR (NEW.role='assistant' AND (NEW.status!='pending' OR NEW.content!=''))
 OR NEW.role NOT IN ('user','assistant')
BEGIN SELECT RAISE(ABORT,'invalid chat message/job'); END;
CREATE TRIGGER chat_message_immutable BEFORE UPDATE ON chat_messages
WHEN NEW.id!=OLD.id OR NEW.session_id!=OLD.session_id OR NEW.sequence!=OLD.sequence OR NEW.role!=OLD.role OR NEW.job_id IS NOT OLD.job_id OR NEW.created_at!=OLD.created_at
 OR (OLD.role!='assistant' OR OLD.status!='pending')
 OR NEW.status='pending'
 OR (NEW.status='completed' AND (length(trim(NEW.content))=0 OR NOT EXISTS(SELECT 1 FROM jobs j WHERE j.id=NEW.job_id AND j.status='SUCCEEDED' AND j.stopped_confirmed=1)))
 OR (NEW.status!='completed' AND (NEW.content!='' OR NOT EXISTS(SELECT 1 FROM jobs j WHERE j.id=NEW.job_id AND lower(j.status)=NEW.status)))
BEGIN SELECT RAISE(ABORT,'chat message immutable or unconfirmed'); END;

CREATE UNIQUE INDEX step_runtime_session ON step_runs(session_id) WHERE runtime_kind='pi';
CREATE TRIGGER step_runtime_insert_guard BEFORE INSERT ON step_runs
WHEN NEW.runtime_kind!='none' OR NEW.launch_intent!=0 OR NEW.stopped_confirmed!=1
BEGIN SELECT RAISE(ABORT,'step runtime must begin unreserved'); END;
CREATE TRIGGER step_runtime_update_guard BEFORE UPDATE ON step_runs
WHEN NEW.launch_intent<OLD.launch_intent
 OR (OLD.runtime_kind='pi' AND (NEW.runtime_kind!='pi' OR NEW.session_id IS NOT OLD.session_id))
 OR (OLD.runtime_kind='none' AND NEW.runtime_kind='pi' AND (OLD.status!='RUNNING' OR NEW.status!='RUNNING' OR NEW.kind NOT IN ('agent','repair') OR NEW.session_id IS NULL OR NEW.launch_intent!=0 OR NEW.stopped_confirmed!=1 OR NEW.runtime_identity_json IS NOT NULL))
 OR (OLD.runtime_kind='none' AND NEW.runtime_kind='pi' AND NEW.kind='repair' AND NOT EXISTS(
  SELECT 1 FROM executions e JOIN tasks t ON t.id=e.task_id
  WHERE e.id=NEW.execution_id AND e.status='FIXING' AND e.stopped_confirmed=0
  AND t.status='FIXING' AND t.current_goal_id=e.goal_id AND t.effective_goal_id=e.goal_id
  AND e.pending_repair_json IS NOT NULL AND NEW.step_id='@atm-repair' AND NEW.attempt=1
  AND NEW.fix_round=e.fix_rounds AND NEW.fix_round BETWEEN 1 AND json_extract(e.snapshot_json,'$.execution.retryPolicy.maxFixRounds')
  AND NEW.agent_version_id=json_extract(e.snapshot_json,'$.execution.repairAgentVersionId')
  AND EXISTS(SELECT 1 FROM json_each(e.snapshot_json,'$.execution.agents') a
   WHERE json_extract(a.value,'$.agentVersionId')=NEW.agent_version_id
   AND json_extract(a.value,'$.toolPolicyId')='00000000-0000-4000-8000-000000000011')
 ))
 OR (NEW.runtime_kind='none' AND (NEW.launch_intent!=0 OR NEW.stopped_confirmed!=1))
 OR (OLD.launch_intent=0 AND NEW.launch_intent=1 AND (OLD.runtime_kind!='pi' OR OLD.status!='RUNNING' OR NEW.status!='RUNNING' OR NEW.stopped_confirmed!=0 OR NEW.runtime_identity_json IS NOT NULL))
 OR (OLD.stopped_confirmed=1 AND NEW.stopped_confirmed=0 AND NOT (OLD.launch_intent=0 AND NEW.launch_intent=1))
 OR (OLD.runtime_kind='pi' AND OLD.runtime_identity_json IS NOT NULL AND NEW.runtime_identity_json IS NOT OLD.runtime_identity_json)
 OR (NEW.runtime_kind='pi' AND NEW.runtime_identity_json IS NOT NULL AND (NEW.launch_intent!=1 OR coalesce(json_type(NEW.runtime_identity_json),'')!='object' OR coalesce(json_type(NEW.runtime_identity_json,'$.pid'),'')!='integer' OR coalesce(json_extract(NEW.runtime_identity_json,'$.pid'),0)<=0 OR coalesce(json_extract(NEW.runtime_identity_json,'$.processGroup'),0)!=json_extract(NEW.runtime_identity_json,'$.pid')))
 OR (NEW.runtime_kind='pi' AND OLD.runtime_identity_json IS NULL AND NEW.runtime_identity_json IS NOT NULL AND (OLD.launch_intent!=1 OR OLD.status!='RUNNING' OR NEW.status!='RUNNING' OR NEW.stopped_confirmed!=0))
 OR (OLD.runtime_kind='pi' AND OLD.status IN ('PASSED','FAILED','BLOCKED','CANCELLED','SKIPPED') AND (NEW.status!=OLD.status OR NEW.failure_reason IS NOT OLD.failure_reason OR NEW.finished_at IS NOT OLD.finished_at OR NEW.exit_code IS NOT OLD.exit_code OR NEW.started_at IS NOT OLD.started_at))
 OR (NEW.runtime_kind='pi' AND NEW.status IN ('PASSED','FAILED','BLOCKED','CANCELLED','SKIPPED') AND NEW.stopped_confirmed!=1)
 OR (NEW.runtime_kind='pi' AND NEW.status='PASSED' AND (NEW.launch_intent!=1 OR NEW.runtime_identity_json IS NULL))
BEGIN SELECT RAISE(ABORT,'step runtime fence violated'); END;

CREATE TRIGGER step_runtime_no_delete BEFORE DELETE ON step_runs
WHEN OLD.runtime_kind='pi'
BEGIN SELECT RAISE(ABORT,'real step runtime history immutable'); END;
CREATE TRIGGER execution_step_stop_guard BEFORE UPDATE OF status,stopped_confirmed ON executions
WHEN NEW.stopped_confirmed=1 AND EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=OLD.id AND s.runtime_kind='pi' AND (s.status='RUNNING' OR s.stopped_confirmed=0))
BEGIN SELECT RAISE(ABORT,'execution step stop unconfirmed'); END;
CREATE TRIGGER repo_lock_step_stop_guard BEFORE DELETE ON repo_locks
WHEN EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=OLD.execution_id AND s.runtime_kind='pi' AND (s.status='RUNNING' OR s.stopped_confirmed=0))
BEGIN SELECT RAISE(ABORT,'repo lock step stop unconfirmed'); END;
-- Durable reservation of a workflow check attempt; only the trusted coordinator
-- can reserve it. Active sandbox jobs retain execution and repo-lock fences.
CREATE UNIQUE INDEX check_step_runtime_session ON step_runs(session_id) WHERE kind='check' AND session_id IS NOT NULL;
CREATE TRIGGER check_step_reservation_guard BEFORE UPDATE OF session_id ON step_runs
WHEN OLD.kind='check' AND ((OLD.session_id IS NOT NULL AND NEW.session_id IS NOT OLD.session_id)
 OR (OLD.session_id IS NULL AND NEW.session_id IS NOT NULL AND (OLD.status!='RUNNING' OR NEW.status!='RUNNING')))
BEGIN SELECT RAISE(ABORT,'check step reservation immutable'); END;
CREATE TRIGGER check_step_terminal_guard BEFORE UPDATE ON step_runs
WHEN OLD.kind='check' AND OLD.session_id IS NOT NULL AND (
 (OLD.status IN ('PASSED','FAILED','BLOCKED','CANCELLED','SKIPPED') AND (NEW.status!=OLD.status OR NEW.failure_reason IS NOT OLD.failure_reason OR NEW.finished_at IS NOT OLD.finished_at))
 OR (NEW.status IN ('PASSED','FAILED','BLOCKED','CANCELLED','SKIPPED') AND EXISTS(SELECT 1 FROM sandbox_jobs j WHERE j.step_run_id=OLD.id AND (j.stopped_confirmed=0 OR j.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED'))))
 OR (NEW.status='PASSED' AND NOT EXISTS(SELECT 1 FROM sandbox_jobs j WHERE j.step_run_id=OLD.id AND j.status='FINISHED' AND j.stopped_confirmed=1 AND j.exit_code=0 AND j.truncated=0 AND j.stdout_hash IS NOT NULL AND j.stderr_hash IS NOT NULL AND j.error_code IS NULL)))
BEGIN SELECT RAISE(ABORT,'check step result proof required'); END;
CREATE TRIGGER execution_sandbox_stop_guard BEFORE UPDATE OF status,stopped_confirmed ON executions
WHEN NEW.stopped_confirmed=1 AND (EXISTS(SELECT 1 FROM sandbox_jobs j WHERE j.execution_id=OLD.id AND (j.stopped_confirmed=0 OR j.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED')))
 OR EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=OLD.id AND s.kind='check' AND s.session_id IS NOT NULL AND s.status='RUNNING'))
BEGIN SELECT RAISE(ABORT,'sandbox or check step stop unconfirmed'); END;
CREATE TRIGGER repo_lock_sandbox_stop_guard BEFORE DELETE ON repo_locks
WHEN EXISTS(SELECT 1 FROM sandbox_jobs j WHERE j.execution_id=OLD.execution_id AND (j.stopped_confirmed=0 OR j.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED')))
 OR EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=OLD.execution_id AND s.kind='check' AND s.session_id IS NOT NULL AND s.status='RUNNING')
BEGIN SELECT RAISE(ABORT,'sandbox or check step stop unconfirmed'); END;

CREATE UNIQUE INDEX execution_coordinator_token ON executions(coordinator_token) WHERE coordinator_token IS NOT NULL;
CREATE TRIGGER execution_coordinator_reservation BEFORE UPDATE OF coordinator_token ON executions
WHEN (OLD.coordinator_token IS NOT NULL AND NEW.coordinator_token IS NOT OLD.coordinator_token)
 OR (OLD.coordinator_token IS NULL AND NEW.coordinator_token IS NOT NULL AND OLD.status NOT IN ('PREPARING','STOPPING'))
BEGIN SELECT RAISE(ABORT,'execution coordinator reservation immutable'); END;

CREATE TRIGGER repo_base_manifest_guard BEFORE UPDATE OF base_manifest_json,base_manifest_hash ON execution_repositories
WHEN (NEW.base_manifest_json IS NULL)!=(NEW.base_manifest_hash IS NULL)
 OR (OLD.base_manifest_json IS NOT NULL AND (NEW.base_manifest_json IS NOT OLD.base_manifest_json OR NEW.base_manifest_hash IS NOT OLD.base_manifest_hash))
 OR (OLD.base_manifest_json IS NULL AND NEW.base_manifest_json IS NOT NULL AND (OLD.provisioning_status!='PENDING' OR NEW.provisioning_status!='CREATED'))
BEGIN SELECT RAISE(ABORT,'repository baseline manifest immutable'); END;
CREATE TRIGGER repo_base_manifest_insert_guard BEFORE INSERT ON execution_repositories
WHEN NEW.base_manifest_json IS NOT NULL OR NEW.base_manifest_hash IS NOT NULL
BEGIN SELECT RAISE(ABORT,'repository baseline requires provisioning proof'); END;
CREATE TRIGGER artifact_bytes_immutable BEFORE UPDATE ON artifacts
BEGIN SELECT RAISE(ABORT,'artifact metadata immutable'); END;
CREATE TRIGGER evidence_no_update BEFORE UPDATE ON evidence
BEGIN SELECT RAISE(ABORT,'evidence immutable'); END;
CREATE TRIGGER evidence_no_delete BEFORE DELETE ON evidence
BEGIN SELECT RAISE(ABORT,'evidence immutable'); END;
CREATE TRIGGER criterion_evidence_no_update BEFORE UPDATE ON criterion_evidence
BEGIN SELECT RAISE(ABORT,'criterion evidence immutable'); END;
CREATE TRIGGER criterion_evidence_no_delete BEFORE DELETE ON criterion_evidence
BEGIN SELECT RAISE(ABORT,'criterion evidence immutable'); END;
CREATE TRIGGER acceptance_no_update BEFORE UPDATE ON manual_acceptances
BEGIN SELECT RAISE(ABORT,'acceptance immutable'); END;
CREATE TRIGGER acceptance_no_delete BEFORE DELETE ON manual_acceptances
BEGIN SELECT RAISE(ABORT,'acceptance immutable'); END;
-- Application verifies exact bytes before this transaction; enforce the durable decision fence.
CREATE TRIGGER acceptance_insert_gate BEFORE INSERT ON manual_acceptances
WHEN NOT EXISTS(
 SELECT 1 FROM executions e JOIN tasks t ON t.id=e.task_id
 WHERE e.id=NEW.execution_id AND e.goal_hash=NEW.goal_hash
 AND e.status='AWAITING_ACCEPTANCE' AND e.stopped_confirmed=1
 AND e.candidate_digest=NEW.evidence_digest AND length(e.candidate_digest)=64
 AND e.workspace_digest IS NOT NULL AND length(e.workspace_digest)=64
 AND t.status='AWAITING_ACCEPTANCE' AND t.current_goal_id=e.goal_id AND t.effective_goal_id=e.goal_id
) OR EXISTS(SELECT 1 FROM manual_acceptances d WHERE d.execution_id=NEW.execution_id AND d.evidence_digest=NEW.evidence_digest)
BEGIN SELECT RAISE(ABORT,'acceptance requires the exact frozen candidate'); END;

CREATE TRIGGER execution_completion_gate BEFORE UPDATE OF status ON executions
WHEN NEW.status='COMPLETED' AND OLD.status!='COMPLETED' AND (
 NEW.stopped_confirmed!=1 OR NEW.candidate_digest IS NULL OR length(NEW.candidate_digest)!=64
 OR NEW.workspace_digest IS NULL OR length(NEW.workspace_digest)!=64
 OR NOT EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=NEW.id AND s.kind='verify_goal' AND s.status='PASSED' AND s.stopped_confirmed=1
 AND NOT EXISTS(SELECT 1 FROM step_runs n WHERE n.execution_id=s.execution_id AND n.step_id=s.step_id AND (n.fix_round>s.fix_round OR (n.fix_round=s.fix_round AND n.attempt>s.attempt))))
 OR ((json_extract(NEW.snapshot_json,'$.execution.manualAcceptance')=1 OR EXISTS(SELECT 1 FROM goal_criteria c WHERE c.goal_id=NEW.goal_id AND c.required=1 AND c.method!='command'))
 AND NOT EXISTS(SELECT 1 FROM manual_acceptances d WHERE d.execution_id=NEW.id AND d.goal_hash=NEW.goal_hash AND d.evidence_digest=NEW.candidate_digest AND d.decision='accept'))
)
BEGIN SELECT RAISE(ABORT,'completion requires the verified candidate and decision'); END;

CREATE TRIGGER accepted_evidence_frozen BEFORE INSERT ON evidence
WHEN NEW.type!='manual' AND EXISTS(SELECT 1 FROM manual_acceptances d WHERE d.execution_id=NEW.execution_id AND d.decision='accept')
BEGIN SELECT RAISE(ABORT,'automated evidence frozen after acceptance'); END;

CREATE TRIGGER sandbox_recovery_phase_immutable BEFORE UPDATE OF interrupted_from ON sandbox_jobs
WHEN (OLD.interrupted_from IS NOT NULL AND NEW.interrupted_from IS NOT OLD.interrupted_from)
 OR (OLD.interrupted_from IS NULL AND NEW.interrupted_from IS NOT NULL AND (NEW.status!='INTERRUPTED' OR NEW.interrupted_from!=OLD.status))
BEGIN SELECT RAISE(ABORT,'sandbox interrupted phase immutable'); END;

CREATE TRIGGER coordinator_release_gate BEFORE UPDATE OF coordinator_released ON executions
WHEN (OLD.coordinator_released=0 AND NEW.coordinator_released=1 AND (NEW.status NOT IN ('BLOCKED','AWAITING_ACCEPTANCE') OR NEW.stopped_confirmed!=1))
 OR (OLD.coordinator_released=1 AND NEW.coordinator_released=0 AND (OLD.status!='BLOCKED' OR OLD.stopped_confirmed!=1 OR OLD.pending_repair_json IS NULL OR NEW.status!='FIXING' OR NEW.stopped_confirmed!=0))
BEGIN SELECT RAISE(ABORT,'coordinator release and repair claim fence'); END;

CREATE TRIGGER retry_baseline_immutable BEFORE UPDATE OF mutation_baseline,retry_not_before ON step_runs
WHEN (OLD.mutation_baseline IS NOT NULL AND NEW.mutation_baseline IS NOT OLD.mutation_baseline)
 OR (OLD.mutation_baseline IS NULL AND NEW.mutation_baseline IS NOT NULL AND (OLD.status!='RUNNING' OR OLD.runtime_kind!='none' OR NEW.runtime_kind!='pi'))
 OR NEW.retry_not_before IS NOT OLD.retry_not_before
BEGIN SELECT RAISE(ABORT,'retry attempt baseline/deadline immutable'); END;
-- Durable intent before removing any retained, known-stopped workspace.
CREATE TABLE workspace_cleanup_intents (
 execution_id TEXT PRIMARY KEY REFERENCES executions(id),
 execution_revision INTEGER NOT NULL CHECK(execution_revision>0),
 request_hash TEXT NOT NULL CHECK(length(request_hash)=64),
 root_key TEXT NOT NULL,
 dirty_repositories_json TEXT NOT NULL CHECK(json_valid(dirty_repositories_json)),
 status TEXT NOT NULL CHECK(status IN ('PENDING','REMOVED')),
 created_at TEXT NOT NULL, removed_at TEXT
);
CREATE TRIGGER workspace_cleanup_insert_gate BEFORE INSERT ON workspace_cleanup_intents
WHEN NEW.status!='PENDING' OR NEW.removed_at IS NOT NULL OR NOT EXISTS(
 SELECT 1 FROM executions e WHERE e.id=NEW.execution_id AND e.revision=NEW.execution_revision
 AND e.status IN ('COMPLETED','FAILED','STOPPED') AND e.stopped_confirmed=1
 AND NOT EXISTS(SELECT 1 FROM repo_locks l WHERE l.execution_id=e.id)
 AND NOT EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=e.id AND (s.status='RUNNING' OR s.stopped_confirmed=0))
 AND NOT EXISTS(SELECT 1 FROM sandbox_jobs j WHERE j.execution_id=e.id AND (j.stopped_confirmed=0 OR j.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING','INTERRUPTED')))
)
BEGIN SELECT RAISE(ABORT,'cleanup requires a known-stopped terminal execution'); END;
CREATE TRIGGER workspace_cleanup_update_gate BEFORE UPDATE ON workspace_cleanup_intents
WHEN NEW.execution_id IS NOT OLD.execution_id OR NEW.execution_revision!=OLD.execution_revision
 OR NEW.request_hash IS NOT OLD.request_hash OR NEW.root_key IS NOT OLD.root_key
 OR NEW.dirty_repositories_json IS NOT OLD.dirty_repositories_json OR NEW.created_at IS NOT OLD.created_at
 OR OLD.status!='PENDING' OR NEW.status!='REMOVED' OR NEW.removed_at IS NULL
 OR NOT EXISTS(SELECT 1 FROM executions e WHERE e.id=NEW.execution_id AND e.revision=NEW.execution_revision AND e.status IN ('COMPLETED','FAILED','STOPPED') AND e.stopped_confirmed=1)
 OR EXISTS(SELECT 1 FROM execution_repositories r WHERE r.execution_id=NEW.execution_id AND r.provisioning_status!='REMOVED')
BEGIN SELECT RAISE(ABORT,'cleanup intent is immutable'); END;
CREATE TRIGGER workspace_cleanup_no_delete BEFORE DELETE ON workspace_cleanup_intents
BEGIN SELECT RAISE(ABORT,'cleanup intent history immutable'); END;
