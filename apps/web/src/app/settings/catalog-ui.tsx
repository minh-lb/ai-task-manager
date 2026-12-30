"use client";
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { components } from "../../lib/api.generated";
import { ApiError } from "../../lib/api";
import { getOperation, mutateOperation } from "../../lib/operations";
import {useCatalogText} from "./catalog-text";
import s from "./catalog-ui.module.css";

export type Schema = components["schemas"];
type Page<T> = { items: T[]; nextCursor?: string | null };
export function catalogPath(path:string, q="", archived=false):string {
  const query=new URLSearchParams({limit:"100"});
  if(q.trim()) query.set("q", q.trim());
  if(archived) query.set("includeArchived","true");
  return path+"?"+query;
}
export async function getCatalog<T>(path:string, signal?:AbortSignal):Promise<T[]> {
  const items:T[]=[];
  const seen=new Set<string>();
  let next=path;
  for (;;) {
    const page=await getOperation<Page<T>>(next,signal);
    items.push(...page.items);
    if(!page.nextCursor) return items;
    if(seen.has(page.nextCursor)) throw new Error("The server returned a repeated catalog cursor.");
    seen.add(page.nextCursor);
    const [base,query=""]=path.split("?");
    const params=new URLSearchParams(query);
    params.set("cursor",page.nextCursor);
    next=base+"?"+params;
  }
}
type Read<T> = {key:string; data?:T; error?:unknown};
export function useRead<T>(path:string, epoch:number, load:(path:string, signal:AbortSignal)=>Promise<T> = getOperation<T>) {
  const key=JSON.stringify([path,epoch]);
  const [result,setResult]=useState<Read<T>>();
  useEffect(()=>{
    if(!path) return;
    const abort=new AbortController();
    load(path,abort.signal).then(data=>{
      if(!abort.signal.aborted) setResult({key,data});
    },error=>{
      if(!abort.signal.aborted) setResult({key,error});
    });
    return ()=>abort.abort();
  },[key,path,load]);
  return result?.key===key ? {data:result.data,error:result.error,loading:false} : {loading:!!path,data:undefined,error:undefined};
}
export function errorText(error:unknown):string {
  if(error instanceof ApiError) {
    const code=error.detail?.code;
    return code ? `${error.message} (${code})` : error.message;
  }
  return error instanceof Error ? error.message : "Request failed.";
}
export function ReadStatus({error,loading,onRetry}:{error?:unknown; loading?:boolean; onRetry:()=>void}) {
  const t=useCatalogText();
  if(loading) return <p role="status">{t('Loading…')}</p>;
  if(error) return <div role="alert" className={s.error}>{t(errorText(error))} <button type="button" onClick={onRetry}>{t('Retry loading')}</button></div>;
  return null;
}
export function useAction(onSaved:()=>void) {
  const t=useCatalogText();
  const locked=useRef(false);
  const idempotency=useRef<{fingerprint:string; key:string}|null>(null);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState("");
  async function run(action:()=>Promise<unknown>, sensitive=false) {
    if(locked.current) return;
    locked.current=true; setBusy(true); setError("");
    try {
      await action();
      idempotency.current=null;
      onSaved();
    } catch(error) {
      const message=t(sensitive ? "Credential operation failed. Check the saved configuration and try again." : errorText(error));
      setError(sensitive&&error instanceof ApiError?message+" (HTTP "+error.status+")":message);
    } finally { locked.current=false;setBusy(false); }
  }
  function create<T>(path:string, body:unknown):Promise<T> {
    const fingerprint=JSON.stringify([path,body]);
    if(idempotency.current?.fingerprint!==fingerprint) idempotency.current={fingerprint,key:crypto.randomUUID()};
    return mutateOperation<T>(path,"POST",body,{idempotencyKey:idempotency.current.key});
  }
  return {run,create,busy,error};
}
export function FormActions({busy,error,onCancel,save="Save changes"}:{busy:boolean;error:string;onCancel?:()=>void;save?:string}) {
  const t=useCatalogText();
  return <>
    {error&&<div className={s.error} role="alert">{error}</div>}
    <div className={s.actions}><button className={s.primary} disabled={busy} type="submit">{t(busy?"Saving…":save)}</button>{onCancel&&<button type="button" onClick={onCancel} disabled={busy}>{t('Cancel')}</button>}</div>
  </>;
}
export function NumberField({label,value,onChange,min,max,disabled=false}:{label:string;value:number;onChange:(value:number)=>void;min:number;max:number;disabled?:boolean}) {
  const t=useCatalogText();
  return <label>{t(label)}<input type="number" min={min} max={max} step={1} required disabled={disabled} value={Number.isNaN(value)?"":value} onChange={e=>onChange(e.currentTarget.valueAsNumber)}/></label>;
}
export function ArchiveButton({name,path,revision,onSaved,description}:{name:string;path:string;revision:number;onSaved:()=>void;description:string}) {
  const t=useCatalogText();
  const action=useAction(onSaved);
  return <>
    <button type="button" aria-label={t("Archive")+" "+name} disabled={action.busy} onClick={()=>{
      if(window.confirm(t(description))) void action.run(()=>mutateOperation(path,"POST",{revision}));
    }}>{t('Archive')}</button>
    {action.error&&<span role="alert" className={s.error}>{action.error}</span>}
  </>;
}
export function FilterBar({q,setQ,archived,setArchived,children}:{q:string;setQ:(q:string)=>void;archived:boolean;setArchived:(value:boolean)=>void;children?:ReactNode}) {
  const t=useCatalogText();
  return <div className={s.toolbar}>
    <label>{t('Search')} <input type="search" value={q} onChange={e=>setQ(e.target.value)}/></label>
    <label><input type="checkbox" checked={archived} onChange={e=>setArchived(e.target.checked)}/>{t('Include archived')}</label>
    {children}
  </div>;
}
export async function getVersions<T>(path:string, signal?:AbortSignal):Promise<T[]> {
  const items:T[]=[];
  const seen=new Set<number>();
  let next=path;
  for(;;){
    const page=await getOperation<{items:T[];nextCursor?:number|null}>(next,signal);
    items.push(...page.items);
    if(page.nextCursor==null)return items;
    if(seen.has(page.nextCursor))throw new Error("Repeated version cursor.");
    seen.add(page.nextCursor);
    const [base,query=""]=path.split("?");
    const params=new URLSearchParams(query); params.set("cursor",String(page.nextCursor));
    next=base+"?"+params;
  }
}
export function VersionHistory({path}:{path:string}){
  const t=useCatalogText();
  const [open,setOpen]=useState(false),[epoch,refresh]=useState(0);
  const history=useRead<{id:string;version:number;contentHash:string;createdAt:string;config:unknown}[]>(open?path+"?limit=100":"",epoch,getVersions);
  return <div className={s.details}>
    <button type="button" aria-expanded={open} onClick={()=>setOpen(old=>!old)}>{t(open?"Hide version history":"View version history")}</button>
    {open&&<>
      <ReadStatus {...history} onRetry={()=>refresh(n=>n+1)}/>
      {history.data&&<ol>{history.data.map(v=><li key={v.id}>{t('Version')} {v.version} · {v.createdAt}<div className={s.muted}><code>{v.id}</code><br/><code>{v.contentHash}</code></div><details><summary>{t("Configuration")}</summary><pre className={s.pre}>{JSON.stringify(v.config,null,2)}</pre></details></li>)}</ol>}
    </>}
  </div>;
}
