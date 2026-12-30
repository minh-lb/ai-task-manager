-- Only one coordinator invocation may own an execution claim in a manager
-- lifetime. Startup recovery retains the old reservation, never resumes it.
ALTER TABLE executions ADD COLUMN coordinator_token TEXT;
CREATE UNIQUE INDEX execution_coordinator_token ON executions(coordinator_token) WHERE coordinator_token IS NOT NULL;
CREATE TRIGGER execution_coordinator_reservation BEFORE UPDATE OF coordinator_token ON executions
WHEN (OLD.coordinator_token IS NOT NULL AND NEW.coordinator_token IS NOT OLD.coordinator_token)
 OR (OLD.coordinator_token IS NULL AND NEW.coordinator_token IS NOT NULL AND OLD.status NOT IN ('PREPARING','STOPPING'))
BEGIN SELECT RAISE(ABORT,'execution coordinator reservation immutable'); END;
