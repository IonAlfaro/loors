# 12. Security and privacy

Loors assumes a trusted internal network (or VPN), one server per organisation, and defence in depth around anything that leaves the run.

## Authentication and roles

- `serve` requires a Bearer token on non-loopback hosts (`--no-auth` is for loopback only). Tokens: at least 32 printable ASCII characters, from `--token-file`, `LOORS_TOKEN` or a tokens file.
- Tokens file: a regular file with mode `600`; symlinks are rejected. Each token has an `id` and a role ([chapter 9](09-operators.md#roles)). Tokens are compared in constant time (HMAC-SHA256 across the whole list).
- `LOORS_HEADLESS_RPC_ACCESS` is a global ceiling on every token.
- Behind an authenticating reverse proxy use the trusted-proxy headers for identity and SSO groups; the proxy must strip them from incoming requests.
- Failed logins are rate limited (HTTP 429). Hostile HTTP is rejected by the gateway (header size, timeouts, duplicate headers, 32 MiB bodies).

## Four eyes, approval links and webhooks

- Four eyes uses verified identities; link decisions map to the same identity.
- Approval links are HMAC-signed, single use, expiring, and decide only on `POST`.
- Webhook services verify their own bearer token or HMAC signature; the panel token is never accepted there.

## Outbound traffic

- **SSRF guard** on HTTP, custom HTTP nodes, notify, MCP, knowledge ingest and external search: private, loopback, link-local/IMDS, CGNAT, reserved and internal names are refused, after DNS resolution, on redirects and again when the connection is opened, so a name that changes its answer after the check is refused too. Per-node or per-server `allowPrivateNetwork` lifts it except for the addresses where cloud machines hand out their credentials (`169.254.0.0/16` and equivalents), which only `LOORS_HTTP_ALLOW_PRIVATE=1` opens; `LOORS_HTTP_BLOCK_PRIVATE=1` overrides everything. The sign-in addresses of OAuth connections may be internal when someone with the `full` role adds them, never those cloud addresses.
- **Agent browser**: it opens public pages and files of the workspace. Pages served by this computer (`localhost`) are refused, except in an Agent step with `allowLocalPages`, which lets it try out a program it builds; that step could also open other local pages you have running. Other machines of the local network are always refused, and `LOORS_HTTP_BLOCK_PRIVATE=1` refuses the local pages too.
- **OAuth tokens** go only to a connection's `allowedHosts`.
- **Secrets** belong in environment variables (`${NAME}`); the run store keeps the graph as written, so never paste secrets into a workflow.
- **Personal data** can be tokenized, masked or blocked before reaching cloud models ([chapter 6](06-models-and-providers.md#personal-data-redaction)).

## Execution safety

- Agent permission levels and shell isolation ([chapter 3](03-agent-mode.md)); Linux credential masking; `LOORS_REQUIRE_ISOLATED_TOOLS=1` with `LOORS_ISOLATED_WORKSPACE` enforces Isolated Workflow mode (strict workspace containment, audited node types and agent tool allow-list, MCP/skills/RAG/HTTP/database disabled).
- On Windows the command sandbox is off until you choose it. It stops commands from changing anything outside the project, but not from reading your files or sending them over the network: keep the permission levels for that.
- Agent Mode checks finished work with the command it finds in the project. That command is code of the project: in **Turbo** it runs without asking, like any other.
- Agent Mode follows the `AGENTS.md` or `CLAUDE.md` of the workspace ([chapter 3](03-agent-mode.md#project-instructions)). It is text from the project: it cannot change permissions, and a link to a file outside the project, or to one that is not Markdown, is ignored. It is not loaded in Isolated Workflow mode.
- Database nodes: read-only by default, static parameterised SQL, host allow-list and TLS policy.
- Paths for templates, documents, artifacts and downloads are confined to their folder; symlinks are never followed.
- Deleted-session markers on Windows expire after 7 days (`LOORS_DELETION_MARKER_DAYS`).

## Audit and traceability

Everything protected is in `audit.jsonl`; every gate outcome in `gate_decisions.jsonl`; run history, usage and checkpoints in `loors.db`. Forward metrics and traces to your own stack ([chapter 11](11-testing-and-operations.md)).

## Hardening checklist

1. Run behind TLS (reverse proxy) on an internal network; do not expose to the internet.
2. One token per person or service, least role; rotate by editing the tokens file and restarting.
3. Set `LOORS_HEADLESS_RPC_ACCESS` to the ceiling you actually need.
4. Keep secrets in environment variables; restrict the data directory (`0700`).
5. Set `LOORS_PII_POLICY=tokenize` if cloud models see business data.
6. Set `LOORS_DB_ALLOWED_HOSTS` and `LOORS_DB_REQUIRE_TLS=1` if you use databases.
7. Set `LOORS_APPROVAL_LINK_SECRET` (32+ characters) and `LOORS_PUBLIC_URL` only if you use approval links.
8. Use `fourEyes` on gates that need independent approval; publish only workflows operators should trigger.
9. Back up the data directory; set `LOORS_RUN_RETENTION_DAYS` to your policy.
10. Verify release signatures before installing.

Report vulnerabilities privately as described in `.github/SECURITY.md`.

## Known gaps

Behind an outbound proxy the proxy resolves names itself, so the check when connecting does not apply there; no rate limit of its own on `/approve`; per-document permissions in external search are not synchronised; OAuth refresh tokens live only in memory on Linux without a keyring.
