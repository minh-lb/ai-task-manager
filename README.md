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

The production application has not been implemented. See the SRS, TDD and Implementation Plan for the production implementation contract. The initial technical spike must validate the pinned Pi RPC version and actual sandbox boundary before enabling real execution.

Verify the design schema and requirement coverage with `python3 docs/contracts/check_schema.py` and `python3 docs/contracts/check_traceability.py`. The documentation CI runs these and the POC checks; production runtime remains unimplemented.
