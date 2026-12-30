"use client";
import { useCallback,useState,type FormEvent } from "react";
import Link from "next/link";
import { getOperation } from "../../lib/operations";
import { isJobActive,mergeMessages,pendingChatJob,humanStatus,type S,type Message } from "../tasks/model";
import { useEventRefresh } from "../tasks/events";
import { allPages,pathId,useCatalog,useMutation,useRepositories,useSnapshot } from "../tasks/hooks";
import { useText } from "../tasks/text";
import styles from "../tasks/task-chat.module.css";

type ChatSession=S["ChatSession"];
type Catalog=NonNullable<ReturnType<typeof useCatalog>["data"]>;
function NewSession({catalog,busy,onCreate,onCancel}:{catalog:Catalog;busy:boolean;onCreate:(data:S["ChatSessionCreate"])=>void;onCancel:()=>void}){
  const tx=useText();
  const [project,setProject]=useState(""),[repositoryIds,setRepos]=useState<string[]>([]),[agent,setAgent]=useState("");
  const repositories=useRepositories(project);
  const valid=project&&agent&&repositoryIds.length>0&&repositoryIds.every(id=>repositories.data?.some(r=>r.id===id&&r.projectId===project&&r.accessStatus==="available"&&!r.archivedAt))&&catalog.agents.some(a=>a.latestVersion.id===agent);
  function submit(event:FormEvent){event.preventDefault();if(valid&&!busy)onCreate({projectId:project,repositoryIds,agentVersionId:agent});}
  return <form className={styles.form} onSubmit={submit}>
    <label>{tx("Project")}<select value={project} required onChange={e=>{setProject(e.target.value);setRepos([]);}}><option value="">{tx("Choose project")}</option>{catalog.projects.filter(p=>!p.archivedAt).map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>
    <fieldset className={styles.fieldset}><legend>{tx("Read-only repository context")}</legend>
      {repositories.error&&<p role="alert" className={styles.alert}>{repositories.error}</p>}
      {project&&repositories.loading&&!repositories.data&&<p>{tx("Loading repositories…")}</p>}
      {repositories.data?.filter(r=>r.projectId===project).map(r=><label key={r.id} className={styles.check}><input type="checkbox" disabled={r.accessStatus!=="available"||!!r.archivedAt} checked={repositoryIds.includes(r.id)} onChange={e=>setRepos(ids=>e.target.checked?[...ids,r.id]:ids.filter(id=>id!==r.id))}/>{r.name} · {r.defaultBranch} · {r.accessStatus}</label>)}
      {project&&repositories.data?.filter(r=>r.projectId===project).length===0&&<p>{tx("No repositories.")} <Link href="/projects/">{tx("Add a repository.")}</Link></p>}
    </fieldset>
    <label>{tx("Agent version")}<select required value={agent} onChange={e=>setAgent(e.target.value)}><option value="">{tx("Choose agent")}</option>{catalog.agents.map(a=><option key={a.id} value={a.latestVersion.id}>{a.name} · v{a.latestVersion.version}</option>)}</select></label>
    <p className={styles.muted}>{tx("Context is pinned to this session. Chat cannot modify source or approve a Task.")}</p>
    <div className={styles.actions}><button className={styles.primary} disabled={!valid||busy}>{tx("Create read-only session")}</button><button type="button" onClick={onCancel} disabled={busy}>{tx("Cancel")}</button></div>
  </form>;
}
function ChatRoom({session,catalog,refreshSessions}:{session:ChatSession;catalog:Catalog;refreshSessions:()=>void}){
  const tx=useText();
  const route="/chat/sessions/"+pathId(session.id);
  const [text,setText]=useState(""),[old,setOld]=useState<Message[]>([]),[before,setBefore]=useState<number|null>(null),[olderLoading,setOlderLoading]=useState(false),[olderError,setOlderError]=useState("");
  const [explicitJob,setExplicitJob]=useState("");
  const load=useCallback((signal:AbortSignal)=>getOperation<S["ChatMessagePage"]>(route+"/messages?limit=50",signal),[route]);
  const messages=useSnapshot(load,2000);
  const combined=mergeMessages(old,messages.data?.items??[]);
  const activePersisted=pendingChatJob(combined);
  const jobId=activePersisted??explicitJob;
  const jobPath=jobId?"/jobs/"+pathId(jobId):"";
  const getJob=useCallback((signal:AbortSignal)=>jobPath?getOperation<S["ChatJob"]>(jobPath,signal):Promise.resolve(null),[jobPath]);
  const job=useSnapshot(getJob,1500);
  const currentJob=job.data&&job.data.id===jobId&&job.data.chatSessionId===session.id?job.data:null;
  const waiting=!!activePersisted||!!jobId&&(!currentJob||isJobActive(currentJob.status));
  const sync=()=>{messages.refresh();job.refresh();refreshSessions();};
  const send=useMutation(sync),cancel=useMutation(sync);
  const realtime=useEventRefresh(messages.data?.eventCursor,sync,messages.data);
  const older=async()=>{
    const cursor=before??messages.data?.nextBefore;
    if(cursor==null||olderLoading)return;
    setOlderLoading(true);setOlderError("");
    try{const result=await getOperation<S["ChatMessagePage"]>(route+"/messages?limit=50&before="+cursor);
      setOld(prev=>mergeMessages(prev,result.items));setBefore(result.nextBefore??0);
    }catch(e){setOlderError(e instanceof Error?e.message:"Could not load earlier messages.");}
    finally{setOlderLoading(false);}
  };
  const submit=(event:FormEvent)=>{
    event.preventDefault();
    const message=text.trim();
    if(!message||waiting||send.busy||!messages.data||messages.error)return;
    void send.run<S["ChatJob"]>(route+"/messages",{text:message},result=>{
      setExplicitJob(result.id);setText(previous=>previous.trim()===message?"":previous);
    });
  };
  const project=catalog.projects.find(p=>p.id===session.projectId),agent=catalog.agents.find(a=>a.latestVersion.id===session.agentVersionId);
  return <section className={styles.panel}>
    <div className={styles.header}><h2>{project?.name??session.projectId} · {tx("Read-only chat")}</h2><div className={styles.actions}><small role="status">{tx(realtime==="live"?"Live connection":"Refreshing snapshots")}</small><button onClick={sync}>{tx("Refresh")}</button></div></div>
    <details><summary>{tx("Session context")}</summary><p>Agent: {agent?agent.name+" · v"+agent.latestVersion.version:session.agentVersionId}</p><p className={styles.muted}>Repositories: {session.repositoryIds.join(", ")}</p><p className={styles.muted}>Session ID: {session.id}</p></details>
    <p>{tx("Chat cannot mutate repository source or approve goals.")} <Link href="/tasks/">{tx("Create a Task for changes.")}</Link></p>
    {messages.error&&<p role="alert" className={styles.alert}>{messages.error}</p>}
    {olderError&&<p role="alert" className={styles.alert}>{olderError}</p>}
    {(before===null?messages.data?.nextBefore!=null:before>0)&&<button disabled={olderLoading} onClick={()=>void older()}>{tx("Load older messages")}</button>}
    <div className={styles.messages} role="log" aria-label={tx("Conversation")}>
      {!messages.data&&!messages.error&&<p>{tx("Loading history…")}</p>}
      {messages.data&&combined.length===0&&<p>{tx("No messages yet. Ask about the selected repositories.")}</p>}
      {combined.map(message=><article key={message.id} className={styles.message} data-role={message.role}><strong>{tx(message.role==="user"?"You":"Agent")}</strong> <small className={styles.muted}>{message.createdAt} · {tx(humanStatus(message.status))}</small><p>{message.content||tx(message.status==="pending"?"Awaiting response…":"No message content.")}</p></article>)}
    </div>
    {job.error&&<p role="alert" className={styles.alert}>Job status: {job.error}</p>}{currentJob&&<p role="status">Job: {tx(humanStatus(currentJob.status))}{currentJob.error?" · "+currentJob.error:""}{currentJob.cancelRequested?" · cancellation requested":""}</p>}
    {send.error&&<p role="alert" className={styles.alert}>{send.error}</p>}{cancel.error&&<p role="alert" className={styles.alert}>{cancel.error}</p>}
    <form className={styles.form} onSubmit={submit}><label>{tx("Message")}<textarea required value={text} maxLength={32768} onChange={e=>setText(e.target.value)} rows={3}/></label><div className={styles.actions}>
      <button className={styles.primary} disabled={send.busy||waiting||!text.trim()||!messages.data||!!messages.error}>{tx("Send")}</button>
      {waiting&&<button type="button" disabled={cancel.busy||!!currentJob?.cancelRequested||(!activePersisted&&!currentJob)} onClick={()=>void cancel.run<S["ChatJob"]>(route+"/cancel",undefined,result=>setExplicitJob(result.id))}>{tx("Cancel response")}</button>}
    </div></form>
  </section>;
}
export default function Page(){
  const tx=useText();
  const [selected,setSelected]=useState(""),[creating,setCreating]=useState(false);
  const catalog=useCatalog();
  const load=useCallback((signal:AbortSignal)=>allPages<ChatSession>("/chat/sessions",signal),[]);
  const sessions=useSnapshot(load,3500);
  const op=useMutation(sessions.refresh);
  const active=sessions.data?.find(s=>s.id===selected)??sessions.data?.[0];
  return <div className={styles.page}><div className={styles.header}><h1>{tx("Chat")}</h1><button className={styles.primary} aria-expanded={creating} onClick={()=>setCreating(v=>!v)}>{tx("New session")}</button></div>
    {catalog.error&&<p role="alert" className={styles.alert}>{catalog.error} <button onClick={catalog.refresh}>{tx("Refresh")}</button></p>}
    {op.error&&<p role="alert" className={styles.alert}>{op.error}</p>}
    {creating&&<section className={styles.panel}><h2>{tx("New chat session")}</h2>{catalog.data?<NewSession catalog={catalog.data} busy={op.busy} onCancel={()=>setCreating(false)} onCreate={body=>void op.run<ChatSession>("/chat/sessions",body,result=>{setSelected(result.id);setCreating(false);})}/>:<p>{tx("Loading context…")}</p>}</section>}
    <div className={styles.chatgrid}><aside className={styles.panel}><h2>{tx("Sessions")}</h2>
      <div className={styles.sessions}>
        {sessions.error&&<p role="alert" className={styles.alert}>{sessions.error} <button onClick={sessions.refresh}>{tx("Refresh")}</button></p>}
        {!sessions.data&&!sessions.error&&<p>{tx("Loading sessions…")}</p>}
        {sessions.data?.length===0&&<p>{tx("No chat sessions.")}</p>}
        {sessions.data?.map(session=><button key={session.id} aria-pressed={active?.id===session.id} onClick={()=>setSelected(session.id)}>{catalog.data?.projects.find(p=>p.id===session.projectId)?.name??session.projectId}<br/><small>{session.createdAt}</small></button>)}
      </div>
    </aside>{active&&catalog.data?<ChatRoom key={active.id} session={active} catalog={catalog.data} refreshSessions={sessions.refresh}/>:<section className={styles.panel}><p>{tx("Select a session or create a new read-only conversation.")}</p></section>}</div>
  </div>;
}
