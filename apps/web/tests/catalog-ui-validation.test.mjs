import {test} from "node:test";
import assert from "node:assert/strict";
import {workflowError} from "../src/app/settings/workflow-validation.ts";
const step=(id,kind,dependsOn=[],required=true)=>({id,name:id,kind,dependsOn,required,agentVersionId:kind==="agent"?"00000000-0000-4000-8000-000000000001":null,checkIds:kind==="check"?["00000000-0000-4000-8000-000000000002"]:[],timeoutSeconds:600,onFail:"fail"});
const standard=()=>({name:"Production flow",steps:[step("developer","agent"),step("check","check",["developer"]),step("verify","verify_goal",["check"])],retryPolicy:{maxTransientRetries:1,maxFixRounds:0},manualAcceptance:true,repairAgentVersionId:null});
test("mandatory verification reaches every required step transitively",()=>{
  assert.equal(workflowError(standard()),null);
  const uncovered=standard();uncovered.steps[2].dependsOn=[];
  assert.match(workflowError(uncovered),/every required step/);
  const duplicate=standard();duplicate.steps.push(step("verify","verify_goal"));
  assert.match(workflowError(duplicate),/unique/);
});
test("cycles, optional required dependencies and invalid references fail before save",()=>{
  const cycle=standard();cycle.steps[0].dependsOn=["check"];
  assert.match(workflowError(cycle),/cycle/);
  const optional=standard();optional.steps[0].required=false;
  assert.match(workflowError(optional),/optional/);
  const missing=standard();missing.steps[1].checkIds=[];
  assert.match(workflowError(missing),/approved repository check/);
});
test("fix and transient retries require explicit bounded policies",()=>{
  const fix=standard();fix.steps[1].onFail="fix";
  assert.match(workflowError(fix),/designated Developer/);
  fix.repairAgentVersionId="00000000-0000-4000-8000-000000000001";fix.retryPolicy.maxFixRounds=1;
  assert.equal(workflowError(fix),null);
  fix.steps[0].onFail="retry";fix.retryPolicy.maxTransientRetries=0;
  assert.match(workflowError(fix),/positive retry limit/);
});
