<div align="center">
  <h1><img src="docs/logo.svg" alt="Loors" width="420" /></h1>
  <p><strong>Local-first AI agents and repeatable workflows.</strong><br />
  A desktop studio, a command line and a self-hosted web panel, on your models or a provider's.</p>
  <p>
    <a href="https://github.com/IonAlfaro/loors/releases/latest"><img src="https://img.shields.io/github/v/release/IonAlfaro/loors?label=release&color=9a58e0" alt="Latest release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-FSL--1.1--MIT-555" alt="FSL-1.1-MIT license" /></a>
  </p>
  <p>
    <a href="#install">Install</a> ·
    <a href="docs/manual/README.md">Manual</a> ·
    <a href="docs/CHANGELOG.md">Changelog</a> ·
    <a href="https://github.com/IonAlfaro/loors/issues/new/choose">Report a problem</a>
  </p>
</div>

<p align="center">
  <img src="docs/screenshots/workflow-studio.jpg" alt="Workflow Studio: a loop that edits code, runs the tests and retries until they pass" width="100%" />
</p>

## What it does

- **Agent Mode.** An agent that reads, edits and tests your project, with a live diff, a shared browser, subagents, background commands and four permission levels. When it finishes, Loors runs the project's own tests and shows the real result, and can undo work that does not pass and try again.
- **Workflow Studio.** Visual workflows with checks and retry limits: run them until the tests pass, then run them again with one click. Describe one in plain language and the Workflow Designer builds it.
- **Your models.** GGUF models on an embedded `llama.cpp` (CUDA, Vulkan, Metal or CPU), or OpenAI, Anthropic, Gemini, GitHub Models, OpenRouter, LM Studio, Ollama and compatible endpoints.
- **Headless.** The same engine from a terminal, CI/CD or a server, triggered by cron, webhooks, Telegram or email.

With a local model, inference stays on your machine. Cloud models and tools that reach external services send data to them.

> [!NOTE]
> Loors is in **alpha**: expect rough edges and changes between releases.

## Install

**Linux (x86_64) and macOS (Apple Silicon)**

```bash
curl -fsSL https://github.com/IonAlfaro/loors/releases/latest/download/install.sh | sh
```

No root needed. Run it again to update, or append `-s -- --uninstall` after `sh` to remove the app and keep your data. On Linux it tells you if a system dependency is missing.

**Windows:** run `Loors_*_x64-setup.exe` from the [latest release](https://github.com/IonAlfaro/loors/releases/latest).

<details>
<summary>Unsigned build warnings</summary>

- **macOS:** the app is not notarized by Apple and has not been tested on real hardware. If you download it with a browser and macOS reports it as damaged, run `xattr -cr` on it.
- **Windows:** unsigned installers can trigger SmartScreen or be blocked by Smart App Control.

</details>

Then pick a model (a local GGUF or a provider key). Open **Agent Mode** (`Ctrl+1`), create a workflow with **+**, or open the **Workflows** library (`Ctrl+2`). See [Getting started](docs/manual/02-getting-started.md).

## Command line

```bash
loors agent --model /path/to/model.gguf "Fix the failing test"   # work on a project
loors agent --model /path/to/model.gguf                         # open a terminal conversation
loors acp                                                     # start an ACP editor adapter
loors run ./workflow.loors.json --workspace ./repo               # run once, e.g. in CI
loors daemon --dir ./workflows                                   # host triggered workflows
loors serve --port 7700                                          # HTTP API
```

`loors help` lists every command. The web panel needs the built frontend: `npm run build`, then `loors serve --dist ./dist`. For Docker, access roles and audit logs, see [Headless deployment](docs/manual/16-headless-deployment.md).

## Safety

Commands run in a sandbox on Linux and macOS, and on Windows if you turn it on, and you choose how much the agent may do without asking. This makes it easier to supervise, not necessarily correct: review the diff and the check results. See [Security and privacy](docs/manual/12-security-and-privacy.md).

## Development

Needs Node.js 20+, stable Rust and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

```bash
npm ci
npm run tauri dev
```

[Contributing](.github/CONTRIBUTING.md) · [Architecture](docs/architecture.md) · [Security policy](.github/SECURITY.md) · [Code of conduct](.github/CODE_OF_CONDUCT.md)

## Support

Loors is an independent project. You can fund it through [GitHub Sponsors](https://github.com/sponsors/IonAlfaro), or help by starring it and reporting bugs.

## License

Source-available under [FSL-1.1-MIT](LICENSE): use, modify and self-host it for anything that does not compete with Loors. Each version becomes MIT two years after its release.
