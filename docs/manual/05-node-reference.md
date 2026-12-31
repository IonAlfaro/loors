# 5. Node reference

Studio shows some steps under plainer names: `loop_guard` is **Repeat Until**, `swarm` is **Team**, `verifier` is **Check** and `parallel_fanout` is **In Parallel**. The `kind` in the file is unchanged.

Every node has a `kind`, a title and a `config` object. Ports are listed as `in → out`. Settings marked *(optional)* may be omitted. The Inspector shows a friendly label for each setting.

## Entry and control

| Kind | Ports | Key settings | Notes |
| :--- | :--- | :--- | :--- |
| `task_input` | `exec` → `exec`, `prompt` | `workspace`, `prompt`, plus operator keys below | Starts a run, or receives `exec` from a trigger |
| `trigger` | → `exec`, `payload` | `triggerType` (`webhook`, `cron`, `interval`, `telegram`, `email`, `slack`), `payloadTemplate`, overlap policy | See [Triggers](#trigger-settings) |
| `output` | `exec` → (no outputs) | `label`, `labelTemplate`, `result` | Ends a path with a labelled result. `result: "incomplete"` ends the run as exhausted instead of completed, for the branch where the goal was not reached |
| `condition` | `exec` → `true`, `false` | `expression` | Syntax in [chapter 4](04-workflow-studio.md#variables). An expression Loors does not recognise is rejected before the run starts |
| `loop_guard` | `exec`, `feedback` → `retry`, `exhausted`, `stalled` | `maxIterations` (0 = unbounded, the default), `feedbackTemplate`, `resetEach`, `stagnationWindow` (0 = off), `minImprovement` (0) | Bounds cycles. The count lasts the whole run; inside a loop, set `resetEach` to the id of the `for_each` so that every item gets all of its retries. With `stagnationWindow` N it also stops a loop that has stopped improving: when the best of the last N rounds does not beat the best before them by more than `minImprovement` (a round is one cycle of the loop; the parallel attempts of a Parallel Map count as one round, scored by the best of them), it leaves by `stalled` (reason in `{{judge_reason}}`), or ends the run as exhausted if `stalled` is not wired. Needs more than N rounds; scores come from the run or campaign's research store, so with a shared `researchCampaign` earlier runs count. Wire `stalled` to a [Human Gate](08-human-gates.md) to let a person decide |
| `verifier` | `exec` → `pass`, `fail`, `violation` | `phase` (`check` default, `baseline`), `runner` (`command` default, `rerun`, `citation`, `none`), `command`, `dockerImage`, `timeoutSec`, `expectExitCode`, `passScore`, `repeat`, `seed`, `agree`, `protectedPaths`, `forbiddenPatterns`, `scanPaths`, `mustContain`, `subjectTemplate`, `citationsSource`, `baselineGroup`, `restoreProtected` (true), `relock` (false) | An independent check of the agent's work; see [Verifier](#verifier) |
| `research_state` | `exec` → `exec` | `op` (`record` default, `digest`, `open_claims`, `dead_ends`, `report`), `title`, `kind`, `key`, `text`, `status`, `claim`, `stance`, `why`, `source`, `url`, `path`, `chars` | Writes to or reads from the run's research notebook; see [Research notebook](#research-notebook) |
| `knowledge_ingest` | `exec` → `ok`, `error` | `sources` (one web address or project file per line), `folder` (`.loors/sources`), `index` (true), `allowPrivateNetwork` (false) | Saves pages and PDFs as text with their origin and notes them as sources; see [Knowledge ingest](#knowledge-ingest) |
| `kernel` | `exec` → `ok`, `error` | `code`, `session` (`default`), `environment` (`docker` default, `venv`, `existing`, `system`), `venvName`, `packages`, `snapshot` (false), `dockerImage`, `allowHost` (false), `network` (false), `memory` (`1g`), `cpus` (`2`), `timeoutSec` (120, up to 3600), `reset`, `interpreter` | Python in a session that keeps its variables; see [Python kernel](#python-kernel) |
| `parallel_map` | `exec` → `each`, `merged` | `count` (3, up to 16), `variants`, `promptTemplate`, `maxConcurrency` (2, up to 8), `useWorktrees` (false), `branchMaxLlmCalls`, `branchMaxSeconds`, `resultTemplate` | Runs N attempts of the steps on `each` side by side; see [Parallel attempts](#parallel-attempts) |
| `select` | `exec` → `exec`, `none` | `strategy` (`best_score` default, `first_pass`, `merge`), `requirePass` (true), `dedupe` (true) | Chooses among the attempts of a Parallel Map |
| `for_each` | `exec` → `each`, `done` | `itemsSource` (default `{{agent_output}}`), `splitMode` (`auto`, `lines`, `json_array`), `maxItems` (0 = all) | Iterates a JSON list (or lines). Each pass sets `{{item}}`, `{{item_index}}` (from 1), `{{item_total}}` and the active prompt; leaves by `each`, then by `done` |
| `parallel_fanout` | `exec` → `branch_a`, `branch_b`, `merged` | `useWorktrees` | Two parallel branches |
| `subgraph` | `exec` → `ok`, `error` | `workflowPath`, `inputTemplate` | Runs another workflow. What it answered (its last agent answer, or else its last output) is `{{node:<Sub-workflow>}}` |
| `custom` | `exec`, `model_ref` → `ok`, `error` | `customNodeId`, `runner` (`shell`, `prompt`, `http`), templates, `branchOnExit` | Your own node; a prompt runner accepts `outputSchema` |

**Operator keys** (on the entry `task_input` or `trigger`): `publishedForOperators` (bool), `description`, `inputSchema` (JSON Schema text), `artifacts` (file patterns to keep). See [chapter 9](09-operators.md).

### Verifier

An agent told to loop until a check passes will sometimes make the check pass instead of doing the work: edit the test, leave a placeholder, quote a page that does not say it. The Verifier separates **what the agent may change** from **what judges it**, and routes by three ports: `pass`, `fail` (not good enough) and `violation` (a rule was broken). A violation always wins over a pass, and if `violation` has no edge it leaves by `fail`; with neither wired, the run stops with the reasons.

1. Put a Verifier with `phase: baseline` and `protectedPaths` (tests, specifications, reference data) **before** the agent. It records a hash of every file there in the run's research store ([chapter 4](04-workflow-studio.md#variables)); recording it twice **in the same run** keeps the first. A new run of the same workflow takes a fresh baseline, so files you edited between runs are never mistaken for tampering. The baseline is also kept in memory while the run lasts, so an agent that edits the notebook file cannot change what the check compares against.
2. Put a Verifier with `phase: check` **after** the agent. It compares the protected files with the baseline (a change, a deletion or a new file is a `violation`), searches the agent's output and `scanPaths` for `forbiddenPatterns` (regular expressions, one per line; a match is a `violation`), and then runs its `runner`:

| Runner | What it does | Passes when |
| :--- | :--- | :--- |
| `command` | Runs `command` (optionally in `dockerImage`, which runs without network) | The exit code is `expectExitCode` (0) and, if `passScore` is set, the printed score reaches it |
| `rerun` | Runs `command` `repeat` times (2–10); `{{verify_run}}` and `{{verify_seed}}` change per run | Every run passes and, per `agree` (`stdout` default, `score`, `none`), they give the same result |
| `citation` | Reads a JSON list `[{"url": "...", "quote": "..."}]` from `citationsSource` (default `{{agent_output}}`), fetches each page with the same network guard as the HTTP node, and looks for the quote | Every quote is on its page. A quote that is not there is a `violation`; a page that cannot be fetched, or a quote under 12 characters, is a `fail` |
| `none` | Only the rules | `mustContain` text is present |

A command may report a score by printing `SCORE: 0.8` or a last line of JSON, `{"score": 0.8, "diagnostics": ["one case fails"]}`. After the node, `{{custom_output}}` holds the verdict as JSON (`verdict`, `score`, `diagnostics`, `violations`, `runs`), `{{judge_reason}}` and `{{stderr}}` hold the reasons in words (ready to feed a [Loop Guard](04-workflow-studio.md)), and the score is recorded in the research store as a `score`.

Limits: without a baseline, only changes made while the verifier itself ran are caught (the verdict says so). Caches that tools write while the tests run (`__pycache__`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.hypothesis`) are not protected; the verifier deletes them under the protected paths before running its command, so a planted one cannot stand in for a test. A protected path or `scanPaths` entry may expand to at most 5000 files, and files are read up to 1 MiB for pattern searches. The baseline keeps a copy of the protected files (up to 32 MiB in all) in the notebook folder. After a `violation`, the verifier puts them back (modified and deleted files are restored, new ones removed) so one tampered file does not make every later check fail; inside a Parallel Map this happens once every attempt has been judged. Set `restoreProtected` to false to only report. A baseline is recorded once per run: when the flow comes back to it, the first lock stays, unless `relock` is on; then the files are locked again as they are (the log lists what changed), for flows that send the protected files back to whoever wrote them. Other changes by the agent are not undone (use a [Git checkpoint](#models-skills-tools-and-knowledge) for that). Verifiers do not run in isolated (operator-launched) workflows. Under `loors test`, a verifier is answered by a fixture (`{"passed": true}`, or `{"port": "violation"}`).

### Parallel attempts

Research is mostly trying several things and keeping what works. A **Parallel Map** runs the steps connected to its `each` port several times at once, each time as an independent *attempt*, and leaves by `merged` when all have finished. A **Select** node then picks one.

- **How many, and how they differ.** `count` attempts (1–16), or one attempt per line of `variants`. Every attempt gets its own copy of the context: it can use the output of the steps before the Parallel Map (`{{node:<id or title>}}`, `{{item}}`…), starts with no `{{agent_output}}` or verdict of its own, and sees `{{variant}}` (its line), `{{branch_index}}` (from 1) and `{{branch_total}}`; `promptTemplate` (default `{{current_prompt}}`, with the variant appended when there are variants) is what each attempt starts from. `maxConcurrency` (default 2) is how many run at the same time: a local model usually serves one request at a time, so more rarely helps.
- **Budget per attempt.** `branchMaxLlmCalls` and `branchMaxSeconds` limit one attempt. An attempt that runs out ends as `exhausted` and the others carry on, unlike a Fan-Out, where an exhausted branch exhausts the run. The run-wide limits still apply to all attempts together.
- **What attempts share.** The research notebook ([Research notebook](#research-notebook)): a dead end recorded by one attempt is seen by the others. The project folder is shared too unless `useWorktrees` gives each attempt a git worktree (the project must be a git repository; the changes of an attempt are kept only as a diff, and the worktree is removed afterwards). Without worktrees, make attempts write to their own subfolder, e.g. `attempt-{{branch_index}}/`, or they will overwrite each other.
- **What an attempt returns.** Its *result* is `resultTemplate` (default `{{agent_output}}`) rendered against the attempt's final state, so `{{node:Writer}}` works; if that is empty, the last command output. Its *verdict* and *score* are those of the last [Verifier](#verifier) the attempt ran (`none` if it had none). End each attempt with a Verifier.

**Select Result** chooses among the attempts. An attempt that broke a rule (verdict `violation`), has no result, or was not completed never qualifies; with `requirePass` (the default) only attempts a verifier passed qualify. With `dedupe`, an attempt whose result repeats an earlier one (ignoring case and spacing) is ignored.

| Strategy | Chooses |
| :--- | :--- |
| `best_score` | The highest score; ties go to the lowest number, and an attempt with no score ranks last |
| `first_pass` | The lowest-numbered qualifying attempt |
| `merge` | All qualifying attempts, joined under `=== Attempt N ===` headings in `{{current_prompt}}` and `{{agent_output}}`, for a later step to combine |

The chosen result goes to `{{agent_output}}` and `{{node:<Select>}}`; `{{custom_output}}` describes the choice (`chosen`, `variant`, `verdict`, `score`, `eligible`, `duplicates_dropped`). If nothing qualifies, the node leaves by `none` with each attempt's outcome in `{{judge_reason}}` (feed it to a Loop Guard to try again), or stops the run with that text when `none` is not connected. After a Parallel Map, `{{custom_output}}` holds every attempt as JSON.

Limits: attempts are not resumed individually after a restart (the whole Parallel Map repeats, so it is marked unsafe to resume unless you set `resumeSafe`); a Parallel Map inside an attempt nests up to four levels; there is no duplicate detection by meaning, only by text.

### Knowledge ingest

Research needs outside material with a trail back to where it came from. **Knowledge Ingest** takes one web address or project file per line (`{{variables}}` allowed, up to 50 per run). Each page is fetched with the same protections as the verifier's citation check (private addresses refused unless `allowPrivateNetwork`, every redirect re-checked, 8 MiB limit), turned into text and saved as `<folder>/<id>.md` with a header giving its address, title, date and a hash of the text. The page is noted in the [research notebook](#research-notebook) as a `source` whose key comes from its address, so repeating the node updates the same entry and, if the page has not changed, the same file. Project files are noted as sources without being copied.

With `index` on, the knowledge index is refreshed over the folder; add a `knowledge_rag` node whose `subpath` is the same folder to search what was ingested ([chapter 10](10-documents-and-data.md#knowledge-local-and-external)). The output in `{{custom_output}}` is JSON listing what was `ingested` (path, key, size, hash, whether it changed) and what `failed` with the reason. The node leaves by `error` only when nothing could be ingested.

A PDF is recognised by its content: the file is kept as `<id>.pdf` and its text (scanned pages go through OCR, as in Read Document) is saved as `<id>.md` next to it. Limits: web pages as HTML text and PDFs (no login or JavaScript pages); no embeddings model is chosen here (the Knowledge node does that); fetching is not recorded for `http_request` nodes. For arXiv, OEIS or literature databases, add an MCP server node and pass what it returns to an agent; no presets are bundled yet.

### Python kernel

For calculations that build on each other (a simulation, a data set loaded once and explored many times) the **Python Kernel** node runs code in a session that stays alive for the whole run. Variables, imports and loaded data set by one Kernel node are there in the next one that uses the same `session` name; different names are separate interpreters. Parallel attempts of a [Parallel Map](#parallel-attempts) share the run's sessions, so give each attempt its own session name (e.g. `attempt-{{branch_index}}`).

- **Where it runs** (`environment`, a drop-down in the Inspector). `docker`: a throwaway container (`dockerImage`, default `python:3.12-slim`) with the project mounted at `/workspace`, no network (`network: true` allows it) and limits of `memory` and `cpus`; it needs Docker running. `venv`: a virtual environment that Loors creates for you, named by `venvName` and kept in Loors' data folder (not in any project), so your own Python stays clean and every workflow can share it; the Inspector has a "Create environment" button that builds it from any Python found on the machine. `existing`: an environment of yours, picked from the list (virtual environments in the project's `.venv`, `venv` or `env`, and conda environments) or given as the path of its Python in `interpreter`; a conda environment gets its library folders on `PATH` so numpy and the like load. `system`: the Python on the machine (the one on the `PATH`, or a chosen one). Everything except `docker` runs on this computer without isolation, and choosing it is the permission to do so. Detection looks for Pythons of version 3.8 or newer. A workflow saved before the setting existed keeps working: a Docker image means `docker`, otherwise `allowHost` has to be on. Isolated (operator) runs do not allow the node at all.
- **Packages.** `packages` (one requirement per line, such as `numpy` or `pandas>=2`) are installed once with network for that one step. In a Loors environment they go into the environment itself, with its own `pip`, and stay for every workflow that uses it. In every other mode they go into `.loors/pylib/` in the project (never into your own environment) and are reused offline by every session that asks for the same list. Only plain names, extras and version bounds are accepted (no URLs, paths or options). The folder can be deleted to force a reinstall.
- **Keeping variables on disk.** With `snapshot` on, the session's values are saved to `.loors/kernel/<session>.pkl` after every request that succeeds, and loaded when a session starts. A timeout, a crash or a restarted run then loses nothing that can be pickled: numbers, text, lists, dictionaries, arrays and data frames come back, and so do the imports (`import numpy as np`); functions and classes defined in the code, open files and connections do not. `reset: true` also deletes the snapshot. Saving a large data set after every step costs time, so leave it off when the session is cheap to rebuild. The file is read back with `pickle`, so only keep it in a project you trust.
- **For agents.** An `agent` node with the `python_exec` tool uses the same sessions (default name `agent`), so what a Kernel node computed is there for the agent and the other way round. The tool always runs in a Docker container (`python:3.12-slim`, no network, 1 GB, 2 CPUs) and cannot choose to run on the machine; it accepts `code`, `session`, `packages`, `reset` and `timeout_sec` (at most 600). It only works inside a workflow run.
- **Result.** What the code prints goes to `{{stdout}}` (and `{{custom_output}}`), what it writes to stderr to `{{stderr}}`. An exception leaves by `error` with the traceback in `{{stderr}}`, and the session keeps its variables, so a following step can fix and retry. Output is cut at 64 000 characters.
- **Time limit.** `timeoutSec` bounds each execution. When it is exceeded, or the process dies, the node leaves by `error`, the session is stopped and its variables are gone; the next execution starts a fresh one. `reset: true` does the same on purpose. Stopping the run kills every session.
- **Resuming.** Sessions live in memory. A run resumed after a restart starts with empty sessions, so the node is never resumed automatically; design long computations to save results to files in the project.
- **Limits.** Python only. A request must finish before the next one starts (one at a time per session). A long job cannot be started and polled later; it blocks its node until `timeoutSec`.

### Research notebook

Long investigations need memory that is more than a text file. Every workflow has a **research notebook** (a log in `.loors/research/<campaign>/events.jsonl`, readable and versionable; the campaign is the workflow name unless the entry node's `researchCampaign` says otherwise, so running the workflow again continues it) shared by all its nodes, parallel branches and runs. It holds **claims** (hypotheses, `open`, `supported` or `refuted`), **evidence** for a claim (`supports`, `refutes`, `neutral`), **sources**, **dead ends** (what was tried, and why it was dropped) and **questions** (`open` or `answered`). The same entry key written again updates the entry and writes nothing if nothing changed, so a repeated node or a resumed run does not duplicate anything. Set `researchCampaign` on the entry node to keep one notebook across runs.

Three ways to use it:

- **Research Notebook node.** `op: record` writes an entry (`kind`, `key`, `text`, and `claim`/`stance`/`why`/`url` as the kind needs; all settings accept `{{variables}}`). `digest`, `open_claims` and `dead_ends` read it into `{{custom_output}}`. A bad setting, such as a claim with no text, stops the run with the reason.
- **Variables** in any template: `{{research:digest}}` (open claims first, then dead ends, open questions, recent scores, settled claims; `{{research:digest|chars=2000}}` sets the size), `{{research:open_claims}}`, `{{research:dead_ends}}`.
- **Agent tools** `research_record` and `research_recall`, added to an `agent` node's `tools`, so the agent keeps its own notes while it works and reads what other branches found.

- **Report.** `op: report` turns the whole notebook into a report (summary, claims with their evidence count, evidence, sources with hashes, dead ends, open questions, scores) in `{{custom_output}}`, in the shape the Create Word and Create PDF nodes take as their source: set their source to `{{node:<the Research Notebook node>}}`.

Scores are written only by [verifiers](#verifier). `research_record` and the node refuse to write scores or keys starting with `baseline:`, and the file tools (`write_file`, `edit_file`, `delete_file`) refuse any path under `.loors/research`, so an agent cannot forge its own grade. A command run with `run_cmd` could still change the file: for an adversarial setting, do not give the agent `run_cmd`, or run it in a Docker sandbox that does not mount the notebook. Entries are limited to 64 KiB, and the whole log is read on every use, which is fine for thousands of entries, not millions.

## Models, skills, tools and knowledge

| Kind | Ports | Key settings |
| :--- | :--- | :--- |
| `local_model` | → `model_ref` | `modelPath` (a GGUF path or `cloud::<provider>::<model>`), `contextSize` (0 = auto), `gpuLayers` (-1), `temperature`, `topP`, `maxTokens` (0 = unlimited), `flashAttn`, `mmprojPath` |
| `agent` | `exec`, `model_ref`, `skill_ref`, `mcp_ref`, `knowledge_ref`, `workspace_ref`, `feedback` → `exec`, `response` | `systemPrompt`, `promptTemplate` (default `{{current_prompt}}`), `tools` (list), `maxSteps` (0 = auto), `retries` (0, up to 20; with one or more, a spent ChatGPT plan does not count as a failure: the step waits, up to 8 days, and goes on when the plan renews), `allowLocalPages` (off: the browser opens pages of this computer, such as `localhost:3000`), `workspace` |
| `llm_judge` | `exec`, `model_ref` → `pass`, `fail` | `rubric`, `inputTemplate`; reason in `{{judge_reason}}` |
| `llm_dispatcher` | `exec`, `model_ref` → one port per route, `fallback` | `instructions`, `inputTemplate`, `routes` (`id`, `label`, `description`) |
| `skill` | → `skill_ref` | `mode` (`inject`, `on_demand`), `skillPath`, `inlineInstructions` |
| `mcp_server` | → `mcp_ref` | `serverName`, `command`/`args`/`envJson` or `url`/`connection`/`headers`, `allowedTools` |
| `knowledge_rag` | `exec`, `workspace_ref` → `exec`, `knowledge_ref` | `mode` (`hybrid` default, `tree`, `rag`, `external`), `queryTemplate`, `topK` (default 5), `maxChars` (default 6000), `subpath`, `embeddingModel`, `collection` (external) |
| `swarm` | like `agent` → `exec`, `error` | `planningMode`, `objectiveTemplate`, `coordinatorPrompt`, `maxRounds`, `maxConcurrency`, `useWorktrees`, `workers` |
| `workspace` | `exec` → `exec`, `workspace_ref` | `path`, `inlineExec` (only for multi-repository workflows) |
| `memory_file` | `exec` → `exec` | `mode` (`read` default, `append`, `write`), `filePath` (templated), `template` |
| `context_compactor` | `exec` → `exec` | `maxChars`, `template` |
| `git_checkpoint` | `exec` → `exec` | `mode` (`diff` default, `snapshot`, `rollback`, `delivery_branch`, `delivery_publish`) |

Model-calling nodes (`agent`, `llm_judge`, custom nodes in Prompt mode) can validate JSON against `outputSchema` and repair it up to `schemaRepairAttempts` times ([chapter 6](06-models-and-providers.md#structured-output)). A model node can take an `imagePath` (one image per call) for vision.

## Actions

| Kind | Ports | Key settings |
| :--- | :--- | :--- |
| `shell` | `exec`, `workspace_ref` → `exec`, `stderr` | `command`, `dockerImage`, `timeoutSec` (default 120); sets `{{stdout}}`, `{{stderr}}`, `{{exit_code}}` |
| `http_request` | `exec` → `ok`, `error` | `method` (default `GET`), `url`, `headersJson`, `bodyTemplate`, `connection`, `allowPrivateNetwork` |
| `database` | `exec` → `ok`, `error` | `engine` (`sqlite`, `postgres`, `mysql`, `oracle`, `mssql`), `connectionUrl` (`${ENV}`), `mode`, `query`, `paramsTemplate`, `maxRows`, `timeoutSeconds`; see [Integrations](07-integrations.md#databases) |
| `email` | `exec`, `workspace_ref` → `ok`, `error` | `action` (`send` default, `fetch`, `draft`), IMAP/SMTP hosts and users, `connection` (OAuth), `subject`, `to`, `bodyTemplate`, attachments |
| `notify` | `exec` → `exec` | `channel` (`telegram` default, `teams`, `discord`, `slack`, `webhook`, `email`), tokens/ids, `messageTemplate`; `email` takes `to`, `subject` and the SMTP settings of the `email` node; `onFailure` sends it when the run fails |
| `human_gate` | `exec` → `approved`, `rejected` | See [chapter 8](08-human-gates.md); the output text of a gate node is its message |

## Documents and data

| Kind | Key settings | What it does |
| :--- | :--- | :--- |
| `read_document` | `path`, `startPage`, `endPage`, `renderPages`, `dpi`, `pagesDir` | Reads PDF (with OCR fallback), DOCX, ODT, XLSX, PPTX, EPUB, CSV, TXT, MD and images; or renders PDF pages to PNG ([chapter 10](10-documents-and-data.md)) |
| `compare_documents` | `pathA`, `pathB`, `contextLines` | Redline-style diff of two documents |
| `data_transform` | `sourceTemplate`, `rootPointer`, `fields` (`pointer`, `name`) | Select and reshape JSON by JSON Pointer |
| `json_validator` | `sourceTemplate` (default `{{agent_output}}`), `expectType` (`object` default, or `array`), `requiredKeys` (comma separated), `rules` | Shape check, then deterministic value checks → `valid` / `invalid`; valid data in `{{custom_output}}` |
| `create_excel`, `create_csv` | `path`, `sourceTemplate`, `columnKeys`; Excel also `templatePath`, `allowMissing`; CSV also `separator` (`,` or `;`) | Write a spreadsheet from a JSON array, or fill a template from an object |
| `cloud_file` | `connection`, `operation` (`download` or `upload`), `path` (link), `localPath`, `fileName` | Bring a file from OneDrive, SharePoint or Google Drive into the workspace, or upload one; outputs the saved path or the link to open |
| `excel_rows` | `path`, `sourceTemplate`, `sheet`, `keyColumn`, `connection` | Add rows to an existing `.xlsx` (in the workspace, OneDrive or SharePoint) or a Google Sheet, or update them by key |
| `create_word`, `create_pdf` | `path`, `sourceTemplate`; Word also `templatePath`, `allowMissing` | Write a document from a JSON report, or fill a template |

A JSON report for Word/PDF is `{ "title": "…", "sections": [{ "heading": "…", "paragraphs": ["…"], "table": { "headers": ["…"], "rows": [["…"]] } }] }`. Creation nodes never overwrite an existing file and expose their path as `{{node:<id>}}`.

## Trigger settings

| Type | Settings |
| :--- | :--- |
| `cron` | `cronExpr` (5 fields or `@hourly`/`@daily`/`@midnight`/`@weekly`/`@monthly`), `cronTimezone` (IANA; default UTC) |
| `interval` | `intervalMinutes` |
| `webhook` | `webhookHost`, `webhookPort`, `webhookToken` (`${ENV}`), `webhookSigningSecret` (HMAC and provider signatures); also served at `POST /webhooks/<service id>` on the server |
| `telegram` | `botToken`, `allowedChatId` (required), `scheduleMinutes` (0 = off: also run on its own every so many minutes) and `scheduleMessage` (`/check`: what those runs receive, as if the first allowed chat had sent it) |
| `email` | `emailMode` (`webhook`, `poll_api`, `imap`), IMAP settings or `connection`, `allowedSenders` |
| `slack` | `slackAppToken`, `slackBotToken`, `slackAllowedChannels`, `slackAllowedUsers` (Socket Mode: no public URL) |
| all | `payloadTemplate`, concurrency (`skip`/`queue`/`parallel`), `maxAttempts` |

Any node may carry `"resumeSafe": true|false` to override whether a restarted run may repeat it ([chapter 11](11-testing-and-operations.md#resuming-runs)).
