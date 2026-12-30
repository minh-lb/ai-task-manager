-- Trusted Agent runtime ownership; existing non-runtime fixture rows remain readable.
ALTER TABLE step_runs ADD COLUMN runtime_kind TEXT NOT NULL DEFAULT 'none' CHECK(runtime_kind IN ('none','pi'));
ALTER TABLE step_runs ADD COLUMN launch_intent INTEGER NOT NULL DEFAULT 0 CHECK(launch_intent IN (0,1));
ALTER TABLE step_runs ADD COLUMN stopped_confirmed INTEGER NOT NULL DEFAULT 1 CHECK(stopped_confirmed IN (0,1));
CREATE UNIQUE INDEX step_runtime_session ON step_runs(session_id) WHERE runtime_kind='pi';
CREATE TRIGGER step_runtime_insert_guard BEFORE INSERT ON step_runs
WHEN NEW.runtime_kind!='none' OR NEW.launch_intent!=0 OR NEW.stopped_confirmed!=1
BEGIN SELECT RAISE(ABORT,'step runtime must begin unreserved'); END;
CREATE TRIGGER step_runtime_update_guard BEFORE UPDATE ON step_runs
WHEN NEW.launch_intent<OLD.launch_intent
 OR (OLD.runtime_kind='pi' AND (NEW.runtime_kind!='pi' OR NEW.session_id IS NOT OLD.session_id))
 OR (OLD.runtime_kind='none' AND NEW.runtime_kind='pi' AND (OLD.status!='RUNNING' OR NEW.status!='RUNNING' OR NEW.kind!='agent' OR NEW.session_id IS NULL OR NEW.launch_intent!=0 OR NEW.stopped_confirmed!=1 OR NEW.runtime_identity_json IS NOT NULL))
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
