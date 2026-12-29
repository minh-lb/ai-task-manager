# AI Task Manager

A local, single-user task orchestrator for Pi Agent. Projects group multiple Git repositories. An AI-generated Goal is reviewed and approved before a selected workflow can execute.

- [Software Requirements Specification](docs/SRS.md)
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

The production application has not been implemented. See the SRS for the implementation contract and remaining requirements.
