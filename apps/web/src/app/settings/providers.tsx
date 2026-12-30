"use client";
import { useRef, useState, type FormEvent } from "react";
import { mutateOperation } from "../../lib/operations";
import { ArchiveButton, catalogPath, FilterBar, FormActions, getCatalog, ReadStatus, useAction, useRead, type Schema } from "./catalog-ui";
import {useCatalogText} from "./catalog-text";
import s from "./catalog-ui.module.css";
type Provider=Schema["Provider"];
type Capability=Schema["ProviderCapability"];
const providerPath=(id:string)=>"/settings/providers/"+encodeURIComponent(id);
function ProviderForm({provider,capabilities,onCancel,onSaved}:{provider?:Provider;capabilities:Capability[];onCancel:()=>void;onSaved:()=>void}){
  const t=useCatalogText();
  const [name,setName]=useState(provider?.name??"");
  const [kind,setKind]=useState<Schema["ProviderKind"]| "">(provider?.kind??"");
  const [model,setModel]=useState(provider?.model??"");
  const capability=capabilities.find(c=>c.kind===kind);
  const action=useAction(onSaved);
  async function submit(e:FormEvent){
    e.preventDefault();
    await action.run(async()=>{
      if(!capability||!capability.models.includes(model)||!name.trim()) throw new Error("Select a supported provider and model and enter a name.");
      const body:Schema["ProviderInput"]={name:name.trim(),kind:capability.kind,endpoint:capability.endpoint,model};
      if(provider) await mutateOperation<Provider>(providerPath(provider.id),"PATCH",{...body,revision:provider.revision});
      else await action.create<Provider>("/settings/providers",body);
    });
  }
  return <form onSubmit={submit} className={s.form}><fieldset className={s.details} disabled={action.busy}>
    <legend>{t(provider?"Edit provider":"Add provider")}</legend>
    <label>{t('Provider name')}<input required maxLength={200} value={name} onChange={e=>setName(e.target.value)}/></label>
    <label>{t('Provider kind')}<select required value={kind} onChange={e=>{setKind(e.target.value as Schema["ProviderKind"]);setModel("")}}>
      <option value="">{t('Select a provider')}</option>{capabilities.map(c=><option value={c.kind} key={c.kind}>{c.kind}</option>)}
    </select></label>
    {capability&&<p className={s.muted}>{t('Pinned endpoint:')} <code>{capability.endpoint}</code></p>}
    <label>{t('Model')}<select value={model} required disabled={!capability} onChange={e=>setModel(e.target.value)}><option value="">{t('Select a model')}</option>{capability?.models.map(m=><option key={m}>{m}</option>)}</select></label>
    <FormActions busy={action.busy} error={action.error} onCancel={onCancel} save={t(provider?"Save provider":"Create provider")}/>
  </fieldset></form>;
}
function Credentials({provider,onSaved,onCancel}:{provider:Provider;onSaved:()=>void;onCancel:()=>void}){
  const t=useCatalogText();
  const password=useRef<HTMLInputElement>(null);
  const action=useAction(onSaved);
  function submit(e:FormEvent){
    e.preventDefault();
    const credential=password.current?.value??"";
    // Never keep the secret in React state or echo it on error.
    if(password.current) password.current.value="";
    if(!credential) return;
    void action.run(()=>mutateOperation<Provider>(providerPath(provider.id)+"/credential","POST",{revision:provider.revision,credential}),true);
  }
  return <form onSubmit={submit} className={s.form}><fieldset disabled={action.busy} className={s.details}>
    <legend>{t('Credential for')} {provider.name}</legend>
    <p>{t(provider.configured?"Credential is configured.":"No credential is configured.")} {t("Saved credentials cannot be read back.")}</p>
    <label>{t('New API key')}<input ref={password} type="password" required autoComplete="new-password" maxLength={4096}/></label>
    <FormActions busy={action.busy} error={action.error} onCancel={onCancel} save={t('Save API key')}/>
    {provider.configured&&<button type="button" disabled={action.busy} onClick={()=>{
      if(password.current) password.current.value="";
      if(window.confirm(t("Remove this provider's saved credential?"))) void action.run(()=>mutateOperation<Provider>(providerPath(provider.id)+"/credential","DELETE",{revision:provider.revision}),true);
    }}>{t('Remove saved key')}</button>}
  </fieldset></form>;
}
export function ProvidersPanel(){
  const t=useCatalogText();
  const [epoch,refresh]=useState(0),[q,setQ]=useState(""),[archived,setArchived]=useState(false);
  const [edit,setEdit]=useState<Provider|null>(),[credential,setCredential]=useState<Provider>();
  const providers=useRead<Provider[]>(catalogPath("/settings/providers",q,archived),epoch,getCatalog);
  const capabilities=useRead<Capability[]>("/settings/provider-capabilities",epoch);
  function saved(){setEdit(undefined);setCredential(undefined);refresh(n=>n+1);}
  return <section className={s.panel} aria-label={t('Providers')}>
    <div className={s.heading}><h2>{t('Providers')}</h2><button className={s.primary} disabled={!capabilities.data?.length} onClick={()=>{setCredential(undefined);setEdit(null)}}>{t('Add provider')}</button></div>
    <p className={s.muted}>{t('Model inference can send approved context to the configured external provider. This screen does not call any provider or verify credentials.')}</p>
    <FilterBar q={q} setQ={setQ} archived={archived} setArchived={setArchived}/>
    <ReadStatus {...capabilities} onRetry={()=>refresh(n=>n+1)}/>
    <ReadStatus {...providers} onRetry={()=>refresh(n=>n+1)}/>
    {edit!==undefined&&capabilities.data&&<ProviderForm key={edit?.id??"new"} provider={edit??undefined} capabilities={capabilities.data} onCancel={()=>setEdit(undefined)} onSaved={saved}/>}
    {credential&&<Credentials key={credential.id} provider={credential} onCancel={()=>setCredential(undefined)} onSaved={saved}/>}
    {providers.data&&(!providers.data.length?<p>{t('No matching providers.')}</p>:<div className={s.tablewrap}><table className={s.table}>
      <thead><tr><th>{t('Provider')}</th><th>{t('Model')}</th><th>{t('Credential')}</th><th>{t('Execution')}</th><th>{t('Actions')}</th></tr></thead><tbody>
      {providers.data.map(p=><tr key={p.id}><td>{p.name}<p className={s.muted}>{p.kind} · {p.endpoint}</p></td><td>{p.model}</td><td>{t(p.configured?"Configured":"Not configured")}</td><td>{t(p.archivedAt?"Archived":p.executionAvailable?"Available":"Unavailable")}</td><td><div className={s.actions}>
        {!p.archivedAt&&<><button type="button" onClick={()=>{setCredential(undefined);setEdit(p)}}>{t('Edit')} {p.name}</button><button onClick={()=>{setEdit(undefined);setCredential(p)}}>{t('Manage key')}</button><ArchiveButton name={p.name} path={providerPath(p.id)+"/archive"} revision={p.revision} onSaved={saved} description={t('Archive this provider? Active references may prevent archiving.')}/></>}
      </div></td></tr>)}</tbody>
    </table></div>)}
  </section>;
}
