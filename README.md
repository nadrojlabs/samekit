# samekit

[![Release](https://img.shields.io/github/v/release/nadrojlabs/samekit?color=10B981&label=release)](https://github.com/nadrojlabs/samekit/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-slate)](https://samekit.dev)
[![Website](https://img.shields.io/badge/site-samekit.dev-0EA5E9)](https://samekit.dev)

**One kit across every AI coding harness and machine.**

> **Site & guides:** **[samekit.dev](https://samekit.dev)** · [5-Harness Config Paths](https://samekit.dev/guides/ai-harness-config-paths) · [vs. Symlinks & Dotfiles](https://samekit.dev/compare/samekit-vs-symlinks)

<p align="center">
  <img src="https://github.com/nadrojlabs/samekit/releases/download/v0.1.4/samekit-demo.gif" alt="SameKit syncing AI coding skills, rules, and MCP servers across harnesses and machines" width="900" />
</p>

Most developers bounce between Antigravity, Claude Code, Grok Build (formerly Cursor), Codex CLI, and Gemini CLI, often across a work laptop and one or more personal computers. Every tool stores skills, global rules, and MCP servers in a different folder and format.

`samekit` is a single-binary cross-platform Rust sync engine (macOS, Linux, and Windows) with an optional 3.7 MB native SwiftUI macOS menu bar app (`SameKit.app`). It gives you true two-way sync across all five harnesses, strict **local-only work and personal profile isolation by default**, **one-command private GitHub setup (`samekit connect`)**, **automatic Keychain secret extraction**, and **smart 401 OAuth probing**.

## What It Syncs

| Harness | Skills | Global Rules | MCP Config | Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Antigravity** | `~/.gemini/config/skills/` | `~/.gemini/config/rules/*.md` | `~/.gemini/config/mcp_config.json` | Native JSON `mcpServers` + per-file rules |
| **Claude Code** | `~/.claude/skills/` | `~/.claude/CLAUDE.md` (managed block) | `~/.claude.json` | Preserves your notes outside SameKit markers |
| **Grok Build** (formerly Cursor) | `~/.cursor/skills/` | `~/.cursor/rules/*.mdc` (auto frontmatter) | `~/.cursor/mcp.json` | Adds and strips `alwaysApply` YAML frontmatter. Grok Build still uses the `~/.cursor/` folder |
| **Codex CLI** | `~/.codex/skills/` | `~/.codex/AGENTS.md` (managed block) | `~/.codex/config.toml` (`[mcp_servers.*]`) | Comment-preserving TOML editor |
| **Gemini CLI** | `~/.gemini/skills/` | `~/.gemini/GEMINI.md` (managed block) | `~/.gemini/settings.json` | Preserves theme and unrelated CLI settings |

No fragile symlinks. All non-SameKit notes, settings, and comments stay untouched, and automatic local snapshots are saved to `~/.samekit/backups/` before any harness file is modified. Only valid skill directories containing a `SKILL.md` manifest are imported.

## Key Features

- **Cross-platform single Rust binary**: Native builds for macOS (Apple Silicon & Intel), Linux (`x86_64` & `arm64`), and Windows (`x86_64`) with zero Node, Python, or Electron runtime dependencies.
- **Local-only profiles by default**: `work` and `personal` live in `~/.samekit/local-profiles/` and sync across every harness on that computer without ever touching Git. Only `shared` pushes to your private Git repo.
- **One-command GitHub setup (`samekit connect`)**: Auto-detects GitHub CLI (`gh`) login, creates a private `<user>/samekit-store` repo on your first machine or attaches your existing private repo on a new machine, safely merges unrelated histories without losing local configs, and also accepts any custom private Git URL (`--remote <url>`).
- **Multi-machine personal sync without leaking to work**: Own two personal computers? Opt `personal` into Git once (`samekit profile mode personal git` or click the `Local` badge in the menu bar). When you run `samekit connect` on a second personal machine, SameKit auto-detects `profiles/personal/` in your repo and enables Git sync for `personal` automatically. Your work machine only activates `shared` + local `work`, so personal items never land on your work laptop and work items never enter Git.
- **Automatic Keychain secret extraction & portable paths**: API keys and Bearer tokens are extracted into your local secret store (macOS Keychain `dev.samekit.secrets`, or a `chmod 0600` local store on Linux and Windows) and written as `${secret:NAME}` placeholders in Git. Local home paths normalize to `~/` across different OS usernames.
- **Smart 401 OAuth probing**: Loopback MCP servers (`localhost`, `127.0.0.1`, `::1`) and public HTTP endpoints returning `2xx` sync silently. Only remote OAuth-gated servers returning `401` (such as Atlassian or Linear) raise a sign-in card with a harness-aware **Sign In** or **Open App** action.
- **Two-way 3-way hash sync & conflict resolution**: Tracks SHA256 baselines per harness in `state.json`. Edit a skill in Grok Build, Claude Code, or Antigravity and SameKit propagates it cleanly; divergent edits pause as an explicit conflict so you can pick the winner.
- **Per-harness toggles, bulk moves, and machine-local ignores**: Enable or pause individual harnesses per machine (`samekit harness set`), bulk-move entire categories (`samekit move-all skills shared`), filter imports (`samekit import --only mcps`), or leave specific items unmanaged (`samekit ignore add`).

## Install (1 command, automatic setup)

```bash
# macOS (Homebrew): installs SameKit.app + CLI and launches the menu bar app automatically
brew install nadrojlabs/tap/samekit

# macOS / Linux (curl): installs CLI (+ launches SameKit.app on Mac; runs connect + systemd watch on Linux)
curl -fsSL https://samekit.dev/install.sh | sh

# Windows (PowerShell, no admin required): installs samekit.exe, runs connect, and starts login background sync
irm https://samekit.dev/install.ps1 | iex
```

## Quick Start

### 1. Initialize on your first machine

```bash
# On a work computer (new items default to local-only `work` so company configs never leak):
samekit init --profiles shared,work --default-profile work

# On a personal computer:
samekit init --profiles shared,personal --default-profile shared
```

### 2. Import existing skills, rules, and MCPs

```bash
# Preview everything installed across your harnesses without writing any files
samekit import --dry-run

# Import all items, or filter by category and target profile
samekit import --only skills --profile shared
samekit import --only rules --profile shared
samekit import --only mcps --profile work
```

### 3. Connect your private Git repo in one command

```bash
# Auto-detects `gh` login and creates or attaches private `<user>/samekit-store`
samekit connect

# Or paste any private Git URL (GitHub, GitLab, Gitea, self-hosted SSH/HTTPS)
samekit connect --remote git@github.com:you/samekit-store.git

# Check GitHub CLI login status only
samekit connect --check
```

### 4. Sync across every harness and machine

```bash
samekit sync --dry-run
samekit sync
samekit status
```

### 5. Syncing two personal machines (while keeping work isolated)

```bash
# On Personal Mac #1: opt `personal` into your private Git repo
samekit profile mode personal git
samekit sync

# On Personal Mac #2: initialize with `shared,personal` and connect
samekit init --profiles shared,personal --default-profile shared
samekit connect
# SameKit auto-detects `profiles/personal/` in your private repo and enables Git sync for `personal`!
```

Your work laptop only activates `shared,work`, so it pulls `shared`, keeps `work` strictly local, and never pulls `personal`.

## Directory Layout (`~/.samekit/`)

```text
~/.samekit/
├── machine.toml           # Local only: active profiles, harness toggles, ignored items, Git remote
├── state.json             # Local only: 3-way SHA256 baselines per harness
├── backups/               # Automatic local snapshots before any harness config write
├── local-profiles/        # Never pushed to Git (syncs across all harnesses on this machine)
│   ├── work/              # Company skills, rules, and MCPs stay strictly local
│   └── personal/          # Local by default; opt into Git in 1 click for multi-machine sync
└── store/                 # Your private Git repo (synced across connected machines)
    ├── samekit.toml
    └── profiles/
        └── shared/
            ├── skills/<name>/SKILL.md
            ├── rules/<name>.md
            └── mcp.toml   # ${secret:NAME} placeholders + portable ~/ paths
```

## MCP Authentication and Secrets

- **Local stdio MCPs**: Syncs `command` and `args`, automatically normalizing `/Users/<name>/...` or `/home/<name>/...` to `~/...` across machines.
- **API-key MCPs**: Detects secret-like env vars and auth headers, stores raw values in your local **macOS Keychain** (`dev.samekit.secrets`) or `chmod 0600` local store on Linux/Windows, and writes `${secret:NAME}` into Git. Every harness on the same machine gets the key automatically. On a new machine, `samekit status` (and the menu bar app) lets you enter missing secrets once via `samekit secret set <NAME>`.
- **Remote OAuth MCPs** (Atlassian, Linear, Notion, Figma): Probes HTTP endpoints before alerting. Loopback and `2xx` servers stay silent; `401` endpoints surface a harness-aware sign-in reminder that launches the right CLI login flow (`codex mcp login`, Claude `/mcp`) or opens the GUI app, then dismisses with `samekit ack-oauth <harness> <server>`.

## CLI Reference

```bash
samekit init [--remote <url>] [--profiles shared,work] [--default-profile work] [--harnesses ...]
samekit connect [--remote <url>] [--repo-name samekit-store] [--work | --personal] [--login] [--use-global-gh] [--check]
samekit disconnect [--logout]
samekit import [--profile <name>] [--only skills|rules|mcps] [--dry-run] [--json]
samekit sync [--dry-run] [--no-git] [--json]
samekit status [--json]
samekit watch [--interval-secs 60] [--no-git] [--json]
samekit profile list | set <profiles...> | default <profile> | mode <profile> <local|git>
samekit move <skill|rule|mcp>:<name> <target-profile>
samekit move-all <skills|rules|mcps> <target-profile>
samekit resolve <skill|rule|mcp>:<name> --pick <store|antigravity|claude|grok|codex|gemini>
samekit secret set <name> [value] | list | delete <name>
samekit ignore add <skill|rule|mcp>:<name> | remove <item> | list
samekit harness set <harnesses...> | auto
samekit ack-oauth <harness> <server>
```

## macOS Menu Bar App (`SameKit.app`)

A lightweight 3.7 MB native SwiftUI `MenuBarExtra` app (no Dock icon, Google Drive style) lives in `macos/`. It embeds the release `samekit` binary inside `SameKit.app/Contents/Resources/samekit`, supervises `samekit watch --json` in the background, and supports Launch at Login (`SMAppService`).

Build and launch locally:

```bash
bash macos/scripts/bundle-app.sh
open dist/SameKit.app
```

Features in the menu bar popover:
- **Live sync status**, one-click **Sync**, background **Auto-sync**, and **Launch at Login**
- **Connect Private Git Sync card**: auto-detects GitHub CLI login, offers 1-click **Connect `@user/samekit-store`**, **Sign in to GitHub** (`gh auth login`), or custom Git URL paste, and automatically prompts if you click `shared` before connecting Git
- **Overview tab**: active profile checkboxes, clickable `Local` / `Git` storage badges per profile, `New items default to` safety guard, and per-harness checkboxes with live item counts
- **Library tab**: pinned `All | Skills | Rules | MCPs` filters, bulk `All to shared / All to <local>` buttons, live search, one-click inline `shared | <local>` row toggles, and machine-local ignore/restore
- **Needs attention cards**: conflict winner picker, inline Keychain `SecureField` entry for missing secrets, and harness-aware **Sign In** / **Open App** buttons with one-click dismiss

## Contributing

Contributions, new harness adapters, and bug reports are welcome! See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT. See [LICENSE](LICENSE).
