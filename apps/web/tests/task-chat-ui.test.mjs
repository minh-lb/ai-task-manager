import assert from "node:assert/strict";
import test from "node:test";
import { taskQuery, canApprove, selectedExecution, mergeMessages, pendingChatJob, isJobActive } from "../src/app/tasks/model.ts";

test("filters exact server task query and preserve opaque cursor", () => {
  assert.equal(taskQuery("  one & two  ", "project id", "QUEUED", "next/+="), "/tasks?limit=50&q=one+%26+two&projectId=project+id&status=QUEUED&cursor=next%2F%2B%3D");
});
test("approval must bind exact current revision, goal identity/hash and server allowed action", () => {
  const task={status:"AWAITING_APPROVAL",allowedCommands:["approve"],currentGoal:{id:"a",version:2,hash:"abc",approved:false}};
  const goal={id:"a",version:2,hash:"abc",current:true,approved:false,source:"pi",envelope:{goal:{questions:[]}}};
  assert.equal(canApprove(task,goal),true);
  assert.equal(canApprove(task,{...goal,hash:"old"}),false);
  assert.equal(canApprove(task,{...goal,source:"development_fixture"}),false);
  assert.equal(canApprove(task,{...goal,envelope:{goal:{questions:["missing"]}}}),false);
  assert.equal(canApprove({...task,allowedCommands:[]},goal),false);
});
test("selection uses immutable version id and requires selected mode",()=>{
  assert.deepEqual(selectedExecution("workflow","workflow-version"),{mode:"workflow",workflowVersionId:"workflow-version"});
  assert.deepEqual(selectedExecution("single_agent","agent-version"),{mode:"single_agent",agentVersionId:"agent-version"});
  assert.throws(()=>selectedExecution("workflow",""));
});
test("chat merge replaces a pending placeholder by latest server message and sorts",()=>{
  const older={id:"old",sequence:1,status:"completed"};
  const pending={id:"new",sequence:2,status:"pending",role:"assistant",jobId:"job"};
  assert.equal(pendingChatJob([older,pending]),"job");
  const merged=mergeMessages([pending],[older,{...pending,status:"completed",content:"done"}]);
  assert.deepEqual(merged.map(x=>x.id),["old","new"]);
  assert.equal(pendingChatJob(merged),undefined);
  assert.equal(merged[1].content,"done");
  assert.equal(isJobActive("QUEUED"),true);
  assert.equal(isJobActive("SUCCEEDED"),false);
});
test("event frame validation and sequence decisions never synthesize task mutations", async()=>{
  const {parseEventFrame,eventDisposition}=await import("../src/app/tasks/model.ts");
  assert.equal(parseEventFrame('{"type":"run","status":"COMPLETED"}'),null);
  assert.equal(parseEventFrame(" ".repeat(1024*1024+1)),null);
  assert.equal(parseEventFrame('{"type":"event","event":{"seq":"2"}}'),null);
  assert.deepEqual(parseEventFrame('{"type":"resync_required"}'),{type:"resync_required"});
  assert.equal(eventDisposition(5,5),"duplicate");
  assert.equal(eventDisposition(5,6),"accept");
  assert.equal(eventDisposition(5,8),"gap");
});

test("editing binds the original task revision and Goal identity",async()=>{
  const {isFormStale}=await import("../src/app/tasks/model.ts");
  const task={revision:7,currentGoal:{id:"latest"}};
  assert.equal(isFormStale(task,{revision:7},"latest"),false);
  assert.equal(isFormStale(task,{revision:6},"latest"),true);
  assert.equal(isFormStale(task,{revision:7},"old"),true);
  assert.equal(isFormStale(task,{revision:7},"old",true),false);
});

test("cleanup is gated by exact terminal, stopped, unlocked execution and retained workspace proof",async()=>{
  const {cleanupAllowed}=await import("../src/app/tasks/model.ts");
  const execution={id:"exec",revision:7,status:"COMPLETED",stoppedConfirmed:true,repositoryLocksRetained:false};
  const repo={repositoryId:"repo",workspacePath:"/owned/workspaces/exec/repo",provisioningStatus:"CREATED"};
  const summary={execution:{...execution},repositories:[repo]};
  assert.equal(cleanupAllowed(execution,summary),true);
  for(const status of ["COMPLETED","FAILED","STOPPED"])assert.equal(cleanupAllowed({...execution,status},{...summary,execution:{...execution,status}}),true);
  for(const status of ["RUNNING","VERIFYING","INTERRUPTED","BLOCKED","AWAITING_ACCEPTANCE"])assert.equal(cleanupAllowed({...execution,status},{...summary,execution:{...execution,status}}),false);
  assert.equal(cleanupAllowed({...execution,stoppedConfirmed:false},summary),false);
  assert.equal(cleanupAllowed({...execution,repositoryLocksRetained:true},summary),false);
  assert.equal(cleanupAllowed({...execution,revision:8},summary),false);
  assert.equal(cleanupAllowed({...execution,id:"other"},summary),false);
  assert.equal(cleanupAllowed(execution,{...summary,repositories:[]}),false);
  assert.equal(cleanupAllowed(execution,{...summary,repositories:[{...repo,provisioningStatus:"REMOVED"}]}),false);
  assert.equal(cleanupAllowed(execution,{...summary,repositories:[{...repo,workspacePath:""}]}),false);
  assert.equal(cleanupAllowed(execution,{...summary,repositories:[repo,repo]}),false);
  assert.equal(cleanupAllowed(execution,{...summary,execution:{...execution,repositoryLocksRetained:true}}),false);
});

test("dirty cleanup needs exact unchanged preview and explicit separate confirmation; validate server success",async()=>{
  const {cleanupCommand,cleanupResultKind}=await import("../src/app/tasks/model.ts");
  const execution={id:"exec",revision:7,status:"FAILED",stoppedConfirmed:true,repositoryLocksRetained:false};
  const summary={execution:{...execution},repositories:[{repositoryId:"r1",workspacePath:"/owned/1",provisioningStatus:"CREATED"},{repositoryId:"r2",workspacePath:"/owned/2",provisioningStatus:"CREATED"}]};
  const inspected={executionId:"exec",revision:7,cleaned:false,dirtyRepositoryIds:["r1"],removedRepositoryIds:[]};
  assert.deepEqual(cleanupCommand(execution,summary,false),{revision:7,confirmDirty:false});
  assert.equal(cleanupCommand(execution,summary,true),null);
  assert.equal(cleanupCommand(execution,summary,true,inspected,false),null);
  assert.deepEqual(cleanupCommand(execution,summary,true,inspected,true),{revision:7,confirmDirty:true});
  assert.equal(cleanupCommand({...execution,revision:8},summary,true,inspected,true),null);
  assert.equal(cleanupCommand(execution,summary,true,{...inspected,executionId:"other"},true),null);
  assert.equal(cleanupCommand(execution,summary,true,{...inspected,dirtyRepositoryIds:["foreign"]},true),null);
  assert.equal(cleanupCommand(execution,summary,true,{...inspected,dirtyRepositoryIds:[]},true),null);
  const ids=["r1","r2"];
  assert.equal(cleanupResultKind(inspected,execution,ids),"dirty");
  const cleaned={...inspected,cleaned:true,revision:8,removedRepositoryIds:ids};
  assert.equal(cleanupResultKind(cleaned,execution,ids),"cleaned");
  assert.equal(cleanupResultKind({...cleaned,removedRepositoryIds:["r2"]},execution,ids),"invalid");
  assert.equal(cleanupResultKind({...cleaned,revision:7},execution,ids),"invalid");
  assert.equal(cleanupResultKind({...inspected,removedRepositoryIds:["r1"]},execution,ids),"invalid");
});
