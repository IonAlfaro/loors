# 3. Agent Mode

Agent Mode is a workspace for longer coding and research tasks: you chat with an agent that can read, edit, search, run commands and browse, inside a project folder you choose.

## What you see

- **Project context**: file tree, live Git diff, pinned files, attachments and screenshots, and a **context meter** showing how much of the model's window is used. Older turns are compacted automatically to stay inside it.
- **Shared browser**: a Chrome DevTools Protocol browser built in Rust, with tabs and an address bar. You and the agent share the profile, so you can sign in and let the agent continue.
- **Planning and verification**: a live task list, subagents working in parallel, background processes, scheduled tasks and questions back to you. When a background command ends, the agent is told and continues on its own, even if its turn had finished (at most 10 times in a row without a message from you; **Stop** ends the commands). The **Terminals** tab of the project panel shows each command and its output. A command runs for at most 6 hours and only while Loors is open. Denied permissions and failing checks count as blockers, not as success.
- **Sessions**: saved under `agent_sessions/` and resumable (`loors agent --session <id>`).

## Long commands

The agent waits up to 5 minutes for a command, or up to 15 if it asks for more. One that takes longer is not stopped: it goes on in the background and the agent is told when it ends. When a command prints more than the agent can read at once, it gets the beginning and the end, and Loors keeps the whole of it in memory, never on disk, for it to search until you close Loors (the latest 64 MB).

## Checking finished work

When the agent says it is done and it changed files, Loors runs the check of the project itself: `cargo test`, the `test` or type check script of `package.json`, `pytest`, `go test` and others, in the part of the project that changed. If the agent already ran it after its last change, it is not repeated. A failure goes back to the agent, and under its answer you see the real result, with the existing tests that it changed, skipped or deleted.

In the settings of the conversation, **Check finished work** turns it off or takes the command you write, such as `npm test`. In **Read-only** nothing is run, and in **Ask before acting** the check asks for permission like any other command. A check can take 15 minutes at most.

**If the check still fails at the end** chooses between leaving the work as it is and undoing it to start over, up to 4 attempts. Each attempt is told what the one before did and why it failed. Undoing needs a Git repository: your own uncommitted changes from before the turn are kept, and files that Git ignores are not undone. If the last attempt fails too, its work stays.

From the CLI: `--check <auto|off|command>` and `--attempts <1–4>`.

## Turning a conversation into a workflow

**Turn into a workflow**, in the menu of a conversation, opens a new workflow in the Studio with the request and the model of that conversation, the tools it used and the checks that passed. If a check fails, the agent tries again, up to 3 times. A workflow does not ask before each command, so look at its tools before running it. From there you can change it, schedule it or start it with a trigger. A command that may hold a password or a token is left out, and a notice says what else could not be carried over.

From the CLI: `loors agent --session <id> --save-workflow <file>.loors.json`. It never replaces a file.

## Going back and forking

Open **Go back or fork** on an earlier request. You can return to that point
and keep the workspace files, undo the agent's tracked file edits, or start a
separate conversation with the earlier history. **Bring back** restores the
conversation you went back from. Loors preserves files that have changed
since the agent edited them. Changes made by shell commands stay in place.

## Workers, commands and hooks

The agent can give a separate task to a worker running in its own copy of the
workspace. The worker's report shows its edits and checks. Taking its changes
is a separate action, and files with overlapping edits are left for review.

Reusable slash commands and subagent profiles are Markdown files in the
project's `.loors/commands/` and `.loors/agents/` folders. Loors also looks in
the equivalent folders under `.claude/`, `.opencode/` and the Loors data
directory. A project definition takes precedence over a user definition with
the same name.

Project hooks in `.loors/hooks.json` can run before or after a tool and after
a turn. Use `on` with `before_tool`, `after_tool` or `after_turn`, and `run`
with the command. Optional `tool` and `files` patterns filter the hook, and
`timeout` sets its limit in seconds. A project's hook configuration requires
approval, and an exit code of 2 can block a tool or return the turn for
correction. Read-only mode runs no hooks.

The agent can also format its edited files using the project's formatter.
Turn this off in the conversation settings or with `--no-format`.

See [terminal and editor setup](16-headless-deployment.md#3-interactive-or-automated-agent-agent).

## Closing the web panel

In the web panel a turn runs on the server: you can close or reload the page and the agent goes on; open the panel again to follow it. Use **Stop** to end it.

## Dictation

The microphone button next to **Send**, here and in the Workflow Designer, writes what you say. Press it, speak, and press it again: the text appears at the cursor, for you to check before sending. The cross discards the recording. A recording lasts five minutes at most.

It recognises the language by itself and runs on the machine where Loors runs, with the llama.cpp engine: your voice is not sent to any other service, and the recording is not kept. The first time it offers to download the speech model (Qwen3-ASR 0.6B, 1 GB). It uses the processor, so the chat model stays loaded on the GPU. To free the space, delete it in **Settings → Local models**.

In the web panel the audio goes to your Loors server, and browsers only allow the microphone over HTTPS or on `localhost`.

## Limits you control

Per-session caps on iterations, model calls (including subagents and reviews), recovery attempts and reviews per task. From the CLI: `--max-iterations` (1–200), `--max-inferences` (1–1000), `--timeout`.

## Permission levels

The message box has one button for the work mode, the reasoning effort and the permissions. It shows what is chosen, and its menu changes any of the three.

| Level | Behaviour |
| :--- | :--- |
| **Read-only** | Inspects and searches; never edits or runs commands |
| **Ask before acting** *(default)* | Asks before every edit or command |
| **Auto** | An AI reviewer checks each command and asks only when it looks risky |
| **Turbo** | Runs edits and commands immediately |

CLI names: `read_only`, `ask`, `auto_review`, `full_auto` (`--permission-mode`).

**Always allow** lasts for the conversation and covers what the button names: a kind of command (`cargo test …`), one exact command, a site or a tool. A line whose effect cannot be told for sure, such as one that builds the command as it goes, is asked every time.

## A model for the side work

Subagents, and the reviewer of the **Auto** level, use the model of the conversation unless you choose another in **Model for subagents and command reviews**, in the settings of the conversation. With a local one next to a conversation in the cloud, that work spends nothing. Only one local model runs at a time, so a conversation with a local model can only use one in the cloud here. From the CLI: `--helper-model`.

## Tools

Files (`list_files`, `find_files`, `read_file`, `compare_documents`, `edit_file`, `write_file`, `delete_file`), search and code structure (`grep_search`, `code_symbols`), execution and Git (`run_cmd`, `git_diff`, `git_log`), analysis (`binary_inspect`, `debug_crash`, `differential_test`), web (`web_search`, `fetch_url`, `browser_action`) and data/containers (`sql_query`, `docker_exec`). Workflow agents (not Agent Mode) can also use a research notebook, `research_record` and `research_recall` ([chapter 5](05-node-reference.md#research-notes)), and `python_exec`, Python in a session that keeps its variables ([chapter 5](05-node-reference.md#python-kernel)). In a workflow, an `agent` node gets only the tools you list for it: give each node the least it needs.

In the desktop app, **Settings → General → Agent web page requests** sets the User-Agent and the optional `Accept` and `Accept-Language` headers for `fetch_url`. These preferences apply to every site. If an older configuration includes another header, requests use the default Accept and language preferences until you save supported values.

Searches leave out what `.gitignore` does, and folders that tools rebuild such as `node_modules` and `target`. The agent can ask to include the ignored files.

## Shell isolation

Commands run in a sandbox on Linux (`bubblewrap`) and macOS (`sandbox-exec`). Choose in **Settings → General**, or with `LOORS_SHELL_ISOLATION`:

| Policy | Effect |
| :--- | :--- |
| **Sandbox** *(default)* | Reads the system, uses the network, writes only the project, temp folders and package caches. On Linux the credential stores in `$HOME` are masked (`.ssh`, `.aws`, `.kube`, `.gnupg`, `.azure`, `.docker`, `.config/gcloud`, `.config/gh`, `.netrc`, `.git-credentials`, `.npmrc`, `.cargo/credentials*`…) |
| **Strict** | System binaries only, no network, no home folder |
| **Host** | No sandbox |

On Windows commands run without a sandbox until you choose **Sandbox** in **Settings → General**:

- They can read your files and use the network, but Windows only lets them change the project, temporary files and package caches that Loors keeps apart. The first time, those caches are empty and packages are downloaded again.
- The first command of a project marks its files as ones that a restricted program may change. In a very big project it takes some seconds. Choosing **No sandbox** unmarks them. Files that you move into the project from another folder keep their own mark, so commands cannot change them.
- The programs of Git Bash (`sh`, `ssh`) do not run in it. PowerShell, Git, Python, Node.js, Cargo and the like do.
- The project has to be in an NTFS disk, and cannot be a whole disk, your user folder or a system folder.

It protects against mistakes, not against a program made to escape.

For the strict one, start Loors with `LOORS_REQUIRE_ISOLATED_TOOLS=1`: the agent runs commands in an AppContainer on a copy of the project, with far fewer tools.

`LOORS_SANDBOX_EXPOSE_HOME_SECRETS=1` turns off the Linux masking (avoid it).

## Project instructions

If the root of the workspace has an `AGENTS.md`, the agent reads it at the start of every turn and follows it: how to build and test, code style, what not to touch. Without one it uses `CLAUDE.md`. What you ask for comes first, and the file cannot change the permission level.

With a hosted model up to 32,000 characters are included; with a local one, about an eighth of its context. If the file is longer, the agent is told to read the rest. It is also told to read the `AGENTS.md` or `CLAUDE.md` of a folder before changing files there.

These files are written by whoever wrote the project: look at them before you use **Turbo** on one you do not know. In Isolated Workflow mode they are not loaded.

## Extending the agent

- **MCP servers**: global ones in **Settings → MCP** or `mcp_servers.json`, local (command) or remote (URL) — see [Integrations](07-integrations.md#mcp).
- **Skills**: `SKILL.md` files that inject instructions or load on demand.
- **Artifacts**: Markdown/HTML outputs that persist with the session.

These controls make the agent easier to supervise; they do not guarantee its changes are correct. Review the diff and the check results.
