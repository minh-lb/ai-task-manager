import {readdir, readFile, writeFile} from "node:fs/promises";
import {join} from "node:path";
import {createHash} from "node:crypto";
const root=process.argv[2]||"apps/web/out";
const hashes=new Set();
async function visit(dir){
  for(const e of await readdir(dir,{withFileTypes:true})){
    const path=join(dir,e.name);
    if(e.isDirectory()) await visit(path);
    else if(e.isFile()&&path.endsWith(".html")){
      const html=await readFile(path,"utf8");
      for(const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)){
        if(match[2]&&!/\bsrc\s*=/i.test(match[1])) hashes.add("'sha256-"+createHash("sha256").update(match[2]).digest("base64")+"'");
      }
    }
  }
}
await visit(root);
if(!hashes.size) throw new Error("Next inline script hashes missing");
const policy=["default-src 'self'","script-src 'self' "+[...hashes].sort().join(" "),"style-src 'self' 'unsafe-inline'","img-src 'self' data:","connect-src 'self'","object-src 'none'","frame-ancestors 'none'","base-uri 'none'","form-action 'self'"].join("; ");
await writeFile(join(root,"csp.txt"),policy+"\n");
