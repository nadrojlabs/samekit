//! `samekit optimize`: the best fit for the session in front of you. Names the task, picks the
//! lightest model you have that fits it and its effort, then the lever that saves the most:
//! an effort change, a model switch in place, compact then switch, a fresh chat with a
//! summary, or delegating light work to a subagent. Suggestions only: nothing is changed.

use super::classify::{classify, label_turns, Classification, Difficulty, TaskType, WINDOW};
use super::learn::History;
use super::models::{base_id, rung, AvailableModel, ToolModels, Vendor};
use crate::handoff::digest::{Msg, SessionDigest};
use crate::model::Harness;
use serde::Serialize;

/// A chat under this many tokens of context switches model in place (`optimize_short_chat_tokens`).
pub const SHORT_CHAT_TOKENS: u64 = 40_000;
/// Past this much context, compacting saves more than any model change, even when the model
/// fits. On one Mac's last 30 days of Claude Code, compacting at 150K would have cut the
/// tokens read by about 80%.
pub const COMPACT_AT_TOKENS: u64 = 150_000;
/// Search-and-read responses in the recent stretch before delegating is worth its overhead
/// (`optimize_delegate_min_turns`).
pub const DELEGATE_MIN_TURNS: usize = 5;

/// The model and effort that fit a task type, per vendor, as (ladder rung, effort). Rungs are
/// those of [`super::models::rung`]; see the spec's "Which models fit which task".
fn wanted(vendor: Vendor, task: TaskType) -> (u8, &'static str) {
    use TaskType::*;
    match (vendor, task) {
        (Vendor::Anthropic, SearchRead) => (1, "low"),
        (Vendor::Anthropic, SmallEdit) => (1, "medium"),
        (Vendor::Anthropic, StandardBuild) => (2, "medium"),
        (Vendor::Anthropic, Debug) => (3, "medium"),
        (Vendor::Anthropic, PlanDecide) => (3, "high"),
        (Vendor::Anthropic, WritingForPeople) => (3, "medium"),
        (Vendor::OpenAI, SearchRead) => (1, "low"),
        (Vendor::OpenAI, SmallEdit) => (1, "medium"),
        (Vendor::OpenAI, StandardBuild) => (3, "medium"),
        (Vendor::OpenAI, Debug) => (4, "medium"),
        (Vendor::OpenAI, PlanDecide) => (4, "high"),
        (Vendor::OpenAI, WritingForPeople) => (2, "medium"),
        (Vendor::Google, SearchRead) => (1, "low"),
        (Vendor::Google, SmallEdit) => (2, "low"),
        (Vendor::Google, StandardBuild) => (2, "high"),
        (Vendor::Google, Debug) => (3, "high"),
        (Vendor::Google, PlanDecide) => (4, "medium"),
        (Vendor::Google, WritingForPeople) => (3, "medium"),
        (Vendor::XAi, SearchRead) => (2, "low"),
        (Vendor::XAi, SmallEdit) => (2, "low"),
        (Vendor::XAi, StandardBuild) => (2, "medium"),
        (Vendor::XAi, Debug) => (2, "high"),
        (Vendor::XAi, PlanDecide) => (2, "xhigh"),
        (Vendor::XAi, WritingForPeople) => (2, "medium"),
    }
}

const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

fn effort_index(e: &str) -> usize {
    EFFORTS.iter().position(|x| *x == e).unwrap_or(2)
}

/// A model and effort level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pick {
    pub model: String,
    /// Plain name: `Sonnet 5.5`, `Gemini 4 Hydrogen`.
    pub name: String,
    pub effort: Option<String>,
    /// True when the model that fits isn't available and this is the closest you have.
    pub best_available: bool,
}

impl Pick {
    pub fn label(&self) -> String {
        match &self.effort {
            Some(e) => format!("{} ({e})", self.name),
            None => self.name.clone(),
        }
    }
}

/// What to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lever {
    /// The current model and effort fit.
    Stay,
    /// Same model, different effort.
    Effort,
    /// Switch model in this chat: it's short, so little is re-read.
    SwitchInPlace,
    /// Long Claude Code chat: `/compact`, then switch.
    CompactThenSwitch,
    /// Long chat elsewhere: a new chat on the new model, with samekit's summary.
    FreshChat,
    /// Keep the strong model in charge; send the light work to a subagent.
    Delegate,
    /// The model fits, but the chat is long: compact it (or start fresh with a summary).
    Compact,
}

#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    pub harness: Harness,
    pub harness_name: &'static str,
    pub session_id: String,
    pub task: TaskType,
    pub task_label: &'static str,
    pub difficulty: Difficulty,
    /// Main-chat responses in the recent stretch, by type, most first.
    pub recent: Vec<(String, usize)>,
    pub current: Option<Pick>,
    pub context_tokens: Option<u64>,
    pub pick: Pick,
    pub lever: Lever,
    /// One sentence on what to do.
    pub headline: String,
    /// The exact steps in this tool.
    pub steps: Vec<String>,
    /// Text worth copying: a command or a sentence to paste.
    pub copy: Option<String>,
    /// The signals behind it (`--why`).
    pub why: Vec<String>,
    /// Advice beyond this chat, such as a default that lets chats grow very long.
    pub tips: Vec<String>,
    /// How your past choices and results changed the pick.
    pub learned: Vec<String>,
    /// The T3 Code thread this session runs in, if any (its title).
    pub t3_thread: Option<String>,
}

/// The model and effort that fit `task` in a tool, among `models`, for `vendor`. Prefers the
/// wanted rung, else the nearest heavier one, else the heaviest lighter one (marked
/// best available). Hard tasks go one rung up, or one effort step up at the top rung.
pub fn pick_for(
    vendor: Vendor,
    task: TaskType,
    difficulty: Difficulty,
    models: &[AvailableModel],
) -> Option<Pick> {
    pick_skipping(vendor, task, difficulty, models, &[])
}

/// [`pick_for`], passing over the models in `skip` unless nothing else is left.
pub fn pick_skipping(
    vendor: Vendor,
    task: TaskType,
    difficulty: Difficulty,
    models: &[AvailableModel],
    skip: &[String],
) -> Option<Pick> {
    let (mut want, effort) = wanted(vendor, task);
    let mut effort = effort.to_string();
    if difficulty == Difficulty::Hard {
        if want < vendor.rungs() {
            want += 1;
        } else {
            effort = EFFORTS[(effort_index(&effort) + 1).min(EFFORTS.len() - 1)].to_string();
        }
    }
    let all_of_vendor: Vec<&AvailableModel> = models
        .iter()
        .filter(|m| m.rung.is_some_and(|r| r.vendor == vendor))
        .collect();
    let kept: Vec<&AvailableModel> = all_of_vendor
        .iter()
        .filter(|m| !skip.contains(&m.id))
        .copied()
        .collect();
    let of_vendor = if kept.is_empty() { all_of_vendor } else { kept };
    let rung_of = |m: &AvailableModel| m.rung.map(|r| r.rung).unwrap_or(0);
    // Newest of a rung first: the model id with the highest version sorts last by id, so
    // prefer ids that sort later within a rung.
    let best_at = |r: u8| {
        of_vendor
            .iter()
            .filter(|m| rung_of(m) == r)
            .max_by(|a, b| a.id.cmp(&b.id))
            .copied()
    };
    let (chosen, best_available) = match best_at(want) {
        Some(m) => (m, false),
        None => match (want + 1..=vendor.rungs()).find_map(best_at) {
            Some(m) => (m, false),
            None => ((1..want).rev().find_map(best_at)?, true),
        },
    };
    let effort = fit_effort(&effort, &chosen.efforts);
    Some(Pick {
        model: chosen.id.clone(),
        name: display_name(chosen),
        effort,
        best_available,
    })
}

/// The wanted effort, or the nearest the model offers. `None` when the model offers none
/// (Grok Build Plus, say) and none is known.
fn fit_effort(want: &str, offered: &[String]) -> Option<String> {
    if offered.is_empty() || offered.iter().any(|e| e == want) {
        return Some(want.to_string());
    }
    let w = effort_index(want) as i32;
    offered
        .iter()
        .min_by_key(|e| ((effort_index(e) as i32 - w).abs(), effort_index(e)))
        .cloned()
}

/// `Haiku 5.5`, `GPT-6 Luna`, `Gemini 4 Hydrogen`, `grok-4.7`.
pub fn display_name(m: &AvailableModel) -> String {
    if let Some(n) = &m.name {
        return n
            .trim_start_matches("Claude ")
            .replace("GPT-6-", "GPT-6 ")
            .to_string();
    }
    model_name(&m.id)
}

/// A readable name from a model id.
pub fn model_name(id: &str) -> String {
    if let Some(rest) = id.strip_prefix("claude-") {
        // claude-sonnet-5-5 -> Sonnet 5.5
        let mut parts = rest.split('-');
        let family = parts.next().unwrap_or("");
        let version: Vec<&str> = parts.collect();
        let mut f = family.to_string();
        if let Some(c) = f.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        return format!("{f} {}", version.join(".")).trim().to_string();
    }
    if let Some(rest) = id.strip_prefix("gemini-") {
        let words: Vec<String> = rest
            .split('-')
            .map(|w| {
                let mut w = w.to_string();
                if let Some(c) = w.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                w
            })
            .collect();
        return format!("Gemini {}", words.join(" "));
    }
    if let Some(rest) = id.strip_prefix("gpt-") {
        // gpt-6.2-sol -> GPT-6.2 Sol
        let (version, family) = rest.split_once('-').unwrap_or((rest, ""));
        let mut f = family.to_string();
        if let Some(c) = f.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        return format!("GPT-{version} {f}").trim().to_string();
    }
    id.to_string()
}

/// The current model and effort: the last main-chat response's.
fn current(d: &SessionDigest, models: &[AvailableModel]) -> Option<Pick> {
    let last = d
        .turns
        .iter()
        .rev()
        .find(|t| !t.subagent && t.model.is_some());
    let raw = last.and_then(|t| t.model.clone()).or(d.model.clone())?;
    let (id, suffix) = base_id(&raw);
    let effort = last.and_then(|t| t.effort.clone()).or(suffix);
    let name = models
        .iter()
        .find(|m| m.id == id)
        .map(display_name)
        .unwrap_or_else(|| model_name(&id));
    Some(Pick {
        model: id,
        name,
        effort,
        best_available: false,
    })
}

/// Search-and-read responses among the last [`WINDOW`] main-chat ones.
fn recent_counts(d: &SessionDigest) -> Vec<(TaskType, usize)> {
    let labels: Vec<Option<TaskType>> = d
        .turns
        .iter()
        .zip(label_turns(d))
        .filter(|(t, _)| !t.subagent)
        .map(|(_, l)| l)
        .collect();
    let window = &labels[labels.len().saturating_sub(WINDOW)..];
    let mut counts: Vec<(TaskType, usize)> = TaskType::ALL
        .iter()
        .map(|t| (*t, window.iter().filter(|l| **l == Some(*t)).count()))
        .filter(|(_, n)| *n > 0)
        .collect();
    counts.sort_by_key(|c| std::cmp::Reverse(c.1));
    counts
}

/// Light work in a row on a heavy model before a notification is worth it.
pub const NOTIFY_LIGHT_RESPONSES: usize = 15;

/// One live session's suggestion, as the menu bar shows it.
#[derive(Debug, Clone, Serialize)]
pub struct LiveSuggestion {
    /// The project folder's name, when known.
    pub project: Option<String>,
    /// When the session last changed, in Unix seconds.
    pub modified: u64,
    /// Changes when the work does: a card dismissed under one key comes back under another.
    pub dismiss_key: String,
    /// Worth a notification: a heavy model on a long run of light work.
    pub notify: bool,
    /// Light responses in a row at the end of the chat on a heavy model.
    pub light_streak: usize,
    #[serde(flatten)]
    pub suggestion: Suggestion,
}

/// Wraps a suggestion for the menu bar. Stay suggestions aren't shown, so `None`.
pub fn live(
    d: &SessionDigest,
    s: Suggestion,
    project: Option<String>,
    modified: u64,
) -> Option<LiveSuggestion> {
    if s.lever == Lever::Stay {
        return None;
    }
    let light_streak = heavy_on_light(d);
    Some(LiveSuggestion {
        project,
        modified,
        dismiss_key: format!(
            "{}:{}:{:?}:{}",
            s.session_id, s.task_label, s.lever, s.pick.model
        ),
        notify: light_streak >= NOTIFY_LIGHT_RESPONSES,
        light_streak,
        suggestion: s,
    })
}

/// How many main-chat responses in a row, at the end, were searching, reading or small edits
/// on a heavy model (rung 3 and up).
pub fn heavy_on_light(d: &SessionDigest) -> usize {
    let labels = label_turns(d);
    d.turns
        .iter()
        .zip(labels)
        .filter(|(t, _)| !t.subagent)
        .rev()
        .take_while(|(t, label)| {
            let heavy = t
                .model
                .as_deref()
                .and_then(rung)
                .is_some_and(|r| r.rung >= 3);
            heavy && matches!(label, Some(TaskType::SearchRead | TaskType::SmallEdit))
        })
        .count()
}

/// The suggestion for a session in `tool`, or `None` when there's too little to go on.
pub fn suggest(d: &SessionDigest, tool: &ToolModels) -> Option<Suggestion> {
    suggest_with(d, tool, None)
}

/// [`suggest`], adjusted by what samekit has learned: models whose warning signs stand out
/// for the task are passed over, and a model you keep choosing instead takes the pick.
pub fn suggest_with(
    d: &SessionDigest,
    tool: &ToolModels,
    history: Option<&History>,
) -> Option<Suggestion> {
    let class = classify(d)?;
    let now = current(d, &tool.models);
    let vendor = now
        .as_ref()
        .and_then(|c| rung(&c.model))
        .map(|r| r.vendor)
        .or_else(|| default_vendor(d.harness))?;
    let mut learned = Vec::new();
    let flags = history
        .map(|h| h.flagged(d.harness, class.task))
        .unwrap_or_default();
    let skip: Vec<String> = flags.iter().map(|f| f.model.clone()).collect();
    let mut pick = pick_skipping(vendor, class.task, class.difficulty, &tool.models, &skip)?;
    for f in &flags {
        if f.model != pick.model {
            learned.push(format!(
                "Not suggesting {}: {}",
                model_name(&f.model),
                f.reason
            ));
        }
    }
    if let Some(p) = history.and_then(|h| h.preference(d.harness, class.task, &pick.model)) {
        let chosen = tool
            .models
            .iter()
            .find(|m| m.id == p.model && !skip.contains(&m.id));
        if let Some(m) = chosen {
            learned.push(format!(
                "You've picked {} over {} for {} {} time{}, so it's the suggestion now.",
                display_name(m),
                pick.name,
                class.task.label().to_lowercase(),
                p.times,
                if p.times == 1 { "" } else { "s" }
            ));
            let effort = pick
                .effort
                .as_deref()
                .and_then(|e| fit_effort(e, &m.efforts));
            pick = Pick {
                model: m.id.clone(),
                name: display_name(m),
                effort,
                best_available: false,
            };
        }
    }
    let context = d.context_tokens.or_else(|| {
        d.turns
            .iter()
            .rev()
            .find(|t| !t.subagent)
            .map(|t| t.context())
    });
    let recent = recent_counts(d);
    let searches = recent
        .iter()
        .find(|(t, _)| *t == TaskType::SearchRead)
        .map_or(0, |(_, n)| *n);
    let long = context.is_some_and(|c| c >= SHORT_CHAT_TOKENS);
    let current_rung = now.as_ref().and_then(|c| rung(&c.model)).map(|r| r.rung);
    let pick_rung = rung(&pick.model).map(|r| r.rung);
    let heavy_now = current_rung.is_some_and(|r| r >= 3);

    let same_model = now.as_ref().is_some_and(|c| c.model == pick.model);
    let same_effort = now
        .as_ref()
        .is_some_and(|c| c.effort.is_none() || pick.effort.is_none() || c.effort == pick.effort);

    let lever = if long && heavy_now && searches >= DELEGATE_MIN_TURNS {
        Lever::Delegate
    } else if same_model && context.is_some_and(|c| c >= COMPACT_AT_TOKENS) {
        Lever::Compact
    } else if same_model && same_effort {
        Lever::Stay
    } else if same_model {
        Lever::Effort
    } else if !long {
        Lever::SwitchInPlace
    } else if d.harness == Harness::Cursor {
        // Grok Build's mid-chat model switch isn't confirmed: a fresh chat with a summary.
        Lever::FreshChat
    } else {
        Lever::CompactThenSwitch
    };

    let mut s = Suggestion {
        harness: d.harness,
        harness_name: d.harness.display_name(),
        session_id: d.session_id.clone(),
        task: class.task,
        task_label: class.task.label(),
        difficulty: class.difficulty,
        recent: recent
            .iter()
            .map(|(t, n)| (t.label().to_string(), *n))
            .collect(),
        current: now,
        context_tokens: context,
        pick,
        lever,
        headline: String::new(),
        steps: Vec::new(),
        copy: None,
        why: why(&class, context, searches, current_rung, pick_rung),
        tips: tips(d.harness, tool, context),
        learned,
        t3_thread: None,
    };
    instructions(&mut s, tool);
    Some(s)
}

/// Rewrites the steps for a session that runs inside T3 Code. T3 picks the model per thread
/// in its own model picker; switching within one provider keeps the native chat, so the
/// whole history is re-read. Shrinking a long chat means a new T3 thread started from
/// samekit's summary. The delegate sentence works anywhere, so it stays.
pub fn in_t3(s: &mut Suggestion, thread: &str) {
    s.t3_thread = Some(thread.to_string());
    let pick = s.pick.label();
    let task = s.task_label;
    let tokens = s
        .context_tokens
        .map(|c| format!("{}K", c.div_ceil(1000)))
        .unwrap_or_else(|| "?".into());
    let caveat = if s.pick.best_available {
        " It's the closest you have."
    } else {
        ""
    };
    let picker = |s: &Suggestion| {
        match &s.pick.effort {
        Some(e) => format!(
            "In the T3 Code thread \"{thread}\", pick {} in the model picker, at {e} effort if it offers one",
            s.pick.name
        ),
        None => format!(
            "In the T3 Code thread \"{thread}\", pick {} in the model picker",
            s.pick.name
        ),
    }
    };
    let fresh = |s: &mut Suggestion| {
        s.steps = vec![
            "Run `samekit handoff` in the project folder (it copies a resume prompt)".into(),
            format!(
                "Start a new thread in T3 Code on {} and paste the prompt",
                s.pick.label()
            ),
        ];
        s.copy = Some("samekit handoff".into());
    };
    match s.lever {
        Lever::Stay | Lever::Delegate => {}
        Lever::Effort | Lever::SwitchInPlace => {
            s.steps = vec![picker(s)];
            s.copy = None;
        }
        Lever::CompactThenSwitch | Lever::FreshChat => {
            s.lever = Lever::FreshChat;
            s.headline = format!(
                "{task} → {pick}.{caveat} Switching in this T3 thread re-reads {tokens} tokens. A new thread with a summary uses about 2.5K."
            );
            fresh(s);
        }
        Lever::Compact => {
            s.headline = format!(
                "{task} → {} fits, but every response re-reads {tokens} tokens of history. Start a new T3 thread from a summary: the answers that follow read far less.",
                s.pick.name
            );
            fresh(s);
        }
    }
}

/// The vendor whose models a tool runs when the log doesn't say.
fn default_vendor(h: Harness) -> Option<Vendor> {
    match h {
        Harness::Claude => Some(Vendor::Anthropic),
        Harness::Codex => Some(Vendor::OpenAI),
        Harness::Antigravity | Harness::Gemini => Some(Vendor::Google),
        Harness::Cursor => Some(Vendor::XAi),
    }
}

/// A 1M-context default lets Claude Code chats grow far past 200K before anything compacts
/// them; most of the tokens then go to re-reading the history.
fn tips(h: Harness, tool: &ToolModels, context: Option<u64>) -> Vec<String> {
    let mut t = Vec::new();
    if let (Harness::Claude, Some(default)) = (h, tool.default_model.as_deref()) {
        if default.to_lowercase().contains("[1m]")
            && context.is_some_and(|c| c >= COMPACT_AT_TOKENS)
        {
            let plain = default.split('[').next().unwrap_or(default);
            t.push(format!(
                "Your default model is {default}, a 1M-token context, so chats grow far past 200K before Claude Code compacts them. With plain {plain} it compacts on its own much sooner: run /model {plain} once, or set \"model\": \"{plain}\" in ~/.claude/settings.json."
            ));
        }
    }
    t
}

fn why(
    class: &Classification,
    context: Option<u64>,
    searches: usize,
    current_rung: Option<u8>,
    pick_rung: Option<u8>,
) -> Vec<String> {
    let mut w: Vec<String> = class.signals.clone();
    if class.difficulty == Difficulty::Hard {
        w.push("hard: repeated failures, so one step up the ladder".into());
    }
    if let Some(c) = context {
        w.push(format!(
            "context {}K tokens ({} than the {}K short-chat line)",
            c / 1000,
            if c >= SHORT_CHAT_TOKENS {
                "more"
            } else {
                "less"
            },
            SHORT_CHAT_TOKENS / 1000
        ));
    }
    if searches > 0 {
        w.push(format!(
            "{searches} search-and-read responses in the last {WINDOW} (delegate from {DELEGATE_MIN_TURNS})"
        ));
    }
    if let (Some(a), Some(b)) = (current_rung, pick_rung) {
        w.push(format!("ladder: now on rung {a}, the task fits rung {b}"));
    }
    w
}

/// Fills the headline, steps and copy text for the suggestion's lever and tool.
fn instructions(s: &mut Suggestion, tool: &ToolModels) {
    let pick = s.pick.label();
    let task = s.task_label;
    let tokens = s
        .context_tokens
        .map(|c| format!("{}K", c.div_ceil(1000)))
        .unwrap_or_else(|| "?".into());
    let caveat = if s.pick.best_available {
        " It's the closest you have in this tool."
    } else {
        ""
    };
    match s.lever {
        Lever::Stay => {
            s.headline = if s.pick.best_available {
                format!(
                    "{task} → {pick} is the closest you have in {}. Stay on it.",
                    s.harness_name
                )
            } else {
                format!("{task} → {pick} fits. Stay on it.")
            };
        }
        Lever::Effort => {
            let from = s
                .current
                .as_ref()
                .and_then(|c| c.effort.clone())
                .unwrap_or_else(|| "?".into());
            let to = s.pick.effort.clone().unwrap_or_default();
            let up = effort_index(&to) > effort_index(&from);
            s.headline = if up {
                format!(
                    "{task} → {} is right, at {to} effort; you're on {from}. Worth it for this kind of work.",
                    s.pick.name
                )
            } else {
                format!(
                    "{task} → {} is right, but {to} effort is enough; you're on {from}.",
                    s.pick.name
                )
            };
            effort_steps(s, &to);
        }
        Lever::SwitchInPlace => {
            s.headline = format!(
                "{task} → {pick}.{caveat} The chat is short ({tokens} tokens), so switching now re-reads little."
            );
            switch_steps(s, tool);
        }
        Lever::CompactThenSwitch => {
            s.headline = format!(
                "{task} → {pick}.{caveat} Switching here re-reads {tokens} tokens, so compact first: the summary keeps the why and the switch re-reads almost nothing."
            );
            compact_step(s);
            switch_steps(s, tool);
            if s.harness == Harness::Claude {
                if let Some(c) = &s.copy {
                    s.copy = Some(format!("/compact\n{c}"));
                }
            } else {
                s.copy = Some("/compact".into());
            }
        }
        Lever::FreshChat => {
            s.headline = format!(
                "{task} → {pick}.{caveat} Switching here re-reads {tokens} tokens. Starting fresh with a summary uses about 2.5K."
            );
            s.steps.push(
                "Run `samekit handoff` in the project folder (it copies a resume prompt)".into(),
            );
            s.steps.push(format!(
                "Open a new {} chat on {pick} and paste the prompt",
                s.harness_name
            ));
            s.copy = Some("samekit handoff".into());
        }
        Lever::Compact => {
            let effort_note = match (
                &s.pick.effort,
                s.current.as_ref().and_then(|c| c.effort.clone()),
            ) {
                (Some(to), Some(from)) if *to != from => {
                    format!(", at {to} effort (you're on {from})")
                }
                _ => String::new(),
            };
            s.headline = format!(
                "{task} → {} fits{effort_note}, but every response re-reads {tokens} tokens of history. Compact now: the answers that follow read far less.",
                s.pick.name
            );
            compact_step(s);
            if effort_note.is_empty() {
                s.copy = Some("/compact".into());
            } else if let Some(e) = s.pick.effort.clone() {
                effort_steps(s, &e);
                s.copy = Some(match s.copy.take() {
                    Some(c) => format!("/compact\n{c}"),
                    None => "/compact".into(),
                });
            }
        }
        Lever::Delegate => {
            let current = s
                .current
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "the current model".into());
            delegate_steps(s, tool, &current);
        }
    }
}

/// Every tool optimize covers has `/compact`; Antigravity's needs a recent version.
fn compact_step(s: &mut Suggestion) {
    s.steps.push(match s.harness {
        Harness::Antigravity | Harness::Gemini => {
            "Run /compact (Antigravity app 2.21.0 or CLI 1.2.15 and later)".into()
        }
        Harness::Cursor => {
            "Run /compact (add what to keep, e.g. /compact keep the auth details)".into()
        }
        _ => "Run /compact".into(),
    });
}

fn effort_steps(s: &mut Suggestion, effort: &str) {
    match s.harness {
        Harness::Claude => {
            s.steps.push(format!("Run /effort {effort}"));
            s.copy = Some(format!("/effort {effort}"));
        }
        Harness::Codex => s.steps.push(format!(
            "Run /model, keep {}, pick {effort} effort",
            s.pick.name
        )),
        Harness::Antigravity | Harness::Gemini => s.steps.push(format!(
            "Pick {} ({}) in the model selector",
            s.pick.name,
            title(effort)
        )),
        Harness::Cursor => s.steps.push(format!(
            "Pick {effort} effort in the model picker (Premium and above; Plus fixes it at medium)"
        )),
    }
}

fn switch_steps(s: &mut Suggestion, _tool: &ToolModels) {
    let effort = s.pick.effort.clone();
    match s.harness {
        Harness::Claude => {
            let alias = claude_alias(&s.pick.model);
            let mut cmd = format!("/model {alias}");
            s.steps.push(format!("Run {cmd}"));
            if let Some(e) = &effort {
                s.steps.push(format!("Run /effort {e}"));
                cmd = format!("{cmd}\n/effort {e}");
            }
            s.steps.push(
                "Note: /model also saves it as the default for new chats; to change only this chat, open /model and press s in the picker".into(),
            );
            s.copy = Some(cmd);
        }
        Harness::Codex => {
            s.steps.push(format!(
                "Run /model and pick {}{}",
                s.pick.model,
                effort
                    .as_ref()
                    .map(|e| format!(", then {e} effort"))
                    .unwrap_or_default()
            ));
        }
        Harness::Antigravity | Harness::Gemini => {
            let label = match &effort {
                Some(e) => format!("{} ({})", s.pick.name, title(e)),
                None => s.pick.name.clone(),
            };
            s.steps.push(format!(
                "Pick {label} in the model selector under the prompt box (CLI: /model); it applies from the next turn"
            ));
        }
        Harness::Cursor => {
            s.steps.push(format!(
                "Pick {} in the model picker{}",
                s.pick.model,
                effort
                    .as_ref()
                    .map(|e| format!(", effort {e} (Premium and above)"))
                    .unwrap_or_default()
            ));
        }
    }
}

fn delegate_steps(s: &mut Suggestion, tool: &ToolModels, current: &str) {
    let work = if s.task == TaskType::SearchRead {
        format!("Mostly searching and reading on {current}.")
    } else {
        format!(
            "Mostly {} on {current}, with a lot of searching in between.",
            s.task_label.to_lowercase()
        )
    };
    let light = tool
        .models
        .iter()
        .filter(|m| m.rung.is_some_and(|r| r.rung == 1))
        .max_by(|a, b| a.id.cmp(&b.id));
    let orchestrator = tool
        .models
        .iter()
        .find(|m| m.id.contains("orchestrator") && m.id.ends_with("neon"))
        .or_else(|| tool.models.iter().find(|m| m.id.contains("orchestrator")));
    if let (Harness::Antigravity, Some(o)) = (s.harness, orchestrator) {
        let name = o.name.clone().unwrap_or_else(|| o.id.clone());
        s.headline = format!(
            "{work} Pick {name}: a planner model decides and a faster one does the searches and edits."
        );
        s.steps.push(format!(
            "Pick {name} in the model selector under the prompt box"
        ));
        return;
    }
    let light_name = light
        .map(display_name)
        .unwrap_or_else(|| s.pick.name.clone());
    let sentence = format!(
        "Use a {light_name} subagent for file searches and reading; have it report findings with file paths."
    );
    s.headline = format!(
        "{work} Keep {current} in charge and send the searching to a {light_name} subagent: the chat stays small and nothing is re-read."
    );
    s.steps.push(format!("Paste into the chat: \"{sentence}\""));
    s.copy = Some(sentence);
}

/// Claude Code's `/model` alias for a model id.
fn claude_alias(id: &str) -> &str {
    for alias in ["haiku", "sonnet", "opus", "fable"] {
        if id.contains(alias) {
            return alias;
        }
    }
    id
}

fn title(e: &str) -> String {
    match e {
        "xhigh" => "XHigh".into(),
        _ => {
            let mut s = e.to_string();
            if let Some(c) = s.get_mut(0..1) {
                c.make_ascii_uppercase();
            }
            s
        }
    }
}

/// `samekit optimize "<what you're about to do>"`: the task type of a description and the
/// pick in each tool you have.
pub fn for_text(text: &str, tools: &[ToolModels]) -> Option<(TaskType, Vec<(&'static str, Pick)>)> {
    let mut d = SessionDigest::new(Harness::Claude, "text");
    d.user_messages.push(Msg {
        text: text.to_string(),
        at: None,
    });
    let class = classify(&d)?;
    let picks = tools
        .iter()
        .filter_map(|t| {
            let vendor = default_vendor(t.harness)?;
            pick_for(vendor, class.task, class.difficulty, &t.models).map(|p| (t.harness_name, p))
        })
        .collect();
    Some((class.task, picks))
}

/// The suggestion as text. `why` adds the signals.
pub fn render(s: &Suggestion, project: &str, why: bool) -> String {
    let mut out = String::new();
    let now = s
        .current
        .as_ref()
        .map(Pick::label)
        .unwrap_or_else(|| "model unknown".into());
    let tokens = s
        .context_tokens
        .map(|c| format!(", {}K tokens", c.div_ceil(1000)))
        .unwrap_or_default();
    let via = s
        .t3_thread
        .as_ref()
        .map(|t| format!(" (in T3 Code: \"{t}\")"))
        .unwrap_or_default();
    out.push_str(&format!(
        "{}{via} · {project} · {now}{tokens}\n",
        s.harness_name
    ));
    if !s.recent.is_empty() {
        let n: usize = s.recent.iter().map(|(_, n)| n).sum();
        let parts: Vec<String> = s
            .recent
            .iter()
            .map(|(t, n)| format!("{} ({n})", t.to_lowercase()))
            .collect();
        out.push_str(&format!(
            "Recent work ({n} responses): {}\n",
            parts.join(", ")
        ));
    }
    out.push_str(&s.headline);
    out.push('\n');
    for step in &s.steps {
        out.push_str(&format!("  - {step}\n"));
    }
    for t in &s.tips {
        out.push_str(&format!("Tip: {t}\n"));
    }
    for l in &s.learned {
        out.push_str(&format!("Learned: {l}\n"));
    }
    if why {
        out.push_str("Why:\n");
        for w in &s.why {
            out.push_str(&format!("  - {w}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimize::models::{rung, Source};

    fn model(id: &str, efforts: &[&str]) -> AvailableModel {
        AvailableModel {
            id: id.into(),
            name: None,
            rung: rung(id),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            sources: vec![Source::Account],
        }
    }

    fn claude_models() -> Vec<AvailableModel> {
        [
            "claude-haiku-5-5",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "claude-fable-5-2",
        ]
        .iter()
        .map(|id| model(id, &[]))
        .collect()
    }

    #[test]
    fn picks_by_task_and_difficulty() {
        let m = claude_models();
        let p = |t, d| pick_for(Vendor::Anthropic, t, d, &m).unwrap().label();
        assert_eq!(
            p(TaskType::SearchRead, Difficulty::Normal),
            "Haiku 5.5 (low)"
        );
        assert_eq!(
            p(TaskType::StandardBuild, Difficulty::Normal),
            "Sonnet 5.5 (medium)"
        );
        assert_eq!(p(TaskType::Debug, Difficulty::Normal), "Opus 5.5 (medium)");
        assert_eq!(p(TaskType::Debug, Difficulty::Hard), "Fable 5.2 (medium)");
        assert_eq!(
            p(TaskType::PlanDecide, Difficulty::Hard),
            "Fable 5.2 (high)"
        );
    }

    #[test]
    fn falls_back_to_models_you_have() {
        // Free Codex: Luna only, so every task gets Luna, marked when it's a step down.
        let luna = vec![model(
            "gpt-6-luna",
            &["low", "medium", "high", "xhigh", "max"],
        )];
        let debug = pick_for(Vendor::OpenAI, TaskType::Debug, Difficulty::Normal, &luna).unwrap();
        assert_eq!(debug.model, "gpt-6-luna");
        assert!(debug.best_available);
        let search = pick_for(
            Vendor::OpenAI,
            TaskType::SearchRead,
            Difficulty::Normal,
            &luna,
        )
        .unwrap();
        assert!(!search.best_available);
        assert_eq!(search.effort.as_deref(), Some("low"));

        // Antigravity's Claude models: no Haiku, so a search goes up to Sonnet, not down.
        let agy = vec![
            model("claude-sonnet-5-5", &["low", "medium", "high"]),
            model("claude-opus-5-5", &["low", "medium", "high"]),
        ];
        let p = pick_for(
            Vendor::Anthropic,
            TaskType::SearchRead,
            Difficulty::Normal,
            &agy,
        )
        .unwrap();
        assert_eq!(p.model, "claude-sonnet-5-5");
        assert!(!p.best_available);

        // The nearest effort the model offers.
        assert_eq!(
            fit_effort("xhigh", &["low".into(), "medium".into(), "high".into()]).as_deref(),
            Some("high")
        );
        assert_eq!(fit_effort("low", &[]).as_deref(), Some("low"));
    }

    #[test]
    fn names_models() {
        assert_eq!(model_name("claude-sonnet-5-5"), "Sonnet 5.5");
        assert_eq!(model_name("gpt-6.2-sol"), "GPT-6.2 Sol");
        assert_eq!(model_name("gemini-4-hydrogen"), "Gemini 4 Hydrogen");
        assert_eq!(model_name("grok-4.7"), "grok-4.7");
        let mut m = model("gpt-6-luna", &[]);
        m.name = Some("GPT-6-Luna".into());
        assert_eq!(display_name(&m), "GPT-6 Luna");
        m.name = Some("Claude Opus 5.5".into());
        assert_eq!(display_name(&m), "Opus 5.5");
    }

    #[test]
    fn classifies_a_description() {
        let tools = vec![ToolModels {
            harness: Harness::Claude,
            harness_name: "Claude Code",
            models: claude_models(),
            default_model: None,
            notes: Vec::new(),
        }];
        let (task, picks) = for_text(
            "implement retries and add unit tests for the upload client",
            &tools,
        )
        .unwrap();
        assert_eq!(task, TaskType::StandardBuild);
        assert_eq!(picks[0].1.label(), "Sonnet 5.5 (medium)");
    }
}
