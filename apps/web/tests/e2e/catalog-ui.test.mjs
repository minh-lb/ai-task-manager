import {test} from "node:test";
import assert from "node:assert/strict";
import {chromium} from "playwright";
import {spawn,execFileSync} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
import {mkdtemp,mkdir,writeFile,rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join,resolve} from "node:path";

test("Real Projects, Repository, General, Provider, Agent and Workflow operations", {timeout:120000}, async()=>{
  const tmp=await mkdtemp(join(tmpdir(),"atm-catalog-e2e-"));
  const fixture=join(tmp,"repository");
  const archiveFixture=join(tmp,"archive-repository");
  for(const root of [fixture,archiveFixture]){
    await mkdir(root);
    execFileSync("git",["-C",root,"init","-b","main"],{stdio:"ignore"});
    await writeFile(join(root,"README.md"),"Operator fixture\n");
    execFileSync("git",["-C",root,"add","README.md"]);
    execFileSync("git",["-C",root,"-c","user.name=ATM Fixture","-c","user.email=fixture@example.test","commit","-m","Fixture"],{stdio:"ignore"});
  }
  const server=spawn(process.env.ATM_E2E_SERVER??resolve("target/debug/atm-server"),["--data-dir",join(tmp,"store"),"--web-dir",resolve("apps/web/out")],{stdio:["ignore","pipe","pipe"]});
  const exit=once(server,"exit");
  let browser;
  try {
    const lines=createInterface({input:server.stdout});
    const url=await Promise.race([
      once(lines,"line").then(([line])=>line),
      exit.then(()=>{throw new Error("server exited before readiness")}),
      new Promise((_,reject)=>{const t=setTimeout(()=>reject(new Error("server readiness timeout")),10000);t.unref()}),
    ]);
    assert.match(url,/^http:\/\/127\.0\.0\.1:\d+\/#token=/);
    browser=await chromium.launch(process.env.ATM_CHROMIUM_PATH?{executablePath:process.env.ATM_CHROMIUM_PATH}:{});
    const page=await browser.newPage();
    const pageErrors=[];
    page.on("pageerror",error=>pageErrors.push(error.message));
    await page.goto(url);
    await page.waitForFunction(async()=> (await fetch("/api/v1/session",{cache:"no-store"})).ok);
    await page.evaluate(async()=>{
      const session=await (await fetch("/api/v1/session")).json();
      const general=await (await fetch("/api/v1/settings")).json();
      const response=await fetch("/api/v1/settings",{method:"PATCH",headers:{"Content-Type":"application/json","X-CSRF-Token":session.csrfToken},body:JSON.stringify({revision:general.revision,settings:{...general.settings,locale:"en"}})});
      if(!response.ok)throw new Error("Could not configure English locale for test");
    });
    await page.reload();
    await page.getByRole("link",{name:"Projects",exact:true}).waitFor();
    const get=path=>page.evaluate(async(path)=>{
      const response=await fetch("/api/v1"+path);if(!response.ok)throw new Error("Unexpected read status "+response.status);
      return response.json();
    },path);

    await page.getByRole("link",{name:"Projects",exact:true}).click();
    await page.getByRole("button",{name:"Add project",exact:true}).click();
    await page.getByLabel("Project name").fill("Catalog E2E");
    await page.getByRole("button",{name:"Create project",exact:true}).click();
    await page.getByRole("heading",{name:"Catalog E2E",exact:true}).waitFor();
    const projectId=new URL(page.url()).searchParams.get("id");
    assert.ok(projectId);
    await page.getByRole("button",{name:"Add repository",exact:true}).click();
    const repo=page.getByRole("group",{name:"Add repository",exact:true});
    await repo.getByLabel("Repository name").fill("backend");
    await repo.getByLabel("Local Git directory").fill(fixture);
    await repo.getByRole("button",{name:"Add check",exact:true}).click();
    await repo.getByRole("button",{name:"Add repository",exact:true}).click();
    await page.getByRole("row").filter({hasText:"backend"}).waitFor();
    let repos=await get("/projects/"+projectId+"/repositories");
    assert.equal(repos.items.length,1);
    assert.equal(repos.items[0].canonicalPath,fixture);
    assert.deepEqual(repos.items[0].checks[0].argv,["npm","test"]);
    const checkId=repos.items[0].checks[0].id;
    await page.getByRole("button",{name:"Edit backend",exact:true}).click();
    const edit=page.getByRole("group",{name:"Edit repository",exact:true});
    await edit.getByLabel("Repository name").fill("backend-edited");
    await edit.getByRole("button",{name:"Save repository",exact:true}).click();
    await page.getByRole("row").filter({hasText:"backend-edited"}).waitFor();
    repos=await get("/projects/"+projectId+"/repositories");
    assert.equal(repos.items[0].checks[0].id,checkId);
    assert.equal(repos.items[0].revision,2);
    await page.getByRole("button",{name:"Add repository",exact:true}).click();
    await repo.getByLabel("Repository name").fill("duplicate");
    await repo.getByLabel("Local Git directory").fill(fixture);
    await repo.getByRole("button",{name:"Add repository",exact:true}).click();
    await repo.getByRole("alert").waitFor();
    assert.equal((await get("/projects/"+projectId+"/repositories")).items.length,1);
    await repo.getByRole("button",{name:"Cancel",exact:true}).click();

    await page.getByRole("button",{name:"Add repository",exact:true}).click();
    await repo.getByLabel("Repository name").fill("archive-link");
    await repo.getByLabel("Local Git directory").fill(archiveFixture);
    await repo.getByRole("button",{name:"Add repository",exact:true}).click();
    await page.getByRole("button",{name:"Archive archive-link",exact:true}).waitFor();
    page.once("dialog",d=>d.accept());
    await page.getByRole("button",{name:"Archive archive-link",exact:true}).click();
    await page.getByRole("button",{name:"Archive archive-link",exact:true}).waitFor({state:"detached"});
    assert.equal(execFileSync("git",["-C",archiveFixture,"rev-parse","--is-inside-work-tree"],{encoding:"utf8"}).trim(),"true");
    await page.reload();
    await page.getByRole("row").filter({hasText:"backend-edited"}).waitFor();
    assert.equal((await get("/projects/"+projectId+"/repositories")).items.length,1);

    await page.getByRole("link",{name:"Settings",exact:true}).click();
    await page.getByLabel("Execution concurrency").fill("4");
    await page.getByRole("combobox",{name:"Theme",exact:true}).selectOption("light");
    await page.getByRole("button",{name:"Save general settings",exact:true}).click();
    await page.getByRole("status").filter({hasText:"Settings saved"}).waitFor();
    assert.equal((await get("/settings")).settings.concurrency,4);
    await page.waitForFunction(()=>document.documentElement.dataset.theme==="light");
    await page.getByRole("combobox",{name:"Language",exact:true}).selectOption("vi");
    await page.getByRole("button",{name:"Save general settings",exact:true}).click();
    await page.getByRole("heading",{name:"Cài đặt",exact:true}).waitFor();
    assert.equal((await get("/settings")).settings.locale,"vi");
    await page.waitForFunction(()=>document.documentElement.lang==="vi");
    await page.getByRole("combobox",{name:"Ngôn ngữ",exact:true}).selectOption("en");
    await page.getByRole("button",{name:"Lưu cài đặt chung",exact:true}).click();
    await page.getByRole("heading",{name:"Settings",exact:true}).waitFor();
    await page.waitForFunction(()=>document.documentElement.lang==="en");

    await page.getByRole("button",{name:"Add provider",exact:true}).click();
    await page.getByLabel("Provider name").fill("Catalog provider");
    await page.getByRole("combobox",{name:"Provider kind",exact:true}).selectOption("openai");
    await page.getByRole("combobox",{name:"Model",exact:true}).selectOption("gpt-4.1");
    await page.getByRole("button",{name:"Create provider",exact:true}).click();
    const providerRow=page.getByRole("row").filter({hasText:"Catalog provider"});
    await providerRow.getByRole("button",{name:"Manage key",exact:true}).click();
    // Local synthetic credential only. Neither the browser nor the test starts inference.
    const fakeKey="atm-e2e-fake-key-not-real";
    await page.getByLabel("New API key").fill(fakeKey);
    await page.getByRole("button",{name:"Save API key",exact:true}).click();
    await providerRow.getByText("Configured",{exact:true}).waitFor();
    let provider=(await get("/settings/providers")).items.find(p=>p.name==="Catalog provider");
    assert.equal(provider.configured,true);
    assert.ok(!JSON.stringify(provider).includes(fakeKey));
    await providerRow.getByRole("button",{name:"Manage key",exact:true}).click();
    assert.equal(await page.getByLabel("New API key").inputValue(),"");
    page.once("dialog",d=>d.accept());
    await page.getByRole("button",{name:"Remove saved key",exact:true}).click();
    await providerRow.getByText("Not configured",{exact:true}).waitFor();
    provider=(await get("/settings/providers")).items.find(p=>p.name==="Catalog provider");
    assert.equal(provider.configured,false);

    await page.getByRole("button",{name:"Agents",exact:true}).click();
    await page.getByRole("button",{name:"Create agent",exact:true}).click();
    const agentForm=page.getByRole("group",{name:"Create agent",exact:true});
    await agentForm.getByRole("combobox",{name:"Start from template",exact:true}).selectOption("Developer");
    await agentForm.getByRole("combobox",{name:"Provider",exact:true}).selectOption(provider.id);
    await agentForm.getByRole("button",{name:"Create agent",exact:true}).click();
    await page.getByRole("button",{name:"Edit Developer",exact:true}).click();
    await page.getByLabel("System prompt").fill("Implement approved scope and verify evidence.");
    await page.getByRole("button",{name:"Save new version",exact:true}).click();
    await page.getByText(/gpt-4\.1 · v2/).waitFor();
    const agent=(await get("/agents")).items.find(a=>a.name==="Developer");
    assert.equal(agent.latestVersion.version,2);
    assert.equal(agent.latestVersion.config.systemPrompt,"Implement approved scope and verify evidence.");

    await page.getByRole("button",{name:"Workflows",exact:true}).click();
    await page.getByRole("button",{name:"Create workflow",exact:true}).click();
    const flowForm=page.getByRole("group",{name:"Create workflow",exact:true});
    await flowForm.getByLabel("Workflow name").fill("Verified catalog flow");
    await flowForm.getByRole("button",{name:"Add agent step",exact:true}).click();
    const first=flowForm.getByRole("group",{name:/Step 1 · Agent/});
    await first.getByRole("combobox",{name:"Agent version",exact:true}).selectOption(agent.latestVersion.id);
    await flowForm.getByRole("button",{name:"Add check step",exact:true}).click();
    const second=flowForm.getByRole("group",{name:/Step 2 · Check/});
    await second.getByRole("checkbox",{name:/Catalog E2E \/ backend-edited/}).check();
    // A cycle must be rejected without a mutation.
    const cycle=first.getByRole("checkbox",{name:/Check 1 \(check-1\)/});
    await cycle.check();
    await flowForm.getByRole("button",{name:"Create workflow",exact:true}).click();
    await flowForm.getByRole("alert").waitFor();
    assert.match(await flowForm.getByRole("alert").textContent(),/cycle/);
    assert.equal((await get("/workflows")).items.length,0);
    await cycle.uncheck();
    await flowForm.getByRole("button",{name:"Create workflow",exact:true}).click();
    await page.getByRole("heading",{name:"Verified catalog flow",exact:true}).waitFor();
    const workflow=(await get("/workflows")).items[0];
    assert.equal(workflow.latestVersion.config.steps.length,3);
    assert.equal(workflow.latestVersion.config.steps[0].agentVersionId,agent.latestVersion.id);
    assert.deepEqual(workflow.latestVersion.config.steps[1].checkIds,[checkId]);
    assert.equal(workflow.latestVersion.config.steps[2].kind,"verify_goal");
    assert.equal(workflow.latestVersion.config.steps[2].required,true);
    assert.deepEqual(pageErrors,[]);
    await mkdir("artifacts",{recursive:true});
    await page.screenshot({path:"artifacts/m7-catalog-workflow.png"});
  }finally{
    await browser?.close();
    server.kill("SIGINT");
    await Promise.race([exit,new Promise(resolve=>{const timer=setTimeout(()=>{server.kill("SIGKILL");resolve()},3000);timer.unref()})]);
    await rm(tmp,{recursive:true,force:true});
  }
});
