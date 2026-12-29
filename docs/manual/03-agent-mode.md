# 3. Agent Mode

Agent Mode is a workspace for longer coding and research tasks: you chat with an agent that can read, edit, search, run commands and browse, inside a project folder you choose.

## What you see

- **Project context**: file tree, live Git diff, pinned files, attachments and screenshots, and a **context meter** showing how much of the model's window is used. Older turns are compacted automatically to stay inside it.
- **Shared browser**: a Chrome DevTools Protocol browser built in Rust, with tabs and an address bar. You and the agent share the profile, so you can sign in and let the agent continue.
- **Planning and verification**: a live task list, subagents working in parallel, background processes, scheduled tasks and questions back to you. When a background command ends, the agent is told and continues on its own, even if its turn had finished (at most 10 times in a row without a message from you; **Stop** ends the commands). The **Terminals** tab of the project panel shows each command and its output. A command runs for at most 6 hours and only while Loors is open. The agent runs checks after changes and records whether they passed. Denied permissions and failing checks count as blockers, not as success.
- **Sessions**: saved under `agent_sessions/` and resumable (`loors agent --session <id>`).

## Closing the web panel

In the web panel a turn runs on the server: you can close or reload the page and the agent goes on; open the panel again to follow it. Use **Stop** to end it.

## Dictation

The microphone button next to **Send**, here and in the Workflow Designer, writes what you say. Press it, speak, and press it again: the text appears at the cursor, for you to check before sending. The cross discards the recording. A recording lasts five minutes at most.

It recognises the language by itself and runs on the machine where Loors runs, with the llama.cpp engine: your voice is not sent to any other service, and the recording is not kept. The first time it offers to download the speech model (Qwen3-ASR 0.6B, 1 GB). It uses the processor, so the chat model stays loaded on the GPU. To free the space, delete it in **Settings → Local models**.

In the web panel the audio goes to your Loors server, and browsers only allow the microphone over HTTPS or on `localhost`.

## Limits you control

Per-session caps on iterations, model calls (including subagents and reviews), recovery attempts and reviews per task. From the CLI: `--max-iterations` (1–200), `--max-inferences` (1–1000), `--timeout`.

## Permission levels

| Level | Behaviour |
| :--- | :--- |
| **Read-only** | Inspects and searches; never edits or runs commands |
| **Ask** *(default)* | Asks before every edit or command |
| **Auto** | An AI reviewer checks each command and asks only when it looks risky |
| **Turbo** | Runs edits and commands immediately |

CLI names: `read_only`, `ask`, `auto_review`, `full_auto` (`--permission-mode`).

## Tools

Files (`list_files`, `find_files`, `read_file`, `compare_documents`, `edit_file`, `write_file`, `delete_file`), search and code structure (`grep_search`, `code_symbols`), execution and Git (`run_cmd`, `git_diff`, `git_log`), analysis (`binary_inspect`, `debug_crash`, `differential_test`), web (`web_search`, `fetch_url`, `browser_action`) and data/containers (`sql_query`, `docker_exec`). Workflow agents (not Agent Mode) can also use a research notebook, `research_record` and `research_recall` ([chapter 5](05-node-reference.md#research-notes)), and `python_exec`, Python in a session that keeps its variables ([chapter 5](05-node-reference.md#python-kernel)). In a workflow, an `agent` node gets only the tools you list for it: give each node the least it needs.

In the desktop app, **Settings → General → Agent web page requests** sets the User-Agent and the optional `Accept` and `Accept-Language` headers for `fetch_url`. These preferences apply to every site. If an older configuration includes another header, requests use the default Accept and language preferences until you save supported values.

## Shell isolation

Commands run in a sandbox on Linux (`bubblewrap`) and macOS (`sandbox-exec`). Choose in **Settings → General**, or with `LOORS_SHELL_ISOLATION`:

| Policy | Effect |
| :--- | :--- |
| **Sandbox** *(default)* | Reads the system, uses the network, writes only the project, temp folders and package caches. On Linux the credential stores in `$HOME` are masked (`.ssh`, `.aws`, `.kube`, `.gnupg`, `.azure`, `.docker`, `.config/gcloud`, `.config/gh`, `.netrc`, `.git-credentials`, `.npmrc`, `.cargo/credentials*`…) |
| **Strict** | System binaries only, no network, no home folder |
| **Host** | No sandbox |

On Windows, Settings explains how commands run and how to enable AppContainer isolation. `LOORS_SANDBOX_EXPOSE_HOME_SECRETS=1` turns off the Linux masking (avoid it).

## Extending the agent

- **MCP servers**: global ones in **Settings → MCP** or `mcp_servers.json`, local (command) or remote (URL) — see [Integrations](07-integrations.md#mcp).
- **Skills**: `SKILL.md` files that inject instructions or load on demand.
- **Artifacts**: Markdown/HTML outputs that persist with the session.

These controls make the agent easier to supervise; they do not guarantee its changes are correct. Review the diff and the check results.
