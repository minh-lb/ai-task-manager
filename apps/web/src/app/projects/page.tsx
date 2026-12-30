"use client";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { Suspense, useRef, useState, type FormEvent } from "react";
import { getOperation, mutateOperation } from "../../lib/operations";
import { ArchiveButton, catalogPath, FilterBar, FormActions, getCatalog, NumberField, ReadStatus, useAction, useRead, type Schema } from "../settings/catalog-ui";
import {useCatalogText} from "../settings/catalog-text";
import s from "../settings/catalog-ui.module.css";

type Project=Schema["Project"];
type Repository=Schema["Repository"];
type RepositoryInput=Schema["RepositoryInput"];
type CheckInput=Schema["CheckInput"];
const idPath=(id:string)=>encodeURIComponent(id);
function ProjectForm({project,onCancel,onSaved}:{project?:Project;onCancel:()=>void;onSaved:(id:string)=>void}) {
  const t=useCatalogText();
  const [name,setName]=useState(project?.name??"");
  const created=useRef("");
  const action=useAction(()=>onSaved(created.current));
  async function submit(e:FormEvent) {
    e.preventDefault();
    await action.run(async()=>{
      if(!name.trim()) throw new Error("Enter a project name.");
      const body={name:name.trim()};
      if(project) {
        await mutateOperation<Project>("/projects/"+idPath(project.id),"PATCH",{...body,revision:project.revision});
      } else {
        const value=await action.create<Project>("/projects",body);
        created.current=value.id;
      }
    });
  }
  return <form className={s.form} onSubmit={submit}>
    <fieldset className={s.details} disabled={action.busy}>
      <legend>{t(project?"Edit project":"Create project")}</legend>
      <label>{t('Project name')}<input required maxLength={200} value={name} onChange={e=>setName(e.target.value)}/></label>
      <FormActions busy={action.busy} error={action.error} onCancel={onCancel} save={t(project?"Save project":"Create project")}/>
    </fieldset>
  </form>;
}
type CheckDraft=Omit<CheckInput,"argv"> & {draftKey:string;argvText:string};
function checkDraft(check?:Schema["CheckSpec"]):CheckDraft {
  return {draftKey:crypto.randomUUID(),id:check?.id??null,argvText:JSON.stringify(check?.argv??["npm","test"]),cwdRelative:check?.cwdRelative??".",timeoutSeconds:check?.timeoutSeconds??600,expectedExitCode:0,required:check?.required??true};
}
function parseCheck(check:CheckDraft):CheckInput {
  let parsed:unknown;
  try {parsed=JSON.parse(check.argvText);} catch {throw new Error("Each check needs a JSON argument array, e.g. [\"npm\",\"test\"].");}
  if(!Array.isArray(parsed)||!parsed.length||parsed.length>64||parsed.some(x=>typeof x!=="string"||!x.trim()||x.length>4096||x.includes("\0"))) throw new Error("Check arguments must be 1–64 nonempty strings without NUL.");
  if(check.cwdRelative!=="."&&(!check.cwdRelative||check.cwdRelative.includes("\\")||check.cwdRelative.split("/").some(x=>!x||x==="."||x===".."||x.toLowerCase()===".git"))) throw new Error("Use a repository-relative check directory, such as . or applications/frontend.");
  return {id:check.id,argv:parsed as string[],cwdRelative:check.cwdRelative,timeoutSeconds:check.timeoutSeconds,expectedExitCode:0,required:check.required};
}
function RepositoryForm({project,repository,onCancel,onSaved}:{project:Project;repository?:Repository;onCancel:()=>void;onSaved:()=>void}) {
  const t=useCatalogText();
  const [name,setName]=useState(repository?.name??"");
  const [path,setPath]=useState(repository?.canonicalPath??"");
  const [branch,setBranch]=useState(repository?.defaultBranch??"main");
  const [checks,setChecks]=useState<CheckDraft[]>(()=>repository?.checks.map(checkDraft)??[]);
  const action=useAction(onSaved);
  function patchCheck(key:string,patch:Partial<CheckDraft>){setChecks(old=>old.map(c=>c.draftKey===key?{...c,...patch}:c));}
  async function submit(e:FormEvent) {
    e.preventDefault();
    await action.run(async()=>{
      if(!name.trim()||!path.trim()||!branch.trim()) throw new Error("Name, local Git directory and default branch are required.");
      const body:RepositoryInput={name:name.trim(),path:path.trim(),defaultBranch:branch.trim(),checks:checks.map(parseCheck)};
      if(repository) await mutateOperation<Repository>("/repositories/"+idPath(repository.id),"PATCH",{...body,revision:repository.revision});
      else await action.create<Repository>("/projects/"+idPath(project.id)+"/repositories",body);
    });
  }
  return <form className={s.form} onSubmit={submit}>
    <fieldset className={s.details} disabled={action.busy}>
      <legend>{t(repository?"Edit repository":"Add repository")}</legend>
      <label>{t('Repository name')}<input required maxLength={200} value={name} onChange={e=>setName(e.target.value)}/></label>
      <label>{t('Local Git directory')}<input required value={path} placeholder="/home/user/projects/app" onChange={e=>setPath(e.target.value)}/></label>
      <label>{t('Default branch')}<input required value={branch} onChange={e=>setBranch(e.target.value)}/></label>
      <p className={s.muted}>{t('The server validates the canonical path, repository identity and local branch. Saving does not modify source files.')}</p>
      <h3>{t('Approved checks')}</h3>
      <p className={s.muted}>{t('Each command is an argument array, not a shell expression. Only successful exit code 0 is supported.')}</p>
      {checks.map((check,index)=><fieldset key={check.draftKey} className={s.details}>
        <legend>{t('Check')} {index+1}</legend>
        <label>{t('Command arguments (JSON array)')}<textarea required value={check.argvText} onChange={e=>patchCheck(check.draftKey,{argvText:e.target.value})}/></label>
        <div className={s.columns}>
          <label>{t('Working directory')}<input required value={check.cwdRelative} onChange={e=>patchCheck(check.draftKey,{cwdRelative:e.target.value})}/></label>
          <NumberField label={t('Timeout (seconds)')} min={1} max={7200} value={check.timeoutSeconds} onChange={timeoutSeconds=>patchCheck(check.draftKey,{timeoutSeconds})}/>
        </div>
        <label className={s.check}><input type="checkbox" checked={check.required} onChange={e=>patchCheck(check.draftKey,{required:e.target.checked})}/>{t('Required check')}</label>
        <button type="button" onClick={()=>setChecks(old=>old.filter(c=>c.draftKey!==check.draftKey))}>{t('Remove check')} {index+1}</button>
      </fieldset>)}
      <div className={s.actions}><button type="button" disabled={checks.length>=100} onClick={()=>setChecks(old=>[...old,checkDraft()])}>{t('Add check')}</button></div>
      <FormActions busy={action.busy} error={action.error} onCancel={onCancel} save={t(repository?"Save repository":"Add repository")}/>
    </fieldset>
  </form>;
}
function ProjectList() {
  const t=useCatalogText();
  const router=useRouter();
  const [q,setQ]=useState("");
  const [archived,setArchived]=useState(false);
  const [edit,setEdit]=useState<Project|null>();
  const [epoch,refresh]=useState(0);
  const items=useRead<Project[]>(catalogPath("/projects",q,archived),epoch,getCatalog);
  function saved(id:string){setEdit(undefined);refresh(e=>e+1);if(id)router.push("/projects/?id="+idPath(id));}
  return <>
    <div className={s.heading}><h1>{t('Projects')}</h1><button className={s.primary} type="button" onClick={()=>setEdit(null)}>{t('Add project')}</button></div>
    <FilterBar q={q} setQ={setQ} archived={archived} setArchived={setArchived}/>
    {edit!==undefined&&<ProjectForm key={edit?.id??"new"} project={edit??undefined} onCancel={()=>setEdit(undefined)} onSaved={saved}/>}
    <ReadStatus {...items} onRetry={()=>refresh(e=>e+1)}/>
    {items.data&&<section className={s.panel} aria-label={t('Project list')}>
      {!items.data.length?<p>{t('No matching projects.')}</p>:<div className={s.tablewrap}><table className={s.table}>
        <thead><tr><th scope="col">{t('Project')}</th><th scope="col">{t('Repositories')}</th><th scope="col">{t('Tasks')}</th><th scope="col">{t('Status')}</th><th scope="col">{t('Actions')}</th></tr></thead>
        <tbody>{items.data.map(project=><tr key={project.id}>
          <td><Link href={"/projects/?id="+idPath(project.id)}>{project.name}</Link></td><td>{project.repositoryCount}</td><td>{project.taskCount}</td><td>{t(project.archivedAt?"Archived":"Active")}</td>
          <td><div className={s.actions}>{!project.archivedAt&&<><button type="button" onClick={()=>setEdit(project)}>{t('Edit')} {project.name}</button><ArchiveButton name={project.name} revision={project.revision} path={"/projects/"+idPath(project.id)+"/archive"} onSaved={()=>refresh(e=>e+1)} description={t('Archive this project? Existing history is preserved.')}/></>}</div></td>
        </tr>)}</tbody>
      </table></div>}
    </section>}
  </>;
}
function ProjectDetail({id}:{id:string}) {
  const t=useCatalogText();
  const [epoch,refresh]=useState(0);
  const [q,setQ]=useState("");
  const [archived,setArchived]=useState(false);
  const [editProject,setEditProject]=useState(false);
  const [repository,setRepository]=useState<Repository|null>();
  const detail=useRead<Schema["CatalogDetail_Project"]>("/projects/"+idPath(id),epoch,getOperation);
  const items=useRead<Repository[]>(catalogPath("/projects/"+idPath(id)+"/repositories",q,archived),epoch,getCatalog);
  const project=detail.data;
  function saved(){setRepository(undefined);setEditProject(false);refresh(e=>e+1);}
  return <>
    <Link href="/projects/">{t('← All projects')}</Link>
    <ReadStatus {...detail} onRetry={()=>refresh(e=>e+1)}/>
    {project&&<>
      <div className={s.heading}><h1>{project.name}</h1><div className={s.actions}>
        <Link className={s.linkButton} href={"/tasks/?projectId="+idPath(id)}>{t('View tasks')}</Link>
        {!project.archivedAt&&<><Link className={s.linkButton} href={"/tasks/?projectId="+idPath(id)+"&new=1"}>{t('New task')}</Link><button onClick={()=>setEditProject(true)}>{t('Edit project')}</button></>}
      </div></div>
      <p>{project.repositoryCount} {t("repositories")} · {project.taskCount} {t("tasks")} · {t(project.archivedAt?"Archived":"Active")}</p>
      {editProject&&<ProjectForm key={project.revision} project={project} onCancel={()=>setEditProject(false)} onSaved={saved}/>}
      <section className={s.panel} aria-label={t('Repositories')}>
        <div className={s.heading}><h2>{t('Repositories')}</h2>{!project.archivedAt&&<button className={s.primary} onClick={()=>setRepository(null)}>{t('Add repository')}</button>}</div>
        <FilterBar q={q} setQ={setQ} archived={archived} setArchived={setArchived}/>
        {repository!==undefined&&<RepositoryForm key={repository?.id??"new"} project={project} repository={repository??undefined} onCancel={()=>setRepository(undefined)} onSaved={saved}/>}
        <ReadStatus {...items} onRetry={()=>refresh(e=>e+1)}/>
        {items.data&&(!items.data.length?<p>{t('No matching repositories. Add a local Git repository to this project.')}</p>:<div className={s.tablewrap}><table className={s.table}>
          <thead><tr><th scope="col">{t('Repository')}</th><th scope="col">{t('Local directory')}</th><th scope="col">{t('Branch')}</th><th scope="col">{t('Checks')}</th><th scope="col">{t('Access')}</th><th scope="col">{t('Actions')}</th></tr></thead>
          <tbody>{items.data.map(r=><tr key={r.id}><td>{r.name}</td><td><code>{r.canonicalPath}</code></td><td>{r.defaultBranch}</td><td>{r.checks.length}</td><td>{t(r.accessStatus)}</td><td><div className={s.actions}>
            {!r.archivedAt&&!project.archivedAt&&<><button type="button" aria-label={t("Edit")+" "+r.name} onClick={()=>setRepository(r)}>{t('Edit')}</button><ArchiveButton name={r.name} revision={r.revision} path={"/repositories/"+idPath(r.id)+"/archive"} onSaved={saved} description={t('Remove this repository link? The local directory is never deleted; task history is preserved.')}/></>}
          </div></td></tr>)}</tbody>
        </table></div>)}
      </section>
    </>}
  </>;
}
function ProjectsContent(){
  const id=useSearchParams().get("id");
  return <div className={s.surface}>{id?<ProjectDetail key={id} id={id}/>:<ProjectList/>}</div>;
}
export default function Page(){const t=useCatalogText();return <Suspense fallback={<h1>{t('Projects')}</h1>}><ProjectsContent/></Suspense>;}
