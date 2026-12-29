# AI Task Manager

A local, single-user task orchestrator for Pi Agent. Projects group multiple Git repositories. An AI-generated Goal is reviewed and approved before a selected workflow can execute.

- [Software Requirements Specification](docs/SRS.md)
- [Technical Design Document](docs/TDD.md)
- [Implementation Plan](docs/IMPLEMENTATION_PLAN.md)
- [Execution and integration contract](docs/contracts/EXECUTION_CONTRACT.md)
- [SQLite schema contract](docs/contracts/schema.sql)
- [Interactive UI proof of concept](poc/README.md)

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

The production foundation is implemented at M1; business operations and Agent execution are not yet enabled. See SRS, TDD and Implementation Plan for the full contract. The initial technical spike must validate the pinned Pi RPC version and actual sandbox boundary before enabling real execution.

Verify the design schema and requirement coverage with `python3 docs/contracts/check_schema.py` and `python3 docs/contracts/check_traceability.py`. The documentation CI runs these and the POC checks; production runtime remains unimplemented.

## Run the production foundation (M1)

The production workspace is separate from the static POC. This milestone starts a real local Rust/Axum + SQLite service and Next.js shell; business operations and Agent execution are not enabled yet.

Requirements: Rust 1.101.0, Node 24.24.0, npm, Git 2.43+ (see [M0 ADR](docs/adr/0001-m0-runtime.md)).

```sh
npm ci
npm run build
cargo run --locked -p atm-server -- --web-dir apps/web/out
```

Open the one-time loopback URL printed by the server (keep the fragment private). Default data path: XDG data directory / `ai-task-manager` on Linux, `~/Library/Application Support/AI Task Manager` on macOS. Use `--data-dir` with a private directory for development; `--port` optionally fixes the loopback port. Ctrl-C stops the server. No login, remote runner or model call is required for the foundation.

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
