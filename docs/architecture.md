# Architecture (for contributors)

This is the developer's map of the code. The user-facing description of the components is in [manual chapter 1](manual/01-overview.md); this page explains how the code is laid out and how the main flows run.

## One backend, three front doors

```text
React UI (src/)
   │  src/lib/bridge.ts: invoke(cmd, args)
   ├── desktop  ── Tauri command ───────────────► src-tauri/src/desktop.rs
   └── browser  ── POST /api/rpc/<cmd> (+ SSE) ─► src-tauri/src/headless/ (rpc.rs, http.rs)

loors (src-tauri/src/bin/loors.rs) ─────► loors_lib::headless
```

- `src-tauri` is one crate (`loors_lib`) with two binaries: the desktop app (`feature = "desktop"`, on by default) and `loors`, which builds without Tauri (`--no-default-features`) and also serves the web panel and the HTTP API.
- `desktop.rs` registers Tauri commands. `headless/rpc.rs` (`dispatch_rpc_as`) does the same for the network, split into command groups in `headless/rpc_commands.rs`. Access to the network surface is filtered by `RpcAccess`.
- `src/lib/bridge.ts` hides the difference from the UI: the same `invoke` goes through Tauri or through HTTP. Add a command to both doors, or the web panel and the CLI will not have it.
- Code that only makes sense on the desktop is behind `#[cfg(feature = "desktop")]`; platform code uses `cfg(windows)`, `cfg(target_os = "linux")` and so on. Keep these attributes when moving code: only the matching CI job compiles them.

## Backend modules (`src-tauri/src`)

| Module | Responsibility |
| :--- | :--- |
| `agent_chat/` | The Agent Mode loop, sessions, permissions, sub-agents, plan, checkpoints, the check of finished work (`work_check.rs`), several attempts (`attempts.rs`) and turning a session into a workflow (`as_workflow.rs`) |
| `engine/` | The workflow executor and everything a node needs (gates, verifier, kernel, ingest, research store, data rules, artifacts, resume, eval, swarm) |
| `architect/` | The Workflow Designer: prompt, `skill.md`, JSON validation of the workflows it proposes |
| `inference/` | `llama_cpp/` (runtime load, monitor, chat), `cloud/`, GGUF metadata, embeddings |
| `tools/` | Tools the agent and nodes call: files, commands (sandbox and broker), browser (CDP), documents, spreadsheets, PDF pages, web, research, scheduler |
| `triggers/` | Cron, interval, webhook, Telegram, Slack and e-mail triggers and their service loop |
| `headless/` | CLI commands, HTTP server, RPC, auth, audit log, metrics |
| `runstore/` | SQLite persistence: runs, checkpoints, gates, trigger events, usage |
| `knowledge/`, `mcp/`, `db/`, `email.rs`, `connections.rs` | Local RAG and external search, MCP clients, database connectors, mail, OAuth connections |
| `models/`, `runtime/`, `hardware.rs`, `updater.rs` | Model files and downloads, runtime installation, hardware detection, signed updates |

## The agent turn (`agent_chat/`)

`run_agent_turn_with_retry` (in `mod.rs`) prepares a turn, then drives `TurnLoop` (`turn_loop.rs`), a struct that holds all the state of one turn. Each model call is one *round*:

1. `turn_setup.rs` builds the system prompt, the tool list (`tool_catalog.rs`: a few tools are always visible, the rest load on demand through `enable_tools`) and the history, compacted by `context.rs` when it nears the context window.
2. `loop_steps.rs::run_round` checks cancellation, stagnation and the inference budget; `loop_inference.rs` builds the request, streams tokens to the UI (`TokenSink`) and handles a failed call.
3. If the model asked for tools, `tool_round.rs::execute_tool_call` runs each call: `tool_call.rs` decides whether it is denied (permission mode, safety review in `tool_safety.rs`, repeated calls), needs a prompt, or goes on; `tool_dispatch.rs` routes it to a built-in tool, a background task, an MCP server or an isolated command.
4. If it asked for none, the turn is over (`no_tools.rs`): the loop is free, like a person at the keyboard. The one exception is files the model changed with nothing run successfully afterwards; it is reminded once to run its work, and the turn ends as *unverified* if it still does not.

In Plan mode the model explores read-only and ends with `present_plan`: the plan is shown in the reply and saved on the session (`plan.rs`, checkpoint version 2) until the user sends `/approve` (or `/approve auto`, which also lets it edit files without asking). The approved plan is then carried out in Agent mode, with its steps as the todo list; if the run stops early, `/resume` continues it.

`StepFlow` (`Next`, `Continue`, `Break`) is how the helpers tell the loop what to do. Persisted sessions are in `session_storage.rs` (encrypted with `storage_crypto.rs`). Commands that edit files outside the workspace go through `isolated.rs` and the broker, never straight to the shell.

## The workflow run (`engine/`)

`executor.rs::execute_graph` runs a `WorkflowGraph`:

1. Validate connections (`validate_graph_connections`) and pick the start node (`pick_start_node`: the checkpoint's next node, a requested one, the trigger, the task input, or the first node).
2. Loop node by node. Each step checks cancellation, the time budget and the step allowance (`run_limit_reached`), then calls `run_node`, which first lets the test-effects layer answer with a fixture (`effects.rs`) and otherwise calls `run_node_live`, a `match` on the node kind. Larger arms live in `engine/executor/nodes/` and in the `*_node.rs` files.
3. A node returns `NodeStepOutcome::Continue(port)` (follow the edge from that port) or `Finish(outcome, summary)`. A failing node with an `error` edge is rerouted there instead of ending the run (`reroute_failure`).
4. Top-level runs write a checkpoint after every node (`runstore`), so `resume` can restart from it; the graph's fingerprint guards against resuming a changed graph.

Ports and resume policy per node kind are declared once in `src/types/workflow-contract.json`. The UI, the CLI validator, the executor and `engine/workflow_contract.rs` all read that file.

## Local models (`inference/llama_cpp/`)

`LlamaCppManager` owns the `llama-server` child process. `replace_runtime` (in `runtime_load.rs`) is a transaction: it loads the new model and, if that fails, rolls back to the previous one. A failed load goes through a bounded recovery cascade: normal GPU placement instead of preventive expert placement, no speculative decoding, a smaller microbatch, and, for GPU out-of-memory with automatic layers, moving routed experts to the CPU as far as host memory allows (`recover_with_cpu_experts`). `runtime_monitor.rs` watches the process afterwards.

## Frontend (`src`)

- `App.tsx` and `src/app/`: the shell (`useStudioState` holds Studio's state; `AppRail`, `StudioWorkspace`, `AppOverlays` render it).
- `src/store/`: the Zustand store, one slice per concern (canvas, run state, tabs, persistence, workflow import and export).
- `src/types/graph/`: node blueprints (display metadata), validation and the dispatcher; the contract file wins at load time.
- `src/components/agent/`: Agent Mode. `useAgentWorkspaceState` composes the hooks (`useAgentEventStream` for the live event stream, `useAgentWorkspaceLayout` for panel sizes) and the components render it.
- `src/components/inspector/`, `src/components/models/`: a state hook plus per-section components, loaded lazily.
- `src/translations/`: the interface texts. The code has them in English (`tr(locale, "Save")`, or `L("Save")` with `translator`), and `es/` has their Spanish; a text with no translation does not compile. `src/i18n.ts` keeps the older texts that go by key, and the names and guides of the nodes.

## Conventions the code follows

- Backend text is English; Spanish belongs in `src/translations/es/` (exceptions: bilingual native dialogs and the reply words the app recognises).
- Long functions are split into a context struct with one method per phase plus small free helpers; early returns inside a phase become `Result<_, String>` with `?`. Prefer this to growing a function.
- Security-sensitive modules (`windows_appcontainer.rs`, `broker_workspace/source.rs`) are changed only with a specific reason and a test; they are not refactored for style.
- Anything outward goes through the guards in [manual chapter 12](manual/12-security-and-privacy.md): SSRF checks, allow-lists, redaction, the sandbox and the audit log.

## Browser tool (`src-tauri/src/tools/browser/`)

The agent's browser is one persistent Chromium driven over CDP. Each `browser_action` call opens a short page-level connection; the person's panel uses a long-lived one with screencast (`interact.rs`).

- `watcher.rs` keeps a browser-level observer alive between calls: dialogs, popups, downloads, console and network errors. It injects nothing into pages.
- `snapshot.rs` reads the accessibility tree (and the trees of iframes, including cross-site ones through their own sessions, see `frames.rs`) into a compact outline. Clickable elements get a `[ref]`.
- `refs.rs` keeps refs stable per tab: identity is (frame, backend node id, document). A navigation makes old refs stale; there is no fallback by name.
- `resolve.rs` turns a selector (`[3]`, `role=button[name="Save"]`, `text=…`, CSS) into one element and a safe click point (largest visible rect, hit-test, re-check after the pointer moves). Failures say whether waiting helps (transient) or not.
- Errors carry the next step to try; results list the tabs with a one-line `tabs_status`. A conversation keeps at most 8 tabs: `new_tab` refuses past that and surplus popups are closed.
- `drive.rs` runs the actions, with one file in `drive/` for each kind (pointer, keyboard, forms, page); `browser.rs` also handles `steps` (batches) and `handoff` (waits for the person, who presses "Done" in the panel, without holding the browser lock).

