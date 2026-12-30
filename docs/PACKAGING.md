# Platform-local npm package and native manager control

This milestone prepares release **candidates**. The `Package smoke (no publication)` workflow builds and tests one offline-installable npm tarball on each of Ubuntu Linux amd64/arm64 and macOS Intel/Apple Silicon. It uploads the package and SHA-256 sidecar as Actions artifacts only. No npm registry publication, GitHub Release, credentialed model call, auto-download or deployment is performed.

## Install a candidate from an Actions artifact

Require native platform Node 24.24.0 and Git 2.43+. Select the matching platform/architecture tarball and verify the SHA-256 sidecar (Linux `sha256sum -c <file>.sha256`, macOS `shasum -a 256 -c <file>.sha256`). Install directly without building or fetching Pi dependencies:

```sh
npm install --global --offline --ignore-scripts ./ai-task-manager-0.1.0-linux-x64.tgz
atm doctor
atm start
```

The package name is `@minh-lb/ai-task-manager` in the local tarball; no registry ownership or publication is assumed. `atm` and `ai-task-manager` are equivalent executable names. The package includes the native Rust server, static Next export, exact pinned Pi 1.12.0 and typebox dependencies bundled under the npm package, and trusted read/write bridge. Node remains an external prerequisite. The platform-specific package manifest binds the app version, platform, architecture, binary, static UI files, launcher code, trusted bridge, pinned lock and Pi entry. The CLI verifies checksums and rejects unsupported/tampered paths before starting; runtime startup never downloads code.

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
