-- Session scope is immutable. Pending assistant output is never reported completed.
ALTER TABLE chat_sessions ADD COLUMN scope_hash TEXT CHECK(scope_hash IS NULL OR length(scope_hash)=64);
ALTER TABLE chat_messages ADD COLUMN status TEXT NOT NULL DEFAULT 'completed' CHECK(status IN ('pending','completed','failed','cancelled','interrupted'));
ALTER TABLE chat_messages ADD COLUMN job_id TEXT REFERENCES jobs(id);
CREATE UNIQUE INDEX chat_message_job_role ON chat_messages(job_id,role) WHERE job_id IS NOT NULL;
CREATE INDEX chat_session_updated ON chat_sessions(updated_at DESC,id);
CREATE TRIGGER chat_session_scope_immutable BEFORE UPDATE ON chat_sessions
WHEN NEW.project_id!=OLD.project_id OR NEW.agent_version_id!=OLD.agent_version_id OR NEW.selected_repos_json!=OLD.selected_repos_json OR NEW.created_at!=OLD.created_at OR NEW.scope_hash IS NOT OLD.scope_hash
BEGIN SELECT RAISE(ABORT,'chat scope immutable'); END;
CREATE TRIGGER chat_message_job_insert BEFORE INSERT ON chat_messages
WHEN NEW.job_id IS NULL OR NOT EXISTS(SELECT 1 FROM jobs j WHERE j.id=NEW.job_id AND j.kind='chat' AND j.chat_session_id=NEW.session_id AND j.status='QUEUED')
 OR (NEW.role='user' AND (NEW.status!='completed' OR length(trim(NEW.content))=0))
 OR (NEW.role='assistant' AND (NEW.status!='pending' OR NEW.content!=''))
 OR NEW.role NOT IN ('user','assistant')
BEGIN SELECT RAISE(ABORT,'invalid chat message/job'); END;
CREATE TRIGGER chat_message_immutable BEFORE UPDATE ON chat_messages
WHEN NEW.id!=OLD.id OR NEW.session_id!=OLD.session_id OR NEW.sequence!=OLD.sequence OR NEW.role!=OLD.role OR NEW.job_id IS NOT OLD.job_id OR NEW.created_at!=OLD.created_at
 OR (OLD.role!='assistant' OR OLD.status!='pending')
 OR NEW.status='pending'
 OR (NEW.status='completed' AND (length(trim(NEW.content))=0 OR NOT EXISTS(SELECT 1 FROM jobs j WHERE j.id=NEW.job_id AND j.status='SUCCEEDED' AND j.stopped_confirmed=1)))
 OR (NEW.status!='completed' AND (NEW.content!='' OR NOT EXISTS(SELECT 1 FROM jobs j WHERE j.id=NEW.job_id AND lower(j.status)=NEW.status)))
BEGIN SELECT RAISE(ABORT,'chat message immutable or unconfirmed'); END;
