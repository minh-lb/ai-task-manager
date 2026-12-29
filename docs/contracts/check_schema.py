"""Executable checks for the design schema; not production authorization tests."""
import sqlite3
from pathlib import Path

db = sqlite3.connect(":memory:")
db.executescript(Path(__file__).with_name("schema.sql").read_text())
now = "2026-01-01T00:00:00Z"
digest = "a" * 64
def execute(sql, args=()):
    return db.execute(sql, args)
def rejects(name, sql, args=()):
    try:
        execute(sql, args)
    except sqlite3.IntegrityError:
        print("PASS:", name)
    else:
        raise AssertionError(name + " unexpectedly allowed")

execute("INSERT INTO projects(id,name,created_at,updated_at) VALUES ('p','project',?,?)",(now,now))
execute("INSERT INTO projects(id,name,created_at,updated_at) VALUES ('p2','other',?,?)",(now,now))
for rid,project,root,common in [('r1','p','/repo1','/repo1/.git'),('r2','p','/repo2','/repo2/.git'),('r3','p2','/repo1','/repo1/.git')]:
    execute("INSERT INTO repositories(id,project_id,name,canonical_path,common_dir_key,default_branch,created_at,updated_at) VALUES (?,?,?,?,?,'main',?,?)",(rid,project,rid,root,common,now,now))
execute("INSERT INTO agents(id,name,created_at,updated_at) VALUES ('a','Developer',?,?)",(now,now))
execute("INSERT INTO agent_versions(id,agent_id,version,config_json,content_hash,created_at) VALUES ('av','a',1,'{}',?,?)",(digest,now))
execute("INSERT INTO tasks(id,project_id,title,instructions,mode,agent_version_id,status,created_at,updated_at) VALUES ('t','p','Task','Do work','single_agent','av','AWAITING_APPROVAL',?,?)",(now,now))
execute("INSERT INTO task_repositories VALUES ('t','p','r1')")
execute("INSERT INTO task_repositories VALUES ('t','p','r2')")
rejects("foreign-project repository", "INSERT INTO task_repositories VALUES ('t','p','r3')")
execute("INSERT INTO goal_versions(id,task_id,version,content_json,content_hash,created_at) VALUES ('g','t',1,'{}',?,?)",(digest,now))
execute("UPDATE tasks SET current_goal_id='g' WHERE id='t'")
execute("INSERT INTO goal_criteria(goal_id,criterion_id,method,description,expected,required) VALUES ('g','c1','command','test','0',1)")
q = "INSERT INTO queue_entries(task_id,goal_id,goal_hash,enabled,priority,enqueued_at,not_before) VALUES ('t','g',?,1,1,?,?)"
rejects("enqueue without approval", q,(digest,now,now))
rejects("nonoperator approval", "INSERT INTO goal_approvals VALUES ('t','g',?,'agent',?)",(digest,now))
rejects("wrong goal hash", "INSERT INTO goal_approvals VALUES ('t','g',?,'operator',?)",("b"*64,now))
execute("INSERT INTO goal_approvals VALUES ('t','g',?,'operator',?)",(digest,now))
execute("UPDATE tasks SET effective_goal_id='g',status='QUEUED' WHERE id='t'")
execute(q,(digest,now,now))
rejects("approved goal mutation","UPDATE goal_versions SET content_json='{\"changed\":true}' WHERE id='g'")
rejects("approved criterion mutation","UPDATE goal_criteria SET expected='ignored' WHERE goal_id='g'")
rejects("append criteria after approval","INSERT INTO goal_criteria(goal_id,criterion_id,method,description,expected,required) VALUES ('g','c2','manual','x','yes',1)")
execute("INSERT INTO executions(id,task_id,goal_id,goal_hash,run_number,snapshot_json,status,claim_token,created_at,updated_at) VALUES ('e','t','g',?,1,'{}','PREPARING','token1',?,?)",(digest,now,now))
rejects("duplicate active execution","INSERT INTO executions(id,task_id,goal_id,goal_hash,run_number,snapshot_json,status,claim_token,created_at,updated_at) VALUES ('e2','t','g',?,2,'{}','PREPARING','token2',?,?)",(digest,now,now))
execute("INSERT INTO repo_locks(common_dir_key,execution_id,claim_token,acquired_at) VALUES ('/repo1/.git','e','token1',?)",(now,))
rejects("duplicate physical repo lock","INSERT INTO repo_locks(common_dir_key,execution_id,claim_token,acquired_at) VALUES ('/repo1/.git','e','token1',?)",(now,))
rejects("stop without termination proof","UPDATE executions SET status='STOPPED' WHERE id='e'")
rejects("complete without termination proof","UPDATE executions SET status='COMPLETED' WHERE id='e'")
# Same task but old approved Goal must never be inserted as a new approval.
execute("INSERT INTO goal_versions(id,task_id,version,content_json,content_hash,created_at) VALUES ('g2','t',2,'{}',?,?)",(digest,now))
rejects("approval outside current draft","INSERT INTO goal_approvals VALUES ('t','g2',?,'operator',?)",(digest,now))
rejects("lock must match execution fence","INSERT INTO repo_locks(common_dir_key,execution_id,claim_token,acquired_at) VALUES ('/repo2/.git','e','wrong',?)",(now,))
rejects("acceptance must match execution goal","INSERT INTO manual_acceptances VALUES ('ma','e',?,?,'accept',NULL,'operator',?)",('b'*64,digest,now))
rejects("execution snapshot immutable","UPDATE executions SET snapshot_json=? WHERE id='e'", ('{"replaced":true}',))
execute("INSERT INTO jobs(id,task_id,kind,status,request_json,created_at,updated_at) VALUES ('j','t','goal_generate','RUNNING','{}',?,?)",(now,now))
rejects("duplicate active goal job","INSERT INTO jobs(id,task_id,kind,status,request_json,created_at,updated_at) VALUES ('j2','t','goal_revise','QUEUED','{}',?,?)",(now,now))
rejects("terminal failure without termination proof","UPDATE executions SET status='FAILED' WHERE id='e'")
# Real jobs must persist launch intent, exact process identity, and stop proof.
execute("UPDATE jobs SET status='CANCELLED' WHERE id='j'")
real = "INSERT INTO jobs(id,task_id,kind,status,request_json,runtime_kind,created_at,updated_at) VALUES (?, 't','goal_generate','QUEUED','{}','pi',?,?)"
execute(real, ('pi1',now,now))
rejects("launch while queued","UPDATE jobs SET launch_intent=1,stopped_confirmed=0 WHERE id='pi1'")
execute("UPDATE jobs SET status='RUNNING' WHERE id='pi1'")
execute("UPDATE jobs SET launch_intent=1,stopped_confirmed=0 WHERE id='pi1'")
rejects("real job cannot fail without stop proof","UPDATE jobs SET status='FAILED' WHERE id='pi1'")
rejects("real job cannot succeed without stop proof","UPDATE jobs SET status='SUCCEEDED' WHERE id='pi1'")
rejects("real job cannot cancel without stop proof","UPDATE jobs SET cancel_requested=1,status='CANCELLED' WHERE id='pi1'")
rejects("wrong process group identity","UPDATE jobs SET runtime_identity_json=? WHERE id='pi1'", ('{"pid":123,"processGroup":124}',))
execute("UPDATE jobs SET runtime_identity_json=? WHERE id='pi1'", ('{"pid":123,"processGroup":123}',))
rejects("runtime identity immutable","UPDATE jobs SET runtime_identity_json=NULL WHERE id='pi1'")
rejects("launch intent cannot be reset","UPDATE jobs SET launch_intent=0 WHERE id='pi1'")
execute("UPDATE jobs SET cancel_requested=1 WHERE id='pi1'")
rejects("cancel request cannot be reset","UPDATE jobs SET cancel_requested=0 WHERE id='pi1'")
execute("UPDATE jobs SET status='INTERRUPTED' WHERE id='pi1'")
rejects("uncertain interrupted goal retains job slot",real,('pi2',now,now))
rejects("terminal job cannot reactivate","UPDATE jobs SET status='RUNNING' WHERE id='pi1'")
execute("UPDATE jobs SET stopped_confirmed=1 WHERE id='pi1'")
execute(real,('pi2',now,now))
rejects("real queued cancel requires request","UPDATE jobs SET status='CANCELLED' WHERE id='pi2'")
execute("UPDATE jobs SET status='CANCELLED',cancel_requested=1 WHERE id='pi2'")
execute(real,('pi3',now,now))
execute("UPDATE jobs SET status='RUNNING' WHERE id='pi3'")
rejects("real success requires launch identity","UPDATE jobs SET status='SUCCEEDED' WHERE id='pi3'")
# Fixed read-only session scope, append-only history, and assistant proof.
execute("INSERT INTO chat_sessions(id,project_id,agent_version_id,selected_repos_json,created_at,updated_at,scope_hash) VALUES ('cs','p','av','[\"r1\"]',?,?,?)",(now,now,digest))
rejects("chat scope cannot change", "UPDATE chat_sessions SET selected_repos_json='[]' WHERE id='cs'")
execute("INSERT INTO jobs(id,chat_session_id,kind,status,request_json,created_at,updated_at) VALUES ('cj','cs','chat','QUEUED','{}',?,?)",(now,now))
execute("INSERT INTO chat_messages(id,session_id,sequence,role,content,created_at,status,job_id) VALUES ('cu','cs',1,'user','question',?,'completed','cj')",(now,))
execute("INSERT INTO chat_messages(id,session_id,sequence,role,content,created_at,status,job_id) VALUES ('ca','cs',2,'assistant','',?,'pending','cj')",(now,))
rejects("chat user message immutable","UPDATE chat_messages SET content='rewritten' WHERE id='cu'")
rejects("chat assistant completion requires job result","UPDATE chat_messages SET status='completed',content='made up' WHERE id='ca'")
execute("UPDATE jobs SET status='RUNNING' WHERE id='cj'")
execute("UPDATE jobs SET status='FAILED' WHERE id='cj'")
rejects("failed chat cannot display completed answer","UPDATE chat_messages SET status='completed',content='made up' WHERE id='ca'")
execute("UPDATE chat_messages SET status='failed' WHERE id='ca'")
rejects("chat terminal history immutable","UPDATE chat_messages SET content='rewritten' WHERE id='ca'")
db.commit()
assert db.execute("PRAGMA foreign_key_check").fetchall() == []
assert db.execute("PRAGMA integrity_check").fetchone()[0] == 'ok'
print("PASS: schema FK and integrity")
