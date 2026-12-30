ALTER TABLE sandbox_jobs ADD COLUMN interrupted_from TEXT CHECK(interrupted_from IS NULL OR interrupted_from IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING'));
CREATE TRIGGER sandbox_recovery_phase_immutable BEFORE UPDATE OF interrupted_from ON sandbox_jobs
WHEN (OLD.interrupted_from IS NOT NULL AND NEW.interrupted_from IS NOT OLD.interrupted_from)
 OR (OLD.interrupted_from IS NULL AND NEW.interrupted_from IS NOT NULL AND (NEW.status!='INTERRUPTED' OR NEW.interrupted_from!=OLD.status))
BEGIN SELECT RAISE(ABORT,'sandbox interrupted phase immutable'); END;
