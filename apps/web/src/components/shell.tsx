"use client";
import Link from "next/link";
import { usePathname } from "next/navigation";
import { useEffect, useState, type ReactNode } from "react";
import { getSession } from "../lib/api";
const navigation = [["/tasks/","Tasks"],["/projects/","Projects"],["/chat/","Chat"],["/settings/","Settings"]] as const;
export function Shell({children}: {children: ReactNode}) {
  const [connection,setConnection] = useState<"connecting"|"ready"|"expired">("connecting");
  const pathname=usePathname();
  useEffect(() => {
    let active=true;
    getSession().then(()=>{if(active)setConnection("ready")},()=>{if(active)setConnection("expired")});
    return ()=>{active=false};
  },[]);
  return <div className="shell">
    <header><strong>AI Task Manager</strong><span role="status">{connection==="ready"?"Local session ready":connection==="expired"?"Session unavailable":"Connecting…"}</span></header>
    <nav aria-label="Main navigation">{navigation.map(([path,label])=><Link key={path} href={path} aria-current={(pathname===path||pathname===path.slice(0,-1)||(pathname==="/"&&label==="Tasks"))?"page":undefined}>{label}</Link>)}</nav>
    <main>{connection==="ready"?children:connection==="expired"?<p>Restart the local app to open an authenticated session.</p>:<p>Checking local session…</p>}</main>
  </div>;
}
