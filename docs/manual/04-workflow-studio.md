# 4. Workflow Studio

A **workflow** is a saved graph you can run again (a `*.loors.json` file): a task, the steps that work on it, and the checks that decide whether to finish, retry or stop.

## Creating a workflow

Press **+** next to the tabs:

- **Describe it**: write what you want; the Workflow Designer builds the graph in a new tab.
- **Start from a template**: each card shows its steps and what it produces.
- **Basic workflow**: *Task → Agent → Output*.

Built-in templates: **Fix a failing check** (Git project + verification command → check results and a diff to approve after up to three repair attempts), **Software studio**, **Invoices to Excel and PDF**, **Inspect a binary** and **Research loop**.

**Software studio** runs a project like a small development studio, with the work of each role kept in files under `docs/` and `tests/` so every role reads what the previous one wrote. A *functional analyst* turns the requirements into `docs/spec.md` and, if something that changes the design is ambiguous, pauses at a Human Gate with a form for your answers (up to three rounds; unanswered points become assumptions). An *architect* writes `docs/architecture.md` and `docs/backlog.md`, and you approve the design at a second gate; rejecting it with comments sends them back to the architect (three rounds at most). A *QA engineer* then writes the test runner, `tests/run.sh` (`tests\run.cmd` on Windows), and the acceptance tests; a verifier checks that the runner exists (if it does not, QA gets one more round to write it), and only then a baseline verifier locks `tests/` so the developers cannot weaken them. An Agent Team made of a project manager (the coordinator), two developers and a read-only reviewer builds the code; a verifier runs the suite with that runner, which is locked with the tests (the tests also run when the team runs out of rounds), and while it fails a Loop Guard sends the failures back to the team (four rounds at most). The project manager works like the lead of a real team: bugs are the developers' to fix, but when a developer or the reviewer shows with evidence that the problem is elsewhere, the lead closes the round with `ESCALATE: ARCHITECTURE`, `ESCALATE: TESTS` or `ESCALATE: REQUIREMENTS` and the problem goes back to its owner (twice for each kind at most; after that the team keeps repairing). A design problem goes to the architect and from there through your design approval and QA again; a wrong test goes to QA, who corrects that test or explains why it is right; an unclear requirement goes to the analyst, who may ask you. The tests are then locked again as QA left them (the baseline has `relock` on), and the team resumes. The verifier runs before any escalation, so a test the team edited is already put back. At the end you approve the diff, or reject it with comments that go back to the team (three rounds at most). The architect names that runner as the only test command; if the requirements name a test command, the runner calls it. The tools the tests need (Node.js, Python, …) must be installed on the machine: a test that cannot run fails, it is not skipped. The two developers share the project folder, so the project manager is told to give them separate files; turn on `useWorktrees` on the team if the project is a Git repository and you want them isolated.

**Research loop** wires the research pieces together: a baseline verifier protects the checks (`tests` by default), a Parallel Map runs three attempts at once (each agent reads and writes the shared notebook and works in its own `attempt-N/` folder), a verifier checks every attempt, and Select keeps the best verified one. If none passes, a Loop Guard starts another round with the notebook's dead ends in the prompt; when the scores stop improving it pauses at a Human Gate for you to decide; at the end a Research Notes node turns the notebook into a PDF report. Before running it, set the command of the *Check the result* verifier (a test command, or a script that prints `SCORE: n`) and the protected folder if yours is not `tests`.

**Node contract.** The ports of every node and whether a node can be repeated safely when a run is resumed come from one shared file, `src/types/workflow-contract.json`. Studio, workflow import, `loors` validation and the engine all read it, so a workflow that names a port or node kind that does not exist is rejected with the name of the node. Custom nodes you create are not affected.

**Stopping and continuing.** *Stop* ends the run at once and loses only the work of the node in progress. Pressing *Run* again continues the research: the notebook (hypotheses, evidence, sources, dead ends, scores) belongs to the workflow, not to a run, and lives in `.loors/research/<workflow name>/` inside the project folder; the agents get it in their prompt and find their earlier `attempt-N/` files. The protected-files baseline is kept from the first run, so a file edited by hand between sessions counts as tampering: to start the research over (or after changing the protected files on purpose) delete that folder or give the entry node a different `researchCampaign`. You can close Studio and come back later.

The right panel shows a **setup checklist** (project folder, task, model). **Run** tells you how many items are missing.

## Building on the canvas

- Click a palette node to add it after the selected step, already connected; drag to place it.
- Hover a node and press **+** for a searchable menu of next steps; double-click empty canvas to add a node there.
- Toolbar: zoom, fit, auto-arrange, dim resource connections.
- Edit any node in the **Inspector**; undo/redo; **Run from here**; several workflows open in tabs and can run at once.
- Palette groups: Essentials, Documents, Context & resources, Advanced, Custom (your own nodes).

## Ports and edges

Control flow uses `exec` ports; branching nodes expose named outputs (`pass`/`fail`, `true`/`false`, `approved`/`rejected`, `valid`/`invalid`, `retry`/`exhausted`, `each`/`done`, `branch_a`/`branch_b`/`merged`, `ok`/`error`). Resource ports (`model_ref`, `skill_ref`, `mcp_ref`, `knowledge_ref`, `workspace_ref`) attach a model, skill, MCP server, knowledge source or workspace to a node. Every `agent` and `llm_judge` needs a `model_ref` edge from a model node. A node failure follows its `error` edge if there is one; otherwise it fails the run. The [Node reference](05-node-reference.md) lists each node's ports.

## Variables

Templates inside settings use `{{name}}`. Each template is read once: a variable written inside an inserted value stays as text.

In commands (`shell`, `verifier` and custom shell nodes) a value is never run as code. Plain words (numbers, paths, identifiers) are inserted as they are; anything else reaches the command as a quoted shell variable, so `echo {{email_subject}}` prints the subject whatever it contains. `{{raw:name}}` inserts the text itself, for a command you mean to build from a value. A program you hand the value to for interpreting (`sh -c`, `eval`, `python -c`) still interprets it. In a here-document with a quoted delimiter (`<<'EOF'`) and in arithmetic (`$(( ))`) only plain words and whole numbers are accepted.

| Variable | Meaning |
| :--- | :--- |
| `{{prompt}}`, `{{current_prompt}}` | The initial task; the active prompt (updated by Loop Guard / Context Compactor) |
| `{{stdout}}`, `{{stderr}}`, `{{exit_code}}` | Last shell node |
| `{{agent_output}}` | Last agent node's final answer |
| `{{node:<id or title>}}` | Output of a specific earlier node |
| `{{loop_ledger}}`, `{{iteration}}` | Log of earlier loop cycles; current iteration |
| `{{item}}`, `{{item_index}}`, `{{item_total}}` | Current `For Each` element, its position (from 1) and the total |
| `{{git_diff}}`, `{{memory}}`, `{{rag_context}}`, `{{judge_reason}}` | Git snapshot diff, memory file, retrieved passages, judge's reason |
| `{{dispatch_route}}`, `{{dispatch_reason}}` | LLM Router's choice |
| `{{email_output}}`, `{{email_from}}`, `{{email_subject}}`, `{{email_message_id}}`, `{{email_attachments}}` | Last e-mail |
| `{{http_response}}`, `{{http_status}}`, `{{db_result}}`, `{{db_row_count}}` | Last HTTP / database node |
| `{{gate_code}}`, `{{gate_outcome}}`, `{{gate_decided_by}}`, `{{gate_feedback}}`, `{{gate_data}}`, `{{gate_diff}}`… | Last human gate ([chapter 8](08-human-gates.md)) |
| `{{custom_output}}`, `{{swarm_output}}`, `{{swarm_board}}` | Custom node; swarm result and transcript |
| `{{run_id}}` | The run's id. Only replaced in document-node paths (`path`, `templatePath`, `pagesDir`, `pathA`/`pathB`) and `emlPath`, so each run keeps its own file |
| `{{input.<name>}}` | An input from an Inbox launch ([chapter 9](09-operators.md)) |
| `{{variant}}`, `{{branch_index}}`, `{{branch_total}}` | Inside an attempt of a [Parallel Map](05-node-reference.md#parallel-attempts): its variant text, its number (from 1) and how many attempts there are. Empty outside one |
| `{{research:digest}}`, `{{research:open_claims}}`, `{{research:dead_ends}}` | The run's research store: a summary (open work first; `{{research:digest\|chars=2000}}` sets the size), the claims still open, the approaches already dropped. Empty until something is recorded. The store lives in `.loors/research/<campaign>/events.jsonl` in the entry node's workspace; set `researchCampaign` on the entry node to share one store between runs, otherwise each run has its own. Parallel branches share their run's store. |

Conditions (`condition.expression`) accept `exit_code == 0`, `exit_code != 0`, `iteration <= 5` (also `<`, `>`, `>=` and `==`), and `stdout|stderr|agent_output contains "TEXT"`. A blank expression means `exit_code == 0`.

A condition can also compare data: `{{reference}} <operator> <value>`, with `==`, `!=`, `>`, `>=`, `<`, `<=`, `contains`, `is empty` or `is not empty`; for example `{{node:Extract.total}} > 1000`. Numbers are written with a decimal point and no thousands separator or currency. If the data is missing, or an ordering comparison gets something that is not a number, the run fails instead of taking a branch.

`{{node:<id or title>.<field>}}` reads a field of a step's JSON output (`{{node:Extract.lines.0.total}}` for lists). A step that uses a field the output does not have fails and names it.

Any other text in a condition is rejected before the run starts.

## Failure alerts

Tick **Send when the workflow fails** on a `notify` node (`onFailure`) and leave it unconnected: it is sent when the run fails or runs out of attempts, whichever step did it. The message can use `{{workflow_name}}`, `{{failed_step}}`, `{{error}}` and `{{run_id}}`; the run's data is not included, although an error message may quote a value. The same step's failure is announced at most once an hour, and the next alert says how many were kept quiet (the count starts again when Loors restarts). A run that was interrupted and never resumed raises no alert.

## Running

- **Run**, **Run from here**, **Stop**. Several tabs may run at once; each run has its own id and history.
- A workflow with a trigger shows **Activate** (wait for events; it does not run now) and **Test now** (run once without arming the trigger).
- The console's **History** tab lists earlier runs of the open workflow: each step's output, the previous step's output, duration, tokens and cost.
- **Budgets**: workflow-level `maxLlmCalls` and time limit; money budgets are set on the server ([chapter 11](11-testing-and-operations.md#budgets)).
- **Loop Guard** bounds cycles (`maxIterations`, 0 = unbounded) and feeds feedback back into the loop.
- **Human Gate** pauses for a decision; see [chapter 8](08-human-gates.md).
- Imported workflows that use cloud models ask for confirmation before running.

## Triggers and services

A `trigger` node makes a workflow start on its own (cron, interval, webhook, Telegram, e-mail, Slack). Use `loors up` for one service or `daemon` for a folder of them. Overlap policy per trigger: `skip`, `queue` or `parallel` (`maxConcurrent` 1–32). Run `loors validate <file> --service` before deploying. Events are stored before dispatch, so a restart loses none; repeated failures go to a dead-letter queue ([chapter 11](11-testing-and-operations.md)).

## Subgraphs, swarms and custom nodes

- **Subgraph** runs another saved workflow as one step.
- **Swarm** runs a team of workers on a shared board, with an automatic planner or a fixed team, optional Git worktrees and per-worker contracts.
- **Custom nodes** wrap a shell command, a prompt or an HTTP call as a reusable palette entry.

## The Workflow Designer

The Designer tab next to the Inspector designs and edits workflows with you. It can read your workspace with read-only tools, propose a whole graph or a surgical patch, and show each proposal as a list of changes you apply (and undo) with one click. It also has this manual built in: ask it how any feature works and it reads the matching chapter first. Its prompt stays small: it lists every node kind in one line each and documents in full only the kinds already on your canvas; for any other kind it calls `read_node_reference`, which returns that kind's row of the node reference (ports and configuration) from this manual.

For a new workflow it asks only for what it cannot work out, and can rehearse its proposal against your example before handing it over: nothing is sent, written or run, and the answers of model steps are assumed by the Designer. Once you apply a proposal, **Simulate** walks the canvas and says what each step would do (it is also next to **Run** when the workflow is ready and sends, writes or runs something), and **Publish** sends it to a server. In a simulation model steps answer empty, so texts that depend on them have gaps.
