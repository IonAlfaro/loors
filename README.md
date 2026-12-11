<div align="center">
  <img src="docs/logo.png" alt="Loors logo" width="80" height="80" />
  <h1>Loors</h1>
  <p><strong>A local-first platform for AI agents and repeatable workflows, with a desktop studio, CLI and self-hosted web panel.</strong></p>
  <p>
    Work with a coding agent, build visual <em>workflows</em> with checks and retry limits,
    and run them on demand, in CI/CD or as background services. Use embedded <code>llama.cpp</code> or connect to a model API.
  </p>

  <p>
    <a href="https://github.com/IonAlfaro/loors/releases/latest"><img src="https://img.shields.io/github/v/release/IonAlfaro/loors?label=Download&color=3ecf72" alt="Download the latest release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-FSL--1.1--MIT-blue.svg" alt="FSL-1.1-MIT license" /></a>
    <img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey" alt="Windows, macOS and Linux" />
    <img src="https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri&logoColor=white" alt="Tauri v2" />
    <img src="https://img.shields.io/badge/Rust-backend-orange?logo=rust&logoColor=white" alt="Rust backend" />
    <a href="https://github.com/sponsors/IonAlfaro"><img src="https://img.shields.io/badge/Sponsor-Loors-ea4aaa?logo=githubsponsors&amp;logoColor=white" alt="Sponsor Loors" /></a>
  </p>

  <p>
    <a href="#get-started">Get started</a> ·
    <a href="#agent-mode">Agent Mode</a> ·
    <a href="#workflow-studio">Workflow Studio</a> ·
    <a href="#models">Models</a> ·
    <a href="#headless-cli-and-web-server">CLI &amp; server</a> ·
    <a href="docs/manual/README.md">Manual</a> ·
    <a href="#build-from-source">Build from source</a> ·
    <a href="#support-loors">Support</a>
  </p>
</div>

<p align="center">
  <img src="docs/screenshots/workflow-studio.jpg" alt="Workflow Studio: a fix-the-tests loop on the canvas with a Loop Guard, and the setup checklist in the inspector" width="100%" />
</p>

> [!IMPORTANT]
> **Loors is in alpha.** Expect rough edges, and behaviour that changes between releases. It is developed mostly on Windows, so reports from **macOS, Linux and other setups** (different GPUs, drivers, local models and providers) are especially valuable. If something fails or feels wrong, please [open an issue](https://github.com/IonAlfaro/loors/issues/new/choose) with your operating system, Loors version (**Settings → Updates**), the model or provider you used, and the steps to reproduce it. Logs and screenshots help, but remove any API keys or private data first. Ideas and questions are welcome too.

## What Loors does

| | |
| :--- | :--- |
| **Agent Mode** | Chat with an agent that reads, edits and tests your project, with file tree, live Git diff, a browser you share with the agent, subagents and four permission levels. |
| **Workflow Studio** | Build workflows on a visual canvas — *Coder → Tests → Judge → Loop Guard → Done* — that retry until a check passes, then run them again with one click. |
| **Workflow Designer** | Describe a workflow in plain language and get the graph, or ask for a review of the one you have. You see every proposed change before it is applied. |
| **Your models** | Local GGUF models on an embedded `llama.cpp` (CUDA, Vulkan, Metal or CPU), or OpenAI, Anthropic, Gemini, GitHub Models, OpenRouter, LM Studio, Ollama and custom endpoints. |
| **Headless** | `loors-cli` runs agents, one-shot CI workflows and background services triggered by cron, intervals, webhooks, Telegram or email. The self-hosted web panel includes per-token roles, JSONL audit logs and Prometheus metrics. |

With a local model, inference happens on your machine. Cloud inference and tools that access external services can send data to those services.

## Documentation

The **[Loors Manual](docs/manual/README.md)** explains how every part works and how to configure it: architecture, Agent Mode, Workflow Studio, the node reference, models, integrations, human gates, the operator Inbox, documents and data, testing and operations, security, the full configuration reference, troubleshooting and a feature map. The Workflow Designer has the same manual built in, so you can ask it how something works. Contributors can start with the [architecture map](docs/architecture.md).

## Get started

For the desktop app, follow the steps below. For CI/CD or server deployments, see [Headless CLI and web server](#headless-cli-and-web-server).

1. **Install** the latest desktop release for your system from [GitHub Releases](https://github.com/IonAlfaro/loors/releases/latest).

   | System | File |
   | :--- | :--- |
   | Windows | `Loors_*_x64-setup.exe` |
   | Linux | `Loors_*.AppImage`, `.deb` or `.rpm` |

   macOS builds are not published yet: they have not been tested and are not notarized. You can [build from source](#build-from-source) in the meantime.

2. **Choose a model.** The welcome screen offers two paths:
   - **Local:** install `llama.cpp` in one click (your GPU is detected automatically), then download a GGUF model from the built-in Hugging Face browser or reuse one you already have.
   - **API:** open **Settings → APIs / Cloud**, pick a provider, paste your key or server URL, and load its models.
3. **Start working.** Open **Agent Mode** (`Ctrl+1`) to work on a project, or **Workflow Studio** (`Ctrl+2`) and press **+** to create a workflow.

> **Windows:** check the digital signature of the installer you download. Unsigned builds can trigger SmartScreen warnings or be blocked by Smart App Control on Windows 11.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/agent-mode.jpg" alt="Agent Mode with a project, a model and a task in the composer" /></td>
    <td width="50%"><img src="docs/screenshots/new-workflow.jpg" alt="New workflow dialog: describe it, start from a template, or create a basic workflow" /></td>
  </tr>
  <tr>
    <td align="center"><sub>Agent Mode</sub></td>
    <td align="center"><sub>Creating a workflow</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/workflow-designer.jpg" alt="Workflow Designer panel with Create, Review and Improve actions" /></td>
    <td width="50%"><img src="docs/screenshots/workflow-studio-light.jpg" alt="Workflow Studio in the light theme" /></td>
  </tr>
  <tr>
    <td align="center"><sub>Workflow Designer</sub></td>
    <td align="center"><sub>Light theme</sub></td>
  </tr>
</table>

## Agent Mode

A workspace for longer coding and research tasks.

- **Project context:** file tree, live Git diff, pinned files, attachments and screenshots, and a context meter that shows how much of the model's window is in use. Older turns are compacted automatically to stay within it.
- **Shared browser:** a Chrome DevTools Protocol browser built in Rust, with tabs and an address bar. You and the agent use the same profile, so you can sign in to a site and let the agent continue on that page.
- **Planning and verification:** a live task list, subagents that work in parallel, background processes, scheduled tasks, and questions back to you when something is unclear. The agent runs checks after its changes and records whether they passed; denied permissions and failing checks count as blockers, not as success.
- **Limits you control:** per-session caps on iterations, model calls (including subagents and reviews), recovery attempts and reviews per task.
- **Extensible:** global MCP servers, skills, and Markdown/HTML artifacts that persist with the session.

### Permission levels

| Level | Behaviour |
| :--- | :--- |
| **Read-only** | Inspects and searches; never edits files or runs commands. |
| **Ask** | Asks before every edit or command. *(default)* |
| **Auto** | An AI reviewer checks each command and asks you only when it looks risky. |
| **Turbo** | Runs edits and commands immediately. |

### Shell isolation

On Linux and macOS, commands run inside a sandbox (`bubblewrap` or `sandbox-exec`). Choose the policy in **Settings → General**:

- **Sandbox** *(default)* — commands can read the system and use the network, but can only write to the project, temporary folders and package caches. On Linux (`bubblewrap`), sensitive `$HOME` credential stores (`.ssh`, `.aws`, `.kube`, `.gnupg`, `.azure`, `.docker`, `.config/gcloud`, `.config/gh`, `.netrc`, `.git-credentials`, `.npmrc`, `.cargo/credentials*`, etc.) are masked automatically.
- **Strict** — system binaries only, no network and no home folder.
- **Host** — no sandbox.

The `LOORS_SHELL_ISOLATION` environment variable overrides this setting.

These controls make the agent easier to supervise; they do not guarantee that its changes are correct. Review the diff and the check results before you rely on them.

## Workflow Studio

A **workflow** is a saved graph you can run again (a `*.loors.json` file): a task, the steps that work on it, and the checks that decide whether to finish, retry or stop.

### Creating a workflow

Press **+** next to the workflow tabs and choose how to start:

- **Describe it** — write what you want; the Workflow Designer builds the graph in a new tab.
- **Start from a template** — each card shows the steps and what the workflow produces.
- **Basic workflow** — *Task → Agent → Output*, ready to edit.

The right panel then shows a **setup checklist** — project folder, task and model, editable in place — and **Run** tells you how many steps are still missing until everything is ready.

### Building on the canvas

- Click a node in the palette to add it **after the selected step**, already connected; drag it to place it anywhere.
- Hover a node and press its **+** to choose the next step from a searchable menu, or double-click empty canvas to add a node there.
- Use the toolbar under the canvas to zoom, fit the view, arrange the graph automatically, or dim resource connections.
- Edit any node in the **Inspector**, undo and redo changes, run from any node with **Run from here**, and keep several workflows open in tabs, running at the same time.

### Nodes

| Group | Nodes |
| :--- | :--- |
| **Essentials** | Task Input, Trigger (webhook, cron, interval, Telegram, email), Agent, Run Command, LLM Judge, LLM Router, Loop Guard, For Each, JSON Validator, Transform Data, Output |
| **Documents** | Read Document, Compare Documents, Create Excel, Create CSV, Create Word, Create PDF |
| **Context & resources** | Model (GGUF or API), Knowledge Search, State File, Workspace |
| **Advanced** | Condition, Human Gate, Git Snapshot, Context Compactor, HTTP Request, Email, Database, Notify, Skill, MCP Server, Parallel Branches, Agent Team, Subgraph |
| **Research** | Verifier (independent check that detects tampering and rule violations), Research Notebook, Knowledge Ingest, Python Kernel, Parallel Map, Select Result |
| **Custom** | Your own nodes, created from the palette |

Workflows can also set global run budgets (time and model calls), transform JSON with JSON Pointer paths, and write files with `{{run_id}}` in the path so each run keeps its own output.

### Templates

| Template | You provide | You get |
| :--- | :--- | :--- |
| **Fix a failing check** | A Git project, a bug description and a verification command | Check results and a Git diff to approve, after up to three repair attempts |
| **Invoices to Excel and PDF** | Invoice PDFs with selectable text and a tool-capable model | An Excel sheet with one row per file and a PDF with totals by currency and exceptions |
| **Inspect a binary** | A local PE, ELF or Mach-O file | A PDF inventory of format, architecture, sections, symbols and relevant strings |
| **Software studio** | A project folder, requirements in plain language and a test command | Spec, architecture and backlog in `docs/`, tests written first, code built by a team and checked by them, and a diff to approve; it pauses to ask you questions and to approve the design |
| **Research loop** | A question and a check an independent verifier can run | Parallel attempts that share one research notebook (claims, evidence, dead ends, scores); the loop stops when scores stall, and Run again continues the same notebook |

### Workflow Designer

The **Workflow Designer** tab next to the Inspector designs and edits workflows with you. It can inspect your workspace with read-only tools, propose a new workflow or a patch to the current one, and show each proposal as a list of changes that you apply — and undo — with one click.

## Models

### Local with `llama.cpp`

- One-click runtime install with GPU detection: **CUDA**, **Vulkan**, **Metal** or **CPU**. You can also point Loors at your own `llama-server` binary.
- Browse GGUF models on Hugging Face (trending, most downloaded, most liked, newest) and download the quantization that fits your hardware. Models already downloaded by LM Studio are detected.
- Tune context size, KV cache, GPU layers, temperature and compaction per model, and watch load and unload progress in VRAM.

### APIs

Streaming support for **OpenAI**, **Anthropic** (including extended thinking and tool use), **Google Gemini**, **GitHub Models / Copilot**, **OpenRouter**, **OpenCode**, **LM Studio** (`:1234`), **Ollama** (`:11434`) and any OpenAI- or Anthropic-compatible endpoint. Model lists are discovered automatically, and keys can reference environment variables as `${ENV_VAR}`.

## Headless CLI and web server

`loors-cli` shares the desktop app's Rust engine. Build it with `--no-default-features` to run it without Tauri, GTK or WebKitGTK. The capabilities below are listed under **Unreleased** in the [changelog](CHANGELOG.md). Build from this checkout or use Docker to try them. The [Headless and Enterprise Guide](docs/manual/16-headless-deployment.md) covers standalone release archives, signature verification and deployment.

| Use case | Command |
| :--- | :--- |
| Work on a project from a terminal | `agent` |
| Check a workflow before deploying | `validate` |
| Execute a workflow once in CI/CD | `run` |
| Keep one triggered workflow running | `up` |
| Host several triggered workflows in one process | `daemon` |
| Host the web panel, HTTP API and event stream | `serve` |

Use the Trigger node to set the schedule or event source and choose whether overlapping runs are skipped, queued or run in parallel. Run `validate --service` before deploying a triggered workflow.

```bash
# Run an agent in an isolated Git worktree with explicit loop/inference budgets
loors-cli agent --worktree --model /path/to/model.gguf --backend vulkan \
  --context 16384 --max-iterations 25 --max-inferences 60 "Fix the failing test"

# Validate a workflow (and its embedded trigger) in CI/CD before deploying
loors-cli validate ./hourly-audit.loors.json --service --json

# Run a workflow once, save output to a file, or stream JSONL events + token/cost usage
loors-cli run ./my-workflow.loors.json --workspace ./repo --prompt "Fix failing tests" --output ./report.md --quiet
loors-cli run ./my-workflow.loors.json --jsonl

# Keep a single self-contained workflow running via its embedded Trigger node (cron, webhook, Telegram, email)
loors-cli --data-dir /var/lib/loors up ./telegram-bot.loors.json --id tg-bot --health-port 7701

# Run multiple independent workflows asynchronously in one process (with /health and Prometheus /metrics)
loors-cli --data-dir /var/lib/loors daemon --dir ./workflows --health-host 127.0.0.1 --health-port 7701 --jsonl

# Serve the web panel, REST/RPC API, SSE stream, and /metrics with multi-token RBAC & JSONL audit logs
loors-cli serve --host 127.0.0.1 --port 7700 --tokens-file ./tokens.json --dist ./dist

# Inspect the installation
loors-cli status
loors-cli workflows
loors-cli models

# Check for a newer release, or download, verify and install it
loors-cli update --check
loors-cli update
```

- `agent` supports `--permission-mode <read_only|ask|auto_review|full_auto>`, `--session <id>` resume, `--reasoning`, `--max-iterations`, `--max-inferences`, `--timeout`, `--jsonl`, and `--worktree`.
- `--data-dir <dir>` (or `LOORS_DATA_DIR`) isolates workflows, sessions, trigger checkpoints, model profiles, and `audit.jsonl` per instance.
- `--backend` accepts `auto`, `cuda`, `vulkan`, `rocm`, `metal` or `cpu`. Use `cloud::provider::model` with `--model` (or `LOORS_MODEL`); standard provider env vars (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, etc.) are auto-detected.
- `run` also accepts `--model`, `--timeout <secs>`, `--max-llm-calls <n>`, `--on-human-gate <fail|approve|reject>`, and `-o/--output <file>`. `loors-cli help` lists every command and option.

| Exit code | Meaning |
| :--- | :--- |
| `0` | The workflow completed |
| `1` | The workflow failed, was blocked by `--on-human-gate=fail`, or the configuration is invalid |
| `2` | A run budget (`--timeout`, `--max-llm-calls`) or a Loop Guard was exhausted |
| `130` | Interrupted with `Ctrl+C` (`SIGINT`) or `SIGTERM`; active runs, `llama-server` and the browser are shut down cleanly |

### Docker

An optional multi-stage [Dockerfile](Dockerfile) (pure headless `loors-cli` + frontend `dist/`, non-root user `loors`, `/data` volume, healthcheck) and [docker-compose.yml](docker-compose.yml) are included for server deployments:

```bash
export LOORS_TOKEN="$(openssl rand -hex 32)"
export OPENAI_API_KEY="sk-..."

# Headless Web Panel + REST/RPC/SSE API + /metrics on 127.0.0.1:7700
docker compose up -d --build loors-server

# Also run all *.loors.json workflows in ./workflows/ asynchronously on 127.0.0.1:7701 (/health & /metrics)
docker compose --profile daemon up -d --build
```

For a shared deployment, use separate bearer tokens for each person or service and assign the minimum role they need. The `readonly` role can inspect status and metrics, `execute` can also stop runs and services, and `full` can start runs and access the full API. The server records protected requests in a JSONL audit log. See the [RBAC and audit setup](docs/manual/16-headless-deployment.md#multi-token-rbac---tokens-file).

Shell nodes in `linux-standard` mode require working unprivileged user namespaces inside the container. See the [deployment guide](docs/manual/16-headless-deployment.md#container-deployment-docker--compose) for a preflight check.

## Keyboard shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+1` / `Ctrl+2` | Agent Mode / Workflow Studio |
| `Ctrl+S` | Save the current workflow |
| `Ctrl+B` | Show or hide the left panel |
| `Ctrl+Shift+B` | Show or hide the right panel |
| `Ctrl+J` | Show or hide the workflow console |
| `Ctrl+Enter` | Build a described workflow in the **New workflow** dialog |

Use `Cmd` instead of `Ctrl` on macOS. Language (English or Spanish) and theme (dark, light or system) are in **Settings → General**.

## Build from source

### Desktop and web panel

Use **Node.js 20+** and stable **Rust**. For the desktop app, install the [Tauri v2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform.

```bash
npm ci
npm run tauri dev          # desktop app with hot reload

npm run build              # type-check and build the frontend into dist/
npm run tauri build        # native installer for your platform
```

### Headless CLI

Use stable **Rust** and a C compiler. On Debian or Ubuntu, install `pkg-config`, `libssl-dev` and `libdbus-1-dev`. Build the frontend separately with `npm run build` if you want to serve the web panel.

```bash
cargo build --locked --release --no-default-features --bin loors-cli --manifest-path src-tauri/Cargo.toml
cargo test --locked --no-default-features --manifest-path src-tauri/Cargo.toml --test cli_e2e
```

The executable is written to `src-tauri/target/release/` (`loors-cli.exe` on Windows). See [CONTRIBUTING.md](CONTRIBUTING.md) for the full test suite.

<details>
<summary><strong>Local model tool benchmark</strong></summary>

Measures how reliably a model uses the agent's tools. Set `LOORS_BENCH_MODEL` to an installed GGUF path, `cloud::ollama::<model-id>` or `cloud::lmstudio::<model-id>`, then run:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib local_model_tool_benchmark -- --ignored --nocapture
```

Each trial uses a fresh temporary workspace and the same prompt and limits for the standard, reduced and adaptive catalogs. The agent must read a file, change one setting and read it again to verify. The benchmark prints a JSON result per trial with the verified outcome, agent-reported status, tool errors, input tokens for the main loop, inference count including final review, and elapsed time. Score trials by the `completed` field.

| Variable | Purpose |
| :--- | :--- |
| `LOORS_BENCH_CONTEXT` | Context budget in tokens, to compare runtimes |
| `LOORS_BENCH_REPEATS` | Trials per tool set (default `3`) |
| `LOORS_BENCH_GPU_LAYERS` | Override GPU offload for GGUF runs |
| `LOORS_BENCH_TOOLS` | Compare all three catalogs by default (`compare`), or run only the adaptive catalog (`adaptive`) |

GGUF runs use the installed `llama.cpp` runtime; Ollama and LM Studio runs use the provider settings saved in Loors.

</details>

## Project layout

```text
loors/
├── src/                          React 19 + TypeScript UI (React Flow, Zustand)
│   ├── App.tsx                   Entry of the app shell
│   ├── app/                      Studio shell: state hook, rail, workspace, overlays
│   ├── components/               Agent Mode (agent/), Inspector, Models, Workflow Designer, Settings, dialogs
│   ├── lib/bridge.ts             Desktop (Tauri) / web (HTTP RPC) transport
│   ├── store/                    Zustand store, one slice per concern (canvas, runs, tabs, persistence)
│   ├── templates/workflows.ts    Built-in workflow templates
│   ├── types/workflow-contract.json  Node ports and resume policies shared by Studio, CLI and engine
│   └── i18n.ts                   English and Spanish strings
├── src-tauri/                    Rust backend (Tauri v2 desktop + pure headless CLI)
│   ├── src/
│   │   ├── agent_chat/           Agent loop, sub-agents, permissions, sessions, checkpoints
│   │   ├── architect/            Workflow Designer and its read-only workspace tools
│   │   ├── engine/               Workflow executor, gates, verifier, kernel, ingest, research store, swarm, data rules
│   │   ├── inference/            llama.cpp manager, cloud APIs, GGUF metadata, token/cost accounting
│   │   ├── runtime/, models/     GPU detection, llama.cpp installer, model files and downloads
│   │   ├── tools/                Files, shell sandbox, CDP browser, documents, web, background tasks
│   │   ├── triggers/             Webhook, cron, interval, Telegram, Slack and email services
│   │   ├── knowledge/, mcp/, db/ Local RAG, Model Context Protocol client, database connectors
│   │   ├── runstore/             SQLite run history, checkpoints, gates, trigger events
│   │   ├── headless/             CLI commands, HTTP/SSE server, RPC, RBAC, audit, Prometheus metrics
│   │   ├── desktop.rs            Desktop Tauri commands & window setup (`desktop` feature)
│   │   └── bin/loors-cli.rs      Headless CLI entry point
│   └── tests/cli_e2e.rs          Subprocess E2E tests for `loors-cli`
├── docs/manual/                  The Loors Manual (also built into the Workflow Designer)
├── docs/architecture.md          Code map for contributors
├── Dockerfile                    Multi-stage pure headless container build
├── docker-compose.yml            Reference headless server + daemon stack
└── .github/workflows/            CI (desktop + headless) and signed multi-platform releases
```

## Contributing and security

- Read the [Manual](docs/manual/README.md) for how everything works.
- Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md).
- Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).
- See [CHANGELOG.md](CHANGELOG.md) for what changed in each release.

## Support Loors

Loors is an independent project. If it helps you build software, automate work or run AI on your own hardware, you can fund its development — local model support, agent reliability, cross-platform testing and documentation — through [**GitHub Sponsors**](https://github.com/sponsors/IonAlfaro).

Starring the repository, reporting bugs and sharing Loors help too. Thank you!

## License

Loors is **source-available** under the [Functional Source License 1.1, MIT Future License (FSL-1.1-MIT)](LICENSE). You may use, modify, self-host and redistribute it for any purpose that does not compete with Loors, including internal business use, education, research and professional services. Each version also becomes available under the MIT License two years after its release. The [LICENSE](LICENSE) file is the governing text.
