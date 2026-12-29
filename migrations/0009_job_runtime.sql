-- Real provider jobs carry durable launch intent and actual process identity.
-- Legacy development fixtures never have a process.
ALTER TABLE jobs ADD COLUMN runtime_kind TEXT NOT NULL DEFAULT 'fixture' CHECK(runtime_kind IN ('fixture','pi'));
ALTER TABLE jobs ADD COLUMN cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0,1));
ALTER TABLE jobs ADD COLUMN launch_intent INTEGER NOT NULL DEFAULT 0 CHECK(launch_intent IN (0,1));
ALTER TABLE jobs ADD COLUMN runtime_identity_json TEXT CHECK(runtime_identity_json IS NULL OR json_valid(runtime_identity_json));
ALTER TABLE jobs ADD COLUMN stopped_confirmed INTEGER NOT NULL DEFAULT 1 CHECK(stopped_confirmed IN (0,1));
CREATE UNIQUE INDEX one_unresolved_goal_runtime ON jobs(task_id)
WHERE kind IN ('goal_generate','goal_revise') AND (status IN ('QUEUED','RUNNING') OR (runtime_kind='pi' AND stopped_confirmed=0));
CREATE UNIQUE INDEX one_unresolved_chat_runtime ON jobs(chat_session_id)
WHERE kind='chat' AND (status IN ('QUEUED','RUNNING') OR (runtime_kind='pi' AND stopped_confirmed=0));
CREATE TRIGGER job_runtime_insert_guard BEFORE INSERT ON jobs
WHEN NEW.launch_intent!=0 OR NEW.runtime_identity_json IS NOT NULL OR NEW.stopped_confirmed!=1 OR NEW.cancel_requested!=0
 OR (NEW.runtime_kind='pi' AND NEW.status!='QUEUED')
BEGIN SELECT RAISE(ABORT,'runtime job must begin without a process'); END;
CREATE TRIGGER job_runtime_update_guard BEFORE UPDATE ON jobs
WHEN NEW.runtime_kind!=OLD.runtime_kind OR NEW.kind!=OLD.kind OR NEW.task_id IS NOT OLD.task_id OR NEW.chat_session_id IS NOT OLD.chat_session_id OR NEW.request_json!=OLD.request_json
 OR (OLD.status IN ('SUCCEEDED','FAILED','CANCELLED','INTERRUPTED') AND NEW.status!=OLD.status)
 OR NEW.cancel_requested<OLD.cancel_requested OR NEW.launch_intent<OLD.launch_intent
 OR (OLD.runtime_identity_json IS NOT NULL AND NEW.runtime_identity_json IS NOT OLD.runtime_identity_json)
 OR (NEW.runtime_kind='fixture' AND (NEW.launch_intent!=0 OR NEW.runtime_identity_json IS NOT NULL OR NEW.stopped_confirmed!=1))
 OR (OLD.launch_intent=0 AND NEW.launch_intent=1 AND (NEW.status!='RUNNING' OR NEW.stopped_confirmed!=0 OR OLD.status!='RUNNING' OR NEW.runtime_identity_json IS NOT NULL OR NEW.cancel_requested=1))
 OR (OLD.stopped_confirmed=1 AND NEW.stopped_confirmed=0 AND NOT (OLD.launch_intent=0 AND NEW.launch_intent=1))
 OR (NEW.runtime_identity_json IS NOT NULL AND (NEW.launch_intent!=1 OR coalesce(json_type(NEW.runtime_identity_json),'')!='object'
  OR coalesce(json_type(NEW.runtime_identity_json,'$.pid'),'')!='integer' OR coalesce(json_extract(NEW.runtime_identity_json,'$.pid'),0)<=0
  OR coalesce(json_extract(NEW.runtime_identity_json,'$.processGroup'),0)!=json_extract(NEW.runtime_identity_json,'$.pid')))
 OR (OLD.runtime_identity_json IS NULL AND NEW.runtime_identity_json IS NOT NULL AND (OLD.launch_intent!=1 OR NEW.stopped_confirmed!=0 OR NEW.status!='RUNNING'))
 OR (NEW.runtime_kind='pi' AND NEW.status IN ('SUCCEEDED','FAILED','CANCELLED') AND NEW.stopped_confirmed!=1)
 OR (NEW.runtime_kind='pi' AND NEW.status='SUCCEEDED' AND (NEW.launch_intent!=1 OR NEW.runtime_identity_json IS NULL OR NEW.cancel_requested!=0))
 OR (NEW.runtime_kind='pi' AND NEW.status='CANCELLED' AND NEW.cancel_requested!=1)
BEGIN SELECT RAISE(ABORT,'runtime job fence violated'); END;
