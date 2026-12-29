# Technical Design Document — AI Task Manager

**Version:** 0.2 · **Status:** implementation baseline for review
**Requirements:** [SRS 0.3](SRS.md) · **Delivery:** [Implementation Plan](IMPLEMENTATION_PLAN.md) · **UI reference:** [POC](../poc/README.md)

This document specifies the production design. [Execution and integration contract](contracts/EXECUTION_CONTRACT.md) defines the detailed state, approval, API, verification and security rules; read it together with this document. It does not claim implementation or real Pi validation. Decisions labeled **Design default** fill gaps in the SRS and are subject to review.

## 1. Architecture

One local modular monolith. Browser UI talks only to Rust; Pi is a subprocess. SQLite is authoritative; no Redis, network-facing server or external login. A Task is one business aggregate, not one independent Task per workflow step.

| Component | Technology / responsibility |
|---|---|
| UI | Next.js App Router, TypeScript, Tailwind CSS, TanStack Query; static export; dark/light; vi/en (design default vi). |
| Backend | Rust stable, Axum, Tokio, serde, thiserror, tracing; API + scheduler in one binary. |
| Persistence | SQLite + SQLx, WAL, migrations; DB-backed queue. |
| Agent runtime | Pi CLI on Node.js, subprocess RPC JSONL; adapter maps upstream events to internal types. |
| Realtime | REST for queries and commands, WebSocket for persisted events. |
| Workspace | Git CLI/worktree, separate tool sandbox (worktree is not security isolation). |
| Packaging | npm launcher + native binaries + static UI assets; Pi/Node/Git/sandbox prerequisites. |
| Tests | Rust unit/integration/fake Pi, Playwright E2E, real provider smoke opt-in. |

Pin Rust toolchain, Cargo.lock, npm lockfile and exact Pi/Node/Git/sandbox runtime compatibility in a tested manifest. Choose versions in M0, not unverified latest versions. Rust reduces orchestration overhead, not LLM inference latency.

```mermaid
flowchart LR
  B[Browser / Next UI] <-->|REST / WS| R[Axum server]
  R --> A[Application services]
  A --> D[(SQLite)]
  A --> Q[Tokio scheduler]
  Q --> W[Workflow engine]
  W --> V[Verification engine]
  W --> P[Pi adapter]
  P <-->|stdin stdout JSONL| PI[Pi process]
  PI --> MP[Approved model provider]
  PI --> TB[Trusted tool broker]
  TB --> SB[Sandboxed tools]
  W --> G[Git workspace service]
  V --> SB
  Q --> D
```

Browser operator/control plane is trusted; model output, repository content and sandboxed tool jobs are untrusted. Rust alone controls approval, queue and completion. Model never receives operator authority.

## 2. Source structure and module boundaries

```text
ai-task-manager/
  Cargo.toml                   # Rust workspace
  rust-toolchain.toml
  crates/
    domain/                    # IDs, aggregates, invariants, transitions
    application/               # use cases, ports, policies, workflow/verification
    infrastructure/            # SQLx, Pi RPC, Git, sandbox, secrets
    server/                    # Axum, DTOs, middleware, WS, binary
  migrations/                  # SQLx; start from docs/contracts/schema.sql
  apps/web/
    src/app/                   # /tasks, /projects, /chat, /settings
    src/features/              # task, goal, project, agent, workflow, chat
    src/components/            # shared primitives/app shell
    src/lib/                   # API client, DTOs, reconnect, i18n
    tests/e2e/                 # one scenario per file
  packages/cli/                # npm launcher, platform binary resolver
  packages/pi-bridge/          # trusted extension + tool broker client
  tests/fixtures/              # synthetic repos, fake Pi JSONL
  docs/
    SRS.md
    TDD.md
    IMPLEMENTATION_PLAN.md
    contracts/schema.sql
    contracts/EXECUTION_CONTRACT.md
  poc/                         # prototype, NOT production code
```

Application depends on domain and trait ports; infrastructure implements ports; server composes modules. Domain has no Axum/SQLx/Pi dependency. Transaction/lifecycle rules are application services, not HTTP handlers. Typed DTOs generate OpenAPI 3.1 and TypeScript API types. Production does not use POC localStorage for business state.

## 3. Data model and durability

Executable baseline: [schema.sql](contracts/schema.sql); run [check_schema.py](contracts/check_schema.py) with Python 3 to exercise SQL constraints. Use as first SQLx migration (PR must review changes). Database checks reinforce, not replace, domain policy.

| Aggregate | Responsibility |
|---|---|
| Project/Repository | Stable IDs, canonical root/common Git dir identity, default branch, archive; lock physical repo identity across Projects. |
| Task/GoalVersion/Approval | Selected project/repos, intent, execution mode/version, optimistic revision, append-only Goal versions/explicit approval. |
| AgentVersion/WorkflowVersion | Immutable config referencing provider, versioned tool policy and trusted skill versions, with stable parent ID; archive prevents new references but retains history. |
| Execution/RepoSnapshot/StepRun/Evidence | Goal/workflow/agent snapshot, run/attempt, checkpoint, workspace digest, evidence; at most one active execution per Task. |
| Queue/RepoLock | Durable eligibility, physical-repo lease, dispatch claim token and capacity. |
| AuditEvent/Event | Append-only audit and persistent cursor stream, correlation IDs. |
| ChatSession/Message | Separate read-only context; no Task approval or modification. |

IDs: UUID strings generated by server. Datetimes UTC RFC3339. Goal/version hashes SHA-256 over RFC 8785 canonical JSON for the versioned material envelope (see execution contract). Git object ID stored as returned (no assumed SHA-1 length). Goal scope includes repo IDs and allowed relative prefixes, whole repo explicit. Empty scope invalid. Every criterion has stable ID within version, expected outcome, method and required flag. Store exact check configuration and Agent/Workflow selection inside approved material.

SQLite one server per data directory via OS file lock. foreign_keys ON per connection, WAL, busy timeout, synchronous FULL (design default). Use bound parameters and optimistic revision checks; do not hold transaction during Pi, Git, sandbox or network calls.

- Approval: BEGIN IMMEDIATE; validate current draft/version/hash/revision; insert unique approval, set effective Goal, enqueue, insert audit/event; commit. Duplicate idempotency key with same payload returns stored result; different payload -> 409.
- Claim: BEGIN IMMEDIATE; check capacity and approved current snapshot; select eligible queue priority then FIFO; insert all physical repo locks and PREPARING execution, consume queue, update Task, append audit/event; commit before provisioning.
- Each step state update + evidence reference + event committed atomically. Completion + final summary + lock release only after runner exit. No UI/API status overwrite.
- Filesystem operations use saga: persist provisioning intent/result per repo, compensate owned artifacts only. Evidence artifacts write temp/fsync/rename, hash, then DB reference; orphan cleanup separate.
- DB snapshot + referenced artifacts backup; restore tested. Do not copy live sqlite file ignoring WAL. Restricted owner-only data dir; never export secrets. Audit events are not model-writable. Referenced evidence is retained.

## 4. State machine and commands

Task: DRAFT, GENERATING_GOAL, AWAITING_APPROVAL, QUEUED, RUNNING, VERIFYING, FIXING, AWAITING_ACCEPTANCE, BLOCKED, STOPPING, STOPPED, INTERRUPTED, COMPLETED, FAILED. Execution: PREPARING, RUNNING, VERIFYING, FIXING, AWAITING_ACCEPTANCE, BLOCKED, STOPPING, STOPPED, INTERRUPTED, COMPLETED, FAILED. STOPPING is technical refinement of SRS; full command guards in Execution contract. Step: PENDING, RUNNING, PASSED, FAILED, BLOCKED, CANCELLED, SKIPPED (optional only).

| Command | Guard and transition |
|---|---|
| Generate/revise | DRAFT/AWAITING_APPROVAL, read-only; GENERATING_GOAL then append valid draft and AWAITING_APPROVAL; failure returns previous reviewable draft or DRAFT. |
| Edit | AWAITING_APPROVAL + expected revision -> append new version; previous immutable. |
| Approve | AWAITING_APPROVAL + current version/hash + operator auth -> QUEUED atomically. |
| Run | QUEUED + current approval -> enable dispatch; idempotent. |
| Claim | QUEUED + enabled + approval + capacity + all locks -> PREPARING execution/Task RUNNING. |
| Verify | RUNNING/FIXING and predecessor steps passed -> VERIFYING. |
| Failed check | Retry within policy / FIXING / BLOCKED / FAILED, typed reason. |
| Complete | VERIFYING/AWAITING_ACCEPTANCE + full non-circular evidence gate -> COMPLETED. |
| Stop | Generating: cancel job, restore draft; queued: remove queue; active/idle execution: STOPPING then STOPPED after confirmed exit. |
| Interrupt | Runner loss or uncertain restart -> INTERRUPTED, retain locks until reconciliation. |
| Retry | STOPPED/FAILED/resolved BLOCKED; INTERRUPTED only after reconciliation retires old execution. Valid current approval, no prior live writer -> QUEUED; new execution from approved base. |
| Scope revision | Safely stop active run; invalidate eligibility, append draft, require approval again. |
| Accept/reject | AWAITING_ACCEPTANCE + exact Goal/evidence digest/run; accepted still subject to final gate; rejected -> FIXING/BLOCKED. |

No arbitrary PATCH status; application transitions enforce all guards. COMPLETED terminal; new business change creates new Task. Persist audit for transitions and failed authorization. Old evidence and Goal versions are never overwritten. Pending approval can never obtain writer credentials.

## 5. REST contract

Base /api/v1, UTF-8 JSON, same-origin operator session. POST creation 201, async jobs 202 with job ID, queries 200, archive 204. Lists accept cursor/limit (50 default, max 100), stable sort updatedAt desc/id, optional filters; return {items,nextCursor}. Mutations use expected revision; create/run/approval/retry idempotency key; conflicting replay -> 409. Error:
```json
{"error":{"code":"GOAL_STALE","message":"Review current goal version","details":{"currentVersion":2},"requestId":"request-id"}}
```
400 malformed JSON; 401 no session; 403 policy/CSRF; 404 unknown resource; 409 stale/invalid transition/lock; 422 domain validation; 429 limit; 503 runtime unavailable. Only registered repository and owned workspace paths are returned to the authenticated operator; no arbitrary path access or secret returned. These paths are normative operation contracts; generate and test OpenAPI from DTOs in M1 (not a pre-existing API).

| Method and route | Input / output |
|---|---|
| GET /health | minimal build/readiness. |
| GET/POST /projects | filters; {name} -> Project. |
| GET/PATCH /projects/{id}; POST /projects/{id}/archive | {name,revision}; archive preserves references. |
| GET/POST /projects/{id}/repositories | {name,path,defaultBranch,checks[]} -> Repository; validate canonical Git root. |
| PATCH /repositories/{id}; POST /repositories/{id}/archive | config/revision; deny active lock, no physical deletion. |
| GET/POST /tasks | filters projectId,status,q; TaskCreate -> Task. |
| GET /tasks/{id} | aggregate, effective approval, goal and execution summaries. |
| POST /tasks/{id}/goal/generate | {revision} -> generation job, read-only. |
| GET /jobs/{id} | generation/revision/chat job status and safe error. |
| GET /tasks/{id}/goals; GET /tasks/{id}/goals/{version} | versions / full Goal. |
| POST /tasks/{id}/goals/revise | {revision,baseVersion,feedback} or {revision,baseVersion,goal}; append draft. |
| POST /tasks/{id}/goals/approve | {revision,version,hash}; operator only -> queued Task. |
| POST /tasks/{id}/scope-revision | {revision,repositoryIds,instructions,execution,feedback}; stop safely before new draft. |
| POST /tasks/{id}/run, /stop, /retry | {revision,reason?}; guarded actions. |
| GET /tasks/{id}/executions; GET /executions/{id} | history / snapshots/status. |
| GET /executions/{id}/steps; GET /steps/{id}/evidence | ordered attempts / linked evidence. |
| GET /executions/{id}/logs?after=&limit= | redacted log + cursor. |
| GET /evidence/{id}; GET /artifacts/{id} | metadata / content by owned opaque ID, digest and size. |
| POST /executions/{id}/acceptance | {revision,goalHash,evidenceDigest,decision,reason}; reject requires reason. |
| POST /executions/{id}/reconcile | {revision,action}; inspect/terminate/confirm stopped; verify identity and no writer. |
| POST /executions/{id}/cleanup | {revision,confirmDirty}; no active/uncertain process; retain history and recorded evidence. |
| GET /executions/{id}/summary | Goal, repo snapshots, mandatory checks, evidence, risk. |
| GET/POST /agents; GET/PATCH /agents/{id}; POST /agents/{id}/archive | AgentConfig, revision; new version on update. |
| GET/POST /workflows; GET/PATCH /workflows/{id}; POST /workflows/{id}/archive | WorkflowSpec, revision; validated immutable version. |
| GET/PATCH /settings | concurrency, policies, locale/theme, revision. |
| POST/DELETE /settings/providers/{id}/credential | set/remove write-only credential; GET returns configured flag. |
| GET/POST /chat/sessions | {projectId,repositoryIds,agentVersionId}; read-only session. |
| GET/POST /chat/sessions/{id}/messages | {text} -> async job; history query. |
| POST /chat/sessions/{id}/cancel | stop chat runtime. |
| GET /events?after=&limit=; WS /events/ws | outbox replay / realtime. |
| GET /tasks/{id}/export?format=md or json | FR-S03 optional, sanitized report. |

Suffix paths in same row use same prefix. Archive actions accept expected revision. GET health before bootstrap exposes only minimum readiness. All aggregate responses include id, revision, timestamps. OpenAPI documents request/response shapes, error cases and idempotency headers.

### 5.1 DTO baseline

```ts
type Id = string;
type TaskCreate = {
  title: string; instructions: string; projectId: Id; repositoryIds: Id[];
  execution: {mode:"single_agent";agentVersionId:Id} |
             {mode:"workflow";workflowVersionId:Id};
  priority?: "low"|"normal"|"high"; startMode?: "manual"|"auto";
};
type Goal = {
  objective: string;
  scope: {repositoryId:Id; allowedPrefixes:string[]}[];
  acceptanceCriteria: {id:string; description:string; expected:string;
    method:"command"|"diff"|"review"|"manual"; required:boolean; checkIds?:Id[]}[];
  constraints:string[]; assumptions:string[]; questions:string[];
};
type AgentConfig = {
  name:string; providerId:Id; model:string; systemPrompt:string;
  skillVersionIds:Id[]; toolPolicyId:Id; timeoutSeconds:number;
};
type WorkflowSpec = {
  name:string; steps:{id:string; name:string; kind:"agent"|"check"|"verify_goal";
    agentVersionId?:Id; checkIds?:Id[]; dependsOn:string[]; required:boolean;
    timeoutSeconds:number; onFail:"fix"|"retry"|"fail"|"block"}[];
  retryPolicy:{maxTransientRetries:number;maxFixRounds:number};
  manualAcceptance:boolean; repairAgentVersionId?:Id;
};
type CheckSpec = {id:Id; repositoryId:Id; argv:string[]; cwdRelative:string;
  timeoutSeconds:number; expectedExitCode:0; required:boolean};
type Evidence = {id:Id; stepRunId:Id; criterionIds:string[];
  type:"command"|"diff"|"review"|"manual"; result:"pass"|"fail"|"blocked";
  source:string; artifactId:Id; sha256:string; goalHash:string;
  workspaceDigest:string; createdAt:string};
```

Operator-defined CheckSpec included in Goal approved material. Update checks/agent/workflow/scope requires reapproval/reselection if it changes effective execution material; existing execution snapshots immutable. allowedPrefixes ["." ] means whole repo. Empty list invalid. Unresolved questions block approval. Defaults: manual run, priority normal, title max 200 chars, instructions 32 KiB, Goal 128 KiB, 1–20 repos, 1–100 criteria, 1–30 steps. Agent/Workflow versions immutable.

## 6. Goal approval

```mermaid
sequenceDiagram
  participant U as Operator
  participant A as API
  participant P as Pi read-only
  participant D as SQLite
  U->>A: Create task + generate goal
  A->>D: Persist task/job
  A->>P: Instructions + read-only scoped context
  P-->>A: Goal candidate
  A->>A: Validate schema/scope/checks
  A->>D: Append draft v1
  U->>A: Revise / edit
  A->>D: Append v2
  U->>A: Approve version, hash, revision
  A->>D: Atomic approval + queue + audit
  A-->>U: Queued
```

Generation uses separate bounded read-only job. No write tool, arbitrary shell, writable worktree or operator token. Strict structured output validation (scope subset, valid IDs, known method/checks, required fields). Invalid output records error and retains reviewable draft; never auto approve. AI revision is a new validated version. User edits use same validation. Hash covers Goal content plus selected repo/branch/check policy and execution material. Only operator approves exact version/hash. After approval, any changed scope/instructions/acceptance criterion/material check config invalidates eligibility and creates new draft; current run safely stops first. Past runs keep snapshot/approval history; queue revalidates hash and policy at claim.

## 7. Workflow, verification and auto-fix

Workflow version is finite DAG (MVP sequential, deterministic topological order, declaration order tie-break). Validate no duplicate/unknown step IDs, cycles, missing Agent/check, required Verify Goal as terminal, dependency graph reaches mandatory final gate, bounded fix/retry. Single Agent normalized to Agent + Verify Goal. Designated repair Agent is required for fix policy; otherwise fail/block. Optional steps may be skipped with stated reason, not mandatory ones. Snapshot exact workflow/agent/check/provider/tool policy at approval and execution; updates do not change existing run.

Execution loop:
1. Claim, provision all repo workspaces; no step while provisioning incomplete.
2. Persist StepRun before external call; pass approved Goal hash/version + scoped workspace mapping + previous evidence. Receive typed result; append log/evidence. Developer writes within scope, reviewer/tester use only granted capability, verification engine runs checks.
3. Transient failure: bounded retry; correctable review/check failure: FIXING, feed criterion IDs/evidence to repair Agent, increment fix round, rerun affected steps + all required checks. Out-of-scope or missing input: BLOCKED. Do not lower requirements to pass.
4. Final verification computes candidate digest of base refs + sorted scoped files/content incl untracked; freeze writes while checking. Scan final Git diff versus allowed scope, not Agent statement. If required check modifies source, invalidate old evidence and fail/fix. Run checks via trusted sandbox with approved argv and cwd, no unreviewed LLM command.
5. Completion only with predicate below, in transaction. Manual acceptance required by workflow or pending manual/semantic-review criteria uses exact Goal and frozen candidate digest; rejection returns to fix/block.
6. On terminal state persist summary; release locks only after no writer.

Defaults: max 3 transient retries after first attempt, exponential 2/4/8s + jitter; max 5 fix rounds per execution; 10min step timeout, 2min generation timeout, 2h active execution cap, 10s cancel grace. All configurable with valid bounds. Unauthorized access, invalid schema/nonrecoverable protocol and unsupported runtime never auto retry. Explicit retry after Failed starts new execution/budget; prior evidence remains history. MVP does not resume interrupted tool sessions or reuse old modified worktrees for a new execution. Reconcile, retire former run to STOPPED or FAILED after verified exit, then explicitly start a new execution from the approved base. Retain history and old worktrees.

### 7.1 Evidence gate

```text
can_complete =
  approved_current(goal_version, goal_hash)
  AND all_required_steps_except_final_gate_passed_at_latest_attempt
  AND all_approved_mandatory_checks_passed
  AND all_required_criteria_passed_with_valid_evidence
  AND evidence_matches_final_workspace_digest
  AND final_gate_validates_current_candidate
  AND no_blocker AND no_live_writer
  AND (!manual_acceptance_required OR accepted_exact_frozen_candidate_digest)
```

Command evidence includes exact argv, repo, cwd, time, exit code, sandbox job ID, output artifact/hash, goal hash/workspace digest. Reviewer uses criterion IDs, severity, rationale, evidence refs; model self-report cannot replace command result. Required semantic review and manual criteria require operator confirmation of the frozen candidate. See detailed evidence contract for non-circular digest and final gate transaction. Optional N/A rationale only if allowed; never N/A required criterion. Missing artifact, changed digest or stale approval = no Pass. Evidence files verified before final transaction, workspace remains frozen. Summary includes Goal/version, per repo base and diff, steps/checks, pending risks, artifact references. Completed is agreed evidence passing, not guarantee of zero defects.

## 8. Scheduler and Git workspace

Single Tokio coordinator event notification + 1s fallback tick. Global max active executions 3 (1–10). Persistent queue priority high/normal/low then FIFO; aging prevents starvation (design default promote after 30min). Manual queued rows disabled until Run; auto enabled when user selected visible at approval. Generation/chat share a separate capped semaphore 2; combined cap = configured execution capacity + 2 (default 5). Atomic claim under SQLite transaction checks persistent active count and all exclusive physical repo locks. Lock sorted by canonical Git common dir; all or none, not partial acquisition. Active runner slot states PREPARING/RUNNING/FIXING/VERIFYING/STOPPING plus INTERRUPTED with uncertain live writer; idle acceptance/block holds repo ownership but releases runner slot; repair reacquires slot before entering FIXING. Store runner ID, fencing token, heartbeat every 5s; lease expiry alone never grants another writer. No new dispatch while shutting down.

Workspace provision: validate Git root/common dir/default branch, revalidate approved identity and branch/base, provision from exact approved commit; warn dirty source changes not included, do not stash/checkout/reset source. Use server-generated branch atm/<execution-id>/<repo-id> and app-owned private worktree path via Git argv (no shell). Record base commit, branch, workspace path and intent/result per repo; neutralize hooks, untrusted filters/config and unsafe checkout behavior or block. Source repo not writable to Agent. Reject unsupported bare/submodule/linked-worktree scenarios until explicitly tested. Mount selected worktree files as /workspace/<repo-id>. Git worktree .git pointer may reference host metadata; do not expose writable common Git directory; backend broker provides safe Git status/diff, source branch changes/push/merge never automatic. Disable external diff/textconv and interactive credential prompts. Provision failure rolls back only manager-owned clean artifacts, preserves dirty/uncertain workspace with cleanup-needed flag. Cleanup requires stop confirmed and explicit operator confirmation for dirty worktree, no force delete arbitrary path.

## 9. Pi RPC and recovery

Official docs reviewed 2026-12-29: [RPC](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/rpc.md), [permissions](https://github.com/earendil-works/pi#permissions--containerization), [containerization](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/containerization.md), [extensions](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/extensions.md). Moving upstream docs, exact release/contract must be pinned in M0. No actual Pi run performed here.

Adapter port (Rust interface sketch):
```rust
#[async_trait]
trait AgentRuntime {
    async fn start(&self, ctx: StepContext) -> Result<SessionHandle, RuntimeError>;
    async fn send_prompt(&self, session: &SessionHandle, prompt: GoalPrompt) -> Result<(), RuntimeError>;
    async fn next_event(&self, session: &SessionHandle) -> Result<RuntimeEvent, RuntimeError>;
    async fn cancel(&self, session: &SessionHandle) -> Result<ShutdownResult, RuntimeError>;
}
```

Spawn pinned CLI via Tokio Process, no shell, separate stdout/stderr, private settings/home and session dir; select provider/model/options according to pinned help. Start with RPC mode; correlate unique string command IDs with responses; events separate channel. UTF-8 JSON object + LF, split only LF (Unicode separators inside strings not delimiters), accept fragmented/CRLF frames; max 1 MiB/record default. Continually drain stdout/stderr, honor backpressure, bound channel/logs; protocol parse errors/unsupported critical events -> explicit failure. Unknown noncritical events recorded safely. Never parse stderr as protocol.

```json
{"id":"s1","type":"get_state"}
{"id":"p1","type":"prompt","message":"<approved Goal snapshot and bounded instructions>"}
{"id":"c1","type":"abort"}
```

Use verified release-specific responses/events; successful prompt ack is **not** completion. Current upstream describes agent_settled as settled run; agent_end may precede automatic retry/follow-up. Subscribe before sending prompt, inspect command disposition, wait for terminal/settled condition and validate result. Model response not acceptance evidence. Provider failure/abort/timeout/child exit normalized to typed outcomes. If pinned release differs, tested equivalent or block compatibility.

Per-step process identity records PID + start identity/process group/container ID (not PID alone). Stop: mark STOPPING, send abort if responsive, stop tool jobs, orderly shutdown, wait grace, terminate group/container, escalate kill if needed, await actual exit and confirm descendants stopped; only then unlock. If identity unknown or kill fails, INTERRUPTED; retain locks and slot. On restart detect old PREPARING/RUNNING/VERIFYING/FIXING/STOPPING processes, mark INTERRUPTED, reconcile owned process/worktrees and verify no writer; no automatic duplicate run. Persist checkpoint/digest for diagnosis; new execution only after verified reconciliation and explicit Retry. Graceful shutdown stops dispatch, cancels or reconciles writers; keep state on forced exit. Reconcile never targets arbitrary PID.

### 9.1 Tool security boundary (release blocker)

Pi by itself does not enforce filesystem/process/network permissions. Git worktree alone is not sandbox. **Design default:** restricted local Docker-compatible tool runner on Linux/macOS (macOS Linux container), with trusted Pi bridge and tool broker. Adds local sandbox prerequisite for real execution; M0 proves compatibility or revises design with user, no insecure fallback.

- Pin trusted Pi host process and extension, disable auto-discovery of repo extensions/config/skills and default host file/bash tools; verify exact flags and trusted bridge APIs at M0. Only granted tools exposed to model; repository content untrusted text. No arbitrary RPC proxy; Pi host is trusted runtime, not claimed malicious-binary isolation.
- Broker uses private IPC, expiring per-session capability scoped to phase/repos/prefixes/tool policy; not operator token. Revoke on terminal/stop. Sandbox never receives capability or provider creds. Goal proposal/review/chat read-only, no arbitrary shell; developer scoped write; verifier approved commands.
- Nonroot sandbox, read-only root, no privileged mode, no host home/credentials/db/operator IPC/Docker socket mounts, dropped capabilities, bounded CPU/RAM/processes/time/output. Mount only granted repo subtrees and ephemeral scratch; no writable common Git dir. Broker verifies relative paths, secure traversal/open-at or equivalent, refuses symlink escape and race; if command cannot enforce prefix scope, deny.
- Tool network denied by default (including local control plane). Approved dependency cache/image, pinned versions; explicitly authorize necessary scoped network and verify enforceable. Pi host communicates only to configured authorized provider through constrained trusted setup; do not expose model arbitrary network tool. Assess stronger whole-process isolation/provider proxy in M0 if platform requires it. Fail closed if policy unavailable; native macOS-only checks not feasible in Linux sandbox -> Blocked, not raw host execution.
- Negative tests: model attempts unauthorized path, shell escape, hidden config/extension execution, other repo/home/credential/operator endpoint, network/control-plane access, cancellation descendant. No execution until sandbox and tool policy tests pass.

## 10. Realtime and UI

Persist monotonic events {seq,eventId,type,entityId,taskId?,executionId?,stepRunId?,time,revision,payload}; transaction outbox. WS subscribe with {type:"subscribe",after:seq}; initialize HTTP snapshot with cursor, replay missed events, then live. Dedup seq, gaps replay GET events; expired cursor resync_required + fresh snapshot. Heartbeat 20s, reconnect exponential bounded jitter, disconnect slow consumer with resync; never let UI stall Pi log consumer. UI queries invalidated by revision/event, no optimistic approval or completion claim. State mutations persisted server-side.

| Route | UI contract |
|---|---|
| /tasks/ default | Task list/search/filter, new task dialog; query ID detail drawer: Goal/version/history, approve/revise, execution steps, evidence/logs collapsed. Actions reflect server allowed commands. |
| /projects/ | Project list/detail via query ID, repo form path/branch/checks, counts, new task. No separate Repo menu. |
| /chat/ | Session scope, transcript, input/cancel, read-only indicator. |
| /settings/ | General/Agents/Workflows tabs; provider credential write-only, validated runtime config. |

Static export uses fixed routes; detail query IDs, no dynamic pages requiring server render. Axum serves built UI/assets same origin. Theme/language prefs may use browser localStorage, not task data. Focus, labels, accessible statuses, validation/error/reconnect UI. Four menus only.

## 11. Local security, config and packaging

Bind 127.0.0.1 only; Host exact loopback configured port, strict Origin on writes/WS, no open CORS. Local does not imply trusted browser. Startup one-time bootstrap token via URL fragment (not request logs), exchange at same-origin POST /api/v1/session/bootstrap for HttpOnly SameSite=Strict session cookie + per-session CSRF token held in browser memory; session expiry/rotate; authenticated GET /session restores CSRF after refresh; mutation verifies cookie, origin, CSRF. No external login. Verify localhost cookie behavior and threat model on supported browsers. CLI authenticated private control socket for stop/status; no unauthenticated shutdown route. App process data dir owner-only. Agent gets only broker capability, cannot call operator routes. Sanitize model output as plain text, CSP restrict script origins, request limits, secret redaction and safe artifact ID access. No raw chain-of-thought storage. Git argv + validation prevents shell injection, no auto remote actions. Provider credentials OS keyring or owner-only secret file; UI write-only, avoid broad env; never logs, screenshots or export.

Dirs: config.json nonsecret, SQLite, runs/<id>/repos, artifacts, sessions, logs, runtime manifest in platform data directory (XDG/Linux, Application Support/macOS). Per-run owner-only access. Retention design default 30 days unreferenced diagnostics, preserve required evidence/history until explicit safe cleanup. Settings validated concurrency, timeouts, retries, fix limit, theme/locale, provider/runtime, sandbox policies, check definitions.

Npm CLI packages native binary per platform (Linux x64/arm64, macOS x64/arm64 proposed targets) and static exported UI; verify version/checksum manifest, no arbitrary download at runtime. CLI atm start/status/stop/doctor and trusted text skill import/list; foreground start opens or prints loopback URL, singleton lock, migrate before traffic, readiness checks Pi/Node/Git/sandbox. Unsupported platform or missing prerequisite -> clear error, no fake execution. Release package install offline smoke, startup, migrations, shutdown. Windows not claimed until tested. Choose exact Rust/Node/Next and packaging tool in M0; lock dependencies and images. CI: fmt/clippy/test, web typecheck/lint/test/build, schema/contract checks, Playwright E2E, platform sandbox smoke; real provider smoke opt-in, no secrets printed. Squash merge PRs following review and required checks.

## 12. Verification and performance

SRS AC-01–AC-12 are mandatory acceptance gates; see Implementation Plan for cases. Unit Goal/state/policy, real temporary SQLite integration, Git fixture multi-repo locks/rollback, fake Pi JSONL frames/ack vs settled/error/descendant termination, security scope/approval rejection, UI E2E. Test all enqueue/run/complete paths, stale approvals, missing/digest-mismatched evidence, duplicate dispatch, unsupported sandbox. POC tests verify only mocked transitions, not production.

Benchmark on recorded dev hardware/OS: 1,000 tasks, three simulated concurrent runs; list/filter p95 ≤300ms, events p95 ≤1s from backend receipt (SRS target); record RAM/CPU, queue throughput and cancellation latency, not model latency. Index query plans and bounded log/event channels; blocking Git/FS via blocking pool; profile before optimizing.

## 13. Open technical gates

| Decision / validation | Resolution |
|---|---|
| Rust/Axum/Tokio, Next.js, SQLite, Pi RPC | Agreed; not change silently. |
| Next static export, modular monolith | Design default; M0 same-origin route/build smoke. |
| Exact Pi release + RPC contract | M0 pin version, verify events/abort/bridge/no-discovery flags, fake and real fixture smoke. |
| Tool sandbox / provider auth + egress | Design default local container; M0 prove confinement, cancellation and compatibility; missing proof blocks real execution. |
| Schema/API | schema.sql baseline; M1 migration + typed DTO/OpenAPI validation. |
| Limits/locale/manual dispatch | Design defaults visible/configurable; review before production. |
| Release platforms, dependency cache, signed artifacts | M0 feasibility and M8 actual packaging/platform smoke. |
| Windows, remote operations, token/cost | Not claim Windows or auto remote writes; configurable model limits only if supported/measurable. |

Failed spike is a blocker requiring revised design or user decision, not permission to weaken the SRS.
