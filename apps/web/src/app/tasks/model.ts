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

export type EventFrame = {type:"subscribed";highWater:number}|{type:"event";event:S["EventResponse"]}|{type:"ready"|"heartbeat";cursor:number}|{type:"resync_required"};
const sequence=(v:unknown):v is number=>typeof v==="number"&&Number.isSafeInteger(v)&&v>=0;
export function parseEventFrame(raw:string):EventFrame|null{
  if(raw.length>1024*1024)return null;
  try{
    const v=JSON.parse(raw);
    if(v?.type==="subscribed"&&sequence(v.highWater))return v;
    if((v?.type==="ready"||v?.type==="heartbeat")&&sequence(v.cursor))return v;
    if(v?.type==="resync_required")return {type:"resync_required"};
    if(v?.type==="event"&&sequence(v.event?.seq)&&v.event.seq>0&&typeof v.event.eventId==="string"&&typeof v.event.type==="string"&&typeof v.event.entityId==="string")return v;
  }catch{/* malformed frames cause snapshot reconciliation */}
  return null;
}
export function eventDisposition(last:number,next:number):"duplicate"|"accept"|"gap"{
  if(next<=last)return "duplicate";
  return next===last+1?"accept":"gap";
}
export function isFormStale(task:Pick<Task,"revision"|"currentGoal">,base:Pick<Task,"revision">,goalId?:string,scope=false){
  return base.revision!==task.revision||(!scope&&goalId!==task.currentGoal?.id);
}

type CleanupExecution = Pick<S["ExecutionView"],"id"|"revision"|"status"|"stoppedConfirmed"|"repositoryLocksRetained">;
type CleanupRepository = Pick<S["ExecutionRepositoryView"],"repositoryId"|"workspacePath"|"provisioningStatus">;
type CleanupSummary = {execution:CleanupExecution;repositories:CleanupRepository[]};
type CleanupResult = S["CleanupDetail"];

const isTerminalStopped=(execution:CleanupExecution)=>["COMPLETED","FAILED","STOPPED"].includes(execution.status)
  &&execution.stoppedConfirmed===true&&execution.repositoryLocksRetained===false
  &&Number.isSafeInteger(execution.revision)&&execution.revision>0;
export function cleanupAllowed(execution:CleanupExecution,summary:CleanupSummary|null) {
  if(!summary||!isTerminalStopped(execution)||!isTerminalStopped(summary.execution))return false;
  if(summary.execution.id!==execution.id||summary.execution.revision!==execution.revision||summary.execution.status!==execution.status)return false;
  const repos=summary.repositories;
  return repos.length>0&&repos.every(repo=>repo.repositoryId&&repo.workspacePath.trim()&&repo.provisioningStatus==="CREATED")
    &&new Set(repos.map(repo=>repo.repositoryId)).size===repos.length;
}
/** Do not infer deletion from an accepted HTTP request or partial repository list. */
export function cleanupResultKind(result:CleanupResult,execution:CleanupExecution,repositoryIds:string[]):"cleaned"|"dirty"|"invalid" {
  if(!result||result.executionId!==execution.id||typeof result.cleaned!=="boolean"
    ||!Array.isArray(result.dirtyRepositoryIds)||!Array.isArray(result.removedRepositoryIds))return "invalid";
  const validIds=(ids:string[])=>new Set(ids).size===ids.length&&ids.every(id=>repositoryIds.includes(id));
  if(!validIds(result.dirtyRepositoryIds)||!validIds(result.removedRepositoryIds))return "invalid";
  if(result.cleaned){
    return result.revision===execution.revision+1&&result.removedRepositoryIds.length===repositoryIds.length?"cleaned":"invalid";
  }
  return result.revision===execution.revision&&result.dirtyRepositoryIds.length>0&&result.removedRepositoryIds.length===0?"dirty":"invalid";
}
/** A dirty response is proof of the previously inspected revision, not permission
 * to delete. The caller must separately ask the operator and pass confirmation. */
export function cleanupCommand(execution:CleanupExecution,summary:CleanupSummary|null,confirmDirty:boolean,preview?:CleanupResult,confirmed=false):S["CleanupCommand"]|null{
  if(!summary||!cleanupAllowed(execution,summary))return null;
  if(confirmDirty&&(!confirmed||!preview||cleanupResultKind(preview,execution,summary.repositories.map(r=>r.repositoryId))!=="dirty"))return null;
  return {revision:execution.revision,confirmDirty};
}
