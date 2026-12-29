# ADR 0001 — M0 runtime feasibility

Status: **M0 spike; real execution still disabled**. See the acceptance ledger in the PR and CI. This is deliberately separate from the production modules.

## Pins and decision

- Pi: `@earendil-works/pi-coding-agent@1.12.0` (upstream tag [v1.12.0](https://github.com/earendil-works/pi/tree/v1.12.0)); Node 24.24.0, Rust 1.101.0, Git >= 2.43. Exact transitive npm and Cargo dependencies in the spike locks.
- Next 16.5.3, React/React DOM 19.3.1, static export. One Rust process will serve the exported UI. Axum/SQLx/Tokio production foundation in M1; no Next server nor Redis required.
- Docker-compatible Linux tool sandbox: test image `alpine:3.23.2@sha256:865b95f46d98cf867a156fe4a135ad3fe50d2056aa3f25ed31662dff6da4eb62` (multi-arch index digest). Docker itself is a trusted prerequisite. Do not mount the Docker socket in a tool job. Production image and dependency cache are separate decisions in M4, not this tiny Alpine fixture.

## Actual protocol and restrictions

The tagged [CLI](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/cli.md), [RPC](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/rpc.md), [RPC commands](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/rpc-commands.md) and [extensions](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/extensions.md) are the integration source, not moving main.

Launch in an empty private CWD and manager-generated agent directory, with no inherited ambient credentials, no discovery, `--no-session --no-builtin-tools --no-extensions --no-mcp --no-skills --no-prompt-templates --no-themes --no-context-files`, explicitly load only the trusted bridge and exact tools. Do not expose raw RPC (including its bash command) to any model/tool. Never let repository-controlled project settings, model commands or extension code load. Manager builds credential/config from authorized provider only. A model-provider endpoint is trusted for the selected request; external provider smoke requires explicit test credentials. Pi process itself is trusted, not sandboxed untrusted extension code.

The Rust probe splits strict LF JSON objects, bounds records, correlates responses, requires prompt disposition started **and** agent_settled, retrieves a deterministic fixture response, aborts an in-flight request and checks idle/exit. It invokes the installed Pi against a credential-free Python loopback fixture, which asserts the exact declared tool and sees the tool result; malicious discovery sentinels are checked. This is not real model inference or production authorization. The minimal extension returns a constant, not filesystem capability. The production broker will implement scoped read/write and sandbox execution in M4/M5; fail closed if unavailable. The static export smoke is one fixed route, not a production HTTP server.

## Sandbox and platform matrix

Ubuntu x64/arm64 CI: Docker test must show only a manager-owned subdirectory is writable, selected readonly input is readable, no access to sibling sentinel, read-only root, nonroot/capability drop/no-new-privileges, network namespace with only loopback, no socket, link/replaced-path validation and container termination before unlock. Test preflight runs against a quiescent, owner-controlled fixture: does not prove production TOCTOU resistance with concurrent writers. M4 must enforce private ownership and no live writer during mounting, no symlink/hardlink escape or use race-resistant handles and retest the real broker.

macOS Intel/Apple Silicon CI: Pi and Next smoke; hosted runners do not prove Docker Desktop or another local VM sandbox. Do not enable macOS real execution until native host+Linux VM mount/network/cancellation checks pass. Native-only macOS commands remain blocked without an equivalent proven sandbox. Windows is unsupported. Local cloud has no Docker daemon, so Linux Docker evidence comes from hosted CI, not the local fixture. M8 must repeat platform tests on release artifacts.

## Reproducible commands

From `spikes/m0`:
```sh
npm ci --no-audit --no-fund
cargo +1.101.0 fmt -- --check
cargo +1.101.0 clippy --locked --all-targets -- -D warnings
cargo +1.101.0 test --locked
cargo +1.101.0 build --locked
python3 smoke_rpc.py
NEXT_TELEMETRY_DISABLED=1 npm run build
python3 smoke_static.py
# Requires local Docker-compatible daemon; uses synthetic fixture only.
python3 smoke_sandbox.py
```

No real provider or operator's working repositories are contacted. See the historical M0 workflow runs for exact runners and pass/fail. M2a integrates the same M0 checks into the Verify code native matrix; the Linux Docker and macOS runtime scope are unchanged. The first milestone permits M1–M3 development with a fake adapter; real write access remains disabled until M4 broker, M5 actual provider smoke, and platform-specific verification gates. A failing security check blocks that platform; no fallback host shell.
