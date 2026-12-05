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
| `verifier` | `exec` → `pass`, `fail`, `cheat` | `phase` (`check` default, `baseline`), `runner` (`command` default, `rerun`, `citation`, `none`), `command`, `dockerImage`, `timeoutSec`, `expectExitCode`, `passScore`, `repeat`, `seed`, `agree`, `protectedPaths`, `forbiddenPatterns`, `scanPaths`, `mustContain`, `subjectTemplate`, `citationsSource`, `baselineGroup` | An independent check of the agent's work; see [Verifier](#verifier) |
| `research_state` | `exec` → `exec` | `op` (`record` default, `digest`, `open_claims`, `dead_ends`), `kind`, `key`, `text`, `status`, `claim`, `stance`, `why`, `source`, `url`, `path`, `chars` | Writes to or reads from the run's research notebook; see [Research notes](#research-notes) |
| `for_each` | `exec` → `each`, `done` | `itemsSource` (default `{{agent_output}}`), `splitMode` (`auto`, `lines`, `json_array`), `maxItems` (0 = all) | Iterates a JSON list (or lines). Each pass sets `{{item}}`, `{{item_index}}` (from 1), `{{item_total}}` and the active prompt; leaves by `each`, then by `done` |
| `parallel_fanout` | `exec` → `branch_a`, `branch_b`, `merged` | `useWorktrees` | Two parallel branches |
| `subgraph` | `exec` → `ok`, `error` | `workflowPath`, `inputTemplate` | Runs another harness |
| `custom` | `exec`, `model_ref` → `ok`, `error` | `customNodeId`, `runner` (`shell`, `prompt`, `http`), templates, `branchOnExit` | Your own node; a prompt runner accepts `outputSchema` |

**Operator keys** (on the entry `task_input` or `trigger`): `publishedForOperators` (bool), `description`, `inputSchema` (JSON Schema text), `artifacts` (file patterns to keep). See [chapter 9](09-operators.md).

### Verifier

An agent told to loop until a check passes will sometimes make the check pass instead of doing the work: edit the test, leave a placeholder, quote a page that does not say it. The Verifier separates **what the agent may change** from **what judges it**, and routes by three ports: `pass`, `fail` (not good enough) and `cheat` (a rule was broken). A cheat always wins over a pass, and if `cheat` has no edge it leaves by `fail`; with neither wired, the run stops with the reasons.

1. Put a Verifier with `phase: baseline` and `protectedPaths` (tests, specifications, reference data) **before** the agent. It records a hash of every file there in the run's research store ([chapter 4](04-harness-studio.md#variables)); recording it twice keeps the first.
2. Put a Verifier with `phase: check` **after** the agent. It compares the protected files with the baseline (a change, a deletion or a new file is a `cheat`), searches the agent's output and `scanPaths` for `forbiddenPatterns` (regular expressions, one per line; a match is a `cheat`), and then runs its `runner`:

| Runner | What it does | Passes when |
| :--- | :--- | :--- |
| `command` | Runs `command` (optionally in `dockerImage`, which runs without network) | The exit code is `expectExitCode` (0) and, if `passScore` is set, the printed score reaches it |
| `rerun` | Runs `command` `repeat` times (2–10); `{{verify_run}}` and `{{verify_seed}}` change per run | Every run passes and, per `agree` (`stdout` default, `score`, `none`), they give the same result |
| `citation` | Reads a JSON list `[{"url": "...", "quote": "..."}]` from `citationsSource` (default `{{agent_output}}`), fetches each page with the same network guard as the HTTP node, and looks for the quote | Every quote is on its page. A quote that is not there is a `cheat`; a page that cannot be fetched, or a quote under 12 characters, is a `fail` |
| `none` | Only the rules | `mustContain` text is present |

A command may report a score by printing `SCORE: 0.8` or a last line of JSON, `{"score": 0.8, "diagnostics": ["one case fails"]}`. After the node, `{{custom_output}}` holds the verdict as JSON (`verdict`, `score`, `diagnostics`, `violations`, `runs`), `{{judge_reason}}` and `{{stderr}}` hold the reasons in words (ready to feed a [Loop Guard](04-harness-studio.md)), and the score is recorded in the research store as a `score`.

Limits: without a baseline, only changes made while the verifier itself ran are caught (the verdict says so). A protected path or `scanPaths` entry may expand to at most 5000 files, and files are read up to 1 MiB for pattern searches. The verifier reports; it does not undo the agent's changes (use a [Git checkpoint](#models-skills-tools-and-knowledge) for that). Verifiers do not run in isolated (operator-launched) workflows. Under `loors-cli test`, a verifier is answered by a fixture (`{"passed": true}`, or `{"port": "cheat"}`).

### Research notes

Long investigations need memory that is more than a text file. Every run has a **research notebook** (a log in `.loors/research/<campaign>/events.jsonl`, readable and versionable) shared by all its nodes and parallel branches. It holds **claims** (hypotheses, `open`, `supported` or `refuted`), **evidence** for a claim (`supports`, `refutes`, `neutral`), **sources**, **dead ends** (what was tried, and why it was dropped) and **questions** (`open` or `answered`). The same entry key written again updates the entry and writes nothing if nothing changed, so a repeated node or a resumed run does not duplicate anything. Set `researchCampaign` on the entry node to keep one notebook across runs.

Three ways to use it:

- **Research Notes node.** `op: record` writes an entry (`kind`, `key`, `text`, and `claim`/`stance`/`why`/`url` as the kind needs; all settings accept `{{variables}}`). `digest`, `open_claims` and `dead_ends` read it into `{{custom_output}}`. A bad setting, such as a claim with no text, stops the run with the reason.
- **Variables** in any template: `{{research:digest}}` (open claims first, then dead ends, open questions, recent scores, settled claims; `{{research:digest|chars=2000}}` sets the size), `{{research:open_claims}}`, `{{research:dead_ends}}`.
- **Agent tools** `research_record` and `research_recall`, added to an `agent` node's `tools`, so the agent keeps its own notes while it works and reads what other branches found.

Scores are written only by [verifiers](#verifier). `research_record` and the node refuse to write scores or keys starting with `baseline:`, and the file tools (`write_file`, `edit_file`, `delete_file`) refuse any path under `.loors/research`, so an agent cannot forge its own grade. A command run with `run_cmd` could still change the file: for an adversarial setting, do not give the agent `run_cmd`, or run it in a Docker sandbox that does not mount the notebook. Entries are limited to 64 KiB, and the whole log is read on every use, which is fine for thousands of entries, not millions.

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
