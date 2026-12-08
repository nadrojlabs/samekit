# Contributing to SameKit

Thank you for helping make cross-harness AI config sync effortless!

## Ways to Contribute

- **Report a harness adapter bug or format quirk:** Open an issue with your OS, harness version, and a sanitized config snippet (never paste real API keys).
- **Add a new AI coding harness adapter:** Implement the skills, global rules, and MCP config translation cleanly while preserving unrelated user settings and creating backups before writes.
- **Improve the macOS SwiftUI menu bar app (`macos/`):** Keep it lightweight, zero-dependency, and native to macOS 14+.

## Local Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

On macOS, build and bundle `SameKit.app` locally:

```bash
bash macos/scripts/bundle-app.sh
```

## Pull Request Checklist

1. Never weaken local-only isolation defaults (`work` and `personal` must stay out of Git unless explicitly opted in).
2. Never allow plaintext secrets into Git; ensure secret extraction and `${secret:NAME}` placeholders are covered by unit tests.
3. Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` before opening a PR.
