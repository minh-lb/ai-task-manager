# Implementation Plan — AI Task Manager

**Version:** 0.2 · **Status:** ready for staged implementation subject to M0 feasibility gates
**Baseline:** [SRS](SRS.md), [TDD](TDD.md), [SQLite schema](contracts/schema.sql), [Execution contract](contracts/EXECUTION_CONTRACT.md), [POC](../poc/README.md)

Goal: deliver production MVP, not migrate mock state blindly. Each milestone is a reviewable vertical slice; move on only after its gate passes. No fabricated test results. If actual Pi/runtime confinement differs from design, update design and get required decision before proceeding.

## 1. Delivery sequence

```mermaid
flowchart TD
 M0[ M0 Runtime and platform spike ] --> M1[ M1 Foundation and contracts ]
 M1 --> M2[ M2 Projects and settings ]
 M2 --> M3[ M3 Tasks and Goal approval ]
 M3 --> M4[ M4 Queue and workspace isolation ]
 M4 --> M5[ M5 Pi and Workflow ]
 M5 --> M6[ M6 Verification and recovery ]
 M6 --> M7[ M7 UI integration and Chat ]
 M7 --> M8[ M8 Release and acceptance ]
```

| ID | Deliverable / tasks | Exit gate |
|---|---|---|
| M0 | Pin Pi release and Node/Git/Rust/toolchain; inspect official RPC types and flags; minimal Rust subprocess handshake, prompt/settled, abort; prove trusted bridge disables default unsafe host tools and untrusted discovery; prove sandbox tool runner on Linux/macOS, scoped mounts, deny escapes/network/credentials, cancellation of descendants; Next static export served by Rust; decide supported platforms and package strategy. | Record exact versions, commands, sanitized traces, platform matrix, unsupported cases and architecture decision records. Fake and opt-in real fixture Pi smoke; security negative tests. Any failed security/compatibility gate blocks real execution. |
| M1 | Cargo/npm workspace, domain/application/infra/server crates, typed IDs/errors, Axum loopback session/bootstrap/CSRF, SQLx migration based on baseline schema, repositories/transactions/outbox, typed DTO/OpenAPI 3.1 and TS generation (including routes and fields in Execution contract), test harness, CI skeleton. | DB fresh/migration/rollback safety, REST contract fixtures, unauthorized origin/host/CSRF rejected, tests green. No real provider calls from CI. |
| M2 | Project/repo CRUD/archive, canonical root/common-dir validation, per-repo checks/branch defaults; Agent/Workflow immutable versions, DAG validation, settings and write-only secret store; template defaults. | Multi-repo ownership, dup paths, invalid Git dirs, archive active resources, valid graph/negative cycle/unknown agents/final verifier; config persists. AC-01, relevant AC-05, AC-10. |
| M3 | Task create/filter/detail; async generation/revision jobs via read-only adapter (mock first then tested Pi), structured Goal validation, stable canonical hash, version/revision history, explicit approval transaction + queue, scope revision gate, pinned material envelope including base SHA and drift detection. | No Run/write before approval through all entrypoints; stale approve conflict; current version hash; generation fail/retry, approval idempotency, old version locked; persist/restart. AC-02–04. |
| M4 | Durable SQLite queue, capacity/priority/aging, claim and all-or-none repo locks; Git workspace saga with safe provision/rollback/cleanup, sandbox broker, resource limits, safe path canonicalization and checks. | Parallel claims cannot exceed slots/duplicate repo lock; fixture two repos one task, dirty original unchanged; provision fail 2nd rollback; symlink/out-of-scope deny, missing sandbox blocks. AC-06, AC-11. |
| M5 | Pi JSONL adapter, typed session events, private context, step execution DAG, normalized single agent path, cancellation, workflow snapshots, logs/outbox WS replay, mock and real contract integration. | Fake fixtures cover split frames, response ID, ack versus settled, timeout, unexpected exit, retry/race; workflow one Task, steps ordered, snapshot immutable. Smoke on selected pinned Pi with explicit user test credential. AC-05, first AC-07. |
| M6 | Evidence/artifact storage+hashes, trusted command/diff verifier, reviewer mapping, required criteria gate, auto-fix budget/backoff, manual acceptance, terminal summary; stop and crash reconciliation, fresh execution retry (no old workspace reuse), cleanup and retention. | Fail, missing/stale evidence and changed digest never complete; required all-pass + exact acceptance completes; budget exhausted fail; process kill/restart not duplicate, locks held until proven exit. AC-07–09. |
| M7 | Implement four-menu Next UI against generated client (POC layout), task wizard/Goal drawer/step/evidence/logs, project repo forms, settings, read-only chat session, event replay/reconnect, localization/theme/accessibility. | Playwright positive + negative flows; no mock status mutation; backend truth after refresh/reconnect; keyboard/focus and status labels; chat can't bypass scope or approve. AC-01–11 end-to-end. |
| M8 | CLI npm + native binaries + static assets, install/doctor/start/status/stop, migration backup/restore, platform smoke, performance benchmark, logs redaction/retention/export if included, final docs and evidence manifest. | All mandatory FR/NFR and AC-01–12 verified; release candidates on claimed macOS/Linux platform matrix, real Pi fixture smoke authorized, vulnerabilities/critical defects resolved; document remaining optional items. |

M0 intentionally before writing production runtime code: Pi protocol and tool confinement are technical risk gates. M1–M3 can use fake runtime adapter for development, but no production release can skip M0. No arbitrary time estimate without confirming scope and environment. MVP supports serial steps and sequential fix loop; parallelism between Tasks only. No SaaS, Redis, remote runner or automatic push/merge.

## 2. Work breakdown and tests

One PR per milestone or smaller logically complete change. For each issue, define requirement IDs, paths, tests, acceptance condition and dependency. Example title format: [ATM-M3-01] Implement Goal approval gate. Use feature branches, PR review, squash merge after required checks; don't merge unreviewed implementation. Add living implementation notes if deviation needed; update SRS/TDD and contracts rather than silently changing rules.

| Case | Test layers and expected |
|---|---|
| T-01 Multi-repo | Integration + E2E: frontend/backend/docs, choose first two; actual scope verifies exactly two, project switch clears list, foreign repo ID rejected; no access to docs; project create/edit/archive and repository archive active references rejected, history intact. |
| T-02 Proposal only | Domain/API/fake Pi: invalid/malformed proposed goal errors; read capability only; Run/Retry/Workflow shortcut before approve -> deny; no writer created. |
| T-03 Goal versions | API integration: request revision and edit append versions; stale version/hash/revision -> 409; concurrent approval with same key returns one queue row; agent caller unauthorized. |
| T-04 Scope change | Stop active, wait runner exit, append new version, old evidence historized, current new unapproved; no dispatch. Restart generation -> previous draft or DRAFT. |
| T-05 Workflow | Domain/E2E: one Task, ordered Developer/Reviewer/Tester + Verify Goal; single agent still Verify; invalid DAG/references fail; edit workflow during execution no effect. |
| T-06 Capacity/locks | SQLite concurrent transactions queue 4 with limit 3; lock same physical Git repo from distinct Projects; partial provisioning failure undo safely; dirty main unaffected; repo/lock remains on uncertain stop. |
| T-07 Pi lifecycle | Fake subprocess records split on LF, Unicode delimiter content safe, interleaved events, command ID, ack and agent_end not settled; fake unsupported disposition/exit/timeout; process cancellation and restart reject duplicate. Real permitted fixture smoke verifies version behavior. |
| T-08 Verify/fix | Reviewer self-report pass + test nonzero => not Completed; missing or wrong-digest artifact -> blocked/fail; max 5 fix rounds (configured) then Failed; transient retry budget separate; rerun checks after repair. |
| T-09 Completion/manual | Required criteria evidence same goal/workspace digest; manual accept exact digest and current run, stale rejection; completed only all pass; negative agent attempts status mutation. Summary maps Goal/repo/base/branch/steps/checks. |
| T-10 Chat/settings | Persist theme/provider refs/concurrency and chats, no key readback/logs, chat read-only; cancel works, unrelated repo unavailable. Optional report export safe. |
| T-11 Security | Host/Origin/CSRF/session fails, broker token cannot approve, tool file/symlink/path race escapes denied, untrusted repo extension/config not executed, sandbox no host creds/socket/network, missing sandbox no real run, no remote push/merge/deploy, secret redaction. |
| T-12 Packaging/recovery/perf | Platform doctor/install/start/stop/restore, schema migration, interrupted execution retains lock and permits new run only after reconcile, 1000 seeded tasks p95 list/event targets measured with fake runtime. |
| T-13 UI resilience | Restart/reconnect after approval and during execution, cursor replay/gap/dedup/resync, slow WS client never stalls Pi stdout, error states, list search/filters and cursor pagination, mobile/min width, keyboard focus and labels. |

Use deterministic fake clock/adapter for unit tests; real SQLite temp file for concurrent transactions/restart; sandbox fixture with non-sensitive synthetic contents. Tests should not use real user repository path or production credentials. Playwright: one scenario per file, explicit steps/expected, keep screenshots/video of test fixture, hide secrets. Add test for every new behavior and regression. Security/cancellation cannot be tested only with mocked adapter.

### Additional negative acceptance gates

| Case | Milestone / requirement | Expected result |
|---|---|---|
| T-14 | M3/M4 FR-T04,T06,T08; FR-E01,E02 | Approval binds version/hash/material including base commit. Advance local branch, replace canonical root or change provider/check after approval => no provision; old approval not reused. Concurrent generate/revise jobs one winner; late result after cancellation ignored. |
| T-15 | M4/M6 FR-E01,E05,E07 | Manual queue disabled until Run; automatic claim all-or-none; starvation aging, capacity reduction, uncertain INTERRUPTED holds lock and slot; idle acceptance releases slot but not repo ownership; repair waits for slot. Retry from approved base only after verified exit. |
| T-16 | M6 FR-V01,V02,V05,V06 | Unmapped mandatory repo check fails => not Completed. Reviewer says Pass without corroboration => no command Pass; semantic manual review requires operator evidence. Frozen candidate changes after manual approval => invalidate decision. Verify Goal can pass atomically without depending on itself. |
| T-17 | M4/M6 FR-E04,E09; NFR-02,NFR-05 | Check digest includes ignored/untracked changes/mode/deletions; prefix/symlink/hardlink escape denied, missing/truncated required evidence blocks; cleanup never erases external path or referenced artifact. |
| T-18 | M1/M7 FR-S01,S02,C01; NFR-01 | Reload restores authorized session+CSRF, expired session rejected; foreign origin/provider credential read denied; provider edits revisioned, archived config blocked, chat job one-at-a-time and read-only. |
| T-19 | M2/M5/M7 FR-A01,A02,W01,W02,V03 | Workflow requires final gate reaches all mandatory steps; required cannot depend on skipped optional; stale agent/skill/policy/version rejected; UI shows approval material/allowed actions and never claims completion from progress. |

## 3. Requirements traceability

| SRS | Implementation milestone(s) | Acceptance cases |
|---|---|---|
| FR-P01, FR-P02, FR-P03, FR-P04, FR-P05 | M2,M4,M7 | T-01,T-06,T-14 |
| FR-T01, FR-T02, FR-T03, FR-T04, FR-T05, FR-T06, FR-T07, FR-T08, FR-T09, FR-T10 | M3,M4,M6,M7 | T-01,T-02,T-03,T-04,T-07,T-13,T-14 |
| FR-A01, FR-A02 | M0,M2,M5 | T-05,T-07,T-11,T-19 |
| FR-W01, FR-W02, FR-W03, FR-W04, FR-W05, FR-W06 | M2,M5,M6,M7 | T-05,T-08,T-09,T-19 |
| FR-E01, FR-E02, FR-E03, FR-E04, FR-E05, FR-E06, FR-E07, FR-E08, FR-E09 | M4,M5,M6 | T-06,T-07,T-11,T-12,T-13,T-15,T-17 |
| FR-V01, FR-V02, FR-V03, FR-V04, FR-V05, FR-V06, FR-V07 | M6,M7 | T-08,T-09,T-16,T-17 |
| FR-C01, FR-S01, FR-S02 | M2,M7,M8 | T-10,T-11,T-12,T-18 |
| FR-S03 (optional) | M8 | T-10 or explicit deferred |
| NFR-01, NFR-02 | M0,M1,M4,M6,M7 | T-11,T-17,T-18 |
| NFR-03, NFR-04 | M1,M3,M5,M6,M8 | T-03,T-07,T-08,T-12,T-13,T-15,T-16 |
| NFR-05 | M0,M4,M6 | T-06,T-11,T-17 |
| NFR-06 | M7 | T-13,T-19 |
| NFR-07 (target) | M8 | T-12 |
| NFR-08, NFR-09 | M0,M1,M8 | T-12 |

Every SRS acceptance group AC-01–AC-12 corresponds to T-01–T-12; T-13 extends UI/realtime recovery. Additional regression gates T-14–T-19 above refine existing requirements, not new FRs. Trace individual FR IDs in test metadata and PR title/body; range grouping in this table is not an assertion that each test already exists. Implementation is recorded in the [milestone ledger](IMPLEMENTATION_NOTES.md) and [release-candidate acceptance evidence](ACCEPTANCE_EVIDENCE.md). Use the exact PR head and hosted workflow outcomes instead of treating planned test coverage as proof. Re-run the documented checks for every changed candidate; do not confuse conditional local test entrypoints with executed native sandbox or platform smoke.

## 4. Commands and CI contract

Establish in M1 and maintain on every milestone:
```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm ci
npm run lint
npm run typecheck
npm run test
npm run build
npm run test:e2e
python3 docs/contracts/check_schema.py
python3 docs/contracts/check_traceability.py
node --test poc/tests/goal-workflow.test.cjs
```
Commands are proposed project script contracts until scaffold exists. Cargo and npm commands run repository root with workspace scripts. CI jobs parallel fmt/clippy/tests, frontend lint/typecheck/unit/build, schema and contract checks; E2E on build artifacts; platform smoke on supported targets. Real provider smoke separate opt-in job, with approved fixture/config, never secrets in logs. Upload sanitized test reports/video/screenshots on PR where useful; failing required check blocks merge.

## 5. Definition of Done per implementation issue

- Scope matches SRS/TDD, acceptance criteria explicit; no unrelated feature or policy weakening.
- Domain invariants tested; code review and negative tests for state/security paths.
- Required unit/integration/E2E/CI pass and evidence recorded; verify actual backend result, not agent self-report.
- Docs and generated API types updated; no secrets/production data committed.
- Migrations tested against clean and previous schema; recovery/no data loss documented.
- If a gap remains, record blocker, affected FR/AC and responsible decision; do not mark Complete.

## 6. Release gates and decisions to confirm

Before M0 sign-off, record exact Pi/Node/Git/Rust/Next versions, trusted bridge flags/API, supported runtime sandbox platform, install packaging and provider credentials/data-flow. Design default sandbox requires a local Docker-compatible runner; if unacceptable choose and prove alternative before implementation, not fallback raw host shell. Before M8 sign-off: verify full production app uses real Pi, real SQLite, actual Git fixture and enforced sandbox; final state machine and evidence gate; supported platform matrix; backup/restore; release artifact smoke; performance results with hardware baseline. Operator approval must be separate from provider/model output. Document any optional deferred items, measured NFR-07 targets, unresolved risks and limitations. Do not claim full production readiness based on static POC or sample backend alone.
