# Platform-local npm package and native manager control

This milestone prepares release **candidates**. The `Package smoke (no publication)` workflow builds and tests one offline-installable npm tarball on each of Ubuntu Linux amd64/arm64 and macOS Intel/Apple Silicon. It uploads the package and SHA-256 sidecar as Actions artifacts only. No npm registry publication, GitHub Release, credentialed model call, auto-download or deployment is performed.

## Install a candidate from an Actions artifact

Require native platform Node 24.24.0 and Git 2.43+. Select the matching platform/architecture tarball and verify the SHA-256 sidecar (Linux `sha256sum -c <file>.sha256`, macOS `shasum -a 256 -c <file>.sha256`). Install directly without building or fetching Pi dependencies:

```sh
(umask 022; npm install --global --offline --ignore-scripts ./ai-task-manager-0.1.0-linux-x64.tgz)
atm doctor
atm start
```

npm extracts files using the installer umask; the subshell above ensures that the package is not installed group/world-writable under permissive system defaults. Keep runtime manifest checks enabled.

The package name is `@minh-lb/ai-task-manager` in the local tarball; candidates are marked private to prevent accidental registry publication. No registry ownership or publication is assumed. `atm` and `ai-task-manager` are equivalent executable names. The package includes the native Rust server, static Next export, exact pinned Pi 1.12.0 and typebox dependencies bundled under the npm package, and trusted read/write bridge. Node remains an external prerequisite. The canonical Node executable must be an ordinary executable without group or world write permission and must report the exact pinned version in a cleared environment. If `atm doctor` reports an unsafe Node executable, install Node 24.24.0 from a trusted distribution or ask the administrator to secure the owned installation; the launcher never changes Node permissions or silently substitutes a binary. The platform-specific package manifest binds the app version, platform, architecture, binary, static UI files, launcher code, trusted bridge, pinned lock and Pi entry. The CLI verifies checksums and rejects unsupported/tampered paths before starting; runtime startup never downloads code.

Writable campaign execution requires the already-proven **local Linux** Docker socket and pinned offline image. `atm doctor` reports missing Docker or image as execution-limited, not a fake working runner. macOS packages support local UI and scoped read-only Goal/Chat subject to configured provider; writable workflow dispatch remains unavailable because a macOS host/VM sandbox has not been proven. Windows is unsupported. Actual provider inference requires separately authorized credentials and is not tested by package smoke.

## Start, status, stop

```sh
atm start [--data-dir DIR] [--port PORT]
atm status [--data-dir DIR]
atm stop [--data-dir DIR]
atm doctor [--json]
atm skill list
atm skill import /path/to/skill.md --trust
```

Default data directory is `$XDG_DATA_HOME/ai-task-manager` or `~/.local/share/ai-task-manager` on Linux, and `~/Library/Application Support/AI Task Manager` on macOS. Start is a foreground manager; its one-time loopback URL contains a private browser bootstrap fragment (do not share it). `status` prints only the loopback address and stopping state, not the bootstrap/control token. `stop` requests graceful shutdown using an authenticated per-instance Unix socket and waits for actual endpoint removal. The socket/descriptor are owner-only, live behind the singleton data-directory lock, and no stale PID is signalled. Wrong token, unsafe endpoint path, unknown action, missing state or unconfirmed shutdown fail closed. Ctrl-C still stops the exact foreground child. Durable execution recovery continues to hold locks when runtime termination cannot be verified.

## Verify package locally from trusted source

```sh
npm ci
npm run build
cargo build --release --locked -p atm-server
node scripts/package-platform.mjs artifacts/packages target/release/atm-server apps/web/out
node scripts/smoke-package.mjs artifacts/packages/*.tgz
```

Native CI installs the package into a fresh isolated npm prefix with an empty cache and offline mode. It verifies checksum/doctor, starts the actual native backend, checks static CSP and authenticated bootstrap, verifies singleton ownership, writes a synthetic SQLite project, stops through the private control socket, restarts and rereads that project. Real Unix socket tests are explicitly enabled on the hosted native matrix; local code sandboxes may deny Unix bind and do not count as native control proof. No developer repository or actual provider credential is touched.

## Offline backup and fresh restore

Stop the manager and resolve uncertain executions/jobs before creating an archive:

```sh
atm stop
atm backup ~/Backups/atm-2027-01-01
atm restore ~/Backups/atm-2027-01-01 --data-dir ~/restored-atm
atm start --data-dir ~/restored-atm
```

The backup is a newly created owner-private directory bundle, not an upload or an overwrite. It contains a consistent SQLite `VACUUM INTO` snapshot, manifest with SHA-256 and byte sizes, existing immutable evidence/artifact/check output/log data, and retained managed workspace bytes (including Git metadata) as historical content. A source singleton lock, current known migration ledger/checksum/schema, FK/integrity checks and absence of active or uncertain executions/jobs/container/locks are mandatory. Unsupported links, unsafe ownership, device crossings, unbounded data, missing referenced evidence and pending filesystem cleanup fail closed. No provider or user source repository is contacted. Archive staging finalizes with a no-replace atomic rename only after validation.

By default credential files are **excluded**; restored provider credentials become unconfigured and need explicit reentry. Use `atm backup DEST --include-credentials` only when intentionally storing an unencrypted, owner-private credential backup, and never upload/share that bundle. Restore verifies every manifest entry against the bytes, validates migration checksums, applies supported missing migrations to the staged copy only, reruns schema/integrity and evidence checks, then commits a **fresh** data directory. It never overwrites an existing target or edits the original source.

Restored queues are disabled until an explicit Run (revalidation still applies). Historical worktree identities/absolute paths are **not** rebound to new filesystem inodes; copied worktrees are inert exports under `restored-workspaces/current` (earlier inert exports under `previous`), and their old execution rows are marked cleanup-needed while original identities/history remain intact. They are not mounted, executed, or removed through active-run workspace tools. New work uses a fresh approved execution. `restore-info.json` records disabled queue entries, credentials and inert-copy status. The archive does not include transient Pi sessions/read snapshots/dispatch probes/lock files/bootstrap or control state. The package smoke verifies a stopped offline backup, rejects an active manager backup, restores to a new root and rereads a real synthetic project.

## Native performance baseline (AC-12 / optional NFR-07 target)

The Linux x64 package job runs `node scripts/benchmark-local.mjs target/release/atm-server artifacts/packages/benchmark.json`. It creates an isolated local Git fixture and 1,000 real HTTP-created draft tasks via the Rust/SQLite API; no Goal generation or remote provider occurs. After warm-up it validates pagination and times 100 list and 100 project/status/search filter calls, then times 20 actual task-created events from HTTP submission to matching authenticated durable WebSocket event. The JSON artifact records hardware, build, node version, dataset, p50/p95/max timings, process RSS and CPU sample delta, and whether the proposed 300ms/1s targets were met. It also checks graceful shutdown with an event subscriber still open. Correctness, authentication and shutdown failures fail the job; the proposed performance targets are reported, not silently treated as universal guarantees. This measures backend local HTTP/WS, not browser rendering, LLM inference or sandbox cancellation latency. No benchmark result should be asserted until the actual final package job emits it.

A [preliminary measured local HTTP/WS fixture baseline](benchmarks/2026-12-30-local-http-preview.json) used Rust 1.99 debug with the integrated backend and real SQLite/WS. List p95 108.46ms, filter p95 146.35ms, WS p95 641.83ms, RSS peak 24MiB, and shutdown with an open subscriber passed. The executor denied private Unix socket bind, so this explicitly test-only run omitted the control listener and is **not** the actual packaged release benchmark; both list/filter maxima exceeded the proposed p95 target. The final native package job must measure its own real server.
