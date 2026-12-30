#!/usr/bin/env node
// AC-12 / NFR-07: actual native local manager + synthetic Git/SQLite data.
// No provider credential, model inference, remote Git, or user repository.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {spawn,spawnSync,execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {performance} from 'node:perf_hooks';
import {setTimeout as sleep} from 'node:timers/promises';
import {randomUUID} from 'node:crypto';

if(process.argv.length!==4||process.versions.node!=='24.24.0')throw new Error('usage: Node 24.24.0 scripts/benchmark-local.mjs NATIVE_SERVER OUTPUT_JSON');
// Keep the synthetic Git repository and native process permissions independent
// of the CI runner's group-writable default umask.
process.umask(0o022);
const binary=path.resolve(process.argv[2]),output=path.resolve(process.argv[3]);
const temp=fs.mkdtempSync(path.join(os.tmpdir(),'atm-benchmark-')),data=path.join(temp,'data'),repo=path.join(temp,'repo');
let manager,ws,exited;
function percentile(values,p){assert.ok(values.length);const sorted=[...values].sort((a,b)=>a-b);return Number(sorted[Math.ceil(p*sorted.length)-1].toFixed(2));}
function stats(values){return {samples:values.length,p50Ms:percentile(values,.5),p95Ms:percentile(values,.95),maxMs:percentile(values,1)};}
function boundedWait(promise,ms,label){return Promise.race([promise,sleep(ms,null,{ref:false}).then(()=>{throw new Error(label);})]);}
function ps(pid){const r=spawnSync('ps',['-o','rss=','-o','time=','-p',String(pid)],{encoding:'utf8',timeout:5000,maxBuffer:4096});if(r.status!==0)return null;const m=r.stdout.trim().match(/^(\d+)\s+([\d:.\-]+)$/);if(!m)return null;const [days,clock]=m[2].includes('-')?m[2].split('-'):['0',m[2]];let seconds=0;for(const part of clock.split(':'))seconds=seconds*60+Number(part);return {rssMiB:Number((Number(m[1])/1024).toFixed(2)),cpuSeconds:Number((Number(days)*86400+seconds).toFixed(3))};}
const rss=[];function sample(){const v=ps(manager.pid);if(v)rss.push(v.rssMiB);return v;}
try{
 fs.mkdirSync(repo);const env={PATH:process.env.PATH,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:'/dev/null',GIT_TERMINAL_PROMPT:'0'};
 const git=(...args)=>execFileSync('git',['-C',repo,'-c','core.hooksPath=/dev/null',...args],{env,stdio:'ignore'});
 git('init','-b','main');fs.writeFileSync(path.join(repo,'fixture.txt'),'synthetic benchmark fixture\n');git('add','fixture.txt');git('-c','user.name=ATM benchmark','-c','user.email=benchmark@example.invalid','commit','-m','synthetic base');
 manager=spawn(binary,['--data-dir',data,'--port','0'],{stdio:['ignore','pipe','pipe']});manager.stderr.resume();exited=once(manager,'exit');
 const lines=createInterface({input:manager.stdout});const line=await boundedWait(Promise.race([once(lines,'line').then(([v])=>v),exited.then(()=>{throw new Error('Native benchmark server exited before readiness');})]),30000,'Native benchmark server readiness timeout');lines.close();
 let url;try{url=new URL(line);}catch{throw new Error('Invalid private startup URL');}assert.equal(url.hostname,'127.0.0.1');assert.ok(/^#token=[a-f0-9]+$/.test(url.hash),'Invalid private bootstrap token format');const origin=url.origin;
 const boot=await fetch(`${origin}/api/v1/session/bootstrap`,{method:'POST',headers:{Origin:origin,'Content-Type':'application/json'},body:JSON.stringify({token:url.hash.slice(7)})});assert.equal(boot.status,200);const cookie=boot.headers.get('set-cookie').split(';')[0],csrf=(await boot.json()).csrfToken;assert.ok(csrf&&cookie);
 async function api(method,route,body,expected=200){const start=performance.now();const response=await fetch(`${origin}/api/v1${route}`,{method,headers:{Origin:origin,Cookie:cookie,'Content-Type':'application/json','X-CSRF-Token':csrf,'Idempotency-Key':randomUUID()},...(body===undefined?{}:{body:JSON.stringify(body)})});const value=await response.json();assert.equal(response.status,expected,`Unexpected HTTP status for ${method} ${route.split('?')[0]}`);return {value,elapsed:performance.now()-start};}
 const project=(await api('POST','/projects',{name:'Synthetic benchmark'},201)).value;
 const repository=(await api('POST',`/projects/${project.id}/repositories`,{name:'Local fixture',path:repo,defaultBranch:'main',checks:[]},201)).value;
 const provider=(await api('POST','/settings/providers',{name:'Inert benchmark provider',kind:'openai',endpoint:'https://api.openai.com/v1',model:'gpt-5.2'},201)).value;
 const agent=(await api('POST','/agents',{name:'Synthetic benchmark agent',providerId:provider.id,model:'gpt-5.2',systemPrompt:'Fixture only; never execute',skillVersionIds:[],toolPolicyId:'00000000-0000-4000-8000-000000000011',timeoutSeconds:60},201)).value;
 const task=(i)=>({title:`Benchmark group-${i%10} task ${String(i).padStart(4,'0')}`,instructions:'Synthetic draft; no goal generation or execution',projectId:project.id,repositoryIds:[repository.id],execution:{mode:'single_agent',agentVersionId:agent.latestVersion.id},priority:'normal',startMode:'manual'});
 const initial=performance.now();for(let i=0;i<1000;i++){const {value}=await api('POST','/tasks',task(i),201);assert.equal(value.status,'DRAFT');}const setupMs=Number((performance.now()-initial).toFixed(2));
 const first=(await api('GET','/tasks?limit=10')).value;assert.equal(first.items.length,10);assert.ok(first.nextCursor);const second=(await api('GET',`/tasks?limit=10&cursor=${encodeURIComponent(first.nextCursor)}`)).value;assert.equal(second.items.length,10);assert.ok(!second.items.some(t=>first.items.some(s=>s.id===t.id)));
 const listRoute='/tasks?limit=100',filterRoute=`/tasks?limit=100&projectId=${project.id}&status=DRAFT&q=group-0`;
 function validate(page,filter){assert.equal(page.items.length,100);assert.ok(page.items.every(t=>t.status==='DRAFT'&&t.projectId===project.id&&(!filter||t.title.includes('group-0'))));}
 for(let i=0;i<10;i++){validate((await api('GET',listRoute)).value,false);validate((await api('GET',filterRoute)).value,true);}
 const list=[],filter=[];const baseResource=sample();
 for(let i=0;i<100;i++){for(const [route,measure,isFilter] of [[listRoute,list,false],[filterRoute,filter,true]]){const {value,elapsed}=await api('GET',route);validate(value,isFilter);measure.push(elapsed);}if(i%10===0)sample();}
 // Real same-origin WS against the pinned Node 24.24 WebSocket implementation.
 // Measure request submission through matching durable event observation, not inference or browser render.
 const baseline=(await api('GET','/events?limit=1')).value.latestCursor;assert.ok(Number.isSafeInteger(baseline));
 const frames=[];let wsFailed=false;ws=new WebSocket(`${origin.replace('http:','ws:')}/api/v1/events/ws`,{headers:{Origin:origin,Cookie:cookie}});
 ws.addEventListener('error',()=>{wsFailed=true;});ws.addEventListener('message',event=>{try{frames.push({frame:JSON.parse(event.data),at:performance.now()});}catch{wsFailed=true;}});
 await boundedWait(new Promise((resolve,reject)=>{ws.addEventListener('open',resolve,{once:true});ws.addEventListener('error',()=>reject(new Error('Authenticated event socket unavailable')),{once:true});}),10000,'Event socket open timeout');ws.send(JSON.stringify({type:'subscribe',after:baseline}));
 async function findFrame(predicate){const deadline=performance.now()+10000;while(performance.now()<deadline){if(wsFailed||ws.readyState!==WebSocket.OPEN)throw new Error('Event socket closed unexpectedly');const pos=frames.findIndex(x=>predicate(x.frame));if(pos>=0)return frames.splice(pos,1)[0];await sleep(5);}throw new Error('Expected durable event not observed');}
 const ready=(await findFrame(f=>f.type==='ready')).frame;assert.equal(ready.cursor,baseline);
 const event=[];for(let i=1000;i<1020;i++){const t=performance.now();const {value}=await api('POST','/tasks',task(i),201);const seen=await findFrame(f=>f.type==='event'&&f.event?.type==='task.created'&&(f.event?.entityId===value.id||f.event?.taskId===value.id));event.push(seen.at-t);if(i%5===0)sample();}
 const finalResource=sample();const report={schema:1,scope:'Loopback native HTTP list/filter and authenticated WebSocket durable event delivery; no LLM or browser rendering',hardware:{platform:os.platform(),release:os.release(),arch:os.arch(),cpuModel:os.cpus()[0]?.model??null,logicalCpus:os.cpus().length,totalRamMiB:Math.round(os.totalmem()/1024/1024)},runtime:{node:process.versions.node,serverBuild:(await api('GET','/health')).value.build},dataset:{initialDraftTasks:1000,eventProbeTasks:20,projects:1,repositories:1,actualTaskCreationMs:setupMs},list:stats(list),filter:stats(filter),event:stats(event),rssMiB:rss.length?{samples:rss.length,p50:percentile(rss,.5),peak:percentile(rss,1)}:null,cpuSecondsDuringMeasurement:baseResource&&finalResource?Number((finalResource.cpuSeconds-baseResource.cpuSeconds).toFixed(3)):null,targets:{listFilterP95Ms:300,eventP95Ms:1000,listFilterMet:percentile(list,.95)<=300&&percentile(filter,.95)<=300,eventMet:percentile(event,.95)<=1000},limitations:['Single synthetic local project; serial operator requests','No LLM inference or real provider','No browser rendering or live sandbox cancellation timing','Host and runner contention can affect measurements']};
 // Keep authenticated event socket open while stopping the exact child created above;
 // a graceful manager stop must not be prevented by an open event subscriber.
 manager.kill('SIGINT');const [code]=await boundedWait(exited,80000,'Manager did not gracefully stop with event subscriber open');assert.equal(code,0);ws.close();manager=null;report.openSocketShutdownPassed=true;
 fs.mkdirSync(path.dirname(output),{recursive:true});fs.writeFileSync(output,JSON.stringify(report,null,2)+'\n',{flag:'wx'});console.log(`Measured native local benchmark: list p95 ${report.list.p95Ms} ms; filter p95 ${report.filter.p95Ms} ms; WS event p95 ${report.event.p95Ms} ms.`);
}finally{
 if(ws&&ws.readyState!==WebSocket.CLOSED)ws.close();
 if(manager&&manager.exitCode===null){manager.kill('SIGINT');await boundedWait(exited,5000,'Synthetic manager stop not confirmed').catch(()=>{});}
 if(!manager||manager.exitCode!==null)fs.rmSync(temp,{recursive:true,force:true});else console.error('Synthetic benchmark fixture retained because shutdown was not confirmed.');
}
