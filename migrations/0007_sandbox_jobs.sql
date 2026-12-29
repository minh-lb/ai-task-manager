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
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT,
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
