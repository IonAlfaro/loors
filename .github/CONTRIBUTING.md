# Contributing to Loors

Thank you for your interest in contributing to **Loors**! We welcome bug reports, feature suggestions, documentation improvements, custom node templates, and pull requests.

## Development Setup

### Prerequisites
- **Node.js** 20+
- **Rust** stable toolchain (`rustup`, `cargo`)
- Platform-specific Tauri v2 dependencies (see [Tauri Prerequisites](https://v2.tauri.app/start/prerequisites/))

### Run in Development Mode
```bash
npm ci
npm run tauri dev
```

### Run Tests & Checks
```bash
# Frontend: types and production build, lint, logic tests, component tests
npm run build
npm run lint
npm run test:frontend
npm run test:components

# The interface in a real browser, with no backend behind it
npm run test:e2e

# Rust formatting
cargo fmt --check --manifest-path src-tauri/Cargo.toml

# Rust unit & CLI E2E tests
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --skip e2e_browser --test-threads=1

# Pure headless CLI E2E tests (no Tauri / WebKitGTK required)
cargo test --locked --no-default-features --manifest-path src-tauri/Cargo.toml --test cli_e2e -- --test-threads=1

# Rust linters (desktop + pure headless CLI)
cargo clippy --locked --all-targets --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo clippy --locked --no-default-features --manifest-path src-tauri/Cargo.toml --bin loors -- -D warnings
```

## Understanding the code
Read [docs/architecture.md](../docs/architecture.md) first: it maps the backend modules, the agent turn, the workflow run and the frontend.

## Extending Loors

**A new node kind**
1. Declare its ports and resume policy in `src/types/workflow-contract.json`; the UI, CLI validation, executor and resume policy all read it.
2. Add its display blueprint in `src/types/graph/blueprints.ts` and an Inspector section in `src/components/inspector/sections/`, listed in `src/components/inspector/nodeSections.ts`.
3. Add its row to the table in `src-tauri/src/engine/types/node_kind.rs` (does it reach outside the run, may it run isolated, which variable holds its output) and its arm to `run_node_live` in `src-tauri/src/engine/executor.rs`, with the logic in its own file (see `engine/executor/nodes/` or the `*_node.rs` files). Return `NodeStepOutcome::Continue(port)` or `Finish(outcome, summary)`.
4. Write the UI strings in English in the code and add their Spanish to `src/translations/es/` (the name and guide of the node go in `src/i18n.ts`), and document the node in `docs/manual/05-node-reference.md`; the Workflow Designer reads that chapter.
5. Cover it with an engine test that runs a small graph (see `engine/executor/ingest_node.rs` for an example).

**A new agent tool**
1. Add its row to `src-tauri/src/tool_rules.rs`: what it does, when it asks for permission, who is offered it and whether the model sees it from the first step.
2. Define it in `tools/catalog.rs` and give it a handler under `src-tauri/src/tools/` (and `tools/dispatch.rs` if it needs routing).
3. A tool that is `Reviewed` also needs its case in the safety review (`agent_chat/tool_safety.rs`), and one that asks every time goes in `ALWAYS_ASK_TOOLS` (`src/components/agent/agentHelpers.ts`); a test compares the two lists. Tools that touch the network or the shell go through the existing guards; do not bypass them.

**A new command for the UI**
Register it for the desktop in `src-tauri/src/desktop.rs` and for the server in the file of its topic under `src-tauri/src/headless/rpc_commands/`, and decide which roles may call it in `headless/rpc.rs`; the UI calls it through `invoke` in `src/lib/bridge.ts`, which reaches both.

## Code style for larger changes
Start every Rust module with a `//!` line that says what it is for, and every file of the interface with a `/** */` one, at the top or on what it exports; `tests/projectDocs.test.mjs` checks it, and checks that the links and the files named in the documentation exist. Say in a comment why, not what.

Keep functions short. Values that travel together go in a struct (`NodeCall` in the executor, `Service` in the triggers), not in a list of ten arguments. When one grows past a screen, split it into a struct that carries the context with one method per phase, plus small helpers; turn early returns into `Result` with `?`. Do not refactor `windows_appcontainer.rs` or `broker_workspace/source.rs` for style.

## Pull Request Guidelines
1. Keep PRs focused on a single feature, fix, or refactor.
2. Add unit tests for new Rust engine, inference, or tool logic.
3. Run the checks above; CI runs them too and treats Clippy warnings as errors.
4. Keep every UI string in both languages: English in the code, Spanish in `src/translations/es/`. A text without its translation does not compile.
5. Write backend text (error messages, tool results, prompts, logs) in English only; Spanish belongs in the UI translation. The few exceptions are the bilingual native dialogs and the replies the app recognises (`aprobar`, `rechazar`).
6. Run `cargo fmt` before committing; CI fails on unformatted Rust.
7. Avoid adding unnecessary external dependencies when standard library or existing crates/APIs suffice.

## Reporting Issues
Use the [Bug Report](ISSUE_TEMPLATE/bug_report.md) or [Feature Request](ISSUE_TEMPLATE/feature_request.md) templates and include your OS, GPU/backend (or API provider), and reproduction steps.

## License & Contributions
Loors is licensed under the [FSL-1.1-MIT](../LICENSE). By submitting a pull request or contribution, you agree that your contribution will be licensed under the project's license and that the project maintainer may distribute and relicense it (including under commercial licenses).
