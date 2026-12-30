"use client";
import { useCallback, useState } from "react";
import { getOperation } from "../../lib/operations";
import type { S,Task } from "./model";
import { humanStatus } from "./model";
import { pathId,useSnapshot,useMutation } from "./hooks";
import { useText } from "./text";
import styles from "./task-chat.module.css";

// Local adapter for the M7 read-model routes. The generated schema is regenerated
// when this isolated UI branch is integrated with the read-model implementation.
export type ExecutionView = {
  id:string;taskId:string;goalId:string;goalVersion:number;goalHash:string;runNumber:number;status:string;
  revision:number;stoppedConfirmed:boolean;failureReason:string|null;progressPercent:number;createdAt:string;updatedAt:string;
  finishedAt:string|null;workspaceDigest:string|null;candidateDigest:string|null;repositoryLocksRetained:boolean;
};
type QueueView={enabled:boolean;position:number|null;reason:string|null;notBefore:string|null};
type StepView={id:string;stepId:string;kind:string;attempt:number;fixRound:number;status:string;agentVersionId:string|null;
  startedAt:string|null;finishedAt:string|null;exitCode:number|null;failureReason:string|null;stoppedConfirmed:boolean;required:boolean;retryNotBefore:string|null;};
type EvidenceView={id:string;executionId:string;stepRunId:string;goalId:string;goalHash:string;workspaceDigest:string;type:string;result:string;source:string;artifactId:string|null;sha256:string|null;byteSize:number|null;mediaType:string|null;criterionIds:string[];createdAt:string;};
type RepositoryView={repositoryId:string;sourceBranch:string;baseCommit:string;workingBranch:string;workspacePath:string;provisioningStatus:string;resultCommit:string|null;diffDigest:string|null};
type CheckView={checkId:string;repositoryId:string;expectedExitCode:number;evidenceIds:string[];latestJob:{id:string;stepRunId:string;status:string;stoppedConfirmed:boolean;exitCode:number|null;errorCode:string|null;truncated:boolean;stdoutHash:string|null;stderrHash:string|null;createdAt:string;finishedAt:string|null}|null;};
type ExecutionSummary={execution:ExecutionView;goal:S["Goal"];repositories:RepositoryView[];steps:StepView[];evidence:EvidenceView[];mandatoryChecks:CheckView[];risks:string[]};
type ExecutionPage={items:ExecutionView[];nextCursor:number|null;queue:QueueView|null;latestGoalJob:S["GoalJob"]|null};
type LogItem={seq:number;type:string;time:string;stepRunId:string|null;revision:number|null};
type LogPage={items:LogItem[];nextCursor:number|null};

export function EvidenceList({items}:{items:(EvidenceView|S["AcceptanceEvidence"])[]}){
  const tx=useText();
  return items.length?<ul>{items.map(e=><li key={e.id}><strong>{e.type}: {e.result}</strong> · {e.criterionIds.join(", ")||"No criterion association"}
    <div className={styles.muted}>Evidence {e.id} · {e.byteSize??"Unknown"} bytes</div>{e.sha256&&<div className={styles.muted}>SHA-256 {e.sha256}</div>}
    {e.artifactId&&<a href={"/api/v1/artifacts/"+pathId(e.artifactId)} download>{tx("Download evidence artifact")}</a>}</li>)}</ul>:<p>{tx("No evidence recorded.")}</p>;
}
function StepEvidence({id}:{id:string}){
  const tx=useText();
  const load=useCallback((signal:AbortSignal)=>getOperation<{items:EvidenceView[]}>("/steps/"+pathId(id)+"/evidence",signal),[id]);
  const state=useSnapshot(load,3000);
  return state.error?<p role="alert" className={styles.alert}>{state.error}</p>:state.data?<EvidenceList items={state.data.items}/>:<p>{tx("Loading evidence…")}</p>;
}
function ExecutionLogs({id}:{id:string}){
  const tx=useText();
  const [after,setAfter]=useState(0);
  const load=useCallback((signal:AbortSignal)=>getOperation<LogPage>("/executions/"+pathId(id)+"/logs?limit=100&after="+after,signal),[id,after]);
  const log=useSnapshot(load,3000);
  return <section><h3>{tx("Committed execution events")}</h3><p className={styles.muted}>{tx("These are persisted event records, not captured terminal stdout.")}</p>
    {log.error&&<p role="alert" className={styles.alert}>{log.error}</p>}
    {!log.data?<p>{tx("Loading events…")}</p>:<><ul>{log.data.items.map(item=><li key={item.seq}>{item.time} · {item.type}{item.stepRunId?" · step "+item.stepRunId:""}{item.revision!=null?" · revision "+item.revision:""}</li>)}</ul>
      {!log.data.items.length&&<p>{tx("No committed events on this page.")}</p>}
      <div className={styles.actions}><button disabled={after===0} onClick={()=>setAfter(0)}>{tx("First page")}</button><button disabled={log.data.nextCursor==null} onClick={()=>setAfter(log.data!.nextCursor!)}>{tx("Next page")}</button></div></>}
  </section>;
}
function Summary({id}:{id:string}){
  const tx=useText();
  const load=useCallback((signal:AbortSignal)=>getOperation<ExecutionSummary>("/executions/"+pathId(id)+"/summary",signal),[id]);
  const state=useSnapshot(load);
  if(state.error)return <p role="alert" className={styles.alert}>{state.error}</p>;
  if(!state.data)return <p>{tx("Loading summary…")}</p>;
  const result=state.data;
  return <section className={styles.detail}><h3>Execution summary · Goal v{result.execution.goalVersion}</h3><p>{result.goal.objective}</p>
    <h3>{tx("Repositories")}</h3>{result.repositories.map(r=><div key={r.repositoryId} className={styles.panel}><strong>{r.repositoryId}</strong><dl>
      <dt>{tx("Source")}</dt><dd>{r.sourceBranch} · {r.baseCommit}</dd><dt>{tx("Working branch")}</dt><dd>{r.workingBranch}</dd><dt>{tx("Workspace")}</dt><dd>{r.workspacePath}</dd><dt>{tx("Provisioning")}</dt><dd>{r.provisioningStatus}</dd><dt>{tx("Result")}</dt><dd>{r.resultCommit??"Not recorded"}</dd><dt>{tx("Diff digest")}</dt><dd>{r.diffDigest??"Not recorded"}</dd></dl></div>)}
    <h3>{tx("Required criteria")}</h3><ul>{result.goal.acceptanceCriteria.filter(c=>c.required).map(c=><li key={c.id}>{c.id}: {c.description} · expected {c.expected} · {c.method}</li>)}</ul>
    <h3>{tx("Mandatory checks")}</h3>{result.mandatoryChecks.map(c=><div key={c.checkId} className={styles.panel}><strong>{c.checkId}</strong><p>Expected exit {c.expectedExitCode}; actual {c.latestJob?.exitCode??"unknown"}. {c.latestJob?.status??"Not executed"}</p>{c.latestJob?.errorCode&&<p>{c.latestJob.errorCode}</p>}<p className={styles.muted}>Evidence: {c.evidenceIds.join(", ")||"none"}</p></div>)}
    <h3>{tx("Evidence")}</h3><EvidenceList items={result.evidence}/>
    <h3>{tx("Reported risks")}</h3>{result.risks.length?<ul>{result.risks.map((risk,i)=><li key={i}>{risk}</li>)}</ul>:<p>{tx("No diagnostic codes returned. This does not prove absence of defects.")}</p>}
  </section>;
}
function RunDetail({execution,task,refresh}:{execution:ExecutionView;task:Task;refresh:()=>void}){
  const tx=useText();
  const [showEvidence,setShowEvidence]=useState<string|null>(null),[showLogs,setShowLogs]=useState(false),[showSummary,setShowSummary]=useState(false);
  const [reconciled,setReconciled]=useState<S["ReconcileDetail"]|null>(null);
  const load=useCallback((signal:AbortSignal)=>getOperation<{items:StepView[]}>("/executions/"+pathId(execution.id)+"/steps",signal),[execution.id]);
  const steps=useSnapshot(load,3000);
  const op=useMutation(refresh);
  const reconcile=(action:S["ReconcileAction"])=>{
    if(action==="terminate_owned"&&!window.confirm("Terminate only the execution’s verified owned resources?"))return;
    if(action==="confirm_stopped"&&!window.confirm("Ask the server to verify that all writers are stopped before releasing locks?"))return;
    void op.run<S["ReconcileDetail"]>("/executions/"+pathId(execution.id)+"/reconcile",{revision:execution.revision,action},setReconciled);
  };
  return <section className={styles.detail}>
    <dl><dt>{tx("Execution")}</dt><dd>{execution.id}</dd><dt>{tx("State")}</dt><dd>{tx(humanStatus(execution.status))}</dd><dt>{tx("Goal version/hash")}</dt><dd>v{execution.goalVersion} · {execution.goalHash}</dd><dt>{tx("Revision")}</dt><dd>{execution.revision}</dd><dt>{tx("Server progress")}</dt><dd>{execution.progressPercent}%</dd><dt>{tx("Started")}</dt><dd>{execution.createdAt}</dd><dt>{tx("Finished")}</dt><dd>{execution.finishedAt??"Not recorded"}</dd><dt>{tx("Stopped confirmed")}</dt><dd>{tx(execution.stoppedConfirmed?"Yes":"No")}</dd><dt>{tx("Repository locks")}</dt><dd>{tx(execution.repositoryLocksRetained?"Retained":"Not retained")}</dd></dl>
    {execution.failureReason&&<p role="alert" className={styles.alert}>{execution.failureReason}</p>}
    {execution.status==="INTERRUPTED"&&task.allowedCommands.includes("reconcile")&&<div className={styles.panel}><h3>{tx("Reconcile interrupted execution")}</h3><p>{tx("The server verifies identity, ownership and stop state. Locks are not released on an unconfirmed stop.")}</p><div className={styles.actions}>
      <button disabled={op.busy} onClick={()=>reconcile("inspect")}>{tx("Inspect")}</button><button disabled={op.busy} onClick={()=>reconcile("confirm_stopped")}>{tx("Confirm stopped")}</button><button disabled={op.busy} onClick={()=>reconcile("terminate_owned")}>{tx("Terminate owned resources")}</button>
    </div>{op.error&&<p role="alert" className={styles.alert}>{op.error}</p>}{reconciled&&<><p>{reconciled.status} · stopped confirmed: {reconciled.stoppedConfirmed?"yes":"no"}</p><ul>{reconciled.blockers.map(b=><li key={b}>{b}</li>)}</ul></>}</div>}
    <h3>{tx("Step attempts")}</h3>{steps.error&&<p role="alert" className={styles.alert}>{steps.error}</p>}
    {!steps.data?<p>{tx("Loading step results…")}</p>:steps.data.items.length===0?<p>{tx("No step attempts recorded.")}</p>:steps.data.items.map(step=><div className={styles.panel} key={step.id}>
      <strong>{step.stepId} · {step.kind}</strong> <span className={styles.badge} data-status={step.status}>{tx(humanStatus(step.status))}</span>
      <p className={styles.muted}>Attempt {step.attempt} · Fix round {step.fixRound} · {tx(step.required?"Required":"Optional")}{step.exitCode!=null?" · exit "+step.exitCode:""}{step.retryNotBefore?" · retry after "+step.retryNotBefore:""}</p>
      {step.failureReason&&<p>{step.failureReason}</p>}
      <button onClick={()=>setShowEvidence(showEvidence===step.id?null:step.id)} aria-expanded={showEvidence===step.id}>{tx(showEvidence===step.id?"Hide evidence":"Show evidence")}</button>{showEvidence===step.id&&<StepEvidence id={step.id}/>}
    </div>)}
    <button onClick={()=>setShowLogs(v=>!v)} aria-expanded={showLogs}>{tx(showLogs?"Hide committed logs":"View committed logs")}</button>{showLogs&&<ExecutionLogs id={execution.id}/>}
    <button onClick={()=>setShowSummary(v=>!v)} aria-expanded={showSummary}>{tx(showSummary?"Hide execution summary":"View execution summary")}</button>{showSummary&&<Summary id={execution.id}/>}
  </section>;
}
export function ExecutionHistory({task,onRefresh}:{task:Task;onRefresh:()=>void}){
  const tx=useText();
  const [cursor,setCursor]=useState<number|null>(null),[selected,setSelected]=useState("");
  const load=useCallback((signal:AbortSignal)=>getOperation<ExecutionPage>("/tasks/"+pathId(task.id)+"/executions?limit=50"+(cursor==null?"":"&after="+cursor),signal),[task.id,cursor]);
  const state=useSnapshot(load,2500);
  const current=state.data?.items.find(e=>e.id===selected)??state.data?.items[0];
  const refresh=()=>{state.refresh();onRefresh();};
  return <section className={styles.panel}><h2>{tx("Execution history")}</h2>
    {state.error&&<p role="alert" className={styles.alert}>Execution read model unavailable: {state.error}. <button onClick={state.refresh}>{tx("Refresh")}</button></p>}
    {!state.data&&!state.error&&<p>{tx("Loading execution history…")}</p>}
    {state.data&&<>{state.data.latestGoalJob&&<p role="status">{tx("Latest Goal job")}: {tx(humanStatus(state.data.latestGoalJob.status))}{state.data.latestGoalJob.error?" · "+state.data.latestGoalJob.error:""}</p>}{state.data.queue&&<dl><dt>{tx("Queue")}</dt><dd>{tx(state.data.queue.enabled?"Enabled":"Waiting for manual run")}</dd><dt>{tx("Position")}</dt><dd>{state.data.queue.position??"Unavailable"}</dd><dt>{tx("Reason")}</dt><dd>{state.data.queue.reason??"None reported"}</dd><dt>{tx("Eligible after")}</dt><dd>{state.data.queue.notBefore??"Not scheduled"}</dd></dl>}
      {current?<><label>{tx("Execution attempt")} <select value={current.id} onChange={e=>setSelected(e.target.value)}>{state.data.items.map(e=><option key={e.id} value={e.id}>Run {e.runNumber} · {tx(humanStatus(e.status))}</option>)}</select></label><RunDetail key={current.id} execution={current} task={task} refresh={refresh}/></>:<p>{tx("No executions yet.")}</p>}
      <div className={styles.actions}><button disabled={cursor===null} onClick={()=>{setCursor(null);setSelected("");}}>{tx("Newest runs")}</button><button disabled={state.data.nextCursor==null} onClick={()=>{setCursor(state.data!.nextCursor!);setSelected("");}}>{tx("Older runs")}</button></div></>}
  </section>;
}
