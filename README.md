# samekit

**Keep your AI coding skills, rules, and MCP servers in sync across every harness and Mac.**

Most developers bounce between Claude Code, Cursor, Codex CLI, Antigravity, and Gemini CLI, often across both a work laptop and a home machine. Every tool stores skills, rules, and MCP servers in a different folder and format.

`samekit` gives you one two-way synced library across all five harnesses, with **work vs. personal profile layers**, **automatic Keychain secret extraction**, and **private Git repo sync** across machines.

## What It Syncs

| Harness | Skills | Global Rules | MCP Config |
| :--- | :--- | :--- | :--- |
| **Antigravity** | `~/.gemini/config/skills/` | `~/.gemini/config/rules/*.md` | `~/.gemini/config/mcp_config.json` |
| **Claude Code** | `~/.claude/skills/` | `~/.claude/CLAUDE.md` (managed block) | `~/.claude.json` |
| **Cursor** | `~/.cursor/skills/` | `~/.cursor/rules/*.mdc` (auto frontmatter) | `~/.cursor/mcp.json` |
| **Codex CLI** | `~/.codex/skills/` | `~/.codex/AGENTS.md` (managed block) | `~/.codex/config.toml` (`[mcp_servers.*]`) |
| **Gemini CLI** | `~/.gemini/skills/` | `~/.gemini/GEMINI.md` (managed block) | `~/.gemini/settings.json` |

All non-SameKit notes, settings, and comments in your harness configs are preserved untouched. Automatic local snapshots are saved to `~/.samekit/backups/` before any harness file is modified.

## Quick Start

```bash
# 1. Initialize with your private Git repo and profiles
# On your work Mac (new items default to `work` so company skills never leak to `shared`):
samekit init --remote git@github.com:you/my-samekit.git --profiles shared,work --default-profile work

# On your home Mac:
samekit init --remote git@github.com:you/my-samekit.git --profiles shared,personal --default-profile shared

# 2. Preview importing your existing skills, rules, and MCPs
samekit import --dry-run
samekit import --only skills --profile shared
samekit import --only mcps --profile work

# 3. Run a two-way sync across all installed harnesses and Git
samekit sync --dry-run
samekit sync

# 4. Check status (profiles, harnesses, conflicts, OAuth reminders, missing secrets)
samekit status
```

## MCP Authentication and Secrets

- **Remote OAuth MCPs** (Atlassian, Linear, Notion, Figma): Syncs the server registration across every harness. When a remote server is added to a new harness (for example, Atlassian synced from Claude Code into Codex), `samekit status` flags it so you can sign in once inside that harness, then dismiss with `samekit ack-oauth codex atlassian`.
- **Local stdio MCPs:** Syncs `command` and `args`, automatically normalizing `/Users/<name>/...` to `~/...` across machines.
- **API-key MCPs:** Automatically detects secret-like env vars and auth headers, stores the raw value in your local **macOS Keychain** (`dev.samekit.secrets`), and writes `${secret:NAME}` into Git. On the same machine, every harness receives the key automatically. On a second machine, `samekit status` lists any missing secrets so you can set them locally with `samekit secret set <NAME>`.

## Commands

```bash
samekit init [--remote <url>] [--profiles shared,work] [--default-profile work]
samekit import [--profile <name>] [--only skills|rules|mcps] [--dry-run] [--json]
samekit sync [--dry-run] [--no-git] [--json]
samekit status [--json]
samekit watch [--interval-secs 60] [--no-git] [--json]
samekit profile list | set <profiles...> | default <profile> | mode <profile> <local|git>
samekit move <skill|rule|mcp>:<name> <target-profile>
samekit move-all <skills|rules|mcps> <target-profile>
samekit resolve <skill|rule|mcp>:<name> --pick <store|antigravity|claude|cursor|codex|gemini>
samekit secret set <name> [value] | list | delete <name>
samekit ignore add <skill|rule|mcp>:<name> | remove <item> | list
samekit harness set <harnesses...> | auto
samekit ack-oauth <harness> <server>
```

## macOS Menu Bar App (`SameKit.app`)

A lightweight native SwiftUI `MenuBarExtra` app (no Dock icon, Google Drive style) lives in `macos/`. It embeds the release `samekit` binary inside `SameKit.app/Contents/Resources/samekit` and runs `samekit watch --json` in the background.

Build and launch locally:

```bash
bash macos/scripts/bundle-app.sh
open dist/SameKit.app
```

Features in the menu bar popover:
- Live sync status, one-click **Sync**, and background **Auto-sync** toggle
- Active profile toggles (`shared`, `work`, `personal`) and `New items default to` guard
- Connected status and counts for Antigravity, Claude Code, Cursor, Codex CLI, and Gemini CLI
- Searchable **Library** tab to promote items between profiles (`work` <-> `shared`) or ignore machine-local items
- Inline **Needs attention** cards for conflict resolution, missing Keychain secrets, and OAuth sign-in reminders

## License

MIT. See [LICENSE](LICENSE).
