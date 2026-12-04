# 9. Operators and the Inbox

The Inbox lets a non-technical person do their part of a process without seeing a graph: decide the gates waiting for them, launch the workflows published for them, and download results.

## Roles

| Role | What it can do |
| :--- | :--- |
| `readonly` *(default if omitted)* | `GET /metrics`, `POST /api/auth/verify`, `GET /api/workflows`, read-only RPCs (`ping_engine`, `list_*`, `get_trigger_status`…) |
| `approver` | `readonly` plus listing and deciding human gates and reading run history and result files |
| `operator` | `approver` plus listing and launching published workflows; no arbitrary graphs, no library access |
| `execute` | Everything `operator` can do, plus stopping runs and trigger services |
| `full` (`admin`) | The full RPC surface, `POST /api/runs`, the `/api/events` stream |

Effective rights are `min(token role, LOORS_HEADLESS_RPC_ACCESS)`. Behind an authenticating proxy, `LOORS_TRUSTED_PROXY_USER_HEADER` records the upstream user in the audit log, and `LOORS_TRUSTED_PROXY_GROUPS_HEADER` + `LOORS_GROUP_ROLES` (`loors-ops=execute,loors-admins=full,loors-approvers=approver`) map SSO groups to roles, never above the proxy token's own role; a request with no mapped group is `readonly`. Use this only when the proxy strips the header from incoming requests and is the sole holder of the token.

`operator` used to be an alias of `execute`; it is now its own role. Tokens that relied on the alias must say `execute`.

## What each role sees in the web panel

`execute` and `full` get the Studio. `readonly`, `approver` and `operator` get the Inbox as a full page with a **Sign out** button. The panel learns the role from the `whoami` RPC, which every role may call.

## Publishing a workflow

On the entry node (`task_input` or `trigger`), in the Inspector, section **Publish for operators**:

| Setting | Meaning |
| :--- | :--- |
| `publishedForOperators` | `true` to list it in the Inbox |
| `description` | One line shown to operators |
| `inputSchema` | JSON Schema object; its flat fields (text, number, boolean, `enum`) become the form; `required` fields are marked |
| `artifacts` | **Files to keep from this run** (see below) |

When an operator launches, the server checks the inputs against the schema, then writes them into the entry node's text (`prompt`, or `payloadTemplate` on a trigger): `{{input.name}}` is replaced where it appears, otherwise an `Inputs:` list is appended. `{{` inside a value is broken up so typed text can never act as one of the run's variables. Each launch gets its own tab, and the run is recorded as started by the caller (this is who the four-eyes rule excludes). A workflow that does not exist and one that is not published answer identically.

What a published workflow can do (shell, HTTP, e-mail…) is what its builder gave it. Publish only what an operator should be able to trigger.

## The Inbox

Open it from the rail (inbox icon) or as the whole page for inbox-only roles. It refreshes every 10 seconds and each list is independent.

1. **Waiting for your decision**: pending gates with their form, four-eyes note and SLA state.
2. **Start something**: published workflows with their form. Press **Run**; invalid input is rejected by the server with a message.
3. **Recent runs**: status and time, with a **files** list for finished runs.

## Result files

Set `artifacts` on the entry node to patterns relative to the project folder (comma or line separated), for example `report.pdf, out/*.csv`. `*` and `?` work in the file name only; absolute paths, `..` and wildcards in folder names are ignored.

When a run ends, regular files that match and were created or changed since the run started are copied to `<data dir>/runs/<run id>/artifacts/`. Symbolic links are never followed, and the limits are 100 files, 32 MiB per file and 256 MiB per run.

- `list_run_artifacts` (`runId`) lists `{name, size}` (roles `approver`+).
- `GET /api/runs/<run id>/artifacts/<file name>` downloads one file (`Content-Disposition: attachment`, `nosniff`, locked-down CSP; audited as `download_run_artifact`). The name must match a kept file exactly.

Not covered: files of a run resumed after a restart only include changes since the restart; no automatic cleanup yet; no streaming or ranges.

## Known limits

The Inbox lists recent runs of everyone (no filter by launcher yet); operators cannot stop runs; file uploads as launch input are not supported; the desktop app does not expose the operator RPCs.
