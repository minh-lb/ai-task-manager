"use client";
import { useCallback, useEffect, useRef, useState } from "react";
import { getOperation, mutateOperation } from "../../lib/operations";
import type { S } from "./model";

export const pathId = (id: string) => encodeURIComponent(id);
export const errorText = (error: unknown) => error instanceof Error ? error.message : "Request failed.";
type Page<T>={items:T[];nextCursor?:string|null};
export async function allPages<T>(path: string, signal?:AbortSignal):Promise<T[]> {
  const result:T[]=[]; let cursor:string|undefined; const seen=new Set<string>();
  do {
    const separator=path.includes("?")?"&":"?";
    const page:Page<T>=await getOperation<Page<T>>(path+separator+"limit=100"+(cursor?"&cursor="+encodeURIComponent(cursor):""),signal);
    result.push(...page.items);
    cursor=page.nextCursor??undefined;
    if(cursor&&seen.has(cursor))throw new Error("Invalid pagination cursor.");
    if(cursor)seen.add(cursor);
  } while(cursor);
  return result;
}
/** Refresh actual server snapshots, including after a transport outage.
 * HTTP polling is a fallback until the server WebSocket event transport is implemented. */
export function useSnapshot<T>(load:(signal:AbortSignal)=>Promise<T>, interval=0,externalRevision=0) {
  const [state,setState]=useState<{data:T|null;error:string;loading:boolean}>({data:null,error:"",loading:true});
  const [refreshIndex,setRefreshIndex]=useState(0);
  const refresh=useCallback(()=>setRefreshIndex(n=>n+1),[]);
  useEffect(()=>{
    const ctrl=new AbortController(); let timer:ReturnType<typeof setTimeout>;
    const poll=async()=>{
      try { const data=await load(ctrl.signal); if(!ctrl.signal.aborted)setState({data,error:"",loading:false}); }
      catch(error){if(!ctrl.signal.aborted)setState(s=>({...s,loading:false,error:errorText(error)}));}
      if(interval&&!ctrl.signal.aborted)timer=setTimeout(poll,interval);
    };
    void poll();
    return()=>{ctrl.abort();clearTimeout(timer);};
  },[load,refreshIndex,interval,externalRevision]);
  return {...state,refresh};
}

export function useMutation(refresh:()=>void) {
  const [busy,setBusy]=useState(false),[error,setError]=useState("");
  const inFlight=useRef(false);
  const pending=useRef<{signature:string;key:string}|null>(null);
  const run=async<T,>(path:string,body:unknown,onSuccess?:(result:T)=>void)=>{
    if(inFlight.current)return;
    const signature=JSON.stringify([path,body]);
    if(pending.current?.signature!==signature)pending.current={signature,key:crypto.randomUUID()};
    inFlight.current=true;setBusy(true);setError("");
    try{
      const response=await mutateOperation<T>(path,"POST",body,{idempotencyKey:pending.current.key});
      pending.current=null;onSuccess?.(response);refresh();
    }catch(e){setError(errorText(e));refresh();}
    finally{inFlight.current=false;setBusy(false);}
  };
  return {busy,error,run};
}

export function useCatalog(){
  const loader=useCallback(async(signal:AbortSignal)=>{
    const [projects,agents,workflows]=await Promise.all([
      allPages<S["Project"]>("/projects",signal),allPages<S["Definition_AgentConfig"]>("/agents",signal),
      allPages<S["Definition_WorkflowSpec"]>("/workflows",signal),
    ]);
    return {projects,agents:agents.filter(a=>!a.archivedAt),workflows:workflows.filter(w=>!w.archivedAt)};
  },[]);
  return useSnapshot(loader);
}
export function useRepositories(projectId:string){
  const load=useCallback((signal:AbortSignal)=>projectId?allPages<S["Repository"]>("/projects/"+pathId(projectId)+"/repositories",signal):Promise.resolve([]),[projectId]);
  return useSnapshot(load);
}
