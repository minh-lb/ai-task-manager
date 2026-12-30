import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import net from 'node:net';
import { createHash } from 'node:crypto';
import { spawn,spawnSync } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';

const NODE='24.24.0', PI='1.12.0';
const IMAGE='alpine:3.23.2@sha256:865b95f46d98cf867a156fe4a135ad3fe50d2056aa3f25ed31662dff6da4eb62';
const PI_PACKAGE='node_modules/@earendil-works/pi-coding-agent/package.json';
const PI_CLI='node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js';
const required=['native/atm-server','web/index.html','web/csp.txt','bridge.ts','runtime-lock.json','bin/atm.mjs','lib/cli.mjs',PI_PACKAGE,PI_CLI];
export function defaultDataDir(env=process.env,platform=process.platform){
  const home=env.HOME;if(platform==='darwin'){if(!home)throw new Error('HOME is required');return path.join(home,'Library/Application Support/AI Task Manager');}
  if(env.XDG_DATA_HOME)return path.join(env.XDG_DATA_HOME,'ai-task-manager');
  if(!home)throw new Error('HOME is required');return path.join(home,'.local/share/ai-task-manager');
}
export function parseArgs(args){
  const [command,...rest]=args.length?args:['start'];
  if(!['start','status','stop','doctor','skill','backup','restore','--help','-h','--version'].includes(command))throw new Error('Unsupported command; see atm --help');
  const result={command,dataDir:undefined,port:0,json:false,skillArgs:[]};let skillPos=[];
  for(let i=0;i<rest.length;i++){
    const flag=rest[i];
    if(flag==='--data-dir'&&result.dataDir===undefined&&rest[i+1]&&!rest[i+1].startsWith('--'))result.dataDir=rest[++i];
    else if(flag==='--port'&&command==='start'&&!result.portSet&&/^\d{1,5}$/.test(rest[i+1]??'')&&Number(rest[i+1])<=65535){result.port=Number(rest[++i]);result.portSet=true;}
    else if(flag==='--json'&&command==='doctor'&&!result.json)result.json=true;
    else if(command==='skill'&&(!flag.startsWith('--')||flag==='--trust'))skillPos.push(flag);
    else if(command==='backup'&&flag==='--include-credentials'&&!result.includeCredentials)result.includeCredentials=true;
    else if(['backup','restore'].includes(command)&&!flag.startsWith('--')&&result.archive===undefined)result.archive=flag;
    else throw new Error(`Invalid arguments for ${command}; see atm --help`);
  }
  if(command==='skill'){
    if(skillPos.length===1&&skillPos[0]==='list')result.skillArgs=['skill','list'];
    else if(skillPos.length===3&&skillPos[0]==='import'&&skillPos[1]&&!skillPos[1].startsWith('--')&&skillPos[2]==='--trust')result.skillArgs=['skill','import',skillPos[1],'--trust'];
    else throw new Error('Use atm skill list or atm skill import PATH --trust');
  }
  if(['backup','restore'].includes(command)&&(!result.archive||(command==='restore'&&!result.dataDir)))throw new Error('Use atm backup DEST [--include-credentials] or atm restore ARCHIVE --data-dir FRESH_DIR');
  if(['--help','-h','--version'].includes(command)&&rest.length)throw new Error('Unexpected arguments');
  delete result.portSet;return result;
}
function safeRelative(p){return typeof p==='string'&&p.length>0&&!p.includes('\\')&&!p.includes('\0')&&!path.isAbsolute(p)&&p.split('/').every(x=>x&&x!=='.'&&x!=='..');}
function safeFile(root,rel,limit=256*1024*1024){
  if(!safeRelative(rel))throw new Error('Unsafe package file path');
  const full=path.join(root,rel);let part=root;
  for(const name of rel.split('/')){part=path.join(part,name);const st=fs.lstatSync(part);if(st.isSymbolicLink()||(st.mode&0o022)!==0)throw new Error(`Unsafe package entry: ${rel}`);}
  const st=fs.lstatSync(full);if(!st.isFile()||st.size>limit||fs.realpathSync(full)!==full)throw new Error(`Unsafe package file: ${rel}`);return full;
}
function readJson(root,rel){return JSON.parse(fs.readFileSync(safeFile(root,rel,2*1024*1024),'utf8'));}
function hashFile(p){return createHash('sha256').update(fs.readFileSync(p)).digest('hex');}
function staticFiles(root,relative='web'){
  const list=[];const dir=path.join(root,relative);const st=fs.lstatSync(dir);
  if(!st.isDirectory()||st.isSymbolicLink()||(st.mode&0o022)!==0)throw new Error('Unsafe static directory');
  for(const entry of fs.readdirSync(dir,{withFileTypes:true})){
    const rel=`${relative}/${entry.name}`;
    if(entry.isDirectory())list.push(...staticFiles(root,rel));
    else if(entry.isFile())list.push(rel);
    else throw new Error('Unsafe static entry');
  }return list;
}
export function verifyManifest(packageRoot){
  const root=fs.realpathSync(packageRoot),rootStat=fs.lstatSync(root);if(!rootStat.isDirectory()||(rootStat.mode&0o022)!==0)throw new Error('Unsafe package root');
  const manifest=readJson(root,'manifest.json'),pkg=readJson(root,'package.json');
  if(manifest.schema!==1||manifest.version!==pkg.version||manifest.platform!==process.platform||manifest.arch!==process.arch||manifest.node!==NODE||manifest.pi!==PI||!manifest.files||Array.isArray(manifest.files)||typeof manifest.files!=='object')throw new Error('Package version or platform manifest mismatch');
  for(const rel of required)if(!Object.hasOwn(manifest.files,rel))throw new Error(`Manifest is missing ${rel}`);
  for(const [rel,expected] of Object.entries(manifest.files)){
    if(!/^[0-9a-f]{64}$/.test(expected))throw new Error('Invalid package checksum');
    if(hashFile(safeFile(root,rel))!==expected)throw new Error(`Package checksum mismatch: ${rel}`);
  }
  const actual=staticFiles(root).sort(),listed=Object.keys(manifest.files).filter(x=>x.startsWith('web/')).sort();
  if(JSON.stringify(actual)!==JSON.stringify(listed))throw new Error('Unexpected or missing static package entries');
  const info=readJson(root,PI_PACKAGE);if(info.name!=='@earendil-works/pi-coding-agent'||info.version!==PI||info.bin?.pi!=='dist/bundle/cli.js')throw new Error('Installed Pi version mismatch');
  if(!(fs.statSync(path.join(root,'native/atm-server')).mode&0o111))throw new Error('Native binary is not executable');
  return manifest;
}
function controlDescriptor(dataDir){
  const abs=path.resolve(dataDir),initial=fs.lstatSync(abs);
  const uid=process.getuid();if(!initial.isDirectory()||initial.isSymbolicLink()||initial.uid!==uid||(initial.mode&0o077)!==0)throw new Error('Data directory must be private and owned by the operator');
  const data=fs.realpathSync(abs),descriptor=path.join(data,'control.json'),socket=path.join(data,'control.sock');
  const stat=fs.lstatSync(descriptor);if(!stat.isFile()||stat.uid!==uid||(stat.mode&0o077)!==0||stat.nlink!==1||stat.size>4096)throw new Error('Control descriptor must be private');
  const fd=fs.openSync(descriptor,fs.constants.O_RDONLY|fs.constants.O_NOFOLLOW|fs.constants.O_NONBLOCK);let info;
  try{const opened=fs.fstatSync(fd),buf=Buffer.alloc(4097);if(opened.dev!==stat.dev||opened.ino!==stat.ino||opened.uid!==uid||!opened.isFile()||(opened.mode&0o077)!==0||opened.nlink!==1)throw new Error('Control descriptor changed');const n=fs.readSync(fd,buf,0,buf.length,null);if(n!==opened.size||n>4096)throw new Error('Control descriptor changed');info=JSON.parse(buf.subarray(0,n).toString('utf8'));}finally{fs.closeSync(fd);}
  if(info.version!==1||typeof info.token!=='string'||!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(info.token))throw new Error('Invalid private control descriptor');
  const socketStat=fs.lstatSync(socket);if(!socketStat.isSocket()||socketStat.uid!==uid||(socketStat.mode&0o077)!==0)throw new Error('Control socket must be private');
  return {token:info.token,socket,data};
}
export async function controlRequest(dataDir,action,expectedToken){
  if(!['status','stop'].includes(action))throw new Error('Invalid local control action');
  const {token,socket}=controlDescriptor(dataDir);
  if(expectedToken!==undefined&&token!==expectedToken)throw new Error("Manager instance changed; no stop sent");
  return new Promise((resolve,reject)=>{
    const conn=net.createConnection(socket);let response=Buffer.alloc(0),done=false;
    const finish=(err,value)=>{if(done)return;done=true;conn.destroy();err?reject(err):resolve(value);};
    conn.setTimeout(4000,()=>finish(new Error('Local manager control timed out')));
    conn.on('connect',()=>conn.write(`${JSON.stringify({token,action})}\n`));
    conn.on('data',part=>{if(response.length+part.length>4096)return finish(new Error('Invalid local control response'));response=Buffer.concat([response,part]);});
    conn.on('error',err=>finish(err));conn.on('close',()=>finish(new Error('Local manager closed control connection')));conn.on('end',()=>{try{const result=JSON.parse(response.toString('utf8'));if(result.ok!==true)throw new Error('Local control request refused');if(action==='status'&&(!/^http:\/\/127\.0\.0\.1:\d{1,5}$/.test(result.url)||typeof result.stopping!=='boolean'))throw new Error('Invalid local status response');if(action==='stop'&&result.stopping!==true)throw new Error('Stop was not accepted');finish(null,result);}catch(err){finish(err);}});
  });
}
function entryExists(p){try{fs.lstatSync(p);return true;}catch(e){if(e.code==='ENOENT')return false;throw e;}}
function gitVersion(){const r=spawnSync('git',['--version'],{encoding:'utf8',timeout:5000,env:{PATH:process.env.PATH??''},maxBuffer:4096});const m=r.stdout?.match(/\b(\d+)\.(\d+)\.(\d+)/);if(r.status!==0||!m||+m[1]<2||(+m[1]===2&&+m[2]<43))throw new Error('Git 2.43+ is required');return m[0];}
// Match the Rust RuntimeBundle::open executable boundary. Never repair an
// operator's Node installation implicitly; report an actionable prerequisite.
export function checkedNodeExecutable(executable=process.execPath,cwd){
  const canonical=fs.realpathSync(executable),stat=fs.lstatSync(canonical);
  if(!stat.isFile()||!(stat.mode&0o111)||(stat.mode&0o022)!==0)throw new Error('Node executable must be an ordinary executable not group or world writable; install Node 24.24.0 from a trusted distribution or secure your owned installation');
  const result=spawnSync(canonical,['--version'],{cwd,env:{},encoding:'utf8',stdio:['ignore','pipe','ignore'],timeout:5000,maxBuffer:32});
  if(result.status!==0||result.stdout!==`v${NODE}\n`)throw new Error(`Node ${NODE} version probe failed in a cleared environment; check your trusted Node installation`);
  return canonical;
}
function requirePlatform(){if(!['linux','darwin'].includes(process.platform)||!['x64','arm64'].includes(process.arch))throw new Error('Unsupported platform: Linux/macOS x64 or arm64 only');}
export function doctor(root,nodeExecutable=process.execPath){
  const checks=[];const record=(name,fn)=>{try{checks.push({name,status:'ok',detail:fn()});}catch(e){checks.push({name,status:'missing',detail:e.message});}};
  record('platform',()=>{requirePlatform();return `${process.platform}/${process.arch}`;});
  record('node',()=>{if(process.versions.node!==NODE)throw new Error(`Node ${NODE} required, detected ${process.versions.node}`);checkedNodeExecutable(nodeExecutable,fs.realpathSync(root));return NODE;});
  record('git',gitVersion);record('package and Pi',()=>{const m=verifyManifest(root);return `${m.version}; Pi ${m.pi}`;});
  if(process.platform==='linux'){
    const cfg=fs.mkdtempSync(path.join(os.tmpdir(),'atm-doctor-'));
    try{const prefix=['--config',cfg,'--host=unix:///var/run/docker.sock'];const opts={encoding:'utf8',timeout:5000,env:{PATH:process.env.PATH??''},maxBuffer:4096};const ping=spawnSync('docker',[...prefix,'info','--format','{{.ServerVersion}}'],opts);const image=ping.status===0?spawnSync('docker',[...prefix,'image','inspect',IMAGE],{...opts,maxBuffer:1024*1024}):null;
      checks.push(image?.status===0?{name:'execution sandbox',status:'ok',detail:'Local Docker socket and pinned image available (runtime capability still validated per execution)'}:{name:'execution sandbox',status:'limited',detail:'Local Docker/pinned offline image unavailable; execution remains blocked. Read-only Goal/Chat may work.'});
    }finally{fs.rmSync(cfg,{recursive:true,force:true});}
  }else checks.push({name:'execution sandbox',status:'limited',detail:'Writable workflow execution is not supported on macOS; read-only Goal/Chat and UI are available.'});
  return checks;
}
function runForeground(bin,args){return new Promise((resolve,reject)=>{const child=spawn(bin,args,{stdio:'inherit'});const interrupt=()=>{if(child.exitCode===null)child.kill('SIGINT');};process.on('SIGINT',interrupt);process.on('SIGTERM',interrupt);const clean=()=>{process.off('SIGINT',interrupt);process.off('SIGTERM',interrupt);};child.once('error',e=>{clean();reject(e);});child.once('exit',(code,signal)=>{clean();resolve(code??(signal?1:0));});});}
const HELP=`AI Task Manager\natm start [--data-dir DIR] [--port PORT]\natm status [--data-dir DIR]\natm stop [--data-dir DIR]\natm doctor [--json]\natm skill list | atm skill import PATH --trust\natm backup DEST [--data-dir DIR] [--include-credentials]\natm restore ARCHIVE --data-dir FRESH_DIR\nStart is foreground. Stop uses only the private current-instance control socket.`;
export async function main(root,args){
  const options=parseArgs(args);if(['--help','-h'].includes(options.command)){console.log(HELP);return 0;}
  if(options.command==='--version'){console.log(readJson(fs.realpathSync(root),'package.json').version);return 0;}
  requirePlatform();
  if(options.command==='doctor'){const checks=doctor(root);if(options.json)console.log(JSON.stringify(checks));else for(const c of checks)console.log(`${c.status}: ${c.name}: ${c.detail}`);return checks.some(c=>c.status==='missing')?1:0;}
  const data=path.resolve(options.dataDir??defaultDataDir());
  if(options.command==='status'){const result=await controlRequest(data,'status');console.log(`${result.stopping?'Stopping':'Running'}: ${result.url}`);return 0;}
  if(options.command==='stop'){
    const initial=controlDescriptor(data);await controlRequest(data,'stop',initial.token);const deadline=Date.now()+90000;
    while(Date.now()<deadline){
      if(!entryExists(path.join(initial.data,'control.json'))&&!entryExists(path.join(initial.data,'control.sock'))){console.log('Manager stopped. Interrupted jobs, if any, retain their recovery fences.');return 0;}
      try{const current=controlDescriptor(data);if(current.token!==initial.token){console.log('Original manager exited; a different instance is now present.');return 0;}}catch(e){if(e.code!=='ENOENT')throw e;}
      await sleep(250);
    }throw new Error('Shutdown has not been confirmed; no PID was signalled. Check atm status/recovery.');
  }
  const canonical=fs.realpathSync(root);verifyManifest(canonical);if(process.versions.node!==NODE)throw new Error(`Node ${NODE} is required`);
  const bin=path.join(canonical,'native/atm-server');
  if(['backup','restore'].includes(options.command)){
    if(options.includeCredentials)console.error('Backup includes owner-private, unencrypted credentials. Do not upload or share it.');
    return runForeground(bin,['--data-dir',data,options.command,path.resolve(options.archive),...(options.includeCredentials?['--include-credentials']:[])]);
  }
  gitVersion();
  if(options.command==='skill')return runForeground(bin,['--data-dir',data,...options.skillArgs]);
  return runForeground(bin,['--data-dir',data,'--web-dir',path.join(canonical,'web'),'--port',String(options.port),'--pi-runtime',canonical,'--pi-node',checkedNodeExecutable(process.execPath,canonical)]);
}
