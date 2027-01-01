# 4. Workflow Studio

A **workflow** is a saved graph you can run again (a `*.loors.json` file): a task, the steps that work on it, and the checks that decide whether to finish, retry or stop.

## Creating a workflow

Press **+** in the sidebar:

- **Describe it**: write what you want; the Workflow Designer builds the graph in a new tab.
- **Start from a template**: each card shows its steps and what it produces.
- **Basic workflow**: *Task → Agent → Output*.

Use **Workflows** in the sidebar to reopen a saved workflow or switch between open ones. The editor header shows the current workflow and lets you rename, save or close it.
Use the pin button beside a saved workflow to add an editor shortcut to this Loors client.

## Workflow apps

A workflow app gives people a screen for starting a workflow and using its results.
Select **Interface** next to **Workflow** at the top of the editor. Add components from the
palette, drag their handles on the canvas to change their order, and select one to edit its
connections in the inspector. You can also describe the screen to your selected model and
review the proposed layout before publishing. The design canvas uses sample data and can preview
desktop and mobile widths. Draft changes are saved on this device until you publish.

Use **Export** in the workflow library to transfer a workflow as a `.loorsapp` package.
If it has a published interface, that interface is included. Select **Import file** in the workflow
library or drop the package onto the canvas to create a separate library entry.
An imported interface remains unpublished until you open **Interface** and select
**Publish application**. Existing entries are preserved. Review the workflow settings before running it.
The package includes workflow configuration, which may
contain sensitive values or local paths. Review it before sharing. Workspace files,
models, and provider credentials are not bundled separately.

The component palette includes chat, buttons, forms, text, metrics, lists, tables and maps.
Forms send named fields as a JSON object. Tables can infer columns from a JSON array or use the
column paths you set. Select an existing port or a workflow node directly from a component's
connection picker.

- Connect an interface input to a **Task Input** or **Trigger** node. An action starts a
  fresh run at that entry and passes its value to the workflow.
- Connect an interface output to an **Output** node. Give it a value template such as
  `{{agent_output}}` for text or `{{db_result}}` for structured data. Select JSON when the
  template produces JSON.
- Connect a component to a port in the designer. Several components can read the same
  output. A map and a list, for example, can use the same JSON array of locations.

**Publish application** saves the workflow connections and adds an entry under **Applications**.
When a run reaches a connected Output node, Loors stores the value for that application. Runs
started by a cron or other existing trigger can publish while the interface is closed.
If the trigger is already active, reactivate it with the updated workflow so it uses the
published port connections. The chat shows recent text publications, while the text,
list and coordinate views show the latest value. Loors retains the latest 100 publications
per output on the engine that ran the workflow.

Built-in templates: **Autonomous software builder**, **Professional novelist** and **Price tracker on Telegram**. The first two work without asking anything, for hours or days if needed, and share the same idea: every agent starts with a clean conversation and gets only what its step needs, and everything that must be remembered is kept in files of the workspace. Use the most capable model you have; with a small one they finish, but the result is as good as the model.

**Autonomous software builder** is for whole products and big changes (for a small fix, Agent Mode is quicker). Choose the project folder, write what you want and run it. An *architect* writes `docs/spec.md` (numbered requirements with acceptance criteria), `docs/architecture.md` and an ordered list of tasks, using the languages and tools installed on the machine; the first task creates `scripts/check.sh` (`scripts\check.cmd` on Windows), which builds the project and runs its tests, and a command that fills a trial copy with example data, so that every screen is judged as it will look after months of use. Then, for each task, an *engineer* builds it with its tests, and a verifier runs the check; while it fails, a *repair engineer* with a clean conversation looks for the cause. When it passes, a *task reviewer* uses the running product to see that the task is really finished, with a trial copy that has its own example data, never on your real data, and sends it back if not (six times at most for each task; a task that still fails is noted as open and the work goes on). The log of finished work is `.loors/build/progress.md`. When no task is left, an *acceptance tester* uses the product like a real user, requirement by requirement, and turns every gap into new tasks (30 rounds at most). Once it finds none, a *demanding reviewer* tries to break the product (four more rounds at most). It is delivered only if the last check passes; otherwise the run ends as incomplete. Run it again in the same folder to continue, or to ask for more: the architect reads the documents and plans only what is missing. The engineers run commands in the project folder, so use a folder of its own, with Git if it already has code. To try out what they build, the browser of these agents may open pages of this computer (`localhost`); you can turn it off in each agent, under **Tools**.

**Professional novelist** writes a complete novel. Use an empty folder for each novel and write the idea, in a line or in detail, with the genre, length and language if you care about them (by default 100,000 to 120,000 words, in the language you write in). The *author* writes the story bible in `novel/bible/` (idea, world, characters, plot with its secrets and timeline, voice) and an *editor* sends it back until it holds. The book is divided into parts, and each part is outlined just before it is written, from what has really happened so far. Each chapter gets a detailed plan, is written scene by scene, criticised and revised (three times at most); a *continuity keeper* then updates `novel/continuity.md` and `novel/summaries.md`. At the end the editor judges the whole book and its problems are mended, and the novel is saved as `novel-<run>.docx`. Finished chapters are in `novel/manuscript/`. If the run stops, for any reason, run it again in the same folder: it goes on from the last finished chapter. You can edit the story bible, the outlines or the chapters between runs; to start over, use another folder.

**Price tracker on Telegram** is a bot you talk to in your own words, in your language. Send it a link and it says what the product costs and offers to watch it; send it a name and it looks for the cheapest shops it can find; then *"watch the 2nd"*, *"tell me below 200"*, *"list"* or *"stop watching the headphones"*. Every six hours (**Also run on its own every** in the Telegram node) it reads every price again and writes only when one falls by 1% or more from the last price it told you, or reaches the price you asked for. If a shop cannot be read four times in a row, it tells you once. To set it up:

1. In Telegram, talk to **@BotFather**, send `/newbot` and copy the token it gives you. Open your new bot and press **Start**: a bot cannot write first.
2. Put the token in the **Telegram** node, with your chat ID (bots such as @userinfobot tell you yours). It answers only the chats you allow, and all of them share one list; the visits of every six hours write to the first one.
3. Choose a model with tools and press **Run**: Loors asks for the folder where the list is kept (`prices/prices.sqlite`). Loors has to stay open, or use a [server](16-headless-deployment.md). Send `/check` to look at the prices right now.

The model reads the pages and talks; what is on the list and what counts as a fall is decided by the database, so a price that could not be read is never told as a bargain. Some shops refuse programs: then the bot says so instead of guessing. "The cheapest" is the cheapest it found, not the cheapest there is.

**Node contract.** The ports of every node and whether a node can be repeated safely when a run is resumed come from one shared file, `src/types/workflow-contract.json`. Studio, workflow import, `loors` validation and the engine all read it, so a workflow that names a port or node kind that does not exist is rejected with the name of the node. Custom nodes you create are not affected.

**Stopping and continuing.** *Stop* ends the run at once and loses only the work of the node in progress. Pressing *Run* again continues the research: the notebook (hypotheses, evidence, sources, dead ends, scores) belongs to the workflow, not to a run, and lives in `.loors/research/<workflow name>/` inside the project folder; the agents get it in their prompt and find their earlier `attempt-N/` files. The protected-files baseline is kept from the first run, so a file edited by hand between sessions counts as tampering: to start the research over (or after changing the protected files on purpose) delete that folder or give the entry node a different `researchCampaign`. You can close Studio and come back later.

If a workflow still needs setup, **Run** opens the checklist in the right panel.

## Building on the canvas

- Click a palette node to add it after the selected step, already connected; drag to place it.
- Hover a node and press **+** for a searchable menu of next steps; double-click empty canvas to add a node there.
- Toolbar: zoom, fit, auto-arrange, dim resource connections.
- Edit any node in the **Inspector**, undo or redo edits, and use **Run from here**. Several workflows can stay open and run at once.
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
| `{{index:<for_each id>}}` | Position (from 1) in that `For Each`, also from a loop inside it |
| `{{name\|tail=N}}`, `{{name\|chars=N}}`, `{{name\|pad=N}}` | Any variable cut to its last or first N characters, or with zeros in front up to N digits (`{{index:chapters\|pad=3}}` → `007`) |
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
