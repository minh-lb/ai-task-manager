-- Application verifies exact bytes before this transaction; enforce the durable decision fence.
CREATE TRIGGER acceptance_insert_gate BEFORE INSERT ON manual_acceptances
WHEN NOT EXISTS(
 SELECT 1 FROM executions e JOIN tasks t ON t.id=e.task_id
 WHERE e.id=NEW.execution_id AND e.goal_hash=NEW.goal_hash
 AND e.status='AWAITING_ACCEPTANCE' AND e.stopped_confirmed=1
 AND e.candidate_digest=NEW.evidence_digest AND length(e.candidate_digest)=64
 AND e.workspace_digest IS NOT NULL AND length(e.workspace_digest)=64
 AND t.status='AWAITING_ACCEPTANCE' AND t.current_goal_id=e.goal_id AND t.effective_goal_id=e.goal_id
) OR EXISTS(SELECT 1 FROM manual_acceptances d WHERE d.execution_id=NEW.execution_id AND d.evidence_digest=NEW.evidence_digest)
BEGIN SELECT RAISE(ABORT,'acceptance requires the exact frozen candidate'); END;

CREATE TRIGGER execution_completion_gate BEFORE UPDATE OF status ON executions
WHEN NEW.status='COMPLETED' AND OLD.status!='COMPLETED' AND (
 NEW.stopped_confirmed!=1 OR NEW.candidate_digest IS NULL OR length(NEW.candidate_digest)!=64
 OR NEW.workspace_digest IS NULL OR length(NEW.workspace_digest)!=64
 OR NOT EXISTS(SELECT 1 FROM step_runs s WHERE s.execution_id=NEW.id AND s.kind='verify_goal' AND s.status='PASSED' AND s.stopped_confirmed=1
 AND NOT EXISTS(SELECT 1 FROM step_runs n WHERE n.execution_id=s.execution_id AND n.step_id=s.step_id AND (n.fix_round>s.fix_round OR (n.fix_round=s.fix_round AND n.attempt>s.attempt))))
 OR ((json_extract(NEW.snapshot_json,'$.execution.manualAcceptance')=1 OR EXISTS(SELECT 1 FROM goal_criteria c WHERE c.goal_id=NEW.goal_id AND c.required=1 AND c.method!='command'))
 AND NOT EXISTS(SELECT 1 FROM manual_acceptances d WHERE d.execution_id=NEW.id AND d.goal_hash=NEW.goal_hash AND d.evidence_digest=NEW.candidate_digest AND d.decision='accept'))
)
BEGIN SELECT RAISE(ABORT,'completion requires the verified candidate and decision'); END;

CREATE TRIGGER accepted_evidence_frozen BEFORE INSERT ON evidence
WHEN NEW.type!='manual' AND EXISTS(SELECT 1 FROM manual_acceptances d WHERE d.execution_id=NEW.execution_id AND d.decision='accept')
BEGIN SELECT RAISE(ABORT,'automated evidence frozen after acceptance'); END;
