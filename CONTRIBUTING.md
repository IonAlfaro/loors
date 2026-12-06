# Contributing to Loors

Thank you for your interest in contributing to **Loors**! We welcome bug reports, feature suggestions, documentation improvements, custom node templates, and pull requests.

## Development Setup

### Prerequisites
- **Node.js** 20+
- **Rust** stable toolchain (`rustup`, `cargo`)
- Platform-specific Tauri v2 dependencies (see [Tauri Prerequisites](https://v2.tauri.app/start/prerequisites/))

### Run in Development Mode
```bash
npm install
npm run tauri dev
```

### Run Tests & Checks
```bash
# Frontend TypeScript check + production build
npm run build

# Rust unit & CLI E2E tests
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --skip e2e_browser --test-threads=1

# Pure headless CLI E2E tests (no Tauri / WebKitGTK required)
cargo test --locked --no-default-features --manifest-path src-tauri/Cargo.toml --test cli_e2e -- --test-threads=1

# Rust linters (desktop + pure headless CLI)
cargo clippy --locked --all-targets --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo clippy --locked --no-default-features --manifest-path src-tauri/Cargo.toml --bin loors-cli -- -D warnings
```

## Pull Request Guidelines
1. Keep PRs focused on a single feature, fix, or refactor.
2. Add unit tests for new Rust engine, inference, or tool logic.
3. Ensure `npm run build` and `cargo test` pass with zero warnings.
4. Keep UI strings localized in both English (`en`) and Spanish (`es`) in `src/i18n.ts` (English is the default).
5. Write backend text (error messages, tool results, prompts, logs) in English only; Spanish belongs in the UI translation (`src/i18n.ts`). The few exceptions are the bilingual native dialogs and the replies the app recognises (`aprobar`, `rechazar`).
6. Run `cargo fmt` before committing; CI fails on unformatted Rust.
7. Avoid adding unnecessary external dependencies when standard library or existing crates/APIs suffice.

## Reporting Issues
Use the [Bug Report](.github/ISSUE_TEMPLATE/bug_report.md) or [Feature Request](.github/ISSUE_TEMPLATE/feature_request.md) templates and include your OS, GPU/backend (or API provider), and reproduction steps.

## License & Contributions
Loors is licensed under the [FSL-1.1-MIT](LICENSE). By submitting a pull request or contribution, you agree that your contribution will be licensed under the project's license and that the project maintainer may distribute and relicense it (including under commercial licenses).
