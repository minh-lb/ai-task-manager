#!/usr/bin/env node
// Actual packaged native manager + static UI + SQLite; no real provider.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {spawn,spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {setTimeout as sleep} from 'node:timers/promises';
import {createHash} from 'node:crypto';
import {assertPersistedProject} from './package-smoke-contract.mjs';
import {makePackageFixtureDirectory,socketPathBytes,captureStartupStderr,startupFailure} from './package-smoke-process.mjs';
// npm extraction uses the installer umask; permissive runner defaults would
// produce group/world-writable package paths rejected by the real CLI.
process.umask(0o022);
const artifact=path.resolve(process.argv[2]??'');assert.ok(process.argv.length===3);
const expected=fs.readFileSync(`${artifact}.sha256`,'utf8').trim();assert.equal(expected,`${createHash('sha256').update(fs.readFileSync(artifact)).digest('hex')}  ${path.basename(artifact)}`);
const temp=makePackageFixtureDirectory();const prefix=path.join(temp,'prefix'),data=path.join(temp,'data');let child;let activeData=data;
function call(command,args,options={}){const r=spawnSync(command,args,{encoding:'utf8',timeout:120000,maxBuffer:4*1024*1024,...options});if(r.status!==0)throw new Error(`${path.basename(command)} ${args[0]} failed (status=${r.status})`);return r.stdout;}
async function start(cli,dataDir=data){
 activeData=dataDir;child=spawn(cli,['start','--data-dir',dataDir,'--port','0'],{stdio:['ignore','pipe','pipe']});
 // The private bootstrap URL is consumed locally only, never logged.
 const lines=createInterface({input:child.stdout});const stderr=captureStartupStderr(child.stderr),exited=once(child,'exit'),closed=once(child,'close');
 // Close (not exit) guarantees the diagnostic pipe was drained on failure.
 // Never print stdout/bootstrap URL or raw stderr; only allowlisted labels.
 exited.catch(()=>{});const socketBytes=socketPathBytes(dataDir);
 let line;try{line=await Promise.race([once(lines,'line').then(([value])=>value),
 closed.then(([code,signal])=>{throw new Error(startupFailure('exit',code,signal,stderr,socketBytes));},()=>{throw new Error(startupFailure('spawn',null,null,stderr,socketBytes));}),
 sleep(30000,null,{ref:false}).then(()=>{throw new Error(startupFailure('timeout',null,null,stderr,socketBytes));})]);}finally{lines.close();}
 let url;try{url=new URL(line);}catch{throw new Error('Invalid private startup URL');}assert.equal(url.hostname,'127.0.0.1');assert.ok(/^#token=[a-f0-9]+$/.test(url.hash),'Invalid private bootstrap token format');
 return {origin:url.origin,token:url.hash.slice(7),exited};
}
async function session(origin,token){const r=await fetch(`${origin}/api/v1/session/bootstrap`,{method:'POST',headers:{Origin:origin,'Content-Type':'application/json'},body:JSON.stringify({token})});assert.equal(r.status,200);const csrf=(await r.json()).csrfToken;const cookie=r.headers.get('set-cookie').split(';')[0];assert.ok(csrf&&cookie);return {Origin:origin,Cookie:cookie,'X-CSRF-Token':csrf,'Content-Type':'application/json','Idempotency-Key':'package-smoke-create'};}
async function stop(cli,exited,dataDir=data){call(cli,['stop','--data-dir',dataDir]);const [code]=await Promise.race([exited,sleep(10000,null,{ref:false}).then(()=>{throw new Error('Manager process did not exit after stop');})]);assert.equal(code,0);assert.ok(!fs.existsSync(path.join(dataDir,'control.json'))&&!fs.existsSync(path.join(dataDir,'control.sock')));child=null;}
try{
 fs.mkdirSync(prefix,{recursive:true});
 call('npm',['install','--offline','--global','--ignore-scripts','--no-audit','--no-fund','--cache',path.join(temp,'empty-cache'),'--prefix',prefix,artifact]);
 const cli=path.join(prefix,'bin','atm');assert.match(call(cli,['--version']),/^\d+\.\d+\.\d+/);
 const diagnostics=JSON.parse(call(cli,['doctor','--json']));assert.ok(diagnostics.every(c=>c.status!=='missing'));assert.ok(diagnostics.some(c=>c.name==='package and Pi'&&c.status==='ok'));
 let started=await start(cli);let {origin,token,exited}=started;
 const health=await fetch(`${origin}/api/v1/health`);assert.equal(health.status,200);assert.equal((await health.json()).ready,true);
 const ui=await fetch(`${origin}/`);assert.equal(ui.status,200);assert.match(ui.headers.get('content-security-policy'),/script-src 'self' 'sha256-/);
 assert.match(call(cli,['status','--data-dir',data]),/^Running: http:\/\/127\.0\.0\.1:/);
 const singleton=spawnSync(cli,['start','--data-dir',data,'--port','0'],{encoding:'utf8',timeout:10000,maxBuffer:4096});assert.equal(singleton.error,undefined);assert.ok(Number.isInteger(singleton.status)&&singleton.status!==0,'Second manager must exit with a singleton error');
 const auth=await session(origin,token);
 const create=await fetch(`${origin}/api/v1/projects`,{method:'POST',headers:auth,body:JSON.stringify({name:'Package persistence fixture'})});assert.equal(create.status,201);const project=(await create.json()).id;assert.ok(project);
 await stop(cli,exited);
 started=await start(cli);({origin,token,exited}=started);const auth2=await session(origin,token);
 const persisted=await fetch(`${origin}/api/v1/projects/${project}`,{headers:auth2});await assertPersistedProject(persisted,project,'Package persistence fixture');
 const lockedArchive=path.join(temp,'locked-backup');const locked=spawnSync(cli,['backup',lockedArchive,'--data-dir',data],{encoding:'utf8',timeout:10000,maxBuffer:4096});assert.equal(locked.error,undefined);assert.ok(Number.isInteger(locked.status)&&locked.status!==0);assert.ok(!fs.existsSync(lockedArchive));
 await stop(cli,exited);
 const backup=path.join(temp,'backup'),restored=path.join(temp,'restored');
 const archiveSummary=JSON.parse(call(cli,['backup',backup,'--data-dir',data]));assert.equal(archiveSummary.credentialsIncluded,false);
 const restoreSummary=JSON.parse(call(cli,['restore',backup,'--data-dir',restored]));assert.equal(restoreSummary.credentialsIncluded,false);
 started=await start(cli,restored);({origin,token,exited}=started);const auth3=await session(origin,token);
 const restoredProject=await fetch(`${origin}/api/v1/projects/${project}`,{headers:auth3});await assertPersistedProject(restoredProject,project,'Package persistence fixture');
 await stop(cli,exited,restored);
 console.log('PASS: offline install, manifest/doctor, actual native manager, singleton, static UI/CSP, bootstrap, durable SQLite, authenticated stop/restart and fresh offline backup/restore');
}finally{
 if(child&&child.exitCode===null&&child.signalCode===null){try{call(path.join(prefix,'bin','atm'),['stop','--data-dir',activeData]);}catch{child.kill('SIGINT');}await Promise.race([once(child,'exit'),sleep(5000,null,{ref:false})]).catch(()=>{});}
 if(!child||child.exitCode!==null||child.signalCode!==null)fs.rmSync(temp,{recursive:true,force:true});else console.error('Synthetic fixture retained because manager shutdown was not confirmed.');
}
