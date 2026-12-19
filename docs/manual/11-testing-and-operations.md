# 11. Testing and operations

## Testing workflows

`loors test <suite.json> [--junit report.xml] [--only <text>]` runs every case of a suite with **nothing real executed**. Nodes that reach outside the run — model calls, shell and custom commands, git, e-mail, notifications, databases, HTTP requests, document writers, human gates — are answered by *fixtures*. A case costs nothing, answers the same every time, and fails with a message if a node has no fixture instead of running it. Exit code 1 if any case fails.

```json
{ "name": "Invoices", "workflow": "invoices.loors.json",
  "cases": [{
    "name": "a bad IBAN goes to a person",
    "prompt": "invoice 42",
    "mocks": { "extract": {"output": "{\"iban\":\"x\"}"}, "ask": {"approved": false, "feedback": "wrong"} },
    "expect": { "outcome": "completed", "visited": ["validate", "ask"], "notVisited": ["write_erp"],
                "effects": { "notCalled": ["write_erp"] },
                "nodes": { "validate": { "contains": "iban" } },
                "output": { "contains": "finished" }, "maxIterations": 5 } }] }
```

Paths are relative to the suite; nodes are named by id or title.

- **Fixtures** (`mocks`: node → object, or a list used one per call with the last repeating): `output` (text or JSON), `port`, and per kind `exit_code`/`stderr` (shell), `status` (HTTP), `rows` (database), `approved`/`feedback`/`data` (gate), `passed` (judge), `route` (dispatcher).
- **Expectations**: `outcome` (default `completed`), `visited`/`notVisited`, `effects.called`/`notCalled`, `output` and `nodes` (each with `contains`, `notContains`, `equals`, `matches`), `maxIterations`. Pure nodes (conditions, validators, transforms, loops, `for_each`) run for real, so the logic is what is tested.
- **Cassettes**: a case with `"mode": "record"` and a `cassette` path runs live (real model, real effects — use a safe setup) and saves what every effect node produced; cases with a `cassette` and the default `mock` mode replay it, with the case's own `mocks` taking precedence.
- **Dry run**: `loors dry-run <file> -p "<prompt>"` walks the workflow with effect nodes returning empty results and prints each call it *would* make with variables filled in. Case mode `dryrun` does the same in a suite. In Studio, **Simulate** does it for the open workflow and lists the calls; it does not start if the workflow (or a sub-workflow) has a `swarm` or a `knowledge_rag` step in external mode, because those would do real work. A rehearsal also holds back the local search index and the research notebook, gives parallel branches no Git worktree, and does not count against the failure-alert throttle. Steps that call a model answer empty, so a branch that depends on their answer may differ from a real run.

Effect nodes are the ones that reach outside the run: models, commands, requests, e-mail, databases, gates, documents, and also `verifier`, `kernel` and `knowledge_ingest` (they run commands or fetch pages). A fixture for a `verifier` may set `port` (`pass`, `fail` or `violation`) and `score`; a Select after it then sees that verdict. The attempts of a `parallel_map` are intercepted like any other node.

Not covered: nodes run by a `swarm` (its workers run on other tasks) are not intercepted, and sub-workflows have not been verified; the two branches of a `parallel_fanout` are intercepted like any other node; `memory_file`, `knowledge_rag`, `read_document` run for real (give the suite a throw-away `workspace`).

### Measuring a workflow with `eval`

`loors test` checks the wiring with fixtures. To find out how *good* a workflow is, `loors eval <eval.json> [--out report.json] [--min-pass-rate 0.8]` runs it **for real** (models, commands and requests are not mocked, so it costs what a normal run costs), several times for each task and model:

```json
{ "name": "Prime search", "workflow": "research.loors.json", "workspace": "fixture",
  "repetitions": 5, "models": ["model-a", "local.gguf"],
  "tasks": [{ "name": "twelve primes", "prompt": "Find 12 primes above 1000",
             "expect": { "outcome": "completed", "output": { "contains": "1009" } } }] }
```

`expect` takes the same checks as a test case. `workspace` is a folder copied afresh for every run, so runs cannot disturb each other. `models` is optional (the workflow's own model is used); each entry overrides the model of the workflow's local-model and swarm nodes, as `loors run --model` does. The report gives, per model and task, the runs passed, **pass@1** and **pass@n** (the chance that at least one of `k` runs passes, estimated without bias from the `n` runs), average seconds, tokens and cost in USD (from the run history; `n/a` if it is not available), plus a sample of the failures. With `--min-pass-rate` the command exits 1 when the overall pass rate is lower, to gate a CI job.

Limits: runs are sequential; a judge-model assertion is not available (use a `verifier` or `llm_judge` inside the workflow and check the outcome); a run that sends e-mail, writes to a database or calls an API does so for real, so evaluate workflows that only touch their workspace.

## Run history

Every run (desktop, `serve`, `up`, `daemon`) is recorded in `<data dir>/loors.db` (SQLite, `0600` on Unix): the run, its status and one row per engine event. Writes happen on a background thread; long fields are truncated at 16 K characters; one run keeps at most 20 000 events. A run still marked running by a process that no longer exists becomes `interrupted`. Runs older than `LOORS_RUN_RETENTION_DAYS` (default 30; 0 = forever) are deleted at startup. `LOORS_RUN_STORE=off` disables it. Node outputs can contain business data: protect the data directory like the audit logs.

Read it with `list_runs` (`limit`, `offset`, `status`), `get_run` (`runId`), `get_run_events` (`runId`, `afterSeq`, `limit`) — roles `approver` and up.

## Resuming runs

After every node a checkpoint (variables, loop and `for_each` positions, remaining call budget) and, once per run, the exact graph are stored. A run that stops without completing keeps its last checkpoint; a completed run drops it (checkpoints over 64 MiB are skipped).

- **At startup** `serve`, `up` and `daemon` continue runs a previous process left `interrupted`. Resuming is *at-least-once*: the node in progress when the process died runs again. `LOORS_RESUME_RUNS`: `safe` (default; only if the next node can be repeated without side effects — reads, transforms, model calls, gates, GET requests, read-only queries), `off`, `all` (also repeats nodes with effects; only if idempotent). A node can override with `"resumeSafe": true|false`. A run is resumed at most 3 times. The desktop app never resumes automatically.
- **By hand** (role `full`): `resume_run` / `replay_run` (`runId`, optional `force: true`) continue a run that ended `failed`, `exhausted`, `cancelled` or `interrupted` from the node where it stopped, keeping its id and history. Without `force` only safe-to-repeat nodes run; a node that sends e-mail, runs commands or writes to a database needs `force`.

## Trigger queue and dead letters

Every trigger event is stored before dispatch with a state: `queued`, `dispatching`, `running`, `done`, `skipped`, `dead` or `discarded`. After a crash, events not yet done are re-dispatched. A failed event is retried up to `maxAttempts` (the trigger node's setting, else `LOORS_TRIGGER_MAX_ATTEMPTS`, default 1) and then becomes `dead`: it waits in the dead-letter queue until a person acts. Manage the queue with `list_trigger_events` (`serviceId`, `status`, `limit`, `offset`; role `approver`+), `retry_trigger_event` and `discard_trigger_event` (`eventId`; a `dead` or `skipped` event can be retried). Prometheus exposes `loors_trigger_events{status}`.

## Usage, cost and budgets

Each model call records node, model, tokens and an estimated cost; local and unknown models count $0, and calls on other tasks than the run's own (some parallel or swarm cases) are not attributed. Read with `get_run_usage` (`runId`) and `get_usage_summary` (`sinceMs`, `untilMs`, `groupBy` = `model`, `workflow`, `day`), roles `approver`+.

### Budgets

`set_budget` (role `full`): `scope` (`global` or `workflow:<name>`), `period` (`day`, `month` UTC, `total`), `limitUsd`, `alertPct` (default 80). `delete_budget` removes one; `list_budgets` shows each with its current spend. Before every model call a run checks the budgets that cover it; at the limit it ends `exhausted` naming the budget. At `alertPct` one line is written to stderr per period and `list_budgets` reports `alerting`. Calls already in flight when the limit is hit still finish, so a budget can be slightly exceeded. Prometheus: `loors_budget_spent_ratio{scope,period}`.

## Metrics

`GET /metrics` (token on `serve`; on `--health-port` for `up`/`daemon`):

`loors_build_info`, `loors_uptime_seconds`, `loors_http_requests_total`, `loors_auth_failures_total`, `loors_rpc_calls_total`, `loors_rpc_errors_total`, `loors_harness_running`, `loors_agent_running`, `loors_trigger_services_active`, `loors_trigger_runs_active`, `loors_service_runs_total{outcome}`, `loors_llm_calls_total`, `loors_llm_prompt_tokens_total`, `loors_llm_completion_tokens_total`, `loors_llm_estimated_cost_usd`, `loors_budget_spent_ratio`, `loors_trigger_events{status}`.

Health: `GET /api/health` on the panel; `GET /health` and `/metrics` on a service health port.

## Audit logs

- `audit.jsonl`: one JSON line per protected request or failed login: time, principal, role, peer, method, path, command, status, duration. Tokens and bodies are never written. Rotated to `.1` at 10 MiB; `LOORS_AUDIT_LOG` sets the path or `off`.
- `gate_decisions.jsonl`: every gate outcome (approved, rejected, expired, reminder, escalated) with who, channel, form data and diff.

## Tracing (OpenTelemetry)

With `LOORS_OTLP_ENDPOINT` set (for example `http://otel-collector:4318`) each finished run is exported as one trace over OTLP/HTTP JSON: a `run` span, a `node` span per execution and an `llm` span per call (`gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens`, model, cost). `LOORS_OTLP_HEADERS` (`Name=value,…`) adds headers; `LOORS_OTLP_SERVICE_NAME` sets `service.name`. Export is background, retried 3 times, and never affects runs. Spans carry node id, kind and iteration, not outputs.

## Shutdown

On `SIGINT`/`SIGTERM` services stop accepting triggers, drain active runs and stop `llama-server` and the browser. Runs waiting at a gate are cancelled (an orderly stop that keeps them waiting is not implemented).
