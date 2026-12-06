# 4. Harness Studio

A harness is a workflow you can run again: a task, the steps that work on it, and the checks that decide whether to finish, retry or stop.

## Creating a harness

Press **+** next to the tabs:

- **Describe it**: write what you want; the AI Architect builds the graph in a new tab.
- **Start from a template**: each card shows its steps and what it produces.
- **Basic harness**: *Task → Agent → Output*.

Built-in templates: **Fix a failing check** (Git project + verification command → check results and a diff to approve after up to three repair attempts), **Invoices to Excel and PDF**, **Inspect a binary**, **Review a repository with a swarm** and **Research loop**.

**Research loop** wires the research pieces together: a baseline verifier protects the checks (`tests` by default), a Parallel Map runs three attempts at once (each agent reads and writes the shared notebook and works in its own `attempt-N/` folder), a verifier checks every attempt, and Select keeps the best verified one. If none passes, a Loop Guard starts another round with the notebook's dead ends in the prompt; when the scores stop improving it pauses at a Human Gate for you to decide; at the end a Research Notes node turns the notebook into a PDF report. Before running it, set the command of the *Check the result* verifier (a test command, or a script that prints `SCORE: n`) and the protected folder if yours is not `tests`.

**Elliptic-curve research** is the same loop with its own checker, for the discrete logarithm on toy curves (14 to 24 bits): the template writes `ecc.py`, `check.py`, `runner.py` and `instances.json` into the project folder (needs Docker and the `python:3.12-slim` image), the agents write `attempt-N/solver.py`, and the checker runs each solver on every curve with a fresh random key, so nothing can be precomputed. Reference solvers (baby-step giant-step and Pollard rho) are in `examples/research/ecc/reference`.

**Node contract.** The ports of every node and whether a node can be repeated safely when a run is resumed come from one shared file, `src/types/workflow-contract.json`. Studio, workflow import, `loors-cli` validation and the engine all read it, so a workflow that names a port or node kind that does not exist is rejected with the name of the node. Custom nodes you create are not affected.

**Stopping and continuing.** *Stop* ends the run at once and loses only the work of the node in progress. Pressing *Run* again continues the research: the notebook (hypotheses, evidence, sources, dead ends, scores) belongs to the harness, not to a run, and lives in `.loors/research/<harness name>/` inside the project folder; the agents get it in their prompt and find their earlier `attempt-N/` files. The protected-files baseline is kept from the first run, so a file edited by hand between sessions counts as tampering: to start the research over (or after changing the protected files on purpose) delete that folder or give the entry node a different `researchCampaign`. You can close Studio and come back later.

The right panel shows a **setup checklist** (project folder, task, model). **Run** tells you how many items are missing.

## Building on the canvas

- Click a palette node to add it after the selected step, already connected; drag to place it.
- Hover a node and press **+** for a searchable menu of next steps; double-click empty canvas to add a node there.
- Toolbar: zoom, fit, auto-arrange, dim resource connections.
- Edit any node in the **Inspector**; undo/redo; **Run from here**; several harnesses open in tabs and can run at once.
- Palette groups: Essentials, Documents, Context & resources, Advanced, Custom (your own nodes).

## Ports and edges

Control flow uses `exec` ports; branching nodes expose named outputs (`pass`/`fail`, `true`/`false`, `approved`/`rejected`, `valid`/`invalid`, `retry`/`exhausted`, `each`/`done`, `branch_a`/`branch_b`/`merged`, `ok`/`error`). Resource ports (`model_ref`, `skill_ref`, `mcp_ref`, `knowledge_ref`, `workspace_ref`) attach a model, skill, MCP server, knowledge source or workspace to a node. Every `agent` and `llm_judge` needs a `model_ref` edge from a model node. A node failure follows its `error` edge if there is one; otherwise it fails the run. The [Node reference](05-node-reference.md) lists each node's ports.

## Variables

Templates inside settings use `{{name}}`:

| Variable | Meaning |
| :--- | :--- |
| `{{prompt}}`, `{{current_prompt}}` | The initial task; the active prompt (updated by Loop Guard / Context Compactor) |
| `{{stdout}}`, `{{stderr}}`, `{{exit_code}}` | Last shell node |
| `{{agent_output}}` | Last agent node's final answer |
| `{{node:<id or title>}}` | Output of a specific earlier node |
| `{{loop_ledger}}`, `{{iteration}}` | Log of earlier loop cycles; current iteration |
| `{{item}}`, `{{item_index}}`, `{{item_total}}` | Current `For Each` element, its position (from 1) and the total |
| `{{git_diff}}`, `{{memory}}`, `{{rag_context}}`, `{{judge_reason}}` | Git checkpoint diff, memory file, retrieved passages, judge's reason |
| `{{dispatch_route}}`, `{{dispatch_reason}}` | LLM Dispatcher's choice |
| `{{email_output}}`, `{{email_from}}`, `{{email_subject}}`, `{{email_message_id}}`, `{{email_attachments}}` | Last e-mail |
| `{{http_response}}`, `{{http_status}}`, `{{db_result}}`, `{{db_row_count}}` | Last HTTP / database node |
| `{{gate_code}}`, `{{gate_outcome}}`, `{{gate_decided_by}}`, `{{gate_feedback}}`, `{{gate_data}}`, `{{gate_diff}}`… | Last human gate ([chapter 8](08-human-gates.md)) |
| `{{custom_output}}`, `{{swarm_output}}`, `{{swarm_board}}` | Custom node; swarm result and transcript |
| `{{run_id}}` | The run's id. Only replaced in document-node paths (`path`, `templatePath`, `pagesDir`, `pathA`/`pathB`) and `emlPath`, so each run keeps its own file |
| `{{input.<name>}}` | An input from an Inbox launch ([chapter 9](09-operators.md)) |
| `{{variant}}`, `{{branch_index}}`, `{{branch_total}}` | Inside an attempt of a [Parallel Map](05-node-reference.md#parallel-attempts): its variant text, its number (from 1) and how many attempts there are. Empty outside one |
| `{{research:digest}}`, `{{research:open_claims}}`, `{{research:dead_ends}}` | The run's research store: a summary (open work first; `{{research:digest\|chars=2000}}` sets the size), the claims still open, the approaches already dropped. Empty until something is recorded. The store lives in `.loors/research/<campaign>/events.jsonl` in the entry node's workspace; set `researchCampaign` on the entry node to share one store between runs, otherwise each run has its own. Parallel branches share their run's store. |

Conditions (`condition.expression`) accept `exit_code == 0`, `exit_code != 0`, `iteration <= 5` (also `<` and `>=`; there is no `>`), and `stdout|stderr|agent_output contains "TEXT"`. An expression that is not recognised behaves like `exit_code == 0`, so check the spelling.

## Running

- **Run**, **Run from here**, **Stop**. Several tabs may run at once; each run has its own id and history.
- **Budgets**: harness-level `maxLlmCalls` and time limit; money budgets are set on the server ([chapter 11](11-testing-and-operations.md#budgets)).
- **Loop Guard** bounds cycles (`maxIterations`, 0 = unbounded) and feeds feedback back into the loop.
- **Human Gate** pauses for a decision; see [chapter 8](08-human-gates.md).
- Imported harnesses that use cloud models ask for confirmation before running.

## Triggers and services

A `trigger` node makes a harness start on its own (cron, interval, webhook, Telegram, e-mail, Slack). Use `loors-cli up` for one service or `daemon` for a folder of them. Overlap policy per trigger: `skip`, `queue` or `parallel` (`maxConcurrent` 1–32). Run `loors-cli validate <file> --service` before deploying. Events are stored before dispatch, so a restart loses none; repeated failures go to a dead-letter queue ([chapter 11](11-testing-and-operations.md)).

## Subgraphs, swarms and custom nodes

- **Subgraph** runs another saved harness as one step.
- **Swarm** runs a team of workers on a shared board, with an automatic planner or a fixed team, optional Git worktrees and per-worker contracts.
- **Custom nodes** wrap a shell command, a prompt or an HTTP call as a reusable palette entry.

## The AI Architect

The Architect tab next to the Inspector designs and edits harnesses with you. It can read your workspace with read-only tools, propose a whole graph or a surgical patch, and show each proposal as a list of changes you apply (and undo) with one click. It also has this manual built in: ask it how any feature works and it reads the matching chapter first. Its prompt stays small: it lists every node kind in one line each and documents in full only the kinds already on your canvas; for any other kind it calls `read_node_reference`, which returns that kind's row of the node reference (ports and configuration) from this manual.
