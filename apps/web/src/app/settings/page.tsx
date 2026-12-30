"use client";
import { useState } from "react";
import { AgentsPanel, SkillsPanel } from "./agents";
import { GeneralPanel } from "./general";
import { ProvidersPanel } from "./providers";
import { WorkflowsPanel } from "./workflows";
import {useCatalogText} from "./catalog-text";
import s from "./catalog-ui.module.css";

const tabs=["General","Agents","Workflows"] as const;
export default function Page() {
  const t=useCatalogText();
  const [tab,setTab]=useState<typeof tabs[number]>("General");
  return <div className={s.surface}>
    <h1>{t('Settings')}</h1>
    <div className={s.toolbar} aria-label={t('Settings sections')}>{tabs.map(section=><button type="button" key={section} aria-pressed={tab===section} onClick={()=>setTab(section)}>{t(section)}</button>)}</div>
    {tab==="General"&&<><GeneralPanel/><ProvidersPanel/></>}
    {tab==="Agents"&&<><AgentsPanel/><SkillsPanel/></>}
    {tab==="Workflows"&&<WorkflowsPanel/>}
  </div>;
}
