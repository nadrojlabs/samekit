//! `samekit usage`: where your subscriptions' tokens went, by task type, tool and model.
//! Reads the session logs already on disk; no model calls, nothing leaves the machine.

use super::classify::{label_turns, TaskType};
use crate::handoff::adapters;
use crate::handoff::digest::{SessionDigest, TurnRecord};
use crate::handoff::t3::T3Index;
use crate::model::Harness;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What to report on.
#[derive(Debug, Clone)]
pub struct UsageOptions {
    pub home: PathBuf,
    /// Harnesses to read (`samekit harness handoff`). Empty means all of them.
    pub harnesses: Vec<Harness>,
    pub days: u64,
    /// Only sessions launched in this folder or below it.
    pub project: Option<PathBuf>,
    /// Only this harness.
    pub tool: Option<Harness>,
}

/// Token counts, split the way the logs record them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input + self.cache_write + self.cache_read + self.output
    }

    fn add(&mut self, t: &TurnRecord) {
        self.input += t.input;
        self.cache_write += t.cache_write;
        self.cache_read += t.cache_read;
        self.output += t.output;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskRow {
    /// `None` for responses with too little signal to classify.
    pub task: Option<TaskType>,
    pub label: &'static str,
    pub responses: usize,
    pub tokens: Tokens,
    /// The model that did most of this work, by tokens, and its share of the row.
    pub top_model: Option<String>,
    pub top_model_percent: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelRow {
    pub harness: Harness,
    pub harness_name: &'static str,
    pub model: String,
    pub effort: Option<String>,
    pub subagent: bool,
    pub responses: usize,
    pub tokens: Tokens,
}

/// A harness whose logs name the model but record no token counts (Grok Build today).
#[derive(Debug, Clone, Serialize)]
pub struct NoTokens {
    pub harness: Harness,
    pub harness_name: &'static str,
    pub sessions: usize,
    pub responses: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageReport {
    pub days: u64,
    /// Unix seconds; responses before this are left out.
    pub since: u64,
    pub sessions: usize,
    /// Sessions that couldn't be read.
    pub unreadable: usize,
    pub responses: usize,
    pub tokens: Tokens,
    /// Largest first; the unclassified row last.
    pub by_task: Vec<TaskRow>,
    /// Largest first.
    pub by_model: Vec<ModelRow>,
    pub no_tokens: Vec<NoTokens>,
    /// Tools turned off in `samekit harness handoff`, so not read (names for display).
    pub not_read: Vec<&'static str>,
    /// The part of the total that ran through T3 Code, when any did.
    pub t3: Option<T3Usage>,
}

/// Sessions T3 Code ran, already counted under their own tools above.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct T3Usage {
    pub threads: usize,
    pub sessions: usize,
    pub responses: usize,
    pub tokens: Tokens,
}

/// Totals the sessions in `digests` that `index` places in a T3 Code thread.
/// Only responses during one of T3's runs count: a thread T3 imported from a tool's own
/// session doesn't make that session's earlier work T3's.
pub fn t3_usage(digests: &[SessionDigest], index: &T3Index, since: u64) -> Option<T3Usage> {
    let mut u = T3Usage::default();
    let mut threads: Vec<&str> = Vec::new();
    for d in digests {
        let Some(thread) = index.get(d.harness, &d.session_id) else {
            continue;
        };
        let mut counted = false;
        for t in d
            .turns
            .iter()
            .filter(|t| t.at.is_some_and(|a| a >= since && thread.ran_at(a)))
        {
            u.responses += 1;
            u.tokens.add(t);
            counted = true;
        }
        if counted {
            u.sessions += 1;
            threads.push(&thread.id);
        }
    }
    threads.sort();
    threads.dedup();
    u.threads = threads.len();
    (u.responses > 0).then_some(u)
}

/// Reads every session touched in the last `opts.days` days and totals its responses.
pub fn collect(opts: &UsageOptions) -> UsageReport {
    let now = SystemTime::now();
    let since_time = now
        .checked_sub(Duration::from_secs(opts.days.saturating_mul(86_400)))
        .unwrap_or(UNIX_EPOCH);
    let since = since_time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let enabled: Vec<Harness> = match opts.tool {
        Some(t) => vec![t],
        None => opts.harnesses.clone(),
    };
    let mut digests = Vec::new();
    let mut unreadable = 0usize;
    for adapter in adapters::registry(&enabled) {
        let Ok(sessions) = adapter.discover(&opts.home, since_time) else {
            continue;
        };
        for s in sessions {
            match adapter.digest(&s) {
                Ok(d) => {
                    let folder = d.launch_dir.clone().or(s.hint_dir.clone());
                    if in_project(folder.as_deref(), opts.project.as_deref()) {
                        digests.push(d);
                    }
                }
                Err(_) => unreadable += 1,
            }
        }
    }
    let mut report = summarize(&digests, since);
    report.t3 = t3_usage(&digests, &T3Index::load(&opts.home), since);
    report.days = opts.days;
    report.unreadable = unreadable;
    if opts.tool.is_none() && !opts.harnesses.is_empty() {
        report.not_read = adapters::registry(&[])
            .iter()
            .map(|a| a.harness())
            .filter(|h| !opts.harnesses.contains(h))
            .map(Harness::display_name)
            .collect();
    }
    report
}

pub fn in_project(folder: Option<&Path>, project: Option<&Path>) -> bool {
    let (Some(project), Some(folder)) = (project, folder) else {
        return project.is_none();
    };
    // Logs keep the path as the tool saw it; symlinks (macOS `/var` -> `/private/var`, a
    // linked code folder) mean the same folder can be spelled two ways.
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    folder.starts_with(project) || real(folder).starts_with(real(project))
}

/// Totals responses at or after `since` (responses without a time are kept). Pure, for tests.
pub fn summarize(digests: &[SessionDigest], since: u64) -> UsageReport {
    let mut by_task: HashMap<Option<TaskType>, (usize, Tokens, HashMap<String, u64>)> =
        HashMap::new();
    type ModelKey = (Harness, String, Option<String>, bool);
    let mut by_model: HashMap<ModelKey, (usize, Tokens)> = HashMap::new();
    // Per tool: sessions, responses, tokens. A tool with responses but no tokens at all
    // records none in its logs (Grok Build today).
    let mut per_tool: HashMap<Harness, (usize, usize, u64)> = HashMap::new();
    let (mut sessions, mut responses, mut tokens) = (0usize, 0usize, Tokens::default());

    for d in digests {
        let labels = label_turns(d);
        let mut counted = false;
        let mut session_tokens = 0u64;
        let mut session_responses = 0usize;

        for (turn, task) in d.turns.iter().zip(labels) {
            if turn.at.is_some_and(|at| at < since) {
                continue;
            }
            counted = true;
            session_responses += 1;
            session_tokens += turn.context() + turn.output;
            responses += 1;
            tokens.add(turn);
            let model = turn
                .model
                .clone()
                .unwrap_or_else(|| "model not recorded".into());
            let row = by_task.entry(task).or_default();
            row.0 += 1;
            row.1.add(turn);
            *row.2.entry(model.clone()).or_default() += turn.context() + turn.output;
            let m = by_model
                .entry((d.harness, model, turn.effort.clone(), turn.subagent))
                .or_default();
            m.0 += 1;
            m.1.add(turn);
        }
        if counted {
            sessions += 1;
            let e = per_tool.entry(d.harness).or_default();
            e.0 += 1;
            e.1 += session_responses;
            e.2 += session_tokens;
        }
    }

    let mut task_rows: Vec<TaskRow> = by_task
        .into_iter()
        .map(|(task, (n, t, models))| {
            let row_total = t.total().max(1);
            let top = models
                .into_iter()
                .filter(|(_, tok)| *tok > 0)
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)));
            TaskRow {
                task,
                label: task.map_or("Unclassified", TaskType::label),
                responses: n,
                tokens: t,
                top_model_percent: top.as_ref().map_or(0, |(_, tok)| tok * 100 / row_total),
                top_model: top.map(|(m, _)| m),
            }
        })
        .collect();
    task_rows.sort_by(|a, b| {
        a.task
            .is_none()
            .cmp(&b.task.is_none())
            .then(b.tokens.total().cmp(&a.tokens.total()))
            .then(b.responses.cmp(&a.responses))
            .then(a.label.cmp(b.label))
    });

    let mut model_rows: Vec<ModelRow> = by_model
        .into_iter()
        .filter(|(_, (_, t))| t.total() > 0)
        .map(|((harness, model, effort, subagent), (n, t))| ModelRow {
            harness,
            harness_name: harness.display_name(),
            model,
            effort,
            subagent,
            responses: n,
            tokens: t,
        })
        .collect();
    model_rows.sort_by(|a, b| {
        b.tokens
            .total()
            .cmp(&a.tokens.total())
            .then(a.model.cmp(&b.model))
    });

    let mut no_tokens: Vec<NoTokens> = per_tool
        .into_iter()
        .filter(|(_, (_, _, tok))| *tok == 0)
        .map(|(harness, (sessions, responses, _))| NoTokens {
            harness,
            harness_name: harness.display_name(),
            sessions,
            responses,
        })
        .collect();
    no_tokens.sort_by_key(|n| n.harness_name);

    UsageReport {
        days: 0,
        since,
        sessions,
        unreadable: 0,
        responses,
        tokens,
        by_task: task_rows,
        by_model: model_rows,
        no_tokens,
        not_read: Vec::new(),
        t3: None,
    }
}

/// The report as plain text. `detail` splits tokens into input, cache writes, cache reads and
/// output.
pub fn render(r: &UsageReport, detail: bool) -> String {
    let mut out = String::new();
    let mut line = |s: String| {
        out.push_str(s.trim_end());
        out.push('\n');
    };
    let days = match r.days {
        1 => "Last day".to_string(),
        n => format!("Last {n} days"),
    };
    if r.responses == 0 {
        line(format!("{days}: no sessions with recorded responses."));
        for n in &r.no_tokens {
            line(no_tokens_line(n));
        }
        if let Some(note) = not_read_line(r) {
            line(note);
        }
        return out;
    }
    line(format!(
        "{days} · {} session{} · {} responses · {} tokens",
        r.sessions,
        if r.sessions == 1 { "" } else { "s" },
        thousands(r.responses as u64),
        short(r.tokens.total())
    ));
    line(String::new());

    // Row names: task types, and "tool  model (effort)".
    let model_names: Vec<String> = r
        .by_model
        .iter()
        .map(|row| {
            let tool = if row.subagent {
                format!("{} subagents", row.harness_name)
            } else {
                row.harness_name.to_string()
            };
            let model = match &row.effort {
                Some(e) => format!("{} ({e})", row.model),
                None => row.model.clone(),
            };
            format!("{tool:<24}{model}")
        })
        .collect();
    let width = model_names
        .iter()
        .map(|n| n.chars().count())
        .chain(r.by_task.iter().map(|t| t.label.len()))
        .max()
        .unwrap_or(0)
        .max(22);

    let total = r.tokens.total().max(1);
    let head = |title: &str| {
        let mut h = format!(
            "{title:<w$} {:>9} {:>9} {:>6}",
            "Responses",
            "Tokens",
            "Share",
            w = width + 2
        );
        if detail {
            h.push_str(&format!(
                " {:>9} {:>11} {:>10} {:>9}",
                "Input", "Cache write", "Cache read", "Output"
            ));
        }
        h
    };
    let row = |name: &str, responses: usize, t: &Tokens| {
        let mut s = format!(
            "  {name:<width$} {:>9} {:>9} {:>5}%",
            thousands(responses as u64),
            short(t.total()),
            t.total() * 100 / total
        );
        if detail {
            s.push_str(&format!(
                " {:>9} {:>11} {:>10} {:>9}",
                short(t.input),
                short(t.cache_write),
                short(t.cache_read),
                short(t.output)
            ));
        }
        s
    };

    line(head("By task type"));
    for t in &r.by_task {
        let mut s = row(t.label, t.responses, &t.tokens);
        if let Some(m) = &t.top_model {
            s.push_str(&format!("   mostly {m} ({}%)", t.top_model_percent));
        }
        line(s);
    }
    line(String::new());

    line(head("By tool and model"));
    for (m, name) in r.by_model.iter().zip(&model_names) {
        line(row(name, m.responses, &m.tokens));
    }
    if let Some(t) = &r.t3 {
        line(format!(
            "Through T3 Code: {} of these ({} in {} thread{}, {} responses), counted under their own tools above.",
            short(t.tokens.total()),
            plural(t.sessions, "session"),
            t.threads,
            if t.threads == 1 { "" } else { "s" },
            thousands(t.responses as u64)
        ));
    }

    if !r.no_tokens.is_empty() || r.unreadable > 0 || !r.not_read.is_empty() {
        line(String::new());
    }
    for n in &r.no_tokens {
        line(no_tokens_line(n));
    }
    if r.unreadable > 0 {
        line(format!("{} session(s) couldn't be read.", r.unreadable));
    }
    if let Some(note) = not_read_line(r) {
        line(note);
    }
    line(String::new());
    line(
        "Tokens include cache reads, which are most of the volume in long chats. \
         Unclassified: too little signal to name the task."
            .to_string(),
    );
    out
}

fn not_read_line(r: &UsageReport) -> Option<String> {
    (!r.not_read.is_empty()).then(|| {
        format!(
            "Not read (turned off in `samekit harness handoff`): {}. Add --tool <name> to include one.",
            r.not_read.join(", ")
        )
    })
}

fn no_tokens_line(n: &NoTokens) -> String {
    format!(
        "{}: {} session{}, {} responses; its logs record no token counts.",
        n.harness_name,
        n.sessions,
        if n.sessions == 1 { "" } else { "s" },
        thousands(n.responses as u64)
    )
}

/// `1.2B`, `410.2M`, `8.5K`, `950`.
pub fn short(n: u64) -> String {
    match n {
        0..=9_999 => n.to_string(),
        10_000..=999_999 => format!("{:.1}K", n as f64 / 1e3),
        1_000_000..=999_999_999 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.1}B", n as f64 / 1e9),
    }
}

/// `3,812`.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formats() {
        assert_eq!(short(950), "950");
        assert_eq!(short(12_345), "12.3K");
        assert_eq!(short(410_200_000), "410.2M");
        assert_eq!(short(1_234_000_000), "1.2B");
        assert_eq!(thousands(3812), "3,812");
        assert_eq!(thousands(1_000_000), "1,000,000");
        assert_eq!(thousands(12), "12");
    }

    #[test]
    fn project_filter() {
        let p = Path::new("/w/app");
        assert!(in_project(Some(Path::new("/w/app/sub")), Some(p)));
        assert!(!in_project(Some(Path::new("/w/other")), Some(p)));
        assert!(!in_project(None, Some(p)));
        assert!(in_project(None, None));
    }
}
