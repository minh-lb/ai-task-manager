# M7 execution read and event stream wire details

All routes below use the existing local operator session and same-origin Host guard.
Read models are database snapshots; they do not start, approve, reconcile, or
complete an execution. Mutations remain on the existing revision/idempotency/CSRF
protected HTTP routes. Artifact content is obtained only from the existing
`GET /api/v1/artifacts/{id}` opaque-ID, digest-verified attachment endpoint.

- `GET /api/v1/tasks/{id}/executions?after=&limit=`: newest run first,
  `nextCursor` is a run number to pass as `after`; 0 is the first page.
  Queue position counts enabled, ready tasks in the scheduler's aged
  priority/FIFO ordering. It is not an ETA or guarantee that a task can claim:
  the repository lock, capacity, approval and actual preflight still apply.
  The latest persisted Goal generation/revision job is included as
  `latestGoalJob` using the existing safe GoalJob projection, so failed jobs
  can be recovered after refresh without exposing raw request data.
- `GET /api/v1/executions/{id}`, `/steps`, `/summary`: persisted immutable
  Goal/run identity and current revision, ordered attempts by fix round then
  approved topological order and attempt; repository base/branch/workspace
  state, required-check and evidence metadata. Progress counts passed latest
  required steps of the current fix round; 100 requires Completed.
- `GET /api/v1/steps/{id}/evidence`, `GET /api/v1/evidence/{id}`:
  metadata, criterion links, source, artifact ID, SHA and size only.
  Historical evidence is not new approval; acceptance still checks the
  frozen current workspace digest.
- `GET /api/v1/executions/{id}/logs?after=&limit=`: committed lifecycle event
  metadata only (sequence, type, UTC time, linked step and revision).
  No raw provider/sandbox stdout, arbitrary file paths, event payloads or
  runtime tokens are exposed as logs.

History and log limits are 1–100 (default 50). A null next cursor means this
page exhausted the current snapshot; when polling logs, use the last seen seq.

## Persisted realtime outbox

Connect to `ws://<same-origin-host>/api/v1/events/ws` (or `wss:` under HTTPS).
The operator cookie and explicit exact Origin are required. Within five seconds
the client sends the sole permitted text request:

```json
{"type":"subscribe","after":42}
```

Server frames:

- `{"type":"subscribed","highWater":53}` establishes the fixed replay boundary.
- `{"type":"event","event":{...}}` contains one existing HTTP EventResponse.
  Sequences are ordered; clients deduplicate by seq.
- `{"type":"ready","cursor":53}` means the replay boundary is drained.
  Later events are pulled from the committed outbox in sequence, so writes
  during replay cannot be lost.
- `{"type":"heartbeat","cursor":53}` and a WebSocket ping every 20 seconds;
  missing pong closes the connection.
- `{"type":"resync_required"}` followed by closure when cursor/replay gap,
  excessive backlog, or bounded send constraints prevent reliable delivery.
  If a stalled consumer cannot receive that frame it is disconnected anyway.

The browser reconnects using its last applied sequence, uses HTTP event replay
for gaps, and takes a fresh HTTP snapshot on resync. No WebSocket mutations or
second subscription are accepted. The stream revalidates the operator session
before each committed page, so logout/expiry stop delivery. At most eight
streams, 32 events per batch, 4,096 events of backlog, 256 KiB per outgoing
frame, two-second send deadlines and 500 ms polling keep the socket independent
of manager/worker output and bounded; no Pi or task producer waits for a client.
