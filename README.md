# samekit

[![Release](https://img.shields.io/github/v/release/nadrojlabs/samekit?color=10B981&label=release)](https://github.com/nadrojlabs/samekit/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-slate)](https://samekit.dev)
[![Website](https://img.shields.io/badge/site-samekit.dev-0EA5E9)](https://samekit.dev)

**One kit across every AI coding harness and machine.**

> **Site & guides:** **[samekit.dev](https://samekit.dev)** · [5-Harness Config Paths](https://samekit.dev/guides/ai-harness-config-paths) · [vs. Symlinks & Dotfiles](https://samekit.dev/compare/samekit-vs-symlinks)

<p align="center">
  <img src="https://github.com/nadrojlabs/samekit/releases/download/v0.3.2/samekit-demo.gif" alt="SameKit syncing AI coding skills, rules, and MCP servers across harnesses and machines, handing a task off to another AI tool, suggesting a lighter model with samekit optimize, and turning on Autopilot for a project" width="900" />
</p>

Most developers bounce between Antigravity, Claude Code, Grok Build (formerly Cursor), Codex CLI, and Gemini CLI, often across a work laptop and one or more personal computers. Every tool stores skills, global rules, and MCP servers in a different folder and format.

`samekit` is a single-binary cross-platform Rust sync engine (macOS, Linux, and Windows) with an optional native SwiftUI macOS menu bar app (`SameKit.app`). It gives you true two-way sync across all five harnesses, strict **local-only work and personal profile isolation by default**, **one-command private GitHub setup (`samekit connect`)**, **automatic Keychain secret extraction**, and **smart 401 OAuth probing**.

When one harness runs out of tokens or hits a rate limit, **`samekit handoff`** passes the task to another. It builds the handoff from the session logs the harnesses already keep on your machine plus git, with no LLM and no tokens spent.

To make your subscriptions last longer in the first place, **`samekit optimize`** suggests the lightest model, effort level and context size that fit the task you're on, and **`samekit usage`** shows where your plan's tokens went.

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
- **Zero-token handoffs between harnesses (`samekit handoff`)**: Hit a limit in Claude Code? Hand the task to Codex CLI, Antigravity, or Grok Build in one command or one click. SameKit reads the session logs already on your machine, writes `.samekit/handoff.md`, and copies a resume prompt to paste into the next harness. Warns before a session's context or rate limit runs out. See [Hand Off Between Harnesses](#hand-off-between-harnesses).
- **Make your AI subscriptions last longer (`samekit optimize`, `samekit usage`)**: See where your plan's tokens went by task type, tool and model, and get a suggestion for the session you're in: a lighter model, a different effort level, compacting a long chat, or sending searches to a light subagent, with the exact steps for each tool. It learns from your choices, shows in the menu bar and Claude Code's status line, and can keep a project's setup tuned with opt-in Autopilot. See [Optimize Your Subscriptions](#optimize-your-subscriptions).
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

## Hand Off Between Harnesses

When a harness hits its token or rate limit mid-task, run this in the project folder:

```bash
samekit handoff
```

SameKit finds the most recent session that worked on the project and writes `.samekit/handoff.md`, about 2.5k tokens. It contains:

- the goal: your first request and your last message
- the harness's own summary, when it wrote one
- files edited, recent commands and their results
- the agent's last message
- recent commits and uncommitted changes

It copies a short resume prompt to the clipboard. Open the next harness in the same folder and paste the prompt as your first message. The new agent reads the handoff, checks `git status`, and tells you where things stand before changing anything.

Nothing leaves your machine, and no model is called. API keys and tokens in commands and messages are redacted, and files such as `.env` are listed without their contents. `.samekit/` is added to the repo's `.git/info/exclude`, so handoffs never get committed, and the previous handoff is kept as `.samekit/handoff.prev.md`.

| Harness | Reads | Context window from |
| :--- | :--- | :--- |
| **Claude Code** | `~/.claude/projects/*/<session>.jsonl` | Model name and `~/.claude/settings.json` (estimated) |
| **Antigravity** (app and IDE) | `~/.gemini/antigravity/brain/<id>/.system_generated/logs/` | Model name (estimated) |
| **Codex CLI** | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` | The log (also records the rate limit) |
| **Grok Build** | `state.vscdb` in Grok Build's `User/globalStorage` folder (opened read-only) | The log |

Gemini CLI sessions aren't read yet. With no readable session, `samekit handoff` writes a git-only handoff.

```bash
samekit handoff --list                 # recent sessions across harnesses and projects
samekit handoff --from codex           # only consider one harness
samekit handoff --session a1b2c3d4     # an exact session, any age, even if the project moved folders
samekit handoff --stdout               # print instead of writing the file
samekit handoff --check                # confirm each harness's newest session still parses
samekit handoff --warnings             # sessions near their context window or rate limit
samekit harness handoff claude codex   # only hand off from these harnesses (separate from sync)
samekit harness handoff --all          # back to every harness (the default)
```

When run inside Claude Code or Codex CLI, `samekit handoff` skips the session it's running in, so you get the previous harness's session rather than the current one.

Warnings trigger at 85% of a session's context window and 80% of a Codex rate limit. To change them, set `handoff_context_warn_percent` and `handoff_rate_limit_warn_percent` in `~/.samekit/machine.toml`.

## Optimize Your Subscriptions

Most people pick one strong model and use it for everything, including searches and small edits a light model handles just as well. Long chats cost more than they look: every response re-reads the whole history. `samekit optimize` reads the same local session logs as handoff and suggests what fits.

```bash
samekit usage                 # where your plan's tokens went in the last 30 days
samekit optimize              # the best fit for the session in this folder
```

`samekit usage` totals tokens by task type (search and read, small edit, standard build, debug, plan or decide, writing for people) and by tool, model and effort level. It counts in tokens, not dollars, because subscriptions are what it optimizes.

`samekit optimize` names the task from the recent stretch of the chat, picks the lightest model you have that fits it, and gives one suggestion with the exact steps in that tool. It copies the command to the clipboard:

- **stay** when the current model and effort fit
- **change effort** when the model is right but the effort isn't
- **switch in place** in a short chat (`/model haiku` in Claude Code)
- **compact, then switch** in a long chat, so the new model re-reads almost nothing
- **compact now** when the model fits but the chat is past 150K tokens
- **delegate** when a strong model keeps doing light work: send the searching to a light subagent
- **start fresh with a handoff summary** where switching mid-chat isn't possible

It only suggests; nothing changes unless you act on it. Suggestions also show:

- **In the menu bar**, with a notification when a heavy model has spent a long run on light work.
- **In Claude Code's status line**, after your own (`samekit optimize statusline on`).
- **For T3 Code threads**, with T3's own steps.

**It learns from you.** If you keep picking another model over a suggestion, that model becomes the suggestion. A model whose warning signs stand out for a task type stops being suggested for it, and the suggestion says why. Warning signs are failed commands, redone edits, switching up right after, and your corrections.

**Autopilot** (opt-in, per project) keeps Claude Code's setup matched to how you work there, from the next chat on. It can write a searcher subagent on a light model plus one marked line in `CLAUDE.md`, and set the default model for new chats when most of the work is standard building. Each change needs enough history first, every file is backed up, every change is logged with its reason, and `off` undoes all of it. For Antigravity it suggests Orchestrator.

```bash
samekit optimize "write unit tests for the parser"   # the pick for a task, in each tool you have
samekit optimize --models                          # models each tool lets you pick, light to heavy
samekit optimize --why                             # the signals behind the suggestion
samekit optimize statusline on                     # suggestions in Claude Code's status line
samekit optimize learned                           # what it has learned from your choices
samekit optimize autopilot on --dry-run            # what Autopilot would change in this project
samekit optimize autopilot on | off | status
```

Everything stays on your machine: samekit stores counts, model names and task types, never message text.

## Directory Layout (`~/.samekit/`)

```text
~/.samekit/
├── machine.toml           # Local only: active profiles, harness toggles, handoff settings, ignored items, Git remote
├── state.json             # Local only: 3-way SHA256 baselines per harness
├── backups/               # Automatic local snapshots before any harness config write
├── optimize-history.json  # Local only: what optimize learned (counts, model names, task types)
├── optimize-autopilot.json, optimize-autopilot.log  # Autopilot's projects, changes and reasons
├── optimize.toml          # Optional: fix a tool's model list by hand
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
samekit harness handoff [<harnesses...> | --all]
samekit handoff [--stdout] [--no-clipboard] [--from <harness>] [--session <id>] [--json]
samekit handoff --list [--limit 10] | --check | --warnings
samekit usage [--days 30] [--project <dir>] [--tool <harness>] [--detail] [--json]
samekit optimize ["<task>"] [--why] [--session <id>] [--no-clipboard] [--refresh] [--json]
samekit optimize --models | --live [--hours 2]
samekit optimize statusline on|off|status [--tool claude|antigravity]
samekit optimize learned [--refresh | --reset]
samekit optimize autopilot on|off|status|run [--project <dir>] [--dry-run]
samekit ack-oauth <harness> <server>
```

## macOS Menu Bar App (`SameKit.app`)

A lightweight native SwiftUI `MenuBarExtra` app (no Dock icon, Google Drive style) lives in `macos/`. It embeds the release `samekit` binary inside `SameKit.app/Contents/Resources/samekit`, supervises `samekit watch --json` in the background, and supports Launch at Login (`SMAppService`).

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
- **Hand off tab**: recent sessions across harnesses with one-click **Hand off** (writes `.samekit/handoff.md` and copies the resume prompt), a confirmation banner with **Show file**, and **Hand off from** checkboxes
- **Limit warnings**: when a session nears its context window or a harness nears its rate limit, a card appears under **Needs attention** with a **Hand off** button, the menu bar icon shows a badge, and macOS sends a notification
- **Suggestions**: one card per recently active session that has something to change, with **Copy** (the command or sentence), **Why?** and **Dismiss**, plus a notification when a heavy model has spent a long run on light work
- **Usage tab**: tokens by task type and by tool and model for 7, 30 or 90 days
- **Autopilot**: each project's current setup with a one-click **Turn off** that undoes its changes
- **Needs attention cards**: conflict winner picker, inline Keychain `SecureField` entry for missing secrets, and harness-aware **Sign In** / **Open App** buttons with one-click dismiss

## Contributing

Contributions, new harness adapters, and bug reports are welcome! See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT. See [LICENSE](LICENSE).
