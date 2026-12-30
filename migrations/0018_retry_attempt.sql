ALTER TABLE step_runs ADD COLUMN mutation_baseline INTEGER CHECK(mutation_baseline IS NULL OR mutation_baseline>=0);
ALTER TABLE step_runs ADD COLUMN retry_not_before TEXT;
CREATE TRIGGER retry_baseline_immutable BEFORE UPDATE OF mutation_baseline,retry_not_before ON step_runs
WHEN (OLD.mutation_baseline IS NOT NULL AND NEW.mutation_baseline IS NOT OLD.mutation_baseline)
 OR (OLD.mutation_baseline IS NULL AND NEW.mutation_baseline IS NOT NULL AND (OLD.status!='RUNNING' OR OLD.runtime_kind!='none' OR NEW.runtime_kind!='pi'))
 OR NEW.retry_not_before IS NOT OLD.retry_not_before
BEGIN SELECT RAISE(ABORT,'retry attempt baseline/deadline immutable'); END;
