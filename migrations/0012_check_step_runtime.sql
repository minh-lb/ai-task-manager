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
