# Architecture (for contributors)

This is the developer's map of the code. The user-facing description of the components is in [manual chapter 1](manual/01-overview.md); this page explains how the code is laid out and how the main flows run.

## One backend, three front doors

```text
React UI (src/)
   │  src/lib/bridge.ts: invoke(cmd, args)
   ├── desktop  ── Tauri command ───────────────► src-tauri/src/desktop.rs
   └── browser  ── POST /api/rpc/<cmd> (+ SSE) ─► src-tauri/src/headless/ (rpc.rs, http.rs)

loors <command>  (src-tauri/src/cli_bin/) ───► loors_lib::headless
```

- `src-tauri` is one library (`loors_lib`) and one program, `loors` (`src-tauri/src/main.rs`). Without arguments it opens the app; with arguments it runs a command, among them `loors serve`, which offers the web panel and the HTTP API. Built without Tauri (`--no-default-features`, for servers and containers) only the commands remain.
- `desktop.rs` registers the Tauri commands, implemented in `desktop/`. For the network, `headless/http_routes.rs` receives the request and `headless/rpc.rs` (`dispatch_rpc_as`) checks with `RpcAccess` that the caller's role may use the command, then looks for it in `headless/rpc_commands/`, one file per topic.
- `src/lib/bridge.ts` hides the difference from the UI: the same `invoke` goes through Tauri or through HTTP. Add a command to both doors, or the web panel and the CLI will not have it.
- Code that only makes sense on the desktop is behind `#[cfg(feature = "desktop")]`; platform code uses `cfg(windows)`, `cfg(target_os = "linux")` and so on. Keep these attributes when moving code: only the matching CI job compiles them.

## Backend modules (`src-tauri/src`)

| Module | Responsibility |
| :--- | :--- |
| `agent_chat/` | The Agent Mode loop, sessions, permissions, sub-agents, plan, checkpoints, the check of finished work (`work_check.rs`), several attempts (`attempts.rs`) and turning a session into a workflow (`as_workflow.rs`) |
| `engine/` | The workflow executor and everything a node needs (gates, verifier, kernel, ingest, research store, data rules, artifacts, resume, eval, swarm) |
| `architect/` | The Workflow Designer: prompt, `skill.md`, JSON validation of the workflows it proposes |
| `inference/` | `llama_cpp/` (runtime load, monitor, chat), `cloud/`, GGUF metadata, embeddings, fitting a conversation in the context window |
| `tools/` | Tools the agent and nodes call: files, commands (sandbox and broker), browser (CDP), documents, spreadsheets, PDF pages, web, research, scheduler |
| `triggers/` | Cron, interval, webhook, Telegram, Slack and e-mail triggers. A `Service` (`manager.rs`) is one running trigger with the workflow it starts; `service_start.rs` launches it |
| `cli_bin/` | The commands of `loors`: arguments, output and exit codes |
| `headless/` | What the commands and the web panel run on: HTTP server, RPC, auth, audit log, metrics, services |
| `runstore/` | SQLite persistence: runs, checkpoints, gates, trigger events, usage |
| `knowledge/`, `mcp/`, `db/`, `email.rs`, `connections.rs` | Local RAG and external search, MCP clients, database connectors, mail, OAuth connections |
| `kernel.rs`, `pyenv.rs`, `research_store.rs`, `data_rules.rs` | Shared by workflow nodes and agent tools: Python sessions, Python environments, the research notebook, data checks |
| `workflow_library.rs`, `workspace_files.rs`, `paths.rs` | Saved workflows, the files the interface shows or receives, where Loors keeps its data |
| `outbound.rs`, `random_token.rs`, `text.rs` | The guard every outgoing request to a chosen address goes through, unguessable identifiers, small text helpers |
| `tool_rules.rs` | One table with every tool: what it does, when it asks for permission, who is offered it and whether the model sees it from the first step |
| `logging.rs`, `diagnostics.rs`, `otlp.rs` | What Loors writes to standard error, the diagnostic log of the desktop app, and the export of runs as traces |
| `secrets.rs`, `safe_write.rs`, `process_guard.rs`, `host_env.rs` | Stored secrets, atomic file writes, child processes that die with the app, a clean environment for host programs |
| `models/`, `runtime/`, `hardware.rs`, `updater.rs` | Model files and downloads, runtime installation, hardware detection, signed updates |

Dependencies point one way: `desktop/`, `headless/` and `cli_bin/` use everything below them; `agent_chat/`, `architect/` and `triggers/` use the engine and the tools; the engine uses the tools; and nothing below uses what is above it.

Every module opens with a `//!` line that says what it is for, so the quickest way to find something is to read the first lines of the files of a folder.

## Where data lives

Everything the app keeps is in one data directory (`--data-dir`, `LOORS_DATA_DIR`, or the user data folder): run history in `loors.db`, conversations, connections, settings and models. Credentials go to the system's credential store. A project gets a `.loors/` folder with what belongs to it. [Manual chapter 13](manual/13-configuration-reference.md) lists every file.

## The agent turn (`agent_chat/`)

`run_agent_turn_with_retry` (in `mod.rs`) prepares a turn, then drives `TurnLoop` (`turn_loop.rs`), a struct with what the turn is given and, in `so_far` (`TurnProgress`), what has happened in it. Each model call is one *round*:

1. `turn_setup.rs` builds the system prompt, the tool list (`tool_catalog.rs`: a few tools are always visible, the rest load on demand through `enable_tools`) and the history, compacted by `context.rs` when it nears the context window.
2. `loop_steps.rs::run_round` checks cancellation, stagnation and the inference budget; `loop_inference.rs` builds the request, streams tokens to the UI (`TokenSink`) and handles a failed call.
3. If the model asked for tools, `tool_round.rs::execute_tool_call` runs each call: `tool_call.rs` decides whether it is denied (permission mode, safety review in `tool_safety.rs`, repeated calls), needs a prompt, or goes on; `tool_dispatch.rs` routes it to a built-in tool, a background task, an MCP server or an isolated command.
4. If it asked for none, the turn is over (`no_tools.rs`): the loop is free, like a person at the keyboard. The one exception is files the model changed with nothing run successfully afterwards; it is reminded once to run its work, and the turn ends as *unverified* if it still does not.

In Plan mode the model explores read-only and ends with `present_plan`: the plan is shown in the reply and saved on the session (`plan.rs`, checkpoint version 2) until the user sends `/approve` (or `/approve auto`, which also lets it edit files without asking). The approved plan is then carried out in Agent mode, with its steps as the todo list; if the run stops early, `/resume` continues it.

`StepFlow` (`Next`, `Continue`, `Break`) is how the helpers tell the loop what to do. Persisted sessions are in `session_storage.rs` (encrypted with `storage_crypto.rs`). Commands that edit files outside the workspace go through `isolated.rs` and the broker, never straight to the shell.

## The workflow run (`engine/`)

`executor.rs::execute_graph` runs a `WorkflowGraph`. `GraphRun` is all a run needs (graph, model server, open gates, cancellation, where events go), `execute_graph_run` takes it, and `executor/run_loop.rs` walks it; branches and sub-workflows build their own with one more level of `depth`.

1. Validate connections (`validate_graph_connections`) and pick the start node (`pick_start_node`: the checkpoint's next node, a requested one, the trigger, the task input, or the first node).
2. Loop node by node. Each step checks cancellation, the time budget and the step allowance (`run_limit_reached`), then calls `run_node`, which first lets the test-effects layer answer with a fixture (`effects.rs`) and otherwise calls `run_node_live`, a `match` on the node kind. Both receive a `NodeCall`: the node plus what it borrows from the run. Larger arms live in `engine/executor/nodes/` and in the `*_node.rs` files.
3. A node returns `NodeStepOutcome::Continue(port)` (follow the edge from that port) or `Finish(outcome, summary)`. A failing node with an `error` edge is rerouted there instead of ending the run (`reroute_failure`).
4. Top-level runs write a checkpoint after every node (`runstore`), so `resume` can restart from it; the graph's fingerprint guards against resuming a changed graph.

The kinds of node are `NodeKind` (`engine/types/node_kind.rs`), a table with what each one declares to the engine: whether it reaches outside the run, whether it may run under strict isolation or be published without the full role, and which variable holds its output. A node reads its settings by type with the methods of `engine/types/settings.rs` (`node.number("retries", 3)`), and what the last step of each kind left is in `LastOutputs` (`engine/types/last_outputs.rs`).

Ports and resume policy per node kind are declared once in `src/types/workflow-contract.json`. The UI, the CLI validator, the executor and `engine/workflow_contract.rs` all read that file.

## Local models (`inference/llama_cpp/`)

`LlamaCppManager` owns the `llama-server` child process. `replace_runtime` (in `runtime_load.rs`) is a transaction: it loads the new model and, if that fails, rolls back to the previous one. A failed load goes through a bounded recovery cascade: normal GPU placement instead of preventive expert placement, no speculative decoding, a smaller microbatch, and, for GPU out-of-memory with automatic layers, moving routed experts to the CPU as far as host memory allows (`recover_with_cpu_experts`). `runtime_monitor.rs` watches the process afterwards.

## Frontend (`src`)

- `App.tsx` and `src/app/`: the shell (`useStudioState` holds Studio's state; `AppRail`, `StudioWorkspace`, `AppOverlays` render it). `src/app/studio/` has one hook per subject of that state (running, saving, shortcuts, backend events) and the pieces of the screen: tabs, header buttons, canvas and right panel.
- `src/store/`: the Zustand store, one slice per concern (canvas, run state, tabs, persistence, workflow import and export). `graphLayout.ts` arranges the nodes and draws each kind of connection.
- `src/types/graph/`: node blueprints (display metadata), validation and the dispatcher; the contract file wins at load time.
- `src/components/agent/`: Agent Mode. `useAgentWorkspaceState` composes one hook per subject from `workspaceState/` (models, first steps, conversations, files, turns); `useAgentEventStream` receives the live events, and the components render the result.
- `src/components/inspector/`, `src/components/models/`: a state hook plus per-section components, loaded lazily. `inspector/nodeSections.ts` says which section each kind of node shows; a kind without one does not compile.
- `src/components/console/`, `settings/`, `runtime/`, `library/`, `architectChat/` and `interactiveBrowser/`: the parts of the window or panel of that name. The state that talks to the backend is in a `use…` hook, and the components receive it.
- `src/styles/`: plain CSS, one file per area, loaded in order by `src/index.css`; later files win. Colours and sizes are tokens (`src/styles/01-tokens-base.css`).
- `src/translations/`: the interface texts. The code has them in English (`tr(locale, "Save")`, or `L("Save")` with `translator`), and `es/` has their Spanish; a text with no translation does not compile. `src/i18n.ts` keeps the older texts that go by key, and the names and guides of the nodes.

## Conventions the code follows

- Backend text is English; Spanish belongs in `src/translations/es/` (exceptions: bilingual native dialogs and the reply words the app recognises).
- A module names what it imports. `use super::*` is left for test modules, the registry of Tauri commands and the security modules below, whose names change with the platform.
- Errors are plain English text for the person who reads them. When code has to tell one from another it is an enum (`ModelError`, `SwarmError`, `TokenError`), never a comparison with the message.
- Warnings go through `log::warn!` and its siblings, never `eprintln!`: `LOORS_LOG_LEVEL` filters them and the desktop app keeps them. Only the commands of `cli_bin/` write to the terminal themselves.
- State belongs to the value that uses it. A `static` is only for what the whole process shares: a compiled regex, a lock around a file, a cache, the one browser.
- Long functions are split into a context struct with one method per phase plus small free helpers; early returns inside a phase become `Result<_, String>` with `?`. Prefer this to growing a function.
- Security-sensitive modules (`windows_appcontainer.rs`, `broker_workspace/source.rs`) are changed only with a specific reason and a test; they are not refactored for style.
- Anything outward goes through the guards in [manual chapter 12](manual/12-security-and-privacy.md): SSRF checks, allow-lists, redaction, the sandbox and the audit log.

## Tests

| Where | What | Run with |
| :--- | :--- | :--- |
| `src-tauri/src/**/tests.rs`, `tests/` and `mod tests` | Backend, next to the code it covers. External services are small local servers inside the test | `cargo test` |
| `src-tauri/tests/cli_e2e.rs` | The `loors` program itself: commands, exit codes, the HTTP API | `cargo test --no-default-features --test cli_e2e` |
| `tests/*.test.mjs` | Frontend logic without a DOM, translations, and the documentation | `npm run test:frontend` |
| `tests/components/` | React components | `npm run test:components` |
| `e2e/` | The interface in a real browser, with no backend | `npm run test:e2e` |
| `evals/agent/` | The agent on small tasks with a real model. By hand, not in CI | `evals/agent/run.sh <model>` |

Backend tests whose name starts with `e2e_browser` need a local Chromium; those marked `#[ignore]` say what they need. CI (`.github/workflows/ci.yml`) runs the rest on Linux, Windows and macOS.

## Browser tool (`src-tauri/src/tools/browser/`)

The agent's browser is one persistent Chromium driven over CDP. Each `browser_action` call opens a short page-level connection; the person's panel uses a long-lived one with screencast (`interact.rs`).

- `watcher.rs` keeps a browser-level observer alive between calls: dialogs, popups, downloads, console and network errors. It injects nothing into pages.
- `snapshot.rs` reads the accessibility tree (and the trees of iframes, including cross-site ones through their own sessions, see `frames.rs`) into a compact outline. Clickable elements get a `[ref]`.
- `refs.rs` keeps refs stable per tab: identity is (frame, backend node id, document). A navigation makes old refs stale; there is no fallback by name.
- `resolve.rs` turns a selector (`[3]`, `role=button[name="Save"]`, `text=…`, CSS) into one element and a safe click point (largest visible rect, hit-test, re-check after the pointer moves). Failures say whether waiting helps (transient) or not.
- Errors carry the next step to try; results list the tabs with a one-line `tabs_status`. A conversation keeps at most 8 tabs: `new_tab` refuses past that and surplus popups are closed.
- `drive.rs` runs the actions, with one file in `drive/` for each kind (pointer, keyboard, forms, page); `browser.rs` also handles `steps` (batches) and `handoff` (waits for the person, who presses "Done" in the panel, without holding the browser lock).

