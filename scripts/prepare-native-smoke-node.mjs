#!/usr/bin/env node
// Hosted package test only. Never modify a tool-cache entry or an operator's Node.
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {createHash} from 'node:crypto';
import {checkedNodeExecutable} from '../packages/cli/lib/cli.mjs';

const VERSION='24.24.0';
function digest(file){return createHash('sha256').update(fs.readFileSync(file)).digest('hex');}
function fileMode(stat){return (stat.mode&0o777).toString(8);}
function unchanged(a,b){return a.dev===b.dev&&a.ino===b.ino&&a.size===b.size&&a.mtimeMs===b.mtimeMs&&a.ctimeMs===b.ctimeMs&&a.mode===b.mode&&a.uid===b.uid;}

export function prepareTrustedSmokeNode({source=process.execPath,toolCache=process.env.RUNNER_TOOL_CACHE,runnerTemp=process.env.RUNNER_TEMP}={}){
  if(!toolCache||!runnerTemp||!['linux','darwin'].includes(process.platform)||!['x64','arm64'].includes(process.arch))throw new Error('Native smoke requires a supported hosted tool cache');
  const cache=fs.realpathSync(toolCache),runner=fs.realpathSync(runnerTemp);
  const expected=path.join(cache,'node',VERSION,process.arch,'bin','node');
  const canonical=fs.realpathSync(source),before=fs.lstatSync(canonical);
  if(canonical!==expected||!before.isFile()||!(before.mode&0o111))throw new Error('Node executable is not the trusted pinned runner tool cache entry');
  const safeOwner=[0,process.getuid()].includes(before.uid);
  const originalMode=fileMode(before);
  if((before.mode&0o022)===0){
    checkedNodeExecutable(canonical,runner);
    return {executable:canonical,copied:false,originalMode,stagedMode:originalMode};
  }
  if(!safeOwner)throw new Error(`Unsafe owner for writable pinned runner tool cache Node (mode ${originalMode}); expected root or current runner owner`);
  // setup-node has provided this exact trusted binary; on some ARM runners
  // it is group/world writable. Stage a byte-identical private copy only.
  const stage=fs.mkdtempSync(path.join(runner,'atm-smoke-node-'));
  try{
    const dir=fs.lstatSync(stage);
    if(!dir.isDirectory()||dir.uid!==process.getuid()||(dir.mode&0o077)!==0)throw new Error('Unsafe private Node staging directory');
    const executable=path.join(stage,'node');
    fs.copyFileSync(canonical,executable,fs.constants.COPYFILE_EXCL);
    fs.chmodSync(executable,0o700);
    if(digest(canonical)!==digest(executable)||!unchanged(before,fs.lstatSync(canonical)))throw new Error('Runner tool cache Node changed while copying');
    checkedNodeExecutable(executable,stage);
    return {executable,copied:true,originalMode,stagedMode:fileMode(fs.statSync(executable))};
  }catch(error){fs.rmSync(stage,{recursive:true,force:true});throw error;}
}

if(process.argv[1]&&fs.realpathSync(process.argv[1])===fileURLToPath(import.meta.url)){
  if(process.versions.node!==VERSION||!process.env.GITHUB_PATH)throw new Error('Run after pinned setup-node in GitHub Actions');
  const result=prepareTrustedSmokeNode();
  if(result.copied)fs.appendFileSync(process.env.GITHUB_PATH,path.dirname(result.executable)+'\n');
  console.log(`Pinned runner Node ${VERSION}: tool-cache mode ${result.originalMode}, private copy ${result.copied}, effective mode ${result.stagedMode}; cleared-environment version probe passed`);
}
