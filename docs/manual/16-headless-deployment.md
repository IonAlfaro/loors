# Loors Headless CLI & Enterprise Deployment Guide

> This is the long-form operations reference. For an overview of the whole product start with the [Loors Manual](README.md); its [feature map](15-feature-map.md) tells you which chapter covers each capability.

`loors` runs Loors agents, single-shot workflows, self-contained background workflow services, and the headless HTTP/SSE Web Panel without requiring a desktop GUI.

Build with `--no-default-features` for a **headless binary** that runs without the Tauri desktop runtime, Wry, WebKitGTK, or GTK.

---

## Installation & Build

### Installed release

The installed app is also the command line: `loors <command>` runs without opening a window (see the README for `install.sh`). On a server without FUSE, set `APPIMAGE_EXTRACT_AND_RUN=1`. For a smaller binary with no GUI libraries, use the container image or build from source.

### Build Pure Headless From Source

On Debian or Ubuntu, install `pkg-config`, `libssl-dev`, and `libdbus-1-dev` alongside the Rust toolchain and a C compiler:

```bash
cargo build --locked --release --no-default-features \
  --manifest-path src-tauri/Cargo.toml \
  --bin loors
```

---

## Global Options & Data Isolation

Pass `--data-dir <dir>` before any subcommand (or set `LOORS_DATA_DIR`) to isolate all state — saved workflows, agent sessions, model profiles, cloud provider config, persisted trigger checkpoints (`trigger_state/`), and audit logs (`audit.jsonl`):

```bash
loors --data-dir /var/lib/loors-team-a daemon --dir /etc/loors/team-a
```

---

## Commands

### 1. Validate Workflows (`validate`)

Validate graph connectivity, node policies, and (with `--service`) embedded trigger configuration before deploying in CI/CD:

```bash
loors validate ./hourly-audit.loors.json --service --json
```

Exit code `0` on valid configuration, `1` on invalid graph or trigger settings.

### 2. Single-Shot Workflow Execution (`run`)

Run a workflow once from CI/CD or scripts, override parameters, capture output to a file, or stream structured JSONL events:

```bash
loors run ./fix-tests.loors.json \
  --workspace ./repo \
  --prompt "Fix failing unit tests" \
  --model cloud::openai::gpt-4o-mini \
  --timeout 600 \
  --max-llm-calls 30 \
  --on-human-gate fail \
  --output ./artifacts/summary.md \
  --quiet
```

- `--on-human-gate <fail|approve|reject>` controls what happens when a `human_gate` node is reached (default: `fail`).
- A `human_gate` node with `telegramBotToken` and `telegramChatId` is decided over Telegram instead: it sends the message with a short code and waits for the reply `aprobar <CODE>` or `rechazar <CODE>: reason` (`approve` / `reject` also work) from an allowed chat. Only outbound connections are used. `--on-human-gate` does not apply to such gates, so set `timeoutMinutes` to avoid waiting forever. Use a dedicated bot: a Telegram trigger polling the same bot would compete for its updates.
- The same gate can use email instead (or as well): set `emailTo`, `emailSmtpHost` and `emailImapHost` (plus `emailSmtpUser/Password`; `emailFrom`, `emailSmtpPort/TlsMode`, `emailImapPort/Tls/User/Password` are optional, and every credential supports `${ENV_VAR}`). The gate emails `emailTo` with the subject `[Loors Human Gate <CODE>] …`. A reply is accepted only from one of those addresses, only if the first line of the text the person wrote is `aprobar <CODE>` or `rechazar <CODE>: reason`, and the subject still contains the code; quoted text is ignored. The mailbox is polled every 15 s over IMAP, and a wrong SMTP/IMAP setting is reported in the node log when the gate opens. Sender addresses can be spoofed, so use an internal mail system that enforces SPF/DKIM/DMARC.
- Every gate outcome is appended to `<data-dir>/gate_decisions.jsonl` (override with `LOORS_GATE_AUDIT_LOG`, disable with `off`): timestamp, run, node, iteration, `outcome` (`approved`, `rejected`, `expired`, `cancelled`), `channel` (`studio`, `api`, `telegram`, `email`, `policy`), `decidedBy` (OS user in the Studio, token id over the API, Telegram user and chat, sender address for email, or the policy flag), the reviewer's `feedback` (reason), and a SHA-256 of the exact preview shown. `channel` and `decidedBy` are filled in by the server and are ignored if a client sends them. The file rotates at 10 MiB.
- `-o, --output <file>` writes the final workflow output to disk (creating parent directories automatically).
- `--jsonl` streams every engine event as one JSON object per line, ending with a `{"type":"run_usage", ...}` event containing LLM call count, prompt/completion tokens, and estimated USD cost.

| Exit code | Meaning |
| :--- | :--- |
| `0` | Completed successfully |
| `1` | Failed, invalid configuration, or blocked by `human_gate` policy |
| `2` | Run budget (`--timeout`, `--max-llm-calls`) or Loop Guard exhausted |
| `130` | Interrupted by `SIGINT` (`Ctrl+C`) or `SIGTERM` (clean shutdown) |

### 3. Interactive or Automated Agent (`agent`)

Run `loors agent` without a prompt to open a conversation in the terminal. Set
`LOORS_MODEL` or pass `--model`, then enter one prompt per line. Each turn keeps
the same conversation history. Use `/exit`, `/quit` or EOF to leave. Resume with
`loors agent --session <id>`, using the ID printed when the session starts.

Pass a quoted prompt to run a single turn with explicit permissions and budgets.
`--jsonl` requires a prompt.

```bash
loors agent \
  --workspace ./repo \
  --worktree \
  --model cloud::anthropic::claude-3-7-sonnet \
  --permission-mode full_auto \
  --reasoning medium \
  --max-iterations 25 \
  --max-inferences 60 \
  --timeout 300 \
  --jsonl \
  "Audit error handling in src/api/"
```

- `-s, --session <id>` resumes an existing session saved in `<data-dir>/agent_sessions/`.
- `-p, --permission-mode <read_only|ask|auto_review|full_auto>` sets tool approval policy (in `ask` mode, stdin accepts `y`, `a` for always-allow, or `N`).
- `--max-iterations <1..=200>` and `--max-inferences <1..=1000>` enforce per-turn loop and model call limits.
- `--check <auto|off|command>` checks the finished work with the tests of the project (the default), with nothing, or with your command, and `--attempts <1..=4>` undoes work that does not pass and starts over ([chapter 3](03-agent-mode.md#checking-finished-work)).
- `--helper-model <path|cloud::provider::model>` gives subagents and command reviews another model.
- `--save-workflow <file>`, with `--session` and no prompt, writes that session as a workflow for `loors run`.

#### Editor integration (`acp`)

In an ACP-compatible editor, register a custom agent with executable `loors`
(or its absolute path), argument `acp`, and environment variable `LOORS_MODEL`
set to an absolute GGUF path or a configured `cloud::provider::model` URI.
The editor starts the process and exchanges ACP v1 messages over stdin and
stdout. It provides the workspace directory, displays streamed replies and
asks for one-time tool approval when needed. The stop button cancels the
current turn. Each connection handles one active turn at a time. The adapter
accepts text and resource links. Editors can provide MCP servers over stdio using absolute executable paths.
Loading existing sessions through ACP is currently unsupported.

See the [ACP v1 specification](https://agentclientprotocol.com/protocol/v1/overview)
and the [Spanish guide](17-terminal-y-editores.es.md).

### 4. Self-Contained Background Workflow Services (`up` & `daemon`)

Workflows with an embedded **Trigger** node can run autonomously as independent asynchronous services — no external cron daemon required.

Supported embedded trigger types:

| Trigger type | Description |
| :--- | :--- |
| `cron` | Pure-Rust 5-field cron expressions (`0 */2 * * *`) plus `@hourly`, `@daily`, `@midnight`, `@weekly`, `@monthly`. Read in UTC unless `cronTimezone` names an IANA zone (`Europe/Madrid`); the time zone database is built in. A wall-clock time skipped by a clock change runs at the next valid time, and one that happens twice runs once |
| `interval` | Fixed minute interval (`intervalMinutes`) |
| `webhook` | Dedicated HTTP listener (`webhookHost`, `webhookPort`, Bearer `webhookToken` supporting `${ENV_VAR}`). Optionally `webhookSigningSecret` (`${ENV_VAR}`, 16+ characters) accepts requests signed with HMAC-SHA256 instead of, or as well as, the Bearer token: `X-Loors-Signature: sha256=<hex>` (or GitHub's `X-Hub-Signature-256`) over the raw body. If the request also sends `X-Loors-Timestamp` (Unix seconds), the signature must cover `<timestamp>.<body>` and the timestamp must be within 5 minutes, which stops replays. Repeated calls can be deduplicated with an `Idempotency-Key` header. `webhookSignatureMode` picks the sender's signing format: `loors` (default), `github`, `stripe` (`Stripe-Signature: t=…,v1=…`, 5-minute tolerance), `slack` (`X-Slack-Signature` + `X-Slack-Request-Timestamp`, 5-minute tolerance) or `generic` (`webhookSignatureHeader`, optional `webhookSignaturePrefix`, hex HMAC-SHA256 of the body). `webhookPort: 0` gives the service no port of its own: it is reached only at `POST /webhooks/<service id>` on `serve` |
| `telegram` | Telegram Bot API long-polling (`botToken` supporting `${ENV_VAR}`, mandatory CSV `allowedChatId`, persisted offset checkpoint) |
| `email` | Inbound email via `webhook` push endpoint or `poll_api` polling with sender allowlist (`allowedSenders`) and persisted message-ID deduplication |

Each service supports concurrency control (`skip`, `queue`, or `parallel` with `maxConcurrent` `1..=32`) and isolates each triggered run under its own execution ID (`svc:<id>:run:<seq>`).

Run a single service:

```bash
loors --data-dir /var/lib/loors up ./telegram-triage.loors.json \
  --id telegram-triage \
  --concurrency parallel \
  --max-concurrent 4 \
  --health-host 127.0.0.1 \
  --health-port 7701
```

Run multiple independent workflows in one shared process (with automatic port conflict detection before startup):

```bash
loors --data-dir /var/lib/loors daemon \
  --dir /etc/loors/workflows \
  --health-host 0.0.0.0 \
  --health-port 7701 \
  --jsonl
```

When `--health-port` is set, the runner exposes:
- `GET /health` (and `/api/health`) — JSON readiness report with active services, running count, and LLM usage totals.
- `GET /metrics` (and `/api/metrics`) — Prometheus exposition format metrics.

**Durable trigger queue and dead-letter queue.** Every event a service receives (webhook call, schedule tick, Telegram message, email) is stored in `loors.db` before it is dispatched, and the stored copy is kept until its run has finished. An event is `done`, `skipped` (the service was busy and its policy is `skip`), or goes to the **dead-letter queue** (`dead`) when its run fails or is exhausted and its attempts are used up. By default an event gets 1 attempt, so a failed run is never repeated on its own (a repeated run could repeat its side effects); set `maxAttempts` on the trigger node (or `LOORS_TRIGGER_MAX_ATTEMPTS`, `1..=10`) to retry automatically, with a delay of 30 s that doubles up to 15 min. After a restart, events that had not reached the engine go back to the queue, and events whose run was interrupted and could not be resumed (see `LOORS_RESUME_RUNS`) go to the dead-letter queue for a person to decide. A webhook call with an `Idempotency-Key` header that was already seen for that service answers `200 {"status":"duplicate"}` and does not run again. When the queue of a `queue` service is full the event stays stored and is run later, and the caller gets `202`. Stored payloads are released as soon as their event is `done`; the rest follow `LOORS_RUN_RETENTION_DAYS`. Manage them over RPC: `list_trigger_events` (`serviceId`, `status`, `limit`, `offset`; roles `approver` and above, since payloads can hold business data), and, with the `full` role, `retry_trigger_event` and `discard_trigger_event` (`eventId`). Webhook payloads are stored as part of the workflow graph, so keep secrets in `${ENV_VAR}` references.

On `SIGINT` or `SIGTERM`, the runner stops accepting new triggers, drains active runs cleanly, and shuts down any local `llama-server` and browser processes.

### 5. Headless HTTP/SSE Server & Web Panel (`serve`)

Host the REST/RPC API, SSE stream, Prometheus `/metrics`, and the compiled React Web Panel:

```bash
loors --data-dir /var/lib/loors serve \
  --host 0.0.0.0 \
  --port 7700 \
  --tokens-file /etc/loors/tokens.json \
  --dist /opt/loors/dist
```

Features:
- **HTTP/1.1 Keep-Alive** (up to 64 requests per TCP socket, 15s idle timeout) and chunked transfer decoding.
- **Reverse-proxy ready**: merges duplicate non-critical proxy headers, emits `CSP`, `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, and adds `Strict-Transport-Security` when `X-Forwarded-Proto: https` is present.
- **Authentication**: `--no-auth` is limited to loopback. For non-loopback deployments, supply a Bearer token (at least 32 printable ASCII characters) via `--token-file`, `LOORS_TOKEN`, `--token`, or an RBAC file. Without a configured credential the CLI generates a token and prints it to stderr at startup. Configure credentials explicitly when collecting service logs.

---

## Multi-Token RBAC (`--tokens-file`)

For multi-user or multi-service environments, configure named tokens with least-privilege roles in a `chmod 600` regular JSON file (symlinks are rejected):

```json
{
  "tokens": [
    {
      "id": "prometheus-scraper",
      "token": "${LOORS_METRICS_TOKEN}",
      "role": "readonly"
    },
    {
      "id": "ops-oncall",
      "token": "${LOORS_OPS_TOKEN}",
      "role": "execute"
    },
    {
      "id": "ci-admin",
      "token": "${LOORS_ADMIN_TOKEN}",
      "role": "full"
    }
  ]
}
```

| Role | Permitted Surface |
| :--- | :--- |
| `readonly` *(default if omitted)* | `GET /metrics`, `POST /api/auth/verify`, `GET /api/workflows`, read-only RPCs (`ping_engine`, `status`, `list_*`, `get_trigger_status`, etc.) |
| `approver` | Everything in `readonly` plus listing and deciding Human Gates and reading the run history |
| `operator` | Everything in `approver` plus listing and launching the workflows published for operators (`list_published_workflows`, `launch_published_workflow`); no arbitrary graphs, no library access |
| `execute` | Everything in `operator` plus stopping active runs and trigger services (`stop_workflow`, `stop_agent_turn`, `stop_*_trigger`) |
| `deploy` | Everything in `execute` plus publishing, pausing and rolling back [published workflows](#published-workflows-that-stay-running) |
| `full` (`admin`) | Full RPC surface, `POST /api/runs`, and `GET /api/events` SSE stream |

- All tokens are verified in constant time (HMAC-SHA256 evaluated across the full token list without short-circuiting).
- `LOORS_HEADLESS_RPC_ACCESS` (`readonly`, `approver`, `operator`, `execute`, `deploy`, `full`) acts as a global ceiling: effective permissions are `min(token.role, LOORS_HEADLESS_RPC_ACCESS)`.
- Behind an authenticating reverse proxy (e.g. OAuth2 Proxy / Envoy / Pomerium), set `LOORS_TRUSTED_PROXY_USER_HEADER=X-Forwarded-User` to record the upstream user identity in audit logs alongside the token ID (`token_id(user)`). Valid Bearer auth is always still required. **Roles from SSO groups:** set `LOORS_TRUSTED_PROXY_GROUPS_HEADER` (for example `X-Forwarded-Groups`, comma or semicolon separated) and `LOORS_GROUP_ROLES` (`loors-ops=execute,loors-admins=full,loors-approvers=approver`) so the proxy's groups decide the role per user: the highest role among their groups, never above the proxy's own Bearer token (give the proxy a `full` token and users get what their groups allow). A request without the header, or with no mapped group, is `readonly`. Only use this when the proxy deletes the header from incoming requests and is the only holder of the token.

---

## Observability & Audit Logging

### Prometheus Metrics (`GET /metrics`)

Exposed at `GET /metrics` (authenticated via Bearer token on `serve`; available on `--health-port` for `up`/`daemon`):

- `loors_build_info{version="..."}`
- `loors_uptime_seconds`
- `loors_http_requests_total`
- `loors_auth_failures_total`
- `loors_rpc_calls_total`, `loors_rpc_errors_total`
- `loors_harness_running`, `loors_agent_running`
- `loors_trigger_services_active`, `loors_trigger_runs_active`
- `loors_service_runs_total{outcome="started|completed|failed|exhausted|cancelled"}`
- `loors_llm_calls_total`, `loors_llm_prompt_tokens_total`, `loors_llm_completion_tokens_total`, `loors_llm_estimated_cost_usd`

### Structured Audit Log (`audit.jsonl`)

Every protected API/RPC/metrics access (and failed auth attempt) appends a single-line JSON record to `LOORS_AUDIT_LOG` (default `<data-dir>/audit.jsonl`, `0600` on Unix, auto-rotated to `.1` at 10 MiB, symlinks rejected). Set `LOORS_AUDIT_LOG=off` to disable.

```json
{"ts":1764684000,"principal":"ops-oncall","role":"execute","peer":"10.0.1.14","method":"POST","path":"/api/rpc/stop_workflow","cmd":"stop_workflow","status":200,"durationMs":2,"ok":true}
```

Tokens and request bodies are never written to the audit log.

### Run History (`loors.db`)

Every run started by the desktop app, `serve`, `up` and `daemon` is recorded in a SQLite database at `<data-dir>/loors.db` (`0600` on Unix): the run, its final status and one row per engine event (node status, node results, logs, human gates). Events are written on a background thread, so a slow disk never delays a run; long text fields are truncated at 16 K characters and a single run keeps at most 20 000 events (only `node_log` events are dropped past that).

- A run still marked `running` or `waiting_human` by a process that no longer exists is reported as `interrupted` the next time the database is opened.
- Runs older than `LOORS_RUN_RETENTION_DAYS` (default `30`, `0` keeps everything) are deleted at startup, together with their events. Active runs are never deleted.
- After every node the engine also stores a **checkpoint** (the full run state: variables, loop and `for_each` positions, remaining model call budget) and, once per run, the exact graph the run started with. A run that stops without completing (`failed`, `exhausted`, `cancelled`, `interrupted`) keeps its last checkpoint, which names the node to resume from; a completed run drops it. Checkpoints are replaced in place, so only the latest one per run is kept, and one larger than 64 MiB is skipped. The stored graph is the workflow as written, so keep secrets in `${ENV_VAR}` references rather than literal values.
- **Resuming interrupted runs.** When `serve`, `up` or `daemon` starts, runs that a previous process left `interrupted` are continued from their checkpoint, with the same variables, loop positions and remaining model call budget (the run keeps its id, shows a `run_resumed` event and appends to its log). Resuming is *at-least-once*: the node that was in progress when the process died is executed again. For that reason `LOORS_RESUME_RUNS` defaults to `safe`, which only resumes a run whose next node can be repeated without side effects (reads, transforms, model calls, human gates, `GET` requests, read-only queries...). Runs whose next node sends email or notifications, runs shell commands, writes to a database, or is a sub-workflow/swarm/fan-out are left `interrupted` with the reason recorded. A node can override the classification with `"resumeSafe": true|false` in its config. A run is resumed at most 3 times. A human gate that was waiting is asked again after a resume. The desktop app never resumes automatically.
- **Durable Human Gates.** A gate is stored in `loors.db` before anyone is notified, together with its absolute deadline (`timeoutMinutes` counts from the first time the gate was opened, so a restart never extends it). If the process stops while a run waits, the resumed run finds the same gate again: same request id (the code in the Telegram or email message stays valid, and the message is sent again as a reminder) and the same deadline. An answer given while the process was down, through `resolve_human_gate`, is stored and applied the moment the run resumes, without asking again. `list_pending_gates` also lists stored gates whose run is not waiting in this process (`"stored": true`). The first answer wins; a second one is refused. Limits: replies through Telegram or email are only read by a running process, and a graceful stop (`SIGTERM`) still cancels the runs that are waiting.
- `LOORS_RESUME_RUNS=off|safe|all` selects the policy (`all` also repeats nodes with external effects: use it only if they are idempotent). Operators with the `full` role can resume one run by hand with `POST /api/rpc/resume_run` (`runId`, optional `force: true` to apply `all` to that run).
- **Usage and cost.** Every model call a run makes is recorded with its node, model, tokens and an *estimated* cost (reference list prices; local and unknown models count as $0, so treat the figures as a guide, not an invoice). Calls made on other tasks than the run's own (for example inside some parallel or swarm nodes) are not attributed to it. Read them with `get_run_usage` (`runId`: totals plus a row per node and model) and `get_usage_summary` (`sinceMs`, `untilMs`, `groupBy` = `model`, `workflow` or `day`), both for roles `approver` and above.
- **Budgets.** `set_budget` (`scope` = `global` or `workflow:<name>`, `period` = `day`, `month` (UTC) or `total`, `limitUsd`, `alertPct` default 80; role `full`) sets a spending limit, `delete_budget` (`id`) removes it and `list_budgets` shows each one with its current spend. Before every model call a run checks the budgets that cover it; once the spend reaches the limit the run ends as `exhausted` with a message naming the budget. At `alertPct` a line is written to stderr once per period and `list_budgets` reports `alerting`. Runs that share a budget count towards it together, but calls already in flight when the limit is reached still finish, so a budget can be exceeded slightly. Prometheus exposes `loors_budget_spent_ratio{scope,period}` and `loors_trigger_events{status}`.
- **Replay from the failed node.** A run that ended `failed`, `exhausted` or `cancelled` keeps its last checkpoint, so a person with the `full` role can continue it from the node where it stopped: `POST /api/rpc/replay_run` (same as `resume_run`; `runId`, optional `force: true`). The run keeps its id and its history (a `run_resumed` event is added). Without `force`, only nodes that are safe to repeat are replayed (see `LOORS_RESUME_RUNS`); a node that sends email, runs commands or writes to a database needs `force`, because replaying it repeats its effect. A run that stopped because it used up `maxLlmCalls` has no calls left on replay. Replays are never started automatically.
- **OpenTelemetry export.** With `LOORS_OTLP_ENDPOINT` set (for example `http://otel-collector:4318`), every finished run is sent to the collector as one trace over OTLP/HTTP JSON (`POST <endpoint>/v1/traces`): a `run` span, a `node` span for each node execution, and an `llm` span for each model call with `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens`, the model and the estimated cost (model calls are instants: only their time is recorded). `LOORS_OTLP_HEADERS` (`Name=value,Name2=value2`) adds request headers such as an auth token and `LOORS_OTLP_SERVICE_NAME` sets `service.name` (default `loors`). Export happens in the background after the run ends and is retried up to 3 times; a failing collector never affects runs. Trace and span ids derive from the run id, so re-exporting a resumed run replaces its trace. Node spans carry the node id, kind and iteration, not node outputs.
- Set `LOORS_RUN_STORE=off` to disable the history entirely. Node outputs and logs can contain business data: protect the data directory like the audit logs.
- Read it through the RPC API (roles `approver`, `execute` and `full`; `readonly` tokens cannot): `POST /api/rpc/list_runs` (`limit`, `offset`, `status`), `get_run` (`runId`) and `get_run_events` (`runId`, `afterSeq`, `limit`).

---

## Security Hardening

### SSRF Protection (`http_request` & `notify`)

Outbound HTTP requests and Discord/custom webhooks validate URLs (and every redirect target up to 5 hops) against loopback, RFC1918 private networks, link-local / cloud IMDS (`169.254.169.254`), CGNAT (`100.64.0.0/10`), IPv6 ULA/link-local/`::ffff:*`, and internal hostnames (`localhost`, `*.local`, `*.internal`, `metadata.google.internal`), stripping `Authorization` headers across redirects and capping responses at 8 MiB.

- To allow internal endpoints globally: `LOORS_HTTP_ALLOW_PRIVATE=1` (or `allowPrivateNetwork: true` on an individual `http_request` node or custom node with the `http` runner, which leaves the cloud metadata addresses blocked).
- To force-block private networks regardless of node config: `LOORS_HTTP_BLOCK_PRIVATE=1`.

### Database Node (`database`)

The `database` node runs one SQL statement against **SQLite** (a file inside the workflow workspace, default `.loors/db/loors.sqlite`, bundled so no client is needed), **PostgreSQL** or **MySQL / MariaDB**. The result is available to later nodes as `{{db_result}}` (JSON with `columns`, `rows`, `rowCount`, `truncated`, `affectedRows`) and `{{db_row_count}}`. `ok` and `error` are the two output ports.

- **Read-only by default.** SQLite opens read-only behind an authorizer; PostgreSQL runs `SET TRANSACTION READ ONLY`; MySQL runs `START TRANSACTION READ ONLY`. In read mode only statements that return rows are accepted (use `SELECT`). `mode: "write"` must be set on the node explicitly. This is a second line of defense: give the database user only the permissions the workflow needs.
- **No SQL injection by construction.** `query` is static SQL with `?` (SQLite, MySQL) or `$1`, `$2` (PostgreSQL) and one statement. Values go in `paramsTemplate`, a JSON array; each string element is rendered on its own and bound as a parameter. `{{variables}}` inside `query` are rejected when the workflow is validated. To convert text (LLM output, stdout) use `{"type": "int|float|bool|text|json", "value": "{{x}}"}`.
- **PostgreSQL parameter types** come from the server. Types without a direct mapping (`numeric`, dates, `uuid`...) are sent as text, cast in the SQL: `$1::text::numeric`, `$1::text::timestamptz`.
- **Connection.** `connectionUrl` for PostgreSQL / MySQL must be an environment variable such as `${DB_URL}` holding `postgres://user:pass@host:5432/db` or `mysql://user:pass@host:3306/db`; the password never goes in the workflow file or through templates, and error messages mask it. TLS uses the system store; add `?sslmode=require` (PostgreSQL) or `?require_ssl=true` (MySQL).
- **Server policy:** `LOORS_DB_ALLOWED_HOSTS` (comma list) restricts which hosts a node may connect to; `LOORS_DB_REQUIRE_TLS=1` refuses non-TLS connections to non-loopback hosts; `LOORS_DB_TLS_ACCEPT_INVALID_CERTS=1` accepts self-signed PostgreSQL certificates.
- **Always denied in SQLite**, in both modes: `ATTACH`, `DETACH`, `PRAGMA`, and the functions `load_extension`, `readfile`, `writefile`.
- **Limits:** `maxRows` (default 200, hard cap 10 000), 1 MiB of result data, `timeoutSeconds` (default 30, max 600; enforced by the server for PostgreSQL / MySQL as well).
- **Isolated Workflow Mode** rejects this node, like `http_request`. Text read from a database can contain instructions aimed at an agent; treat rows as untrusted data.
- **SQL Server** uses `mssql://user:pass@host:1433/database` (SQL authentication; percent-encode special characters in the password). Connections are encrypted by default (`?encrypt=off` to opt out, `?encrypt=strict` for TDS 8; refused for remote hosts when `LOORS_DB_REQUIRE_TLS=1` and encryption is off), and the server certificate must be trusted unless you add `?trust_server_certificate=true`. Placeholders are `@P1`, `@P2`, …; decimals come back as text to keep every digit. SQL Server has no read-only session, so read mode accepts only `SELECT`/`WITH` and always rolls the transaction back; also give the login only the permissions the workflow needs. Named instances and Windows authentication are not supported yet.
- **Oracle** uses `oracle://user:pass@host:1521/SERVICE_NAME` (add `?tls=true` for TCPS). It needs Oracle Instant Client on the machine (`PATH` on Windows, `LD_LIBRARY_PATH` on Linux); the client is loaded when an Oracle node runs, so Loors itself starts without it. Placeholders are `:1`, `:2`, each used once and in order. Read mode uses `SET TRANSACTION READ ONLY` and only `SELECT`. PL/SQL blocks are not supported.
- **Recording decisions.** After a `human_gate`, a `database` node in write mode can log it with `{{gate_code}}`, `{{gate_recipients}}`, `{{gate_sent_at}}`, `{{gate_outcome}}`, `{{gate_channel}}`, `{{gate_decided_by}}` and `{{gate_feedback}}` in its `paramsTemplate`. These are filled when the gate resolves, so the row is written after the decision, not at the moment the message is sent.

### Linux Sandbox Credential Masking

In Linux `standard` (`bubblewrap`) shell isolation mode, existing credential stores in `$HOME` are masked automatically before running commands:
- Directories masked with `--tmpfs`: `.ssh`, `.aws`, `.kube`, `.gnupg`, `.azure`, `.docker`, `.config/gcloud`, `.config/gh`, `.local/share/keyrings`, `.local/share/loors`.
- Files masked with `--ro-bind /dev/null`: `.netrc`, `.git-credentials`, `.npmrc`, `.pypirc`, `.cargo/credentials`, `.cargo/credentials.toml`.
- Opt out only when required with `LOORS_SANDBOX_EXPOSE_HOME_SECRETS=1`.

### Isolated Workflow Mode

When strict tool isolation is enabled (`LOORS_REQUIRE_ISOLATED_TOOLS=1`), set `LOORS_ISOLATED_WORKSPACE=/abs/path/to/project`. Audited node types (`trigger`, `task_input`, `local_model`, `agent`, `llm_judge`, `shell`, `condition`, `loop_guard`, `for_each`, `data_transform`, `json_validator`, `output`) run with strict workspace containment, audited agent tool allowlisting (`read_file`, `write_file`, `edit_file`, `delete_file`, `list_files`, `find_files`, `grep_search`, `code_symbols`, `run_cmd`), and MCP/skills/RAG disabled.

---

## Container Deployment (Docker & Compose)

The repository includes a multi-stage [`Dockerfile`](../../docker/Dockerfile) (building pure headless `loors` + frontend `dist/`, running as non-root user `loors` with `bubblewrap`) and [`docker-compose.yml`](../../docker/docker-compose.yml):

```bash
export LOORS_TOKEN="$(openssl rand -hex 32)"
export OPENAI_API_KEY="sk-..."

# Start the headless server + Web Panel on 127.0.0.1:7700
docker compose -f docker/docker-compose.yml up -d --build loors-server

# Also start the multi-workflow service daemon (reading ./workflows/*.loors.json) on 127.0.0.1:7701
docker compose -f docker/docker-compose.yml --profile daemon up -d --build
```

Give each container a data volume of its own, as the compose file does. Two containers on one volume cannot tell each other's runs from those of a process that died, and would resume them twice.

The HTTP health check covers the server. Before deploying workflows that execute shell commands, verify that the container runtime permits Bubblewrap to create a user namespace as the service user:

```bash
docker compose -f docker/docker-compose.yml run --rm --no-deps --entrypoint bwrap loors-server --unshare-user --ro-bind / / /bin/true
```

If this check reports a namespace permission error, shell workflows using `linux-standard` require a host or container runtime configured to support unprivileged user namespaces. The web panel, metrics, and workflows without shell tools can still run.

Setting `LOORS_SHELL_ISOLATION=host` inside the container lets shell commands access files and environment variables available to the service user, including mounted data and provider credentials. Reserve this setting for trusted workflows in a dedicated container.

### systemd Unit Example (Linux)

```ini
[Unit]
Description=Loors Autonomous Workflow Daemon
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=loors
Group=loors
Environment=LOORS_DATA_DIR=/var/lib/loors
EnvironmentFile=/etc/loors/secrets.env
ExecStart=/usr/local/bin/loors daemon --dir /etc/loors/workflows --health-host 127.0.0.1 --health-port 7701 --jsonl
Restart=on-failure
RestartSec=5
KillSignal=SIGTERM
TimeoutStopSec=20

[Install]
WantedBy=multi-user.target
```

---

## Environment Variable Reference

| Variable | Purpose |
| :--- | :--- |
| `LOORS_DATA_DIR` | Override root state directory (equivalent to `--data-dir`) |
| `LOORS_TOKEN` | Single Bearer token for `loors serve` (min 32 printable ASCII chars) |
| `LOORS_TOKENS_FILE` | Path to multi-token RBAC JSON file for `loors serve` |
| `LOORS_HEADLESS_RPC_ACCESS` | Global RPC ceiling: `readonly`, `approver`, `operator`, `execute`, or `full` (default: `full`) |
| `LOORS_TRUSTED_PROXY_USER_HEADER` | Reverse-proxy header name recorded in audit logs after Bearer auth |
| `LOORS_TRUSTED_PROXY_GROUPS_HEADER` / `LOORS_GROUP_ROLES` | Map the reverse proxy's group header to roles, capped by the proxy token's role |
| `LOORS_MODEL_FALLBACKS` | Models to try when a cloud model is down, e.g. `cloud::a::big>cloud::b::backup;...` (see Provider fallback) |
| `LOORS_PII_POLICY` / `LOORS_PII_CATEGORIES` / `LOORS_PII_ALLOW_PROVIDERS` | Personal-data redaction before text goes to cloud models (`off`, `tokenize`, `mask`, `block`; categories `IBAN,CARD,ES_NIE,ES_DNI,EMAIL,PHONE`; providers exempt from it) |
| `LOORS_AUDIT_LOG` | Audit log file path (default: `<data-dir>/audit.jsonl`; set `off` to disable) |
| `LOORS_RUN_STORE` | Set `off` to disable the run history database |
| `LOORS_RUN_RETENTION_DAYS` | Days to keep finished runs in the history (default `30`, `0` = forever) |
| `LOORS_RESUME_RUNS` | Resume interrupted runs at startup: `safe` (default), `off`, `all` |
| `LOORS_OTLP_ENDPOINT` | OTLP/HTTP collector base URL; enables trace export of finished runs |
| `LOORS_OTLP_HEADERS` | Extra OTLP request headers, `Name=value,Name2=value2` |
| `LOORS_OTLP_SERVICE_NAME` | `service.name` of exported traces (default `loors`) |
| `LOORS_TRIGGER_MAX_ATTEMPTS` | Attempts per trigger event before it goes to the dead-letter queue (default `1`; the trigger node's `maxAttempts` wins) |
| `LOORS_MODEL` | Default model path or `cloud::provider::model` URI for `loors agent` |
| `LOORS_SHELL_ISOLATION` | Override shell isolation backend (`linux-standard`, `linux`, `linux-cgroup`, `macos-standard`, `macos`, `windows-standard`, `host`) |
| `LOORS_REQUIRE_ISOLATED_TOOLS` | Set `1` to enforce strict shell sandbox & audited workflow isolation policy |
| `LOORS_SANDBOX_EXPOSE_HOME_SECRETS` | Set `1` to disable `$HOME` credential masking in Linux `bubblewrap` |
| `LOORS_ISOLATED_WORKSPACE` | Authorized project root when strict isolated workflow mode is active |
| `LOORS_DB_ALLOWED_HOSTS` | Comma-separated hosts the `database` node may reach (empty = any) |
| `LOORS_DB_REQUIRE_TLS` | Set `1` to refuse non-TLS database connections to non-loopback hosts |
| `LOORS_DB_TLS_ACCEPT_INVALID_CERTS` | Set `1` to accept self-signed PostgreSQL server certificates |
| `LOORS_HTTP_ALLOW_PRIVATE` | Set `1` to allow private/loopback targets in `http_request` / `notify` |
| `LOORS_HTTP_BLOCK_PRIVATE` | Set `1` to force-block private targets regardless of node settings |
| `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, etc. | Auto-detected by matching cloud providers when no explicit key is saved in `providers.json` |

## Personal-data redaction (PII)

Set `LOORS_PII_POLICY` to filter what leaves for a cloud model provider. Local models and loopback providers are never filtered, and `LOORS_PII_ALLOW_PROVIDERS=id1,id2` exempts providers you trust.

- `tokenize` replaces each value with a placeholder (`<IBAN_1>`) and puts the original back in the answer and tool arguments, streamed or not. The same value always gets the same placeholder inside a request.
- `mask` replaces with `<IBAN>` and does not restore.
- `block` refuses the call with an error when any value is found.

Detection is deterministic and checksum-validated (IBAN mod-97, Luhn cards, Spanish DNI/NIE letters), plus emails and phone numbers. It is best effort: it cannot see inside images, and free-text names and addresses are not detected. An invalid policy value blocks personal data instead of switching the protection off.

## Provider fallback and rate limits

A cloud call that gets HTTP 429 waits (the provider's `Retry-After`, otherwise 2 s then 4 s, at most 30 s) and retries up to twice. If the provider keeps limiting, returns 5xx or cannot be reached, the models listed in `LOORS_MODEL_FALLBACKS` are tried in order: `LOORS_MODEL_FALLBACKS="cloud::openai::gpt-x>cloud::anthropic::claude-y>cloud::groq::llama-z"` (separate several chains with `;`; the first model of a chain is the one it protects).

Nothing is retried once the first token has been delivered, and authentication, bad-request and policy errors are never hidden behind another model. Each fallback model goes through the personal-data policy of its own provider, and token usage and budgets are recorded against the model that actually answered.

## Structured output (JSON Schema)

A custom node in Prompt mode accepts `outputSchema`, a JSON Schema as text. Loors appends the schema to the prompt, extracts the JSON from the answer (bare, fenced or surrounded by prose) and validates it. If it does not fit, the model is shown the exact problems (`$.lines[1]: missing required property 'qty'`) and asked to correct it, up to `schemaRepairAttempts` times (default 2, maximum 5; each attempt counts against the run's LLM call limit and budgets). A valid answer leaves the node as compact JSON as the node's output; one that never fits takes the `error` branch with the problems in the log.

Supported keywords: `type` (also lists), `enum`, `const`, `properties`, `required`, `additionalProperties: false`, `items`, `minItems`, `maxItems`, `minLength`, `maxLength`, `minimum`, `maximum`, `anyOf`, `oneOf`. Other keywords are ignored rather than rejected. It works the same on local and cloud models; provider-native constrained decoding is not used yet.

## HTTP transport

`serve` and the daemon health port speak HTTP/1.1 through one gateway built on `hyper`. It enforces: 64 KiB of headers, a 15 s header and body read timeout, 32 MiB request bodies (413 when declared larger), refusal of duplicated `Host`/`Authorization`/`Origin`/`Content-Length` headers and of repeated query parameters, merging of other duplicated headers (for example `X-Forwarded-For`), origin-form targets only, and at most 64 requests per keep-alive connection. Transfer-Encoding wins over Content-Length and the connection is closed afterwards (RFC 9112). The event stream (`/api/events`) is streamed with a 10 s write timeout per frame, so a stalled reader is dropped. Webhook and email-webhook trigger listeners use the same gateway on their own port (2 MiB body limit, up to 32 concurrent connections, requests handled in parallel), and `serve` also exposes every running webhook service at `POST /webhooks/<service_id>` on the panel port. That route does not take the panel token: each service checks its own bearer token or HMAC signature, and every call is written to the audit log as `webhook`. An unknown or stopped service answers 404.

## Slack (Socket Mode)

A `trigger` node with `triggerType: slack` connects out to Slack over a WebSocket, so it needs no public URL, open port or reverse proxy. Create a Slack app with Socket Mode enabled, an app-level token (`xapp-…`, scope `connections:write`), the `app_mentions:read` and `im:history` event subscriptions and, to answer, a bot token (`xoxb-…`, scope `chat:write`).

| Key | Meaning |
|---|---|
| `slackAppToken` | App-level token, supports `${ENV_VAR}` (required) |
| `slackBotToken` | Bot token handed to the run's Slack notify nodes (optional) |
| `slackAllowedChannels`, `slackAllowedUsers` | Comma-separated IDs. At least one list is required; when both are set, both must match |

The service reacts to `@app` mentions, direct messages and slash commands; bot messages, edits and ordinary channel chatter are ignored. The text (without the mention) goes into the trigger's `payloadTemplate`. Every envelope is acknowledged, and the Slack event id is the idempotency key, so a message Slack redelivers starts one run only. The connection is renewed when Slack asks and retried with backoff (1 s up to 60 s) after errors.

A `notify` node with `channel: slack` answers: with `botToken` and `chatId` it posts through `chat.postMessage`; with only `webhookUrl` it uses an incoming webhook. Inside a Slack-triggered run, empty `chatId`, `botToken` and `threadTs` are filled from the message, so the reply lands in the same channel and thread.

## OAuth connections

An HTTP Connector node can call an API as a registered application instead of carrying a hand-pasted token. Set `connection` on the node to the id of a connection; Loors fetches, caches and renews the access token and sets the `Authorization` header itself.

Connections live in `connections.json` in the data directory (`LOORS_DATA_DIR`, or the user data folder) and hold no secrets: `clientSecret` must be a `${ENV_VAR}` reference.

| Key | Meaning |
|---|---|
| `id` | Lowercase letters, digits, `-` and `_` |
| `preset` | `ms365` (needs `tenant`) or `google`; fills token URL, device URL, scope and allowed hosts |
| `grant` | `client_credentials` (service account) or `device_code` (a person authorizes once) |
| `tokenUrl`, `deviceUrl`, `clientId`, `clientSecret`, `scope` | Provider settings; plain `http` is accepted for loopback only |
| `allowedHosts` | Hosts that may receive the token: exact names or `*.suffix`. Required; a bare `*` is refused |

Management RPCs: `list_connections` (Approver and Full), `save_connection`, `delete_connection`, `authorize_connection_start` and `authorize_connection_poll` (Full only). For `device_code`, `authorize_connection_start` returns a code and a URL for the person to open; `authorize_connection_poll` completes the exchange.

Security notes:
- The token is sent only to `allowedHosts`, and never after a redirect to another host.
- Refreshes are single-flight per connection (providers that rotate refresh tokens would otherwise invalidate each other) and happen 60 s before expiry. A `401` invalidates the cached token and retries once.
- Refresh tokens are kept only in the operating system credential store (Windows and macOS). Where none exists they stay in memory and the connection must be authorized again after a restart.

### Email with OAuth (XOAUTH2)

The Email node and the email trigger accept `connection` instead of a password: IMAP uses `AUTHENTICATE XOAUTH2` and SMTP uses `AUTH XOAUTH2`, with the connection's access token. The mail server host must be in the connection's `allowedHosts`, otherwise nothing is sent. A refused token invalidates the cached one, so the next attempt renews it. The IMAP/SMTP user is still `imapUser` / `smtpUser`.

Microsoft 365 needs the mail scopes and hosts set explicitly (the `ms365` preset defaults to Graph):

```json
{ "id": "ms365-mail", "preset": "ms365", "tenant": "contoso.onmicrosoft.com",
  "grant": "device_code", "clientId": "…", "clientSecret": "${MS_MAIL_SECRET}",
  "scope": "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send",
  "allowedHosts": ["outlook.office365.com", "smtp.office365.com"] }
```

With `client_credentials` use the scope `https://outlook.office365.com/.default` and grant the app the IMAP/SMTP application permissions in Entra, plus a service principal for each mailbox in Exchange Online. SMTP AUTH must be enabled for the mailbox. Gmail works the same way with `https://mail.google.com/` and the hosts `imap.gmail.com` and `smtp.gmail.com`.

### MCP over HTTP

An MCP server can be remote: set `url` instead of `command` (in the MCP node, or in `mcp_servers.json`). Loors speaks MCP Streamable HTTP: every message is a `POST`; the answer is JSON or an SSE stream; the `Mcp-Session-Id` the server assigns and the negotiated `MCP-Protocol-Version` go on every later request, and the session is closed with a `DELETE`.

| Key | Meaning |
|---|---|
| `url` | Endpoint. Plain `http` only for loopback, or for a server marked private and without OAuth |
| `connection` | OAuth connection whose token is sent as `Authorization` (renewed once after a `401`) |
| `headers` | Extra headers. Any header whose name suggests a credential (`auth`, `key`, `token`, `secret`, `cookie`) must use `${ENV_VAR}`; `Host`, `Content-Type`, `Accept` and the MCP session headers are managed by Loors |
| `allowPrivateNetwork` | This server lives on a private network. The SSRF guard is lifted for it only; `LOORS_HTTP_BLOCK_PRIVATE=1` still overrides it |

Redirects are never followed. Server-initiated requests (sampling, roots) are ignored because Loors declares no client capabilities. Isolated Workflow mode disables MCP entirely, as it does for local servers. If the server drops the session (`404`), the call fails and the session must be reconnected; a tool call that may have run is never retried.

Not covered yet: the authorization-code + PKCE flow, a management UI, the email gate channel, resuming an interrupted SSE stream and a settings screen for remote servers (they are configured in the node or in `mcp_servers.json`).

## Deleted-session markers (Windows)

Deleting a session leaves a small marker in the Windows Credential Manager so an old copy of that session cannot be restored. Markers expire after 7 days (`LOORS_DELETION_MARKER_DAYS`, minimum 1) because the Credential Manager has a limited quota and one entry per deleted session would eventually make saving sessions fail. Markers created by older versions start their 7 days the first time the session list is read.

## Human Gate forms and four eyes

A Human Gate can ask the reviewer to fill in a form instead of only approving. Set `formSchema` to a JSON Schema object on the gate node (flat fields: text, number, integer, boolean, `enum`; `maxLength` over 200 or `format: "textarea"` gives a text area) and, optionally, `formDefaults`, a JSON object that may use `{{variables}}` and pre-fills the form (for example with what an extraction node read from an invoice).

| Key | Meaning |
|---|---|
| `formSchema` | JSON Schema of the form. An approval is refused unless it carries `data` that validates against it. A rejection needs no data |
| `formDefaults` | Values the form starts with |
| `fourEyes` | The principal that started the run cannot decide this gate. The check uses the verified identity (token id, `studio:<user>`); a decision without an identity is refused |

What happens with the answer:
- The submitted data goes to the next nodes as `{{gate_data}}` (JSON) and what the reviewer changed from the pre-filled values as `{{gate_diff}}` (`{"field": {"from": …, "to": …}}`).
- The data is stored with the gate in the run history and both are written to the gate audit log (`data`, `diff`), so you can see how often and how a human corrected the extraction.
- `list_pending_gates` returns `form_schema`, `form_initial` and `four_eyes`, and `resolve_human_gate` accepts `decision.data`. Validation and the four-eyes rule run on the server whichever door the decision comes through.

A gate with a form is answered in the panel: Telegram and email replies carry no form data, so they are not used for it (a log line says so). Runs started by a trigger count as started by that service, so any person can decide them. In the single-user desktop app everything is started by the same person, so do not enable `fourEyes` there.

## Human Gate service levels (SLA)

A gate that waits too long can remind, escalate and finally expire. All three times are measured from the moment the gate was first opened, so they survive a restart: a notice that already went out is not repeated and one that became overdue while the server was down is sent when it comes back (an overdue escalation is sent instead of the reminder).

| Key | Meaning |
|---|---|
| `remindAfterMinutes` | Reminder (0 or empty = none). Fractions are allowed |
| `escalateAfterMinutes` | Escalation; must be later than the reminder |
| `escalateEmailTo` | Comma-separated recipients of the escalation e-mail; empty = the gate's own recipients |
| `timeoutMinutes` | Expiry (existing key) |
| `businessHours` | Optional working hours, e.g. `Mon-Fri 09:00-18:00` (also `Mon,Wed-Fri 08:00-16:00`; Spanish day names work). When set, the three times above count working time only |
| `timeZone` | IANA zone of the working hours (default: the server's) |
| `holidays` / `holidaysFile` | `YYYY-MM-DD` list, and/or an iCalendar file whose all-day events are holidays |

Each notice is recorded once in the run history (`reminded_ms`, `escalated_ms`; only the process that records it sends it), emitted as a `human_gate_sla` event, written to the gate audit log (`outcome` `reminder` / `escalated`) and, when the gate has e-mail recipients, e-mailed. `list_pending_gates` returns `sla_stage` so a panel can highlight escalated gates, and the gate dialog shows a banner. A gate with a form has no e-mail (see above), so there the event, the audit entry and the panel banner are the notices.

Not covered: delegation and absences, a directory of substitutes (the escalation list is static configuration), and chat (Telegram/Slack) reminders.


## Human Gate approval links

A gate's notification e-mail can carry two single-use links, **Approve** and **Reject**, so people decide with a click instead of replying with a code. The reply flow keeps working.

Enable with two settings on the server:

| Setting | Meaning |
|---|---|
| `LOORS_APPROVAL_LINK_SECRET` | Signing secret, at least 32 characters. Without it no link is issued and every link is refused |
| `LOORS_PUBLIC_URL` | Address people reach this server at (`https://…`, or `http://` on loopback only). The gate node can override it with `approvalLinkBaseUrl` |

How it behaves:

- Every recipient gets their own e-mail with their own links. The decision is recorded as `link:<address>`, channel `link`, so the audit log and the four-eyes rule (the person who started the run cannot decide) apply to link decisions too.
- Opening a link (`GET`) only shows a confirmation page, so mail scanners that prefetch URLs cannot decide anything. Pressing the button (`POST`) decides.
- A link works once. The first use is recorded in the run history (`gate_links`); the Approve and Reject links of the same message are independent, and once the gate is decided both show "already decided". A refusal (four eyes) does not spend the link.
- Links expire with the gate (the timeout, in working time if business hours are set), or after 24 hours if the gate never expires. Forged, tampered, expired or unknown links all answer the same 404 page.
- A gate with a form is never approved from a link (the form is filled in in the panel); it can still be rejected. Form gates send no e-mail anyway.
- SLA reminders and escalations carry links for whoever they are sent to.
- The `/approve/<token>` route needs no API token (the token is the credential), sits behind the gateway's request limits, and is written to the audit log (`approval_link`).

Not covered: revoking the links of one gate before it ends, links in Telegram/Slack, and rate limiting of the route beyond the gateway's own limits.

## Operator Inbox and published workflows

The **Inbox** (rail button) is one place for a non-technical person: the gates waiting for them (with forms, four-eyes notes and SLA state), the workflows published for them with a form for their inputs, and the latest runs. It works in the desktop app and in the web panel, and refreshes every 10 seconds. Each list is independent, so a role without access to one still sees the others.

A builder publishes a workflow on its entry node (**Publish for operators** in the Inspector):

| Key (entry node `task_input` or `trigger`) | Meaning |
|---|---|
| `publishedForOperators` | `true` to list it for operators |
| `description` | One line shown in the Inbox |
| `inputSchema` | JSON Schema object; its flat fields (text, number, boolean, `enum`) become the form |

The `operator` role (see the roles table) may call `list_published_workflows` and `launch_published_workflow` (`name`, `inputs`) and nothing else that starts work. The server checks `inputs` against the schema, then writes them into the entry node's text (`prompt`, or `payloadTemplate` on a trigger): `{{input.name}}` is replaced where it appears, and otherwise an `Inputs:` list is appended. `{{` inside a value is broken up so typed text can never act as one of the run's own variables. Every launch gets its own tab, so launches never cancel each other, and the run is recorded as started by the caller (this is who the four-eyes rule excludes). A workflow that is missing and one that is not published answer the same way.

In the web panel, tokens with the `readonly`, `approver` or `operator` role see only the Inbox (a full page with a **Sign out** button); the Studio is shown to `execute` and `full`. The panel asks the server which role the token has with the `whoami` RPC, which every role may call.

What the published workflow can do (shell, HTTP, e-mail...) is what its builder gave it; publish only what an operator should be able to trigger. **Change:** `operator` used to be an alias of `execute`; it is now its own role, so tokens that relied on the alias should say `execute`.

## Result files of a run

A workflow can keep the files a run produces so people download them later, from the Inbox or the API. On the entry node set `artifacts` (**Files to keep from this run** in the Inspector): patterns relative to the project folder, comma or line separated, e.g. `report.pdf, out/*.csv`. A `*` or `?` works in the file name only; absolute paths, `..` and wildcards in folder names are ignored.

When the run ends (whatever the outcome), the regular files that match and were created or changed since the run started are copied to `<data dir>/runs/<run id>/artifacts/`. Symbolic links are never followed, the folder must resolve inside the project folder, and the limits are 100 files, 32 MiB per file and 256 MiB per run (anything over is skipped).

- `POST /api/rpc/list_run_artifacts` (`runId`) lists `{name, size}`; roles `approver` and above.
- `GET /api/runs/<run id>/artifacts/<file name>` downloads one file (`Content-Disposition: attachment`, `nosniff`, a locked-down CSP), same roles, written to the audit log as `download_run_artifact`. The file name must match a kept file exactly; anything with a path in it is a 404.

Not covered: runs resumed after a restart only see files changed since the process restarted, and files are kept as long as the data directory is (no automatic cleanup yet). The Inbox is a web-panel feature; the desktop app does not show it.

## Value checks (`json_validator` rules)

A language model can read a document wrongly and sound sure, so what must be right is checked by code. The `json_validator` node takes an optional `rules` setting (a JSON array). After the usual shape check, every rule runs; if any fails the node leaves by `invalid`, `{{judge_reason}}` and `{{stderr}}` list **every** failure (not just the first), and the data stays in `{{custom_output}}` so a Human Gate with a form can show it for correction. Rules that cannot be read stop the run instead of checking nothing.

```json
[
  {"field": "supplier.nif", "check": "spanish_id"},
  {"field": "iban", "check": "iban"},
  {"field": "date", "check": "date", "format": "dmy", "max": "2030-01-01"},
  {"check": "sum", "fields": ["base", "iva"], "equals": "total", "tolerance": 0.01},
  {"field": "currency", "check": "enum", "values": ["EUR", "USD"]},
  {"field": "po", "check": "regex", "pattern": "^PO-\d{4}$", "optional": true}
]
```

| Check | Passes when |
|---|---|
| `required` | the field is present and not empty |
| `spanish_id`, `nif`, `nie`, `cif` | the control letter or digit is right (`spanish_id` accepts any of the three) |
| `ssn`, `ein`, `us_routing`, `us_zip`, `us_phone`, `us_state` | US Social Security Number, EIN, ABA routing number (checksum), ZIP/ZIP+4, North American phone, USPS state code |
| `tax_id` | Tax id for `country` (ES, US, FR, DE, GB, MX, BR) |
| `pack` | Format from `<data dir>/rule-packs.json` (`regex`, `strip`, `checksum` = none/luhn/weighted, `weights`, `modulus`, `message`); see the manual, chapter 10 |
| `iban` | 15–34 characters and the mod-97 check |
| `luhn` | card-style digits (8 or more) pass Luhn |
| `date` | a real calendar date in `format` `iso` (default), `dmy` or `mdy`; optional `min`/`max` as `YYYY-MM-DD` |
| `number`, `range` | a number (`1234.56`, `1.234,56`, `1,234.56`, `€ 12,5`); `range` takes `min`/`max` |
| `regex` | matches `pattern` (size-limited) |
| `enum` | equals one of `values` (case-insensitive) |
| `email` | looks like an address |
| `sum` | `fields` add up to the field named in `equals`, within `tolerance` (default 0.01) |

`field` is a dotted path (`customer.nif`, `lines.0.amount`). A missing or empty value fails, unless the rule has `"optional": true`. `message` replaces the default text. These are format and arithmetic checks: a valid NIF or IBAN only means it is well formed, not that it exists or belongs to the supplier.

## Word and Excel templates

`create_word` and `create_excel` can fill a document someone designed instead of generating one. Set `templatePath` (a `.docx` or `.xlsx` inside the project folder); the JSON source must then be an **object**, and the output path must have the template's extension. Only the text of the document's XML is rewritten: styles, headers and footers, formulas, charts, images and every other part are copied byte for byte.

| Placeholder | Meaning |
|---|---|
| `{{name}}`, `{{customer.address.city}}`, `{{lines.0.amount}}` | A value from the JSON (dotted path) |
| `{{name\|upper}}`, `{{name\|lower}}`, `{{total\|number}}` | Filters; `number` reads `1.234,56` or `1,234.56` and writes two decimals |
| `{{#each lines}}` in a Word table row | The row is repeated once per item of `lines`; inside it use `{{item.field}}`, `{{item}}` and `{{index}}` (from 1) |

Word splits text into runs for its own reasons (`{{cus` `tomer}}`); the placeholder is put back together and takes the formatting of its first run. Placeholders also work in headers, footers and footnotes. Line breaks in a value become Word line breaks. In Excel a cell that holds only `{{total|number}}` (or whose value is a JSON number) becomes a number cell; any other cell becomes text. Cells with formulas are never touched, and the workbook is marked to recalculate when opened (`fullCalcOnLoad`).

If the data lacks a value the template asks for, **nothing is written** and the error lists the missing names (up to 20), unless `allowMissing` is on. An existing output file is never overwritten.

Not supported yet: images and logos, `{{#if}}`, loops in nested tables, and row loops in Excel (the rows below would shift and formulas would no longer point at the right cells; fill a fixed number of rows with `{{lines.0.x}}`, `{{lines.1.x}}`... meanwhile). Open one real template in Word / Excel / LibreOffice before relying on it: the tests use hand-made files.

## PDF pages as images (vision)

For scans and layouts that text extraction loses, `read_document` can render a PDF's pages as PNG images for a vision model. Turn on `renderPages` (**Render pages as images** in the Inspector); `startPage` / `endPage` choose the range (at most 100 pages per node), `dpi` the resolution (50–300, default 150) and `pagesDir` the folder inside the project (default `.loors/pages/<run id>`; pages left there by an earlier render are removed first).

The node's output is a **JSON list of image paths** relative to the project folder, in page order. Typical use: `read_document` (render) → `for_each` over `{{node:<id>}}` → a model node with `imagePath` set to `{{item}}` and a prompt that asks for the structured fields → `json_validator` with `rules`. A model node takes one image, so each page is one call.

Rendering runs `pdftoppm` (Poppler) as an external program: install `poppler-utils` (it is in the container image), or set `LOORS_PDFTOPPM` to its path. It is only executed, never linked, which keeps the project's licence rule. The PDF must be a file under 100 MiB and the render stops after 3 minutes. A missing renderer gives an error that says how to install it.

## Testing workflows: `loors test` and `dry-run`

```powershell
loors test invoices.suite.json --junit report.xml
loors dry-run invoices.loors.json -p "invoice 42"
```

`test` runs every case of a suite with **nothing real executed**: the nodes that reach outside the run (model calls, shell and custom commands, git, e-mail, notifications, databases, HTTP requests, document writers and Human Gates) are answered by *fixtures*. A case costs nothing, gives the same answer every time, and fails with a message if a node has no fixture, instead of running it for real. The exit code is 1 when any case fails and `--junit` writes a JUnit file for CI (`--only <text>` keeps the cases whose name contains it).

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

Paths are relative to the suite file; nodes are named by id or title. **Fixtures** (`mocks`, a node name → object, or a list used one per call with the last one repeating): `output` (text or JSON), `port` (the exit taken; defaults to the node's success port), and per kind `exit_code`/`stderr` (shell), `status` (HTTP), `rows` (database), `approved`/`feedback`/`data` (gate), `passed` (judge), `route` (dispatcher). Expectations: `outcome` (default `completed`), `visited` / `notVisited`, `effects.called` / `effects.notCalled` (nodes that would have touched the outside), `output` (the run's final summary) and `nodes` (a node's last output), each with `contains`, `notContains`, `equals` or `matches` (regex), and `maxIterations`. Pure nodes (conditions, validators, transforms, loops, `for_each`) run for real, so the workflow's logic is what is being tested.

**Cassettes.** A case with `"mode": "record"` and a `cassette` path runs live (real model, real effects: use it on a safe setup) and saves what every such node produced; cases with a `cassette` and the default `mock` mode replay it, with the case's own `mocks` taking precedence. This keeps model-dependent logic testable without cost or randomness.

**Dry run.** `dry-run` walks the workflow with those nodes answering empty results and prints each call it *would* make (address, query, command...) with the variables filled in, so a new workflow can be read before it is let loose. The case mode `dryrun` does the same inside a suite.

Not covered: nodes inside sub-workflows or parallel branches run on other tasks and are not intercepted (test the sub-workflow on its own); `memory_file`, `knowledge_rag` and `read_document` run for real, so give them a throw-away workspace (`workspace` in the suite); for repetitions, a model matrix, pass@k and cost use `loors eval` (see the manual, chapter 11).

## External knowledge (Meilisearch, Qdrant, OpenSearch)

`knowledge_rag` can search the company's own service instead of indexing local files: set the node's mode to **Company search service** (`"mode": "external"`) and name a `collection`. The result goes to `{{rag_context}}` like the local modes do (`queryTemplate`, `topK` and `maxChars` apply).

Collections are declared by the administrator in `<data dir>/rag-collections.json`, so a workflow author cannot point the server at an arbitrary address or read a collection that was not opened to them:

```json
[
  { "name": "policies", "provider": "meilisearch", "url": "https://search.corp.local:7700", "index": "policies",
    "apiKeyEnv": "MEILI_KEY", "allow": ["studio:*", "token:ops-*"],
    "textField": "body", "sourceField": "file", "filter": "dept = 'sales'" },
  { "name": "contracts", "provider": "qdrant", "url": "https://qdrant.corp.local:6333", "index": "contracts",
    "apiKeyEnv": "QDRANT_KEY", "allow": ["*"], "textField": "text", "sourceField": "source",
    "embeddings": { "url": "https://llm.corp.local/v1/embeddings", "model": "text-embedding-3-small", "connection": "llm" } },
  { "name": "tickets", "provider": "opensearch", "url": "https://os.corp.local:9200", "index": "tickets",
    "connection": "opensearch-oauth", "allow": ["*"], "fields": ["title", "body"] }
]
```

- `provider`: `meilisearch`, `qdrant` or `opensearch` (also Elasticsearch). `url` and `index` (the collection for Qdrant) name the service; `textField` and `sourceField` (dotted paths allowed) say where the passage and its origin are in each hit; `filter` is sent with every query in the provider's own syntax (use it to confine a collection to a department).
- **Who may ask.** `allow` lists the people or tokens that may query it: `*`, an exact name, or a prefix ending in `*`. It is matched against whoever started the run (`studio:<user>` in the desktop app, the token id for API starts, `local` for the CLI); an empty list allows nobody, and a refused request never reaches the service. This is access per collection; permissions per document are not synchronised.
- **Authentication.** `connection` uses a named OAuth connection (see OAuth connections; its `allowedHosts` must include the service), or `apiKeyEnv` reads the key from an environment variable (`Authorization: Bearer` by default; `api-key` for Qdrant; `apiKeyHeader` overrides). Keys never live in the file.
- **Qdrant needs `embeddings`:** the question is turned into a vector by any OpenAI-compatible embeddings endpoint (`POST {model, input}`) before searching. It must be the model the documents were indexed with, or the vectors are not comparable; if the model changes, the collection has to be re-indexed with the service's own tools.
- Calls use the same protections as the HTTP node (no redirects, private and loopback addresses refused unless the collection sets `allowPrivateNetwork`), a 20-second timeout and a 4 MiB answer limit. In `loors test` such a node is answered by a fixture (`output` becomes `{{rag_context}}`).

Not covered: indexing documents into the service (use its own tooling), per-document permissions, pgvector, and the PII filter on retrieved passages.

## Pairing the desktop app

1. On the server, with the same data directory `loors serve` uses: `loors server enroll --role deploy --name "Ana"` to publish workflows from the app (without `--role` it is `operator`, which only launches and lists them; also `approver`, `execute`, `full`; `--name` says who it is for; `--days` how long the access lasts, 90 by default and 365 at most; `--minutes` how long the code lasts, up to 60).
2. In the app: **Settings → Servers → Add server**, with the address and the code.

The code works once. The app receives a token of its own, kept in the system credential store; the server keeps only hashes, in `enrollments.json`. `loors server tokens` lists the paired clients with their person, device, expiry and last use (to within five minutes), and `loors server revoke <id>` removes one at once. An expired access is renewed by pairing again under the same server name. The audit log and the publishing history show `Ana@laptop (app-1234abcd)`; the person is what the administrator wrote, the device is what the computer called itself. Over a network the address must be `https`, so put `serve` behind a TLS reverse proxy; plain `http` is accepted only for this machine (an SSH tunnel, a local container). A server started without any token (loopback only) asks for none, so pairing changes nothing there.

---

## Network: ports and protocols

### What listens

| Port | Opened by | Protocol | Bound to by default | Authentication |
| :--- | :--- | :--- | :--- | :--- |
| 7700 (`--port`) | `loors serve` | HTTP/1.1: web panel, REST and RPC, Server-Sent Events (`/api/events`), `/metrics`, `/webhooks/<id>`, `/approve/…` | `127.0.0.1` (`--host`) | Bearer token. `/api/health` and `/api/enroll` (one-time code) take none; webhooks and approval links check their own secret |
| `--health-port` (7701 in the compose file) | `loors up`, `loors daemon` | HTTP/1.1: `/health`, `/metrics` | `127.0.0.1` (`--health-host`) | None: do not expose it |
| 14290 (`webhookPort`) | a `webhook` trigger | HTTP/1.1 | `127.0.0.1` (`webhookHost`) | Bearer token or HMAC signature. `webhookPort: 0` opens no port: use `/webhooks/<id>` on 7700 |
| 14291 (`emailWebhookPort`) | an e-mail webhook trigger | HTTP/1.1 | `127.0.0.1` | Token |

Loors does not terminate TLS. To reach a server from another machine, keep `serve` on `127.0.0.1` (or a private network) and publish it through a reverse proxy with a certificate (nginx, Caddy, Traefik), or through a VPN or SSH tunnel. With a proxy, only 443 needs to be open in the firewall; disable response buffering for `/api/events`. The desktop app accepts `https` addresses, and `http` only for its own machine.

For example, with Caddy:

```
loors.example.com {
    reverse_proxy 127.0.0.1:7700 {
        flush_interval -1
    }
}
```

### What goes out

Only what the workflows and settings use:

| Destination | Protocol and usual port |
| :--- | :--- |
| Cloud model providers, HTTP nodes, OAuth token endpoints | HTTPS 443 |
| Telegram; Slack (Socket Mode) | HTTPS 443; HTTPS and WebSocket (`wss`) 443 |
| E-mail nodes and triggers | SMTP 587, IMAP 993 (TLS) |
| Databases | PostgreSQL 5432, MySQL 3306, SQL Server 1433, Oracle 1521 |
| Trace export (`LOORS_OTLP_ENDPOINT`) | OTLP over HTTP, 4318 |
| Update check, `llama.cpp` downloads | HTTPS 443 (GitHub) |

The server never connects back to the desktop app: the app always starts the connection.

---

## Published workflows that stay running

A deployment is a workflow the server keeps running with its `trigger` node, and starts again after a restart. From the app, the **Publish to a server** button in the Studio sends the open workflow, and **Settings → Servers → Workflows** lists what each server runs, pauses or resumes it, goes back to a version or deletes it. The same view shows each workflow's latest runs with what every step produced, and the approvals waiting on that server, which can be answered there. The same is available over RPC (`POST /api/rpc/<command>`):

| Command | Body | Effect |
| :--- | :--- | :--- |
| `publish_deployment` | `{"graph": …, "name": "…", "note": "…"}` | Saves a new version and switches to it. Nothing changes if it cannot start |
| `list_deployments` | | Workflows, state and versions (any role) |
| `activate_deployment` | `{"id": "…", "version": 2}` | Resumes; with `version`, goes back to that one |
| `pause_deployment` / `delete_deployment` | `{"id": "…"}` | Stops it; delete also forgets its versions |

All but the list need the `deploy` or `full` role. A client without `full` can only publish steps that do not run programs or write files (triggers, inputs, models, judges, conditions, loops, data transforms, HTTP, notifications, e-mail without an `.eml` path, human gates, outputs), so that publishing cannot be turned into more permissions on the server. E-mail steps may not attach files, entry steps may not keep result files (`artifacts`), no step may set `allowPrivateNetwork`, and nothing published may name a value kept on the server (`${secret:…}` or `${VAR}`): a step could carry it to an address the publisher chose and read it there. A workflow that uses the server's secrets or settings is published with the `full` role. With `LOORS_REQUIRE_ISOLATED_TOOLS=1`, and the data directory outside `LOORS_ISOLATED_WORKSPACE`, a publisher can also publish Run Command and Agent steps, which then run sandboxed, and keep result files of folders inside `LOORS_ISOLATED_WORKSPACE`. Accounts a publisher adds cannot carry a client secret, and their sign-in addresses must be public.

A workflow with **Sub-workflow** steps is published with those files inside it, so publish again after changing one. Without the `full` role, their steps follow the same rules as the main workflow.

Picking another **Active** version asks for confirmation before the server switches.

**Changes** compares two versions: steps added and removed, settings before and after, and connections. Values that look like credentials are shown as `••••`.

### Secrets on a server

Set them from the app (**Settings → Servers → Workflows → Secrets**, or the publish window); a workflow names them as `${secret:name}`. They can be replaced and deleted but never read back. This needs the `deploy` role.

Many servers have no system credential store. Give `serve` a key file instead, outside the data directory and readable only by the service user:

```bash
openssl rand -base64 48 > /etc/loors/secret.key && chmod 600 /etc/loors/secret.key
export LOORS_SECRET_KEY_FILE=/etc/loors/secret.key
```

The values are then stored in `vault.json` in the data directory, encrypted with AES-256-GCM. Back the key up apart from the data: without it they cannot be recovered.

### Accounts on a server

**Accounts**, next to Secrets, adds and authorizes the accounts the server signs in with. A server has no browser to return to, so it can only use an application's own credentials or a code typed on another device. The client secret is a `${secret:name}`. Without the `full` role an existing account cannot be changed: delete it and add it again. Google does not allow mail access with a code.

Each new pairing is written to the audit log and to the server's output.

Publishing is refused while the server lacks a secret, environment variable, signed-in account, absolute workspace folder or sub-workflow file the graph names. The last 20 versions are kept in `deployments.json` in the data directory, readable only by the service user. The graph is stored as published, so write credentials as `${secret:name}` or `${ENV_VAR}`, not as literal values.
