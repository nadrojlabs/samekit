//! Learning from the user (milestone 9): suggestions bend to what you keep choosing, and
//! steer away from models whose warning signs stand out for a task type.
//!
//! Two signals, both from logs already on disk:
//!
//! - **Choices.** Each model suggestion samekit shows is remembered with the session and the
//!   number of responses so far. Later runs read on in that session: a switch to the
//!   suggested model is *accepted*, a switch to another model is *chose that one*, and
//!   [`RESOLVE_AFTER`] responses with no switch is *ignored*. A model you keep choosing over
//!   the suggestion becomes the suggestion once it scores [`LEARN_AFTER`]; ignoring counts
//!   half as much as choosing.
//! - **Results.** Per tool, model and task type: responses with a failed command, edits
//!   redone to the same file, a switch up to a stronger model right after, and corrections
//!   from you right after ("no", "that's wrong", "revert", "undo"). Counts only; message
//!   text is read in memory and never stored. A model whose rate clearly stands above your
//!   other models' for a task type isn't suggested for it.
//!
//! Everything stays in `~/.samekit/optimize-history.json`, which never syncs.

use super::classify::{label_turns, TaskType};
use super::models::{base_id, rung};
use super::suggest::{model_name, Lever, Suggestion};
use crate::handoff::adapters;
use crate::handoff::digest::SessionDigest;
use crate::model::Harness;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Score at which a model you keep choosing replaces the suggestion (`optimize_learn_after`).
pub const LEARN_AFTER: f32 = 3.0;
/// Ignoring a suggestion counts this much toward the model you stayed on.
pub const IGNORE_WEIGHT: f32 = 0.5;
/// Responses after a suggestion with no switch before it counts as ignored.
pub const RESOLVE_AFTER: usize = 3;
/// Responses of a model on a task type before its warning signs count.
pub const MIN_RESPONSES: u32 = 20;
/// A model is flagged when its warning-sign rate is at least this...
pub const FLAG_MIN_RATE: f32 = 0.15;
/// ...and at least this many times your other models' rate on the same task type.
pub const FLAG_RATIO: f32 = 2.0;
/// How long warning signs are kept before they're counted again.
pub const SIGNS_MAX_AGE_SECS: u64 = 6 * 60 * 60;
/// How far back warning signs look.
pub const SIGNS_DAYS: u64 = 30;
/// Suggestions with no outcome after this long are dropped.
const PENDING_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;
/// Most remembered suggestions; the oldest go first.
const MAX_SHOWN: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "model", rename_all = "snake_case")]
pub enum Outcome {
    Accepted,
    Chose(String),
    Ignored,
}

/// A model suggestion samekit showed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub harness: Harness,
    pub session_id: String,
    pub task: TaskType,
    /// The model in use when it was shown.
    pub from: Option<String>,
    pub suggested: String,
    /// Unix seconds.
    pub at: u64,
    /// Main-chat responses in the session when it was shown.
    pub responses: usize,
    pub outcome: Option<Outcome>,
}

/// Warning signs for one model on one task type in one tool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signs {
    pub harness: Option<Harness>,
    pub model: String,
    pub task: Option<TaskType>,
    pub responses: u32,
    pub failed: u32,
    pub redone: u32,
    pub escalated: u32,
    pub corrected: u32,
}

impl Signs {
    pub fn events(&self) -> u32 {
        self.failed + self.redone + self.escalated + self.corrected
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub shown: Vec<Shown>,
    #[serde(default)]
    pub signs: Vec<Signs>,
    /// When `signs` was counted, Unix seconds.
    #[serde(default)]
    pub signs_at: u64,
}

pub fn path(home: &Path) -> PathBuf {
    home.join(".samekit").join("optimize-history.json")
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl History {
    pub fn load(home: &Path) -> Self {
        std::fs::read_to_string(path(home))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Writes the file (through a temporary file, so a reader never sees half of it).
    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        let p = path(home);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_string_pretty(self)? + "\n")?;
        std::fs::rename(tmp, p)
    }

    /// Remembers a model suggestion so its outcome can be read later. Only suggestions to
    /// switch models count; one entry per session, task and suggested model. Returns true
    /// when something was added.
    pub fn record(&mut self, s: &Suggestion, responses: usize, at: u64) -> bool {
        if !matches!(
            s.lever,
            Lever::SwitchInPlace | Lever::CompactThenSwitch | Lever::FreshChat
        ) {
            return false;
        }
        let seen = self.shown.iter().any(|x| {
            x.harness == s.harness
                && x.session_id == s.session_id
                && x.task == s.task
                && x.suggested == s.pick.model
                && x.outcome.is_none()
        });
        if seen {
            return false;
        }
        self.shown.push(Shown {
            harness: s.harness,
            session_id: s.session_id.clone(),
            task: s.task,
            from: s.current.as_ref().map(|c| c.model.clone()),
            suggested: s.pick.model.clone(),
            at,
            responses,
            outcome: None,
        });
        if self.shown.len() > MAX_SHOWN {
            let extra = self.shown.len() - MAX_SHOWN;
            self.shown.drain(..extra);
        }
        true
    }

    /// Reads what happened after this session's open suggestions. Returns true when any
    /// outcome changed.
    pub fn resolve(&mut self, d: &SessionDigest, at: u64) -> bool {
        let models: Vec<Option<String>> = d
            .turns
            .iter()
            .filter(|t| !t.subagent)
            .map(|t| t.model.as_deref().map(|m| base_id(m).0))
            .collect();
        let mut changed = false;
        for s in self.shown.iter_mut().filter(|s| {
            s.outcome.is_none() && s.harness == d.harness && s.session_id == d.session_id
        }) {
            let after = models.get(s.responses..).unwrap_or(&[]);
            let from = s.from.as_deref().map(|m| base_id(m).0);
            let switched = after
                .iter()
                .flatten()
                .find(|m| Some(m.as_str()) != from.as_deref());
            s.outcome = match switched {
                Some(m) if *m == s.suggested => Some(Outcome::Accepted),
                Some(m) => Some(Outcome::Chose(m.clone())),
                None if after.len() >= RESOLVE_AFTER => Some(Outcome::Ignored),
                None => None,
            };
            changed |= s.outcome.is_some();
        }
        let before = self.shown.len();
        self.shown
            .retain(|s| s.outcome.is_some() || at.saturating_sub(s.at) < PENDING_MAX_AGE_SECS);
        changed || self.shown.len() != before
    }

    /// A model you keep choosing over `suggested` for `task` in `harness`, with how often.
    pub fn preference(
        &self,
        harness: Harness,
        task: TaskType,
        suggested: &str,
    ) -> Option<Preference> {
        let mut score: HashMap<&str, f32> = HashMap::new();
        let mut times: HashMap<&str, usize> = HashMap::new();
        for s in self
            .shown
            .iter()
            .filter(|s| s.harness == harness && s.task == task)
        {
            let (model, weight) = match &s.outcome {
                Some(Outcome::Accepted) => (s.suggested.as_str(), 1.0),
                Some(Outcome::Chose(m)) => (m.as_str(), 1.0),
                Some(Outcome::Ignored) => match &s.from {
                    Some(m) => (m.as_str(), IGNORE_WEIGHT),
                    None => continue,
                },
                None => continue,
            };
            *score.entry(model).or_default() += weight;
            *times.entry(model).or_default() += 1;
        }
        let against = score.get(suggested).copied().unwrap_or(0.0);
        score
            .iter()
            .filter(|(m, s)| **m != suggested && **s >= LEARN_AFTER && **s > against)
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(m, s)| Preference {
                model: m.to_string(),
                score: *s,
                times: times[m],
            })
    }

    /// Models whose warning signs for `task` in `harness` stand out, with the reason.
    pub fn flagged(&self, harness: Harness, task: TaskType) -> Vec<Flag> {
        flagged(&self.signs, harness, task)
    }

    pub fn signs_stale(&self, at: u64) -> bool {
        at.saturating_sub(self.signs_at) >= SIGNS_MAX_AGE_SECS
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Preference {
    pub model: String,
    pub score: f32,
    /// Times it was chosen (or stayed on, for ignored suggestions).
    pub times: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Flag {
    pub model: String,
    pub reason: String,
}

fn rate(events: u32, responses: u32) -> f32 {
    if responses == 0 {
        0.0
    } else {
        events as f32 / responses as f32
    }
}

pub fn flagged(signs: &[Signs], harness: Harness, task: TaskType) -> Vec<Flag> {
    let rows: Vec<&Signs> = signs
        .iter()
        .filter(|s| {
            s.harness == Some(harness) && s.task == Some(task) && s.responses >= MIN_RESPONSES
        })
        .collect();
    rows.iter()
        .filter_map(|s| {
            let others: Vec<&&Signs> = rows.iter().filter(|o| o.model != s.model).collect();
            if others.is_empty() {
                return None;
            }
            let other_rate = rate(
                others.iter().map(|o| o.events()).sum(),
                others.iter().map(|o| o.responses).sum(),
            );
            let r = rate(s.events(), s.responses);
            if r < FLAG_MIN_RATE || r < FLAG_RATIO * other_rate {
                return None;
            }
            let mut parts = Vec::new();
            for (n, what) in [
                (s.failed, "failed commands"),
                (s.redone, "redone edits"),
                (s.escalated, "switched up right after"),
                (s.corrected, "your corrections"),
            ] {
                if n > 0 {
                    parts.push(format!("{what} {n}"));
                }
            }
            Some(Flag {
                model: s.model.clone(),
                reason: format!(
                    "{} showed warning signs on {:.0}% of {} {} responses ({}), against {:.0}% for your other models. Signals, not a quality score.",
                    model_name(&s.model),
                    r * 100.0,
                    s.responses,
                    task.label().to_lowercase(),
                    parts.join(", "),
                    other_rate * 100.0
                ),
            })
        })
        .collect()
}

fn correction() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(no\b|nope\b|wrong\b|that'?s (wrong|not right|incorrect)|this is wrong|revert\b|undo\b|stop\b|that broke|you broke)",
        )
        .unwrap()
    })
}

/// True when a message reads as a correction of the response before it.
pub fn is_correction(text: &str) -> bool {
    correction().is_match(text)
}

/// Warning signs in one session, added to `into` by (tool, model, task type).
pub fn count_signs(d: &SessionDigest, since: u64, into: &mut BTreeMap<SignKey, Signs>) {
    let labels = label_turns(d);
    let main: Vec<(usize, Option<TaskType>)> = d
        .turns
        .iter()
        .enumerate()
        .zip(labels)
        .filter(|((_, t), _)| !t.subagent)
        .map(|((i, _), l)| (i, l))
        .collect();
    for (k, &(i, task)) in main.iter().enumerate() {
        let t = &d.turns[i];
        let (Some(task), Some(model)) = (task, t.model.as_deref()) else {
            continue;
        };
        if t.at.is_some_and(|at| at < since) {
            continue;
        }
        let model = base_id(model).0;
        let prev_at = k
            .checked_sub(1)
            .and_then(|p| d.turns[main[p].0].at)
            .unwrap_or(0);
        let next = main.get(k + 1).map(|&(j, l)| (&d.turns[j], l));
        let entry = into
            .entry((d.harness, model.clone(), task))
            .or_insert_with(|| Signs {
                harness: Some(d.harness),
                model: model.clone(),
                task: Some(task),
                ..Signs::default()
            });
        entry.responses += 1;
        if t.failed_commands > 0 {
            entry.failed += 1;
        }
        // An edit in this response to a file an earlier response of the same task already
        // edited, within the last few responses.
        if let Some(at) = t.at {
            let earlier_start = k
                .checked_sub(4)
                .and_then(|p| d.turns[main[p].0].at)
                .unwrap_or(0);
            let mine: Vec<&Path> = d
                .edits
                .iter()
                .filter(|e| e.at.is_some_and(|a| a > prev_at && a <= at))
                .map(|e| e.path.as_path())
                .collect();
            let redone = d.edits.iter().any(|e| {
                e.at.is_some_and(|a| a > earlier_start && a <= prev_at)
                    && mine.contains(&e.path.as_path())
            });
            if redone {
                entry.redone += 1;
            }
        }
        if let Some((n, Some(next_task))) = next {
            let up = match (rung(&model), n.model.as_deref().and_then(rung)) {
                (Some(a), Some(b)) => a.vendor == b.vendor && b.rung > a.rung,
                _ => false,
            };
            if up && next_task == task {
                entry.escalated += 1;
            }
        }
        if let Some(at) = t.at {
            let until = next.and_then(|(n, _)| n.at).unwrap_or(u64::MAX);
            let corrected = d
                .user_messages
                .iter()
                .find(|m| m.at.is_some_and(|a| a > at && a <= until))
                .is_some_and(|m| is_correction(&m.text));
            if corrected {
                entry.corrected += 1;
            }
        }
    }
}

pub type SignKey = (Harness, String, TaskType);

/// Counts warning signs over the last [`SIGNS_DAYS`] days of sessions in `harnesses`.
pub fn gather_signs(home: &Path, harnesses: &[Harness]) -> Vec<Signs> {
    let since_time = SystemTime::now()
        .checked_sub(Duration::from_secs(SIGNS_DAYS * 86_400))
        .unwrap_or(UNIX_EPOCH);
    let since = since_time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut all = BTreeMap::new();
    for adapter in adapters::registry(harnesses) {
        let Ok(sessions) = adapter.discover(home, since_time) else {
            continue;
        };
        for s in sessions {
            if let Ok(d) = adapter.digest(&s) {
                count_signs(&d, since, &mut all);
            }
        }
    }
    all.into_values().collect()
}

/// Loads the history and counts warning signs again when they're older than
/// [`SIGNS_MAX_AGE_SECS`]. Saves when they were counted.
pub fn load_fresh(home: &Path, harnesses: &[Harness]) -> History {
    let mut h = History::load(home);
    let at = now();
    if h.signs_stale(at) {
        h.signs = gather_signs(home, harnesses);
        h.signs_at = at;
        let _ = h.save(home);
    }
    h
}

/// Reads outcomes for `d`'s open suggestions, remembers `s` if it suggests a switch, and
/// saves when anything changed.
pub fn note(home: &Path, h: &mut History, d: &SessionDigest, s: Option<&Suggestion>) {
    let at = now();
    let mut changed = h.resolve(d, at);
    if let Some(s) = s {
        let responses = d.turns.iter().filter(|t| !t.subagent).count();
        changed |= h.record(s, responses, at);
    }
    if changed {
        let _ = h.save(home);
    }
}

/// What samekit has learned, for `samekit optimize learned`.
pub fn render(h: &History) -> String {
    let mut out = String::new();
    let resolved: Vec<&Shown> = h.shown.iter().filter(|s| s.outcome.is_some()).collect();
    let open = h.shown.len() - resolved.len();
    out.push_str(&format!(
        "Suggestions followed up: {} ({} accepted, {} chose another model, {} ignored); {} still open.\n",
        resolved.len(),
        resolved.iter().filter(|s| s.outcome == Some(Outcome::Accepted)).count(),
        resolved
            .iter()
            .filter(|s| matches!(s.outcome, Some(Outcome::Chose(_))))
            .count(),
        resolved.iter().filter(|s| s.outcome == Some(Outcome::Ignored)).count(),
        open
    ));
    let mut prefs = Vec::new();
    let mut pairs: Vec<(Harness, TaskType, &str)> = h
        .shown
        .iter()
        .map(|s| (s.harness, s.task, s.suggested.as_str()))
        .collect();
    pairs.sort();
    pairs.dedup();
    for (harness, task, suggested) in pairs {
        if let Some(p) = h.preference(harness, task, suggested) {
            prefs.push(format!(
                "  - {} · {}: {} instead of {} (chosen {} time{})",
                harness.display_name(),
                task.label().to_lowercase(),
                model_name(&p.model),
                model_name(suggested),
                p.times,
                if p.times == 1 { "" } else { "s" }
            ));
        }
    }
    if prefs.is_empty() {
        out.push_str(&format!(
            "Learned choices: none yet. A model you pick over a suggestion takes its place after {LEARN_AFTER:.0} choices.\n"
        ));
    } else {
        out.push_str("Learned choices:\n");
        for p in prefs {
            out.push_str(&p);
            out.push('\n');
        }
    }
    let mut flags = Vec::new();
    let mut keys: Vec<(Harness, TaskType)> = h
        .signs
        .iter()
        .filter_map(|s| Some((s.harness?, s.task?)))
        .collect();
    keys.sort();
    keys.dedup();
    for (harness, task) in keys {
        for f in h.flagged(harness, task) {
            flags.push(format!("  - {}: {}", harness.display_name(), f.reason));
        }
    }
    let counted: u32 = h.signs.iter().map(|s| s.responses).sum();
    if flags.is_empty() {
        out.push_str(&format!(
            "Warning signs: nothing stands out across {counted} responses in the last {SIGNS_DAYS} days.\n"
        ));
    } else {
        out.push_str("Not suggested, from warning signs:\n");
        for f in flags {
            out.push_str(&f);
            out.push('\n');
        }
    }
    out.push_str("Kept on this machine only, in ~/.samekit/optimize-history.json.\n");
    out
}
