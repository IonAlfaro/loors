# 5. Node reference

Every node has a `kind`, a title and a `config` object. Ports are listed as `in → out`. Settings marked *(optional)* may be omitted. The Inspector shows a friendly label for each setting.

## Entry and control

| Kind | Ports | Key settings | Notes |
| :--- | :--- | :--- | :--- |
| `task_input` | `exec` → `exec`, `prompt` | `workspace`, `prompt`, plus operator keys below | Starts a run, or receives `exec` from a trigger |
| `trigger` | → `exec`, `payload` | `triggerType` (`webhook`, `cron`, `interval`, `telegram`, `email`, `slack`), `payloadTemplate`, overlap policy | See [Triggers](#trigger-settings) |
| `output` | `exec` → (no outputs) | `label` | Ends a path with a labelled result |
| `condition` | `exec` → `true`, `false` | `expression` | Syntax in [chapter 4](04-harness-studio.md#variables). An expression Loors does not recognise behaves like `exit_code == 0` |
| `loop_guard` | `exec`, `feedback` → `retry`, `exhausted` | `maxIterations` (0 = unbounded, the default), `feedbackTemplate` | Bounds cycles |
| `for_each` | `exec` → `each`, `done` | `itemsSource` (default `{{agent_output}}`), `splitMode` (`auto`, `lines`, `json_array`), `maxItems` (0 = all) | Iterates a JSON list (or lines). Each pass sets `{{item}}`, `{{item_index}}` (from 1), `{{item_total}}` and the active prompt; leaves by `each`, then by `done` |
| `parallel_fanout` | `exec` → `branch_a`, `branch_b`, `merged` | `useWorktrees` | Two parallel branches |
| `subgraph` | `exec` → `ok`, `error` | `workflowPath`, `inputTemplate` | Runs another harness |
| `custom` | `exec`, `model_ref` → `ok`, `error` | `customNodeId`, `runner` (`shell`, `prompt`, `http`), templates, `branchOnExit` | Your own node; a prompt runner accepts `outputSchema` |

**Operator keys** (on the entry `task_input` or `trigger`): `publishedForOperators` (bool), `description`, `inputSchema` (JSON Schema text), `artifacts` (file patterns to keep). See [chapter 9](09-operators.md).

## Models, skills, tools and knowledge

| Kind | Ports | Key settings |
| :--- | :--- | :--- |
| `local_model` | → `model_ref` | `modelPath` (a GGUF path or `cloud::<provider>::<model>`), `contextSize` (0 = auto), `gpuLayers` (-1), `temperature`, `topP`, `maxTokens` (0 = unlimited), `flashAttn`, `mmprojPath` |
| `agent` | `exec`, `model_ref`, `skill_ref`, `mcp_ref`, `knowledge_ref`, `workspace_ref`, `feedback` → `exec`, `response` | `systemPrompt`, `tools` (list), `maxSteps` (0 = auto), `workspace` |
| `llm_judge` | `exec`, `model_ref` → `pass`, `fail` | `rubric`, `inputTemplate`; reason in `{{judge_reason}}` |
| `llm_dispatcher` | `exec`, `model_ref` → one port per route, `fallback` | `instructions`, `inputTemplate`, `routes` (`id`, `label`, `description`) |
| `skill` | → `skill_ref` | `mode` (`inject`, `on_demand`), `skillPath`, `inlineInstructions` |
| `mcp_server` | → `mcp_ref` | `serverName`, `command`/`args`/`envJson` or `url`/`connection`/`headers`, `allowedTools` |
| `knowledge_rag` | `exec`, `workspace_ref` → `exec`, `knowledge_ref` | `mode` (`hybrid` default, `tree`, `rag`, `external`), `queryTemplate`, `topK` (default 5), `maxChars` (default 6000), `subpath`, `embeddingModel`, `collection` (external) |
| `swarm` | like `agent` → `exec`, `error` | `planningMode`, `objectiveTemplate`, `coordinatorPrompt`, `maxRounds`, `maxConcurrency`, `useWorktrees`, `workers` |
| `workspace` | `exec` → `exec`, `workspace_ref` | `path`, `inlineExec` (only for multi-repository harnesses) |
| `memory_file` | `exec` → `exec` | `mode` (`read` default, `append`, `write`), `filePath` (templated), `template` |
| `context_compactor` | `exec` → `exec` | `maxChars`, `template` |
| `git_checkpoint` | `exec` → `exec` | `mode` (`diff` default, `snapshot`, `rollback`, `delivery_branch`, `delivery_publish`) |

Prompt nodes (`agent`, `llm_judge`, custom prompts) can validate JSON against `outputSchema` and repair it up to `schemaRepairAttempts` times ([chapter 6](06-models-and-providers.md#structured-output)). A model node can take an `imagePath` (one image per call) for vision.

## Actions

| Kind | Ports | Key settings |
| :--- | :--- | :--- |
| `shell` | `exec`, `workspace_ref` → `exec`, `stderr` | `command`, `dockerImage`, `timeoutSec` (default 120); sets `{{stdout}}`, `{{stderr}}`, `{{exit_code}}` |
| `http_request` | `exec` → `ok`, `error` | `method` (default `GET`), `url`, `headersJson`, `bodyTemplate`, `connection`, `allowPrivateNetwork` |
| `database` | `exec` → `ok`, `error` | `engine` (`sqlite`, `postgres`, `mysql`, `oracle`, `mssql`), `connectionUrl` (`${ENV}`), `mode`, `query`, `paramsTemplate`, `maxRows`, `timeoutSeconds`; see [Integrations](07-integrations.md#databases) |
| `email` | `exec`, `workspace_ref` → `ok`, `error` | `action` (`send` default, `fetch`, `draft`), IMAP/SMTP hosts and users, `connection` (OAuth), `subject`, `to`, `bodyTemplate`, attachments |
| `notify` | `exec` → `exec` | `channel` (`telegram` default, `discord`, `slack`, `webhook`), tokens/ids, `messageTemplate` |
| `human_gate` | `exec` → `approved`, `rejected` | See [chapter 8](08-human-gates.md); the output text of a gate node is its message |

## Documents and data

| Kind | Key settings | What it does |
| :--- | :--- | :--- |
| `read_document` | `path`, `startPage`, `endPage`, `renderPages`, `dpi`, `pagesDir` | Reads PDF (with OCR fallback), DOCX, ODT, XLSX, PPTX, EPUB, CSV, TXT, MD and images; or renders PDF pages to PNG ([chapter 10](10-documents-and-data.md)) |
| `compare_documents` | `pathA`, `pathB`, `contextLines` | Redline-style diff of two documents |
| `data_transform` | `sourceTemplate`, `rootPointer`, `fields` (`pointer`, `name`) | Select and reshape JSON by JSON Pointer |
| `json_validator` | `sourceTemplate` (default `{{agent_output}}`), `expectType` (`object` default, or `array`), `requiredKeys` (comma separated), `rules` | Shape check, then deterministic value checks → `valid` / `invalid`; valid data in `{{custom_output}}` |
| `create_excel`, `create_csv` | `path`, `sourceTemplate`, `columnKeys`; Excel also `templatePath`, `allowMissing` | Write a spreadsheet from a JSON array, or fill a template from an object |
| `create_word`, `create_pdf` | `path`, `sourceTemplate`; Word also `templatePath`, `allowMissing` | Write a document from a JSON report, or fill a template |

A JSON report for Word/PDF is `{ "title": "…", "sections": [{ "heading": "…", "paragraphs": ["…"], "table": { "headers": ["…"], "rows": [["…"]] } }] }`. Creation nodes never overwrite an existing file and expose their path as `{{node:<id>}}`.

## Trigger settings

| Type | Settings |
| :--- | :--- |
| `cron` | `cronExpr` (5 fields or `@hourly`/`@daily`/`@midnight`/`@weekly`/`@monthly`), `cronTimezone` (IANA; default UTC) |
| `interval` | `intervalMinutes` |
| `webhook` | `webhookHost`, `webhookPort`, `webhookToken` (`${ENV}`), `webhookSigningSecret` (HMAC and provider signatures); also served at `POST /webhooks/<service id>` on the server |
| `telegram` | `botToken`, `allowedChatId` (required) |
| `email` | `emailMode` (`webhook`, `poll_api`, `imap`), IMAP settings or `connection`, `allowedSenders` |
| `slack` | `slackAppToken`, `slackBotToken`, `slackAllowedChannels`, `slackAllowedUsers` (Socket Mode: no public URL) |
| all | `payloadTemplate`, concurrency (`skip`/`queue`/`parallel`), `maxAttempts` |

Any node may carry `"resumeSafe": true|false` to override whether a restarted run may repeat it ([chapter 11](11-testing-and-operations.md#resuming-runs)).
