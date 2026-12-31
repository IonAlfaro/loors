# 14. Troubleshooting

| Symptom | Likely cause | What to do |
| :--- | :--- | :--- |
| Panel asks for a token again and again | Token invalid, or the server restarted with a different tokens file | Check the token in the tokens file; the panel keeps it only for the browser session. An operator whose token is valid but lacks event access is **not** logged out |
| Operator sees only the Inbox | By design: `readonly`, `approver`, `operator` have no Studio | Give the person `execute` or `full` if they build workflows |
| `RPC method disabled by server policy` | Token role (or `LOORS_HEADLESS_RPC_ACCESS`) is too low for that call | Use a higher role, or raise the ceiling |
| HTTP 429 on login | Too many failed attempts | Wait, then use the right token |
| Inbox says nothing is published | No workflow has `publishedForOperators: true` on its entry node, or its file is malformed | Publish it in the Inspector; check the library folder |
| Launch rejected with "The form data is not valid" | An input does not match `inputSchema` | Fill the required fields with the right type |
| Approval e-mail has no links | `LOORS_APPROVAL_LINK_SECRET` (32+ chars) or a public URL is missing | Set `LOORS_APPROVAL_LINK_SECRET` and `LOORS_PUBLIC_URL` (or `approvalLinkBaseUrl` on the gate) |
| Approval link shows 404 | Link expired, forged, or the gate was cancelled | Ask for a new request; links die with the gate |
| Gate decision refused | `fourEyes` and you started the run, or a form is invalid | Ask someone else; fix the form data |
| Run fails at a gate with an SLA error | Escalation earlier than the reminder, or bad `businessHours` | Fix the gate settings; escalation must be after the reminder |
| After a restart a run is `interrupted` | Resume policy `safe` refused a node with side effects | Inspect the run; resume by hand with `resume_run` (add `force` only if repeating is safe) |
| A Telegram, Slack or email trigger is on but nothing arrives | Wrong token or password, or its server is down | See `lastError` in `get_trigger_status`; the Studio also shows it |
| Trigger events stuck as `dead` | Run failed more than `maxAttempts` times | Fix the cause; `retry_trigger_event` or `discard_trigger_event` |
| `Rendering pages needs pdftoppm` | Poppler is not installed | Install `poppler-utils` (Linux/Docker) or set `LOORS_PDFTOPPM` (Windows needs a Poppler build) |
| Template fill fails with a list of names | The JSON lacks values the template asks for | Provide them or set `allowMissing` |
| `json_validator` goes to `invalid` | A value rule failed | Read `{{judge_reason}}`: it lists every failing rule |
| External search: "not allowed to query the collection" | Your principal is not in `allow` | Edit `rag-collections.json` |
| External search: the embeddings service "returned no vector", or Qdrant errors | Missing or wrong `embeddings` | Use the embeddings model the index was built with |
| An error about a private or loopback address on HTTP, MCP or search | SSRF guard | Set `allowPrivateNetwork` on that node/server/collection, or `LOORS_HTTP_ALLOW_PRIVATE=1` |
| OAuth call refused | The host is not in the connection's `allowedHosts` | Add the exact host or `*.suffix` |
| Windows: "Credential Manager rejected…" when saving sessions | Credential quota full from old deletion markers | Markers now expire (7 days); wait or lower `LOORS_DELETION_MARKER_DAYS` |
| Dictation says the runtime cannot transcribe audio, or the speech model does not load | The llama.cpp runtime is older than its speech support | Update it in **Settings → Local engine** |
| Dictation hears nothing | Another microphone is the system default, or it is muted | Choose the microphone in the system or browser settings |
| Windows: a command says "Access is denied" or a Git Bash program does not start | The command sandbox is on | Work inside the project, or choose **No sandbox** in **Settings → General** ([chapter 3](03-agent-mode.md#shell-isolation)) |
| Shell nodes fail in a container | Unprivileged user namespaces unavailable | Run the deployment preflight; see the [Headless guide](16-headless-deployment.md#container-deployment-docker--compose) |
| Run ended `exhausted` | A budget, call limit, timeout or Loop Guard was reached | Read the message: it names which one |

## Where to look

1. The **console** (`Ctrl+J`) and the run's events (`get_run_events`).
2. `audit.jsonl` for who did what and which call was refused (`status` 401/403/429).
3. `gate_decisions.jsonl` for gate history.
4. `GET /metrics` and, if configured, your OTLP traces.
5. `loors validate <file> --service --json` for configuration problems before deploying.
6. `loors dry-run <file>` to see what a workflow would do without doing it.
