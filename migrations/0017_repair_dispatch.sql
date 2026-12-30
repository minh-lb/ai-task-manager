-- Idle repair cannot reacquire a run until the prior coordinator has drained.
ALTER TABLE executions ADD COLUMN coordinator_released INTEGER NOT NULL DEFAULT 0 CHECK(coordinator_released IN (0,1));
CREATE TRIGGER coordinator_release_gate BEFORE UPDATE OF coordinator_released ON executions
WHEN (OLD.coordinator_released=0 AND NEW.coordinator_released=1 AND (NEW.status NOT IN ('BLOCKED','AWAITING_ACCEPTANCE') OR NEW.stopped_confirmed!=1))
 OR (OLD.coordinator_released=1 AND NEW.coordinator_released=0 AND (OLD.status!='BLOCKED' OR OLD.stopped_confirmed!=1 OR OLD.pending_repair_json IS NULL OR NEW.status!='FIXING' OR NEW.stopped_confirmed!=0))
BEGIN SELECT RAISE(ABORT,'coordinator release and repair claim fence'); END;
