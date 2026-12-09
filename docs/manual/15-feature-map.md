# 15. Feature map

Every capability in the enterprise release line: where to find it, how to enable it and where it is documented. "UI" is the place in the Inspector or panel; "Server" is an environment variable or file.

## Reliability and operations

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| Run history in SQLite | Automatic; `LOORS_RUN_STORE`, `LOORS_RUN_RETENTION_DAYS` | [11](11-testing-and-operations.md#run-history) |
| Checkpoints, resume and replay | Automatic; `LOORS_RESUME_RUNS`; `resume_run` / `replay_run`; node `resumeSafe` | [11](11-testing-and-operations.md#resuming-runs) |
| Durable human gates | Automatic | [8](08-human-gates.md#durability) |
| Durable trigger queue and dead letters | Automatic; `maxAttempts`; `list/retry/discard_trigger_event` | [11](11-testing-and-operations.md#trigger-queue-and-dead-letters) |
| Usage, cost and budgets | `get_run_usage`, `get_usage_summary`, `set_budget` | [11](11-testing-and-operations.md#usage-cost-and-budgets) |
| OpenTelemetry traces and replay | `LOORS_OTLP_*` | [11](11-testing-and-operations.md#tracing-opentelemetry) |
| Prometheus metrics | `GET /metrics` | [11](11-testing-and-operations.md#metrics) |
| HTTP gateway | `serve`, health ports, webhook listeners | [Headless guide](16-headless-deployment.md#http-transport) |

## Models

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| Retry on rate limits and fallback models | `LOORS_MODEL_FALLBACKS` | [6](06-models-and-providers.md#rate-limits-and-fallback) |
| Personal-data redaction | `LOORS_PII_POLICY` | [6](06-models-and-providers.md#personal-data-redaction) |
| Structured output with repair | `agent` / `llm_judge` / custom Prompt node `outputSchema`, `schemaRepairAttempts` | [6](06-models-and-providers.md#structured-output) |

## Access and security

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| Roles incl. `approver` and `operator` | Tokens file; `LOORS_HEADLESS_RPC_ACCESS` | [9](09-operators.md#roles) |
| SSO groups to roles | `LOORS_TRUSTED_PROXY_GROUPS_HEADER`, `LOORS_GROUP_ROLES` | [9](09-operators.md#roles) |
| Signed webhooks and provider signatures | Trigger `webhookSigningSecret` | [7](07-integrations.md#webhooks) |
| Panel adapts to role (Inbox-only) | Automatic via `whoami` | [9](09-operators.md#what-each-role-sees-in-the-web-panel) |
| Deletion markers that expire (Windows) | `LOORS_DELETION_MARKER_DAYS` | [13](13-configuration-reference.md) |

## Connectors

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| OAuth connections (client credentials, device code; MS365, Google) | `connections.json`; node `connection` | [7](07-integrations.md#oauth-connections) |
| E-mail with XOAUTH2 | `email` node / trigger `connection` | [7](07-integrations.md#e-mail-with-oauth-xoauth2) |
| MCP over HTTP | `mcp_server` node `url`, `connection` | [7](07-integrations.md#mcp) |
| Slack Socket Mode trigger and notify | Trigger `slack…` settings | [7](07-integrations.md#slack-socket-mode) |
| SQL Server (and Oracle) in `database` | UI: Database node → engine; `mssql://` URL in an env var | [7](07-integrations.md#databases) |
| Webhooks on the panel port | `POST /webhooks/<service id>` | [7](07-integrations.md#webhooks) |

## People in the loop

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| Gate forms, defaults, diff | UI: Human Gate → Form; `formSchema`, `formDefaults` | [8](08-human-gates.md#forms) |
| Four eyes | UI: Human Gate → Four eyes | [8](08-human-gates.md#four-eyes) |
| SLA: reminder, escalation, working hours, holidays | UI: Human Gate → Remind / Escalate / Time zone / Holidays | [8](08-human-gates.md#service-levels-sla) |
| Approval links in e-mail | Server: `LOORS_APPROVAL_LINK_SECRET`, `LOORS_PUBLIC_URL` | [8](08-human-gates.md#approval-links) |
| Operator Inbox | Rail → Inbox (web panel); role `operator` | [9](09-operators.md#the-inbox) |
| Publish for operators, typed launch form | UI: entry node → Publish for operators → Inputs (JSON Schema) | [9](09-operators.md#publishing-a-workflow) |
| Result files and downloads | UI: entry node → Files to keep from this run | [9](09-operators.md#result-files) |

## Documents and knowledge

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| Value checks (NIF/NIE/CIF, IBAN, dates, sums…) | UI: JSON Validator → Value checks (JSON array) | [10](10-documents-and-data.md#value-checks) |
| Word and Excel templates | UI: Create Word / Excel → Template | [10](10-documents-and-data.md#word-and-excel-templates) |
| PDF pages as images for vision | UI: Read Document → Render pages as images | [10](10-documents-and-data.md#pdf-pages-as-images) |
| External search (Meilisearch, Qdrant, OpenSearch) | UI: Knowledge → Company search service; `rag-collections.json` | [10](10-documents-and-data.md#knowledge-local-and-external) |

## Testing

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| `loors-cli test` with fixtures, cassettes, JUnit | Suite JSON | [11](11-testing-and-operations.md#testing-workflows) |
| `loors-cli eval`: repetitions, models, pass@k, cost | Eval JSON | [11](11-testing-and-operations.md#measuring-a-workflow-with-eval) |
| `loors-cli dry-run` | Command | [11](11-testing-and-operations.md#testing-workflows) |

## Research workflows

| Capability | Where / how | Details |
| :--- | :--- | :--- |
| Shared research store (claims, evidence, dead ends, scores) | Automatic per run; `researchCampaign` on the entry node shares one between runs; `{{research:digest}}` | [4](04-workflow-studio.md#variables) |
| Independent check with `pass` / `fail` / `violation` | `verifier` node | [5](05-node-reference.md#verifier) |
| Several attempts at once, then pick the best verified one | `parallel_map` + `select` nodes; `{{variant}}`, `{{branch_index}}` | [5](05-node-reference.md#parallel-attempts) |
| Outside sources saved as text with origin, noted in the notebook and indexed | `knowledge_ingest` node | [5](05-node-reference.md#knowledge-ingest) |
| Python that keeps its variables between steps, in Docker (no network), a Loors-managed virtual environment, an environment of your own (venv, conda) or the machine's Python; optional packages and variables kept on disk; the same sessions for agents | `kernel` node; agent tool `python_exec` | [5](05-node-reference.md#python-kernel) |
| A report of the notebook as Word / PDF (claims, evidence, sources, dead ends) | `research_state` with `op: report` → `create_word` / `create_pdf` | [5](05-node-reference.md#research-notes) |
| Notes a node or an agent can write and read | `research_state` node; agent tools `research_record` / `research_recall` | [5](05-node-reference.md#research-notes) |

## Verification status

| Area | Status |
| :--- | :--- |
| External search | Verified against real Meilisearch, Qdrant and OpenSearch containers (Qdrant with a stub embedder) |
| PDF page rendering | Verified with real Poppler on Linux (the container image's package); Windows build not yet verified |
| Inbox and inbox-only mode | Verified in a browser with `operator` and `full` tokens; gate cards and downloads not yet seen |
| Microsoft 365 / Google OAuth and mail, Slack, SQL Server, MCP over HTTP | Verified with simulated servers only; test against your tenant before relying on them |
| Word / Excel templates | Verified with hand-made files; open one real template in Office before relying on it |

## Known limits (by area)

- **Connections**: no authorization-code + PKCE flow; no management screen; no OAuth for the gate e-mail channel.
- **MCP**: no resumable SSE; sampling and roots ignored.
- **Gates**: no nested form fields; no delegation or absences; no chat reminders; no per-gate link revocation.
- **Operators**: no launcher filter, no stop, no file upload input.
- **Artifacts**: no automatic cleanup; whole-file downloads only.
- **Templates**: no images, `{{#if}}`, nested loops or Excel row loops.
- **Testing**: swarm workers not intercepted and sub-workflows unverified (the branches of a fan-out are intercepted); `eval` runs sequentially and has no judge-model assertions.
- **Knowledge**: no ingestion, per-document permissions, pgvector or PII filter on retrieved text.
- **Operations**: no orderly stop that keeps waiting runs; no work calendars for cron; Control Tower panel views and budget alert views not built.
