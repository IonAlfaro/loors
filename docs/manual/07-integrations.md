# 7. Integrations

## OAuth connections

An HTTP Connector node, an MCP server, an e-mail node or an external search collection can authenticate as a registered application instead of carrying a pasted token. Set `connection` to a connection id; Loors fetches, caches and renews the token and sets `Authorization` itself.

In the app, add them under **Settings → Accounts**, choose what each is for (mail, or files and data), press **Sign in** (the provider's page opens in your browser) and check it with **Test**. The application is registered once at the provider: in Azure as *Mobile and desktop* with the redirect `http://localhost`; in Google Cloud as a *Desktop app*. Signing in with a code is there for a machine without a browser, though many organisations block it. The authorization of a `device_code` account is kept in the system credential store (Windows, macOS, or the Secret Service on Linux); without one it lasts until Loors closes.

Passwords and keys can be saved by name on the same screen and written as `${secret:name}` wherever a node setting accepts `${VAR}`. They are stored in the system credential store, and only what you type into a setting is expanded, never data produced by the run. MCP server settings do not read named secrets yet.

Connections live in `connections.json` in the data directory and hold no secrets: `clientSecret` must be `${secret:name}` or `${ENV_VAR}`.

| Key | Meaning |
| :--- | :--- |
| `id` | Lowercase letters, digits, `-`, `_` |
| `preset` | `ms365` (needs `tenant`) or `google`; fills token URL, device URL, scope and allowed hosts |
| `grant` | `client_credentials` (service account), `authorization_code` (a person signs in in the browser, desktop only) or `device_code` (they type a code) |
| `service` | With a preset, `mail` asks for IMAP/SMTP permissions and hosts |
| `tokenUrl`, `deviceUrl`, `clientId`, `clientSecret`, `scope` | Provider settings (plain `http` for loopback only) |
| `allowedHosts` | Hosts that may receive the token: exact names or `*.suffix`. Required; a bare `*` is refused |

RPCs: `list_connections` (approver and up), `save_connection`, `delete_connection`, `authorize_connection_start`, `authorize_connection_poll` (`deploy` and up; without `full` an existing account cannot be changed). For `device_code`, `authorize_connection_start` returns a code and URL for the person; `authorize_connection_poll` completes it.

Security: the token goes only to `allowedHosts` and never after a redirect to another host; refreshes are single-flight per connection and happen 60 s before expiry; a `401` invalidates the cached token and retries once; refresh tokens are kept in the OS credential store, or encrypted with `LOORS_SECRET_KEY_FILE` on a server without one ([chapter 16](16-headless-deployment.md)) — with neither they stay in memory and the account must be authorised again after a restart.

### Registering the application

Each organisation registers Loors once, as its own application; then people only sign in. Menu names are those of the providers' portals and may change. These steps have not yet been tried against a real Microsoft 365 or Google account.

**Microsoft 365** ([entra.microsoft.com](https://entra.microsoft.com); in many organisations only an administrator can do this)

1. **App registrations → New registration.** Name it Loors and keep "Accounts in this organizational directory only".
2. **Authentication → Add a platform → Mobile and desktop applications**, with the redirect URI `http://localhost`.
3. On the same page, turn on **Allow public client flows** if anyone signs in with a code (a server always does).
4. **API permissions → Add a permission**, all *delegated*:
   - Mail: `IMAP.AccessAsUser.All` and `SMTP.Send` (Office 365 Exchange Online), with `offline_access`, `openid` and `email`.
   - Files and data: `Files.ReadWrite.All` and `Sites.ReadWrite.All` (Microsoft Graph). Ask for less if the workflows need less.

   An administrator may have to press **Grant admin consent**.
5. From **Overview**, copy the **Application (client) ID** and the **Directory (tenant) ID** into the account in Loors.

For mail, the mailbox must also allow IMAP and authenticated SMTP.

**Google** ([console.cloud.google.com](https://console.cloud.google.com))

1. Create a project, and under **APIs & Services → Library** enable what will be used (Gmail, Drive, Sheets).
2. Fill in the **OAuth consent screen**. While it is in testing, add each person as a *test user*; their sign-in then expires after 7 days. A Workspace organisation can choose *Internal* instead.
3. **Credentials → Create credentials → OAuth client ID → Desktop app.**
4. In Loors, save the client secret under **Settings → Accounts → secrets** (for example `google-client`), and add the account with the client ID and `${secret:google-client}`.
5. To work with Drive files that already exist (the "Cloud File" step), type `openid email https://www.googleapis.com/auth/drive` in **Permissions (scope)** when adding the account. The default `drive.file` only covers files Loors itself created.

Google does not allow mail access with a code, so a server cannot use a Google mail account this way.

### E-mail with OAuth (XOAUTH2)

The `email` node and e-mail trigger accept `connection` instead of a password: IMAP `AUTHENTICATE XOAUTH2`, SMTP `AUTH XOAUTH2`. The mail host must be in the connection's `allowedHosts`. Microsoft 365 needs explicit mail scopes and hosts:

```json
{ "id": "ms365-mail", "preset": "ms365", "tenant": "contoso.onmicrosoft.com",
  "grant": "device_code", "clientId": "…", "clientSecret": "${MS_MAIL_SECRET}",
  "scope": "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send",
  "allowedHosts": ["outlook.office365.com", "smtp.office365.com"] }
```

With `client_credentials` use scope `https://outlook.office365.com/.default`, grant the app the IMAP/SMTP application permissions in Entra and create a service principal per mailbox in Exchange Online; SMTP AUTH must be enabled. Gmail: scope `https://mail.google.com/`, hosts `imap.gmail.com` and `smtp.gmail.com`.

## MCP

Servers run locally (`command`, `args`, `envJson`) or remotely (`url`). Remote servers speak MCP Streamable HTTP (POST per message, JSON or SSE answer, `Mcp-Session-Id` and `MCP-Protocol-Version` on later requests, `DELETE` to close).

| Key | Meaning |
| :--- | :--- |
| `url` | Endpoint; plain `http` only for loopback or a server marked private without OAuth |
| `connection` | OAuth connection whose token is sent (renewed once after a `401`) |
| `headers` | Extra headers; credential-like names must use `${ENV_VAR}` |
| `allowPrivateNetwork` | This server is on a private network; lifts the SSRF guard for it only (`LOORS_HTTP_BLOCK_PRIVATE=1` still wins) |

Redirects are never followed; server-initiated requests (sampling, roots) are ignored; Isolated Workflow mode disables MCP. Configure globally in **Settings → MCP** or `mcp_servers.json`, or per workflow with an `mcp_server` node.

## Slack (Socket Mode)

A `trigger` with `triggerType: slack` connects out over a WebSocket: no public URL, port or proxy. Create a Slack app with Socket Mode, an app-level token (`xapp-…`, scope `connections:write`), the `app_mentions:read` and `im:history` events and, to answer, a bot token (`xoxb-…`, scope `chat:write`).

| Key | Meaning |
| :--- | :--- |
| `slackAppToken` | App-level token (`${ENV_VAR}` allowed; required) |
| `slackBotToken` | Bot token given to the run's Slack notify nodes |
| `slackAllowedChannels`, `slackAllowedUsers` | Comma-separated ids; at least one list is required, and when both are set both must match |

It reacts to `@app` mentions, direct messages and slash commands; bot messages, edits and chatter are ignored. The text goes into `payloadTemplate`. The Slack event id is the idempotency key, so a redelivered message starts one run. A `notify` node with `channel: slack` replies via `chat.postMessage` (`botToken` + `chatId`) or an incoming webhook (`webhookUrl`); inside a Slack-triggered run empty `chatId`, `botToken` and `threadTs` are filled from the message so the reply lands in the same thread.

## Telegram

`triggerType: telegram` long-polls the Bot API (`botToken`, mandatory `allowedChatId` list, persisted offset). The text of a message, or the caption of a photo, video or file, is the payload; the file itself is not downloaded. A `notify` with `channel: telegram` inherits token and chat from a Telegram trigger when left empty. With `scheduleMinutes` the same service also runs on its own between messages, one run after another, and receives `scheduleMessage`; the time of the last one is kept, so a computer that is off at night still gets it when it starts. The **Price tracker** template is built on this. A `human_gate` with a token and chat id can also be decided by replying `aprobar CODE` / `rechazar CODE: reason`.

## Webhooks

A webhook trigger has its own listener (`webhookHost`/`webhookPort`) with a Bearer `webhookToken`, and `serve` exposes every running service at `POST /webhooks/<service id>` on the panel port. That route does not take the panel token: each service checks its own bearer token or HMAC signature (`webhookSigningSecret`, 16+ characters, `${ENV_VAR}`; provider signature formats are supported), and each call is audited as `webhook`. An unknown or stopped service answers 404. Webhook listeners accept 2 MiB bodies and up to 32 concurrent connections.

## E-mail

The `email` node fetches (IMAP), sends (SMTP) or drafts. The e-mail trigger works in `webhook`, `poll_api` or `imap` mode, with `allowedSenders` and message-id de-duplication. Use `connection` for OAuth. Gate notification e-mails are configured on the gate ([chapter 8](08-human-gates.md)).

## Microsoft Teams

`notify` with `channel: teams` posts a card to a channel or chat. In Teams open the channel's menu → **Workflows** → "Post to a channel when a webhook request is received", and put the address it gives in `webhookUrl`. Anyone with that address can post there, so keep it as a secret (`${secret:teams}`). It also works as a failure alert (`onFailure`). The message is cut at 8,000 characters.

## HTTP requests

`http_request`, custom nodes with the `http` runner and `notify` (Discord, webhook) validate every URL, DNS answer and redirect (up to 5 hops) against loopback, private, link-local/IMDS, CGNAT and internal names, strip `Authorization` across redirects and cap responses at 8 MiB. `allowPrivateNetwork` (per node) or `LOORS_HTTP_ALLOW_PRIVATE=1` allows internal targets; `LOORS_HTTP_BLOCK_PRIVATE=1` forbids them everywhere.

## Databases

The `database` node runs one SQL statement against SQLite (bundled; a file inside the workspace), PostgreSQL, MySQL/MariaDB, SQL Server or Oracle.

- **Read-only by default.** Reads use read-only sessions where the engine has them and accept only row-returning statements; writes need `mode: "write"` explicitly. Also give the database user only the permissions the workflow needs.
- **No injection by construction.** `query` is static SQL with one statement and placeholders (`?`, `$1`, `@P1`, `:1`); values go in `paramsTemplate`, a JSON array rendered and bound as parameters. `{{variables}}` inside `query` are rejected at validation. Convert text with `{"type": "int|float|bool|text|json", "value": "{{x}}"}`.
- **Connection** is an environment variable (`${DB_URL}`) holding the URL: `postgres://…`, `mysql://…`, `mssql://user:pass@host:1433/db`, `oracle://user:pass@host:1521/SERVICE`. Passwords are masked in errors. Server policy: `LOORS_DB_ALLOWED_HOSTS`, `LOORS_DB_REQUIRE_TLS=1`, `LOORS_DB_TLS_ACCEPT_INVALID_CERTS=1`.
- **SQL Server** connections are encrypted by default (`?encrypt=off` to opt out, `?encrypt=strict` for TDS 8) and the certificate must be trusted unless `?trust_server_certificate=true`. Named instances and Windows authentication are not supported.
- **Oracle** needs Oracle Instant Client on the machine; PL/SQL blocks are not supported.
- **SQLite** always denies `ATTACH`, `DETACH`, `PRAGMA`, `load_extension`, `readfile`, `writefile`.
- Limits: `maxRows` (default 200, cap 10 000), 1 MiB of results, `timeoutSeconds` (default 30, max 600). Isolated Workflow mode rejects this node. Treat database text as untrusted input for any agent that reads it.
- After a human gate, a write-mode `database` node can log who decided, when and why using the `{{gate_*}}` variables.

Full engine-by-engine detail: [Headless guide, Database node](16-headless-deployment.md#database-node-database).
