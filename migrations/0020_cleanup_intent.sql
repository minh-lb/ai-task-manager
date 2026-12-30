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
