# Security Policy

## Reporting a Vulnerability

Loors executes local shell commands, edits workspace files, and connects to external AI APIs when authorized by the user. We take security seriously.

If you discover a security vulnerability (for example, a permission bypass in `Read-only` or `Auto` safety review mode, path traversal, or credential leakage):

1. **Do not** open a public GitHub issue with exploit details.
2. Report it privately using GitHub's **Security Advisories** ("Report a vulnerability" under the **Security** tab of this repository).
3. Include a clear description, affected version, and minimal reproduction steps.

We will acknowledge your report promptly and work on a fix before public disclosure.

## Security Model Notes
- **API Keys**: Stored locally in your OS user data directory (`providers.json`, or `<LOORS_DATA_DIR>/providers.json`) and never transmitted anywhere except directly to the configured provider endpoint. Environment variable references (`${OPENAI_API_KEY}`, `${ANTHROPIC_API_KEY}`, etc.) are supported and auto-detected when no explicit key is stored.
- **Tool Permissions & Sandbox**: Agent Mode supports four explicit permission tiers (`Read-only`, `Ask`, `Auto` with AI safety review, and `Turbo`). On Linux, `bubblewrap` standard isolation masks sensitive `$HOME` credential directories/files (`.ssh`, `.aws`, `.kube`, `.gnupg`, `.azure`, `.docker`, `.config/gcloud`, `.config/gh`, `.netrc`, `.git-credentials`, `.npmrc`, `.cargo/credentials*`, etc.). Strict isolated workflow mode (`LOORS_ISOLATED_WORKSPACE`) confines agents and shell nodes to the authorized project tree and restricts tools to an audited allowlist.
- **SSRF Protection**: Outbound `http_request` and `notify` webhook calls block private/RFC1918 networks, loopback, cloud metadata endpoints (`169.254.169.254`, `metadata.google.internal`), IPv6 ULA/link-local/`::ffff:*`, and non-HTTP(S) schemes across both DNS resolution and redirects (stripping `Authorization` headers across redirects).
- **Headless Server Auth, RBAC & Audit**: Non-loopback `loors-cli serve` requires strong Bearer tokens (min 32 printable ASCII chars) verified in constant time (HMAC-SHA256). `--tokens-file` enforces per-token roles (`readonly`, `execute`, `full`, defaulting fail-closed to `readonly`) capped by `LOORS_HEADLESS_RPC_ACCESS`, with structured JSONL audit logging (`audit.jsonl`, `0600` on Unix) and rate-limited authentication failure budgets.
- **Local-First**: When using embedded `llama.cpp`, all prompts, files, and inference stay 100% on your machine.

## Code Signing Policy

Free code signing provided by [SignPath.io](https://signpath.io), certificate by [SignPath Foundation](https://signpath.org).

### Roles & Release Integrity
- **Authors / Committers**: Public contributors via pull requests and repository maintainers.
- **Reviewers & Approvers**: Repository maintainers who review changes, tag releases (`v*`), and approve signing requests in SignPath.
- **Build & Signing Pipeline**: Official Windows installers (`.exe` / `.msi`) are built exclusively on GitHub-hosted runners from tagged commits via `.github/workflows/release.yml` and submitted directly as GitHub Actions artifacts to SignPath.

### Privacy Policy
- Loors does **not** collect telemetry, analytics, crash reports, or personal data.
- All local models, workspaces, session logs, and credentials stay on the user's machine.
- Outbound network requests only occur when explicitly initiated by the user (e.g., downloading `llama.cpp` or GGUF models from Hugging Face, checking GitHub Releases for updates, calling a user-configured external AI API, or running web/browser tools).
