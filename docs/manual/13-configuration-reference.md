# 13. Configuration reference

## Files and folders

All paths are inside the data directory (`--data-dir`, `LOORS_DATA_DIR`, or the user data folder) unless noted.

| Path | Purpose | Written by |
| :--- | :--- | :--- |
| `workflows/*.loors.json` | Workflow library; `daemon --dir` and the Inbox read it | Studio, you |
| `loors.db` | Run history, checkpoints, gates, trigger queue, usage, budgets, link use | Engine |
| `audit.jsonl`, `audit.jsonl.1` | Audit log | Server |
| `gate_decisions.jsonl` | Human-gate audit log | Engine |
| `runs/<run id>/artifacts/` | Result files kept from runs | Engine |
| `connections.json` | OAuth connections (no secrets) | Administrator / RPC |
| `rag-collections.json` | External search collections | Administrator |
| `rule-packs.json` | Country-specific identifier formats for `json_validator` ([chapter 10](10-documents-and-data.md#rule-packs-any-country)) | Administrator |
| `mcp_servers.json` | Global MCP servers | Settings → MCP |
| `providers.json` | Cloud provider settings | Settings → Providers |
| `chatgpt_account.json` | ChatGPT sign-in: account email, the client id OpenAI issued and this computer's id (the tokens are in the system credential store) | Settings → Providers → ChatGPT (your plan) |
| `agent_sessions/` | Agent Mode sessions | Agent |
| `attempts/<session>/` | What an attempt that did not pass had written; deleted with its session | Agent |
| `sandbox/` | Windows only: temporary files and package caches of the command sandbox, and which projects are marked for it. With the sandbox off it can be deleted | Commands |
| tokens file (anywhere, mode `600`) | RBAC tokens | Administrator |
| `<project>/.loors/pages/<run id>/` | PDF pages rendered as images | `read_document` |
| `<project>/.loors/rag-index.json` | Index of the project for the agent's searches. Git ignores it, and it can be deleted | Agent |
| `<project>/.loors/db/loors.sqlite` | Default SQLite file for `database` nodes | `database` |

## Command line

Global: `--data-dir <dir>`. `serve`: `--host`, `--port`, `--token`, `--token-file`, `--tokens-file`, `--no-auth` (loopback only), `--dist`. `up`/`daemon`: `--id`, `--dir`, `--concurrency`, `--max-concurrent`, `--run-now` (one immediate run at startup), `--health-host`, `--health-port`, `--jsonl`. `run`, `agent`, `validate`, `test`, `dry-run`: see [chapter 2](02-getting-started.md#the-cli) and `loors help`.

## Environment variables

### Server and access

| Variable | Purpose |
| :--- | :--- |
| `LOORS_DATA_DIR` | Root state directory |
| `LOORS_TOKEN` | Single Bearer token for `serve` (32+ printable ASCII) |
| `LOORS_TOKENS_FILE` | RBAC tokens file |
| `LOORS_HEADLESS_RPC_ACCESS` | Global role ceiling: `readonly`, `approver`, `operator`, `execute`, `full` (default `full`) |
| `LOORS_TRUSTED_PROXY_USER_HEADER` | Header whose value is recorded as the user in audit logs |
| `LOORS_TRUSTED_PROXY_GROUPS_HEADER`, `LOORS_GROUP_ROLES` | Map proxy groups to roles |
| `LOORS_PUBLIC_URL` | Address people reach the server at (approval links) |
| `LOORS_APPROVAL_LINK_SECRET` | Signing secret for approval links (32+ characters) |
| `LOORS_AUDIT_LOG` | Audit log path, or `off` |
| `LOORS_HEADLESS_AUTH_REQUIRED` | Set to `false` or `0` to serve without a token (default: a token is required). Only for a loopback address or a trusted network |
| `LOORS_GATE_AUDIT_LOG` | Gate audit log path, or `off` |

### Runs, history and observability

| Variable | Purpose |
| :--- | :--- |
| `LOORS_RUN_STORE` | `off` disables the history database |
| `LOORS_RUN_RETENTION_DAYS` | Days to keep finished runs (default 30; 0 = forever) |
| `LOORS_RESUME_RUNS` | `safe` (default), `off`, `all` |
| `LOORS_TRIGGER_MAX_ATTEMPTS` | Attempts per trigger event before dead letter (default 1) |
| `LOORS_OTLP_ENDPOINT`, `LOORS_OTLP_HEADERS`, `LOORS_OTLP_SERVICE_NAME` | Trace export |
| `LOORS_LOG_LEVEL` | How much Loors writes about itself to standard error: `off`, `error`, `warn`, `info` (default), `debug` or `trace`. `debug` also turns on debug-level diagnostics in the desktop app |

### Models and privacy

| Variable | Purpose |
| :--- | :--- |
| `LOORS_MODEL` | Default model for `loors agent` (path or `cloud::provider::model`) |
| `LOORS_MODEL_FALLBACKS` | Fallback chains, `a>b;c>d` |
| `LOORS_AGENT_ITERATIONS` | Agent steps per turn (default 100, range 1–200) |
| `LOORS_AGENT_TOTAL_INFERENCES` | Model calls per turn (default 300, range 1–1000) |
| `LOORS_AGENT_IDENTICAL_RESULTS` | Identical tool results in a row before the loop treats the agent as stuck (default 4, range 2–20) |
| `LOORS_AGENT_RECOVERY_ATTEMPTS` | Recovery attempts after the agent repeats the same tool results (default 2, range 0–10) |
| `LOORS_PII_POLICY`, `LOORS_PII_CATEGORIES`, `LOORS_PII_ALLOW_PROVIDERS` | Personal-data redaction |
| `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, … | Provider keys, auto-detected |

### Execution and network safety

| Variable | Purpose |
| :--- | :--- |
| `LOORS_SHELL_ISOLATION` | `linux-standard`, `linux`, `linux-cgroup`, `macos-standard`, `macos`, `windows-standard`, `host` |
| `LOORS_REQUIRE_ISOLATED_TOOLS`, `LOORS_ISOLATED_WORKSPACE` | Isolated Workflow mode and its project root |
| `LOORS_SANDBOX_EXPOSE_HOME_SECRETS` | `1` disables Linux `$HOME` credential masking |
| `LOORS_LINUX_SHELL_MEMORY_MIB` | Memory limit of an isolated Linux shell (default 4096, range 256–32768; an invalid value is an error, never a fallback to the host shell) |
| `LOORS_WINDOWS_JOB_MEMORY_MIB` | Committed-memory limit of the Windows command sandbox (default 4096, range 256–32768) |
| `LOORS_WINDOWS_JOB_CPU_PERCENT` | CPU cap of the Windows command sandbox (range 1–100) |
| `LOORS_HTTP_ALLOW_PRIVATE`, `LOORS_HTTP_BLOCK_PRIVATE` | Allow / force-block private network targets |
| `LOORS_DB_ALLOWED_HOSTS`, `LOORS_DB_REQUIRE_TLS`, `LOORS_DB_TLS_ACCEPT_INVALID_CERTS` | Database policy |
| `LOORS_PDFTOPPM` | Path to `pdftoppm` (Poppler) for PDF page rendering |
| `LOORS_DELETION_MARKER_DAYS` | Days Windows deleted-session markers last (default 7, minimum 1) |

### Development

Tests against real services are ignored by default: `LOORS_REAL_MEILI_URL` / `LOORS_REAL_MEILI_KEY`, `LOORS_REAL_QDRANT_URL`, `LOORS_REAL_EMBED_URL`, `LOORS_REAL_OS_URL`, `LOORS_REAL_PDF`.

## Ports

| Port | Used by |
| :--- | :--- |
| 7700 | `serve` (panel, API, events, metrics) in the container image |
| 7701 | Health and metrics port of `up` / `daemon` |
| 14290 | Default webhook trigger listener |
