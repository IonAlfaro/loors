<div align="center">
  <img src="docs/logo.png" alt="Loors logo" width="80" height="80" />
  <h1>Loors</h1>
  <p><strong>A local-first desktop studio for AI agents and repeatable agent workflows.</strong></p>
  <p>
    Work with a coding agent on your projects, turn the tasks you repeat into visual <em>harnesses</em> that loop until the job is done,
    and run them on your own hardware with embedded <code>llama.cpp</code> — or with the cloud models you already use.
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
    <a href="#harness-studio">Harness Studio</a> ·
    <a href="#models">Models</a> ·
    <a href="#headless-cli-and-web-server">CLI &amp; server</a> ·
    <a href="#build-from-source">Build from source</a> ·
    <a href="#support-loors">Support</a>
  </p>
</div>

<p align="center">
  <img src="docs/screenshots/harness-studio.jpg" alt="Harness Studio: node palette, a fix-the-tests loop on the canvas, and the setup checklist" width="100%" />
</p>

## What Loors does

| | |
| :--- | :--- |
| **Agent Mode** | Chat with an agent that reads, edits and tests your project, with file tree, live Git diff, a browser you share with the agent, subagents and four permission levels. |
| **Harness Studio** | Build workflows on a visual canvas — *Coder → Tests → Judge → Loop Guard → Done* — that retry until a check passes, then run them again with one click. |
| **AI Architect** | Describe a workflow in plain language and get a harness, or ask for a review of the one you have. You see every proposed change before it is applied. |
| **Your models** | Local GGUF models on an embedded `llama.cpp` (CUDA, Vulkan, Metal or CPU), or OpenAI, Anthropic, Gemini, GitHub Models, OpenRouter, LM Studio, Ollama and custom endpoints. |
| **Headless** | `loors-cli` runs agents and harnesses from a terminal, CI or cron, and can serve the full web panel over HTTP. |

Loors is local-first: with a local model, prompts and files stay on your machine. Cloud providers and web tools are optional, and using them sends data to those services.

## Get started

1. **Install** the latest release for your system from [GitHub Releases](https://github.com/IonAlfaro/loors/releases/latest):

   | System | File |
   | :--- | :--- |
   | Windows | `Loors_*_x64-setup.exe` or `.msi` |
   | macOS (Apple silicon) | `Loors_*_aarch64.dmg` |
   | Linux | `Loors_*.AppImage` or `.deb` |

2. **Choose a model.** The welcome screen offers two paths:
   - **Local:** install `llama.cpp` in one click (your GPU is detected automatically), then download a GGUF model from the built-in Hugging Face browser or reuse one you already have.
   - **API:** open **Settings → APIs / Cloud**, pick a provider, paste your key or server URL, and load its models.
3. **Start working.** Open **Agent Mode** (`Ctrl+1`) to work on a project, or **Harness Studio** (`Ctrl+2`) and press **+** to create a harness.

> **Windows:** check the digital signature of the installer you download. Unsigned builds can trigger SmartScreen warnings or be blocked by Smart App Control on Windows 11.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/agent-mode.jpg" alt="Agent Mode with a project, a model and a task in the composer" /></td>
    <td width="50%"><img src="docs/screenshots/new-harness.jpg" alt="New harness dialog: describe it, start from a template, or create a basic harness" /></td>
  </tr>
  <tr>
    <td align="center"><sub>Agent Mode</sub></td>
    <td align="center"><sub>Creating a harness</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/ai-architect.jpg" alt="AI Architect panel with suggested starting points" /></td>
    <td width="50%"><img src="docs/screenshots/harness-studio-light.jpg" alt="Harness Studio in the light theme" /></td>
  </tr>
  <tr>
    <td align="center"><sub>AI Architect</sub></td>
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

- **Sandbox** *(default)* — commands can read the system and your home folder and use the network, but can only write to the project, temporary folders and package caches.
- **Strict** — system binaries only, no network and no home folder.
- **Host** — no sandbox.

The `LOORS_SHELL_ISOLATION` environment variable overrides this setting.

These controls make the agent easier to supervise; they do not guarantee that its changes are correct. Review the diff and the check results before you rely on them.

## Harness Studio

A harness is a workflow you can run again: a task, the steps that work on it, and the checks that decide whether to finish, retry or stop.

### Creating a harness

Press **+** next to the harness tabs and choose how to start:

- **Describe it** — write what you want; the AI Architect builds the graph in a new tab.
- **Start from a template** — each card shows the steps and what the harness produces.
- **Basic harness** — *Task → Agent → Output*, ready to edit.

The right panel then shows a **setup checklist** — project folder, task and model, editable in place — and **Run** tells you how many steps are still missing until everything is ready.

### Building on the canvas

- Click a node in the palette to add it **after the selected step**, already connected; drag it to place it anywhere.
- Hover a node and press its **+** to choose the next step from a searchable menu, or double-click empty canvas to add a node there.
- Use the toolbar under the canvas to zoom, fit the view, arrange the graph automatically, or dim resource connections.
- Edit any node in the **Inspector**, undo and redo changes, run from any node with **Run from here**, and keep several harnesses open in tabs, running at the same time.

### Nodes

| Group | Nodes |
| :--- | :--- |
| **Essentials** | Task Input, Trigger (webhook, cron, Telegram), Agent, Shell / Test, LLM Judge / Router, Loop Guard, For Each, JSON Validator, Transform Data, Output |
| **Documents** | Read Document, Create Excel, Create CSV, Create Word, Create PDF |
| **Context & resources** | Model (GGUF or API), Knowledge / RAG, Memory / State File, Workspace |
| **Advanced** | Condition, Human Gate, Git Checkpoint, Context Compactor, HTTP Request, Notify, Skill, MCP Server, Parallel Fan-Out, Swarm, Subgraph |
| **Custom** | Your own nodes, created from the palette |

Harnesses can also set global run budgets (time and model calls), transform JSON with JSON Pointer paths, and write files with `{{run_id}}` in the path so each run keeps its own output.

### Templates

| Template | You provide | You get |
| :--- | :--- | :--- |
| **Fix a failing check** | A Git project, a bug description and a verification command | Check results and a Git diff to approve, after up to three repair attempts |
| **Invoices to Excel and PDF** | Invoice PDFs with selectable text and a tool-capable model | An Excel sheet with one row per file and a PDF with totals by currency and exceptions |
| **Inspect a binary** | A local PE, ELF or Mach-O file | A PDF inventory of format, architecture, sections, symbols and relevant strings |
| **Review a repository with a swarm** | A repository and an optional focus area | A prioritised PDF report with file references and the swarm board transcript |

### AI Architect

The **AI Architect** tab next to the Inspector designs and edits harnesses with you. It can inspect your workspace with read-only tools, propose a new harness or a patch to the current one, and show each proposal as a list of changes that you apply — and undo — with one click.

## Models

### Local with `llama.cpp`

- One-click runtime install with GPU detection: **CUDA**, **Vulkan**, **Metal** or **CPU**. You can also point Loors at your own `llama-server` binary.
- Browse GGUF models on Hugging Face (trending, most downloaded, most liked, newest) and download the quantization that fits your hardware. Models already downloaded by LM Studio are detected.
- Tune context size, KV cache, GPU layers, temperature and compaction per model, and watch load and unload progress in VRAM.

### APIs

Streaming support for **OpenAI**, **Anthropic** (including extended thinking and tool use), **Google Gemini**, **GitHub Models / Copilot**, **OpenRouter**, **OpenCode**, **LM Studio** (`:1234`), **Ollama** (`:11434`) and any OpenAI- or Anthropic-compatible endpoint. Model lists are discovered automatically, and keys can reference environment variables as `${ENV_VAR}`.

## Headless CLI and web server

`loors-cli` shares the desktop app's Rust engine. Use it over SSH, in CI/CD or from cron.

```bash
# Run an agent in an isolated Git worktree with a local model on Vulkan
loors-cli agent --worktree --model /path/to/model.gguf --backend vulkan --context 16384 "Fix the failing test"

# Run a harness once, with overrides and structured JSONL events
loors-cli run ./my-harness.loors.json --workspace ./repo --prompt "Fix failing tests" --jsonl

# Print only the final output, for pipes
loors-cli run ./my-harness.loors.json --quiet

# Serve the web panel on localhost (default port 7700)
loors-cli serve

# Serve on the network; a Bearer token is required off localhost
loors-cli serve --host 0.0.0.0 --port 7700 --token "$LOORS_TOKEN"

# Inspect the installation
loors-cli status
loors-cli workflows
loors-cli models
```

- `agent` asks before running commands or editing files, prints the session ID, and saves the conversation so you can continue it in the desktop app. With `--worktree`, it works in a new worktree created from the committed `HEAD` and leaves it in place for review.
- `--backend` accepts `auto`, `cuda`, `vulkan`, `metal` or `cpu`. Use `cloud::provider::model` with `--model` for an API model, or set `LOORS_MODEL` to reuse one.
- `run` also accepts `--model`, `--timeout <secs>` and `--max-llm-calls <n>`. `loors-cli help` lists every command and option.

| Exit code | Meaning |
| :--- | :--- |
| `0` | The harness completed |
| `1` | The harness failed, or the configuration is invalid |
| `2` | A run budget (`--timeout`, `--max-llm-calls`) or a Loop Guard was exhausted |
| `130` | Interrupted with `Ctrl+C`; `llama-server` and the browser are shut down cleanly |

## Keyboard shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+1` / `Ctrl+2` | Agent Mode / Harness Studio |
| `Ctrl+S` | Save the current harness |
| `Ctrl+B` | Show or hide the left panel |
| `Ctrl+Shift+B` | Show or hide the right panel |
| `Ctrl+J` | Show or hide the harness console |
| `Ctrl+Enter` | Build a described harness in the **New harness** dialog |

Use `Cmd` instead of `Ctrl` on macOS. Language (English or Spanish) and theme (dark, light or system) are in **Settings → General**.

## Build from source

You need **Node.js 20+**, a stable **Rust** toolchain and the [Tauri v2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform.

```bash
npm ci
npm run tauri dev          # desktop app with hot reload

npm run build              # type-check and build the frontend into dist/
npm run tauri build        # native installer for your platform
cargo build --release --bin loors-cli --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml
```

<details>
<summary><strong>Local model tool benchmark</strong></summary>

Measures how reliably a model uses the agent's tools. Set `LOORS_BENCH_MODEL` to an installed GGUF path, `cloud::ollama::<model-id>` or `cloud::lmstudio::<model-id>`, then run:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib local_model_tool_benchmark -- --ignored --nocapture
```

Each trial uses a fresh temporary workspace: the agent must read a file, change one setting and read it again to verify. It runs once with the standard tools and once with only `read_file` and `edit_file`, and prints a JSON result per trial with completion, tool errors, estimated input tokens and wall-clock time. Score trials by the `completed` field.

| Variable | Purpose |
| :--- | :--- |
| `LOORS_BENCH_CONTEXT` | Context budget in tokens, to compare runtimes |
| `LOORS_BENCH_REPEATS` | Trials per tool set (default `3`) |
| `LOORS_BENCH_GPU_LAYERS` | Override GPU offload for GGUF runs |
| `LOORS_BENCH_TOOLS=adaptive` | Use Agent Mode's adaptive tool selection; the agent must also load and use `find_files` |

GGUF runs use the installed `llama.cpp` runtime; Ollama and LM Studio runs use the provider settings saved in Loors.

</details>

## Project layout

```text
loors/
├── src/                          React 19 + TypeScript UI (React Flow, Zustand)
│   ├── App.tsx                   App shell, harness canvas and run controls
│   ├── components/               Agent Mode, Inspector, AI Architect, Settings, dialogs
│   ├── lib/                      Desktop/web transport, theme, harness readiness
│   ├── store/useGraphStore.ts    Canvas, tabs, models and settings state
│   ├── templates/harnesses.ts    Built-in harness templates
│   └── i18n.ts                   English and Spanish strings
├── src-tauri/src/                Rust backend (Tauri v2)
│   ├── agent_chat/               Agent loop, subagents, permissions, artifacts
│   ├── architect/                AI Architect and its read-only workspace tools
│   ├── engine/                   Harness executor, judges, loops, RAG, swarm
│   ├── inference/                llama.cpp manager and streaming API clients
│   ├── runtime/                  GPU detection and llama.cpp installer
│   ├── tools/                    Files, shell sandbox, CDP browser, background tasks
│   ├── triggers/                 Webhook, cron and Telegram triggers
│   ├── mcp/                      Model Context Protocol client
│   ├── headless.rs               HTTP/SSE server and CLI runner
│   └── bin/loors-cli.rs          Headless CLI entry point
└── .github/workflows/            CI and multi-platform releases
```

## Contributing and security

- Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md).
- Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).
- See [CHANGELOG.md](CHANGELOG.md) for what changed in each release.

## Support Loors

Loors is an independent project. If it helps you build software, automate work or run AI on your own hardware, you can fund its development — local model support, agent reliability, cross-platform testing and documentation — through [**GitHub Sponsors**](https://github.com/sponsors/IonAlfaro).

Starring the repository, reporting bugs and sharing Loors help too. Thank you!

## License

Loors is **source-available** under the [Functional Source License 1.1, MIT Future License (FSL-1.1-MIT)](LICENSE). You may use, modify, self-host and redistribute it for any purpose that does not compete with Loors, including internal business use, education, research and professional services. Each version also becomes available under the MIT License two years after its release. The [LICENSE](LICENSE) file is the governing text.
