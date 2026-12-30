"use client";
import { useState, type FormEvent } from "react";
import { useUiPreferences } from "../../lib/ui-preferences";
import { mutateOperation } from "../../lib/operations";
import { FormActions, NumberField, ReadStatus, useAction, useRead, type Schema } from "./catalog-ui";
import {useCatalogText} from "./catalog-text";
import s from "./catalog-ui.module.css";
type General=Schema["GeneralResponse"];
type GeneralSettings=Schema["GeneralSettings"];
type NumericKey=Exclude<keyof GeneralSettings,"locale"|"theme">;
const fields:{key:NumericKey;label:string;min:number;max:number;disabled?:boolean}[]=[
  {key:"concurrency",label:"Execution concurrency",min:1,max:10},
  {key:"readOnlyConcurrency",label:"Read-only concurrency (fixed)",min:2,max:2,disabled:true},
  {key:"generationTimeoutSeconds",label:"Goal generation timeout (seconds)",min:1,max:7200},
  {key:"stepTimeoutSeconds",label:"Step timeout (seconds)",min:1,max:7200},
  {key:"runTimeoutSeconds",label:"Run timeout (seconds)",min:1,max:7200},
  {key:"cancelGraceSeconds",label:"Cancellation grace (seconds)",min:1,max:7200},
  {key:"maxTransientRetries",label:"Maximum transient retries",min:0,max:3},
  {key:"maxFixRounds",label:"Maximum fix rounds",min:0,max:5},
  {key:"retentionDays",label:"Unreferenced diagnostic retention (days)",min:1,max:365},
];
function GeneralForm({value,onSaved}:{value:General;onSaved:()=>void}) {
  const t=useCatalogText();
  const [config,setConfig]=useState(value.settings);
  const action=useAction(onSaved);
  async function submit(e:FormEvent) {
    e.preventDefault();
    await action.run(async()=>{
      if([config.generationTimeoutSeconds,config.stepTimeoutSeconds,config.cancelGraceSeconds].some(n=>n>config.runTimeoutSeconds)) throw new Error("Generation, step and grace periods cannot exceed the run timeout.");
      await mutateOperation<General>("/settings","PATCH",{revision:value.revision,settings:config});
    });
  }
  return <form onSubmit={submit} className={s.form}>
    <fieldset className={s.details} disabled={action.busy}>
      <legend>{t('General configuration')}</legend>
      <div className={s.columns}>{fields.map(f=><NumberField key={f.key} label={f.label} value={config[f.key]} min={f.min} max={f.max} disabled={f.disabled} onChange={n=>setConfig(old=>({...old,[f.key]:n}))}/>)}</div>
      <div className={s.columns}>
        <label>{t('Language')}<select value={config.locale} onChange={e=>setConfig(old=>({...old,locale:e.target.value as Schema["Locale"]}))}><option value="vi">Tiếng Việt</option><option value="en">English</option></select></label>
        <label>{t('Theme')}<select value={config.theme} onChange={e=>setConfig(old=>({...old,theme:e.target.value as Schema["Theme"]}))}><option value="dark">{t('Dark')}</option><option value="light">{t('Light')}</option></select></label>
      </div>
      <FormActions busy={action.busy} error={action.error} save={t('Save general settings')}/>
    </fieldset>
  </form>;
}
export function GeneralPanel(){
  const t=useCatalogText();
  const preferences=useUiPreferences();
  const [epoch,refresh]=useState(0);
  const [saved,setSaved]=useState(false);
  const read=useRead<General>("/settings",epoch);
  return <section className={s.panel} aria-label={t('General settings')}>
    <h2>{t('General')}</h2>
    <ReadStatus {...read} onRetry={()=>refresh(n=>n+1)}/>
    {saved&&<p role="status">{t('Settings saved. The current values are loaded from the server.')}</p>}
    {read.data&&<>
      <p>{t('Runtime:')} {read.data.runtime} · {t("Execution")} {t(read.data.executionAvailable?"available":"not available")}</p>
      <GeneralForm key={read.data.revision} value={read.data} onSaved={()=>{preferences.refresh();setSaved(true);refresh(n=>n+1)}}/>
    </>}
  </section>;
}
