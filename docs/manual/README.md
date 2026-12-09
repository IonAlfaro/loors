# Loors Manual

Loors is a local-first platform for AI agents and repeatable workflows (agent harnesses). This manual explains how every part works and how to configure it. It is written for three readers:

| You are… | Start with |
| :--- | :--- |
| **A user or builder** who designs workflows | [Getting started](02-getting-started.md), [Workflow Studio](04-workflow-studio.md), [Node reference](05-node-reference.md) |
| **An administrator** who deploys and secures a server | [Getting started](02-getting-started.md), [Configuration reference](13-configuration-reference.md), [Security and privacy](12-security-and-privacy.md), [Headless and enterprise guide](16-headless-deployment.md) |
| **An operator** who launches work and approves requests | [Operators and the Inbox](09-operators.md), [Human gates](08-human-gates.md) |

## Chapters

| # | Chapter | What it covers |
| :-- | :--- | :--- |
| 1 | [Overview and architecture](01-overview.md) | Editions, components, data directory, glossary |
| 2 | [Getting started](02-getting-started.md) | Installing the desktop app, the CLI, the web panel and Docker; your first workflow |
| 3 | [Agent Mode](03-agent-mode.md) | The coding and research agent, permissions, shell isolation |
| 4 | [Workflow Studio](04-workflow-studio.md) | The canvas, running, templates, variables, budgets |
| 5 | [Node reference](05-node-reference.md) | Every node: ports, settings, outputs |
| 6 | [Models and providers](06-models-and-providers.md) | Local `llama.cpp`, cloud APIs, fallbacks, structured output |
| 7 | [Integrations](07-integrations.md) | OAuth connections, MCP, e-mail, Slack, Telegram, webhooks, databases, HTTP |
| 8 | [Human gates](08-human-gates.md) | Approvals, forms, four eyes, service levels, approval links |
| 9 | [Operators and the Inbox](09-operators.md) | Roles, publishing workflows, launching, result files |
| 10 | [Documents and data](10-documents-and-data.md) | Reading, templates, PDF pages, value checks, knowledge and external search |
| 11 | [Testing and operations](11-testing-and-operations.md) | `test` / `dry-run`, run history, resume and replay, budgets, metrics, tracing |
| 12 | [Security and privacy](12-security-and-privacy.md) | Threat model, controls, hardening checklist |
| 13 | [Configuration reference](13-configuration-reference.md) | Every file, folder and environment variable |
| 14 | [Troubleshooting](14-troubleshooting.md) | Symptoms, causes and fixes |
| 15 | [Feature map](15-feature-map.md) | Every capability: where to find it, how to enable it, known limits |
| 16 | [Headless and enterprise deployment](16-headless-deployment.md) | CLI commands, access control, monitoring and container deployment |
| 17 | [Release signing](17-release-signing.md) | Maintainer setup, signed installers and verification |

## Conventions

- **Settings** are written as they appear in the workflow file (`camelCase`), for example `timeoutMinutes`. The Inspector shows a friendly label for each; the chapter tells you which.
- `${NAME}` in a setting means "read this from the environment variable `NAME`". Secrets belong there, never in a workflow file.
- "Desktop" means the Tauri app; "server" means `loors-cli serve` plus the web panel; "headless" means any run without the desktop window.
- Roles, from lowest to highest: `readonly`, `approver`, `operator`, `execute`, `full`.

## Getting help from the Workflow Designer

The Workflow Designer has this manual built in. Ask it things like "how do I make a gate escalate after two hours?" or "which node fills a Word template?" and it reads the relevant chapter before answering.
