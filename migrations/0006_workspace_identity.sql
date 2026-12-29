-- No broker may open an old CREATED row without the exact manager-owned root identity.
ALTER TABLE execution_repositories ADD COLUMN workspace_key TEXT;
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
ALTER TABLE executions ADD COLUMN broker_written_bytes INTEGER NOT NULL DEFAULT 0 CHECK(broker_written_bytes BETWEEN 0 AND 1073741824);
ALTER TABLE executions ADD COLUMN broker_mutations INTEGER NOT NULL DEFAULT 0 CHECK(broker_mutations BETWEEN 0 AND 100000);
