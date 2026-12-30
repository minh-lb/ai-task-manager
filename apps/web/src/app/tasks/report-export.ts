import type { S } from "./model";

type Summary = S["ExecutionSummary"];
type ExecutionIdentity = Pick<S["ExecutionView"],"id"|"taskId"|"goalId"|"goalHash"|"goalVersion"|"runNumber"|"revision"|"status">;
export type ReportFormat = "md"|"json";

/** Bind the report to the selected authoritative snapshot, not a stale response. */
export function reportMatchesSelection(summary:Summary,selected:ExecutionIdentity){
  const e=summary.execution;
  return e.id===selected.id&&e.taskId===selected.taskId&&e.goalId===selected.goalId
    &&e.goalHash===selected.goalHash&&e.goalVersion===selected.goalVersion
    &&e.runNumber===selected.runNumber&&e.revision===selected.revision&&e.status===selected.status;
}

// The authenticated summary DTO contains no credential fields, logs, or provider
// responses. Free-text Goal fields can still include user-pasted credential text.
// Mask common credential patterns in this local copy; never read stored secrets.
function redactText(value:string){
  return value
    .replace(/-----BEGIN [^-\r\n]*PRIVATE KEY-----[\s\S]*?-----END [^-\r\n]*PRIVATE KEY-----/gi,"[REDACTED]")
    .replace(/\bBearer\s+[A-Za-z0-9._~+\/=-]+/gi,"Bearer [REDACTED]")
    .replace(/\b(api[-_ ]?key|credential|secret|token|password|authorization)\b\s*[:=]\s*(?:"[^"\r\n]*"|'[^'\r\n]*'|[^\s,;\r\n]+)/gi,"$1: [REDACTED]")
    .replace(/\b(?:sk|rk)-[A-Za-z0-9_-]{8,}\b|\bgh[pousr]_[A-Za-z0-9_]{8,}\b|\bgithub_pat_[A-Za-z0-9_]{8,}\b/g,"[REDACTED]");
}

/** Explicit allowlist: no object spreads from the server, no absolute workspace
 * paths, artifacts bytes, raw logs, provider settings or system prompts. */
export function buildExecutionReport(summary:Summary){
  const e=summary.execution;
  return {
    schemaVersion:1,
    notice:"Reported execution snapshot and evidence metadata only. It does not prove completion or absence of defects. The Goal hash identifies the original server material, not this export copy. Common credential patterns in free-text fields are masked; review before sharing.",
    execution:{
      id:e.id,taskId:e.taskId,goalId:e.goalId,goalVersion:e.goalVersion,goalHash:e.goalHash,runNumber:e.runNumber,
      revision:e.revision,status:e.status,progressPercent:e.progressPercent,stoppedConfirmed:e.stoppedConfirmed,
      repositoryLocksRetained:e.repositoryLocksRetained,createdAt:e.createdAt,updatedAt:e.updatedAt,
      finishedAt:e.finishedAt??null,candidateDigest:e.candidateDigest??null,workspaceDigest:e.workspaceDigest??null,
      failureReason:e.failureReason?redactText(e.failureReason):null,
    },
    goal:{
      objective:redactText(summary.goal.objective),
      scope:summary.goal.scope.map(scope=>({repositoryId:scope.repositoryId,allowedPrefixes:scope.allowedPrefixes.map(redactText)})),
      acceptanceCriteria:summary.goal.acceptanceCriteria.map(c=>({
        id:c.id,description:redactText(c.description),expected:redactText(c.expected),method:c.method,
        required:c.required,checkIds:c.checkIds??[],
      })),
      constraints:summary.goal.constraints.map(redactText),assumptions:summary.goal.assumptions.map(redactText),
      questions:summary.goal.questions.map(redactText),
    },
    repositories:summary.repositories.map(r=>({
      repositoryId:r.repositoryId,sourceBranch:redactText(r.sourceBranch),workingBranch:redactText(r.workingBranch),
      baseCommit:r.baseCommit,resultCommit:r.resultCommit??null,diffDigest:r.diffDigest??null,
      provisioningStatus:r.provisioningStatus,
    })),
    steps:summary.steps.map(s=>({
      id:s.id,stepId:s.stepId,kind:s.kind,attempt:s.attempt,fixRound:s.fixRound,status:s.status,
      agentVersionId:s.agentVersionId??null,required:s.required,stoppedConfirmed:s.stoppedConfirmed,
      exitCode:s.exitCode??null,failureReason:s.failureReason?redactText(s.failureReason):null,
      startedAt:s.startedAt??null,finishedAt:s.finishedAt??null,retryNotBefore:s.retryNotBefore??null,
    })),
    mandatoryChecks:summary.mandatoryChecks.map(c=>({
      checkId:c.checkId,repositoryId:c.repositoryId,expectedExitCode:c.expectedExitCode,evidenceIds:c.evidenceIds,
      latestJob:c.latestJob?{
        id:c.latestJob.id,stepRunId:c.latestJob.stepRunId,status:c.latestJob.status,
        stoppedConfirmed:c.latestJob.stoppedConfirmed,exitCode:c.latestJob.exitCode??null,
        errorCode:c.latestJob.errorCode?redactText(c.latestJob.errorCode):null,truncated:c.latestJob.truncated,
        stdoutHash:c.latestJob.stdoutHash??null,stderrHash:c.latestJob.stderrHash??null,
        createdAt:c.latestJob.createdAt,finishedAt:c.latestJob.finishedAt??null,
      }:null,
    })),
    evidence:summary.evidence.map(item=>({
      id:item.id,executionId:item.executionId,goalId:item.goalId,goalHash:item.goalHash,
      workspaceDigest:item.workspaceDigest,stepRunId:item.stepRunId,artifactId:item.artifactId,
      sha256:item.sha256,byteSize:item.byteSize,type:item.type,result:item.result,source:item.source,
      mediaType:item.mediaType,criterionIds:item.criterionIds,createdAt:item.createdAt,
    })),
    risks:summary.risks.map(redactText),
  };
}
export type ExecutionReport = ReturnType<typeof buildExecutionReport>;

/** Single-line Markdown literal text: HTML/entities, control characters,
 * formatting/link punctuation, and bare autolink markers cannot be interpreted
 * as executable HTML or an injected heading/link. JSON preserves multiline text. */
export function markdownText(value:string|number|boolean|null){
  const plaintext=(value===null?"Not recorded":String(value))
    .replace(/\r\n|[\r\n]/g," ⏎ ")
    .replace(/[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g,c=>"\\u"+c.charCodeAt(0).toString(16).padStart(4,"0"));
  return plaintext
    .replace(/[&<>:@]/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;",":":"&#58;","@":"&#64;"}[c]!))
    .replace(/[\\`*_{}()[\]!|~]/g,c=>"\\"+c)
    .replace(/www\./gi,"www&#46;");
}
function fields(record:Record<string,string|number|boolean|null|string[]>){
  return Object.entries(record).map(([key,value])=>"- "+key+": "+(Array.isArray(value)?value.map(markdownText).join(", ")||"None":markdownText(value))).join("\n")+"\n";
}
const list=(values:string[])=>values.length?values.map(value=>"- "+markdownText(value)).join("\n")+"\n":"- None\n";
export function formatExecutionReport(report:ExecutionReport,format:ReportFormat){
  if(format==="json")return JSON.stringify(report,null,2)+"\n";
  let text="# Task execution report\n\n"+report.notice+"\n\n## Execution\n"+fields(report.execution);
  text+="\n## Goal\n"+fields({objective:report.goal.objective})+"\n### Scope\n";
  for(const scope of report.goal.scope)text+=fields(scope)+"\n";
  text+="\n### Acceptance criteria\n";
  for(const criterion of report.goal.acceptanceCriteria)text+=fields(criterion)+"\n";
  text+="\n### Constraints\n"+list(report.goal.constraints)+"\n### Assumptions\n"+list(report.goal.assumptions)+"\n### Questions\n"+list(report.goal.questions);
  text+="\n## Repository metadata\n";
  for(const repo of report.repositories)text+=fields(repo)+"\n";
  text+="\n## Step attempts\n";
  for(const step of report.steps)text+=fields(step)+"\n";
  text+="\n## Mandatory checks\n";
  for(const check of report.mandatoryChecks){
    const {latestJob,...metadata}=check;
    text+=fields(metadata)+"\nLatest job:\n"+(latestJob?fields(latestJob):"- Not recorded\n")+"\n";
  }
  text+="\n## Evidence metadata\n";
  for(const evidence of report.evidence)text+=fields(evidence)+"\n";
  text+="\n## Diagnostic risks\n"+list(report.risks);
  return text;
}
export function executionReportFilename(execution:Pick<ExecutionIdentity,"id"|"runNumber">,format:ReportFormat){
  if(!/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i.test(execution.id)
    ||!Number.isSafeInteger(execution.runNumber)||execution.runNumber<1||!["md","json"].includes(format))throw new Error("Invalid execution identity.");
  return "execution-"+execution.id+"-run-"+execution.runNumber+"."+format;
}
