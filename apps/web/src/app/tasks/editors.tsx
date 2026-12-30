"use client";
import { useState, type FormEvent } from "react";
import type { S, Task, GoalVersion, ExecutionSelection } from "./model";
import { selectedExecution, selectedVersion } from "./model";
import { useRepositories } from "./hooks";
import { useText } from "./text";
import styles from "./task-chat.module.css";

type Catalog={projects:S["Project"][];agents:S["Definition_AgentConfig"][];workflows:S["Definition_WorkflowSpec"][]};
export function TaskEditor({catalog,initial,projectId,onSave,onCancel,busy}:{catalog:Catalog;initial?:Task;projectId:string;onSave:(body:S["TaskCreate"]|S["ScopeRevision"])=>void;onCancel:()=>void;busy:boolean}) {
  const tx=useText();
  const [project,setProject]=useState(initial?.projectId??projectId);
  const [title,setTitle]=useState(initial?.title??""),[instructions,setInstructions]=useState(initial?.instructions??"");
  const [selected,setSelected]=useState(initial?.repositoryIds??[]);
  const [mode,setMode]=useState<ExecutionSelection["mode"]>(initial?.execution.mode??"workflow");
  const [version,setVersion]=useState(initial?selectedVersion(initial.execution):"");
  const [priority,setPriority]=useState<S["Priority"]>(initial?.priority??"normal");
  const [startMode,setStartMode]=useState<S["StartMode"]>(initial?.startMode??"manual");
  const [feedback,setFeedback]=useState("");
  const repos=useRepositories(project);
  const choices=mode==="workflow"?catalog.workflows:catalog.agents;
  const eligible=choices.some(x=>x.latestVersion.id===version)||(initial?.execution.mode===mode&&selectedVersion(initial.execution)===version);
  const selectionValid=selected.length>0&&repos.data!==null&&selected.every(id=>repos.data?.some(r=>r.projectId===project&&r.id===id&&r.accessStatus==="available"&&!r.archivedAt));
  const submit=(event:FormEvent)=>{
    event.preventDefault();
    if(!eligible||!selectionValid||!instructions.trim()||!title.trim()||busy)return;
    const execution=selectedExecution(mode,version);
    onSave(initial?{revision:initial.revision,repositoryIds:selected,instructions:instructions.trim(),execution,feedback:feedback.trim()||null}:{title:title.trim(),instructions:instructions.trim(),projectId:project,repositoryIds:selected,execution,priority,startMode});
  };
  return <form className={styles.form} onSubmit={submit}>
    <label>{tx("Task title")}<input required value={title} maxLength={200} readOnly={!!initial} onChange={e=>setTitle(e.target.value)}/></label>
    <label>{tx("Project")}<select required value={project} disabled={!!initial||busy} onChange={e=>{setProject(e.target.value);setSelected([]);}}><option value="">{tx("Choose project")}</option>{catalog.projects.filter(p=>!p.archivedAt||p.id===project).map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>
    <fieldset className={styles.fieldset} disabled={busy}><legend>{tx("Repositories (select one or more)")}</legend>
      {repos.error&&<p role="alert" className={styles.alert}>{repos.error}</p>}
      {project&&repos.loading&&!repos.data?<p>{tx("Loading repositories…")}</p>:null}
      {project&&repos.data?.filter(r=>r.projectId===project).map(repo=><label className={styles.check} key={repo.id}><input type="checkbox" checked={selected.includes(repo.id)} disabled={!selected.includes(repo.id)&&(repo.accessStatus!=="available"||!!repo.archivedAt)} onChange={e=>setSelected(ids=>e.target.checked?[...ids,repo.id]:ids.filter(id=>id!==repo.id))}/><span>{repo.name} <small className={styles.muted}>{repo.defaultBranch} · {repo.accessStatus}</small></span></label>)}
      {project&&repos.data?.filter(r=>r.projectId===project).length===0&&<p>{tx("No repositories. Add them in Projects first.")}</p>}
    </fieldset>
    <div className={styles.fields}><label>{tx("Execution mode")}<select value={mode} onChange={e=>{setMode(e.target.value as ExecutionSelection["mode"]);setVersion("");}}><option value="workflow">{tx("Workflow")}</option><option value="single_agent">{tx("Single agent")}</option></select></label>
      <label>{tx(mode==="workflow"?"Workflow version":"Agent version")}<select required value={version} onChange={e=>setVersion(e.target.value)}><option value="">{tx("Choose version")}</option>{choices.map(c=><option value={c.latestVersion.id} key={c.id}>{c.name} · v{c.latestVersion.version}</option>)}{initial?.execution.mode===mode&&!choices.some(c=>c.latestVersion.id===selectedVersion(initial.execution))&&<option value={selectedVersion(initial.execution)}>Current pinned version ({selectedVersion(initial.execution)})</option>}</select></label></div>
    {!initial&&<div className={styles.fields}><label>{tx("Priority")}<select value={priority} onChange={e=>setPriority(e.target.value as S["Priority"])}><option value="low">{tx("Low")}</option><option value="normal">{tx("Normal")}</option><option value="high">{tx("High")}</option></select></label><label>{tx("Start mode")}<select value={startMode} onChange={e=>setStartMode(e.target.value as S["StartMode"])}><option value="manual">{tx("Manual run after approval")}</option><option value="auto">{tx("Auto start after approval")}</option></select></label></div>}
    <label>{tx("Instructions")}<textarea required value={instructions} maxLength={32768} onChange={e=>setInstructions(e.target.value)} placeholder={tx("Describe the requested outcome.")}/></label>
    {initial&&<label>{tx("Scope revision feedback")}<textarea value={feedback} maxLength={32768} onChange={e=>setFeedback(e.target.value)}/></label>}
    <p className={styles.muted}>{tx("Goal approval is required before any source-changing execution.")}</p>
    <div className={styles.actions}><button className={styles.primary} disabled={busy||!eligible||!selectionValid||!title.trim()||!instructions.trim()}>{tx(initial?"Request new scope":"Create task and generate Goal")}</button><button type="button" onClick={onCancel} disabled={busy}>{tx("Cancel")}</button></div>
  </form>;
}

const lines=(s:string)=>s.split("\n").map(x=>x.trim()).filter(Boolean);
function TextList({label,items,onChange}:{label:string;items:string[];onChange:(items:string[])=>void}){
  const [value,setValue]=useState(items.join("\n"));
  return <label>{label}<textarea value={value} onChange={e=>{setValue(e.target.value);onChange(lines(e.target.value));}}/></label>;
}
export function GoalEditor({version,busy,onSave,onCancel}:{version:GoalVersion;busy:boolean;onSave:(goal:S["Goal"])=>void;onCancel:()=>void}){
  const tx=useText();
  const [goal,setGoal]=useState<S["Goal"]>(()=>structuredClone(version.envelope.goal));
  const editCriterion=(index:number,patch:Partial<S["Criterion"]>)=>setGoal(g=>({...g,acceptanceCriteria:g.acceptanceCriteria.map((c,i)=>i===index?{...c,...patch}:c)}));
  const checks=version.envelope.repositories.flatMap(r=>r.checks.map(c=>({id:c.id,repository:r.repositoryId,name:c.argv.join(" ")})));
  const add=()=>setGoal(g=>{let i=g.acceptanceCriteria.length+1;while(g.acceptanceCriteria.some(c=>c.id==="AC-"+i))i++;return {...g,acceptanceCriteria:[...g.acceptanceCriteria,{id:"AC-"+i,description:"",expected:"",method:"manual",required:true,checkIds:[]}]};});
  return <form className={styles.form} onSubmit={e=>{e.preventDefault();if(!busy)onSave(goal);}}>
    <label>{tx("Objective")}<textarea required value={goal.objective} onChange={e=>setGoal(g=>({...g,objective:e.target.value}))}/></label>
    <fieldset className={styles.fieldset}><legend>{tx("Scope: permitted repository paths")}</legend>{goal.scope.map((scope,index)=><TextList key={scope.repositoryId} label={version.envelope.repositories.find(r=>r.repositoryId===scope.repositoryId)?.canonicalPath??scope.repositoryId} items={scope.allowedPrefixes} onChange={allowedPrefixes=>setGoal(g=>({...g,scope:g.scope.map((s,i)=>i===index?{...s,allowedPrefixes}:s)}))}/>)}</fieldset>
    <fieldset className={styles.fieldset}><legend>{tx("Acceptance criteria")}</legend>{goal.acceptanceCriteria.map((criterion,i)=><fieldset className={styles.fieldset} key={i}>
      <label>{tx("Criterion ID")}<input required value={criterion.id} onChange={e=>editCriterion(i,{id:e.target.value})}/></label>
      <label>{tx("Description")}<textarea required value={criterion.description} onChange={e=>editCriterion(i,{description:e.target.value})}/></label>
      <label>{tx("Expected result")}<textarea required value={criterion.expected} onChange={e=>editCriterion(i,{expected:e.target.value})}/></label>
      <label>{tx("Verification method")}<select value={criterion.method} onChange={e=>editCriterion(i,{method:e.target.value as S["CriterionMethod"],checkIds:[]})}>{["command","diff","review","manual"].map(m=><option key={m}>{m}</option>)}</select></label>
      {criterion.method==="command"&&<fieldset className={styles.fieldset}><legend>{tx("Approved checks")}</legend>{checks.map(check=><label key={check.id} className={styles.check}><input type="checkbox" checked={criterion.checkIds?.includes(check.id)??false} onChange={e=>editCriterion(i,{checkIds:e.target.checked?[...(criterion.checkIds??[]),check.id]:(criterion.checkIds??[]).filter(id=>id!==check.id)})}/>{check.name} ({check.repository})</label>)}</fieldset>}
      <label className={styles.check}><input type="checkbox" checked={criterion.required} onChange={e=>editCriterion(i,{required:e.target.checked})}/>{tx("Required")}</label>
      <button type="button" onClick={()=>setGoal(g=>({...g,acceptanceCriteria:g.acceptanceCriteria.filter((_,j)=>j!==i)}))}>{tx("Remove criterion")}</button>
    </fieldset>)}<button type="button" onClick={add}>{tx("Add criterion")}</button></fieldset>
    <TextList label={tx("Constraints (one per line)")} items={goal.constraints} onChange={constraints=>setGoal(g=>({...g,constraints}))}/>
    <TextList label={tx("Assumptions (one per line)")} items={goal.assumptions} onChange={assumptions=>setGoal(g=>({...g,assumptions}))}/>
    <TextList label={tx("Open questions (one per line)")} items={goal.questions} onChange={questions=>setGoal(g=>({...g,questions}))}/>
    <div className={styles.actions}><button className={styles.primary} disabled={busy||goal.acceptanceCriteria.length===0}>{tx("Save new Goal version")}</button><button type="button" disabled={busy} onClick={onCancel}>{tx("Cancel")}</button></div>
  </form>;
}
