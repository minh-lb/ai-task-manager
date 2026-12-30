# Release-candidate acceptance evidence

This is an evidence index, not a declaration that every production acceptance
gate is closed. Check the exact final PR head, jobs and artifacts before
promoting any candidate. The SRS and implementation-plan acceptance criteria
remain authoritative.

## Cumulative test evidence

| Acceptance group | Representative implemented test evidence |
| --- | --- |
| AC-01 — projects and selected repositories | `independent_repo_identity_and_archive_guards`, `real_git_registration_preserves_dirty_source_and_rejects_aliases`, `generated_task_selection_matches_camel_case_wire_contract`; real Projects/Repository and Task wizard browser scenarios. |
| AC-02–04 — Goal generation, revisions, approval, scope | `task_creation_is_atomic_scoped_idempotent_and_cannot_run`, `drift_blocks_without_provision_and_unrelated_candidate_can_claim`, strict Goal JSON/selected metadata tests, persisted Goal revisions/gated approval browser scenario. |
| AC-05 — immutable ordered workflow | `agent_and_workflow_versions_are_immutable_and_references_guarded`, `workflow_plan_requires_provision_and_preserves_final_gate`, `workflow_required_failure_never_starts_verify_and_stale_claim_denied`. |
| AC-06 — queue, physical locks, workspace isolation | `competing_claims_capacity_reduction_and_restart_retain_uncertain_locks`, `second_repository_symlink_failure_rolls_back_only_owned_artifacts`, `private_worktrees_pin_base_and_never_touch_dirty_sources`, broker scope/root-fence tests; native Docker approved-check tests. |
| AC-07 — process lifecycle, cancellation and recovery | `start_ack_is_not_completion_and_stderr_is_not_protocol`, `reconcile_exact_process_group_requires_actual_stop_and_never_resumes`, `reconcile_unknown_launch_retains_lock_but_precreate_snapshot_can_retire`, `active_stop_fences_claim_and_retry_uses_fresh_workspace`; native Docker cancellation and reconciliation tests. |
| AC-08–09 — required checks/evidence, repair and acceptance | `final_verifier_required_criterion_failure_is_not_completion`, `acceptance_exact_digest_stale_file_artifact_and_idempotent_completion`, `candidate_acceptance_http_requires_operator_and_exact_frozen_digest`, `docker_production_exhausted_corrective_round_fails_and_releases_stopped_locks`, native Docker repair and full reverification. |
| AC-10 — settings/secrets/chat | `settings_defaults_validation_revision_persist`, `credential_rotation_is_revision_fenced_and_startup_prunes_orphans`, `provider_config_is_allowlisted_and_credential_write_only`, `chat_http_is_authenticated_scoped_and_readonly`, real settings/chat browser scenarios. |
| AC-11 — session/security/realtime and recovery | `one_time_bootstrap_refresh_and_origin_guard`, `cross_site_fetch_metadata_and_duplicate_host_denied`, `websocket_requires_operator_origin_replays_then_live_and_reconnects_without_gap`, `manager_shutdown_closes_live_and_unsubscribed_event_sockets`, cleanup non-following/recovery tests, bootstrap/refresh browser scenario. |
| AC-12 — native distribution, migration, recovery and measured performance | `migration_outbox_and_rollback`, `failed_migration_rolls_back_schema_change`, three `offline_backup_*` integration tests, private-control tests, native package smoke and benchmark workflow; [preliminary local fixture result](benchmarks/2026-12-30-local-http-preview.json). |

The exact M6.2–M6.4 native workflow runs provide already executed Linux Docker
and platform evidence: [M6.2 PR](https://github.com/minh-lb/ai-task-manager/pull/11),
[M6.3 verification](https://github.com/minh-lb/ai-task-manager/actions/runs/52695551577),
[M6.4 verification](https://github.com/minh-lb/ai-task-manager/actions/runs/52698315864).
M7's cumulative [PR](https://github.com/minh-lb/ai-task-manager/pull/14) contains
native verification and browser checks. For M8, the final PR must re-run the
complete Verify, Design and native Package smoke checks. Native package smoke
must produce a tarball and SHA-256 sidecar for each supported architecture;
the Linux x64 artifact must include its own measured benchmark JSON.

An integrated M7+M8 local preview passed Rust 1.99 workspace test harness
124/124, strict Clippy, formatting and byte-identical generated OpenAPI; the
new Node CLI suite passed four tests with one Unix-socket test explicitly
skipped. The local executor cannot bind private Unix sockets or prove the
Docker/real Pi conditional tests; these are required hosted tests, not counted
as executed native proof locally. The native workflow uses pinned Rust 1.101.
The actual three local backup tests exercised a synthetic Git/SQLite data
directory, referenced evidence, retained workspace bytes, migration tamper,
credential opt-in and active/uncertain state rejection. The M7 local browser
suite ran three actual scenarios; these do not imply exhaustive screen-reader,
keyboard, network-interruption or every provider-specific test coverage.

## Release limitations and outstanding gates

- The supported write-execution boundary is native Linux with the proven local
  Docker sandbox and pinned image. macOS Intel/Apple Silicon distributions
  are limited to the local UI and scoped read-only Goal/Chat when configured.
  Windows and unproven native macOS write execution are unsupported.
- The pinned Pi adapter is tested against a synthetic loopback provider,
  actual process lifecycle and the trusted bridge in CI. A real external model
  provider inference smoke requires explicitly authorized test credentials;
  it has not been performed. No candidate is declared fully production-ready
  while that gate remains unverified.
- FR-S03 configured retention and referenced evidence protection are implemented.
  Task Markdown/JSON is an explicit local download from the authenticated,
  revision-matched execution summary; it exports allowlisted Goal/evidence
  metadata and redacts recognizable credentials, omits private workspace
  paths and raw artifact bytes, and is covered by portable export tests.
  The backup archive is not a portable result export and should never be shared as one.
- The proposed NFR-07 p95 performance targets are measurements, not guarantees.
  Local HTTP/WS timings are preliminary; the release-built native package
  benchmark must emit its own result. Browser rendering, queue/concurrency
  load and live sandbox cancellation timings are not measured by this script.
- The npm tarballs are private local-install candidates. Actions uploads
  checksummed artifacts only; no npm registry publication, GitHub Release,
  artifact signing, deployment, real provider inference or user data upload
  is implied. Verify the checksums and provenance from the authorized workflow.

See [packaging](PACKAGING.md) for installation, offline backup/restore and
runtime prerequisites, including fresh-only restore and inert historical
workspaces.
