import {test} from "node:test";
import assert from "node:assert/strict";
import {mkdtemp,readFile,writeFile,rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {pathToFileURL} from "node:url";
import ts from "typescript";

// Transpile the real small client, rather than duplicating the request logic.
// No backend/provider interaction in this request-header unit test.
test("catalog client binds CSRF/idempotency, rejects external paths, and handles 204/errors",async()=>{
  const tmp=await mkdtemp(join(tmpdir(),"atm-operations-unit-"));
  const originalFetch=globalThis.fetch;
  const previousWindow=Object.getOwnPropertyDescriptor(globalThis,"window");
  try{
    for(const name of ["api","operations"]){
      const source=await readFile(new URL("../src/lib/"+name+".ts",import.meta.url),"utf8");
      const output=ts.transpileModule(source,{compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.ESNext}}).outputText.replace(/from ["']\.\/api["']/g,'from "./api.mjs"');
      await writeFile(join(tmp,name+".mjs"),output);
    }
    Object.defineProperty(globalThis,"window",{configurable:true,value:{location:{hash:""},history:{replaceState(){throw new Error("No bootstrap token expected")}}}});
    const requests=[];
    globalThis.fetch=async(url,init)=>{
      requests.push({url,init});
      if(url==="/api/v1/session")return Response.json({csrfToken:"local-test-csrf",expiresAt:"2099-01-01T00:00:00Z"});
      if(url==="/api/v1/projects/p/archive")return new Response(null,{status:204});
      if(url==="/api/v1/rejected")return Response.json({error:{code:"CONFLICT",message:"Changed elsewhere",details:{},requestId:"fixture"}},{status:409});
      return Response.json({ok:true});
    };
    const {getOperation,mutateOperation}=await import(pathToFileURL(join(tmp,"operations.mjs")).href);
    assert.deepEqual(await getOperation("/projects?limit=100"),{ok:true});
    assert.equal(requests[0].url,"/api/v1/projects?limit=100");
    assert.equal(requests[0].init.credentials,"same-origin");
    await mutateOperation("/projects","POST",{name:"Fixture"},{idempotencyKey:"create-fixture"});
    assert.equal(requests[1].url,"/api/v1/session");
    assert.deepEqual(requests[2].init.headers,{"X-CSRF-Token":"local-test-csrf","Idempotency-Key":"create-fixture","Content-Type":"application/json"});
    assert.deepEqual(JSON.parse(requests[2].init.body),{name:"Fixture"});
    assert.equal(await mutateOperation("/projects/p/archive","POST",{revision:1}),undefined);
    await assert.rejects(()=>getOperation("/rejected"),error=>error.status===409&&error.detail.code==="CONFLICT");
    const count=requests.length;
    await assert.rejects(()=>getOperation("//untrusted.test/path"),/local API path/);
    await assert.rejects(()=>mutateOperation("/../outside","POST",{}),/local API path/);
    assert.equal(requests.length,count);
  }finally{
    globalThis.fetch=originalFetch;
    if(previousWindow)Object.defineProperty(globalThis,"window",previousWindow);
    else delete globalThis.window;
    await rm(tmp,{recursive:true,force:true});
  }
});
