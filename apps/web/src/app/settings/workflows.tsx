"use client";
import { useState, type FormEvent } from "react";
import { mutateOperation } from "../../lib/operations";
import { ArchiveButton, catalogPath, FilterBar, FormActions, getCatalog, getVersions, NumberField, ReadStatus, useAction, useRead, VersionHistory, type Schema } from "./catalog-ui";
import { workflowError } from "./workflow-validation";
import {useCatalogText} from "./catalog-text";
import s from "./catalog-ui.module.css";
type Workflow=Schema["Definition_WorkflowSpec"];
type Spec=Schema["WorkflowSpec"];
type Step=Schema["WorkflowStep"];
type Check=Schema["CheckSpec"]&{label:string};
type AgentOption={id:string;version:number;latest:boolean;policyId:string;name:string};
const agentLabel=(a:AgentOption,t:(s:string)=>string)=>a.name+" · v"+a.version+(a.latest?" ("+t("latest")+")":"");
async function getAgentOptions(path:string,signal:AbortSignal):Promise<AgentOption[]> {
  const agents=await getCatalog<Schema["Definition_AgentConfig"]>(path,signal);
  const result:AgentOption[]=[];
  for(const agent of agents){
    const versions=await getVersions<Schema["DefinitionVersion_AgentConfig"]>("/agents/"+encodeURIComponent(agent.id)+"/versions?limit=100",signal);
    for(const version of versions)result.push({id:version.id,version:version.version,latest:agent.latestVersion.id===version.id,policyId:version.config.toolPolicyId,name:agent.name});
  }
  return result;
}
async function getChecks(path:string,signal:AbortSignal):Promise<Check[]>{
  const projects=await getCatalog<Schema["Project"]>(path,signal);
  const result:Check[]=[];
  for(const project of projects){
    const repositories=await getCatalog<Schema["Repository"]>(catalogPath("/projects/"+encodeURIComponent(project.id)+"/repositories"),signal);
    for(const repo of repositories)for(const check of repo.checks)result.push({...check,label:project.name+" / "+repo.name+" · "+JSON.stringify(check.argv)});
  }
  return result;
}
function finalStep(dependencies:string[]=[]):Step{
  return {id:"verify-goal",name:"Verify Goal",kind:"verify_goal",agentVersionId:null,checkIds:[],dependsOn:dependencies,required:true,timeoutSeconds:600,onFail:"fail"};
}
function blank():Spec{return {name:"",steps:[finalStep()],retryPolicy:{maxTransientRetries:1,maxFixRounds:0},manualAcceptance:false,repairAgentVersionId:null};}
function newStep(kind:"agent"|"check",current:Step[]):Step{
  let n=1;while(current.some(s=>s.id===kind+"-"+n))n++;
  const previous=current.filter(s=>s.required&&s.kind!=="verify_goal").at(-1);
  return {id:kind+"-"+n,name:kind==="agent"?"Agent "+n:"Check "+n,kind,agentVersionId:null,checkIds:[],dependsOn:previous?[previous.id]:[],required:true,timeoutSeconds:600,onFail:"fail"};
}
function WorkflowForm({workflow,agents,checks,policies,onCancel,onSaved}:{workflow?:Workflow;agents:AgentOption[];checks:Check[];policies:Schema["ToolPolicy"][];onCancel:()=>void;onSaved:()=>void}){
  const t=useCatalogText();
  const [config,setConfig]=useState<Spec>(workflow?.latestVersion.config??blank());
  const patch=(update:Partial<Spec>)=>setConfig(old=>({...old,...update}));
  const action=useAction(onSaved);
  const writers=agents.filter(a=>policies.find(p=>p.id===a.policyId)?.policy.writeApprovedScope);
  function updateStep(id:string,update:Partial<Step>){
    setConfig(old=>({...old,steps:old.steps.map(step=>step.id===id?{...step,...update}:step)}));
  }
  function toggleDependency(step:Step,dependency:string,checked:boolean){
    updateStep(step.id,{dependsOn:checked?[...step.dependsOn,dependency]:step.dependsOn.filter(id=>id!==dependency)});
  }
  function add(kind:"agent"|"check"){
    setConfig(old=>{
      const next=newStep(kind,old.steps);
      const predecessors=old.steps.filter(s=>s.kind!=="verify_goal");
      const final=old.steps.find(s=>s.kind==="verify_goal")??finalStep();
      return {...old,steps:[...predecessors,next,{...final,dependsOn:[...final.dependsOn,next.id]}]};
    });
  }
  function remove(id:string){
    setConfig(old=>({...old,steps:old.steps.filter(s=>s.id!==id).map(s=>({...s,dependsOn:s.dependsOn.filter(d=>d!==id)}))}));
  }
  function template(names:string[],name:string){
    const selected=names.map(n=>agents.find(a=>a.name.toLowerCase()===n.toLowerCase()&&a.latest));
    if(selected.some(a=>!a))return;
    const steps:Step[]=selected.map((a,i)=>({id:"agent-"+(i+1),name:names[i],kind:"agent",agentVersionId:a!.id,checkIds:[],dependsOn:i?["agent-"+i]:[],required:true,timeoutSeconds:600,onFail:"fail"}));
    setConfig({...blank(),name,steps:[...steps,finalStep([steps.at(-1)!.id])]});
  }
  function has(names:string[]){return names.every(n=>agents.some(a=>a.name.toLowerCase()===n.toLowerCase()&&a.latest));}
  async function submit(e:FormEvent){
    e.preventDefault();
    await action.run(async()=>{
      const error=workflowError(config);if(error)throw new Error(error);
      for(const step of config.steps){
        if(step.kind==="agent"&&!agents.some(a=>a.id===step.agentVersionId))throw new Error("Select an available agent version.");
        if(step.kind==="check"&&step.checkIds?.some(id=>!checks.some(c=>c.id===id)))throw new Error("Select available repository checks.");
      }
      if(config.repairAgentVersionId&&!writers.some(a=>a.id===config.repairAgentVersionId))throw new Error("Repair must use a version with write-approved-scope permission.");
      const body={...config,name:config.name.trim()};
      if(workflow)await mutateOperation<Workflow>("/workflows/"+encodeURIComponent(workflow.id),"PATCH",{revision:workflow.revision,config:body});
      else await action.create<Workflow>("/workflows",body);
    });
  }
  return <form className={s.form} onSubmit={submit}><fieldset disabled={action.busy} className={s.details}>
    <legend>{t(workflow?"Edit workflow":"Create workflow")}</legend>
    {!workflow&&<div className={s.actions}>
      <button type="button" disabled={!has(["Developer","Reviewer","Tester"])} onClick={()=>template(["Developer","Reviewer","Tester"],"Implement & review")}>{t('Implement & review template')}</button>
      <button type="button" disabled={!has(["Developer","Tester"])} onClick={()=>template(["Developer","Tester"],"Quick bug fix")}>{t('Quick bug fix template')}</button>
    </div>}
    <label>{t('Workflow name')}<input required maxLength={200} value={config.name} onChange={e=>patch({name:e.target.value})}/></label>
    <div className={s.columns}>
      <NumberField label={t('Maximum transient retries')} min={0} max={3} value={config.retryPolicy.maxTransientRetries} onChange={n=>setConfig(old=>({...old,retryPolicy:{...old.retryPolicy,maxTransientRetries:n}}))}/>
      <NumberField label={t('Maximum fix rounds')} min={0} max={5} value={config.retryPolicy.maxFixRounds} onChange={n=>setConfig(old=>({...old,retryPolicy:{...old.retryPolicy,maxFixRounds:n}}))}/>
    </div>
    <label>{t('Designated repair agent version')}<select value={config.repairAgentVersionId??""} onChange={e=>patch({repairAgentVersionId:e.target.value||null})}>
      <option value="">{t('None')}</option>{config.repairAgentVersionId&&!writers.some(a=>a.id===config.repairAgentVersionId)&&<option disabled value={config.repairAgentVersionId}>{t('Unavailable repair version')}</option>}{writers.map(a=><option key={a.id} value={a.id}>{agentLabel(a,t)}</option>)}
    </select></label>
    <label className={s.check}><input type="checkbox" checked={config.manualAcceptance} onChange={e=>patch({manualAcceptance:e.target.checked})}/>{t('Require manual acceptance')}</label>
    <p className={s.muted}>{t('Required steps must reach the single final Verify Goal gate. A required step may not depend on an optional step. The server also validates all references and cycles.')}</p>
    {config.steps.map((step,i)=><fieldset className={s.details} key={step.id}>
      <legend>{t('Step')} {i+1} · {step.kind==="verify_goal"?"Verify Goal":t(step.kind==="check"?"Check":"Agent")} ({step.id})</legend>
      <label>{t('Step name')}<input required maxLength={200} value={step.name} onChange={e=>updateStep(step.id,{name:e.target.value})}/></label>
      {step.kind==="agent"&&<label>{t('Agent version')}<select required value={step.agentVersionId??""} onChange={e=>updateStep(step.id,{agentVersionId:e.target.value||null})}>
        <option value="">{t('Select an agent version')}</option>{step.agentVersionId&&!agents.some(a=>a.id===step.agentVersionId)&&<option disabled value={step.agentVersionId}>{t('Unavailable version (')}{step.agentVersionId})</option>}{agents.map(a=><option value={a.id} key={a.id}>{agentLabel(a,t)}</option>)}
      </select></label>}
      {step.kind==="check"&&<fieldset className={s.details}><legend>{t('Approved repository checks')}</legend>
        {!checks.length&&<p>{t('No approved checks. Configure them in Projects.')}</p>}
        {step.checkIds?.filter(id=>!checks.some(c=>c.id===id)).map(id=><label key={id} className={s.check}><input checked type="checkbox" onChange={()=>updateStep(step.id,{checkIds:step.checkIds!.filter(c=>c!==id)})}/>{t('Unavailable check:')} {id}</label>)}
        {checks.map(check=><label className={s.check} key={check.id}><input type="checkbox" checked={step.checkIds?.includes(check.id)??false} onChange={e=>updateStep(step.id,{checkIds:e.target.checked?[...step.checkIds??[],check.id]:(step.checkIds??[]).filter(id=>id!==check.id)})}/>{check.label}</label>)}
      </fieldset>}
      <fieldset className={s.details}><legend>{t('Depends on')}</legend>
        {config.steps.filter(d=>d.id!==step.id&&d.kind!=="verify_goal").map(d=><label className={s.check} key={d.id}><input type="checkbox" checked={step.dependsOn.includes(d.id)} onChange={e=>toggleDependency(step,d.id,e.target.checked)}/>{d.name} ({d.id})</label>)}
        {!config.steps.some(d=>d.id!==step.id&&d.kind!=="verify_goal")&&<p>{t('No other predecessor steps.')}</p>}
      </fieldset>
      <div className={s.columns}>
        <NumberField label={t('Step timeout (seconds)')} min={1} max={7200} value={step.timeoutSeconds} onChange={timeoutSeconds=>updateStep(step.id,{timeoutSeconds})}/>
        <label>{t('On failure')}<select value={step.onFail} onChange={e=>updateStep(step.id,{onFail:e.target.value as Schema["OnFail"]})}><option value="fail">{t('Fail')}</option><option value="block">{t('Block')}</option><option value="retry">{t('Retry')}</option><option value="fix">{t('Fix')}</option></select></label>
      </div>
      <label className={s.check}><input type="checkbox" checked={step.required} disabled={step.kind==="verify_goal"} onChange={e=>updateStep(step.id,{required:e.target.checked})}/>{t('Required step')}</label>
      {step.kind!=="verify_goal"&&<button type="button" onClick={()=>remove(step.id)}>{t('Remove step')} {i+1}</button>}
    </fieldset>)}
    <div className={s.actions}><button type="button" disabled={config.steps.length>=30} onClick={()=>add("agent")}>{t('Add agent step')}</button><button type="button" disabled={config.steps.length>=30} onClick={()=>add("check")}>{t('Add check step')}</button></div>
    <FormActions busy={action.busy} error={action.error} onCancel={onCancel} save={t(workflow?"Save new workflow version":"Create workflow")}/>
  </fieldset></form>;
}
export function WorkflowsPanel(){
  const t=useCatalogText();
  const [epoch,refresh]=useState(0),[q,setQ]=useState(""),[archived,setArchived]=useState(false);
  const [edit,setEdit]=useState<Workflow|null>();
  const workflows=useRead<Workflow[]>(catalogPath("/workflows",q,archived),epoch,getCatalog);
  const agents=useRead<AgentOption[]>(catalogPath("/agents"),epoch,getAgentOptions);
  const checks=useRead<Check[]>(catalogPath("/projects"),epoch,getChecks);
  const policies=useRead<Schema["ToolPolicy"][]>("/settings/tool-policies",epoch);
  const ready=agents.data&&checks.data&&policies.data;
  const save=()=>{setEdit(undefined);refresh(n=>n+1)};
  return <section className={s.panel} aria-label={t('Workflows')}>
    <div className={s.heading}><h2>{t('Workflows')}</h2><button className={s.primary} disabled={!ready} onClick={()=>setEdit(null)}>{t('Create workflow')}</button></div>
    <FilterBar q={q} setQ={setQ} archived={archived} setArchived={setArchived}/>
    {[workflows,agents,checks,policies].map((r,i)=><ReadStatus key={i} {...r} onRetry={()=>refresh(n=>n+1)}/>)}
    {edit!==undefined&&agents.data&&checks.data&&policies.data&&<WorkflowForm key={edit?.id??"new"} workflow={edit??undefined} agents={agents.data} checks={checks.data} policies={policies.data} onSaved={save} onCancel={()=>setEdit(undefined)}/>}
    {workflows.data&&(!workflows.data.length?<p>{t('No matching workflows.')}</p>:<div className={s.columns}>{workflows.data.map(w=><article className={s.panel} key={w.id}>
      <h3>{w.name}</h3><p>{t('Version')} {w.latestVersion.version} · {t(w.archivedAt?"Archived":"Active")}</p>
      <ol>{w.latestVersion.config.steps.map(step=><li key={step.id}>{step.name}{" ("+t(step.required?"Required":"Optional")+")"}<div className={s.muted}>{step.kind==="verify_goal"?t("Final verification"):step.kind==="check"?t("Approved checks"):agents.data?.find(a=>a.id===step.agentVersionId)?agentLabel(agents.data.find(a=>a.id===step.agentVersionId)!,t):t("Agent version")}{step.dependsOn.length?" · "+t("Depends on")+" "+step.dependsOn.join(", "):""}</div></li>)}</ol>
      <div className={s.actions}>{!w.archivedAt&&<><button disabled={!ready} onClick={()=>setEdit(w)}>{t('Edit')} {w.name}</button><ArchiveButton name={w.name} path={"/workflows/"+encodeURIComponent(w.id)+"/archive"} revision={w.revision} onSaved={save} description={t('Archive this workflow? Existing history is preserved.')}/></>}</div>
      <VersionHistory path={"/workflows/"+encodeURIComponent(w.id)+"/versions"}/>
    </article>)}</div>)}
  </section>;
}
