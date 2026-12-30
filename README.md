# AI Task Manager

A local, single-user task orchestrator for Pi Agent. Projects group multiple Git repositories. An AI-generated Goal is reviewed and approved before a selected workflow can execute.

- [Software Requirements Specification](docs/SRS.md)
- [Technical Design Document](docs/TDD.md)
- [Implementation Plan](docs/IMPLEMENTATION_PLAN.md)
- [Execution and integration contract](docs/contracts/EXECUTION_CONTRACT.md)
- [SQLite schema contract](docs/contracts/schema.sql)
- [Interactive UI proof of concept](poc/README.md)
- [Native package candidates, CLI, backup/restore and benchmark](docs/PACKAGING.md)

## Run the POC

```sh
python3 -m http.server 8080 --bind 127.0.0.1 --directory poc
```

Open http://127.0.0.1:8080. The POC uses browser-local mock data and does not run Pi, Git commands or model calls.

## Verify the POC

```sh
node --check poc/app.js
node --test poc/tests/goal-workflow.test.cjs
```

The production application connects Projects, Tasks, Chat and Settings to the real local backend, including immutable Goal approval, scoped Git workspaces, supervised workflow execution, exact evidence/acceptance, recovery and retained workspace cleanup. Read-only Goal/Chat requires the pinned Pi runtime and explicitly configured provider credentials. Writable workflow execution requires the proven local Linux Docker boundary; macOS remains read-only for model interactions. See the package-candidate workflow and limitations before treating an artifact as release-ready.

Verify the design schema and requirement coverage with `python3 docs/contracts/check_schema.py` and `python3 docs/contracts/check_traceability.py`. GitHub Actions verifies the design, native Rust targets and web browser tests, including the Linux Docker boundary and pinned Pi fixtures.

## Native npm package candidates

The package workflow builds offline-installable native candidates on Linux/macOS x64/arm64 and uploads verified tarballs as GitHub Actions artifacts when checks pass. It does not publish to npm or create a public release. Download the matching successful artifact, verify its SHA-256 sidecar, then install locally (Node 24.24.0 and Git 2.43+ required):

```sh
(umask 022; npm install --global --offline --ignore-scripts ./ai-task-manager-0.1.0-linux-x64.tgz)
atm doctor
atm start
```

The manager runs in the foreground; `atm status`, `atm stop`, `atm backup` and `atm restore` use the documented private control/offline data paths. See [platform packaging](docs/PACKAGING.md) for exact commands, backup safety and platform limits.

## Run the development backend and UI

The production workspace is separate from the static POC. This starts a local Rust/Axum + SQLite service and the production Next.js UI. The default server does not start Pi or use a provider credential.

Requirements: Rust 1.101.0, Node 24.24.0, npm, Git 2.43+ (see [M0 ADR](docs/adr/0001-m0-runtime.md)).

```sh
npm ci
npm run build
cargo run --locked -p atm-server -- --web-dir apps/web/out
```

Open the one-time loopback URL printed by the server (keep the fragment private). Default data path: XDG data directory / `ai-task-manager` on Linux, `~/Library/Application Support/AI Task Manager` on macOS. Use `--data-dir` with a private directory for development; `--port` optionally fixes the loopback port. Ctrl-C stops the server. No login, remote runner or model call is required by default.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
npm run lint
npm run typecheck
npm test
npm run build
cargo build --locked -p atm-server
npx playwright install chromium --only-shell
npm run test:e2e
```

Generate the live API schema and client types (only implemented routes are advertised):

```sh
cargo run --locked --quiet -p atm-server -- --openapi > docs/contracts/openapi.json
npm run generate:api
```

## Enable read-only Goal generation (development preview)

The service uses Node 24.24.0 and the separately locked Pi runtime. From the trusted checkout:

```sh
npm ci --prefix runtime/pi
cargo run --locked -p atm-server -- \
  --web-dir apps/web/out \
  --pi-runtime "$(pwd)/runtime/pi" \
  --pi-node "$(command -v node)"
```

Configure an allowed provider, model, API credential and Agent through the authenticated local settings API. Provider credentials are write-only; never put keys in command-line arguments or source code. Without the explicit runtime paths and a configured selected provider, real Goal generation is unavailable. The runtime uses a scoped read-only bridge over private Unix IPC, bound to the exact committed materials. Goal generation itself is read-only and never approves Goals or executes Tasks; an explicitly approved workflow may run separately on a supported Linux sandbox. The explicit development-only `--dev-fake-goals` switch cannot be combined with the real runtime and creates nonapprovable fixture proposals.

Local or hosted synthetic loopback tests verify RPC framing, private launcher and scoped bridge behavior; they are not an authorized real-provider smoke test. Native package candidates remain subject to their exact CI and real-provider acceptance gates. Do not treat a local fixture or an unverified artifact as a production release.

## Read-only Chat API (development preview)

The authenticated backend supports listing/creating scoped Chat sessions, paginated message history, asynchronous send and cancel, and job status through the existing jobs endpoint. Session project, repositories (including physical identity and branch) and Agent version are immutable; changing scope creates a new session. Every message pins selected committed Git content, uses only read/list tools (including when the selected Agent is a Developer), and cannot modify Tasks or approve Goals. The shared read-only runtime cap applies to Chat and Goal proposals. Real messaging needs the trusted runtime and selected configured provider credential. The browser Chat experience uses the same authenticated read-only session and persisted message jobs.
