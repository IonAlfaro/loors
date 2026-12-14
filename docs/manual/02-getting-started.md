# 2. Getting started

## Desktop app

1. Download the installer for your system from the GitHub Releases page (Windows `.exe`, Linux `.AppImage`/`.deb`/`.rpm`; macOS builds are not published: the app is not signed or notarized by Apple, so see the macOS note in the README for how to open one you built or downloaded as a workflow artifact). Verify the signature; unsigned builds can trigger SmartScreen on Windows.
2. On the welcome screen choose a model:
   - **Local**: install `llama.cpp` in one click (the GPU is detected), then download a GGUF model or reuse one you have.
   - **API**: **Settings → Providers**, pick a provider, paste a key or server URL and load its models. A key can be `${ENV_VAR}`.
3. Open **Agent Mode** (`Ctrl+1`) or **Workflow Studio** (`Ctrl+2`).

Language (English or Spanish) and theme are in **Settings → General**. Settings tabs: General; under Models, Local models, Providers and Local engine; MCP Servers; Updates.

## Your first workflow

1. In Workflow Studio press **+** and choose **Describe it**, **Start from a template** or **Basic workflow** (*Task → Agent → Output*).
2. In the right panel fill the setup checklist: project folder, task and model.
3. Press **Run**. The console (`Ctrl+J`) shows each step; the Inspector shows each node's settings.
4. Save with `Ctrl+S`. Saved workflows go to the library (`workflows/`).

Ask the **Workflow Designer** tab to build or review a workflow for you; it shows each change before you apply it.

## The CLI

Build (stable Rust and a C compiler; on Debian install `pkg-config libssl-dev libdbus-1-dev`):

```powershell
cargo build --locked --release --no-default-features --bin loors-cli --manifest-path src-tauri/Cargo.toml
```

Everyday commands:

| Command | Purpose |
| :--- | :--- |
| `loors-cli validate <file> [--service] [--json]` | Check a workflow before deploying |
| `loors-cli run <file> [--workspace --prompt --model --timeout --max-llm-calls --on-human-gate --output --jsonl]` | Run once (CI) |
| `loors-cli agent "<task>"` | Agent turn from a terminal |
| `loors-cli up <file>` / `daemon --dir <dir>` | Keep triggered workflows running |
| `loors-cli serve` | Web panel, API, events, metrics |
| `loors-cli test <suite>` / `dry-run <file>` | Test without real effects ([chapter 11](11-testing-and-operations.md)) |
| `loors-cli status` / `workflows` / `models` | Inspect the installation |
| `loors-cli update [--check]` | Check for a newer release; without `--check`, download, verify (signature and SHA-256) and install it |

Exit codes: `0` completed, `1` failed or invalid or blocked by a gate policy, `2` a budget or Loop Guard was exhausted, `130` interrupted. `--data-dir <dir>` isolates all state. Full detail: [Headless guide, Commands](16-headless-deployment.md#commands).

## A shared server

```powershell
$env:LOORS_TOKENS_FILE = "C:\loors\tokens.json"
loors-cli serve --host 0.0.0.0 --port 7700 --dist .\dist
```

1. Put the server behind your internal network or VPN and, ideally, a reverse proxy with TLS.
2. Write a tokens file (a regular file, permissions `600`) with one entry per person or service and the least role they need:

```json
{ "tokens": [
  { "id": "ana",  "token": "${ANA_TOKEN}",  "role": "operator" },
  { "id": "ops",  "token": "${OPS_TOKEN}",  "role": "execute"  },
  { "id": "boss", "token": "${BOSS_TOKEN}", "role": "full"     } ] }
```

3. Open `http://host:7700/`, paste a token. Operators land in the Inbox; builders land in the Studio.
4. Set `LOORS_PUBLIC_URL` and `LOORS_APPROVAL_LINK_SECRET` if people will approve from e-mail links ([chapter 8](08-human-gates.md)).

Roles and what each can do: [chapter 9](09-operators.md#roles). Hardening: [chapter 12](12-security-and-privacy.md).

## Docker

```powershell
$env:LOORS_TOKEN = (-join ((1..32) | ForEach-Object { '{0:x}' -f (Get-Random -Max 16) }))
docker compose -f docker/docker-compose.yml up -d --build loors-server
docker compose -f docker/docker-compose.yml --profile daemon up -d --build   # also run ./workflows/*.loors.json
```

The image is non-root, keeps state in the `/data` volume, includes `poppler-utils` for PDF pages and a `/api/health` healthcheck. Shell nodes in `linux-standard` mode need unprivileged user namespaces; see the [deployment preflight](16-headless-deployment.md#container-deployment-docker--compose).

## Build the desktop app from source

Node.js 20+ and stable Rust, plus the Tauri v2 prerequisites.

```powershell
npm ci
npm run tauri dev      # hot reload
npm run build          # type-check + frontend into dist/
npm run tauri build    # installer
```

## Keyboard shortcuts

`Ctrl+1` Agent Mode · `Ctrl+2` Workflow Studio · `Ctrl+S` save · `Ctrl+B` / `Ctrl+Shift+B` left / right panel · `Ctrl+J` console · `Ctrl+Enter` build a described workflow. Use `Cmd` on macOS.
