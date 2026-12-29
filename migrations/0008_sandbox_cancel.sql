-- Cancellation is a durable request, not proof the container stopped.
ALTER TABLE sandbox_jobs ADD COLUMN cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0,1));
CREATE TRIGGER sandbox_job_no_reactivation BEFORE UPDATE OF status ON sandbox_jobs
WHEN OLD.status IN ('FINISHED','FAILED','INTERRUPTED') AND NEW.status IN ('PREPARING','SNAPSHOT_READY','CREATING','CREATED','RUNNING')
BEGIN SELECT RAISE(ABORT,'terminal sandbox job cannot be reactivated'); END;
CREATE TRIGGER sandbox_cancel_monotonic BEFORE UPDATE OF cancel_requested ON sandbox_jobs
WHEN OLD.cancel_requested=1 AND NEW.cancel_requested=0
BEGIN SELECT RAISE(ABORT,'sandbox cancellation cannot be revoked'); END;
