"use client";
import { useState, type FormEvent } from "react";
import { mutateOperation } from "../../lib/operations";
import { ArchiveButton, catalogPath, FilterBar, FormActions, getCatalog, NumberField, ReadStatus, useAction, useRead, VersionHistory, type Schema } from "./catalog-ui";
import {useCatalogText} from "./catalog-text";
import s from "./catalog-ui.module.css";
type Agent=Schema["Definition_AgentConfig"];
type Config=Schema["AgentConfig"];
type Provider=Schema["Provider"];
type Capability=Schema["ProviderCapability"];
type Policy=Schema["ToolPolicy"];
type Skill=Schema["SkillVersion"];
type Template=Schema["AgentTemplate"];
function AgentForm({agent,providers,capabilities,policies,skills,templates,onSaved,onCancel}:{agent?:Agent;providers:Provider[];capabilities:Capability[];policies:Policy[];skills:Skill[];templates:Template[];onSaved:()=>void;onCancel:()=>void}){
  const t=useCatalogText();
  const [config,setConfig]=useState<Config>(agent?.latestVersion.config??{name:"",providerId:"",model:"",systemPrompt:"",skillVersionIds:[],toolPolicyId:"",timeoutSeconds:600});
  const patch=(update:Partial<Config>)=>setConfig(old=>({...old,...update}));
  const provider=providers.find(p=>p.id===config.providerId);
  const models=capabilities.find(c=>c.kind===provider?.kind)?.models??[];
  const policy=policies.find(p=>p.id===config.toolPolicyId);
  const action=useAction(onSaved);
  async function submit(e:FormEvent){
    e.preventDefault();
    await action.run(async()=>{
      if(!config.name.trim()||!provider||!models.includes(config.model)||!policy||!config.systemPrompt.trim())throw new Error("Name, supported provider/model, system prompt and tool policy are required.");
      const body={...config,name:config.name.trim()};
      if(agent) await mutateOperation<Agent>("/agents/"+encodeURIComponent(agent.id),"PATCH",{revision:agent.revision,config:body});
      else await action.create<Agent>("/agents",body);
    });
  }
  return <form onSubmit={submit} className={s.form}><fieldset className={s.details} disabled={action.busy}>
    <legend>{t(agent?"Edit agent":"Create agent")}</legend>
    <label>{t('Start from template')}<select value="" onChange={e=>{
      const template=templates.find(t=>t.name===e.target.value);
      if(template) patch({name:template.name,systemPrompt:template.systemPrompt,toolPolicyId:template.toolPolicyId});
    }}><option value="">{t('Select a trusted template')}</option>{templates.map(t=><option key={t.name}>{t.name}</option>)}</select></label>
    <label>{t('Agent name')}<input value={config.name} required maxLength={200} onChange={e=>patch({name:e.target.value})}/></label>
    <label>{t('Provider')}<select value={config.providerId} required onChange={e=>{
      const chosen=providers.find(p=>p.id===e.target.value);
      patch({providerId:e.target.value,model:chosen?.model??""});
    }}><option value="">{t('Select provider')}</option>{!provider&&config.providerId&&<option value={config.providerId} disabled>{t('Unavailable provider (')}{config.providerId})</option>}{providers.map(p=><option value={p.id} key={p.id}>{p.name} ({p.kind})</option>)}</select></label>
    <label>{t('Model')}<select value={config.model} required disabled={!provider} onChange={e=>patch({model:e.target.value})}><option value="">{t('Select supported model')}</option>{models.map(m=><option key={m}>{m}</option>)}</select></label>
    <label>{t('System prompt')}<textarea required maxLength={32768} value={config.systemPrompt} onChange={e=>patch({systemPrompt:e.target.value})}/></label>
    <p className={s.muted}>{t('Do not put API keys or confidential credentials in prompts.')}</p>
    <label>{t('Tool permission policy')}<select value={config.toolPolicyId} required onChange={e=>patch({toolPolicyId:e.target.value})}><option value="">{t('Select a trusted policy')}</option>{policies.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>
    {policy&&<p className={s.muted}>{t('Read approved scope:')} {t(policy.policy.readApprovedScope?"Yes":"No")} · {t("Write:")} {t(policy.policy.writeApprovedScope?"Yes":"No")} · {t("Approved checks:")} {t(policy.policy.approvedChecks?"Yes":"No")} · {t("Network:")} {t(policy.policy.network?"Yes":"No")}</p>}
    <NumberField label={t('Timeout (seconds)')} value={config.timeoutSeconds} min={1} max={7200} onChange={timeoutSeconds=>patch({timeoutSeconds})}/>
    <fieldset className={s.details}><legend>{t('Trusted skill versions')}</legend>
      {!skills.length&&<p>{t('No trusted skills imported.')}</p>}
      {skills.map(skill=><label key={skill.id} className={s.check}><input type="checkbox" checked={config.skillVersionIds.includes(skill.id)} onChange={e=>patch({skillVersionIds:e.target.checked?[...config.skillVersionIds,skill.id]:config.skillVersionIds.filter(id=>id!==skill.id)})}/>{skill.name} · v{skill.version}</label>)}
    </fieldset>
    <p className={s.muted}>{t('Saving creates an immutable version; existing approved executions keep their original configuration.')}</p>
    <FormActions busy={action.busy} error={action.error} onCancel={onCancel} save={t(agent?"Save new version":"Create agent")}/>
  </fieldset></form>;
}
export function AgentsPanel(){
  const t=useCatalogText();
  const [epoch,refresh]=useState(0),[q,setQ]=useState(""),[archived,setArchived]=useState(false);
  const [edit,setEdit]=useState<Agent|null>();
  const agents=useRead<Agent[]>(catalogPath("/agents",q,archived),epoch,getCatalog);
  const providers=useRead<Provider[]>(catalogPath("/settings/providers"),epoch,getCatalog);
  const capabilities=useRead<Capability[]>("/settings/provider-capabilities",epoch);
  const policies=useRead<Policy[]>("/settings/tool-policies",epoch);
  const skills=useRead<Skill[]>(catalogPath("/settings/skills"),epoch,getCatalog);
  const templates=useRead<Template[]>("/settings/agent-templates",epoch);
  const ready=providers.data&&capabilities.data&&policies.data&&skills.data&&templates.data;
  const save=()=>{setEdit(undefined);refresh(n=>n+1)};
  return <section className={s.panel} aria-label={t('Agents')}>
    <div className={s.heading}><h2>{t('Agents')}</h2><button className={s.primary} disabled={!ready||!providers.data?.length} onClick={()=>setEdit(null)}>{t('Create agent')}</button></div>
    <FilterBar q={q} setQ={setQ} archived={archived} setArchived={setArchived}/>
    {[agents,providers,capabilities,policies,skills,templates].map((read,i)=><ReadStatus key={i} {...read} onRetry={()=>refresh(n=>n+1)}/>)}
    {providers.data?.length===0&&<p>{t('Configure a provider in General before creating an agent.')}</p>}
    {edit!==undefined&&providers.data&&capabilities.data&&policies.data&&skills.data&&templates.data&&<AgentForm key={edit?.id??"new"} agent={edit??undefined} providers={providers.data} capabilities={capabilities.data} policies={policies.data} skills={skills.data} templates={templates.data} onSaved={save} onCancel={()=>setEdit(undefined)}/>}
    {agents.data&&(!agents.data.length?<p>{t('No matching agents.')}</p>:<div className={s.columns}>{agents.data.map(a=><article key={a.id} className={s.panel}>
      <h3>{a.name}</h3><p>{a.latestVersion.config.model} · v{a.latestVersion.version}</p>
      <p>{t(a.archivedAt?"Archived":"Active")} · {providers.data?.find(p=>p.id===a.latestVersion.config.providerId)?.name??t("Provider unavailable")}</p>
      <div className={s.actions}>{!a.archivedAt&&<><button disabled={!ready} onClick={()=>setEdit(a)}>{t('Edit')} {a.name}</button><ArchiveButton name={a.name} revision={a.revision} path={"/agents/"+encodeURIComponent(a.id)+"/archive"} onSaved={save} description={t('Archive this agent? Active references may prevent archiving.')}/></>}</div>
      <VersionHistory path={"/agents/"+encodeURIComponent(a.id)+"/versions"}/>
    </article>)}</div>)}
  </section>;
}
export function SkillsPanel(){
  const t=useCatalogText();
  const [epoch,refresh]=useState(0),[q,setQ]=useState("");
  const skills=useRead<Skill[]>(catalogPath("/settings/skills",q),epoch,getCatalog);
  return <section className={s.panel} aria-label={t('Skills')}>
    <div className={s.heading}><h2>{t('Trusted skills')}</h2><button onClick={()=>refresh(n=>n+1)}>{t('Refresh skills')}</button></div>
    <p>{t('Review the local text skill first, then use the trusted CLI import command with the same data directory as the running app. The UI can list versions but cannot import, edit or delete them.')}</p>
    <code>atm-server --data-dir DIR skill import PATH --trust</code>
    <label>{t('Search skills')} <input type="search" value={q} onChange={e=>setQ(e.target.value)}/></label>
    <ReadStatus {...skills} onRetry={()=>refresh(n=>n+1)}/>
    {skills.data&&(!skills.data.length?<p>{t('No matching skill versions.')}</p>:<div className={s.tablewrap}><table className={s.table}><thead><tr><th>{t('Name')}</th><th>{t('Version')}</th><th>{t('Content hash')}</th><th>{t('Imported')}</th></tr></thead><tbody>
      {skills.data.map(skill=><tr key={skill.id}><td>{skill.name}</td><td>{skill.version}</td><td><code>{skill.contentHash}</code></td><td>{skill.createdAt}</td></tr>)}
    </tbody></table></div>)}
  </section>;
}
