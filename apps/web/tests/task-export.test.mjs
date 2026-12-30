import test from "node:test";
import assert from "node:assert/strict";
import { buildExecutionReport,formatExecutionReport,executionReportFilename,reportMatchesSelection,markdownText } from "../src/app/tasks/report-export.ts";

const hash="a".repeat(64);
const summary={
  execution:{id:"11111111-2222-4333-8444-555555555555",taskId:"task-1",goalId:"goal-1",goalVersion:2,goalHash:hash,runNumber:3,revision:7,status:"FAILED",stoppedConfirmed:true,repositoryLocksRetained:false,progressPercent:50,createdAt:"2026-01-01T00:00:00Z",updatedAt:"2026-01-01T00:01:00Z",finishedAt:"2026-01-01T00:01:00Z",candidateDigest:null,workspaceDigest:hash,failureReason:"CANDIDATE_NOT_VERIFIED",providerCredential:"secret-must-never-export"},
  goal:{objective:"Implement feature. API key: sk-secret-123456789",scope:[{repositoryId:"repo-1",allowedPrefixes:["src/"],hostPath:"/private/home"}],acceptanceCriteria:[{id:"AC-1",description:"Evidence for feature",expected:"Works",method:"command",required:true,checkIds:["check-1"],rawProviderResponse:"provider-output-raw"}],constraints:["No external writes"],assumptions:[],questions:["Review requirement"],extraPrompt:"provider-output-raw"},
  repositories:[{repositoryId:"repo-1",sourceBranch:"main",baseCommit:"b".repeat(40),workingBranch:"atm/run",workspacePath:"/private/workspaces/path",provisioningStatus:"CREATED",resultCommit:null,diffDigest:hash}],
  steps:[{id:"step-run",stepId:"check-step",kind:"verify_goal",attempt:2,fixRound:1,status:"FAILED",agentVersionId:null,exitCode:1,required:true,stoppedConfirmed:true,rawStdout:"secret-must-never-export"}],
  mandatoryChecks:[{checkId:"check-1",repositoryId:"repo-1",expectedExitCode:0,evidenceIds:["evidence-1"],latestJob:{id:"sandbox-1",stepRunId:"step-run",status:"FAILED",stoppedConfirmed:true,exitCode:1,errorCode:"CHECK_FAILED",truncated:false,stdoutHash:hash,stderrHash:hash,createdAt:"2026-01-01T00:00:00Z",rawStdout:"provider-output-raw"}}],
  evidence:[{id:"evidence-1",executionId:"11111111-2222-4333-8444-555555555555",goalId:"goal-1",goalHash:hash,workspaceDigest:hash,stepRunId:"step-run",artifactId:"artifact-1",sha256:hash,byteSize:73,type:"command",result:"fail",source:"trusted_verifier",mediaType:"application/json",criterionIds:["AC-1"],createdAt:"2026-01-01T00:01:00Z",artifactContent:"secret-must-never-export"}],
  risks:["CANDIDATE_NOT_VERIFIED"],rawPrompt:"provider-output-raw"
};

test("report allowlists exact authenticated execution, goal, repo, check and evidence metadata",()=>{
  assert.equal(reportMatchesSelection(summary,summary.execution),true);
  assert.equal(reportMatchesSelection(summary,{...summary.execution,id:"other"}),false);
  assert.equal(reportMatchesSelection(summary,{...summary.execution,revision:8}),false);
  assert.equal(reportMatchesSelection(summary,{...summary.execution,goalHash:"other"}),false);
  assert.equal(reportMatchesSelection(summary,{...summary.execution,runNumber:4}),false);
  const report=buildExecutionReport(summary);
  assert.equal(report.execution.taskId,"task-1");
  assert.equal(report.execution.goalHash,hash);
  assert.equal(report.execution.runNumber,3);
  assert.equal(report.execution.status,"FAILED");
  assert.deepEqual(report.goal.acceptanceCriteria[0].checkIds,["check-1"]);
  assert.equal(report.evidence[0].artifactId,"artifact-1");
  assert.equal(report.evidence[0].sha256,hash);
  assert.equal(report.mandatoryChecks[0].latestJob.exitCode,1);
  assert.deepEqual(report.risks,["CANDIDATE_NOT_VERIFIED"]);
  const serialized=formatExecutionReport(report,"json");
  assert.deepEqual(JSON.parse(serialized),report);
  for(const hidden of ["secret-must-never-export","provider-output-raw","/private/workspaces/path","/private/home","sk-secret-123456789"])assert.ok(!serialized.includes(hidden),hidden);
  assert.ok(serialized.includes("[REDACTED]"));
  assert.match(report.notice,/does not prove/i);
});

test("markdown safely encodes hostile user text and preserves recorded IDs without HTML or links",()=>{
  const hostile='\n# forged completion\n<img src=x onerror=alert(1)> [evil](javascript:alert(1)) `code` \u202E www.example.test&';
  const copy=structuredClone(summary);copy.goal.objective=hostile;copy.risks=[hostile];
  const report=buildExecutionReport(copy), markdown=formatExecutionReport(report,"md");
  assert.ok(markdown.startsWith("# Task execution report"));
  assert.ok(markdown.includes("FAILED"));assert.ok(markdown.includes("evidence-1"));assert.ok(markdown.includes(hash));
  assert.ok(!markdown.includes("<img"));assert.ok(!markdown.includes("\n# forged completion"));
  assert.ok(!markdown.includes("](javascript:"));assert.ok(!markdown.includes("\u202E"));
  assert.ok(!markdownText(hostile).includes("\n"));
  assert.match(markdown,/does not prove/i);
});
test("download filename is generated from validated run identity, never a path",()=>{
  assert.equal(executionReportFilename(summary.execution,"json"),"execution-11111111-2222-4333-8444-555555555555-run-3.json");
  assert.match(executionReportFilename(summary.execution,"md"),/\.md$/);
  assert.throws(()=>executionReportFilename({...summary.execution,id:"../../.ssh/id_rsa"},"md"));
  assert.throws(()=>executionReportFilename({...summary.execution,runNumber:-1},"json"));
});
