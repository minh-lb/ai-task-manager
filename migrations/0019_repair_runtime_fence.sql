-- Permit only the exact designated current-round repair to reserve a supervised Pi runtime.
DROP TRIGGER step_runtime_update_guard;
CREATE TRIGGER step_runtime_update_guard BEFORE UPDATE ON step_runs
WHEN NEW.launch_intent<OLD.launch_intent
 OR (OLD.runtime_kind='pi' AND (NEW.runtime_kind!='pi' OR NEW.session_id IS NOT OLD.session_id))
 OR (OLD.runtime_kind='none' AND NEW.runtime_kind='pi' AND (OLD.status!='RUNNING' OR NEW.status!='RUNNING' OR NEW.kind NOT IN ('agent','repair') OR NEW.session_id IS NULL OR NEW.launch_intent!=0 OR NEW.stopped_confirmed!=1 OR NEW.runtime_identity_json IS NOT NULL))
 OR (OLD.runtime_kind='none' AND NEW.runtime_kind='pi' AND NEW.kind='repair' AND NOT EXISTS(
  SELECT 1 FROM executions e JOIN tasks t ON t.id=e.task_id
  WHERE e.id=NEW.execution_id AND e.status='FIXING' AND e.stopped_confirmed=0
  AND t.status='FIXING' AND t.current_goal_id=e.goal_id AND t.effective_goal_id=e.goal_id
  AND e.pending_repair_json IS NOT NULL AND NEW.step_id='@atm-repair' AND NEW.attempt=1
  AND NEW.fix_round=e.fix_rounds AND NEW.fix_round BETWEEN 1 AND json_extract(e.snapshot_json,'$.execution.retryPolicy.maxFixRounds')
  AND NEW.agent_version_id=json_extract(e.snapshot_json,'$.execution.repairAgentVersionId')
  AND EXISTS(SELECT 1 FROM json_each(e.snapshot_json,'$.execution.agents') a
   WHERE json_extract(a.value,'$.agentVersionId')=NEW.agent_version_id
   AND json_extract(a.value,'$.toolPolicyId')='00000000-0000-4000-8000-000000000011')
 ))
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
