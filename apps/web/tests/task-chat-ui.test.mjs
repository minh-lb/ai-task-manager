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
