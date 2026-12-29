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
