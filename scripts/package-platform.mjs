#!/usr/bin/env node
// Creates a platform-local, offline-installable npm artifact. Never publishes.
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import {fileURLToPath} from 'node:url';
import {createHash} from 'node:crypto';
import {spawnSync} from 'node:child_process';
import {verifyManifest} from '../packages/cli/lib/cli.mjs';
const repo=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
function sha(file){return createHash('sha256').update(fs.readFileSync(file)).digest('hex');}
function write(p,value){fs.writeFileSync(p,JSON.stringify(value,null,2)+'\n',{mode:0o644});}
function copy(src,dst,mode=0o644){fs.mkdirSync(path.dirname(dst),{recursive:true});fs.copyFileSync(src,dst,fs.constants.COPYFILE_EXCL);fs.chmodSync(dst,mode);}
function listStatic(root,rel='web'){
 const out=[];for(const ent of fs.readdirSync(path.join(root,rel),{withFileTypes:true})){
  const p=`${rel}/${ent.name}`;if(ent.isDirectory())out.push(...listStatic(root,p));else if(ent.isFile())out.push(p);else throw new Error('Static export contains a link or unsupported file type');
 }return out;
}
function runNpm(args,cwd,json=false){const r=spawnSync('npm',args,{cwd,encoding:'utf8',stdio:json?['ignore','pipe','pipe']:['ignore','inherit','inherit'],timeout:300000,maxBuffer:16*1024*1024});if(r.status!==0)throw new Error(`npm ${args[0]} failed`);return json?JSON.parse(r.stdout):null;}
const [outputArg,binaryArg,webArg]=process.argv.slice(2);
if(!outputArg||!binaryArg||!webArg||process.argv.length!==5)throw new Error('usage: node scripts/package-platform.mjs OUTPUT_DIR RUST_BINARY STATIC_WEB_DIR');
if(!['linux','darwin'].includes(process.platform)||!['x64','arm64'].includes(process.arch)||process.versions.node!=='24.24.0')throw new Error('Build on the supported native platform with Node 24.24.0');
const version=JSON.parse(fs.readFileSync(path.join(repo,'package.json'),'utf8')).version;
const runtime=path.join(repo,'runtime/pi'),base=JSON.parse(fs.readFileSync(path.join(runtime,'package.json'),'utf8'));
const output=path.resolve(outputArg),bin=path.resolve(binaryArg),web=path.resolve(webArg);fs.mkdirSync(output,{recursive:true});
const artifact=`ai-task-manager-${version}-${process.platform}-${process.arch}.tgz`;
if(fs.existsSync(path.join(output,artifact))||fs.existsSync(path.join(output,`${artifact}.sha256`)))throw new Error('Refusing to overwrite an existing package artifact');
const stage=fs.mkdtempSync(path.join(os.tmpdir(),'atm-release-'));
try{
 const pkg={name:'@minh-lb/ai-task-manager',version,private:true,description:'Local AI Task Manager for Pi Agent',type:'module',os:[process.platform],cpu:[process.arch],engines:{node:'24.24.0'},bin:{atm:'bin/atm.mjs','ai-task-manager':'bin/atm.mjs'},files:['bin','lib','native','web','manifest.json','runtime-lock.json','bridge.ts'],dependencies:base.dependencies,bundleDependencies:Object.keys(base.dependencies)};
 write(path.join(stage,'package.json'),pkg);
 const locked=JSON.parse(fs.readFileSync(path.join(runtime,'package-lock.json'),'utf8'));locked.name=pkg.name;locked.version=pkg.version;locked.packages[''].name=pkg.name;locked.packages[''].version=pkg.version;write(path.join(stage,'package-lock.json'),locked);
 runNpm(['ci','--omit=dev','--no-audit','--no-fund'],stage);
 copy(path.join(repo,'packages/cli/bin/atm.mjs'),path.join(stage,'bin/atm.mjs'),0o755);
 copy(path.join(repo,'packages/cli/lib/cli.mjs'),path.join(stage,'lib/cli.mjs'));
 copy(path.join(runtime,'package-lock.json'),path.join(stage,'runtime-lock.json'));
 copy(path.join(runtime,'bridge.ts'),path.join(stage,'bridge.ts'));
 copy(path.join(repo,'docs/PACKAGING.md'),path.join(stage,'README.md'));
 copy(bin,path.join(stage,'native/atm-server'),0o755);
 fs.cpSync(web,path.join(stage,'web'),{recursive:true,errorOnExist:true,force:false,dereference:false});
 const files={};for(const rel of [...listStatic(stage),'native/atm-server','bridge.ts','runtime-lock.json','README.md','bin/atm.mjs','lib/cli.mjs','node_modules/@earendil-works/pi-coding-agent/package.json','node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js'].sort())files[rel]=sha(path.join(stage,rel));
 write(path.join(stage,'manifest.json'),{schema:1,version,platform:process.platform,arch:process.arch,node:'24.24.0',pi:'1.12.0',files});
 verifyManifest(stage);
 const packed=runNpm(['pack','--ignore-scripts','--json'],stage,true);if(packed.length!==1||!packed[0].filename)throw new Error('Unexpected npm package result');
 const tgz=path.join(output,artifact);fs.copyFileSync(path.join(stage,packed[0].filename),tgz,fs.constants.COPYFILE_EXCL);fs.writeFileSync(`${tgz}.sha256`,`${sha(tgz)}  ${artifact}\n`,{flag:'wx'});
 console.log(`Created ${artifact} (offline npm tarball; not published)`);
}finally{fs.rmSync(stage,{recursive:true,force:true});}
