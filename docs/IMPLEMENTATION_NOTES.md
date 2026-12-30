# Implementation ledger

This file records delivered milestone scope; CI and PR links establish verification, not planned test cases.

## M0 — Runtime feasibility

PR #2: pinned Pi/Rust/Node/Next; actual Pi with synthetic loopback provider; Linux Docker x64/ARM64 fixture; macOS Pi/Next tested, Docker not proven. [ADR](adr/0001-m0-runtime.md). Real provider and actual workspace broker remain disabled.

## M1 — Foundation

- Four Rust crates with typed UUID/revision, application event/audit contracts, SQLx baseline migration, private data directory and process lock, immediate write transactions, atomic event/audit insert and read-snapshot event pagination. SQLite WAL, FULL synchronous, foreign keys per connection, tested migration failure rollback/reopen.
- Axum binds IPv4 loopback only; strict exact Host/Origin/fetch metadata; one-use random bootstrap fragment (5-minute TTL), single HttpOnly SameSite=Strict per-port cookie/session (8 hours), session-bound CSRF required for mutation, session refresh and explicit logout. Local HTTP development intentionally uses a loopback-only cookie, not remote authentication. Reopening a server generates a new fragment and invalidates old sessions. Private launcher IPC and live re-bootstrap are M8.
- Static exported Next four-route shell does not store business state or simulate real task outcomes. CSP permits only hashed scripts from trusted build output plus same-origin assets; browser session held only in memory/cookie. CSS uses native system scheme during foundation; full UI, theme and localization M7.
- OpenAPI 3.1 and TypeScript client types generated from implemented Rust DTOs/routes; additional API operations are added with their implementation (unimplemented routes return errors rather than fake success). Event replay HTTP foundation; gap-free WebSocket protocol M5.
- Real Pi execution not enabled. All repository/task/agent/workflow CRUD, queue, broker, Goal approval, evidence and chat are subsequent milestones; no production readiness claim. M1 verifies private data access/session boundaries, not agent-specific confinement. M2–M8 must retain these guards.

## M2a — Project and repository catalog

- Real authenticated REST CRUD/archive for Projects and per-Project repositories; bounded keyset pagination, name filters, archived history, counts, query-snapshot event cursors, optimistic revisions, stable IDs and atomic audit/outbox. Creation requires a bounded Idempotency-Key; same typed payload replays the stored result across restart and mismatched replay conflicts.
- Repository registration and configuration use read-only Git probes with cleared inherited environment, canonical absolute worktree root, validated local branch/commit and Unix common-directory device/inode key. Duplicate root/physical identity within a Project is rejected; the same physical repository may be referenced by separate Projects with shared lock identity. Non-Git, bare, nested paths, linked worktrees, legacy submodule roots and unsafe metadata fail closed. No clone/fetch/stash/checkout, repository writes, command execution, or credential access. Access status is a live probe rather than authoritative persisted readiness; M3/M4 revalidate approved identity/base before execution.
- Operator check configuration has server-owned IDs, stable IDs on edit, bounded argv/relative cwd/timeouts, required flag and exit code 0; stored only, never executed. Archive preserves rows and source files. Project archive blocks nonterminal tasks, queued/running jobs and physical locks; repository edits/archive block queued/active work, active jobs, and physical locks. An archived Project cannot receive new repositories or repository edits. M3 revalidates changed approved material and selected repo ownership.
- New OpenAPI/TypeScript contracts and actual Git/SQLite integration tests. M2b still must implement Settings/Provider/Agent/Workflow/skill policies. Full Projects UI remains M7. No Goal, Task execution or sandbox is enabled by this slice.

## M2b — General settings and provider configuration

- Persistent singleton General settings with explicit concurrency/timeout/retry/fix/retention bounds, default language and appearance, optimistic revision and atomic event/audit. Read-only slots remain independently capped at two; lowering limits changes future scheduling, not existing jobs. Runtime is reported as Pi 1.12.0, execution unavailable until later gates.
- Provider create/list/detail/edit/archive with stable identity, idempotent create, validated immutable destination/model selection, archived history and active Agent/Workflow/task/chat reference guards. Curated built-in API-key models from the pinned Pi distribution (OpenAI, Anthropic, Google) and exact HTTPS endpoints only; no custom endpoint/header/OAuth, no provider network contact or proof of credential validity. Capabilities expose intended destination and execution-disabled state. Material changes cannot carry a credential to a different endpoint/provider.
- Credential write/rotate/remove via separate authenticated CSRF-protected endpoints, no read-back. Owner-only 0700 secrets directory, 0600 random-reference regular files, exclusive creation and fsync before DB reference switch; rollback removes uncommitted stage, uncertain commit preserves file until startup reconciliation under the singleton lock. Unreferenced owned files removed on startup, previous reference removed after committed switch. No raw credentials in SQLite, audit/events, response, idempotency cache, or logs. Credential DTO is non-debug/non-serializable and clears its string on drop. Result export excludes this directory. Offline backup excludes credentials by default; an explicit operator opt-in is required to copy credentials (M8). No real credential has been used.
- M2a consolidated the M0 runtime checks into each existing native Verify code matrix job: the same four platform targets, pinned versions, independent spike Rust tests/build, real Pi fixture, Next static-serve, Linux-only Docker confinement/cancellation. M2b adds pinned provider catalog verification. Web/browser and design checks remain independent; this removes duplicate runner allocation, not verification. Archived M0 CI links still establish prior feasibility evidence.
- M2c implements immutable Agent/Workflow versions, trusted text skills and tool policy definitions. Task creation, real model/runtime, queue, broker and full UI remain later gates.

## M2c — Immutable Agent/Workflow definitions and trusted skills

- Bundled immutable Developer, Reviewer and Tester policy definitions with stable IDs, content hashes and restrictive allowlists (no network or arbitrary shell), plus provider-independent Agent templates. These are configuration data only; M4/M5 must enforce them in the broker. No provider credential is needed for configuration or sent to an Agent.
- Authenticated Agent/Workflow create/list/detail/edit/archive and immutable version-history pagination. Stable parent IDs, optimistic revision and idempotent creation; each update appends a new version. SHA-256 over RFC 8785 canonical JSON using pinned serde_json_canonicalizer 0.4.1, normalized semantic sets, bounded typed integers and no dynamic extra fields. Read verifies version hashes; version records are immutable at DB level. Agent selection validates permitted provider/model, trusted skill version hashes and bundled policy IDs; archive blocks active references and preserves history.
- Workflow definitions validate 1–30 steps, unique IDs, known dependencies, acyclic graph, exact agent/check references, one required terminal Verify Goal depending transitively on all required steps, no required dependency on optional work, bounded retry/fix with writable repair-agent policy. Optional branches cannot depend on Verify Goal. M5 must execute deterministic topological order with final verification held until all other steps are terminal (optional skipped only with reason), and M3 must revalidate checks against selected project/repositories and approved scope.
- Explicit trusted single-text skill import by local CLI `atm-server [--data-dir DIR] skill import PATH --trust` or `skill list`; the isolated CLI needs the instance lock (stop the server before import; M8 launcher/private IPC follows). Only regular UTF-8 .md/.txt files <=64 KiB, no symlink or directory discovery/executable hooks. Owner-only SQLite stores immutable text by SHA-256 content reference, versions by name/hash and audit/outbox atomically; repeated identical import reuses matching version. API enumerates metadata only, never raw paths or executable content. Migrations add immutable skill content storage.
- Explicit version/config tests, actual local Git check reference, DAG negative paths, archive active-reference guards, skill CLI/text/immutability tests. This completes the M2 configuration backend scope after exact-head CI; M3 implements Task/Goal gate. No actual runtime execution or full UI is enabled by this slice.

## M3a — Task catalog groundwork

- Authenticated Task create/list/detail with typed execution selection, default Normal priority/manual start, stable selection IDs sorted as a set, trimmed bounded title/instructions, idempotency, keyset pagination, project/status/text filters and event cursors. Task and its selected repositories are persisted atomically with operator audit and task outbox event. Creation validates active project/repositories, ownership and unique physical identity, exact immutable Agent/Workflow version and current check references within the selected set. Read-only Git inspection happens before the immediate transaction; repository revision/identity and selection are rechecked before insert.
- Every new task is DRAFT with no current/effective Goal, queue row, execution or writer. Explicit Run/Retry entrypoints validate session/CSRF, expected revision and idempotency header then reject without effective Goal; this slice deliberately exposes no executable command. M3b implements real asynchronous proposal/edit/revision, canonical envelope, approval and queue-intent transitions; scheduler/real execution stay disabled until M4/M5.
- Actual temporary Git multi-repository API tests check exactly selected repos, foreign/duplicate/empty/mixed execution/status injection rejection, idempotency across restart (including equivalent reordered repository IDs), stable filters and no preapproval Run/Retry or execution.
- Typed Goal material groundwork resolves exact local branch commit IDs via read-only Git outside the SQLite transaction, revalidates DB task revision/selection/configuration, canonicalizes repository/check/agent/policy/skill sets with RFC 8785 SHA-256, and normalizes single-agent execution to Agent + Verify Goal. Goal validation requires all selected repositories exactly once, component-safe prefixes (no overlap/case aliases or .git), at least one required criterion and approved check references with scoped cwd; explicit prefixes are checked against committed Git tree modes, rejecting symlink/gitlink traversal. Tests cover branch drift and exact hash change, not stale approval/queue dispatch (M3b/M4). No network/provider interaction or secret in envelope.

## M3b — Goal history, explicit approval and queue intent

- Authenticated Generate/Revise/Stop/Approve, immutable Goal versions and criteria, bounded history pagination, safe job detail, scope revision, Run and Retry. The explicit **development-only** CLI switch `--dev-fake-goals` enables deterministic read-only proposal fixtures. Default production generation returns RUNTIME_UNAVAILABLE until M5 implements the trusted Pi adapter. Fixture output is labelled and cannot be approved (API and database trigger). A direct edit is an explicit new operator-authored version, never an implicit approval. No real provider inference is claimed.
- Read-only proposals persist a QUEUED job, task revision and exact material snapshot atomically; bounded two-job capacity, configured deadline, read-only Git preflight outside write transactions, late-result fencing by job status/revision/base Goal. Stop cancels fixture work, restores previous draft, and discards late callbacks; startup interrupts unfinished fixture jobs. Real Pi-specific process termination/reconciliation remains M5/M6.
- Approval requires current revision/version/hash, nonfixture origin, no unresolved questions, canonical hash integrity and exact branch/base/identity/material. Insert immutable operator approval, transition task to QUEUED and insert queue intent plus audit/outbox in one immediate transaction. Manual intent disabled, explicit auto enabled. Replayed identical commands return the saved status/body before stale-state checks. Queue commands cannot initiate work prior to effective approval; stop removes queue; retry requires unchanged approved material and no live or unreconciled execution. Scope revision validates the new selection and atomically retires the queue/current/effective approval while preserving historical Goals/approvals; a subsequent proposal uses the new material and stored scope feedback.
- No dispatch, worktree provisioning, real provider or process writer in M3. Queue intent alone is not an execution result. M4 must enforce capacity, locks, identity, pinned base, exact approved nonfixture provenance, and sandbox; M5 implements the real Goal adapter, workflow execution and chat.

## M4a — Durable scheduler claim boundary

- Internal (not HTTP or background-enabled) one-task claim rechecks database capacity, queue eligibility, exact current nonfixture approval, material and all physical repository locks in an immediate transaction after read-only Git preflight. Priority aging every 30 minutes caps at high; FIFO by enqueue time then ID; lock-blocked candidates do not block unrelated work. Disabled manual intent and future eligibility are skipped. Material drift blocks with disabled queue and recorded reason.
- Atomically persist PREPARING execution, approved envelope and run number, opaque fencing token, all sorted physical locks, and per-repository PENDING provisioning intents with private manager-owned path and atm branch, then consume queue and update task/event/audit. No filesystem side effects occur in claim. Heartbeat is fenced and monotonic; elapsed time never transfers ownership. Startup interrupts uncertain previous active executions without releasing their locks or automatically retrying. Confirmed idle acceptance/block does not consume an active slot; uncertain idle or interrupted work does.
- Real SQLite/Git fixtures cover priority aging, manual gating, cross-project physical aliases, unrelated candidate progress, concurrent claims, lower capacity, restart and stale heartbeat fencing, deferred eligibility and source drift. Workspace provisioning/broker and runtime readiness remain mandatory later gates; no coordinator enabled, provider called, process started, or source written by this slice.

## M4b — Fenced private Git workspace provisioning

- The internal provisioning saga reserves a unique durable token on the exact PREPARING execution, rechecks its approval/hash, all physical locks and persisted repo intents, then creates a private owner-only execution directory once. Per-repository CREATED and final provisioned_at markers are persisted with fenced events; execution remains PREPARING with locks held. No user source is checked out, stashed, reset, branched, or written; no runtime process is started.
- Each repo uses a **manager-private bare object store and private Git worktree**, not a linked worktree against the user's common directory. A bounded raw Git pack of the approved commit and its reachable objects is imported locally, then a no-checkout atm branch/worktree is indexed at the exact SHA and raw blobs are materialized with create-new files, executable mode, and no checkout filters. Source branch changes after claim cannot change the pinned snapshot. No inherited credentials, hooks, global config, network or lazy fetch. Unsupported shallow/alternate/promisor stores, source config includes, symlinks/gitlinks/special entries and portable path collisions fail closed. Limits: 1 GiB aggregate packed objects and 1 GiB aggregate raw content per execution, 100k aggregate entries, 32 MiB tree listing, bounded alias map, per-Git-command timeout and configured total provisioning deadline. Private Git metadata must not be exposed/mounted by the later sandbox broker.
- Known-clean pre-runtime failure rolls back only the exclusive root created by this saga after checking its physical ownership, expected root entries, and completed worktree cleanliness. Unexpected/dirty/replaced paths, unknown ownership, lost fence or uncertain process exit retain ownership and require reconciliation; no elapsed heartbeat, timeout or restart releases locks. Uncertain output/timeouts preserve state rather than asserting that child descendants stopped. This phase relies on private manager ownership with no untrusted writer yet; actual race-resistant mount validation, process cancellation and controlled tool execution are M4c/M5.

## M4c1 — Fenced file-tool capability broker

- Internal ToolBroker issuance binds the exact provisioned nonfixture Goal, current/effective approval and execution claim, one persisted RUNNING approved agent step/attempt, immutable Agent/policy hashes and physical locks. Every operation revalidates this authority. Developer has scoped read/write; Reviewer/Tester read only. No public filesystem endpoint, host path returned, arbitrary shell, provider inference or runtime start. Repair and verifier/check-specific capability issuance follow the later trusted engine.
- Provisioning now records an immutable physical workspace root identity; the broker opens owner-private directory handles from the canonical data root through execution/repo IDs, never follows links, validates exact spelling and rejects portable aliases, reserved metadata, absolute/parent traversal, foreign/sibling scope, special files and hardlinks. Read/list are bounded; ancestor directory listing shows only paths leading to approved prefixes. Writes use expected previous SHA or explicit absence, create-new manager staging **outside the workspace**, atomic rename, preserved executable bit, and directory fsync. Delete requires expected SHA; mkdir requires an existing approved parent path (revise scope if necessary). 1 MiB individual read/write, bounded listing and conservative durable 1 GiB cumulative write/100k mutation allowance; no refund after failure/restart. Every operation uses a manager gate moved into blocking work so cancellation cannot release it before file I/O ends. M5/M6 must synchronize stop/revoke/mount/cleanup with this same gate; no untrusted process gets a writable candidate mount.
- Tests exercise actual provisioned workspaces, valid scoped edits, wrong hashes and concurrent CAS, policy denial, stale/foreign capability, symlink/hardlink/replaced directory and root, portable aliases, reserved metadata, outside-scope bytes unchanged, mode preservation, limits and terminal-step revocation. Database triggers prevent changing step-run identity/reactivation and overwriting the physical workspace key. Native file broker precedes Docker read-only check snapshot/command runner, so no real writer or arbitrary host command fallback has been enabled.

### Verification workflow after additive migrations

The initial migration remains immutable (pinned SHA-256). The native Verify code workflow checks logical equivalence of the current design schema and a fresh SQLite database created by applying every migration in order; it compares table declarations including checks/keys, named indexes and triggers, ignoring only declaration order/formatting. This replaces the original M1-only byte comparison of design schema to migration 0001, which cannot pass once additive migrations are reflected in the design. Provider creation time and trusted skill content storage from M2 are included in the current design.

## M4c2a — Approved check snapshot and durable sandbox job

- Resolve check ID only from the immutable approved envelope and active workflow check step, or authorized Tester agent policy; no caller-supplied argv/cwd/timeout and no public command endpoint. Common execution authorization verifies current/effective approval, provisioned root identity and all physical locks. The manager gate is owned by the blocking snapshot worker until streaming copy returns.
- Copy only approved scopes across selected repositories into a new owner-private snapshot under the sandbox job root (no candidate write mount, no .git, manager data or staging paths). FD-based traversal rejects links, special files, path aliases, replacement and resource limit violations. Stream raw file bytes and executable mode, bound 1 GiB/100k entries, canonical SHA-256 manifest sorted by repository/path; store manifest outside the mount. Persist unique job identity and nonce before capture, exact immutable digest and physical snapshot key at SNAPSHOT_READY. Reverify exact authorized command, fenced job, immutable snapshot key and full manifest immediately before mount; changed bytes/entries are rejected. Startup interrupts any unfinished sandbox job while retaining execution locks.
- Actual multi-repository fixture asserts scoped snapshot contents, exact command, rejected unselected check, snapshot isolation from later candidate changes, digest tampering rejected, active job fence and restart recovery. The Docker process runner and production container isolation test are the next slice. No command execution or container success is claimed here; no Docker binary is available in the local verification environment.

## M4c2b — Local Docker approved-check runner

- Linux internal check runner uses exact approved command/step and reverified frozen snapshot, explicit local Unix Docker socket, empty private Docker configuration, pinned Alpine image with pull disabled, nonroot UID/GID, readonly root and approved snapshot mount, bounded CPU/memory/PIDs/time/output, no network/capabilities/new privileges, no Docker socket or metadata mounted. The CLI is resolved from trusted root-owned system executable paths and runs from its private configuration directory. Before start, Docker inspect must match the exact entrypoint/arguments and security boundary, including user, read-only sole snapshot bind, no network/privilege/capability additions, resource limits, and scratch options. No provider credentials or host-shell fallback. The MVP image is minimal; a check requiring an unavailable tool fails honestly. macOS real Docker execution remains disabled until an equivalent native platform boundary is validated.
- Durable create/start transitions and immutable container ID, exact job/exec/nonce ownership labels checked before inspect/kill/remove. Cancel request is durable and worker supervised independently of caller; Docker CLI live attachment uses bounded temporary daemon JSON logging (1 MiB, one file, removed with the container; see [Docker logging options](https://docs.docker.com/engine/logging/drivers/json-file/)); timeout or cancellation terminates the attachment and requires verified exact container stopped and removed. Unknown create/ownership/exit/cleanup marks interrupted and retains execution locks. Actual inspected exit and bounded captured output hashes are stored; no pass on truncation, timeout, cancellation, changed snapshot, missing output or unconfirmed exit. Private log files are outside mounted snapshot; later engine must redact before provider/operator material. No execution lock release in check runner.
- Local no-Docker/pre-start cancellation tests establish fail-closed behavior. Native Linux CI runs actual production broker (not only M0 spike) with explicit ATM_TEST_DOCKER after pinned image pull; checks readonly approved snapshot, no network/caps/socket/metadata, command result and candidate unchanged, owned descendant timeout/cancellation removal and retained locks. Actual Docker tests require the hosted Linux runner; local environment has no Docker binary. No macOS Docker or production provider success is claimed.

## M5.1 — Trusted Pi read-only Goal proposal runtime

- Pin Pi 1.12.0 and TypeBox 1.3.27 in a production runtime lock, Node 24.24.0 as required launcher version. Manager validates explicit trusted runtime/Node paths at startup, creates a one-use private session, clears inherited credentials/config/proxy/extension discovery and supplies only the selected provider API key. No host builtins or arbitrary model-selected executable. Runtime startup is opt-in, and missing runtime or configured selected provider returns an unavailable error before queueing. No fallback from production to development fixtures.
- Bounded typed Pi JSONL transport, exact ID/command correlation, selected provider/model handshake, started acknowledgement is not completion; agent_settled + idle + completed assistant text required. Cancel via abort/watch and await shutdown, actual process-group absence proof. Distinct stderr drain, generic failures, no raw credential or private runtime path returned to model/client.
- Private Unix IPC bridge per exact step/job and provider with random expiring capability, 0600 socket in 0700 directory, bounded serial calls, read/list only for Goal. Developer file tool grant remains restricted by the approved execution broker; no shell, check runner dispatch or writer coordinator here. Goal read broker copies selected pinned commits to manager-private bare stores and never exposes dirty/untracked source files or host paths. Each read revalidates active durable job, material and revision. Revocation drains accepted work before cleanup. Unix filesystem socket binding must be verified on supported hosted platforms; the cloud development sandbox prohibits it, and the local negative fixture fails closed.
- Migration 0009 adds durable real job launch/cancel/stop/identity fences and unresolved-job uniqueness. Actual Linux boot/start ticks and tested macOS process identity code are captured for the manager-owned Pi child before prompt. Recovery observes only; it never kills arbitrary persisted PIDs, never retries live/unknown work and retains unresolved capacity. Real Stop requests cancellation, not immediate success. A real proposal may become terminal success/failure/cancel only with stop proof; uncertain work becomes INTERRUPTED. A configured shutdown requests cancellation and gives workers a bounded opportunity to drain; forced shutdown retains durable fences.
- Goal worker executes only after trusted configuration, selected provider revision, committed snapshot, actual bridge preflight and durable launch intent. It sends bounded instructions, repo IDs, commits and check IDs without repository host paths or check argv. Strict JSON Goal output is validated against immutable materials and current committed scope and persisted atomically only after actual settled/idle child and drained bridge with stop proof; explicit operator approval is still required. Prior Goal and feedback are included for revisions. Per-Git setup operations are bounded and checked between repositories; cancellation waits any accepted operation rather than detaching it. Generation timeout limits provider prompting; cleanup may outlast it. No real provider credential was used in implementation verification.
- Distinguish local test results from CI: actual pinned Pi loopback launcher and negative unavailable-socket fixture were tested; real filesystem socket/positive structured Goal-shaped bridge fixture and real Linux Docker integration run explicitly in hosted CI. A synthetic provider response is never saved or approved as a real Goal. Authorized real-provider smoke remains required before release. Chat, sequential workflow dispatch, verification/acceptance/repair, complete web UI and packaging follow.

## M5.2 — Read-only Chat backend

- Authenticated session list/create, paginated message list, send and cancel, and typed Goal-or-Chat job detail. Session scope fixes project, selected repository IDs, canonical physical identities and branches, and Agent version; active selection and physical committed ref identity are validated at creation and message queueing. Idempotency keys cover create/send/cancel. History is local and bounded per prompt; response DTOs never include canonical repository paths or provider credentials.
- Migration 0010 adds immutable session scope, chat message status and job link. User message, pending assistant placeholder and queued job commit together; an assistant is completed only after the matching job succeeds with verified stop proof. Failed, cancelled or interrupted results remain explicitly not completed, and terminal history cannot be rewritten. Restart interrupts unfinished chat jobs and retains uncertain runtime identity/slot until safe observation. Goal/Chat share the two-job durable limit and semaphore.
- Chat opens a read-only bridge from the exact durable job, pins committed Git objects in a private read-only snapshot and rechecks active/cancel status, configuration and session material before and after each file call. Even a Developer Agent receives only reader tools. Prompt includes bounded completed history, selected repo IDs/commits and trusted Agent/skill guidance subordinate to read-only constraints; no Task, Goal approval or source mutation. Runtime uses the same pinned Pi supervisor and explicit provider/credential configuration as Goal generation, with actual process identity, cancel/settled/group-stop and bridge drain proof. Explicit test-only fixture responses are labeled and the public HTTP send route never falls back to fixtures. The full UI, production workflow and authorized real-provider smoke remain later milestones.

## M5.3a — Durable deterministic workflow plan

- Internal initialization requires the exact current approved Goal, matching execution claim and every selected provisioned physical workspace lock. The transition from PREPARING to RUNNING and immutable first-attempt step rows commit atomically. Reuse workflow graph validation; traverse the DAG in declaration-order topological order, always scheduling Verify Goal after other work, including optional branches.
- Under the shared broker gate, advance only one persisted approved step at a time. A concurrent advance sees the active step; wrong claims, incomplete provisioning, inconsistent rows and STOPPING are rejected. An unmet required dependency never advances the verifier; optional dependent skips record a reason. The final step enters VERIFYING, not COMPLETED, and does not release repository locks. The actual supervised Agent/check coordinator, retries, Stop and verification evidence are integrated in subsequent M5.3/M6 work. No automatic dispatch is enabled by this plan-only boundary.

## M5.3b (Agent supervisor)

- Migration 0011 persists one immutable runtime reservation/session per approved agent attempt, launch intent before spawning, the actual owned process identity before prompt, and terminal status only after trusted group-stop and bridge-drain proof. Unconfirmed shutdown interrupts the execution and task while retaining locks. Repeated or foreign invocations cannot launch a second child; restart retains the uncertain execution rather than retrying.
- The Goal/Chat Pi supervisor now accepts a typed read-only job or exact execution/claim/step/session authority. Agent invocation selects the approved provider revision, selected Agent and trusted skill text hashes, scopes its prompt to the approved Goal, preflights exact workspace list access, and exposes only the role's FileBroker grant. Provider/model text is not acceptance; a completed Developer step is not a completed task. Model output is not persisted as log/evidence in this slice. Reviewer evidence is intentionally blocked until the structured verifier is wired; Tester approved-check bridge and workflow check execution follow. No active background dispatch is enabled by this slice.
- Native CI explicitly runs the inert Agent executable against a real private Unix bridge, verifies durable actual PID/group observation and stopped proof, and confirms no success on its deliberate protocol failure. Local unavailable-socket case fails closed without spawning; no real provider credential or inference is used by instrumentation.

## M5.3b (check supervisor and Tester capability)

- Workflow check steps reserve an exact immutable approved attempt and execute only declared check IDs in order. A separate monitor requests cancellation of the exact sandbox job on Stop or deadline; it awaits actual container-worker stop/removal proof. Snapshot reauthorization loss settles only the known unstarted job. Uncertain container state interrupts the execution and retains locks.
- Tester receives the typed atm_run_check ID-only tool; Developer, Reviewer, Goal and Chat grants cannot call it. The private bridge dispatches the same trusted scoped snapshot and Docker runner, returns normalized result metadata only, and drains accepted check work on revoke. No host commands or raw log bytes are exposed. A Tester step requires actual passing evidence for all required repository checks (and at least one real check); model output is not proof. Reviewer remains blocked pending structured review evidence.
- Workflow success requires exact persisted matching sandbox results, exit zero, untruncated hashes and stopped proof. No step success completes an execution. Migration 0012 protects reservations, terminal history and lock release from unresolved sandbox jobs or active check reservations. Native Linux CI exercises actual successful/nonzero checks and owned-container cancellation; native Unix CI adds the Tester bridge and exact role denial. Local absent Docker and unavailable socket remain fail-closed.

## M5.3c — Active coordinator and operator stop

- Server starts one trusted dispatcher with a one-second fallback tick and SQLite global capacity/physical locks. Global runtime and the explicit local Linux Docker daemon/pinned image are checked before production claim; missing readiness leaves the queue enabled with a visible reason and no lock. The selected immutable provider/credential revisions are verified again at dispatch, and unavailable provider blocks the exact candidate. There is no host fallback or implicit image pull.
- Exact workers provision, initialize, advance and await real Agent/check supervisors, independently heartbeat the claim and request Stop at the configured run timeout or shutdown. Stop is an operator revision/idempotency-fenced durable STOPPING transition under the broker gate; the runtime monitors abort the exact owned job and drain before terminal settlement. Known-stopped idle BLOCKED/AWAITING_ACCEPTANCE can be retired immediately; unresolved runtime/sandbox/provisioning retains locks and capacity as INTERRUPTED. Only a known-stopped FAILED/STOPPED run releases all exact locks; Retry provisions new private workspace and historical paths remain untouched. No implicit restart retry or forced deletion.
- Required failure/optional dependency handling follows durable step state. Retry/Fix needing trusted classification/evidence remains blocked pending M6; final Verify Goal is deliberately BLOCKED, not COMPLETED, until the actual verification engine is wired. The final trusted verifier replaces this interim gate. Server shutdown stops dispatch and gives managed workers a bounded drain; uncertainty persists for reconciliation.
- Tests cover actual Git/SQLite fresh Retry, missing readiness/no claim, real missing-runtime failure, unknown launch retaining lock, and native Linux actual check-only workflow + operator stop (Docker success/cancellation proved). No real provider inference.

## M6a — Full candidate manifest and scope proof

- Provisioning hashes exact raw Git blobs while writing the private pinned worktree, records executable mode, path, implicit directories, base SHA, exact private bare identity and manager worktree pointer hash, and commits an immutable canonical baseline manifest with the provisioned repository. Migration 0014 protects baseline, artifact/evidence/criterion links and acceptance history. Existing runs without recorded baseline fail closed.
- The trusted candidate reader opens the exact approved VERIFYING attempt with all required predecessors passed and all runtime/sandbox stop proofs settled. It holds the shared broker gate across bounded full-root FD traversal and reauthorization, and validates private Git metadata before/after. It includes hidden/ignored/untracked bytes, paths, modes, and directories, excludes only the verified manager Git pointer, rejects links, aliases, unsupported entries, scope drift and limits. Canonical digest covers each sorted repository, approved base SHA and full manifest; source branch drift after claim cannot change the private raw baseline.
- A bounded hash-only scope artifact is written create-only through owner-checked no-follow directory handles, with opaque ID/size/hash and append-only scope-only diff evidence; it is not semantic criterion evidence or acceptance. No final completion or lock release is possible in this slice.
- Actual Git/SQLite tests cover multi-repo edits/additions/deletions/ignored-file/mode changes, pinned baseline stability with source drift, outside-scope and pointer/link tampering, immutable baseline and artifact digest checks.

### M6b — trusted final command evidence (in progress until acceptance gate)

The final Verify Goal step re-runs the union of required repository checks and
required command-criterion check IDs through the existing supervised Docker
broker, regardless of earlier workflow checks. The approved raw candidate is
rehashed before and after each check; the scoped snapshot digest must match
its exact projection. Only actual stopped results with matching stored job,
exit status, bounded output file sizes and SHA-256 can pass. Command artifacts
contain the approved argv hash, relative cwd, job/check IDs and output hashes,
not raw command output. All mapped command criteria link to the actual
check evidence; a failed or unproven check never freezes a passing digest.
The candidate digest binds the goal, workspace, mandatory attempts and exact
verified artifact hashes. Final acceptance remains explicitly blocked until
the operator acceptance and final completion predicates are implemented.

### M6c — structured advisory Reviewer

The manager captures the exact approved candidate before a reserved read-only
Reviewer launches, and rehashes it after actual process-group stop and bridge
drain. The strict bounded schema contains one assessment for every required
criterion, controlled rationale categories, and concrete approved file paths
with exact hashes. No arbitrary model prose, source bytes, credentials or host
paths enter the review artifacts. A non-matching rationale is a material
finding and blocks; missing or invalid evidence also blocks. A successful
Reviewer step is advisory only. The final verifier requires the latest passed
review attempt and matching workspace digest, revalidates immutable artifact
bytes and criterion links, includes it in the candidate digest, and refuses
required review criteria without matching assessment evidence. Operator
acceptance and the completion transaction remain separate.

### M6.2 — exact operator acceptance and completion

The final verifier recomputes the candidate digest from immutable scope,
command and review evidence, checks every mapped command criterion, and
revalidates owned output files and artifact hashes. Required semantic
criteria (including free-form diff expectations) and workflow-wide manual
acceptance enter AWAITING_ACCEPTANCE with stopped proof and retained repo
locks, releasing the execution slot. A separate read-only idle authority
rehashes candidate and evidence without opening writable tools. The
session-protected GET/POST acceptance endpoint exposes exact revision and
digest, pending criteria, retained worktrees and evidence identifiers;
opaque artifact downloads are verified, owner-confined attachments.
An operator decision binds the same revision, goal and candidate digest
with idempotent replay. Acceptance, manual criterion evidence, final step
PASS, task/execution completion, summary and exact lock release are one
transaction. Rejection records the immutable reason and leaves a blocked,
known-stopped execution with locks retained. No model response can accept.
Machine-only command criteria may complete without operator decision only
after the actual deterministic checks pass. Migration 0015 adds durable
acceptance, completion and post-acceptance evidence fences.

### M6.3a — explicit interrupted execution reconciliation

The recovery command uses the exact execution revision and durably
owned identities. Inspection returns blockers without modifying state.
A live or unknown Pi group remains uncertain; recovery never signals
a numeric PID recovered from disk. Only a verified absent owned group
can be retired. Sandbox interrupted phase is recorded before startup
changes status; PREPARING/SNAPSHOT_READY are proven pre-create, while
unknown create intent remains blocked. On Linux, a persisted full
container ID plus owner labels and name allow explicit removal of an
already stopped container, or explicit termination of that exact owned
container. Absence requires a successful trusted daemon list. No
container name or arbitrary command is accepted from the operator.
After all proof, retire the old execution/task STOPPED and release the
exact locks atomically; do not requeue or reuse its modified worktree.
Uncertain provisioning, processes, containers or lock identity retain
locks and capacity. Historical step attempts and evidence are preserved.

### M6.3b — bounded corrective repair and retry

An actual stopped nonzero check or structured material review failure can
consume a fix round only under the approved step's Fix policy, bounded by
the approved and general configuration. The manager starts the exact
designated Developer version with the same scoped typed tools and safe
criterion/check/finding evidence; invalid or unknown failures do not
authorize a repair. The old candidate digest is cleared and history is
retained. A successfully stopped repair starts a fresh full workflow
round, including mandatory checks and final verification. An explicit
rejection queues durable repair intent only where designated Agent and
budget permit; the old coordinator must drain and release its lease,
then SQLite atomically reserves an available slot and retains all
repository locks before starting FIXING. No new worktree or claim token.
The resumed worker conservatively uses the remaining wall-clock run
timeout including idle time, rather than resetting its timeout.

Retry is allowed only for trusted pre-prompt transport failure with real
stopped process evidence, no sandbox job and unchanged mutation baseline,
and the approved Retry policy. Attempts and exponential 2/4/8-second
backoff with bounded jitter are durable; old attempts are never reset.
The pinned Pi RPC exposes error text but no authenticated structured
HTTP status/Retry-After for provider failures; prompt-phase 429/5xx text
is deliberately not guessed from free text. Unknown or potentially
side-effecting failures remain blocked for operator action.

A confirmed correctable failure after the approved repair budget is exhausted
settles as FAILED with the stopped execution proof and intact history; unknown
or unproven failures remain blocked or interrupted. No additional repair or
criteria change is permitted.
Reducing the global fix-round budget atomically retires newly exhausted
waiting repair intents with their locks and history retained, so they cannot
starve an eligible repair or report a misleading slot wait.

Migration 0019 preserves all supervised runtime fences and permits the
synthetic repair only for the exact approved Developer, durable FIXING
intent, current bounded round and attempt 1. Launch/process/stop proof
remains mandatory; runtime repair can no longer be rejected by the old
Agent-only reservation trigger.

### M6.4 — explicit retained workspace cleanup and diagnostic retention

`POST /executions/{id}/cleanup` is an authenticated, CSRF/idempotency- and
execution-revision-fenced operator command. Only a known-stopped terminal
execution with no unsettled step/container or retained repository lock is
eligible. The server derives every workspace from the immutable approved
snapshot and verifies exact worktree and private bare-Git identities; paths
are never supplied by the caller. Clean-up inspection compares the raw tree
(including ignored/untracked files, modes and empty directories) with the
immutable provisioning baseline. A dirty tree returns `cleaned=false` and
its repository IDs unless `confirmDirty=true` is explicitly submitted with
the current revision. Ordinary owner-created files inside the private root
are inspected only by this trusted cleanup path; the agent/check/candidate
private-file constraints are unchanged. Links, foreign ownership, replaced
paths, special files, unsupported metadata and device crossings fail closed.

Migration 0020 persists a create-only cleanup intent before the exact root is
atomically detached under its own manager workspace parent. Resume after a
crash uses the same revision, request and recorded root identity; partial
removal cannot target the original source or another execution. A final
transaction marks the retained workspace rows REMOVED, updates the execution
revision and records audit/event and idempotency result. No Git checkout,
commit, reset, push or merge occurs; evidence, artifact and execution history
remain intact. A terminal run without a complete recorded owned workspace
or an uncertain partial provisioning path is not destructively cleaned.

One daily manager sweep applies the configured retention window (default 30
days) only to unreferenced, aged, owner-private opaque artifact diagnostic
files of known-stopped terminal executions without live jobs or locks. Any
artifact row (even if no evidence row references it), actual check outputs,
logs, evidence and unknown/link/foreign entries are preserved. No arbitrary
filesystem path or caller-controlled retention timestamp is exposed by HTTP.


### M7 — operator Web UI and durable read models

- Four operator routes use real authenticated generated contract clients for Projects, Tasks, Settings and Chat; server-owned revisions, scope, credentials and approval/acceptance remain authoritative. Task list/detail and project catalog provide bounded pagination/filtering; operator controls expose real phase, version, attempts, evidence, logs and recovery actions.
- The authenticated same-origin durable event stream replays through a fixed high-water, drains subsequent committed SQLite events, handles cursor gaps/oversize frames by resync, and rechecks session revocation. Client reconnect uses durable replay and fresh snapshots rather than inventing transitions. Keyboard/focus, text status labels, localization and theme are supported by the actual operator UI.
- The browser scenarios exercise real project/settings/catalog operations, bootstrap/refresh/navigation, persisted Goal revisions and gated approval, and Chat failure without scope bypass. See the exact [M7 pull request](https://github.com/minh-lb/ai-task-manager/pull/14) for checks, and the [acceptance evidence](ACCEPTANCE_EVIDENCE.md) for remaining gates.

### M8 — local npm distribution, offline backup, and measured readiness

Platform-native package candidates include the Rust server, static Next export,
trusted pinned Pi dependency bundle, local CLI and version/checksum manifest.
`atm start` remains foreground, with an authenticated owner-only per-instance
Unix socket for status/stop (no stale PID signal or HTTP shutdown). The same
manager shutdown signal closes live and not-yet-subscribed durable WS clients
before draining jobs. Offline backup requires singleton ownership and known
stopped/reconciled workers, checks current migration ledger/schema/integrity
and every referenced artifact, and stages a bounded private manifest bundle.
Restore verifies the bundle into a fresh root, applies supported migrations,
retains artifact/history and inert worktree bytes, disables copied dispatch, and
requires reentry of credentials unless explicitly backed up. No live physical
workspace identity is remapped.

The package-smoke matrix builds/install-tests actual native npm candidates on
Linux/macOS x64/arm64, without publishing. Native Unix control/actual artifact
proof and the release-built benchmark remain CI gates; writable execution stays
limited to the proven Linux Docker boundary. A preliminary debug local
HTTP/WS fixture baseline is recorded in `docs/benchmarks/2026-12-30-local-http-preview.json`
with actual p95 data and its executor-control limitation, not a final packaged
release claim. See [packaging](PACKAGING.md) for precise commands and caveats.

- FR-S03: explicit local Markdown/JSON download from the currently selected revision-matched execution summary; allowlisted Goal/evidence metadata, no raw artifacts or private workspace paths; recognizable pasted credentials are masked and Markdown encoded safely. No external send or provider request.
