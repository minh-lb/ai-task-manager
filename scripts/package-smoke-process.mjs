import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

// Unix sockaddr_un includes a trailing NUL: Linux 108 bytes, Darwin 104.
export function socketPathLimit(platform=process.platform){return platform==='darwin'?103:107;}
export function socketPathBytes(dataDir){return Buffer.byteLength(path.join(dataDir,'control.sock'));}
export function makePackageFixtureDirectory(base=os.tmpdir()){
  for(const candidate of [base,'/tmp']){
    const temp=fs.mkdtempSync(path.join(candidate,'atm-pkg-smoke-'));
    const root=fs.realpathSync(temp),stat=fs.lstatSync(root);
    if(!stat.isDirectory()||stat.uid!==process.getuid()||(stat.mode&0o077)!==0){
      fs.rmdirSync(temp);throw new Error('Unsafe package smoke fixture directory');
    }
    if(socketPathBytes(path.join(root,'restored'))<=socketPathLimit())return root;
    // Remove only our empty, newly allocated fixture before choosing a short
    // fallback. Never change the product data root or use a shared socket.
    fs.rmdirSync(temp);
  }
  throw new Error('Package smoke fixture cannot fit the native Unix socket path');
}

const LIMIT=4096;
const RUST_KINDS=new Set(['NotFound','PermissionDenied','ConnectionRefused','ConnectionReset','ConnectionAborted','NotConnected','AddrInUse','AddrNotAvailable','BrokenPipe','AlreadyExists','WouldBlock','InvalidInput','InvalidData','InvalidFilename','TimedOut','Interrupted','Unsupported','UnexpectedEof','OutOfMemory','Other','NotADirectory','IsADirectory','StorageFull','ReadOnlyFilesystem','FilesystemLoop','FileTooLarge','ResourceBusy','ExecutableFileBusy']);
export function captureStartupStderr(stream){
  let tail=Buffer.alloc(0),bytes=0;
  stream.on('data',part=>{
    const chunk=Buffer.isBuffer(part)?part:Buffer.from(part);
    bytes=Math.min(Number.MAX_SAFE_INTEGER,bytes+chunk.length);
    tail=Buffer.concat([tail,chunk.subarray(-LIMIT)]).subarray(-LIMIT);
  });
  // Keep text private inside the closure. Consumers get only allowlisted
  // diagnostic labels extracted from bounded stderr, never arbitrary text.
  return ()=>{
    const text=tail.toString('utf8');
    const rust=text.match(/(?:^|\n)Error: (Runtime|Directory|Provider|Process|Uncertain|Io|Sql|Migration|GoalRecovery|ExecutionRecovery|Os)\b/);
    const osError=text.match(/\bOs \{ code: (-?\d{1,6}), kind: ([A-Za-z]{1,40})\b/);
    let label=rust?.[1]??'unclassified';
    if(/(?:^|\n)atm: (?:Package checksum mismatch|Unsafe package|Unexpected or missing static|Invalid package|Installed Pi version mismatch|Package version or platform manifest mismatch)/.test(text))label='manifest';
    else if(/(?:^|\n)atm: Git 2\.43\+ is required/.test(text))label='git';
    else if(/(?:^|\n)atm: Node 24\.24\.0 is required/.test(text))label='node';
    else if(/thread '.{1,40}' panicked/.test(text))label='panic';
    const kind=osError&&RUST_KINDS.has(osError[2])?osError[2]:null;
    return {bytes,label,osCode:osError?Number(osError[1]):null,kind};
  };
}
export function startupFailure(phase,code,signal,stderr,socketBytes){
  const {bytes,label,osCode,kind}=stderr();
  const status=Number.isInteger(code)?code:'none';
  const safeSignal=typeof signal==='string'&&/^SIG[A-Z0-9]{1,10}$/.test(signal)?signal:'none';
  const outcome=phase==='timeout'?'readiness timeout':phase==='spawn'?'spawn failed':'exited before readiness';
  return `Packaged manager ${outcome} (exit=${status}, signal=${safeSignal}, stderrClass=${label}, stderrBytes=${bytes}, osCode=${osCode??'none'}, osKind=${kind??'none'}, socketPathBytes=${socketBytes}, socketPathLimit=${socketPathLimit()})`;
}
