# Changelog

All notable changes to samekit. Releases before 0.2.0 are listed on the [GitHub releases page](https://github.com/nadrojlabs/samekit/releases).

## Unreleased

### Changed

- **New versions show up sooner:** the menu bar app now looks for a new version every few hours, after your Mac wakes, and when you open the menu, instead of once a day. You also get one notification for each new version. Nothing installs until you click **Update**, and closing the update card hides it for a day.

## 0.3.3

### Added

- **Suggestion times:** each suggestion in the menu bar now says when it first appeared and when that chat was last active. The newest suggestion is first.

### Fixed

- **Tools' built-in MCP servers stay put:** sync and import no longer copy a server that runs from inside an AI tool's own app, such as Codex's `node_repl` in ChatGPT.app, to your other tools. It stays untouched in the tool that set it up. If an earlier version already copied one, those copies aren't removed for you.

## 0.3.2

### Added

- **Menu bar, Autopilot tab:** Autopilot now has its own tab. It lists the projects where it's on, with a short status ("Waiting · Needs 2 more searches", or what it changed), and your recent projects where it's off. **Turn on…** first shows what would change in that project, and nothing changes until you click **Turn on**. **Turn off** removes only the settings Autopilot added. Temporary folders are hidden.
- **Autopilot status:** `samekit optimize autopilot status --json` now includes a short `brief` for each project saying what it's waiting for.

### Changed

- **Suggestions are easier to notice:** the dot on the menu bar icon is red and larger. A notification now comes after 8 responses in a row of light work on a heavy model (was 15).
- **Menu bar text:** all text is a darker charcoal and slightly larger, so it's easier to read.
- **Menu bar tabs:** every tab is the same height, and the Library list reaches the bottom of the menu.
- **Usage tab:** task bars are colored by task type, as on samekit.dev.
- **Header and footer:** the header says which session has a lighter fit, or when samekit last synced. The footer buttons now read **Open at login** and **Open store**, and suggestion cards say **Copy note for Claude**.

## 0.3.1

### Changed

- **Menu bar, Hand off tab:** a session that's near its limit now shows a yellow notice at the top ("… Hand it off?"). The best session to hand off to is shown as a highlighted card with a green **Hand off** button. Each row names the project first, then the tool, and sessions you can't hand off to (the current one, a missing folder, or one with an error) have no button.
- **Menu bar, Usage tab:** now the same height as the Hand off tab, so the popover no longer changes size when you switch tabs.

## 0.3.0

**samekit optimize** makes your AI subscriptions last longer by matching the model, effort level and context size to each task. `samekit usage` shows where your plan's tokens went. `samekit optimize` suggests a better fit for the session you're in, on the command line, in the menu bar and in Claude Code's status line, and learns from what you choose. Autopilot, if you turn it on, keeps a project's Claude Code setup matched to how you work there. Everything runs on your machine from the logs the tools already keep, with no model calls. See [docs/specs/optimize.md](docs/specs/optimize.md).

### Added

- **`samekit usage`**: where your subscriptions' tokens went over the last 30 days, by task type (search and read, small edit, standard build, debug, plan or decide, writing for people) and by tool, model and effort level, with subagents shown apart. It reads the session logs already on your Mac, makes no model calls and sends nothing anywhere.
  - `--days N` changes the period (1 to 365), `--project DIR` keeps only sessions started in that folder, `--tool NAME` keeps only one tool, `--detail` splits tokens into input, cache writes, cache reads and output, and `--json` gives machine-readable output.
  - It reads the tools turned on in `samekit harness handoff` and says which ones it left out. `--tool` reads one of them anyway.
  - Totals are in tokens, not dollars, because subscriptions are what it optimizes.
  - Grok Build's logs name the model but record no token counts, so its chats are counted but not measured.
- **Optimize in the menu bar:**
  - A **Suggestions** section next to Needs attention, with one card per session active in the last 2 hours that has something to change. Each card has **Copy** (the command or sentence), **Why?** (steps, tips and signals) and **Dismiss**, which hides the card until the work in that chat changes. A blue dot on the icon means a suggestion is waiting; orange still means something needs attention.
  - A **Usage** tab with `samekit usage` for 7, 30 or 90 days: tokens by task type and by tool and model, and how much of it was cache reads.
  - A notification, with a Copy button, when a heavy model has spent 15 or more responses in a row on searching, reading or small edits. At most one per session per hour.
  - Behind it: `samekit optimize --live [--hours N] [--json]` lists the suggestions for every recently active session.
- **Autopilot** (opt-in, per project): `samekit optimize autopilot on` keeps Claude Code's setup for a project matched to how you work there. Changes apply from the next chat, never inside a running one.
  - **Delegation:** when you do a lot of searching on a strong model, it writes a `samekit-searcher` subagent pinned to a light model (`.claude/agents/samekit-searcher.md`), and adds one line to the project's `CLAUDE.md`, between markers, telling Claude Code to use it.
  - **Default model for new chats:** when at least half of the project's work is standard building and a lighter model fits it, it sets `model` in `.claude/settings.local.json`. Planning and debugging stay on your strong model through the suggestions.
  - **Guardrails:**
    - Only searching and standard building move to lighter models.
    - Each change needs 50 responses of that task type in the project, plus a model you've already used for that task, or one you switched to when samekit suggested it 3 times.
    - When Learning flags that model's warning signs, the change is undone.
    - Every file is backed up first, and every change is logged with its reason in `~/.samekit/optimize-autopilot.log`.
  - **Undo:** `samekit optimize autopilot off` undoes everything, leaving your own text and anything you edited since exactly as it is.
  - **Antigravity:** it suggests Orchestrator for projects where most of your Antigravity work is searching, small edits and standard building, and changes no Antigravity settings itself.
  - **Commands:** `status` shows the setup and what's waiting on more history, `run` re-tunes now, and `--dry-run` previews. The menu bar shows each project's setup with a **Turn off** button, and re-tunes every 6 hours.
- **T3 Code:** samekit now knows which sessions T3 Code runs. It reads T3's database (`~/.t3/userdata/statev2.sqlite`, read-only: thread titles and session ids, never messages) and matches each T3 thread to the Claude Code or Codex session behind it, which samekit already reads.
  - Suggestions for a session T3 is running use T3's steps. To switch models, use T3's model picker. When a long chat should move to another model or shrink, start a new T3 thread from `samekit handoff`'s summary. The menu bar card says "in T3 Code" and shows the thread's title.
  - `samekit usage` adds a line for what ran through T3 Code. Those tokens are already counted under their own tools.
  - Only responses during T3's own runs count as T3's. A thread T3 imported from an existing Claude Code or Codex session doesn't make that session's earlier work T3's, so you get the tool's usual steps while you keep using it directly.
  - Antigravity chats run by T3 are stored in T3's own files, which samekit can't read yet.
- **Menu bar:** suggestion cards show what optimize has learned (under **Why?**).
- **Optimize learns from you.** Suggestions adjust to your choices and results. Everything stays on the machine, in `~/.samekit/optimize-history.json`, which never syncs.
  - **Your choices:** after a suggestion to switch models, samekit reads on in that session. If you keep picking another model instead, that model becomes the suggestion after 3 choices. Ignoring a suggestion counts half as much toward staying on your current model.
  - **Your results:** for each tool, model and task type over the last 30 days, it counts warning signs: responses with a failed command, edits redone to the same file, a switch up to a stronger model right after, and corrections from you ("no", "that's wrong", "revert", "undo"). It stores only counts, never message text. A model whose rate is at least 15% and twice your other models' rate (over 20 or more responses) isn't suggested for that task type, and the suggestion says why.
  - `samekit optimize learned` shows what has been learned, `--refresh` counts warning signs again, and `--reset` forgets it all. Warning signs are recounted every 6 hours by `samekit optimize` and the menu bar. The status line only reads the last count.
- **Optimize in the status line** (opt-in): `samekit optimize statusline on` adds a short suggestion to the end of Claude Code's status line, such as `Opus 5.5 · search and read → Haiku 5.5`. It shows nothing when the current model fits.
  - It reads the live model, effort and context from the status line's input, so a `/model` or `/effort` change counts right away.
  - If you already have a status line, it keeps running first, with the same input, and the suggestion goes after it. `samekit optimize statusline off` puts it back as it was. If you've changed the status line by hand since, samekit leaves it alone.
  - `settings.json` is backed up before each change, and its other settings keep their order.
  - `--tool antigravity` sets up the Antigravity CLI's status line. It hasn't been tried against a real Antigravity session yet.
  - Behind it: `samekit statusline [--tool claude|antigravity]`, which the tool runs on each turn. It never prints an error into the status line.
- **`samekit optimize`**: the best fit for the session in the current folder, on the command line. It names the task from the recent stretch of the chat, picks the lightest model you have that fits it, with its effort level, then the lever that saves the most:
  - **stay** when the current model and effort fit;
  - **change effort** when the model is right ("Opus 5.5 is right, at high effort; you're on medium");
  - **switch in place** in a short chat (under 40K tokens), with the exact commands (`/model haiku`, `/effort low` in Claude Code);
  - **compact, then switch** in a long chat, so the new model re-reads almost nothing (`/compact` works in Claude Code, Codex, Antigravity 2.21.0+ and Grok Build);
  - **start fresh with a handoff summary** in a long Grok Build chat, where switching mid-chat isn't confirmed;
  - **compact now** when the model fits but the chat is past 150K tokens, since every response re-reads the whole history (on one Mac's last 30 days of Claude Code, compacting at 150K would have cut the tokens read by about 80%);
  - **delegate** in a long chat on a strong model that keeps doing light work: keep it in charge and send the searching to a light subagent (a sentence to paste), or pick Orchestrator in Antigravity.
  - A tip when Claude Code's default is a 1M-context model such as `opus[1m]`, which lets chats grow far past 200K before they compact.
  - The command or sentence is copied to the clipboard (`--no-clipboard` to skip). `--why` shows the signals behind the suggestion, `--session <id>` looks at another session, and `--json` gives machine-readable output.
  - `samekit optimize "<what you're about to do>"` names the task type and the pick in each tool you have, marking a model as "closest you have" when your plan lacks the one that fits (for example Luna on a free Codex plan).
  - Suggestions only: nothing is changed.
- **`samekit optimize --models`**: the models each tool lets you pick on this machine, placed on their vendor's ladder from light to heavy (Haiku → Sonnet → Opus → Fable, Luna → Terra → Sol → Astra, Flash → Hydrogen → Neon → Carbon, Grok 4.5 → 4.7), with the effort levels each offers and the default for new chats.
  - Each tool's own list for your account comes first: Antigravity's `agy models` (cached for a day; `--refresh` asks again) and Codex's model cache. So a free Codex account shows only Luna, and a work machine with a paid plan shows every GPT model.
  - Then models seen in your logs, the tools' settings, T3 Code's catalog and the built-in plan tables, each labeled with its source.
  - A wrong guess can be fixed per machine in `~/.samekit/optimize.toml` (`[models.codex]` with `add` and `remove`).
  - `--json` gives machine-readable output.
- **Handoffs keep every short message you sent.** Rules and corrections you give mid-chat ("don't touch the tests") are usually short, and handoffs used to keep only your first, last and 5 most recent messages. Now every message up to 300 characters is kept in order, along with the 5 most recent longer ones; acknowledgments like "ok" are left out. When the 2.5K-token budget is tight, long messages go first, and short ones are only trimmed after files edited elsewhere and older commands. The last 3 commands are always kept.
- **Handoffs point to the full transcript.** A "Full history" line gives the path of the session's own log, so the next agent can search it for detail instead of relying on the summary alone.
- **Handoffs link back when you switch back.** samekit now keeps a small local record of each handoff (`~/.samekit/handoff-history.json`: session id, tool, project, time and log path, never message text). When you hand off from a chat that itself started from a handoff, the new handoff says which session it continues and when, points to that session's log, and takes the original ask from it. If you return to the earlier chat, it already has everything before the handoff and only needs what happened since.
- A handoff that starts from a pasted resume prompt, or a whole pasted handoff, no longer shows that text as "Original ask".
- The "Last N commands" heading in a handoff now counts the commands actually shown after trimming.
- Session logs from Claude Code, Codex, Antigravity and Grok Build are now read response by response: model, effort level, tokens, tools used, edits and failed commands. A local classifier names the task type from those signals and the user's words.

## 0.2.3

### Fixed

- **SameKit reopens after you click Update.** The upgrade quit the app and Homebrew's reopen could fail while macOS caught up with the replaced app, leaving SameKit closed. The Update button now runs the upgrade through a small helper (`~/.samekit/update-helper.sh`) that outlives the app and reopens SameKit when Homebrew finishes, retrying for a few seconds if needed. This takes effect from the update after 0.2.3: updating to 0.2.3 itself still runs the old code, so reopen SameKit once by hand.

## 0.2.2

### Fixed

- **Hand off works for projects you moved.** After moving a project folder (for example from `~/Documents` to `~/Developer`), its older sessions were grayed out in the menu bar's Hand off tab, because they still pointed at the old folder. `samekit handoff --list` now finds the folder's new location, reports it with `moved_from`, and the menu bar hands off from there. A folder that was deleted, or that matches more than one place, still shows as missing.
- The Hand off tab lists up to 20 recent sessions instead of 8 (the list scrolls), so a project you worked on a few days ago is still there.
- **Install scripts are safe to run again to update.** Re-running `install.sh` or `install.ps1` now:
  - reports "Updated X -> Y" and skips the interactive setup when the machine is already connected to a Git store;
  - on Linux, restarts the `samekit-watch` service so it runs the new binary (before, it kept running the old one until logout);
  - on Windows, stops the running background sync before replacing `samekit.exe`, which Windows locks while it runs, and starts it again afterward;
  - on macOS, stops the old app's background sync before replacing the app, and points Homebrew installs to `brew upgrade --cask samekit` instead of overwriting them;
  - no longer adds a duplicate PATH line to your shell startup file on every run.

## 0.2.1

### Added

- **Update notice in the menu bar app.** Once a day, the app checks GitHub for a newer release. When one exists, a card shows the new version with an **Update** button. For Homebrew installs, Update runs `brew upgrade --cask samekit`, which closes the app and reopens the new version. Other installs get a **Download** button that opens the release page. Versions before 0.2.1 don't have this, so update once by hand with `brew upgrade --cask samekit` or the install script.

### Fixed

- The background `samekit watch` process no longer outlives the menu bar app. The app stops it on quit, and the watch also exits by itself when the app that started it is gone, such as after a force quit. Before, an upgrade could leave the old version's watch running next to the new one.

## 0.2.0

### Added

- **`samekit handoff`**: when one AI coding harness hits a token or rate limit, hand the task to another. It reads the session logs that Claude Code, Antigravity, Codex CLI and Grok Build already keep on your machine, plus git, and writes `.samekit/handoff.md` with the goal, the harness's own summary, files edited, recent commands and results, the agent's last message, recent commits and uncommitted changes. It copies a short resume prompt to paste into the next harness. No LLM, no tokens, no network.
  - Fits in about 2.5k tokens. Secrets in commands and messages are redacted, and sensitive files such as `.env` are listed without their contents.
  - Keeps the previous handoff as `handoff.prev.md` and adds `.samekit/` to the repo's `.git/info/exclude`.
  - With no readable session, falls back to a git-only handoff.
  - `--list` shows recent sessions across harnesses and projects. `--from <harness>` picks a harness. `--session <id>` picks an exact session, of any age, including projects that moved folders.
  - Skips the session it runs inside of in Claude Code and Codex CLI. Grok Build support for this is unconfirmed, and Antigravity doesn't expose its session.
  - `--check` confirms each harness's newest session still parses, useful after a harness update.
  - `--warnings` lists sessions near their context window (85%) or rate limit (80%). Thresholds are configurable in `machine.toml`.
- **`samekit harness handoff`**: choose which harnesses to hand off from, separately from sync. The default is every harness.
- **Menu bar app**:
  - a **Hand off** tab with recent sessions and a one-click handoff, plus **Hand off from** checkboxes
  - limit warnings under **Needs attention**, with a badge on the menu bar icon and a macOS notification
  - a confirmation banner after each handoff

### Changed

- The macOS release binary is about 7 MB, up from about 5 MB, since it now includes the handoff code and a bundled SQLite for reading Grok Build chats.
