# Spec: `samekit optimize`, subscription optimization by task

Status: draft, 2026-12-12. Not started.

## Goal

samekit optimize makes your AI subscriptions last longer. It reads what each session is doing and manages tokens by task: the right model, effort level and context size for the work, so the heavy usage goes only where the task needs it. It suggests; you decide.

**How we know it works:** fewer tokens per task type over time ("search tasks used 71% fewer tokens this month"), and more days before you hit your weekly limit. `samekit usage` reports both.

## Problem

People pay for subscriptions (Claude, ChatGPT/Codex, Google AI, Grok), not per token. What they spend is the plan's allowance: the five-hour window and the weekly limit. Most people pick one model and effort level (say Opus 5.5 at medium) and use it for everything: searching files, renaming a variable, writing tests, designing a system. Chats also grow for hours, so every new message re-reads a huge history. Light work runs on the heaviest settings, the allowance runs out mid-week, and the hard work that needed the strong model is what gets cut off.

The choice keeps getting bigger. Each vendor has a ladder of models, and more tools offer several vendors in one picker:

- Claude Code: Haiku, Sonnet, Opus, Fable, each at five effort levels.
- Antigravity: Gemini models and Claude models side by side.
- T3 Code (beta): one app on top of your existing Claude Code, Codex, Antigravity, Grok Build and other subscriptions, with all of their models.

The vendors themselves say to pick per task:

- Anthropic: "start with Opus 5.5, then try a lower effort level, Sonnet 5.5, or Haiku 5.5".
- Google: "plan with Carbon or Neon, then implement with Hydrogen."

But no tool tells you when to change anything. Claude Code's request for automatic model choice ([anthropics/claude-code#15721](https://github.com/anthropics/claude-code/issues/15721)) was closed.

## Handoff vs. optimize

| | Handoff (ships today) | Optimize (this spec) |
|---|---|---|
| Question | "I've hit a limit. Where do I continue?" | "How do I spend fewer tokens on this task without losing quality?" |
| Trigger | Limit hit, context full | The kind of work the session is doing |
| Moves you to | A different tool | A different model, effort or chat size, in the same tool |
| When | After the allowance runs out | All along, so it runs out later, or not at all |

Optimize reuses two handoff pieces behind the scenes: the session digest, to understand the work (see How it decides), and the session summary, to start a fresh chat with a short summary (see Managing context size). The user never sees the word handoff in optimize.

## Principles

1. **Task first.** Every suggestion starts from what the work is: "This is a search task → Haiku 5.5 (low)."
2. **Tokens by task, all four levers.** Model, effort, context size and delegation are all ways to spend fewer tokens. Optimize suggests whichever saves the most for the task at hand, not always a model change.
3. **Plan usage, not dollars.** Users are on subscriptions. Suggestions talk about tasks, and where a comparison helps, about how much of the plan a model uses. No dollar figures, with one exception: Grok Build's third-party models, which bill prepaid credit.
4. **Suggest by default; change only on Autopilot.** Out of the box samekit never changes a model, an effort level or a chat: you can ignore a suggestion or pick something else. Autopilot, which you turn on yourself, may change defaults and delegation settings, never a running chat (see Autopilot).
5. **Name one exact model and effort.** "Luna (low)", never "a GPT model". Every model has its own default effort, so the effort is always stated.
6. **Only suggest models you have.** See Which models you have.
7. **Learn from you.** Your choices and results shape future suggestions more than any benchmark does.
8. **Local, with no model calls.** Like handoff: logs already on disk, deterministic rules, nothing leaves the machine.
9. **Light touch.** Visible where you work, never blocking.

## The four levers

Each lever cuts tokens in a different way. Optimize picks the one that fits the task and the state of the chat.

| Lever | What changes | Saves tokens when | Example suggestion |
|---|---|---|---|
| **Model** | Switch to a lighter or stronger model | The task needs less (or more) than the current model | "Search task → Haiku 5.5 (low)" |
| **Effort** | Same model, different effort level | The model is right but thinks longer than the task needs | "Opus 5.5 is right for this plan, but medium is enough; you're on max" |
| **Context size** | Compact, or start a fresh chat with a summary | The chat is long, so every message re-reads a big history | "This chat re-reads 160K tokens every message. Start fresh with a 2.5K summary" |
| **Delegation** | Hand light work to a subagent on a lighter model | A long chat on a strong model keeps doing light work between hard parts | "Keep Opus for decisions; send the searching to a Haiku subagent" |

In long chats the context lever is often the biggest: a 160K-token chat re-reads 160K tokens on every message, whatever the model. The levers combine: compacting first makes a model switch nearly free (see Managing context size).

## Tasks: the core of optimize

### Task types

Optimize sorts the recent stretch of a session into one of six task types. The rules are deterministic, with no model call.

| Task type | What it needs | Signals |
|---|---|---|
| Search and read | Speed and following instructions; little judgment | Turns that only call read, grep, glob, list or search tools; "where is", "find", "summarize this file" |
| Small edit | Precision on a known change | One file, under 20 lines changed; "rename", "format", "fix the typo", "bump" |
| Standard build | Solid coding on a well-specified task | Several files edited; "add", "implement", "write tests", "refactor" |
| Debug | Reasoning about why something fails | Failing commands, the same test failing again, repeated edits to one file; "why does", "bug", "error" |
| Plan or decide | Judgment, weighing trade-offs | No edits; the model asked a question or proposed options; "plan", "design", "should we", "compare" |
| Writing for people | Tone, clarity, judgment about the reader | "email", "PR description", "write up", "docs", "release notes" |

The type is about the recent stretch, not one message, so a single odd turn doesn't flip the suggestion.

**Difficulty moves the pick up the ladder.** The same debug task gets a stronger model after the third failed run than on the first. A standard build that keeps failing tests becomes debug.

### Which models fit which task

Each vendor's models form a ladder from light to heavy. Optimize picks the lightest model that fits the task, in the tool you're using. Lighter models use less of the plan for the same work; heavier ones are kept for the tasks that need them.

| Task type | Anthropic | OpenAI | Google | xAI |
|---|---|---|---|---|
| Search and read | Haiku 5.5 (low) | Luna (low) | Gemini 3.5 Flash-Lite (low) | grok-4.7 (low) |
| Small edit | Haiku 5.5 (medium) | Luna (medium) | Hydrogen (low) | grok-4.7 (low) |
| Standard build | Sonnet 5.5 (medium) | Sol (medium) | Hydrogen (high) | grok-4.7 (medium) |
| Debug | Opus 5.5 (medium) | Astra (medium) | Neon (high) | grok-4.7 (high) |
| Plan or decide | Opus 5.5 (high); Fable 5.2 (high) for the hardest | Astra (high) | Carbon (medium) | grok-4.7 (xhigh) |
| Writing for people | Opus 5.5 (medium) | Terra (medium) | Neon (medium) | grok-4.7 (medium) |

Why, from each vendor's own positioning:

- **Anthropic:** Haiku 5.5 is "for high-volume, latency-sensitive tasks such as classification, extraction, and routing". Sonnet 5.5 is "the best combination of speed and intelligence"; Anthropic recommends it at medium for well-specified agentic coding. Opus 5.5 is "for long-running agentic coding and knowledge work". Fable 5.2 is "for demanding reasoning and long-horizon agentic work".
- **OpenAI:** Luna is the "most efficient model for focused, high-volume tasks". Sol is the "go-to model for everyday work, from coding to powering agents". Terra is fast and good at "natural writing". Astra is "for your hardest projects".
- **Google:** Flash-Lite for summarization and extraction at scale. Hydrogen for "everyday coding". Neon for multi-file refactors, "repo-wide debugging", and analytical work. Carbon for long background runs, deep research, and security audits.
- **xAI:** grok-4.7 for everything, so in Grok Build optimize mostly suggests an effort level. On Grok Build Plus effort is fixed at medium, so optimize stays quiet there unless a lighter included model (Grok 4.5, Composer 2.5) fits.
- **Judgment is where light models fall short.** In Aakash Gupta's 8-task test, Sonnet, Haiku and Luna scored about 6/10 on judgment-heavy work while top models held up. That's why none of them appear under Plan or decide, and why Writing for people stays on a strong model.

The table is a starting point, not a test result. It ships in the binary, any line can be overridden in `~/.samekit/optimize.toml` (optional), and learning adjusts it per user.

### Effort is part of the pick

Effort changes how much of the plan a task uses about as much as the model does. Going from medium to max effort gained 0.41 points of quality in Aakash's test, for many times the tokens. Each model has its own default (Opus 5.5 medium, Sonnet 5.5 high, Haiku 5.5 medium, Fable 5.2 high), so a suggestion always names the effort, and optimize also suggests effort-only changes: "Opus 5.5 is right for this plan, but medium is enough; you're on max."

## How it decides

### Step 1: understand the session, with the handoff digest

Handoff already parses every supported tool's logs into a digest, and the menu bar already parses active sessions in the background for the limit warnings (up to 5 per tool). Optimize reads that same digest, so it adds no new parsing loop.

| Digest field | What it tells optimize |
|---|---|
| First user message, the tool's own summary | The overall goal |
| Latest user message | The task right now; the best guess at what comes next |
| Files edited | One small edit, or work across many files |
| Commands, exit codes, errors | Repeated failures mean debugging |
| The model's last message | Asking a question or proposing a plan means decision time |
| Recent commits, uncommitted changes | How big the change is so far |
| Model, effort, context size | What you're on now, and how much a switch would re-read |

Where the status line runs (Claude Code, Antigravity CLI), it also gives the live model, effort and transcript path on every turn, so optimize doesn't wait for the next background pass.

Handoff keeps a snapshot of where the session ended up. Optimize also needs the **recent stretch**, the last 10–15 turns, to tell "this chat was design work and is now just edits." That comes from the per-turn records in What the logs give us.

### Step 2: name the task type and difficulty

See Task types.

### Step 3: pick the model and effort

The lightest model in the current tool that fits the task type and difficulty, among the models you have, adjusted by your history. Optimize suggests only when the pick differs from the current model or effort.

### Step 4: pick the lever

Using the four levers above, optimize checks the chat's size and recent work:

- **Context size** first: if the chat is long, compacting or starting fresh saves the most, and makes any model change cheap. Past `optimize_compact_tokens` (default 150K) optimize suggests compacting even when the model and effort already fit (see Managing context size).
- **Model and effort:** "This chat is routine building now. Use Sonnet 5.5 (medium)." For short chats, or when the whole chat has moved to a different kind of work. Whether an effort change keeps the prompt cache isn't checked yet for any tool.
- **Delegate:** "Keep Opus for the decisions, and send the searching to a Haiku subagent." For long chats on a strong model that keep doing light work in between hard parts.

How delegation works: the main model (say Opus) stays in charge of the chat. For a simple piece it writes a short brief and starts a subagent, a separate new chat on a lighter model. The subagent reads files and runs commands in its own context and returns a short report. It saves plan usage in three ways: the main chat stays small because the files never enter it, the light work runs on a light model, and the main chat never changes model, so nothing is re-read. It has overhead too: each subagent loads its own system prompt, tools and instructions (often 10–20K tokens), the brief is written by the heavy model, and a summary can drop detail the main model then re-checks. So delegate is suggested only for substantial light work (default: at least 5 search-and-read turns in the recent stretch), never for one quick lookup.

The delegate suggestion is a sentence the user can paste ("Use a Haiku subagent for file searches and reading; have it report findings with file paths"). Aakash found that a single sentence like this gets most of the benefit of the Spotify-style plugins.

How each tool sets a subagent's model:

| Tool | Per subagent | Default for all subagents |
|---|---|---|
| Claude Code | `model:` in the agent's frontmatter | `CLAUDE_CODE_SUBAGENT_MODEL` (e.g. `haiku`). Docs: a `/model` switch "also reaches subagents that inherit the main conversation's model". |
| Codex | `model` and `model_reasoning_effort` in `~/.codex/agents/<name>.toml` | `agents.default_subagent_model`, `agents.default_subagent_reasoning_effort` in `config.toml` |
| Antigravity | `model:` in `~/.gemini/config/agents/<name>.md`, but only tiers: `inherit`, `flash`, `pro`. The docs don't say which models those are, and a named model isn't allowed. | Not found |
| Grok Build | `model:` with a model ID and options, e.g. `claude-opus-5[effort=high]`. Falls back to a compatible model if your plan lacks it. | Not found |
| T3 Code | Marketing shows Claude, Codex and Gemini subagents in one thread; not documented | Not found |

Antigravity also has an **Orchestrator** entry in its model picker: "a larger orchestrator (planner) model plans and reviews the work, while a faster executor model carries out searches, file edits, builds, and tests." Planner: Gemini 4 Neon (default), Carbon, or Claude Opus 5.5. Executor: Gemini 4 Hydrogen (default), Neon, or Claude Sonnet 5.5. It's built-in delegation, on Pro, Ultra and Enterprise, so in Antigravity the delegate suggestion is simply "pick Orchestrator (Neon)". The logs record each step's real model, so `samekit usage` can split planner from executor: one conversation on this Mac alternates `gemini-4-neon-high` and `gemini-4-hydrogen-high` 60 times.

## Managing context size

Each model has its own prompt cache. Claude Code's docs: "Each model has its own prompt cache, so the first request after a switch re-reads the whole conversation uncached." Re-reading a long conversation takes a real bite out of the five-hour window. Optimize picks the path that keeps the context and re-reads the least:

| Chat | Path | What the user does |
|---|---|---|
| Short (under `optimize_short_chat_tokens`, default 40K) | **Switch in place.** The new model reads the history once; small. | `/model haiku`, or the picker |
| Long | **Compact, then switch.** The current model writes its own summary, which keeps the "why" best. After that the chat is small, so switching right away re-reads almost nothing. | `/compact`, then `/model sonnet` |
| Long, in Grok Build, or moving to another vendor's model | **New chat on the new model, with samekit's summary.** About 2.5K tokens instead of the whole history. No model call, plain text, works across vendors. Grok Build's mid-chat switch isn't confirmed (open question 1), and another vendor counts the history again. | Open a new chat, paste the summary prompt |
| Very long (past `optimize_compact_tokens`, default 150K), model already fits | **Compact now.** No model change, but every response re-reads the whole history, so shrinking it is the biggest saving left. | `/compact` (plus `/effort` if that should change too) |

The card says it in tokens: "Switching here re-reads 160K tokens. Starting fresh with a summary uses about 2.5K."

**Evidence from Antigravity's logs on this Mac.** Three conversations changed model mid-chat:

- History carries over: the context keeps growing across every switch.
- Each model has its own cache. When a model comes back, its cache read equals its own context from its last turn (e.g. Neon at 93,735 tokens, then Hydrogen, then Neon again reads 93,736 from cache). After a long pause it reads 0.
- Switching vendor re-counts the history. Gemini 4 Neon at 385K tokens became 508K on Claude Opus 5.5 for the same conversation, about 32% more, because the two count tokens differently. A cross-vendor switch re-reads more than the context size suggests.

**Every tool can compact.** All four have `/compact`: Claude Code, Codex ([slash commands](https://developers.openai.com/codex/cli/slash-commands)), Antigravity (app 2.21.0 and CLI 1.2.15 onward, [docs](https://antigravity.google/docs/commands/compact/); `/compact <message>` compacts and then acts on the message) and Grok Build (`/compact [what to keep]`). Each also compacts on its own near a limit: Codex past `model_auto_compact_token_limit`, Grok Build at 85% (`auto_compact_threshold_percent`). The step for Antigravity names the minimum version, since an older install (like the `agy` on this Mac) may lack it.

**Why compact now matters most.** A what-if over one Mac's last 30 days of Claude Code (24 sessions, 5,247 main-chat responses, 1.63B tokens; counts only, no message text):

| Context size when the model answered | Share of tokens |
|---|---|
| Under 100K | under 1% |
| 100K–200K | 16% |
| 200K–400K | 41% |
| 400K–1M | 43% |

Replaying each chat with a compaction to a summary whenever it passed a threshold, then letting it grow again at the same pace:

| Compact at | Tokens saved | Compactions in 30 days |
|---|---|---|
| 100K | 87–89% | 75–97 |
| 150K | 80–83% | 44–49 |
| 200K | 74–75% | 26–31 |

150K is the default: most of the saving at about half the compactions of 100K. It's an upper bound. Most of those tokens are cache reads, and how cache reads count against subscription limits isn't published (open question 8). The replay also ignores the cost of writing each summary and any detail it loses.

**1M-context defaults.** The main cause on that Mac was Claude Code's default model `opus[1m]`: with a 1M-token context, chats grow far past 200K before Claude Code compacts them on its own. When the default is a `[1m]` model and the chat is past `optimize_compact_tokens`, the suggestion adds a tip: plain `opus` compacts much sooner (`/model opus` once, or `"model": "opus"` in `~/.claude/settings.json`).

**Light models are for short chats.** Haiku 5.5 is built for short, high-volume prompts; Anthropic even prices it higher above 100K prompt tokens. Optimize doesn't suggest switching a long chat (over 100K) to Haiku in place; it suggests a fresh chat or delegation instead.

**Stale chats.** When a chat has been idle more than `optimize_stale_idle_minutes` (default 60) with more than `optimize_stale_min_tokens` (default 80K), coming back re-reads everything anyway. That's the moment to change models without re-reading anything extra: "This chat has been idle 2 hours. Pick it up on Sonnet 5.5 with a fresh summary?"

### Improving the summary

Today's handoff summary keeps your first and last messages. For a model switch that loses the "why": decisions, rejected approaches, and rules you set mid-chat ("don't touch the tests"). For optimize summaries:

- **Include every short user message** (under 300 characters), not just the first and last. Corrections and rules are usually short and in the middle.
- **Point to the full transcript.** One line: "Full history: `~/.claude/projects/…/<session>.jsonl`. Search it if you need detail." In a same-tool switch the new model can read local files, so it pulls in only what it needs.
- **Send only what's new when switching back.** T3 Code does this: the first time a model joins it gets the whole thread, afterwards only what it missed. samekit can do the same when a user flips between two models in one project.

All three changes also help handoff, so they can ship in handoff first.

## How the user sees suggestions

Three levels, quietest first, plus the command line.

### 1. Menu bar card (always on)

The SameKit icon shows a small dot. The popover has a **Suggestions** section next to **Needs attention**:

> **voice-ai · Claude Code · Opus 5.5 (medium)**
> Search task → **Haiku 5.5 (low)**. The last 12 turns were searching and reading files.
> [Copy /model haiku] [Why?] [Dismiss]

One card per live session that has a suggestion. Dismissing hides it until the session's work changes.

### 2. In the tool's status line (where the tool allows a custom one)

Two tools run a custom **status line** command, pipe the session's state to it as JSON, and show what it prints:

| Tool | Setting | Useful fields it sends |
|---|---|---|
| Claude Code | `statusLine` in `~/.claude/settings.json` | `model.id`, `effort.level`, `context_window` (size, used, current token use), `rate_limits` (five-hour, seven-day), `session_id`, `transcript_path`, `prompt_cache.warm` |
| Antigravity CLI | `statusLine` in `~/.gemini/antigravity-cli/settings.json` | `conversation_id`, `transcript_path`, `model`, `context_window`, `quota`, `subagents` |

Claude Code's docs say the status line "runs locally and does not consume API tokens". It refreshes on each new assistant message, debounced to 300 ms. Antigravity's runs at most every 300 ms.

samekit provides `samekit statusline`, which prints a short segment:

```text
Opus 5.5 · search task → Haiku (low)
```

It prints nothing when the current model already fits. This channel is better than log polling: the tool hands samekit the live model, effort and transcript path on every turn, so the suggestion is current within a second.

Setup is opt-in (`samekit optimize statusline on`), because it writes the tool's settings file, which samekit doesn't touch today. Many users already have a status line (this Mac does), so samekit adds its segment to the existing command rather than replacing it, and keeps a backup like every other write.

**Codex** works differently. Its status line has built-in items (`model`, `model-with-reasoning`, `reasoning`, `context-used`, `five-hour-limit`, `weekly-limit` and others), and its "Create a custom status line" option takes custom lines from **MCP tools**: a tool that advertises `_meta["openai/ui"].entrypoints` with `type: "statusline"` and a `ui://` resource (from Codex's source, `codex-rs/tui/src/statusline_provider/descriptor.rs`; the docs don't cover it). samekit could ship a one-tool MCP server for this. The catch: a connected MCP server's tool definitions are normally sent to the model every turn, which uses up the plan this feature is meant to save. Measure it before shipping.

No custom status line: Grok Build (its extension API covers MCP servers and plugins, nothing for the status bar), the Antigravity app and IDE, and T3 Code. Those get the menu bar only.

### 3. macOS notification (only when it matters)

A normal banner that disappears on its own, with a **Copy /model …** button. It reuses the notification path the limit warnings already use. It fires only when:

- a heavy model has spent a long stretch on light work (default: 15 or more turns of search, read or small edits on a Debug-or-higher model), or
- the user is about to come back to a large stale chat (see Managing context size).

At most one per session per hour. `optimize_notify` turns it off.

### 4. Command line

```text
$ samekit optimize
Claude Code · voice-ai-personal-assistant · Opus 5.5 (medium), 32K tokens
Recent work (12 responses): search and read (10), small edit (2)
Search and read → Haiku 5.5 (low). The chat is short (32K tokens), so switching now re-reads little.
  - Run /model haiku
  - Run /effort low
  (copied: /model haiku then /effort low)

$ samekit optimize      # a long chat on the right model
Claude Code · Developer · Opus 5.5 (medium), 293K tokens
Recent work (12 responses): plan or decide (9), small edit (3)
Plan or decide → Opus 5.5 fits, at high effort (you're on medium), but every response re-reads 293K tokens of history. Compact now: the answers that follow read far less.
  - Run /compact
  - Run /effort high
Tip: Your default model is opus[1m], a 1M-token context, so chats grow far past 200K before Claude Code compacts them. …

$ samekit optimize "write unit tests for the upload client"
Standard build → Sonnet 5.5 (medium) in Claude Code
  Also: GPT-6 Luna (medium) in Codex CLI (closest you have)
  Also: Gemini 4 Hydrogen (high) in Antigravity
```

## Which models you have

samekit only suggests models the user can pick, built from:

1. **Lists of the models your account has** (the main source, always current):
   - Antigravity's CLI prints every model the account can use (`agy models`, a network call of about 3 s; samekit caches it for a day and asks only when the session is in Antigravity).
   - Codex keeps the account's models in `~/.codex/models_cache*.json`, with `visibility` and the reasoning efforts each offers. On a free plan it holds only the Luna models; a work account shows the whole GPT line. Detection is per machine and never synced, so each Mac gets its own plan's list.
   - T3 Code's `~/.t3/userdata/model-manifest.json` is **not** one of these: it's a catalog of current models per provider, the same for every account (it lists Astra and Sol on a free Codex plan). samekit uses it only for a tool with no account list, marked as a catalog.
2. **Models seen in your logs.** Claude Code, Codex and Antigravity record the model on every turn; Grok Build on every message.
3. **Each tool's settings** where they name models (Claude Code `settings.json` `model`, Codex `config.toml` `model`).
4. **The plan tables below**, as a last resort.

`samekit optimize --models` prints the list per tool, so a wrong guess is easy to spot and fix in `optimize.toml`.

### What each plan includes

Models in a subscription tool aren't the same as the vendor's API list. Codex, for example, offers older IDs like `gpt-6-astra` and `gpt-6.1-sol` next to the newest ones, and some need a minimum CLI version (`gpt-6.1-terra` needs Codex 0.159.0).

**Codex** ([models](https://learn.chatgpt.com/docs/models), [pricing](https://learn.chatgpt.com/docs/pricing); the old developers.openai.com/codex URLs redirect here)

| Plan | Models |
|---|---|
| Free, Go | GPT-6 Luna only, in the desktop app, "subject to rollout" |
| Plus | GPT-6.3 Astra, GPT-6.2 Sol, GPT-6 Luna, GPT-6.1 Terra (usage table also shows GPT-6 Astra and GPT-6.1 Sol) |
| Pro | Everything in Plus, plus Ultrafast on eligible tiers. "Pro plans currently have no five-hour limit." |
| Business, Enterprise, Edu | GPT-6.3 Astra, GPT-6.2 Sol, GPT-6.1 Terra. In Enterprise and Edu, "an administrator must enable Luna first." |

**Antigravity** ([models](https://antigravity.google/docs/models), [plans](https://antigravity.google/docs/plans))

| Model | Free, AI Plus | AI Pro | AI Ultra | Enterprise |
|---|---|---|---|---|
| Gemini 4 Hydrogen (default on Free, Plus, Pro trial) | yes | yes | yes | yes |
| Gemini 4 Neon, Gemini 4 Carbon, Orchestrator | no | yes (paid, or trial on eligible devices) | yes | yes |
| Claude Sonnet 5.5, Claude Opus 5.5 (thinking) | no | yes (not on trials) | yes | yes |
| Gemini 4 Argon, Gemini 3.x Flash, Gemini 3.1 Pro | no | no | no | yes |

**Grok Build** ([models and pricing](https://docs.grok.com/build/agents-window/models-and-pricing))

| Plan | Models |
|---|---|
| Free | Limited usage; no third-party models |
| Plus | Grok 4.7, 4.6, 4.5 and Composer 2.5 "at fixed settings: Fast is off, effort is medium". No model or effort choice beyond these. |
| Premium and above | Adds Fast mode, effort levels, and third-party models (Claude Sonnet, Opus, Haiku 5.5, Gemini 3.1 Pro, GPT-6.x) "at the model's API list price" from prepaid credit |

That last row is the one place money enters: in Grok Build, a Claude or GPT model isn't covered by the subscription; it bills prepaid credit. Optimize marks those suggestions "pays from credit" and only makes them when the quality gain for the task is clear.

**Claude Code** uses the four Claude 5.5 models (plus older ones) on every paid plan.

**T3 Code** doesn't sell models. It "drives the agents you are already signed in to" (Claude Code, Codex, Antigravity, Grok Build, OpenCode and others), so its models are whatever those subscriptions include.

## How to switch models, per tool

| Tool | How | Models |
|---|---|---|
| Claude Code | `/model <alias>` (`haiku`, `sonnet`, `opus`, `fable`), plus `/effort <level>`. Copied to the clipboard. Note: `/model <name>` also saves it as the default for new sessions; to change only this session, open `/model` and press `s` in the picker. The card says so. | Anthropic |
| Codex | CLI: `/model`, pick the model, then its effort ("More reasoning…" shows Max or Ultra where supported). Docs: "use `/model` to switch models or adjust reasoning effort." Desktop app also has `/reasoning`. Start-up: `codex -m gpt-6.2-sol`. New sessions: `model` and `model_reasoning_effort` in `config.toml`, or a profile file `$CODEX_HOME/<name>.config.toml` used with `--profile <name>`. | OpenAI |
| Antigravity | App and IDE: the model selector under the prompt box. CLI: `/model`, `--model gemini-4-neon-xhigh`, `--effort xhigh`. A new choice applies from the next turn: "it continues to use the previously selected reasoning model until it completes its steps for that turn." History carries over (checked in the logs, see Managing context size). | Google, Anthropic |
| Grok Build | The model picker (including Auto). Plus plans can't change effort or Fast. Mid-chat switching isn't documented; the logs record the model on every message, so samekit would see a switch, but none of the 4 chats on this Mac switched. | xAI; third-party on Premium+ from credit |
| T3 Code | The model picker. Switching models within one provider keeps the same native chat, so full history. Switching provider makes T3 build a plain-text context handoff (see Prior art). | Whatever your connected subscriptions include |

## Learning from the user

Suggestions improve from two signals, both read from logs.

**Your choices.** After a suggestion, samekit checks the next turns' model:

- switched to the suggested model: accepted
- switched to a different model: chose that one instead
- no change: ignored

If you keep choosing Sonnet when samekit suggests Luna for test writing, Sonnet becomes the suggestion for test writing after 3 such choices (`optimize_learn_after`). Ignoring counts more weakly than choosing something else.

**Your results.** For each model and task type, samekit tracks warning signs:

- the share of commands that failed
- edits redone to the same file within the task
- a stronger model picked right after a weaker one on the same task
- corrections from you right after the model's turn ("no", "that's wrong", "revert", "undo"), using a short fixed word list, counting only

When a model's warning signs for a task type stay clearly above the others', samekit stops suggesting it there and says why. These are signals, not quality scores, and the report says so.

Learning stays on the machine, in `~/.samekit/optimize-history.json`, and does not sync unless the user opts in, since habits differ between work and personal machines.

## Autopilot: set it and forget it, but optimized

Most people set one model once and never touch it again, and that model is the wrong fit for most of their work. Autopilot keeps the "set it and forget it" habit but makes the setting smart: you turn it on once, and samekit keeps your setup matched to how you actually work.

### What it changes

samekit reads logs; it doesn't control the tools' chat windows. So Autopilot works through the settings and files each tool already reads, and its changes apply from the next chat or the next delegated task.

| Lever | What Autopilot does | Tools |
|---|---|---|
| **Delegation** (the biggest saving) | Writes subagent files pinned to light models, for example a "searcher" on Haiku 5.5 (low), and one standing line in the project's `CLAUDE.md` / `AGENTS.md`: "use the searcher subagent for file searches." The main model then delegates by itself, in every session. | Claude Code (agent files with `model:`), Codex (`~/.codex/agents/*.toml`), Grok Build (`model:` in agent files) |
| **Default model and effort for new chats** | From your own history, for example "in this project 70% of your tokens go to standard building", sets the project's default to Sonnet 5.5 (medium) instead of Opus, and keeps Opus for planning and debugging through the suggestions. | Claude Code `settings.json`, Codex `config.toml` / profiles |
| **Built-in delegation** | Suggests turning on Orchestrator, which already plans with a strong model and executes with a light one. Autopilot doesn't change Antigravity settings itself. | Antigravity |
| **Mid-chat switches** | Not possible from outside a running chat, so these stay suggestions (menu bar card, status line). | — |

### How it plays out

1. **You turn it on once,** for a project or for everything: `samekit optimize autopilot on [--project <dir>]`.
2. **samekit sets things up from your history,** the same data as `samekit usage`. Example: 70% building, 20% searching leads to Sonnet 5.5 (medium) as the default for new chats, a Haiku searcher subagent, and Opus kept for planning and debugging.
3. **It keeps tuning in the background.** When your work shifts, or a new model arrives in your plan, it adjusts. When the warning signs from Learning rise for a task type (failed commands, redone edits, your corrections), it moves that task type back up to a stronger model by itself.
4. **You can always see and undo it.** The menu bar shows the current setup ("Autopilot: building on Sonnet, searches on Haiku, planning on Opus") with one click to turn it off, which restores your previous settings.

### Guardrails

- **Opt-in,** per project or per tool, off by default.
- **Only safe moves downward:** sending search-and-read and small edits to light models, and lowering the default for standard building. Planning, debugging and writing for people are never moved to a lighter model automatically; Autopilot may only move them up.
- **Evidence first:** a change needs enough history (default: 50 classified responses for that task type in the project, `optimize_autopilot_min_responses`), and for a model you haven't used on that task, a suggestion you accepted at least `optimize_learn_after` times with low warning signs.
- **Reversible:** every file Autopilot writes is backed up first, the way samekit already backs up harness files, and its own lines in `CLAUDE.md` / `AGENTS.md` sit between markers so they can be removed cleanly.
- **Visible:** each change is logged in `~/.samekit/optimize-autopilot.log` and shown in the menu bar, with the reason ("searches moved to Haiku: 214 search turns, no rise in warning signs").
- **Never inside a running chat,** and never a change to the user's own text in `CLAUDE.md` / `AGENTS.md`.

## `samekit usage`: where your plan went

Optimize needs per-turn records anyway, so the same data answers "where did my allowance go?", by task, not by dollar:

```text
$ samekit usage --days 30

Last 30 days, all tools

By task type                 Turns   Tokens   On a model heavier than the task needs
  Search and read            4,120    2.9B    71%   (mostly Opus 5.5 → fits Haiku 5.5)
  Small edit                 1,310    0.6B    64%   (Opus 5.5 → fits Haiku 5.5)
  Standard build             2,050    1.4B    40%   (Opus 5.5 → fits Sonnet 5.5)
  Debug                        640    0.5B     –
  Plan or decide               310    0.3B     –
  Writing for people           180    0.1B     –

By tool and model            Tokens   Share
  Claude Code  Opus 5.5       4.4B    76%
    of which Haiku subagents  0.2B
  Codex        GPT-6.3 Astra  0.6B    10%
  Antigravity  Gemini 4 Neon  0.4B     7%
  Antigravity  Opus 5.5       0.2B     3%
  Grok Build   grok-4.7       (context only)

Stale chats picked up: 212, re-reading 18.4M tokens
Rate limits hit: Claude Code 5-hour window 9 times, Codex weekly limit once
```

Tokens include cache reads, which are most of the volume in long chats; `--detail` splits input, cache and output. Rate-limit lines come from what the tools record: Codex logs its limits and plan, Claude Code's status line reports the five-hour and seven-day limits, Antigravity's reports quota.

Flags: `--days N`, `--project <dir>`, `--tool <name>`, `--detail`, `--json`, and `--api-equivalent` for anyone who wants API list-price estimates (off by default). The menu bar gets a **Usage** tab with the same numbers. Claude Code saves subagent logs separately (`<session>/subagents/`), so the report shows whether delegation is working.

## What the logs give us

Checked against real logs on one Mac on 2026-12-12. Today each adapter reads usage but keeps only the latest context size and model, for the limit warnings. Optimize keeps one record per turn:

```rust
pub struct TurnRecord {
    pub at: Option<u64>,
    pub model: String,
    pub effort: Option<String>,
    pub task_type: Option<TaskType>,
    pub input: u64,        // uncached input
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
    pub tools: Vec<String>,
    pub edits: u32,
    pub failed_commands: u32,
    pub subagent: bool,
}
```

| Tool | Where | Fields |
|---|---|---|
| Claude Code | `message.usage` and `message.model` on each assistant line; subagents in `<session>/subagents/` | `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`. Full coverage. Effort appears at `message.output_config.effort` on `api-request-blob` lines, a few per session (1–5 in each of the last 5 sessions on this Mac), so the latest one gives the effort in use. The status line's `effort.level` gives it live. |
| Codex | `event_msg` / `token_count` → `info.last_token_usage`; model from `turn_context`; `rate_limits` with `plan_type` | `input_tokens` (includes cached), `cached_input_tokens`, `cache_write_input_tokens` (0 in every sample), `output_tokens` (includes reasoning when `info.last_usage_includes_reasoning` is true), `reasoning_output_tokens`, `total_tokens`. Uncached input = `input_tokens − cached_input_tokens`. Skip lines where `info` is null. |
| Antigravity | `PLANNER_RESPONSE` lines | `input_tokens` (uncached only), `cache_read_tokens`, `output_tokens`, and `model` with effort as a suffix (`gemini-4-neon-high`, `claude-opus-5-5-medium`). No cache-write field. |
| Grok Build | `composerData` and `bubbleId:*` in `state.vscdb` | Model per message (`grok-4.7` seen) and context size (`contextWindowStatusAtCreation`). Messages have `tokenCount.inputTokens/outputTokens`, but all were 0 in all three databases on this Mac, and `usageData` was empty. The docs show usage only on the web dashboard. Task types and models only; no token counts. |
| T3 Code | `~/.t3/userdata/statev2.sqlite` (SQLite, event-sourced) | T3 Code runs the real agents, so their own logs are written as usual. Checked on this Mac: every one of 10 T3 threads points (`nativeThreadRef.nativeId` in `provider-thread.updated` events) to a session file samekit already reads, 9 in `~/.claude/projects`, 1 in `~/.codex/sessions`. T3's own database stores no token counts. So T3 support is mostly free: read the usual logs and use T3's database only to group sessions by T3 thread. Antigravity is different: T3 runs it over ACP with its own profile, and stores each chat as SQLite at `~/.t3/userdata/providers/antigravity/<profile>/antigravity-acp/conversations/<id>.db` (from T3's source, `AntigravitySessionFiles.ts`), not in `~/.gemini/antigravity/brain/`. That needs a new reader; there's no sample on this Mac yet. |

The samples were small (7 Codex usage events, 10 Antigravity sessions with 4,202 turns, 24 Grok Build messages). Milestone 1 adds recorded fixtures for each tool.

## Privacy

Same rules as handoff. Everything stays local. Optimize stores counts, model names, tool names, task types and timestamps, never message text. The classifier reads message text in memory and discards it. The status line prints only model names and task types.

## CLI

```bash
samekit optimize                         # best fit for the current session in this folder
samekit optimize "<what you're about to do>"
samekit optimize --models                # models samekit thinks you have, per tool
samekit optimize --why                   # the signals behind the current suggestion
samekit optimize --session <id>          # another session instead of the newest here
samekit optimize --no-clipboard          # don't copy the command or sentence
samekit optimize --refresh               # ask Antigravity for its model list again
samekit optimize statusline on|off       # status line segment (Claude Code, Antigravity CLI)
samekit optimize autopilot on|off|status [--project <dir>]   # set it and forget it, but optimized
samekit statusline                     # the segment itself (called by the tool)
samekit usage [--days 30] [--project <dir>] [--tool <name>] [--detail] [--json] [--api-equivalent]
```

New `machine.toml` keys: `optimize_hints` (on/off), `optimize_notify` (on/off), `optimize_notify_min_turns`, `optimize_short_chat_tokens`, `optimize_compact_tokens`, `optimize_stale_idle_minutes`, `optimize_stale_min_tokens`, `optimize_learn_after`, `optimize_delegate_min_turns`, `optimize_autopilot` (off, or the projects it covers), `optimize_autopilot_min_responses`.

## Milestones

Ordered so each step ships something useful on its own.

1. **Per-turn records** in the Claude Code, Codex and Antigravity adapters, plus Grok Build models and context size, with recorded fixtures.
2. **Task classifier** over the digest and recent turns, tested on fixtures.
3. **`samekit usage`**: where the plan went, by task type, tool and model.
4. **Better summaries:** every short user message, a transcript pointer, deltas when switching back. Ships in handoff first.
5. **Model ladder and available-model detection** (`agy models`, Codex's model cache, logs, settings; T3's catalog only as a fallback), with `samekit optimize --models`.
6. **`samekit optimize`** on the command line: model, effort, context and delegate suggestions, how-to-switch per tool, in-place vs. compact vs. fresh chat, compact now past 150K, and the 1M-context tip. The 40K and 150K thresholds are fixed in this milestone; the `machine.toml` keys come later.
7. **Menu bar:** Suggestions cards, Usage tab, notifications.
8. **Status line** for Claude Code, then the Antigravity CLI.
9. **Learning** from choices and results.
10. **T3 Code** grouping: map T3 threads to the native sessions samekit already reads.
11. **Autopilot:** delegation first (subagent files and the standing line), then default model and effort for new chats, with backups, markers, the change log and the menu bar view. A narrow delegation-only Autopilot could ship earlier, right after milestone 6, if it waits for enough history in each project.

Milestones 1–3 are useful on their own: a free, local view of where your subscriptions go, by task, across several tools.

## Later, not in v1

- **Suggestions before the model answers.** samekit reads logs, so it sees a request after the current model has started on it. In v1 suggestions help with the next step, or with a pattern over recent turns. A Claude Code `UserPromptSubmit` hook could suggest before the model runs, but anything a hook adds to the chat is re-read every turn, and samekit doesn't manage hooks today.
- **Autopilot inside a running chat.** Autopilot changes defaults and delegation, which take effect from the next chat. Switching the model of a chat that's already running would need the tool to offer a way to do it from outside.

## Open questions

Researched on 2026-12-12 against the vendors' docs, Codex's and T3 Code's source, and the logs on one Mac. Answers are in the sections above. Still open:

1. **Grok Build mid-chat switching.** Not documented, and no chat on this Mac switched. Needs one test by hand: change the model in an existing chat, then check that the next messages record the new model and keep the history.
2. **Antigravity `flash` and `pro` subagent tiers.** The docs don't say which models these are. Find out by running a subagent of each tier and reading the model in its log.
3. **Codex status line through MCP.** Build a one-tool MCP server with a `statusline` entrypoint and measure how many tokens its definition adds per turn. If it's more than a few hundred, Codex gets the menu bar only.
4. **Does an effort change keep the cache?** If changing effort mid-chat keeps the prompt cache, effort is the cheapest lever in a long chat. Check in Claude Code, Codex and Antigravity logs: compare cache reads on the turn before and after an effort change.
5. **Antigravity inside T3 Code.** The reader for T3's Antigravity SQLite files needs a sample chat to test against.
6. **How plans weigh models.** Vendors don't say exactly how much of a plan each model uses. Codex publishes messages per five hours on Plus (GPT-6.3 Astra 18–150, GPT-6.2 Sol 17–180); the others don't. The light-to-heavy order in the Appendix is enough for picking, but a plan-share figure ("this stretch used about 20% of your five-hour window") would need each tool's own limit readings, which Codex and Claude Code's status line provide.

7. **Autopilot's file formats.** Confirm before milestone 11, against each tool's current docs: that Codex agent files in `~/.codex/agents/` and Grok Build agent files accept a pinned model, and whether a Claude Code hook can change the model of a running chat (as far as is known, hooks can add text to a chat but not switch its model).

9. **Autopilot for Antigravity.** Milestone 11 suggests Orchestrator for Antigravity projects and changes nothing there. Find out whether the Antigravity CLI's `settings.json` (or the app's own settings) accepts a default model, and whether Antigravity has an agent file that pins a model, before Autopilot writes anything for it. Codex agent files and project defaults, and Grok Build agent files, are still unconfirmed too (question 7), so milestone 11 changes Claude Code only.

8. **How cache reads count against plans.** Most tokens in long chats are cache reads, which the API bills at a fraction of normal input. No vendor says how they weigh against subscription limits, so "compacting cut tokens by 80%" may be a much smaller cut in plan usage. Check with Claude Code's and Codex's limit readings: the same work in a compacted and an uncompacted chat.

Settled: model lists come from the tools at runtime (`agy models`, Codex's model cache, logs, settings; T3's catalog only as a fallback), with a small built-in ladder as the fallback. Grok Build records no token counts, so it reports task types and models only.

## Prior art

| Project | Approach | How optimize differs |
|---|---|---|
| [musistudio/claude-code-router](https://github.com/musistudio/claude-code-router) | Local API proxy that picks a provider per request | No proxy, no API keys; works with the subscriptions you have |
| [nobodyohm-web/claude-code-model-router](https://github.com/nobodyohm-web/claude-code-model-router) | Claude Code plugin: prompt classifier hook, subagents per tier | Works across tools; suggests instead of steering; learns from your choices |
| [nedjamez/claude-code-model-router](https://github.com/nedjamez/claude-code-model-router) | Hook that picks a subagent's model | Same idea as the opt-in "writing preferences" item under Later |
| [jdogresorg/claude-model-router](https://github.com/jdogresorg/claude-model-router) | Usage tracking hook, CLAUDE.md rules, Haiku classifier | No model calls; reads existing logs |
| [ToolMonsters/claude-code-routing](https://github.com/ToolMonsters/claude-code-routing) | Haiku reads files and writes boilerplate | Their test found reading barely moved usage, so choosing the model per task matters more |
| [T3 Code](https://t3.codes) | One app over your existing agent subscriptions; switches models mid-thread. On a provider switch it builds a plain-text handoff from the thread (user and assistant messages, commands, files changed), capped at 16K tokens (`T3CODE_CONTEXT_HANDOFF_TOKEN_CAP`): the whole thread the first time a provider joins, afterwards only what that provider missed. Also a Usage view with tokens and pooled subscription quotas. | Optimize adds what T3 doesn't: which model, effort and chat size fit this task. Works inside and outside T3, and reads the same native logs T3 does. |

## Appendix: the model ladder

The order optimize uses to pick "the lightest model that fits", lightest first. The order comes from each vendor's positioning, backed by the vendors' list prices (checked 2026-12-12: [Anthropic](https://platform.claude.com/docs/en/about-claude/pricing), [OpenAI](https://developers.openai.com/api/docs/pricing), [Google](https://aistudio.google.com/docs/pricing), [xAI](https://docs.grok.com/developers/pricing)) as a rough guide to how heavy each model is. Prices are never shown to users.

| Vendor | Lightest → heaviest |
|---|---|
| Anthropic | Haiku 5.5 → Sonnet 5.5 → Opus 5.5 → Fable 5.2 |
| OpenAI | Luna → Terra → Sol → Astra |
| Google | Gemini 3.5 Flash-Lite → Gemini 4 Hydrogen → Neon → Carbon |
| xAI | Composer 2.5, Grok 4.5 → Grok 4.7 (effort low → xhigh); Grok 4.7 Fast is the same model, faster |

Within one model, effort is its own ladder: low → medium → high → xhigh → max.
