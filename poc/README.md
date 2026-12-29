# UI proof of concept

This is the static, interactive source of the AI Task Manager prototype. No dependencies, build or API key are required.

## Run

From the repository root:

```sh
python3 -m http.server 8080 --bind 127.0.0.1 --directory poc
```

Open http://127.0.0.1:8080.

## Try the main flow

1. Open Projects and select the sample project. Add or edit a repository and its local path/default branch.
2. Select Tasks → New task. Enter a title and instructions, select a project and one or more repositories, then select a workflow (or a single Agent).
3. Select Generate goal. The prototype creates a deterministic example proposal, marked Awaiting approval.
4. Review the objective, scope, acceptance criteria and constraints. Edit or request a simulated revision to create a new numbered version.
5. Approve & queue for the currently displayed version. A stale approval after revision is rejected; the approved Goal is no longer editable in this interface.
6. Run task. Use Pass step or Fail step to simulate execution. Retry a failed step. Final completion requires every simulated step, including Verify goal, to pass.

Chat, agent settings, workflow configuration, search, filters and Dark/Light mode are also available.

## Data and limitations

- All example project names, paths, models, logs and execution events are illustrative. The prototype does not inspect or modify any local directory or connect to any provider.
- Goal generation and revision use templates, not an LLM; the revision includes the user's feedback rather than reasoning over source.
- Workflow steps and verification are manually simulated. Clicking Pass step is not real evidence and the POC must not be used as a production approval boundary.
- State is persisted in browser localStorage, not SQLite. Older sample tasks may have no approved Goal; a new run generates a Goal for review.
- Concurrency limits are simulated. Automatic queue dispatch, robust retry limits, approval revision of already-approved Goals, cancellation/recovery, Git worktrees, sandboxing and Pi integration are production requirements in the SRS, not implemented.
- No external service or credential is needed. Clearing this origin's localStorage resets the sample data.

## Checks

```sh
node --check poc/app.js
node --test poc/tests/goal-workflow.test.cjs
```

The automated tests execute the browser script with a minimal mocked DOM and storage. They validate the state transitions, not actual Git or Pi execution.
