# Changelog

All notable changes to **Loors** are documented in this file.

## [Unreleased]


## [0.4.0] - 2027-01-01 — Workflow apps

### Fixed

- Publishing an application or its changes opens the published application immediately after saving succeeds.
- New model nodes start without an example model path. Older Qwen placeholder paths are treated as unconfigured.
- New task, shell, HTTP, MCP, database and custom nodes no longer contain example requests, commands or credentials.

### Workflow Apps

- Build and publish an application from a workflow using the Interface Designer. Arrange reusable components freely on the canvas and connect their inputs and outputs to workflow ports.
- Use chat, forms, tables, maps and document viewers as reusable building blocks. Related views can share a group and switch between views in the published interface.
- Edit PDFs with the document viewer, including page annotations and text changes, and export the resulting document.
- Start from the CV Studio or Writing Workshop templates. Save interface drafts and preview the application before publishing it explicitly.
- Import and export portable `.loorsapp` packages containing a workflow and its optional interface. Imports open as independent drafts without publishing automatically.

### Studio and file editing

- The Interface Designer supports conversational frontend editing. Attach files or folders, paste or drop attachments, dictate requests and refine the interface through successive messages.
- Workflow and Interface share the editor toolbar and save controls. Canvas navigation supports zoom and pan with bounds that keep layouts manageable.
- Open workspace files in a syntax-highlighted viewer with line numbers. Copy or pin files to the conversation for further edits.
- Open file changes in a formatted diff viewer to review additions and removals alongside the workspace.

### Added

- `loors agent` opens a multi-turn terminal session when called without a prompt. Use `--session` to continue a saved conversation.
- `loors acp` connects ACP v1 editors to the agent over stdio, with streamed replies, one-time tool approvals, turn cancellation and editor-provided stdio MCP servers.
- Earlier requests can be revisited or forked. Going back can undo tracked edits, and **Bring back** restores a rewound conversation.
- Workers can edit separate workspace copies and report the changes for review before the main agent takes them.
- Agent Mode supports reusable Markdown commands and subagent profiles, approved project hooks and formatting edited files with the project formatter.
- Agent Mode checks finished work itself: when the agent says it is done and it changed files, Loors runs the tests of the project and shows the real result, and also the existing tests that were changed, skipped or deleted. A failure goes back to the agent. Choose the command, or turn it off, in the settings of the conversation or with `--check`.
- Several attempts: if the check still fails at the end, Loors can undo the work and start over knowing what went wrong, up to 4 times (`--attempts`). It needs a Git repository.
- **Turn into a workflow**, in the menu of a conversation, makes a workflow with its request, its model, the tools it used and the checks that passed, to repeat it, schedule it or start it with a trigger. In the terminal, `loors agent --session <id> --save-workflow <file>`.
- Subagents and the review of commands can use another model, such as a local one next to a conversation in the cloud, so that this work spends nothing. It is in the settings of the conversation and in `--helper-model`.
- A sandbox for commands on Windows, in **Settings → General**: Windows only lets them change the project, temporary files and package caches of their own. It is off until you choose it, because the programs of Git Bash do not run in it.
- `grep_search` can look only in files with certain names, show the lines around each match, tell capital letters apart and search what `.gitignore` leaves out.
- Agent Mode follows the instructions a project keeps for agents: the `AGENTS.md` in the root of the workspace or, without one, its `CLAUDE.md`.
- `evals/agent/run.sh` has seven more tasks, repeats them (`--times`), and gives the same ones to opencode (`--with opencode`) to compare.
- `edit_file` can change every place where a text is (`replace_all`), such as when renaming.
- Agents that use a Claude model read the part of the conversation they already sent from Anthropic's prompt cache, which costs a fraction of sending it again. The estimated cost still counts it at the full price.
- Two new workflow templates. **Autonomous software builder** plans a whole product, builds it task by task, checks each one with its tests and with a reviewer who uses it, repairs it, uses the result like a real user and keeps going until nothing is missing, without asking anything. **Professional novelist** plans, writes scene by scene, criticises and revises a complete novel, remembers what happened in the whole book and delivers it in Word; a run that stops goes on from the last chapter.
- A third template, **Price tracker on Telegram**: a bot you talk to that finds what a product costs, watches the ones you choose and writes only when a price goes down.
- A Telegram trigger can also run on its own every so many minutes, so one workflow both answers messages and does something regularly.
- When an agent reads a shop page, it gets first the price that the shop publishes in the data of the page.
- An Agent step can have its own message, so it gets only the context it needs, and can start again by itself when the model server drops, is busy or answers nothing. When a ChatGPT plan reaches its limit, that step waits and goes on by itself once the plan renews, instead of failing.
- An Agent step can let its browser open pages of this computer, such as `localhost:3000`, to try out a program it builds. It is off unless you turn it on; the software builder template has it on.
- An Agent step can start servers and watchers that keep running (`run_bg_cmd`), look at their output and stop them. They end with the step.
- An agent can see a page in a window of another size, for example as in a tablet or a phone (`width` and `height` in `browser_action`).
- Repeat Until can count again for each item of a For Each, so every item gets all of its retries.
- An Output can end the run as incomplete, for the branch where the goal was not reached.
- Any variable can be cut or padded: `{{stdout|tail=4000}}`, `{{memory|chars=4000}}`, `{{index:chapters|pad=3}}`. `{{index:<id>}}` is the position in a given For Each, also inside another one.
- Dictation in Agent Mode and in the Workflow Designer: press the microphone, speak and press it again, and what you said is written in the message for you to check and send. It uses a speech model that runs on your machine (1 GB, downloaded the first time), in the language you speak, and does not touch the chat model you have loaded.
- Downloading a vision model also downloads its projector (`mmproj`) when the repository has one, so it can see images without fetching a second file by hand. It shows as a download of its own.
- The Create CSV step can separate with semicolons and write decimals with a comma, which is what Excel opens in columns in Spanish and most European languages.

### Changed

- The agent waits up to 5 minutes for a command, and one that takes longer goes on in the background instead of being stopped. While it runs, its card shows what it prints.
- When a command prints more than the agent can read at once, the whole output is kept in memory for it to search. What did not fit used to be lost.
- "Always allow" for a command covers that kind of command, such as `cargo test …`, and not the whole terminal. The button says what it will allow. A line that Loors cannot read for sure is asked every time.
- The agent's searches skip what `.gitignore` leaves out, look in hidden folders such as `.github`, and say when they did not cover everything.
- When a long conversation is shortened, the agent keeps a summary of the work, the files it changed and its latest steps, and what you asked for stays word for word.
- The earlier workflow templates are gone, and the canvas that opens with the app is the basic workflow. Workflows you saved are not affected.
- In a workflow, an agent reads up to 20,000 characters of each tool result (it was 8,000), and of a longer one its start and its end, where build and test errors are.
- The messages of a run (steps, log and errors) are all in English. Some were in Spanish whatever the language chosen. An agent with no system prompt of its own is told what it is in English too.
- The status line above the composer shows the Loors logo, its blades lighting up in turn, and says "Working…" instead of repeating the "Thinking…" of the reasoning above it.
- Loors is purple instead of coral: the main colour of every screen, the logo, the app icon and the installer, with greys that carry a touch of it. In Studio, the Decide steps and the models go from violet to orange, so that they are not taken for the selected step. The Terminal style keeps its green.
- In Agent Mode, the mode, the reasoning effort and the permissions are one button in the message box, which says what is chosen, and one menu to change them. The permissions say "Ask before acting" instead of "Ask".
- An empty conversation has the message box in the middle of the screen, under the logo. It moves down with the first message.
- Workflows open closer, and the names of the ports of each step are larger.
- The faintest grey text has enough contrast to be read, in both styles.

- The warnings that Loors writes to standard error all have the same form, `[warn] module: text`, and `LOORS_LOG_LEVEL` picks how many are written. The desktop app also keeps warnings and errors in its diagnostic log.
- The messages of a run (steps, log and errors) are all in English. Some were in Spanish whatever the language chosen. An agent with no system prompt of its own is told what it is in English too.
- The status line above the composer shows the Loors logo, its blades lighting up in turn, and says "Working…" instead of repeating the "Thinking…" of the reasoning above it.
- Custom nodes that call a web address follow the same rules as the HTTP Request node: a private or local address needs **Allow addresses on private networks** on the node (or `LOORS_HTTP_ALLOW_PRIVATE=1`), on redirects too, and answers are limited to 8 MiB.

### Fixed

- Dialogs darken what is behind them once. It was done twice, which left the window almost black in the light theme.
- The logo, the button for a new conversation and the search of Studio line up with the header next to them, and the options of Settings are centred.
- Strict isolation (AppContainer) works on Windows when Loors was installed with its installer. Every command failed with "Invalid staged workspace manifest", because the installer writes the name of the folder with a capital letter.
- The index that Agent Mode keeps in the project (`.loors/rag-index.json`) no longer shows as a new file in Git.
- `edit_file` no longer changes the first match when the text to replace is in several places of the file. It changes nothing and tells the agent the lines, so that it says which one.
- Claude models from 4.7 on work with a reasoning level, and with none. Loors asked for the reasoning and the temperature in the way of earlier models, which these reject. They also get more room to answer, because their reasoning counts towards the output limit.
- When Anthropic rejects a request, the error says why, not only its code. When Claude declines to answer, the agent says so and stops, instead of asking again as if the answer had been cut off.
- On Windows, the commands an agent or a workflow runs get the usual system variables (`SystemDrive`, `ProgramData`, `ProgramFiles`…). Without them a folder called `%SystemDrive%` could appear in the project, and some compilers were not found.
- On Windows, a command that times out or is stopped also ends the programs it started that come from the Microsoft Store, Python among them. A server started that way kept running.
- An agent that visits several pages sees the screenshot of each one. Before, all of them showed the last page, which also made every step slower.
- A long answer of an agent without tools that reaches the output limit is continued and joined, instead of keeping only its last part.
- An agent that answers nothing after its retries follows its `error` edge if it has one, like any other failure.
- A connection to another service (OAuth) no longer loses its permission when renewing it fails because the network or the service is down: only an answer saying that the permission was revoked asks for it again.
- A Claude answer cut by a lost connection is asked again, like those of the other providers. The step or the turn ended in error instead.
- A tool call with broken JSON goes back to the model to correct it, also when a local model wrote it. The turn ended in error instead.
- Stopping the Workflow Designer while its model loads or answers says so. It could show an internal code instead.
- Agent Mode shows the output of a command while it runs also when you approved that command by hand. Only the ones that needed no approval did.
- A rehearsal (dry run) goes on after a custom node. It answered for the node with a port it does not have, so the steps after it were never rehearsed.
- Parallel branches can each wait for an approval at the same time. The second one used to fail with "Another Human Gate is already pending". The Studio asks for them one after the other, and a branch that runs out of time no longer closes the approvals of the others.
- An approval answered through Telegram, email or a link closes in the Studio too. It used to stay open and give an error when answered there. Reminders of an approval inside a parallel branch or a sub-workflow arrive as well.
- An agent that runs out of steps shortens a conversation that no longer fits before asking for its final summary, instead of failing with the work done.
- An MCP server whose environment variables or headers are not valid JSON is not connected, and the log says why. It used to connect without them.
- Stopping a run while the LLM Judge or the LLM Router load their model ends it as cancelled, not as failed.
- The run history no longer loses steps, or leaves a finished run as running, when another process writes to it at the same moment.
- If the file with your MCP servers, your model providers or the names of your secrets is damaged, saving keeps a copy of it (`.damaged-…`) next to the new one. It used to be replaced as if it had been empty. The names of secrets are no longer cut short if the app closes halfway.
- Adding an MCP server or saving a provider when the list had failed to load no longer deletes the ones that were stored.
- A message to the agent that could not be sent goes back to the composer together with what you typed meanwhile. It used to be lost if you had already started another one.
- When the web panel loses its connection for a moment, what the agent wrote or asked for meanwhile still appears. The agent used to wait for an answer nobody could give.
- Closing or reloading the web panel no longer stops the agent. It keeps working on the server, and on coming back the conversation shows what it has done so far and goes on live. A cut connection, or a proxy that closes long requests, does not end the turn either.
- The Telegram trigger reads the text that goes with a photo, a video or a file. Those messages were ignored.
- The email trigger looks only at the headers of the messages it does not accept or has already read. It downloaded them whole on every check.
- The notice of a finished background task no longer ends up in the composer when it cannot be delivered: it waits in the queue. Pressing Enter twice while the conversation is being saved sends the message once.
- Emails in ISO-8859-1, Windows-1252 and other character sets keep their accents, long subjects no longer get spaces in the middle, and attachments keep their name when it is written in the newer form.
- An email in the mailbox that cannot be read, such as a very large one, no longer stops the ones after it from arriving.
- With **Mark fetched emails as read**, the email trigger marks only the messages it accepts. It also marked those of senders outside the allowed list.
- Emails that are sent carry their date, and accents in the names of the sender and recipients are written so that every mail server understands them.
- The Slack trigger reconnects after the computer sleeps or changes network. It could stay connected to nothing, without receiving messages or saying so.
- A webhook refused because the workflow was busy can be sent again with the same `Idempotency-Key`. It was taken for a duplicate and never ran.
- A scheduled workflow runs on time after the computer has been suspended or its clock has changed.
- A Telegram message that could not be handed to the workflow is asked for again instead of being lost.
- An argument of an MCP server can have spaces in it, such as a folder: write it in double quotes.
- The notices after loading the models of a provider or saving the providers follow the language chosen.
- Two identical trigger events that arrive at the same time run the workflow once.
- Updating llama.cpp keeps the installed version working until the new one is downloaded, checked and unpacked; a download that fails or arrives damaged no longer leaves you without a runtime.
- The web panel recovers after losing the connection: a run that ended meanwhile no longer shows as running, and an approval requested meanwhile appears.
- Memory File no longer replaces a file it cannot read, such as one with accents that is not saved as UTF-8, when adding to it: the step stops and says why.
- A Telegram, Slack or email trigger that cannot receive messages (a wrong token or password, a server that is down) says so in the Studio and in `lastError` of `get_trigger_status`. The Telegram one waits longer between attempts instead of asking non-stop.
- When a Telegram, Slack, Discord, Teams or webhook message, or an HTTP Request step, cannot be sent, the error no longer includes the address, which may carry a token.
- Saving or exporting a workflow, a custom node, the list of servers, the accounts connected, the secrets of a server, its deployments or a Memory File no longer leaves the file empty or cut short if the app or the computer stops halfway.
- In a container, a run that was cut off by a restart is resumed. It used to stay as running for ever, because the new process has the same number as the old one.
- Events waiting in the queue of a trigger are kept when the workflow is stopped or published again; they run when it starts.
- An email that could not be handed over because the workflow was busy is accepted when it is sent again, instead of being taken for a duplicate.
- The first time a Telegram trigger starts it skips every old message, not only the last 50, also when the connection fails at first.
- Parallel Map in a workflow started by a trigger gives each attempt its number, its variant and its own limits.
- Parallel branches with worktrees report the files they create and what they commit, not only their edits, and an approval lists the new files next to the diff.
- A Git rollback that fails stops the run instead of going on with the changes in place.
- An agent or custom prompt step with no model, or without the llama.cpp runtime it needs, fails (or takes its error exit) and says what is missing. With no model connected, the step answered with a made-up text and the run went on. Studio asks for the model of a custom prompt before running.
- A new workflow no longer gets the name of another that is open or saved, which kept it from being saved.
- A new custom node no longer replaces another with the same name, and one present in two folders is listed once.
- A workflow edited while it is saved for the first time can be saved again.
- Lists of files and search results given to the agent say when they were cut short.
- Studio does less work for every log line of a run with large workflows open.
- The Browser pane no longer shows the page cut off until the agent finishes: the page follows the size of the pane while the agent works, and a resize during another action is not lost.
- Web pages of up to 8 MiB can be read (the limit was 2), and of a larger one the agent reads the first part instead of getting an error. Code in the page is no longer read as if it were text.
- Adding rows to an Excel file with a date as the key column updates the row of that date instead of adding it again, and dates go in as dates in columns with a long or local date format.
- Excel on Windows shows accents and other non-English characters of a CSV correctly.
- Word documents no longer open in compatibility mode, and a task list in a PDF keeps each box on the line of its text.
- Reading a workbook with a chart gives the name of each series without its cell reference, and numbers the points that have no category.
- A document with a password is reported as such instead of as an invalid ZIP.
- A model download gets over cut connections and a busy server as many times as needed while it keeps advancing. It used to give up at the third cut, or at the first failed attempt to resume.
- Updating the llama.cpp runtime no longer unloads the model during the whole download: it stops only while the files are replaced, and not at all if the download fails. The same now happens from the web panel, where the update failed on Windows with a model loaded.
- If a runtime version cannot be put in place, the one there was comes back. After going back to an old version, the one you leave is always kept, and on Linux and macOS the previous versions are listed again.
- Installing the runtime no longer waits for ever when the connection stalls.
- Very large models on slow disks have time to load: Loors waits while llama-server keeps advancing, up to 30 minutes, instead of closing it after three.
- Discover models searches Hugging Face once when it opens. With no results or no connection it repeated the search without end. The files listed are always those of the repository selected.
- A model split in several files checks that all of them fit on the disk before starting.
- The list of local models shows up to 1,000 files, those downloaded in Loors first. It stopped at 100 without saying so.
- A folder is no longer accepted as the path of your own llama-server.
- Choosing a model no longer replaces the one already chosen in other steps of the open workflow.
- Typing in a step is undone in one go instead of letter by letter.
- A workflow file whose steps have no position or settings opens normally.
- Stopping or closing a workflow without a trigger no longer stops the triggers of the others.
- A workflow that is running cannot be started a second time, and one that fails to start shows the real reason.
- Starting a workflow right after stopping it no longer shows the new run as finished.
- Opening a library workflow that is already open goes to its tab.
- The quick-add menu shows and searches step names in the language of the app, and Enter adds the first one.
- Escape while renaming a workflow tab brings the old name back.
- For Each gives every item all the attempts of the loops inside it.
- "Run from here" gives a step the prompt, parallel results and HTTP status it had.
- A step that fails and goes on by its error port is shown as failed, and no longer passes on the output of an earlier step.
- An HTTP request whose answer is cut short, or whose headers cannot be read, is an error.
- Parallel branches can use the output of the steps before them, and leave no temporary copy of the project behind when time runs out.
- A sub-workflow gives its result to the workflow that ran it, and one that starts with a trigger gets its input.
- Too many levels of parallel steps stop the run with a message instead of going on with old data.
- On Windows, git warnings about line endings are no longer shown as changes.
- A trigger's folder is kept when the task input after it has none.
- Web requests are checked again when the connection opens, so an address that changes after the first check can no longer reach your private network. More kinds of private addresses are recognised.
- Allowing the private network for one step no longer opens the addresses where cloud machines hand out their own credentials.
- `LOORS_HTTP_BLOCK_PRIVATE=1` now also applies to notifications, knowledge ingest and external search.
- People who can publish to a server but do not have the `full` role can no longer publish workflows that keep files from the server's folders or reach its private network, nor add accounts whose sign-in address is internal.
- Runs started through `POST /api/runs` are always recorded under the token that started them.
- The live view of the web panel closes when that access is revoked or expires.
- Listing custom nodes on a server needs the `full` role, because it reads the folder it is given.
- Deleting a secret says so when it could not be removed from the system, instead of only hiding its name.
- Updating Excel or Google Sheets rows by a long number, such as a bank account, no longer changes the row of another number that differs only in the last digits.
- Google Sheets rows are found by a date column, instead of being added again on every run, and a date written over a date stays one.
- CSV and text files saved by Excel or older Windows programs (Windows-1252 and UTF-16) are read and indexed with their accents.
- Excel durations longer than a day, such as 37:30 hours, are read whole.
- Rows of a Word table inside content controls, and lists and tables inside the cells of an ODT, are read.
- A few old Word files and e-books that stopped the reading are read.
- Scanned PDFs that keep their images in a shared list can be read by OCR on more computers.
- Text in Excel cells that looks like `_x0041_` is no longer turned into another character, and an invalid time of day can no longer damage a workbook.
- Dates are not written to workbooks that count from 1904, where they would be four years off: the step says so.
- Two sheets whose names differ only in the case of an accented letter are refused, instead of making a workbook Excel calls damaged.
- Values with `{{ }}` or invisible control characters in them no longer break Word and Excel templates, and long numbers keep all their digits.
- Reports accept numbers in their tables, and a PDF is no longer saved before the browser has finished writing it.
- Databases: two columns with the same name are both kept (`id`, `id_2`) in PostgreSQL and SQL Server.
- SQL Server: a query that finds nothing returns no rows instead of an error, and read-only mode refuses a second statement hidden after the query.
- OneDrive, SharePoint and Google Drive files have 15 minutes to go up or down, instead of one.
- Knowledge search keeps the index of each folder, so steps that search different folders no longer index everything again on every run.
- New steps start in the language of the app: with Loors in English, the AI Judge, the router, the approval and other steps no longer began with Spanish instructions.
- Labels, options and examples of many steps, the console, the local engine and the custom node window are shown in the chosen language, and so is the screen that appears when a workspace cannot be drawn.
- Steps nobody has renamed show the same name everywhere: in the canvas, the run history, the test of a step and the list of data to insert.
- The web panel of a server no longer offers what only the desktop app can do (other servers, publishing, exporting the history), and explains it where something is left.
- The descriptions of providers and local engines can be read whole, and the audio part of a dictation model says what it is.

## [0.3.2] - 2026-12-24 — Faster long turns with local models

### Fixed

- **Model options** stays open while a model reloads and shows its progress. When it does not load, for example because it does not fit in memory, it says why in plain words and which model is running now, keeps the settings you tried and offers a smaller context.
- With the Vulkan runtime, a model that runs out of GPU memory while loading is retried with less memory, as with the others.
- Long agent turns with a local model are much faster: once the context was full, every step dropped a little more of its beginning and the model had to read all of it again. It is now trimmed in one go, now and then.
- A subagent that uses all its steps writes its report instead of failing, and has 15 steps by default instead of 8. If there is still no report, it says why and which files it read.
- In the app, a permission request waits for your answer instead of expiring after five minutes.
- The agent's file and text searches saw nothing deeper than eight folders, such as the sources of an Android app, and answered that there were no results. They now reach them, cover 5,000 files instead of 1,500, and say so when they could not cover everything.
- When the agent asks for a path that does not exist, it is told where a file of that name is, or that there is none.
- Before its last round the agent is asked to write down what it found and what is left, instead of being cut off without an answer.
- When a local model fails in the middle of a reply, the chat and the log say what llama-server reported.

## [0.3.1] - 2026-12-24 — New look and lasting downloads

### Added

- Model downloads survive closing Loors or turning the computer off: they continue where they were when it opens again, and the ones you paused stay paused.
- Downloads have their own button in the side bar, above Settings, with a ring that shows the progress. It replaces the floating pill.

### Changed

- The empty conversation no longer suggests three example prompts.
- The conversations sidebar cannot be made narrower than its "New conversation" button needs, and buttons and tabs keep their size when a side panel is widened. The tabs of both side panels are centred, on a quieter track.
- New palette for the Material theme from the colours of the logo: coral for what matters most on each screen, warm greys and cream behind it, blue for information, amber for warnings and crimson for errors. In Studio each family of steps has its own hue.
- **New logo**: three coral blades around a triangle, with the name in lower case. It is on the app icon, the installer, the web panel, the ChatGPT sign-in page and the README; the blades light up in turn while an agent or a workflow runs.
- **Simulate** says in plain sentences what each step would do, and only shows when the workflow is ready and sends, writes or runs something.

### Fixed

- The desktop window no longer zooms like a web page (Ctrl+wheel, Ctrl +/- or a touchpad pinch). A pinch over the Studio canvas zooms the canvas.
- Zooming in Studio no longer re-renders the whole app on every step.
- Linux: the shortcut and window icon are refreshed after an update, and `install.sh` uses the large icon instead of the 32-pixel one.

## [0.3.0] - 2026-12-22 — Enterprise readiness

### Added

- The Workflow Designer can rehearse the workflow it proposes against your example before handing it over, asks only for what is missing, and once a proposal is applied offers **Simulate** and **Publish**.
- Four templates with sample data: email triage, expense approval, weekly report and employee onboarding.
- The node palette is grouped by task (Receive, Read, Decide, Approve, Send, Technical), and some steps have plainer names: Repeat Until (Loop Guard), Team (Swarm), Check (Verifier), In Parallel (Fan-Out). Saved workflows do not change.
- **Simulate** in Studio walks the whole workflow with nothing sent, written or run, and lists what each step would have done. It refuses workflows with a Swarm or an external knowledge search, whose work cannot be held back.
- New step "Cloud File": download a file from OneDrive, SharePoint or Google Drive into the workspace, or upload one to a folder there, with a Microsoft 365 or Google account and a link.
- "Excel Rows" can write to a workbook in OneDrive or SharePoint, or to a Google Sheet, with an account and the link to the file.
- **Settings → Servers**: add a Loors server (https, or http on this machine), check its version and your role; the token is kept in the system credential store.
- `loors server enroll` gives a one-time code that pairs the app with a server without copying tokens; `loors server tokens` and `revoke` manage them. Each access names its person and device, expires (90 days unless `--days` says otherwise) and records when it was last used.
- Publishing with the `deploy` role is limited to steps that do not run programs or write files, unless the server runs them sandboxed (`LOORS_REQUIRE_ISOLATED_TOOLS=1`).
- From the app you can see the runs of what a server publishes and answer its pending approvals.
- The Inspector lists what earlier steps produced in the last run; pick a value to use it in a condition or a text without writing `{{…}}`.
- Add and authorize the accounts of a server from the app.
- Compare two published versions of a workflow from the app.
- `notify` can post to Microsoft Teams.
- New step "Excel Rows": add rows to an existing workbook, or update them by a key column.
- Server screens: publish refusals in Spanish, a labelled active version that changes only after confirming, and only one of runs or changes open at a time.
- Publishing a workflow sends its sub-workflows with it, so they run on the server.
- A sub-workflow chosen from the library no longer fails for being outside the workspace.
- Secrets of a server can be set and removed from the app (never read back). A server without a system credential store keeps them encrypted with the key in `LOORS_SECRET_KEY_FILE`.
- "Test this step" runs one step with what earlier steps produced before, and nothing after it (desktop).
- A server can keep published workflows running across restarts, with versions to go back to (new `deploy` role). From the app, the cloud button in the Studio publishes the open workflow, and Settings → Servers → Workflows pauses, resumes, rolls back and deletes. Publishing checks first that the server has the secrets, accounts and folders the workflow needs.
- Conditions over data (`{{node:Extract.total}} > 1000`) and fields of a step's JSON output (`{{node:Extract.total}}`), with a data/operator/value editor in the Inspector.
- Failure alerts: a `notify` node marked **Send when the workflow fails** is sent when a run fails.
- `notify` can send by e-mail (SMTP).
- **Settings → Accounts**: add Microsoft 365 and Google accounts for mail or for files and data, sign in in the browser (or with a code), test and remove them. On Linux their authorization now survives a restart (Secret Service).
- Named secrets (**Settings → Accounts**), used in node settings as `${secret:name}`; `connection` fields suggest the existing accounts.
- History shows the output of every step that produces one (and a shell node's stdout); credential fields in JSON output are masked there.
- Workflow Studio: a **History** tab with each earlier run's steps, outputs, durations, tokens and cost; **Activate** and **Test now** for workflows with a trigger; node durations and the path taken on the canvas.
- The agent runs the reads of one reply side by side (reading, listing, searching files), and so do subagents.
- `evals/agent/run.sh <model>`: four small tasks the agent must solve with a real model, each checked by a script.

### Security

- The agent asks before opening a site with `fetch_url` that you have not named or allowed in the conversation (Ask and Auto modes, Plan mode included); "always allow" holds for that site only. Subagents can only open sites already allowed. An address can carry what the agent has read to whoever owns the site.
- Auto mode's safety reviewer saw only the first 1,200 characters of a call, so a long command was judged by its start. It now sees the whole command, and asks you when the command is too long; for file edits it always sees the path.
- A value could still run as code in a shell command when written inside bash's `$'…'`, in `(( ))` or in `[[ … -eq … ]]`, or in PowerShell after an apostrophe inside a `<# … #>` comment. `$'…'` refuses variables, the arithmetic places take only whole numbers, and block comments are recognised.
- A server publisher without the `full` role could read the server's secrets and settings by publishing a step that sends `${secret:…}` or `${VAR}` to an address of their own, or mail out any file on the server as an attachment. Such workflows now need the `full` role, and accounts a publisher adds cannot carry a client secret.
- Pairing a server with a one-time code went on checking codes after the attempt limit was reached; it now refuses before looking at the code.

### Changed

- Watching the agent work is smoother: its text flows at an even pace, the conversation glides instead of jumping, and tools, reasoning and permission requests open and close instead of appearing and vanishing.
- One status line above the composer says what the agent is doing now (reading a file, thinking, writing, waiting for your approval). It stays in place, also when you read further up.
- The latest tool calls stay in view while the agent works and fold into a summary when it moves on. An edit is shown after the text that announces it, no longer before.
- Scrolling up during a reply leaves the conversation where you are reading.
- The task list has a progress bar and, when folded, names the task under way.
- A finished turn ends with one line: files changed, whether the tests passed and how long it took, with buttons to view the changes or undo them.
- Approvals say in plain words what the agent wants to do and show every argument. Alt+Y approves once and Alt+N rejects.
- Commands show their latest output while they run (on Windows, the output still appears when they end).
- Tool calls are light lines; only diffs, failures and approvals stand out.
- The task list folds by itself when every task is done.
- An empty chat suggests ways to start, depending on whether a project is open and has uncommitted changes.
- Files named in a reply or in a tool call open in the side panel with a click.
- In a long chat, the question being answered stays at the top, and marks at the side jump to each of your messages.
- Reasoning says how long it took.
- The sidebar shows which chats are working, waiting for you, finished but not read yet, or ended with a problem.
- Loop edges are routed under the nodes, unused resource ports are hidden, templates open zoomed out, and only Essentials is open in the palette.
- A condition that is not understood is now rejected before the run instead of behaving like `exit_code == 0`. Conditions saved in an older form still run: `contains:PASS` means the step's output contains PASS, and `exit_code==0` without spaces is read as `exit_code == 0`.

### Fixed

- Cut-off tool output and one undo error were always in Spanish; they are now in English.
- The agent's questions and its task list are no longer in English when the app is in Spanish.
- A command waiting for your permission no longer says that it is running.
- In the light theme, the command you are asked to approve and the header of tables can be read again.
- The Copy button no longer covers the activity counter, and code blocks no longer show broken corners.
- In HTTP nodes, `${VAR}` inside data from the run (an e-mail subject, a model's answer) was expanded, so outside text could send an environment variable in a request. Only the node's own settings are expanded now.
- Running a Slack trigger from Studio started a webhook instead.
- Variables are filled in one pass: text that arrives from outside (an e-mail, a web page, a model's answer) can no longer pull in other variables or a custom node's settings.
- A value used in a `shell`, `verifier` or custom command could be run as code (for example an e-mail subject with `$(…)` in it). Such values are now passed as text. To run a value on purpose, write `{{raw:name}}`.
- A Parallel Map whose attempts used tools could overflow the worker stack and close Loors.
- The agent ended its turn on a dropped connection or a busy provider. The call is tried again, and a reply cut off half-way repeats its step.
- A subagent whose reply was cut off by the length limit lost everything it had found; it now reports what it has.
- If the app and the CLI renewed the ChatGPT sign-in at the same moment, the second could sign you out. Renewals now take turns.
- Excel Rows failed when a model wrapped its rows in a code fence or a sentence.
- "Test this step" fed later steps the shortened or masked copy the history keeps of an output; such outputs are now left out and named. The data picker missed the steps of long runs.
- Publishing a new version of a running workflow with a webhook trigger could leave nothing running, because the old version still held the port; a deployment that could not start is no longer shown as running.
- A custom node's own settings were passed as one quoted argument, so `-i --hidden` reached the program as a single word.
- Rehearsals (Simulate, dry runs, the Designer) logged a database error each time.
- The Workflow Designer, skills and custom nodes ignored `--data-dir` and read the default folder. Tests no longer write to the person's data folder.

## [0.2.1] - 2026-12-16

### Added

- The agent continues on its own when a background command ends, and a **Terminals** tab shows those commands and their output.

### Changed

- New desktop icons and an animated mark while the agent works.

### Fixed

- The project panel stays wide enough for its four tabs.

## [0.2.0] - 2026-12-16

### Breaking

- `loors-cli` no longer exists: `loors <command>` does what it did, and `loors` alone opens the app. The standalone CLI archives are no longer published.
- Linux is published as an AppImage only and installed with `install.sh`; `.deb` and `.rpm` are gone. **Installations made from those packages will not update themselves**: remove the package and run the script.
- macOS (Apple Silicon) is published as `.app.tar.gz` instead of `.dmg`.

Full documentation: the new [Loors Manual](manual/README.md) (also built into the Workflow Designer through a `read_manual` tool).

### Added
- **Reliability**: run history, checkpoints, resume and replay from the failed node, durable human gates, a durable trigger queue with a dead-letter queue, per-run usage and cost, spending budgets, OpenTelemetry trace export.
- **Models**: retry on rate limits with fallback models, redaction of personal data before cloud calls, structured output validated and repaired against a JSON Schema.
- **Access**: `approver` and `operator` roles, SSO group to role mapping, HMAC-signed and provider-signed webhooks, webhook listeners on the panel port, a `hyper`-based HTTP gateway, an Inbox-only web panel for roles that cannot build.
- **Connectors**: OAuth connections (client credentials, device code; Microsoft 365 and Google presets), e-mail over XOAUTH2, MCP over Streamable HTTP, Slack Socket Mode trigger and notify channel, SQL Server engine for the database node, cron in an IANA time zone.
- **People in the loop**: human-gate forms with pre-filled values and a diff of corrections, the four-eyes rule, SLA with reminder, escalation, working hours and holidays, single-use approval links in e-mail, the Operator Inbox with published workflows, typed launch forms and downloadable result files.
- **Documents and knowledge**: deterministic value checks in `json_validator` (NIF/NIE/CIF, IBAN, Luhn, dates, sums, ranges), Word and Excel template filling, PDF pages rendered as images for vision models, external search over Meilisearch, Qdrant and OpenSearch with administrator-declared collections.
- **Testing**: `loors-cli test` (fixtures, cassettes, JUnit) and `loors-cli dry-run`.
- **Documentation**: the Loors Manual and a feature map; the Workflow Designer can read it.
- **Verifier node**: an independent check of the agent's work with three outcomes, `pass`, `fail` and `violation`. It protects files (tests, specifications) with a baseline taken before the agent works, searches for forbidden patterns, runs a command (once, or several times that must agree) and confirms that cited quotes are really on their pages.
- **Parallel attempts**: a `parallel_map` node runs N attempts of a set of steps side by side, each with its own variant and budget, and a `select` node chooses the best verified one, the first that passed, or merges them. Attempts that violation are never selected.
- **Python Kernel**: `packages` installs numpy, pandas and the like once into the project and reuses them offline; `snapshot` keeps the session's variables on disk so a timeout, crash or restart no longer loses them. The new `python_exec` agent tool gives agents the same sessions, always in an isolated container.
- **Integrated browser**: the page is read as an accessibility outline with a stable `[ref]` per element, across iframes (including cross-site ones) and shadow DOM; stale refs are reported instead of guessed. New actions `wait`, `dblclick`, `drag`, `set_files`, `handoff` (the person solves a login or CAPTCHA and presses Done) and `steps` (several actions in one call). Dialogs, popups, downloads and page errors are reported with the action that caused them. Clicks are checked against what is on top of the element, fills are checked against what the field kept, errors say what to try next, and each conversation is limited to 8 tabs.
- **Python Kernel environments**: a drop-down chooses where Python runs: a Docker container, a virtual environment that Loors creates and keeps apart from your Python, an environment of yours (venv or conda, detected for you) or the machine's Python. Without Docker, nothing else is needed but a Python.
- **Browser tool**: a tab that turns up blank is reloaded and stale control numbers are refused; a `select` action for dropdowns; `type` clicks, clears and types like a person, with `submit` to press Enter; real key codes for `press`; click or hover at an `x`,`y` point; failed steps name the closest controls and cost far less context.
- **Agent loop**: the agent works freely, step by step, until the task is done, like a coding agent in a terminal. **Plan mode** writes a Markdown plan and waits for `/approve` before it changes anything.
- **Steering**: while the agent works, what you type reaches it at its next step instead of waiting in a queue; a message not yet delivered can be removed.
- **Diagnostics after edits**: after the agent edits a file, a language server checks it (rust-analyzer, typescript-language-server, basedpyright/pyright/pylsp, gopls or clangd, whichever is installed) and the errors go back to the agent with the edit's result. `LOORS_AGENT_LSP=0` turns it off.
- **Parallel subagents**: subagents run side by side, as many as the runtime serves at once (2 on a local model with a shared context, 3 on a cloud model), and share one system prompt so their prompt cache is reused.
- **Material 3 look**: the default style follows Material 3 with Google's neutral greys and blue: tonal surfaces, a navigation rail with a pill indicator, pill buttons, chips, segmented buttons, switches, menus and dialogs. The Terminal style is unchanged.
- **Agent**: the Browser tab opens by itself when the agent starts using the browser; a shared-context readout when several chats use one local model; right-click menus on the canvas, tabs, chats, projects, files, messages and log lines; foldable provider groups in the model pickers.
- **Studio**: the loaded model shows as a memory module that fills while it loads; Swarm tab only when the workflow has a Swarm node; the Reports and Diff tabs are gone from the console.
- **Model options**: the memory cost of the context window under its slider (with an upper bound for architectures Loors does not know yet) and a cache-precision comparison; "Save and reload" closes the sheet at once; PDF text no longer keeps ligatures.
- **Knowledge Ingest** now saves PDFs (the file and its text, with OCR for scanned pages).
- **Studio**: the research and computation nodes have their own palette section, search terms in both languages; the Research loop agent can use `python_exec`.
- **Software studio template**: a built-in harness that runs a project as a development studio: analyst (asks you questions through a form gate), architect, design approval, tests written first and locked by a baseline verifier, a project-manager-led team of developers and a reviewer, a repair loop against the tests and a final delivery approval.
- **Tray and splash**: closing the window keeps Loors running in the system tray (Open / Quit menu) so triggers and workflows continue; a loading screen replaces the white flash on start.
- **Research loop template**: a built-in harness that wires the verifier, parallel attempts, selection, stagnation pause and notebook report together.
- **Provider usage**: the model menu shows what is left of an API or ChatGPT plan's rate limits, when it refills, and the requests and tokens used in the last hours.
- **New logo and app icon**: an open ring with the agent at its end; it turns while an agent or a workflow runs. New installer images, favicon and README screenshots.
- **Interface redesign**: chrome and sheet layout, one segmented-tab style, a collapsible sidebar in Agent Mode and a toggle for its right panel, live progress on running tools and prompt processing, bundled Roboto Flex font, settings as cards, studio nodes with accent strips, short motion on dialogs.

### Fixed
- **Studio**: the running node stands out again (primary outline with a soft pulse); failed, paused and finished nodes show their colours again. The new node styles had hidden them.
- **web_search** returns the instant answer and the numbered results only: no more region and date menus from DuckDuckGo before them, and no sponsored links. A page without results falls back to Bing.
- **Swarm**: once every worker had reported, the coordinator could no longer reach them, so work it reassigned was lost and the swarm closed unfinished (seen in the Software studio template). The coordinator can now always wake a worker, and is asked to close only when the goal is met and verified.
- The Files panel shows dot folders (`.github`, `.vscode`…) again.
- Light mode has enough contrast for text, borders and the workflow canvas.
- Integrated AMD GPUs that Linux reports without a name (for example "AMD GPU (0x1586)") take the name from the CPU, and on shared-memory GPUs the free GPU memory and VRAM labels show the shared pool instead of 0 GiB.
- The downloaded-model count no longer counts vision projectors; the engine chosen by Automatic shows as in use.
- Opening a harness from the library, or importing, pasting or dropping one, replaced the active tab instead of opening a new one. A harness that was running lost its tab while its Run button still showed it as running. Each one now opens in its own tab; only the Workflow Designer's own proposals still rewrite the open harness.
- The Files panel in Agent Mode listed only a handful of entries in large projects: it used the agent's `find_files` tool, which stops at 100 results in disk order. It now scans the project level by level (up to 5000 files), skipping hidden, dependency and build folders.
- Opening, creating or importing a workflow in a tab no longer keeps the Workflow Designer conversation of the previous one, so its "Apply" buttons cannot be used on a different workflow.
- A parallel attempt that stops at a failing verifier keeps its verdict and score for `select`.
- The Docker kernel uses the configured interpreter, else `python3` (images without a bare `python` failed to start).
- **Eval**: `loors-cli eval` runs a harness for real several times per task and model and reports pass rate, pass@k, cost and time; a Research Notes node can turn the notebook into a report for Word or PDF.
- **Stagnation detection**: `loop_guard` can stop a research loop whose verifier scores have stopped improving (`stagnationWindow`, `minImprovement`), leaving by a new `stalled` port that can be wired to a human gate.
- **Knowledge ingest**: a `knowledge_ingest` node saves web pages as text with their address, date and hash, notes each as a source in the research notebook and refreshes the knowledge index, so what a research run read can be searched and traced.
- **Python kernel**: a `kernel` node runs Python in a session that keeps its variables between steps and parallel branches, by default in a Docker container with no network and memory and CPU limits; running on the machine itself has to be allowed explicitly.
- **Research notes**: a `research_state` node and the agent tools `research_record` and `research_recall` to write and read the shared notebook; agents cannot write scores or edit the notebook file.
- **Research store**: shared, append-only research state per run or campaign (claims, evidence, sources, dead ends, questions, scores) that every node and parallel branch can read through `{{research:digest}}`, `{{research:open_claims}}` and `{{research:dead_ends}}`. This is the foundation for research harnesses; nodes that write to it come next.

### Changed
- **Providers and Local engine settings**: your providers are listed first and the rest are tiles you click to add; the provider panel is cleaner and Save/Discard sits at the bottom only when something changed. Local engine shows this device next to the recommendation and lists installed and installable engines together, each with what it is for.
- **Repository layout**: the root keeps only the README, the licence and the build configuration. The contributing guide, security policy and code of conduct are in `.github/`, this changelog in `docs/`, the container files in `docker/` (`docker compose -f docker/docker-compose.yml …`), and the Playwright config in `e2e/`; the Vitest settings are part of `vite.config.ts`.
- **Cleanup**: the local-model benchmarks (tests that needed private workspaces and the removed `scripts/eval` suite) and their hooks in the agent loop are gone, with a few unused commands and helpers.
- **Agent node**: the tool presets are gone; tools are chosen one by one. The `scripts/` folder is gone too: the release notes are written by the release workflow itself.
- **Settings**: Models & AI, APIs / Cloud and Local runtime are now Local models, Providers and Local engine, grouped under Models. The Models button left the navigation rail; Settings and the model menu open the same pages.
- **Model options**: memory, context, KV cache and performance in their own sections; one cache-precision choice instead of separate K and V lists (both stay in Advanced); GPU layers as Auto, All or Manual.
- **New workflow and Workflow library** dialogs: describe-it first, fewer buttons, clearer import and export.
- **Terminology, second pass**: the remaining "harness" wording in code comments, error messages, the manual and the contribution guides now says "workflow", the manual chapter is `04-workflow-studio.md`, and the contribution guide and docs call the assistant the Workflow Designer.
- **Screenshots**: the README images are named after the Workflow Studio, the new-workflow dialog and the Workflow Designer.
- `operator` is now its own role; it used to be an alias of `execute`.
- Windows deleted-session markers expire after 7 days (`LOORS_DELETION_MARKER_DAYS`).
- The container image includes `poppler-utils` for PDF page rendering.
- **Terminology**: a saved graph is a *workflow* everywhere (Workflow Studio, Workflow Library, Sub-workflow); the Workflow Designer is the *Workflow Designer*. Node names that did not describe what they do are renamed: Model, Run Command, HTTP Request, LLM Router (the multi-way classifier), Research Notebook, Git Snapshot, Agent Team, Parallel Branches, Select Result, Knowledge Search and State File. The Verifier's third outcome is `violation` (it was `cheat`). The CLI help, installer description and Spanish texts follow the same vocabulary. Saved files keep working: node kinds are unchanged.

### Fixed
- Operators are no longer sent back to the login page when the event stream answers 403.

## [0.1.17] — Workflow approvals, database nodes and swarm worker contracts

- Added human approval channels with an audit trail and a database workflow node.
- Added per-worker objectives, required files with format validation, and duplicate URL detection in swarms.
- Added a syntax-highlighted diff viewer with collapsible unchanged lines.
- Improved agent execution and recovery, model selection, and harness export.
- Improved browser control validation and support for Edge launchers that detach.
- Routed workflow failures along configured error edges, enabled templated memory file paths, and preserved cloud swarm tool history.

## [0.1.16] — Enterprise Headless CLI, Autonomous Harness Services & Security Hardening

### Added
- **Self-Contained Background Harness Services (`loors-cli up` & `daemon`)**: Run one or multiple harnesses asynchronously in parallel via their embedded Trigger nodes (`cron` 5-field UTC + shorthands, `interval`, `webhook`, `telegram`, and `email` webhook/poll API) with configurable concurrency policies (`skip`, `queue`, `parallel`), persisted trigger state (`trigger_state/`), automatic port-conflict detection, and clean `SIGINT`/`SIGTERM` run draining.
- **Pre-Deploy Validation & CLI Improvements**: Added `loors-cli validate [--service] [--json]`, global `--data-dir` / `LOORS_DATA_DIR` isolation across workflows/sessions/profiles/triggers/audit logs, `-o/--output` and `--on-human-gate` on `run`, `--max-iterations`/`--max-inferences`/`--session`/`--permission-mode`/`--reasoning`/`--timeout`/`--jsonl` on `agent`, and automatic cloud API key detection from standard environment variables.
- **Multi-Token RBAC, Audit Logging & Prometheus Metrics**: Added `--tokens-file` / `LOORS_TOKENS_FILE` with per-token roles (`readonly`, `execute`, `full`), constant-time HMAC-SHA256 verification, optional reverse-proxy user attribution (`LOORS_TRUSTED_PROXY_USER_HEADER`), structured JSONL audit logging (`audit.jsonl`, `0600` on Unix, 10 MiB rotation), `GET /metrics` in Prometheus exposition format, and per-run/global LLM token & estimated USD cost accounting (`run_usage`).
- **Pure Headless Build, Containers & Signed CLI Releases**: Separated Tauri desktop commands behind the default `desktop` Cargo feature so `loors-cli` builds with `--no-default-features` and zero WebKitGTK/GTK dependencies; added multi-stage `Dockerfile`, `docker-compose.yml`, headless Linux CI checks, standalone `loors-cli` release archives with `SHA256SUMS.txt` and Ed25519 `.sig` signatures, and subprocess E2E tests (`src-tauri/tests/cli_e2e.rs`).
- **HTTP/1.1 Keep-Alive & Reverse-Proxy Hardening**: Upgraded headless HTTP server with HTTP/1.1 keep-alive (up to 64 requests/socket), chunked body decoding, merged proxy headers, `CSP`, `X-Frame-Options: DENY`, and `Strict-Transport-Security` behind TLS proxies.

### Security
- **SSRF Protection**: Hardened `http_request` and `notify` nodes to validate URLs, DNS resolutions, and redirect hops against private/loopback/IMDS/CGNAT/ULA/link-local addresses, stripping `Authorization` headers across redirects and capping responses at 8 MiB.
- **Linux Sandbox Credential Masking & Isolated Agents**: Masked sensitive `$HOME` credential directories/files (`.ssh`, `.aws`, `.kube`, `.gnupg`, `.netrc`, `.cargo/credentials*`, etc.) in Linux `bubblewrap` mode and enabled audited `local_model`/`agent`/`llm_judge` nodes inside strict isolated workflows with workspace containment and tool allowlisting.
- **Path Traversal & RPC Parity**: Hardened workflow library load/delete and screenshot preview against path traversal/symlinks and completed headless RPC parity with desktop commands.

## [0.1.15] — Runtime download fix for Linux and macOS

- Fixed the managed llama.cpp runtime download on Linux and macOS: `.tar.gz` packages are now selected and extracted instead of failing on `.zip` only.
- Linux runtime selection now matches the right architecture and CUDA/Vulkan variants, and the extracted binary is marked executable.

## [0.1.14] — Agent and Studio polish

- Refined the Agent composer, work mode and reasoning controls, project selection, and file browser states.
- Improved tool activity, conversation metrics, and Studio logs with clearer statuses, search, and channel filters.
- Highlighted the invoice workflow demo and added direct access to generated documents and failed workflow steps.
- Improved workflow execution and inference handling, including document opening from completed runs.

## [0.1.13] — More API providers, settings and a smoother UI

- APIs / Cloud settings scroll again, group providers into cloud, local and custom, and let you remove custom providers. A notice warns about unsaved changes.
- Scanning local models no longer freezes the window, and Models & AI shows a loading state while it scans.
- Opening inference settings and other file-backed actions (workflows, skills, custom nodes, uploads) no longer stall the interface.
- The Run button stays visible when the right panel is open; the header hides secondary status as it narrows.
- On Windows, Settings explains how agent commands run and how to enable strict AppContainer isolation.
- Drag a node from the palette onto the AI Architect to have it explained.
- Switching between Files, Diff and Browser in Agent mode no longer rescans the project; the file filter waits for you to stop typing.
- Workflows reuse a loaded agent runtime when its slot layout fits, instead of reloading the model.
- New built-in API providers: DeepSeek, Qwen (Alibaba Cloud), Mistral AI, xAI / Grok, Groq, Moonshot AI / Kimi, Z.ai / GLM, Together AI, Fireworks AI and Cerebras. APIs / Cloud shows provider logos.
- Image generation only uses providers that can create images, so a chat-only API never receives an image prompt.
- Running a harness imported from outside Loors that uses cloud models asks for confirmation first.
- The last harness tab can be closed; a blank harness takes its place.
- Status notices appear as a short-lived toast instead of taking space in the header.

## [0.1.9] ? Agent context compaction

- Compact older conversation turns and tool exchanges while preserving the current request and key evidence from saved sessions.
- Keep the end of long tool output previews so terminal diagnostics survive truncation.

## [0.1.8] — Harness editing and document workflows

- Added JSON transformation and document nodes to create Excel, Word, PDF, and CSV files and read their contents. The agent can also work with these formats.
- Added undo and redo to the harness editor, improved node inspection and canvas navigation, and tightened workflow validation and swarm coordination.
- Improved agent command verification and permission handling, added configurable execution limits, and folded successful tool activity.
- Fixed closing the model tuning dialog during a save, aligned KaTeX dependencies, and excluded generated acceptance artifacts from builds.

## [0.1.6] — Harness workspace and Agent improvements

### Added

- An actionable harness overview shows what is missing, opens the relevant node, and runs a ready harness.
- A wide Inspector view and expandable Swarm worker cards make long configurations easier to edit.
- The CLI can start an Agent session in an isolated worktree and save the conversation for desktop review.
- Agent Mode includes a diff viewer and model context usage feedback.

### Improved

- Node cards distinguish flow branches from technical ports, with larger connection targets and compatible-port highlighting.
- The Inspector shows Judge destinations and can connect a new or existing model to an Agent or Judge.
- Agent and Architect use shorter prompts and contextual help. Local model cards keep disk paths and capabilities in expandable details.
- Dialogs restore focus, the harness library scrolls within the viewport, and side panels resize with the keyboard.
- Closing a harness waits for saving and keeps the tab open if the save fails. Harness tabs restore their canvas viewport.

## [0.1.3] — Harness Auto-Save, Full Context Recovery & Silent Windows Updater

### Added
- **Harness Save (`Ctrl+S`), Auto-Save & Persistent Tabs**: Added a topbar Save button with dirty indicator, `Ctrl+S` shortcut, configurable automatic auto-save toggle in **Settings → General & Language** (saves after 1.5s of inactivity and before closing tabs), and automatic persistence/restoration of open Harness tabs across restarts.

### Fixed
- **Full `llama-server` Context Window Preserved**: Removed default `--parallel 2` slot splitting so local GGUF models use 100% of the configured `--ctx-size` while `llama-server` queues concurrent Agent + Harness requests cleanly.
- **100% Silent Windows Auto-Updater (`/S`)**: Windows NSIS/MSI updates now run completely silently in the background with zero installer wizard UI and automatically relaunch Loors once updated.
- **Auto-Retry on Truncated Local Tool Calls**: Automatically retries a step with bumped `repeat_penalty` and `temperature` when `llama-server` fails to parse tool-call JSON due to a local model repetition loop.

## [0.1.2] — Multi-Harness Tabs, Concurrent Execution & Autonomous Product Team

### Added
- **Multi-Harness Tabs & Concurrent Execution**: Open and run multiple harnesses simultaneously in isolated tabs (`[ ● tab × ] [ + ]`) while chatting in **Agent Mode** at the same time; backed by a per-tab `EngineManager` run map and `--parallel 2` concurrent slots in `llama.cpp`.
- **Autonomous Product Team Template**: Added an end-to-end unattended harness template (`PM & Architect → JSON Backlog Validator → For Each Task → Senior Engineer + Build & Test + Tech Lead Judge → QA & Delivery Report`).
- **Refreshed Loors Documentation Screenshots**: Updated README screenshots (`agent-mode`, `harness-studio`, `settings-apis`) with Loors branding and the polished UI.

### Fixed & Improved
- **Passive Windows Updater (`/P`)**: Windows NSIS/MSI updates now apply directly with a clean progress bar instead of reopening the full step-by-step installer wizard.
- **Collapsible Artifact Card**: Polished the Agent Mode artifact viewer to start collapsed by default with proper Obsidian/Violet styling, chevron toggle, and working Copy confirmation feedback.
- **Security**: Upgraded the Rust `zip` crate from `v2.6.1` to `v9.8.2`, resolving 3 Dependabot advisories (1 Critical, 1 High, 1 Moderate).
- **Responsive Harness Canvas**: Protected center canvas width with `minmax(320px, 1fr)` on narrow viewports.

## [0.1.1] — Loors Rebrand, Live Screencast Browser & UI Polish

### Added
- **Rebrand to Loors**: Renamed application, CLI (`loors-cli`), Rust library (`loors_lib`), NSIS installer banners, documentation, and repository (`IonAlfaro/loors`) with full backward compatibility for legacy `.loopy.json` (`loopyNode`) workflow files.
- **Multiplexed CDP Screencast (`<canvas>`)**: Upgraded the embedded browser to a single multiplexed CDP actor streaming live `Page.startScreencast` frames directly onto `<canvas>` for low-latency scrolling, typing, and clicking.
- **Per-Conversation Browser Tabs & Agent Lock**: Isolated browser tabs per chat session, added a clean blank New Tab start view, fixed full-area expand/restore, and added a non-intrusive viewport lock while the AI agent is actively browsing.
- **Conversation Sidebar Actions**: Added three-dots (`···`) menu to pin/unpin, inline-rename, and delete conversations, plus automatic chat title generation from the first prompt (EN & ES).
- **First-Run Onboarding Modal**: Moved the AI runtime/provider setup wizard out of the empty chat screen into a clean, dismissible first-run modal.

### Fixed
- **Console Bar & Auto-Scroll**: Redesigned the Harness Studio console bar with flat underline tabs and a single unified status indicator; fixed auto-scroll disabling itself while logs stream.
- **Browser CDP Reliability**: Added early browser exit detection with automatic isolated profile fallback on locked profiles, exact `object-fit: contain` click/wheel coordinate mapping, and `human_action_required` pause detection for CAPTCHAs/logins.
- **Localization**: Localized model loading/unloading progress pill and `llama.cpp` status messages in EN & ES.

## [0.1.0] — Initial Public Release

### Added
- **Agent Mode**: Autonomous coding, research, and file/browser workspace with 4-tier safety permissions (`Read-only`, `Ask`, `Auto` with AI safety reviewer, `Turbo`), live context counter, Thinking/Reasoning effort selector, isolated & parallel subagents, live todo checklist, background processes, task scheduler, interactive questions, persistent Markdown/HTML artifacts, global MCP servers, and image generation.
- **Interactive Embedded Browser**: Chrome-style multi-tab interactive browser panel powered by pure-Rust Chromium CDP with direct click/type/scroll forwarding, editable omnibox, and persistent profile shared live with the AI Agent.
- **Visual Cyclic Harness Studio**: Drag-and-drop React Flow canvas with `Agent`, `Shell / Test`, `For Each / Iterator`, `JSON Validator`, `LLM Judge`, `Loop Guard`, `Human Gate`, `Git Checkpoint`, `Context Compactor`, `Knowledge / RAG`, `Memory / State`, `HTTP Request`, `Notify`, `Trigger` (Webhook / Cron / Telegram), `MCP Server`, `Skills`, `Parallel Fan-Out`, `Subgraph`, and `Custom Nodes` — plus global run budgets, per-node latency badges, 1-click resource wiring, and *Run from here* resume.
- **AI Architect**: Built-in graph designer with read-only workspace inspection tools.
- **Local & Cloud Inference**: Embedded `llama.cpp` GPU auto-installer (CUDA / Vulkan / Metal / CPU), dynamic Hugging Face GGUF browser (Trending, Most Downloaded, Most Liked, Most Recent), LM Studio & Ollama dedicated local API providers (with selectable OpenAI/Anthropic compatibility and optional server secret), plus OpenAI, Anthropic, Google Gemini, GitHub Models, OpenRouter, and custom endpoints.
- **Headless CLI & Self-Hosted Web Server (`loors-cli`)**: Run harnesses from terminal/CI/CD (`loors-cli run --jsonl`) or host the full Loors Web Panel with Bearer token authentication and SSE streaming (`loors-cli serve`).
- **Desktop & Distribution**: Branded Windows NSIS installer, English (default) & Spanish i18n, GitHub Releases auto-updater, and SignPath Foundation open-source code signing pipeline.
