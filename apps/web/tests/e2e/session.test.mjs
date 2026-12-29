import { test } from "node:test";
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { mkdtemp, mkdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

// One end-to-end operator session scenario against actual Rust, SQLite and
// the exported Next.js build. No provider or source repository involved.
test("operator bootstrap, refresh and four-route navigation", {timeout:60000}, async () => {
  const data=await mkdtemp(join(tmpdir(),"atm-e2e-"));
  const server=spawn(resolve("target/debug/atm-server"),["--data-dir",join(data,"store"),"--web-dir",resolve("apps/web/out")],{stdio:["ignore","pipe","pipe"]});
  const exited=once(server,"exit");
  let browser;
  try{
    const lines=createInterface({input:server.stdout});
    const url=await Promise.race([
      once(lines,"line").then(([line])=>line),
      exited.then(()=>{throw new Error("server exited before readiness")}),
      new Promise((_,reject)=>{const t=setTimeout(()=>reject(new Error("server readiness timeout")),10000);t.unref()}),
    ]);
    assert.match(url,/^http:\/\/127\.0\.0\.1:\d+\/#token=[a-f0-9]+$/);
    browser=await chromium.launch(process.env.ATM_CHROMIUM_PATH?{executablePath:process.env.ATM_CHROMIUM_PATH}:{});
    const page=await browser.newPage();
    const errors=[];
    page.on("pageerror",e=>errors.push(e.message));
    page.on("console",m=>{if(m.type()==="error")errors.push(m.text())});
    const response=await page.goto(url);
    assert.equal(response.status(),200);
    assert.match(response.headers()["content-security-policy"],/script-src 'self' 'sha256-/);
    assert.ok(!response.headers()["content-security-policy"].includes("script-src 'self' 'unsafe-inline'"));
    await page.getByText("Local session ready",{exact:true}).waitFor();
    assert.equal(new URL(page.url()).hash,"");
    assert.equal(await page.evaluate(()=>document.cookie),"");
    await page.getByRole("link",{name:"Projects"}).click();
    await page.getByRole("heading",{name:"Projects"}).waitFor();
    await page.reload();
    await page.getByText("Local session ready",{exact:true}).waitFor();
    await page.getByRole("heading",{name:"Projects"}).waitFor();
    const events=await page.evaluate(async()=>{const r=await fetch("/api/v1/events");return {status:r.status,body:await r.json()}});
    assert.equal(events.status,200);assert.deepEqual(events.body.items,[]);
    for(const name of ["Chat","Settings","Tasks"]){
      await page.getByRole("link",{name}).click();
      await page.getByRole("heading",{name}).waitFor();
    }
    assert.deepEqual(errors,[]);
    await mkdir("artifacts",{recursive:true});
    await page.screenshot({path:"artifacts/m1-session.png"});
  }finally{
    await browser?.close();
    server.kill("SIGINT");
    await Promise.race([exited,new Promise(resolve=>{const timer=setTimeout(()=>{server.kill("SIGKILL");resolve()},3000);timer.unref()})]);
    await rm(data,{recursive:true,force:true});
  }
});
