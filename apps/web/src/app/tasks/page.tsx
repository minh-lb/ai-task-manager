"use client";
import { Suspense, useCallback, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import Link from "next/link";
import { getOperation } from "../../lib/operations";
import { canApprove,humanStatus,taskQuery,taskStatuses,isJobActive,selectedVersion,type S,type Task,type GoalVersion } from "./model";
import { pathId,useCatalog,useMutation,useSnapshot } from "./hooks";
import { TaskEditor,GoalEditor } from "./editors";
import { EvidenceList,ExecutionHistory } from "./executions";
import styles from "./task-chat.module.css";

type Catalog=NonNullable<ReturnType<typeof useCatalog>["data"]>;
function LoadingError({error,refresh}:{error:string;refresh:()=>void}){
  return error?<p className={styles.alert} role="alert">{error} <button onClick={refresh}>Refresh</button></p>:null;
}
function TaskBadge({task}:{task:Task}){return <span className={styles.badge} data-status={task.status}>{humanStatus(task.status)}</span>;}
function GoalFields({goal}:{goal:GoalVersion}){
  const content=goal.envelope.goal;
  return <section className={styles.detail}>
    <p><strong>Objective: </strong>{content.objective}</p>
    <div><strong>Scope</strong><ul>{content.scope.map(scope=><li key={scope.repositoryId}>{goal.envelope.repositories.find(r=>r.repositoryId===scope.repositoryId)?.canonicalPath??scope.repositoryId}<ul>{scope.allowedPrefixes.map(prefix=><li key={prefix}>{prefix||"(root)"}</li>)}</ul></li>)}</ul></div>
    <div><strong>Acceptance criteria</strong><ul>{content.acceptanceCriteria.map(criterion=><li key={criterion.id}><strong>{criterion.id}</strong> · {criterion.description}<br/>Expected: {criterion.expected}<br/>Method: {criterion.method} · {criterion.required?"Required":"Optional"}{criterion.checkIds?.length?<> · checks {criterion.checkIds.join(", ")}</>:null}</li>)}</ul></div>
    {([["Constraints",content.constraints],["Assumptions",content.assumptions],["Open questions",content.questions]] as const).map(([label,items])=><div key={label}><strong>{label}</strong>{items.length?<ul>{items.map((value,i)=><li key={i}>{value}</li>)}</ul>:<p>None</p>}</div>)}
    <details><summary>Immutable approval material and workflow</summary>
      <dl><dt>Version</dt><dd>v{goal.version}</dd><dt>Goal hash</dt><dd>{goal.hash}</dd><dt>Source</dt><dd>{goal.source}</dd><dt>Execution config</dt><dd>v{goal.envelope.execution.selectedVersion} · {goal.envelope.execution.selectedContentHash}</dd><dt>Manual acceptance</dt><dd>{goal.envelope.execution.manualAcceptance?"Required":"Not configured"}</dd></dl>
      <h3>Repository baseline and checks</h3>{goal.envelope.repositories.map(r=><div key={r.repositoryId} className={styles.panel}><strong>{r.canonicalPath}</strong><p>{r.sourceBranch} · {r.baseCommit}</p><ul>{r.checks.map(c=><li key={c.id}>{c.id} · {c.argv.join(" ")} · exit {c.expectedExitCode} · {c.required?"required":"optional"}</li>)}</ul></div>)}
      <h3>Approved steps</h3><ol>{goal.envelope.execution.steps.map(step=><li key={step.id}>{step.id} · {step.kind} · {step.required?"required":"optional"}</li>)}</ol>
      <details><summary>Full approved material (JSON)</summary><pre>{JSON.stringify(goal.envelope,null,2)}</pre></details>
    </details>
  </section>;
}
function Acceptance({task,refresh}:{task:Task;refresh:()=>void}){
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
  return <section className={styles.panel}><h2>Manual acceptance</h2><LoadingError error={state.error} refresh={state.refresh}/>
    {accept?<div className={styles.detail}><p>Review the exact candidate and its evidence before deciding.</p><dl><dt>Goal hash</dt><dd>{accept.goalHash}</dd><dt>Candidate digest</dt><dd>{accept.candidateDigest}</dd><dt>Workspace digest</dt><dd>{accept.workspaceDigest}</dd></dl>
      <h3>Pending criteria</h3><ul>{accept.pendingCriteria.map(c=><li key={c.id}>{c.id}: {c.description} · expected {c.expected} ({c.method})</li>)}</ul>
      <h3>Candidate repositories</h3><ul>{accept.repositories.map(r=><li key={r.repositoryId}>{r.workingBranch} · base {r.baseCommit} · result {r.resultCommit??"not recorded"}<div className={styles.muted}>{r.workspacePath}</div></li>)}</ul>
      <h3>Verification evidence</h3><EvidenceList items={accept.evidence}/>
      <label>Decision reason (required for rejection)<textarea value={reason} onChange={e=>setReason(e.target.value)} rows={3}/></label>
      {op.error&&<p role="alert" className={styles.alert}>{op.error}</p>}
      <div className={styles.actions}><button disabled={op.busy||accept.revision!==task.revision||!task.allowedCommands.includes("accept")||!!state.error} className={styles.primary} onClick={()=>decision("accept")}>Accept exact candidate</button><button disabled={op.busy||!reason.trim()||accept.revision!==task.revision||!task.allowedCommands.includes("reject")||!!state.error} onClick={()=>decision("reject")}>Reject candidate</button></div>
    </div>:!state.error&&<p>Loading candidate…</p>}
  </section>;
}
function TaskDetail({id,catalog,onClose,onRefresh,initialJob}:{id:string;catalog:Catalog;onClose:()=>void;onRefresh:()=>void;initialJob?:string}){
  const [jobId,setJobId]=useState(initialJob??""),[feedback,setFeedback]=useState(""),[form,setForm]=useState<"edit"|"scope"|"revision"|null>(null);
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
  const state=useSnapshot(load,2000);
  const loadJob=useCallback((signal:AbortSignal)=>jobId?getOperation<S["GoalJob"]>("/jobs/"+pathId(jobId),signal):Promise.resolve(null),[jobId]);
  const job=useSnapshot(loadJob,2000);
  const refresh=()=>{state.refresh();job.refresh();onRefresh();};
  const op=useMutation(refresh);
  const closeRef=useRef<HTMLButtonElement>(null);
  if(!state.data)return <section className={styles.panel}><div className={styles.header}><h2>Task details</h2><button onClick={onClose}>Close details</button></div><LoadingError error={state.error} refresh={state.refresh}/>{!state.error&&<p>Loading task…</p>}</section>;
  const {task,history,goal}=state.data;
  const route="/tasks/"+pathId(task.id);
  const can=(command:string)=>task.allowedCommands.includes(command)&&!op.busy&&!state.error;
  const generate=()=>void op.run<S["GoalJob"]>(route+"/goal/generate",{revision:task.revision},res=>{setJobId(res.id);setGoalVersion(null);});
  const selectCurrent=()=>{setGoalVersion(null);setForm(null);};
  return <section className={styles.panel} aria-label="Task details"><div className={styles.header}><h2>Task details</h2><button ref={closeRef} onClick={onClose}>Close details</button></div>
    <LoadingError error={state.error} refresh={state.refresh}/>
    <div className={styles.detail}><h2>{task.title}</h2><p><TaskBadge task={task}/></p><p>{task.instructions}</p>
      <dl><dt>Task ID</dt><dd>{task.id}</dd><dt>Project</dt><dd>{catalog.projects.find(p=>p.id===task.projectId)?.name??task.projectId}</dd><dt>Repositories</dt><dd>{task.repositoryIds.join(", ")}</dd><dt>Priority</dt><dd>{task.priority}</dd><dt>Start mode</dt><dd>{task.startMode}</dd><dt>Execution</dt><dd>{task.execution.mode} · {selectedVersion(task.execution)}</dd><dt>Current Goal</dt><dd>{task.currentGoal?"v"+task.currentGoal.version:"Not drafted"}</dd><dt>Effective approval</dt><dd>{task.effectiveGoal?.approved?"v"+task.effectiveGoal.version:"Not approved"}</dd><dt>Server progress</dt><dd>{task.progressPercent}%</dd></dl>
      {task.blockedReason&&<p role="alert" className={styles.alert}>{task.blockedReason}</p>}{task.scopeFeedback&&<p>Scope feedback: {task.scopeFeedback}</p>}
      {op.error&&<p role="alert" className={styles.alert}>{op.error}</p>}{job.error&&<p role="alert" className={styles.alert}>{job.error}</p>}
      {job.data&&job.data.taskId===task.id&&<p role="status">Goal job: {humanStatus(job.data.status)}{job.data.error?" · "+job.data.error:""}{isJobActive(job.data.status)?" · Refreshing…":""}</p>}
      {task.status==="GENERATING_GOAL"&&!job.data&&<p role="status">Generating Goal. Awaiting persisted result…</p>}
      <div className={styles.actions}>
        {task.status==="DRAFT"&&<button className={styles.primary} disabled={op.busy||!!state.error} onClick={generate}>Generate Goal</button>}
        {(["run","stop","retry"] as const).filter(cmd=>task.allowedCommands.includes(cmd)).map(cmd=><button key={cmd} disabled={!can(cmd)} onClick={()=>void op.run<Task>(route+"/"+cmd,{revision:task.revision})}>{humanStatus(cmd)} task</button>)}
        {task.allowedCommands.includes("scope-revision")&&<button disabled={!can("scope-revision")} onClick={()=>setForm(form==="scope"?null:"scope")}>Request scope revision</button>}
      </div>
      {form==="scope"&&<TaskEditor key={task.id+":"+task.revision} initial={task} catalog={catalog} projectId={task.projectId} busy={op.busy} onCancel={()=>setForm(null)} onSave={body=>void op.run<Task>(route+"/scope-revision",body,()=>{setForm(null);setGoalVersion(null);})}/>}
      {goal&&<div className={styles.panel}><h3>Goal v{goal.version} {goal.approved?"· Approved":"· Not approved"}</h3>
        {!goal.current&&<button onClick={selectCurrent}>View current Goal</button>}
        <GoalFields goal={goal}/>
        {goal.source==="development_fixture"&&<p role="alert">Development fixture is not eligible for approval.</p>}
        {goal.envelope.goal.questions.length>0&&<p role="alert">Resolve open questions before approval.</p>}
        {goal.current&&task.allowedCommands.includes("revise")&&<div className={styles.actions}><button disabled={!can("revise")} onClick={()=>setForm(form==="edit"?null:"edit")}>Edit Goal</button><button disabled={!can("revise")} onClick={()=>setForm(form==="revision"?null:"revision")}>Request AI revision</button></div>}
        {goal.current&&canApprove(task,goal)&&<button className={styles.primary} disabled={op.busy||!!state.error||form!==null} onClick={()=>void op.run<Task>(route+"/goals/approve",{revision:task.revision,version:goal.version,hash:goal.hash},selectCurrent)}>Approve Goal &amp; queue</button>}
        {form==="edit"&&goal.current&&task.allowedCommands.includes("revise")&&<GoalEditor key={goal.id} version={goal} busy={op.busy} onSave={edited=>void op.run<Task>(route+"/goals/revise",{revision:task.revision,baseVersion:goal.version,goal:edited},selectCurrent)} onCancel={()=>setForm(null)}/>}
        {form==="revision"&&goal.current&&task.allowedCommands.includes("revise")&&<form className={styles.form} onSubmit={e=>{e.preventDefault();void op.run<S["GoalJob"]>(route+"/goals/revise",{revision:task.revision,baseVersion:goal.version,feedback:feedback.trim()},result=>{setJobId(result.id);setFeedback("");selectCurrent();});}}><label>Revision instructions<textarea value={feedback} required onChange={e=>setFeedback(e.target.value)}/></label><button disabled={!can("revise")||!feedback.trim()}>Generate revision</button></form>}
      </div>}
      {history.items.length>0&&<details><summary>Goal version history</summary><ul>{history.items.map(g=><li key={g.id}><button onClick={()=>{setGoalVersion(g.version);setForm(null);}}>View v{g.version} {g.current?"(current)":""} {g.approved?"(approved)":""}</button></li>)}</ul>
        <div className={styles.actions}><button disabled={historyCursor===null} onClick={()=>setHistoryCursor(null)}>Newest versions</button><button disabled={!history.nextCursor} onClick={()=>setHistoryCursor(history.nextCursor??null)}>Older versions</button></div></details>}
      {task.status==="AWAITING_ACCEPTANCE"&&<Acceptance key={task.id} task={task} refresh={refresh}/>}
      <ExecutionHistory task={task} onRefresh={refresh}/>
    </div>
  </section>;
}
function TasksPage(){
  const search=useSearchParams();
  const [query,setQuery]=useState(""),[project,setProject]=useState(search.get("projectId")??""),[status,setStatus]=useState(""),[cursor,setCursor]=useState<string|null>(null);
  const [creating,setCreating]=useState(search.get("new")==="1"),[selected,setSelected]=useState(""),[initialJob,setInitialJob]=useState<{taskId:string;id:string}|null>(null);
  const catalog=useCatalog();
  const request=taskQuery(query,project,status,cursor);
  const load=useCallback(async(signal:AbortSignal)=>({request,page:await getOperation<S["CatalogPage_Task"]>(request,signal)}),[request]);
  const list=useSnapshot(load,2500);
  const refresh=()=>{list.refresh();catalog.refresh();};
  const create=useMutation(refresh);
  const generate=useMutation(refresh);
  const handleCreate=(body:S["TaskCreate"]|S["ScopeRevision"])=>void create.run<Task>("/tasks",body,task=>{
    setCreating(false);setSelected(task.id);setInitialJob(null);
    void generate.run<S["GoalJob"]>("/tasks/"+pathId(task.id)+"/goal/generate",{revision:task.revision},job=>setInitialJob({taskId:task.id,id:job.id}));
  });
  const items=list.data?.request===request?list.data.page.items:null;
  return <div className={styles.page}>
    <div className={styles.header}><h1>Tasks</h1><button className={styles.primary} onClick={()=>setCreating(v=>!v)} aria-expanded={creating}>New task</button></div>
    <LoadingError error={catalog.error} refresh={catalog.refresh}/>
    {create.error&&<p role="alert" className={styles.alert}>{create.error}</p>}
    {generate.error&&<p role="alert" className={styles.alert}>Task persisted but Goal generation failed: {generate.error}. Open the task to regenerate.</p>}
    {creating&&<section className={styles.panel}><h2>Create task</h2>{catalog.data?<TaskEditor key={project} catalog={catalog.data} projectId={project} busy={create.busy||generate.busy} onCancel={()=>setCreating(false)} onSave={handleCreate}/>:<p>Loading configuration…</p>}</section>}
    <section className={styles.panel}><div className={styles.toolbar}>
      <input aria-label="Search tasks" type="search" placeholder="Search tasks" value={query} onChange={e=>{setQuery(e.target.value);setCursor(null);}}/>
      <label>Project <select value={project} onChange={e=>{setProject(e.target.value);setCursor(null);}}><option value="">All projects</option>{catalog.data?.projects.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>
      <label>Status <select value={status} onChange={e=>{setStatus(e.target.value);setCursor(null);}}><option value="">All statuses</option>{taskStatuses.map(s=><option key={s} value={s}>{humanStatus(s)}</option>)}</select></label>
      <button onClick={refresh}>Refresh</button>
    </div><LoadingError error={list.error} refresh={list.refresh}/>
    {items===null?<p role="status">Loading tasks…</p>:items.length===0?<p>No matching tasks. <Link href="/projects/">Manage projects</Link> or create a task.</p>:<div className={styles.tablewrap}><table className={styles.table}><thead><tr><th>Task</th><th>Execution</th><th>Status</th><th>Goal</th><th>Progress</th></tr></thead><tbody>{items.map(t=><tr key={t.id}><td><button className={styles.link} onClick={()=>setSelected(t.id)}>{t.title}</button><div className={styles.muted}>{catalog.data?.projects.find(p=>p.id===t.projectId)?.name??t.projectId}</div></td><td>{humanStatus(t.execution.mode)}</td><td><TaskBadge task={t}/></td><td>{t.currentGoal?"v"+t.currentGoal.version:"—"}</td><td>{t.progressPercent}%</td></tr>)}</tbody></table></div>}
    <div className={styles.actions}><button disabled={cursor===null} onClick={()=>setCursor(null)}>First page</button><button disabled={!list.data?.page.nextCursor||list.data.request!==request} onClick={()=>setCursor(list.data?.page.nextCursor??null)}>Next page</button><span className={styles.muted}>Server status refreshed automatically.</span></div>
    </section>
    {selected&&catalog.data&&<TaskDetail key={selected+":"+(initialJob?.taskId===selected?initialJob.id:"")} id={selected} catalog={catalog.data} onRefresh={refresh} onClose={()=>setSelected("")} initialJob={initialJob?.taskId===selected?initialJob.id:undefined}/>}
  </div>;
}
export default function Page(){return <Suspense fallback={<p>Loading tasks…</p>}><TasksPage/></Suspense>;}
