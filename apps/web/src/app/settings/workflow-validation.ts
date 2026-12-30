import type {components} from "../../lib/api.generated";

type Workflow=components["schemas"]["WorkflowSpec"];
export function workflowError(spec:Workflow):string|null {
  if(!spec.name.trim())return "Enter a workflow name.";
  if(spec.steps.length<1||spec.steps.length>30)return "A workflow needs 1–30 steps.";
  const map=new Map(spec.steps.map(step=>[step.id,step]));
  if(map.size!==spec.steps.length)return "Step identifiers must be unique.";
  const finals=spec.steps.filter(step=>step.kind==="verify_goal");
  if(finals.length!==1||!finals[0].required)return "A required Verify Goal step is mandatory.";
  const final=finals[0];
  for(const step of spec.steps){
    if(!step.name.trim()||!/^[A-Za-z0-9_-]{1,128}$/.test(step.id))return "Every step needs a valid ID and name.";
    if(!Number.isInteger(step.timeoutSeconds)||step.timeoutSeconds<1||step.timeoutSeconds>7200)return "Step timeouts must be 1–7200 seconds.";
    if(step.kind==="agent"&&!step.agentVersionId)return "Select an immutable agent version for every Agent step.";
    if(step.kind==="check"&&!step.checkIds?.length)return "Select an approved repository check for every Check step.";
    if(step.onFail==="fix"&&(!spec.repairAgentVersionId||spec.retryPolicy.maxFixRounds===0))return "Fix requires a designated Developer version and a positive fix limit.";
    if(step.onFail==="retry"&&spec.retryPolicy.maxTransientRetries===0)return "Retry requires a positive retry limit.";
    for(const id of step.dependsOn){
      const dependency=map.get(id);
      if(!dependency||id===step.id||id===final.id)return "A step has an unknown, self or Verify Goal dependency.";
      if(step.required&&!dependency.required)return "A required step cannot depend on an optional step.";
    }
  }
  const visited=new Set<string>();
  while(visited.size<spec.steps.length){
    const eligible=spec.steps.find(step=>!visited.has(step.id)&&step.dependsOn.every(id=>visited.has(id)));
    if(!eligible)return "Workflow dependencies contain a cycle.";
    visited.add(eligible.id);
  }
  const ancestors=new Set<string>(),remaining=[...final.dependsOn];
  while(remaining.length){
    const id=remaining.pop()!;
    if(ancestors.has(id))continue;
    ancestors.add(id);
    remaining.push(...(map.get(id)?.dependsOn??[]));
  }
  if(spec.steps.some(step=>step.required&&step.id!==final.id&&!ancestors.has(step.id)))return "Verify Goal must depend on every required step directly or transitively.";
  return null;
}
