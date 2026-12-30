import type { components } from "../../lib/api.generated";
export type S = components["schemas"];
export type Task = S["Task"];
export type GoalVersion = S["GoalVersion"];
export type Message = S["ChatMessage"];
export type ExecutionSelection = S["ExecutionSelection"];

export const taskStatuses: Task["status"][] = ["DRAFT","GENERATING_GOAL","AWAITING_APPROVAL","QUEUED","RUNNING","VERIFYING","FIXING","AWAITING_ACCEPTANCE","BLOCKED","STOPPING","STOPPED","INTERRUPTED","COMPLETED","FAILED"];
export const humanStatus = (status: string) => status.toLowerCase().replaceAll("_", " ").replace(/^./, c => c.toUpperCase());
export function taskQuery(q: string, project: string, status: string, cursor?: string | null) {
  const p = new URLSearchParams({limit:"50"});
  if(q.trim())p.set("q",q.trim()); if(project)p.set("projectId",project);
  if(status)p.set("status",status); if(cursor)p.set("cursor",cursor);
  return "/tasks?"+p.toString();
}
export function canApprove(task: Task, goal: GoalVersion) {
  return task.status==="AWAITING_APPROVAL" && task.allowedCommands.includes("approve")
    && goal.current && !goal.approved && goal.source!=="development_fixture"
    && goal.envelope.goal.questions.length===0 && task.currentGoal?.id===goal.id
    && task.currentGoal.version===goal.version && task.currentGoal.hash===goal.hash && !task.currentGoal.approved;
}
export function selectedExecution(mode: ExecutionSelection["mode"], version: string): ExecutionSelection {
  if(!version)throw new Error("Select an execution version.");
  return mode==="workflow"?{mode,workflowVersionId:version}:{mode,agentVersionId:version};
}
export function selectedVersion(execution: ExecutionSelection) {
  return execution.mode==="workflow"?execution.workflowVersionId:execution.agentVersionId;
}
export function isJobActive(status: string) { return status==="QUEUED"||status==="RUNNING"; }
export function mergeMessages(previous: Message[], incoming: Message[]) {
  const map=new Map(previous.map(m=>[m.id,m])); for(const message of incoming)map.set(message.id,message);
  return Array.from(map.values()).sort((a,b)=>a.sequence-b.sequence);
}
export function pendingChatJob(messages: Message[]) {
  return [...messages].reverse().find(m=>m.role==="assistant"&&m.status==="pending"&&m.jobId)?.jobId??undefined;
}
export function executionRef(events: S["EventResponse"][], taskId: string) {
  const event=events.filter(e=>e.taskId===taskId&&e.executionId&&e.entityId===e.executionId&&e.type.startsWith("execution.")&&typeof e.revision==="number"&&e.revision>0).sort((a,b)=>b.seq-a.seq)[0];
  return event?{id:event.executionId!,revision:event.revision!,type:event.type}:undefined;
}
