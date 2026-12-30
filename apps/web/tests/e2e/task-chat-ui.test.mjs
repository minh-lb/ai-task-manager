import { test } from "node:test";
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { spawn, execFileSync } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { mkdtemp, mkdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

// Real server, Git repositories and SQLite. Explicit fake-Goal fixture does not
// invoke any provider; test asserts fixture cannot be approved, then creates a
// distinct operator-reviewed version. Chat runtime is intentionally unavailable.
test("task wizard, real persisted Goal revisions, gated approval and read-only chat failure", {timeout:95000}, async()=>{
  const data=await mkdtemp(join(tmpdir(),"atm-task-chat-e2e-"));
  const server=spawn(resolve("target/debug/atm-server"),["--data-dir",join(data,"store"),"--web-dir",resolve("apps/web/out"),"--dev-fake-goals"],{stdio:["ignore","pipe","pipe"]});
  const exited=once(server,"exit");
  let browser;
  try {
    const lines=createInterface({input:server.stdout});
    const url=await Promise.race([once(lines,"line").then(([line])=>line),exited.then(()=>{throw Error("server exited")}),new Promise((_,reject)=>{const timer=setTimeout(()=>reject(Error("server startup timeout")),10000);timer.unref();})]);
    browser=await chromium.launch(process.env.ATM_CHROMIUM_PATH?{executablePath:process.env.ATM_CHROMIUM_PATH}:{});
    const page=await browser.newPage();
    const errors=[];
    page.on("pageerror",err=>errors.push(err.message));
    await page.goto(url);
    await page.getByText(/Local session ready|Phiên cục bộ sẵn sàng/).waitFor();
    const request=async(method,path,body)=>{
      const result=await page.evaluate(async({method,path,body})=>{
        const s=await fetch("/api/v1/session").then(r=>r.json());
        const response=await fetch("/api/v1"+path,{method,headers:{"X-CSRF-Token":s.csrfToken,"Idempotency-Key":crypto.randomUUID(),"Content-Type":"application/json"},body:body===undefined?undefined:JSON.stringify(body)});
        return {status:response.status,data:await response.json().catch(()=>null)};
      },{method,path,body});
      assert.ok(result.status<300,method+" "+path+" "+JSON.stringify(result));return result.data;
    };
    const prefs=await request("GET","/settings");
    await request("PATCH","/settings",{revision:prefs.revision,settings:{...prefs.settings,locale:"en"}});
    const project=await request("POST","/projects",{name:"UI fixture"});
    const other=await request("POST","/projects",{name:"Unrelated"});
    const repoNames=["frontend","backend","unrelated"];
    const repos=[];
    for(const name of repoNames){
      const path=join(data,name);await mkdir(path);
      execFileSync("git",["-C",path,"init","-b","main"]);execFileSync("git",["-C",path,"-c","user.email=fixture@example.invalid","-c","user.name=Fixture","commit","--allow-empty","-m","fixture"]);
      repos.push(await request("POST","/projects/"+(name==="unrelated"?other.id:project.id)+"/repositories",{name,path,defaultBranch:"main",checks:[]}));
    }
    const provider=await request("POST","/settings/providers",{name:"Fixture",kind:"openai",endpoint:"https://api.openai.com/v1",model:"gpt-5.2"});
    await request("POST","/settings/providers/"+provider.id+"/credential",{revision:provider.revision,credential:"synthetic-only-fixture"});
    const agent=await request("POST","/agents",{name:"Developer fixture",providerId:provider.id,model:"gpt-5.2",systemPrompt:"Implement only the approved Goal.",skillVersionIds:[],toolPolicyId:"00000000-0000-4000-8000-000000000011",timeoutSeconds:600});
    await page.goto(new URL("/tasks/?projectId="+project.id+"&new=1",url).href);
    await page.getByText("Local session ready",{exact:true}).waitFor();
    await page.getByRole("heading",{name:"Create task",exact:true}).waitFor();
    await page.getByRole("textbox",{name:"Task title",exact:true}).fill("Browser fixture task");
    await page.getByLabel(/^frontend/).check();await page.getByLabel(/^backend/).check();
    assert.equal(await page.getByLabel(/^unrelated/).count(),0);
    await page.getByRole("combobox",{name:"Execution mode",exact:true}).selectOption("single_agent");await page.getByRole("combobox",{name:"Agent version",exact:true}).selectOption(agent.latestVersion.id);
    await page.getByRole("textbox",{name:"Instructions",exact:true}).fill("Verify the fixture repositories without executing anything.");
    await page.getByRole("button",{name:"Create task and generate Goal"}).click();
    await page.getByRole("heading",{name:/Goal v1/}).waitFor();
    assert.equal(await page.getByRole("button",{name:"Approve Goal & queue"}).count(),0);
    assert.equal(await page.getByRole("button",{name:"Run task",exact:true}).count(),0);
    const task=(await request("GET","/tasks")).items.find(t=>t.title==="Browser fixture task");
    assert.deepEqual([...task.repositoryIds].sort(),repos.slice(0,2).map(r=>r.id).sort());
    assert.equal(task.status,"AWAITING_APPROVAL");
    await page.getByRole("button",{name:"Request AI revision"}).click();
    await page.getByRole("textbox",{name:"Revision instructions",exact:true}).fill("Clarify fixture.");
    await page.getByRole("button",{name:"Generate revision",exact:true}).click();
    await page.getByRole("heading",{name:/Goal v2/}).waitFor();
    await page.getByRole("button",{name:"Edit Goal",exact:true}).click();
    await page.getByRole("textbox",{name:"Objective",exact:true}).fill("Unsaved operator draft.");
    const current=await request("GET","/tasks/"+task.id);
    const base=await request("GET","/tasks/"+task.id+"/goals/2");
    await request("POST","/tasks/"+task.id+"/goals/revise",{revision:current.revision,baseVersion:base.version,goal:{...base.envelope.goal,objective:"Changed by another operator view."}});
    await page.getByText("Task changed while editing. This form is stale; close and reopen it before submitting.",{exact:false}).waitFor();
    assert.equal(await page.getByRole("button",{name:"Save new Goal version"}).isDisabled(),true);
    assert.equal(await page.getByRole("textbox",{name:"Objective",exact:true}).inputValue(),"Unsaved operator draft.");
    await page.getByRole("button",{name:"Close form",exact:true}).click();
    await page.getByRole("heading",{name:/Goal v3/}).waitFor();
    await page.getByRole("button",{name:"Edit Goal",exact:true}).click();
    await page.getByRole("textbox",{name:"Objective",exact:true}).fill("Operator-reviewed fixture.");
    await page.getByRole("textbox",{name:"Constraints (one per line)",exact:true}).fill("Retain all existing source.");
    await page.getByRole("button",{name:"Save new Goal version"}).click();
    await page.getByRole("heading",{name:/Goal v4/}).waitFor();
    await page.getByRole("button",{name:"Approve Goal & queue"}).click();
    await page.getByRole("button",{name:"Run task",exact:true}).waitFor();
    const queued=await request("GET","/tasks/"+task.id);
    assert.equal(queued.status,"QUEUED");assert.equal(queued.effectiveGoal.version,4);assert.equal(queued.effectiveGoal.approved,true);
    await mkdir("artifacts",{recursive:true});
    await page.screenshot({path:"artifacts/m7-task-goal.png"});
    await page.reload();
    await page.getByRole("button",{name:"Browser fixture task"}).click();
    await page.getByRole("heading",{name:/Goal v4/}).waitFor();
    await page.getByRole("link",{name:"Chat",exact:true}).click();
    await page.getByRole("button",{name:"New session",exact:true}).click();
    await page.getByRole("combobox",{name:"Project",exact:true}).selectOption(project.id);
    await page.getByLabel(/^frontend/).check();
    await page.getByRole("combobox",{name:"Agent version",exact:true}).selectOption(agent.latestVersion.id);
    await page.getByRole("button",{name:"Create read-only session"}).click();
    await page.getByRole("heading",{name:/Read-only chat/}).waitFor();
    await page.getByRole("textbox",{name:"Message",exact:true}).fill("Read only fixture files");
    await page.getByRole("button",{name:"Send",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"Goal runtime is not enabled"}).waitFor();
    assert.equal(await page.getByRole("textbox",{name:"Message",exact:true}).inputValue(),"Read only fixture files");
    const sessions=await request("GET","/chat/sessions");
    assert.equal(sessions.items.length,1);assert.deepEqual(sessions.items[0].repositoryIds,[repos[0].id]);
    assert.deepEqual((await request("GET","/chat/sessions/"+sessions.items[0].id+"/messages")).items,[]);
    assert.equal((await request("GET","/tasks/"+task.id)).status,"QUEUED");
    await page.screenshot({path:"artifacts/m7-chat.png"});
    assert.deepEqual(errors,[]);
  }finally{
    await browser?.close();server.kill("SIGINT");
    await Promise.race([exited,new Promise(r=>{const timer=setTimeout(()=>{server.kill("SIGKILL");r();},3000);timer.unref();})]);
    await rm(data,{recursive:true,force:true});
  }
});
