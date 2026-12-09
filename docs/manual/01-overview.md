# 1. Overview and architecture

## What Loors is

Loors runs AI-driven work in a controlled, repeatable way. You can:

- **Chat with an agent** that reads, edits and tests a project ([Agent Mode](03-agent-mode.md)).
- **Build workflows**: visual workflows made of steps (nodes) and checks that decide whether to finish, retry or stop ([Workflow Studio](04-workflow-studio.md)).
- **Run them anywhere**: on demand, from CI, on a schedule or event, or as a shared server for a team ([Getting started](02-getting-started.md)).
- **Keep people in the loop**: approvals, forms, escalation and an Inbox for non-technical operators ([Human gates](08-human-gates.md), [Operators](09-operators.md)).

Models can be local (`llama.cpp` on your own hardware) or cloud APIs. With a local model, inference stays on your machine; cloud inference and tools that call external services send data to those services.

## Editions

One Rust engine powers three ways of running Loors.

| Edition | What it is | Typical use |
| :--- | :--- | :--- |
| **Desktop** | Tauri app (Windows, macOS, Linux) with Agent Mode and Workflow Studio | Designing workflows, working on a project |
| **CLI** (`loors-cli`) | Headless binary built with `--no-default-features` (no GTK or WebKit) | CI, scripts, services, servers |
| **Server + web panel** | `loors-cli serve` hosting an HTTP/RPC API, an event stream, metrics and the React panel | A team: roles, Inbox, audit, observability |

The web panel adapts to the token's role: `execute` and `full` see the Studio; `readonly`, `approver` and `operator` see only the Inbox.

## Components

```text
┌──────────────────────────── React UI (src/) ────────────────────────────┐
│ Agent Mode · Workflow Studio · Inspector · Workflow Designer · Inbox · Settings│
└───────────────┬──────────────────────────────────────┬───────────────────┘
        Tauri commands (desktop)                HTTP /api/rpc/<cmd> + SSE (server)
┌───────────────┴──────────────────────────────────────┴───────────────────┐
│ Rust backend (src-tauri/src)                                              │
│  engine/      workflow executor, gates, SLA, approval links, validators,   │
│               templates, artifacts, effect policy, suites                 │
│  agent_chat/  agent loop, subagents, permissions, sessions                │
│  architect/   Workflow Designer + built-in manual                              │
│  inference/   llama.cpp manager, cloud APIs, usage and cost               │
│  tools/       files, shell sandbox, browser (CDP), documents, PDF pages   │
│  triggers/    cron, interval, webhook, Telegram, e-mail, Slack            │
│  knowledge/   local RAG and external search                               │
│  mcp/ connections.rs email.rs pii.rs runstore.rs operator.rs headless.rs  │
└───────────────────────────────────────────────────────────────────────────┘
```

Key ideas:

- **The engine runs a graph.** Each node has input and output *ports*; edges connect them. Cycles are allowed, which is how "retry until the check passes" works; a Loop Guard bounds them.
- **State is durable.** Run history, checkpoints, human gates and trigger events live in a SQLite database (`loors.db`), so a restart does not lose work ([Testing and operations](11-testing-and-operations.md)).
- **Everything outward goes through guards**: SSRF checks, allow-lists, redaction of personal data, sandboxed shells, role checks and an audit log ([Security and privacy](12-security-and-privacy.md)).

## The data directory

All state lives in one folder: `--data-dir`, or `LOORS_DATA_DIR`, or the user data folder (`%LOCALAPPDATA%\loors`, `~/.local/share/loors`, `~/Library/Application Support/loors`). One server per company means one data directory per deployment; back it up and protect it like the audit logs.

| Path | Contents |
| :--- | :--- |
| `workflows/*.loors.json` | The workflow library (also what `daemon` and the Inbox read) |
| `loors.db` | Run history, checkpoints, gates, trigger queue, usage, budgets, link use |
| `audit.jsonl` | Audit log of protected requests (rotated at 10 MiB) |
| `gate_decisions.jsonl` | Audit log of every human-gate outcome |
| `runs/<run id>/artifacts/` | Result files kept from a run |
| `connections.json` | OAuth connections (no secrets inside) |
| `rag-collections.json` | External search collections declared by the administrator |
| `mcp_servers.json` | Global MCP servers |
| `agent_sessions/` | Saved Agent Mode sessions |
| `providers.json` | Cloud provider settings |

See the [Configuration reference](13-configuration-reference.md) for every file and variable.

## Glossary

| Term | Meaning |
| :--- | :--- |
| **Workflow** | A saved graph (`*.loors.json`): a task, the steps (nodes) that work on it and the checks that decide whether to finish, retry or stop. Also called an *agent harness* |
| **Node** | One step. `kind` says what it does (`agent`, `shell`, `human_gate`…) |
| **Port / edge** | Connection points and the links between them (`exec`, `ok`, `error`, `model_ref`…) |
| **Run** | One execution of a workflow, with an id, a status and a history |
| **Checkpoint** | State saved after each node so a run can resume or replay |
| **Human gate** | A node that waits for a person to approve or reject |
| **Four eyes** | The person who started a run cannot decide its gate |
| **Operator** | A role that launches published workflows and decides gates, nothing else |
| **Published workflow** | A workflow marked `publishedForOperators` on its entry node |
| **Connection** | A named OAuth client Loors uses to call an API |
| **Effect** | Anything a node does outside the run: model call, shell, HTTP, e-mail, database write |
| **Fixture / cassette** | A canned answer for an effect in tests, and a recording of such answers |
| **Collection** | An administrator-declared external search index |
| **Principal** | Who is acting: a token id, `studio:<user>`, `link:<address>`, `webhook`, `local` |
