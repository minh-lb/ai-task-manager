"use client";
import { Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import Link from "next/link";
import { getOperation } from "../../lib/operations";
import { canApprove,humanStatus,taskQuery,taskStatuses,isJobActive,selectedVersion,isFormStale,type S,type Task,type GoalVersion } from "./model";
import { pathId,useCatalog,useMutation,useSnapshot } from "./hooks";
import { useEventRefresh } from "./events";
import { TaskEditor,GoalEditor } from "./editors";
import { EvidenceList,ExecutionHistory } from "./executions";
import { useText } from "./text";
import styles from "./task-chat.module.css";

type Catalog=NonNullable<ReturnType<typeof useCatalog>["data"]>;
function LoadingError({error,refresh}:{error:string;refresh:()=>void}){
  const tx=useText();
  return error?<p className={styles.alert} role="alert">{error} <button onClick={refresh}>{tx("Refresh")}</button></p>:null;
}
function TaskBadge({task}:{task:Task}){const tx=useText();return <span className={styles.badge} data-status={task.status}>{tx(humanStatus(task.status))}</span>;}
function GoalFields({goal}:{goal:GoalVersion}){
  const tx=useText();
  const content=goal.envelope.goal;
  return <section className={styles.detail}>
    <p><strong>{tx("Objective")}: </strong>{content.objective}</p>
    <div><strong>{tx("Scope")}</strong><ul>{content.scope.map(scope=><li key={scope.repositoryId}>{goal.envelope.repositories.find(r=>r.repositoryId===scope.repositoryId)?.canonicalPath??scope.repositoryId}<ul>{scope.allowedPrefixes.map(prefix=><li key={prefix}>{prefix||"(root)"}</li>)}</ul></li>)}</ul></div>
    <div><strong>{tx("Acceptance criteria")}</strong><ul>{content.acceptanceCriteria.map(criterion=><li key={criterion.id}><strong>{criterion.id}</strong> · {criterion.description}<br/>{tx("Expected")}: {criterion.expected}<br/>{tx("Method")}: {criterion.method} · {tx(criterion.required?"Required":"Optional")}{criterion.checkIds?.length?<> · checks {criterion.checkIds.join(", ")}</>:null}</li>)}</ul></div>
    {([["Constraints",content.constraints],["Assumptions",content.assumptions],["Open questions",content.questions]] as const).map(([label,items])=><div key={label}><strong>{tx(label)}</strong>{items.length?<ul>{items.map((value,i)=><li key={i}>{value}</li>)}</ul>:<p>{tx("None")}</p>}</div>)}
    <details><summary>{tx("Immutable approval material and workflow")}</summary>
      <dl><dt>{tx("Version")}</dt><dd>v{goal.version}</dd><dt>{tx("Goal hash")}</dt><dd>{goal.hash}</dd><dt>{tx("Source")}</dt><dd>{goal.source}</dd><dt>{tx("Execution config")}</dt><dd>v{goal.envelope.execution.selectedVersion} · {goal.envelope.execution.selectedContentHash}</dd><dt>{tx("Manual acceptance")}</dt><dd>{tx(goal.envelope.execution.manualAcceptance?"Required":"Not configured")}</dd></dl>
      <h3>{tx("Repository baseline and checks")}</h3>{goal.envelope.repositories.map(r=><div key={r.repositoryId} className={styles.panel}><strong>{r.canonicalPath}</strong><p>{r.sourceBranch} · {r.baseCommit}</p><ul>{r.checks.map(c=><li key={c.id}>{c.id} · {c.argv.join(" ")} · exit {c.expectedExitCode} · {c.required?"required":"optional"}</li>)}</ul></div>)}
      <h3>{tx("Approved steps")}</h3><ol>{goal.envelope.execution.steps.map(step=><li key={step.id}>{step.id} · {step.kind} · {step.required?"required":"optional"}</li>)}</ol>
      <details><summary>{tx("Full approved material (JSON)")}</summary><pre>{JSON.stringify(goal.envelope,null,2)}</pre></details>
    </details>
  </section>;
}
function Acceptance({task,refresh}:{task:Task;refresh:()=>void}){
  const tx=useText();
  const [reason,setReason]=useState("");
  const load=useCallback((signal:AbortSignal)=>getOperation<S["AcceptanceDetail"]>("/tasks/"+pathId(task.id)+"/acceptance",signal),[task.id]);
  const state=useSnapshot(load,2500);
  const op=useMutation(()=>{state.refresh();refresh();});
  const accept=state.data;
  const decision=(decision:S["AcceptanceDecision"])=>{
    if(!accept||accept.revision!==task.revision)return;
    if(decision==="reject"&&!reason.trim())return;
    void op.run<Task>("/tasks/"+pathId(task.id)+"/acceptance",{revision:accept.revision,executionId:accept.executionId,goalHash:accept.goalHash,candidateDigest:accept.candidateDigest,decision,reason:reason.trim()||null});
  };
  return <section className={styles.panel}><h2>{tx("Manual acceptance")}</h2><LoadingError error={state.error} refresh={state.refresh}/>
    {accept?<div className={styles.detail}><p>{tx("Review the exact candidate and its evidence before deciding.")}</p><dl><dt>{tx("Goal hash")}</dt><dd>{accept.goalHash}</dd><dt>{tx("Candidate digest")}</dt><dd>{accept.candidateDigest}</dd><dt>{tx("Workspace digest")}</dt><dd>{accept.workspaceDigest}</dd></dl>
      <h3>{tx("Pending criteria")}</h3><ul>{accept.pendingCriteria.map(c=><li key={c.id}>{c.id}: {c.description} · expected {c.expected} ({c.method})</li>)}</ul>
      <h3>{tx("Candidate repositories")}</h3><ul>{accept.repositories.map(r=><li key={r.repositoryId}>{r.workingBranch} · base {r.baseCommit} · result {r.resultCommit??"not recorded"}<div className={styles.muted}>{r.workspacePath}</div></li>)}</ul>
      <h3>{tx("Verification evidence")}</h3><EvidenceList items={accept.evidence}/>
      <label>{tx("Decision reason (required for rejection)")}<textarea value={reason} onChange={e=>setReason(e.target.value)} rows={3}/></label>
      {op.error&&<p role="alert" className={styles.alert}>{op.error}</p>}
      <div className={styles.actions}><button disabled={op.busy||accept.revision!==task.revision||!task.allowedCommands.includes("accept")||!!state.error} className={styles.primary} onClick={()=>decision("accept")}>{tx("Accept exact candidate")}</button><button disabled={op.busy||!reason.trim()||accept.revision!==task.revision||!task.allowedCommands.includes("reject")||!!state.error} onClick={()=>decision("reject")}>{tx("Reject candidate")}</button></div>
    </div>:!state.error&&<p>{tx("Loading candidate…")}</p>}
  </section>;
}
function TaskDetail({id,catalog,onClose,onRefresh,initialJob,liveRevision}:{id:string;catalog:Catalog;onClose:()=>void;onRefresh:()=>void;initialJob?:string;liveRevision:number}){
  const tx=useText();
  const [jobId,setJobId]=useState(initialJob??""),[feedback,setFeedback]=useState(""),[form,setForm]=useState<"edit"|"scope"|"revision"|null>(null);
  const [formBase,setFormBase]=useState<{task:Task;goal:GoalVersion|null}|null>(null);
  const [goalVersion,setGoalVersion]=useState<number|null>(null),[historyCursor,setHistoryCursor]=useState<number|null>(null);
  const load=useCallback(async(signal:AbortSignal)=>{
    const [task,history]=await Promise.all([
      getOperation<S["CatalogDetail_Task"]>("/tasks/"+pathId(id),signal),
      getOperation<S["GoalHistory"]>("/tasks/"+pathId(id)+"/goals?limit=50"+(historyCursor===null?"":"&before="+historyCursor),signal)
    ]);
    const chosen=goalVersion??task.currentGoal?.version;
    const goal=chosen==null?null:history.items.find(g=>g.version===chosen)??await getOperation<GoalVersion>("/tasks/"+pathId(id)+"/goals/"+chosen,signal);
    return {task,history,goal};
  },[id,goalVersion,historyCursor]);
  const state=useSnapshot(load,2000,liveRevision);
  const loadJob=useCallback((signal:AbortSignal)=>jobId?getOperation<S["GoalJob"]>("/jobs/"+pathId(jobId),signal):Promise.resolve(null),[jobId]);
  const job=useSnapshot(loadJob,2000);
  const refresh=()=>{state.refresh();job.refresh();onRefresh();};
  const op=useMutation(refresh);
  const closeRef=useRef<HTMLButtonElement>(null);
  const loadedTaskId=state.data?.task.id;
  useEffect(()=>{if(loadedTaskId)closeRef.current?.focus();},[loadedTaskId]);
  if(!state.data)return <section className={styles.panel}><div className={styles.header}><h2>{tx("Task details")}</h2><button onClick={onClose}>{tx("Close details")}</button></div><LoadingError error={state.error} refresh={state.refresh}/>{!state.error&&<p>{tx("Loading task…")}</p>}</section>;
  const {task,history,goal}=state.data;
  const route="/tasks/"+pathId(task.id);
  const can=(command:string)=>task.allowedCommands.includes(command)&&!op.busy&&!state.error;
  const generate=()=>void op.run<S["GoalJob"]>(route+"/goal/generate",{revision:task.revision},res=>{setJobId(res.id);setGoalVersion(null);});
  const closeForm=()=>{setForm(null);setFormBase(null);};
  const selectCurrent=()=>{setGoalVersion(null);closeForm();};
  const openForm=(kind:"edit"|"scope"|"revision")=>{
    if(form===kind){closeForm();return;}
    setFormBase({task,goal});setForm(kind);
  };
  const staleForm=!!formBase&&isFormStale(task,formBase.task,formBase.goal?.id,form==="scope");
  const formDisabled=op.busy||staleForm||!!state.error;
  return <section className={styles.panel} aria-label={tx("Task details")}><div className={styles.header}><h2>{tx("Task details")}</h2><button ref={closeRef} onClick={onClose}>{tx("Close details")}</button></div>
    <LoadingError error={state.error} refresh={state.refresh}/>
    <div className={styles.detail}><h2>{task.title}</h2><p><TaskBadge task={task}/></p><p>{task.instructions}</p>
      <dl><dt>{tx("Task ID")}</dt><dd>{task.id}</dd><dt>{tx("Project")}</dt><dd>{catalog.projects.find(p=>p.id===task.projectId)?.name??task.projectId}</dd><dt>{tx("Repositories")}</dt><dd>{task.repositoryIds.join(", ")}</dd><dt>{tx("Priority")}</dt><dd>{task.priority}</dd><dt>{tx("Start mode")}</dt><dd>{task.startMode}</dd><dt>{tx("Execution")}</dt><dd>{task.execution.mode} · {selectedVersion(task.execution)}</dd><dt>{tx("Current Goal")}</dt><dd>{task.currentGoal?"v"+task.currentGoal.version:tx("Not drafted")}</dd><dt>{tx("Effective approval")}</dt><dd>{task.effectiveGoal?.approved?"v"+task.effectiveGoal.version:tx("Not approved")}</dd><dt>{tx("Server progress")}</dt><dd>{task.progressPercent}%</dd></dl>
      {task.blockedReason&&<p role="alert" className={styles.alert}>{task.blockedReason}</p>}{task.scopeFeedback&&<p>Scope feedback: {task.scopeFeedback}</p>}
      {op.error&&<p role="alert" className={styles.alert}>{op.error}</p>}{job.error&&<p role="alert" className={styles.alert}>{job.error}</p>}
      {job.data&&job.data.taskId===task.id&&<p role="status">{tx("Goal job")}: {tx(humanStatus(job.data.status))}{job.data.error?" · "+job.data.error:""}{isJobActive(job.data.status)?" · Refreshing…":""}</p>}
      {task.status==="GENERATING_GOAL"&&!job.data&&<p role="status">{tx("Generating Goal. Awaiting persisted result…")}</p>}
      <div className={styles.actions}>
        {task.status==="DRAFT"&&<button className={styles.primary} disabled={op.busy||!!state.error} onClick={generate}>{tx("Generate Goal")}</button>}
        {(["run","stop","retry"] as const).filter(cmd=>task.allowedCommands.includes(cmd)).map(cmd=><button key={cmd} disabled={!can(cmd)} onClick={()=>void op.run<Task>(route+"/"+cmd,{revision:task.revision})}>{tx(humanStatus(cmd)+" task")}</button>)}
        {task.allowedCommands.includes("scope-revision")&&<button disabled={!can("scope-revision")} onClick={()=>openForm("scope")}>{tx("Request scope revision")}</button>}
      </div>
      {staleForm&&<p role="alert" className={styles.alert}>{tx("Task changed while editing. This form is stale; close and reopen it before submitting.")} <button onClick={closeForm}>{tx("Close form")}</button></p>}
      {form==="scope"&&formBase&&<TaskEditor key={formBase.task.id} initial={formBase.task} catalog={catalog} projectId={formBase.task.projectId} busy={formDisabled} onCancel={closeForm} onSave={body=>{if(!formDisabled)void op.run<Task>(route+"/scope-revision",body,selectCurrent);}}/>}
      {goal&&<div className={styles.panel}><h3>{tx("Goal")} v{goal.version} · {tx(goal.approved?"Approved":"Not approved")}</h3>
        {!goal.current&&<button onClick={selectCurrent}>{tx("View current Goal")}</button>}
        <GoalFields goal={goal}/>
        {goal.source==="development_fixture"&&<p role="alert">{tx("Development fixture is not eligible for approval.")}</p>}
        {goal.envelope.goal.questions.length>0&&<p role="alert">{tx("Resolve open questions before approval.")}</p>}
        {goal.current&&task.allowedCommands.includes("revise")&&<div className={styles.actions}><button disabled={!can("revise")} onClick={()=>openForm("edit")}>{tx("Edit Goal")}</button><button disabled={!can("revise")} onClick={()=>openForm("revision")}>{tx("Request AI revision")}</button></div>}
        {goal.current&&canApprove(task,goal)&&<button className={styles.primary} disabled={op.busy||!!state.error||form!==null} onClick={()=>void op.run<Task>(route+"/goals/approve",{revision:task.revision,version:goal.version,hash:goal.hash},selectCurrent)}>{tx("Approve Goal & queue")}</button>}
        {form==="edit"&&formBase?.goal&&<GoalEditor key={formBase.goal.id} version={formBase.goal} busy={formDisabled||!task.allowedCommands.includes("revise")} onSave={edited=>{if(!formDisabled&&task.allowedCommands.includes("revise"))void op.run<Task>(route+"/goals/revise",{revision:formBase.task.revision,baseVersion:formBase.goal!.version,goal:edited},selectCurrent);}} onCancel={closeForm}/>}
        {form==="revision"&&formBase?.goal&&<form className={styles.form} onSubmit={e=>{e.preventDefault();if(formDisabled||!task.allowedCommands.includes("revise"))return;void op.run<S["GoalJob"]>(route+"/goals/revise",{revision:formBase.task.revision,baseVersion:formBase.goal!.version,feedback:feedback.trim()},result=>{setJobId(result.id);setFeedback("");selectCurrent();});}}><label>{tx("Revision instructions")}<textarea value={feedback} required onChange={e=>setFeedback(e.target.value)}/></label><button disabled={formDisabled||!can("revise")||!feedback.trim()}>{tx("Generate revision")}</button></form>}
      </div>}
      {history.items.length>0&&<details><summary>{tx("Goal version history")}</summary><ul>{history.items.map(g=><li key={g.id}><button onClick={()=>{setGoalVersion(g.version);closeForm();}}>View v{g.version} {g.current?"(current)":""} {g.approved?"(approved)":""}</button></li>)}</ul>
        <div className={styles.actions}><button disabled={historyCursor===null} onClick={()=>setHistoryCursor(null)}>{tx("Newest versions")}</button><button disabled={!history.nextCursor} onClick={()=>setHistoryCursor(history.nextCursor??null)}>{tx("Older versions")}</button></div></details>}
      {task.status==="AWAITING_ACCEPTANCE"&&<Acceptance key={task.id} task={task} refresh={refresh}/>}
      <ExecutionHistory task={task} onRefresh={refresh}/>
    </div>
  </section>;
}
function TasksPage(){
  const tx=useText();
  const search=useSearchParams();
  const [query,setQuery]=useState(""),[project,setProject]=useState(search.get("projectId")??""),[status,setStatus]=useState(""),[cursor,setCursor]=useState<string|null>(null);
  const [liveRevision,setLiveRevision]=useState(0);
  const [creating,setCreating]=useState(search.get("new")==="1"),[selected,setSelected]=useState(""),[initialJob,setInitialJob]=useState<{taskId:string;id:string}|null>(null);
  const catalog=useCatalog();
  const opener=useRef<HTMLButtonElement|null>(null);
  const createSection=useRef<HTMLElement|null>(null);
  const catalogLoaded=!!catalog.data;
  useEffect(()=>{if(creating&&catalogLoaded)createSection.current?.querySelector("input")?.focus();},[creating,catalogLoaded]);
  const request=taskQuery(query,project,status,cursor);
  const load=useCallback(async(signal:AbortSignal)=>({request,page:await getOperation<S["CatalogPage_Task"]>(request,signal)}),[request]);
  const list=useSnapshot(load,2500);
  const refresh=()=>{list.refresh();catalog.refresh();};
  const realtime=useEventRefresh(list.data?.page.eventCursor,()=>{refresh();setLiveRevision(n=>n+1);},list.data);
  const create=useMutation(refresh);
  const generate=useMutation(refresh);
  const handleCreate=(body:S["TaskCreate"]|S["ScopeRevision"])=>void create.run<Task>("/tasks",body,task=>{
    setCreating(false);setSelected(task.id);setInitialJob(null);
    void generate.run<S["GoalJob"]>("/tasks/"+pathId(task.id)+"/goal/generate",{revision:task.revision},job=>setInitialJob({taskId:task.id,id:job.id}));
  });
  const items=list.data?.request===request?list.data.page.items:null;
  return <div className={styles.page}>
    <div className={styles.header}><h1>{tx("Tasks")}</h1><button className={styles.primary} onClick={()=>setCreating(v=>!v)} aria-expanded={creating}>{tx("New task")}</button></div>
    <LoadingError error={catalog.error} refresh={catalog.refresh}/>
    {create.error&&<p role="alert" className={styles.alert}>{create.error}</p>}
    {generate.error&&<p role="alert" className={styles.alert}>Task persisted but Goal generation failed: {generate.error}. Open the task to regenerate.</p>}
    {creating&&<section ref={createSection} className={styles.panel}><h2>{tx("Create task")}</h2>{catalog.data?<TaskEditor key={project} catalog={catalog.data} projectId={project} busy={create.busy||generate.busy} onCancel={()=>setCreating(false)} onSave={handleCreate}/>:<p>{tx("Loading configuration…")}</p>}</section>}
    <section className={styles.panel}><div className={styles.toolbar}>
      <input aria-label={tx("Search tasks")} type="search" placeholder={tx("Search tasks")} value={query} onChange={e=>{setQuery(e.target.value);setCursor(null);}}/>
      <label>{tx("Project")} <select value={project} onChange={e=>{setProject(e.target.value);setCursor(null);}}><option value="">{tx("All projects")}</option>{catalog.data?.projects.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>
      <label>{tx("Status")} <select value={status} onChange={e=>{setStatus(e.target.value);setCursor(null);}}><option value="">{tx("All statuses")}</option>{taskStatuses.map(s=><option key={s} value={s}>{tx(humanStatus(s))}</option>)}</select></label>
      <button onClick={refresh}>{tx("Refresh")}</button>
    </div><LoadingError error={list.error} refresh={list.refresh}/>
    {items===null?<p role="status">{tx("Loading tasks…")}</p>:items.length===0?<p>{tx("No matching tasks.")} <Link href="/projects/">{tx("Manage projects")}</Link> {tx("or create a task.")}</p>:<div className={styles.tablewrap}><table className={styles.table}><thead><tr><th>{tx("Task")}</th><th>{tx("Execution")}</th><th>{tx("Status")}</th><th>{tx("Goal")}</th><th>{tx("Progress")}</th></tr></thead><tbody>{items.map(t=><tr key={t.id}><td><button className={styles.link} onClick={e=>{opener.current=e.currentTarget;setSelected(t.id);}}>{t.title}</button><div className={styles.muted}>{catalog.data?.projects.find(p=>p.id===t.projectId)?.name??t.projectId}</div></td><td>{tx(humanStatus(t.execution.mode))}</td><td><TaskBadge task={t}/></td><td>{t.currentGoal?"v"+t.currentGoal.version:"—"}</td><td>{t.progressPercent}%</td></tr>)}</tbody></table></div>}
    <div className={styles.actions}><button disabled={cursor===null} onClick={()=>setCursor(null)}>{tx("First page")}</button><button disabled={!list.data?.page.nextCursor||list.data.request!==request} onClick={()=>setCursor(list.data?.page.nextCursor??null)}>{tx("Next page")}</button><span className={styles.muted}>{tx(realtime==="live"?"Live connection":"Refreshing snapshots")}</span></div>
    </section>
    {selected&&catalog.data&&<TaskDetail key={selected+":"+(initialJob?.taskId===selected?initialJob.id:"")} id={selected} catalog={catalog.data} onRefresh={refresh} onClose={()=>{setSelected("");requestAnimationFrame(()=>opener.current?.focus());}} initialJob={initialJob?.taskId===selected?initialJob.id:undefined} liveRevision={liveRevision}/>}
  </div>;
}
export default function Page(){const tx=useText();return <Suspense fallback={<p>{tx("Loading tasks…")}</p>}><TasksPage/></Suspense>;}
