import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, chmodSync, symlinkSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { tmpdir } from 'node:os';
import { createHash, randomUUID } from 'node:crypto';
import { createServer } from 'node:net';
import { parseArgs, verifyManifest, controlRequest } from '../lib/cli.mjs';

function fixture(t) {
  const root=mkdtempSync(join(tmpdir(),'atm-package-')); t.after(()=>rmSync(root,{recursive:true,force:true}));
  const required=['native/atm-server','web/index.html','web/csp.txt','bridge.ts','runtime-lock.json','bin/atm.mjs','lib/cli.mjs','node_modules/@earendil-works/pi-coding-agent/package.json','node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js'];
  const files={};
  for(const path of required){const full=join(root,path);mkdirSync(dirname(full),{recursive:true});writeFileSync(full,path==='node_modules/@earendil-works/pi-coding-agent/package.json'?JSON.stringify({name:'@earendil-works/pi-coding-agent',version:'1.12.0',bin:{pi:'dist/bundle/cli.js'}}):`fixture:${path}`,{mode:0o600});files[path]=createHash('sha256').update(readFileSync(full)).digest('hex');}
  chmodSync(join(root,'native/atm-server'),0o700);
  writeFileSync(join(root,'package.json'),JSON.stringify({version:'0.1.0'}));
  writeFileSync(join(root,'manifest.json'),JSON.stringify({schema:1,version:'0.1.0',platform:process.platform,arch:process.arch,node:'24.24.0',pi:'1.12.0',files}));
  return root;
}
test('manifest binds binary, static export and pinned Pi; tampering and unexpected static files fail closed',t=>{
  const root=fixture(t);assert.equal(verifyManifest(root).version,'0.1.0');
  writeFileSync(join(root,'native/atm-server'),'tamper');assert.throws(()=>verifyManifest(root),/checksum/i);
  writeFileSync(join(root,'native/atm-server'),'fixture:native/atm-server');writeFileSync(join(root,'web','unexpected.html'),'bad');
  assert.throws(()=>verifyManifest(root),/static/i);
});
test('manifest rejects a symlink even when its bytes match',t=>{
  const root=fixture(t);const content=readFileSync(join(root,'web/index.html'));const outside=join(root,'outside');writeFileSync(outside,content);rmSync(join(root,'web/index.html'));symlinkSync(outside,join(root,'web/index.html'));
  assert.throws(()=>verifyManifest(root),/unsafe/i);
});
test('CLI accepts only supported commands and explicit scope flags',()=>{
  assert.deepEqual(parseArgs(['start','--data-dir','/tmp/local','--port','0']),{command:'start',dataDir:'/tmp/local',port:0,json:false,skillArgs:[]});
  assert.deepEqual(parseArgs(['skill','import','/tmp/tool.md','--trust']).skillArgs,['skill','import','/tmp/tool.md','--trust']);
  assert.equal(parseArgs(['backup','/tmp/archive','--include-credentials']).includeCredentials,true);
  assert.equal(parseArgs(['restore','/tmp/archive','--data-dir','/tmp/fresh']).archive,'/tmp/archive');
  assert.throws(()=>parseArgs(['restore','/tmp/archive']));assert.throws(()=>parseArgs(['restore','/tmp/archive','--include-credentials','--data-dir','/tmp/fresh']));
  assert.throws(()=>parseArgs(['skill','import','/tmp/tool.md']));assert.throws(()=>parseArgs(['start','--host','0.0.0.0']));assert.throws(()=>parseArgs(['status','--port','20']));assert.throws(()=>parseArgs(['start','--port','-1']));
});
test('actual Unix socket receives exact private token; unsafe mode fails before connection',{skip:process.env.ATM_TEST_CONTROL_SOCKET!=='1'},async t=>{
  const root=mkdtempSync(join(tmpdir(),'atm-ctl-'));chmodSync(root,0o700);t.after(()=>rmSync(root,{recursive:true,force:true}));
  const token=randomUUID(),descriptor=join(root,'control.json'),socket=join(root,'control.sock');writeFileSync(descriptor,JSON.stringify({version:1,token}),{mode:0o600});
  const seen=[];const server=createServer(conn=>conn.once('data',b=>{seen.push(JSON.parse(b.toString()));conn.end(JSON.stringify({ok:true,url:'http://127.0.0.1:9913',stopping:false}));}));
  await new Promise((resolve,reject)=>server.listen(socket,resolve).once('error',reject));t.after(()=>server.close());chmodSync(socket,0o600);
  assert.equal((await controlRequest(root,'status')).url,'http://127.0.0.1:9913');assert.deepEqual(seen,[{token,action:'status'}]);
  await assert.rejects(controlRequest(root,'stop',randomUUID()),/instance changed/i);assert.equal(seen.length,1);
  chmodSync(descriptor,0o644);await assert.rejects(controlRequest(root,'stop'),/private/i);assert.equal(seen.length,1);
});

test('unsafe descriptor mode is rejected before any socket access',async t=>{
  const root=mkdtempSync(join(tmpdir(),'atm-ctl-unsafe-'));chmodSync(root,0o700);t.after(()=>rmSync(root,{recursive:true,force:true}));
  writeFileSync(join(root,'control.json'),JSON.stringify({version:1,token:randomUUID()}),{mode:0o644});
  await assert.rejects(controlRequest(root,'stop'),/private/i);
});

test('package persistence assertion requires the flat project detail contract',async()=>{
  const {assertPersistedProject}=await import('../../../scripts/package-smoke-contract.mjs');
  const project={id:'fixture-project',name:'Package persistence fixture',revision:0,asOfCursor:1};
  const response=(value,status=200)=>new Response(JSON.stringify(value),{status});
  await assertPersistedProject(response(project),project.id,project.name);
  await assert.rejects(assertPersistedProject(response({item:project}),project.id,project.name));
  await assert.rejects(assertPersistedProject(response({...project,id:'other'}),project.id,project.name));
  await assert.rejects(assertPersistedProject(response({...project,name:'wrong'}),project.id,project.name));
  await assert.rejects(assertPersistedProject(response(project,404),project.id,project.name));
});
