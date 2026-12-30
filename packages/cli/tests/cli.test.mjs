import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, chmodSync, symlinkSync, statSync, realpathSync } from 'node:fs';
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

test('packaging copies permissive-umask static output safely without weakening installed manifest guards',async t=>{
  const {copyStaticExport}=await import('../../../scripts/package-stage.mjs');
  const root=fixture(t),source=mkdtempSync(join(tmpdir(),'atm-static-build-'));
  t.after(()=>rmSync(source,{recursive:true,force:true}));
  const paths=['index.html','csp.txt','_next/static/chunks/fixture.js'];
  const oldMask=process.umask(0);
  try{
    for(const rel of paths){const full=join(source,rel);mkdirSync(dirname(full),{recursive:true,mode:0o777});writeFileSync(full,`generated:${rel}`,{mode:0o666});}
    chmodSync(source,0o777);
    rmSync(join(root,'web'),{recursive:true});
    copyStaticExport(source,join(root,'web'));
  }finally{process.umask(oldMask);}
  const manifest=JSON.parse(readFileSync(join(root,'manifest.json'),'utf8'));
  for(const rel of paths)manifest.files[`web/${rel}`]=createHash('sha256').update(readFileSync(join(source,rel))).digest('hex');
  writeFileSync(join(root,'manifest.json'),JSON.stringify(manifest));
  assert.equal(verifyManifest(root).version,'0.1.0');
  assert.equal(statSync(join(root,'web')).mode&0o777,0o755);
  assert.equal(statSync(join(root,'web',paths[2])).mode&0o777,0o644);
  assert.equal(statSync(join(source,paths[2])).mode&0o777,0o666);
  chmodSync(join(root,'web',paths[2]),0o664);
  assert.throws(()=>verifyManifest(root),/unsafe/i);
});

test('package staging refuses links and nonordinary input and preserves explicit executable mode',async t=>{
  const {copyStaticExport,copyPackageFile}=await import('../../../scripts/package-stage.mjs');
  const root=mkdtempSync(join(tmpdir(),'atm-stage-mode-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
  const src=join(root,'build');mkdirSync(src);const ordinary=join(src,'binary');writeFileSync(ordinary,'synthetic',{mode:0o777});
  copyPackageFile(ordinary,join(root,'native/atm-server'),0o755);
  assert.equal(statSync(join(root,'native/atm-server')).mode&0o777,0o755);
  symlinkSync(ordinary,join(src,'link'));assert.throws(()=>copyStaticExport(src,join(root,'bad-tree')),/link/i);
  assert.throws(()=>copyPackageFile(join(src,'link'),join(root,'bad-file')),/ordinary/i);
  assert.throws(()=>copyPackageFile(src,join(root,'bad-directory')),/ordinary/i);
  symlinkSync(src,join(root,'root-link'));assert.throws(()=>copyStaticExport(join(root,'root-link'),join(root,'bad-root')),/ordinary/i);
});

test('real offline npm install must use secure extraction umask for bundled package paths',async t=>{
  const {spawnSync}=await import('node:child_process');
  const source=fixture(t),scratch=mkdtempSync(join(tmpdir(),'atm-npm-mode-'));
  t.after(()=>rmSync(scratch,{recursive:true,force:true}));
  const pkg={name:'@atm/cli-permissions-test',version:'0.1.0',private:true,dependencies:{'@earendil-works/pi-coding-agent':'1.12.0'},bundleDependencies:['@earendil-works/pi-coding-agent'],files:['bin','lib','native','web','manifest.json','runtime-lock.json','bridge.ts']};
  writeFileSync(join(source,'package.json'),JSON.stringify(pkg));
  const npm=(args,cwd,mask)=>{
    const prior=process.umask(mask);
    try{
      const result=spawnSync('npm',args,{cwd,encoding:'utf8',timeout:30000,maxBuffer:1024*1024});
      assert.equal(result.status,0,`offline fixture npm ${args[0]} failed`);return result.stdout;
    }finally{process.umask(prior);}
  };
  const packed=JSON.parse(npm(['pack','--offline','--ignore-scripts','--json','--cache',join(scratch,'pack-cache')],source,0o022));
  assert.equal(packed.length,1);
  const artifact=join(source,packed[0].filename);
  const install=mask=>{
    const prefix=join(scratch,`prefix-${mask}`);
    npm(['install','--offline','--global','--ignore-scripts','--no-audit','--no-fund','--cache',join(scratch,`cache-${mask}`),'--prefix',prefix,artifact],scratch,mask);
    return join(prefix,'lib/node_modules/@atm/cli-permissions-test');
  };
  const unsafe=install(0o002);assert.throws(()=>verifyManifest(unsafe),/unsafe/i);
  const safe=install(0o022);assert.equal(verifyManifest(safe).version,'0.1.0');
});

test('package startup diagnostics retain bounded safe error class/exit status without raw stderr',async()=>{
  const {spawn}=await import('node:child_process');
  const {once}=await import('node:events');
  const {captureStartupStderr,startupFailure}=await import('../../../scripts/package-smoke-process.mjs');
  const secret='secret-token-not-for-log';
  const raw='x'.repeat(10000)+'\nError: Io(Os { code: 36, kind: InvalidFilename, message: "'+secret+'" })\nhttp://127.0.0.1/#token=012345abcdef\n';
  const child=spawn(process.execPath,['-e',`process.stderr.write(${JSON.stringify(raw)});process.exitCode=1`],{stdio:['ignore','ignore','pipe']});
  const stderr=captureStartupStderr(child.stderr);
  const [code,signal]=await once(child,'close');
  const message=startupFailure('exit',code,signal,stderr,103);
  assert.match(message,/exit=1/);assert.match(message,/osCode=36/);assert.match(message,/InvalidFilename/);assert.match(message,/socketPathBytes=103/);
  assert.ok(!message.includes(secret)&&!message.includes('012345abcdef')&&!message.includes('http://'));
  assert.ok(message.length<300);
});
test('package smoke uses a private short fixture when canonical temp base cannot fit a Unix socket path',async t=>{
  const {makePackageFixtureDirectory,socketPathBytes,socketPathLimit}=await import('../../../scripts/package-smoke-process.mjs');
  const base=mkdtempSync(join(tmpdir(),'atm-long-temp-'));t.after(()=>rmSync(base,{recursive:true,force:true}));
  const long=join(base,'a'.repeat(100));mkdirSync(long);
  const fixtureRoot=makePackageFixtureDirectory(long);
  t.after(()=>rmSync(fixtureRoot,{recursive:true,force:true}));
  assert.ok(socketPathBytes(join(fixtureRoot,'restored'))<=socketPathLimit());
  assert.equal(statSync(fixtureRoot).mode&0o777,0o700);
  assert.deepEqual((await import('node:fs')).readdirSync(long),[]);
});

test('Node preflight and doctor reject writable executables before executing the version probe',async t=>{
  const {checkedNodeExecutable,doctor}=await import('../lib/cli.mjs');
  const root=fixture(t),alias=join(root,'parent-alias'),marker=join(root,'version-probe');
  // macOS temp roots may use /var (alias of /private/var). Force the
  // same distinction on every native runner, including Linux.
  symlinkSync(root,alias);const node=join(alias,'fixture-node');
  writeFileSync(node,`#!/bin/sh\nprintf 'called' > '${marker}'\nprintf 'v24.24.0\\n'\n`,{mode:0o700});
  for(const mode of [0o770,0o707]){
    chmodSync(node,mode);
    assert.throws(()=>checkedNodeExecutable(node,root),/group or world writable/i);
    const info=doctor(root,node).find(c=>c.name==='node');
    assert.equal(info.status,'missing');
    assert.match(info.detail,/group or world writable/i);
    assert.throws(()=>statSync(marker),{code:'ENOENT'});
  }
  chmodSync(node,0o700);
  assert.equal(checkedNodeExecutable(node,root),realpathSync(node));
  assert.equal(readFileSync(marker,'utf8'),'called');
  assert.equal(doctor(root,node).find(c=>c.name==='node').status,'ok');
});
test('CI stages only the exact trusted tool-cache Node, retaining bytes and original permissions',async t=>{
  const {prepareTrustedSmokeNode}=await import('../../../scripts/prepare-native-smoke-node.mjs');
  const root=mkdtempSync(join(tmpdir(),'atm-node-cache-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
  const cache=join(root,'cache'),runnerTemp=join(root,'runner-temp');
  mkdirSync(runnerTemp,{mode:0o700});
  const actual=join(cache,'node','24.24.0',process.arch,'bin','node');
  mkdirSync(dirname(actual),{recursive:true});
  const alias=join(root,'cache-alias');symlinkSync(cache,alias);
  const source=join(alias,'node','24.24.0',process.arch,'bin','node');
  writeFileSync(source,"#!/bin/sh\nprintf 'v24.24.0\\n'\n",{mode:0o700});
  chmodSync(source,0o777);
  const result=prepareTrustedSmokeNode({source,toolCache:cache,runnerTemp});
  assert.equal(result.copied,true);assert.equal(result.originalMode,'777');assert.equal(result.stagedMode,'700');
  assert.equal(statSync(source).mode&0o777,0o777);
  assert.equal(readFileSync(result.executable,'utf8'),readFileSync(source,'utf8'));
  assert.equal(statSync(dirname(result.executable)).mode&0o777,0o700);
  assert.throws(()=>prepareTrustedSmokeNode({source:result.executable,toolCache:cache,runnerTemp}),/tool cache/i);
  chmodSync(source,0o755);
  const safe=prepareTrustedSmokeNode({source,toolCache:alias,runnerTemp});
  assert.equal(safe.copied,false);assert.equal(safe.executable,realpathSync(source));
  // A spelling alias of the cache root is fine; an executable symlink
  // escaping that canonical cache entry must still be refused.
  const outside=join(root,'outside-node');
  writeFileSync(outside,readFileSync(source),{mode:0o700});
  rmSync(actual);symlinkSync(outside,actual);
  assert.throws(()=>prepareTrustedSmokeNode({source,toolCache:alias,runnerTemp}),/tool cache/i);
});
