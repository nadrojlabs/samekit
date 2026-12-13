//! Renders a handoff as markdown, within a token budget.

use super::digest::SessionDigest;
use super::gitstate::GitState;
use super::project::{ProjectInference, Scratch};
use super::redact::{is_sensitive_file, Redactor};
use crate::model::Harness;
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// About 2.5k tokens at ~4 characters per token.
pub const MAX_CHARS: usize = 10_000;
/// Long messages kept besides the original ask and the last message.
const RECENT_REQUESTS: usize = 5;
/// User messages up to this many characters are all kept: corrections and rules set mid-chat
/// ("don't touch the tests") are usually short.
const SHORT_MESSAGE: usize = 300;
const MAX_COMMANDS: usize = 8;
/// Commands never trimmed, however tight the budget.
const KEEP_LAST_COMMANDS: usize = 3;
const MAX_FILES_IN_PROJECT: usize = 15;
const MAX_FILES_ELSEWHERE: usize = 8;
const MAX_STATUS_LINES: usize = 15;

/// Rough token count used for the budget and the summary line.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

pub struct RenderInput<'a> {
    pub digest: Option<&'a SessionDigest>,
    /// Why there is no session, when `digest` is `None`.
    pub fallback_reason: Option<&'a str>,
    pub project: &'a ProjectInference,
    pub git: &'a GitState,
    pub home: &'a Path,
    pub scratch: &'a Scratch,
    /// An existing hand-written `HANDOFF.md` in the project, if any.
    pub existing_handoff: Option<&'a Path>,
    /// Where the project lived when the session ran, if it has moved since. The session's
    /// edits are already mapped to the current folder.
    pub moved_from: Option<&'a Path>,
    /// The session's own log, so the next agent can search the full history.
    pub transcript: Option<&'a Path>,
    /// The earlier session this one started from a handoff of, if any.
    pub continues: Option<&'a Continues>,
    pub generated_at: SystemTime,
}

/// The session a chat continues: it started from a handoff of that session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Continues {
    pub harness: Harness,
    pub session_id: String,
    /// When the earlier handoff was made, in Unix seconds.
    pub handed_off_at: u64,
    pub transcript: Option<PathBuf>,
    /// The earlier session's original ask, when its log can still be read.
    pub original_ask: Option<String>,
}

/// A markdown section. Body lines can be dropped, oldest or least important first, to fit the budget.
struct Section {
    heading: String,
    body: Vec<String>,
    /// Lower trims first; `None` is never trimmed.
    trim_rank: Option<u8>,
    /// Drop from the front (oldest first) instead of the back (least important last).
    trim_front: bool,
    /// Lines at the start and end of the body that are never trimmed.
    keep_head: usize,
    keep_tail: usize,
    /// Per body line: true for lines to drop before any other trimmable line. Empty means none.
    expendable: Vec<bool>,
    /// The rank while expendable lines remain, when it differs from `trim_rank`.
    expendable_rank: Option<u8>,
    /// A heading that counts body lines, as (before, after, lines not counted), rewritten after
    /// trimming: `## Last 3 commands → result`.
    counted: Option<(&'static str, &'static str, usize)>,
}

impl Section {
    fn new(heading: impl Into<String>, body: Vec<String>) -> Self {
        Self {
            heading: heading.into(),
            body,
            trim_rank: None,
            trim_front: false,
            keep_head: 0,
            keep_tail: 0,
            expendable: Vec::new(),
            expendable_rank: None,
            counted: None,
        }
    }

    fn counted(mut self, before: &'static str, after: &'static str, uncounted: usize) -> Self {
        self.counted = Some((before, after, uncounted));
        self
    }

    /// Marks lines to drop first, at `rank`, before the rest of the section at its own rank.
    fn expendable(mut self, flags: Vec<bool>, rank: u8) -> Self {
        self.expendable = flags;
        self.expendable_rank = Some(rank);
        self
    }

    fn has_expendable(&self) -> bool {
        (self.keep_head..self.body.len() - self.keep_tail)
            .any(|i| self.expendable.get(i).copied().unwrap_or(false))
    }

    /// The rank this section trims at now.
    fn rank(&self) -> Option<u8> {
        match self.expendable_rank {
            Some(r) if self.has_expendable() => Some(r),
            _ => self.trim_rank,
        }
    }

    /// Removes one trimmable line: the earliest expendable one, else by `trim_front`.
    fn drop_one(&mut self) {
        let range = self.keep_head..self.body.len() - self.keep_tail;
        let idx = range
            .clone()
            .find(|i| self.expendable.get(*i).copied().unwrap_or(false))
            .unwrap_or(if self.trim_front {
                range.start
            } else {
                range.end - 1
            });
        self.body.remove(idx);
        if idx < self.expendable.len() {
            self.expendable.remove(idx);
        }
    }

    fn keep(mut self, head: usize, tail: usize) -> Self {
        self.keep_head = head;
        self.keep_tail = tail;
        self
    }

    fn trimmable(&self) -> usize {
        self.body
            .len()
            .saturating_sub(self.keep_head + self.keep_tail)
    }

    fn trim(mut self, rank: u8, front: bool) -> Self {
        self.trim_rank = Some(rank);
        self.trim_front = front;
        self
    }

    fn len(&self) -> usize {
        self.heading.len() + self.body.iter().map(|l| l.len() + 1).sum::<usize>() + 2
    }
}

/// The text the next harness is asked to start with. `handoff_file` is the absolute path of the
/// written file, or `None` when the handoff is pasted directly.
pub fn resume_prompt(
    handoff_file: Option<&Path>,
    root: &Path,
    git: &GitState,
    existing_handoff: bool,
) -> String {
    let read = match handoff_file {
        Some(file) => format!("Read `{}`", file.display()),
        None => "Read this handoff".to_string(),
    };
    let inspect = if git.is_repo {
        format!(", run `git status` and `git diff` in `{}`", root.display())
    } else {
        format!(", look at the files it lists in `{}`", root.display())
    };
    let extra = if existing_handoff {
        " Also read the project's own `HANDOFF.md`."
    } else {
        ""
    };
    format!(
        "You are picking up work another agent started. {read}{inspect}, then tell me in 2–3 \
         sentences where things stand and what you think the next step is. Wait for my go-ahead \
         before changing anything.{extra}"
    )
}

pub fn markdown(input: &RenderInput, redactor: &Redactor) -> String {
    let RenderInput {
        digest,
        project,
        git,
        home,
        ..
    } = *input;
    let root = &project.root;
    let r = |s: &str| redactor.redact(s);
    let mut sections = Vec::new();

    // ---- Header ----
    let mut header = Vec::new();
    match digest {
        Some(d) => {
            let title = d
                .title
                .as_deref()
                .map(|t| format!(" — {}", clip(&r(t), 120)))
                .unwrap_or_default();
            header.push(format!(
                "- **From:** {} — `{}`{title}",
                d.harness.display_name(),
                d.session_id
            ));
        }
        None => header.push(format!(
            "- **From:** git only ({})",
            input.fallback_reason.unwrap_or("no harness session found")
        )),
    }
    match input.moved_from {
        Some(old) => header.push(format!(
            "- **Project:** `{}` (moved from `{}`; paths below use the new folder)",
            tilde(root, home),
            tilde(old, home)
        )),
        None => header.push(format!("- **Project:** `{}`", tilde(root, home))),
    }
    if let (Some(d), Some(path)) = (digest, input.transcript) {
        header.push(history_line(d, path, home));
    }
    if let Some(c) = input.continues {
        let log = c
            .transcript
            .as_deref()
            .map(|p| format!(" Its log: `{}`.", tilde(p, home)))
            .unwrap_or_default();
        header.push(format!(
            "- **Continues:** {} session `{}`, handed off {}. Back in that chat? It already has \
             everything up to then, so it only needs what this handoff says happened since.{log}",
            c.harness.display_name(),
            c.session_id,
            format_utc(UNIX_EPOCH + Duration::from_secs(c.handed_off_at))
        ));
    }
    if !project.also_touched.is_empty() {
        let others: Vec<String> = project
            .also_touched
            .iter()
            .map(|p| format!("`{}`", tilde(p, home)))
            .collect();
        header.push(format!("- **Also touched:** {}", others.join(", ")));
    }
    let session_branch = digest.and_then(|d| d.branch.as_deref());
    match (git.branch.as_deref(), session_branch) {
        (Some(now), Some(then)) if now != then => header.push(format!(
            "- **Branch:** `{now}`{} (the session was on `{then}`)",
            tracking(git)
        )),
        (Some(now), _) => header.push(format!("- **Branch:** `{now}`{}", tracking(git))),
        (None, Some(then)) => header.push(format!("- **Branch:** `{then}` (from the session)")),
        (None, None) => {}
    }
    if let Some(d) = digest {
        if let Some(tokens) = d.context_tokens {
            let model = d.model.as_deref().unwrap_or("model unknown");
            let pct = d
                .context_limit
                .filter(|l| *l > 0)
                .map(|l| {
                    let estimated = if d.context_limit_estimated {
                        "an estimated "
                    } else {
                        ""
                    };
                    format!(", {}% of {estimated}{}", tokens * 100 / l, thousands(l))
                })
                .unwrap_or_default();
            header.push(format!(
                "- **Context at end:** ~{} tokens ({model}{pct})",
                thousands(tokens)
            ));
        }
        if let Some(rl) = &d.rate_limit {
            let plan = rl
                .plan
                .as_deref()
                .map(|p| format!(" of {p} plan"))
                .unwrap_or_default();
            let reached = if rl.reached { " — limit reached" } else { "" };
            let resets = rl
                .resets_at
                .map(|t| {
                    format!(
                        ", resets {}",
                        format_utc(UNIX_EPOCH + Duration::from_secs(t))
                    )
                })
                .unwrap_or_default();
            header.push(format!(
                "- **Rate limit:** {:.0}% used{plan}{reached}{resets}",
                rl.used_percent
            ));
        }
    }
    header.push(format!(
        "- **Generated:** {}",
        format_utc(input.generated_at)
    ));
    sections.push(Section::new(
        "# Handoff (auto-generated from local logs and git, no LLM)",
        header,
    ));

    if let Some(d) = digest {
        session_sections(d, input, redactor, &mut sections);
    }

    // ---- Git ----
    if !git.recent_commits.is_empty() {
        let body = git
            .recent_commits
            .iter()
            .map(|c| format!("- {}", clip(&r(c), 160)))
            .collect();
        sections.push(Section::new("## Recent commits", body).trim(4, false));
    }
    if !git.status.is_empty() || git.diff_summary.is_some() {
        let mut body = vec!["```".to_string()];
        body.extend(git.status.iter().take(MAX_STATUS_LINES).map(|l| r(l)));
        if git.status.len() > MAX_STATUS_LINES {
            body.push(format!("… +{} more", git.status.len() - MAX_STATUS_LINES));
        }
        if let Some(summary) = &git.diff_summary {
            body.push(String::new());
            body.push(summary.trim().to_string());
        }
        body.push("```".to_string());
        sections.push(Section::new(
            format!("## Uncommitted git state ({} entries)", git.status.len()),
            body,
        ));
    } else if git.is_repo {
        sections.push(Section::new(
            "## Uncommitted git state",
            vec!["Working tree clean.".to_string()],
        ));
    } else {
        sections.push(Section::new(
            "## Git",
            vec!["Not a git repository.".to_string()],
        ));
    }

    if let Some(existing) = input.existing_handoff {
        sections.push(Section::new(
            "## Hand-written handoff",
            vec![format!(
                "This project also has `{}`. Read it too.",
                existing.strip_prefix(root).unwrap_or(existing).display()
            )],
        ));
    }

    sections.push(Section::new(
        "## Resume prompt",
        vec![format!(
            "> {}",
            resume_prompt(None, root, git, input.existing_handoff.is_some())
        )],
    ));

    let text = fit_budget(sections, MAX_CHARS);
    // Final pass: anything a section-level redaction missed (for example, across a clip boundary).
    redactor.redact(&text)
}

fn session_sections(
    d: &SessionDigest,
    input: &RenderInput,
    redactor: &Redactor,
    sections: &mut Vec<Section>,
) {
    let root = &input.project.root;
    let home = input.home;
    let r = |s: &str| redactor.redact(s);

    // ---- Goal ----
    let users: Vec<&str> = d.user_messages.iter().map(|m| m.text.trim()).collect();
    let mut goal = Vec::new();
    let earlier_ask = input.continues.and_then(|c| {
        c.original_ask
            .as_deref()
            .map(|a| (a, c.harness.display_name()))
    });
    let original = match earlier_ask {
        Some((ask, _)) => Some(ask),
        None => original_ask(d),
    };
    match (original, earlier_ask) {
        (Some(orig), Some((_, harness))) => goal.push(format!(
            "- **Original ask** (from the earlier {harness} session): {}",
            clip(&r(orig), 500)
        )),
        (Some(orig), None) => goal.push(format!("- **Original ask:** {}", clip(&r(orig), 500))),
        (None, _) => {}
    }
    let last = users.last().copied();
    // Every short message (rules and corrections are usually short and mid-chat), plus the
    // most recent long ones. When the budget is tight, long ones go first, then the oldest.
    let earlier: Vec<&str> = users[..users.len().saturating_sub(1)]
        .iter()
        .copied()
        .filter(|u| Some(*u) != original && worth_keeping(u))
        .collect();
    let long_kept: Vec<&str> = {
        let long: Vec<&str> = earlier.iter().copied().filter(|u| !is_short(u)).collect();
        long[long.len().saturating_sub(RECENT_REQUESTS)..].to_vec()
    };
    let mut along = Vec::new();
    let mut prev: Option<&str> = None;
    for u in earlier {
        if prev == Some(u) || !(is_short(u) || long_kept.contains(&u)) {
            continue;
        }
        prev = Some(u);
        along.push(u);
    }
    if !along.is_empty() {
        goal.push("- **Your messages along the way** (oldest first):".to_string());
        goal.extend(
            along
                .iter()
                .map(|u| format!("  - {}", clip(&r(u), SHORT_MESSAGE))),
        );
    }
    if let Some(last) = last.filter(|l| Some(*l) != original) {
        goal.push(format!("- **Your last message:** {}", clip(&r(last), 300)));
    }
    if !goal.is_empty() {
        // Keep the original ask (and the list label) and the last message.
        let head = usize::from(original.is_some()) + usize::from(!along.is_empty());
        let tail = usize::from(last.is_some_and(|l| Some(l) != original));
        let mut flags = vec![false; head];
        flags.extend(along.iter().map(|u| !is_short(u)));
        sections.push(
            // Long messages go first of anything; short ones (rules, corrections) only after
            // files edited elsewhere and older commands.
            Section::new("## Goal", goal)
                .trim(4, true)
                .keep(head, tail)
                .expendable(flags, 1),
        );
    }

    // ---- Harness's own summary ----
    if !d.harness_summary.is_empty() {
        let body = d
            .harness_summary
            .iter()
            .map(|s| format!("> {}", clip(&r(s), 700)))
            .collect();
        sections.push(
            Section::new(
                format!(
                    "## {}'s own summary ({}may be stale)",
                    d.harness.display_name(),
                    d.harness_summary_note
                        .as_deref()
                        .map(|n| format!("{n}, "))
                        .unwrap_or_default()
                ),
                body,
            )
            .trim(5, false),
        );
    }

    // ---- Files ----
    let mut counts: HashMap<&PathBuf, (usize, usize)> = HashMap::new(); // path -> (count, last index)
    let mut scratch_count = 0;
    for (i, e) in d.edits.iter().enumerate() {
        // Edits inside the project always count, even when the project lives in a scratch area.
        if !e.path.starts_with(root) && input.scratch.is_scratch(&e.path) {
            scratch_count += 1;
            continue;
        }
        let c = counts.entry(&e.path).or_insert((0, 0));
        c.0 += 1;
        c.1 = i;
    }
    let mut ranked: Vec<(&PathBuf, (usize, usize))> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(b.1 .1.cmp(&a.1 .1)));
    let (inside, outside): (Vec<_>, Vec<_>) =
        ranked.into_iter().partition(|(p, _)| p.starts_with(root));

    let flag = |p: &Path| {
        if is_sensitive_file(&p.to_string_lossy()) {
            " ⚠️ sensitive file, contents not included"
        } else {
            ""
        }
    };
    if !inside.is_empty() || scratch_count > 0 {
        let note = if scratch_count > 0 {
            let plural = if scratch_count == 1 { "" } else { "s" };
            format!(" — {scratch_count} scratch edit{plural} ignored")
        } else {
            String::new()
        };
        let body = inside
            .iter()
            .take(MAX_FILES_IN_PROJECT)
            .map(|(p, (n, _))| {
                let rel = p.strip_prefix(root).unwrap_or(p);
                format!("- `{}` ×{n}{}", rel.display(), flag(p))
            })
            .collect();
        sections.push(
            Section::new(
                format!("## Files edited in project ({}){note}", inside.len()),
                body,
            )
            .trim(6, false),
        );
    }
    if !outside.is_empty() {
        let body = outside
            .iter()
            .take(MAX_FILES_ELSEWHERE)
            .map(|(p, (n, _))| format!("- `{}` ×{n}{}", tilde(p, home), flag(p)))
            .collect();
        sections.push(
            Section::new(
                format!("## Files edited elsewhere ({})", outside.len()),
                body,
            )
            .trim(2, false),
        );
    }

    // ---- Commands ----
    let cmds: Vec<_> = d
        .commands
        .iter()
        .filter(|c| !is_noise_command(&c.cmd))
        .collect();
    let shown = &cmds[cmds.len().saturating_sub(MAX_COMMANDS)..];
    if !shown.is_empty() {
        let mut body: Vec<String> = shown
            .iter()
            .map(|c| {
                let mark = if c.error { "❌ " } else { "" };
                let out = clip(&r(&c.output_tail), 200);
                let out = match (out.is_empty(), c.no_result) {
                    (true, true) => "(no result recorded)".to_string(),
                    (true, false) => "(no output)".to_string(),
                    (false, _) => out,
                };
                format!("- {mark}`{}` → {out}", clip(&r(&c.cmd), 140))
            })
            .collect();
        let earlier_failure = cmds[..cmds.len() - shown.len()]
            .iter()
            .rev()
            .find(|c| c.error);
        // Always keep the last 3 commands (where things stand) and the earlier failure.
        let tail = shown.len().min(KEEP_LAST_COMMANDS) + usize::from(earlier_failure.is_some());
        if let Some(c) = earlier_failure {
            body.push(format!(
                "- **Last failure earlier:** `{}` → {}",
                clip(&r(&c.cmd), 140),
                clip(&r(&c.output_tail), 200)
            ));
        }
        sections.push(
            Section::new(format!("## Last {} commands → result", shown.len()), body)
                .trim(3, true)
                .keep(0, tail)
                .counted(
                    "## Last ",
                    " commands → result",
                    usize::from(earlier_failure.is_some()),
                ),
        );
    }

    // ---- Agent's last message ----
    if let Some(msg) = d
        .last_agent_message
        .as_deref()
        .filter(|m| !m.trim().is_empty())
    {
        sections.push(Section::new(
            "## Agent's last message",
            vec![format!("> {}", clip(&r(msg), 900))],
        ));
    }
}

/// Drops trimmable lines, lowest rank first, until the document fits `max` characters.
fn fit_budget(mut sections: Vec<Section>, max: usize) -> String {
    loop {
        let total: usize = sections.iter().map(Section::len).sum();
        if total <= max {
            break;
        }
        let victim = sections
            .iter_mut()
            .filter(|s| s.trim_rank.is_some() && s.trimmable() > 0)
            .min_by_key(|s| s.rank());
        let Some(section) = victim else { break };
        section.drop_one();
    }
    let mut out = String::new();
    for s in &mut sections {
        if let Some((before, after, uncounted)) = s.counted {
            s.heading = format!("{before}{}{after}", s.body.len().saturating_sub(uncounted));
        }
        out.push_str(&s.heading);
        out.push_str("\n\n");
        for line in &s.body {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
    let out = out.trim_end().to_string() + "\n";
    if out.chars().count() > max {
        let cut: String = out.chars().take(max.saturating_sub(40)).collect();
        return format!("{cut}\n\n… (trimmed to fit the token budget)\n");
    }
    out
}

fn tracking(git: &GitState) -> String {
    match (&git.upstream, git.ahead, git.behind) {
        (Some(up), Some(a), Some(b)) if a > 0 || b > 0 => {
            let mut parts = Vec::new();
            if a > 0 {
                parts.push(format!("{a} ahead of"));
            }
            if b > 0 {
                parts.push(format!("{b} behind"));
            }
            format!(" ({} `{up}`)", parts.join(" and "))
        }
        (Some(up), _, _) => format!(" (up to date with `{up}`)"),
        _ => String::new(),
    }
}

/// Shows paths under `$HOME` as `~/...`.
pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Collapses whitespace and cuts to `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A user message worth calling "the original ask": long enough, and not a wrapper or a
/// harness-generated continuation notice.
fn is_substantive(text: &str) -> bool {
    text.chars().count() >= 40
        && !text.starts_with('<')
        && !text.starts_with("This session is being continued")
        && !is_resume_prompt(text)
}

/// The message to call the original ask: the first substantive one, else the first that isn't
/// a pasted resume prompt.
pub fn original_ask(d: &SessionDigest) -> Option<&str> {
    let users = || d.user_messages.iter().map(|m| m.text.trim());
    users()
        .find(|u| is_substantive(u))
        .or_else(|| users().find(|u| !is_resume_prompt(u)))
}

fn is_short(text: &str) -> bool {
    text.chars().count() <= SHORT_MESSAGE
}

/// A user message worth repeating: not an acknowledgment, a wrapper, a harness notice or a
/// handoff resume prompt.
fn worth_keeping(text: &str) -> bool {
    text.chars().count() >= 4
        && !is_ack(text)
        && !text.starts_with('<')
        && !text.starts_with("This session is being continued")
        && !is_resume_prompt(text)
}

/// The prompt `samekit handoff` copies to the clipboard (see [`resume_prompt`]), or a whole
/// handoff pasted into a chat.
pub fn is_resume_prompt(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("You are picking up work another agent started.")
        || t.starts_with("# Handoff (auto-generated")
}

/// Where the full chat is, for searching instead of reading it all.
fn history_line(d: &SessionDigest, path: &Path, home: &Path) -> String {
    let shown = tilde(path, home);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (what, how) = if path.is_dir() {
        ("a folder".to_string(), "Search it")
    } else {
        match ext {
            "jsonl" => ("JSON lines".to_string(), "Search it"),
            "json" => ("JSON".to_string(), "Search it"),
            "db" | "sqlite" | "vscdb" => (
                format!("a SQLite database; this chat is `{}`", d.session_id),
                "Query it with `sqlite3`",
            ),
            _ => ("a log file".to_string(), "Search it"),
        }
    };
    format!(
        "- **Full history:** `{shown}` ({}'s log, {what}). {how} when you need detail \
         instead of reading it all.",
        d.harness.display_name()
    )
}

fn is_ack(text: &str) -> bool {
    static ACK: OnceLock<Regex> = OnceLock::new();
    ACK.get_or_init(|| {
        Regex::new(
            r"(?i)^(y(es|ep|eah)?|ok(ay)?|sure|go( ahead)?|do it|continue|proceed|approved?|thanks?|ty|perfect|great|nice|cool|lgtm|done)\b[\s.!]*$",
        )
        .expect("valid ack pattern")
    })
    .is_match(text.trim())
}

fn is_noise_command(cmd: &str) -> bool {
    static NOISE: OnceLock<Regex> = OnceLock::new();
    NOISE
        .get_or_init(|| {
            Regex::new(r"^\s*(sleep \d+(;\s*echo \w+)?|echo \w+|true|clear|pwd)\s*$")
                .expect("valid noise pattern")
        })
        .is_match(cmd)
}

/// `YYYY-MM-DD HH:MM UTC`, without pulling in a date crate.
pub fn format_utc(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let (h, m) = ((secs % 86_400) / 3600, (secs % 3600) / 60);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {h:02}:{m:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::super::digest::{Command, Edit, Msg};
    use super::super::project::RootSource;
    use super::*;
    use crate::model::Harness;
    use std::time::Duration;

    fn input_parts(root: &Path) -> (ProjectInference, GitState) {
        let project = ProjectInference {
            root: root.to_path_buf(),
            also_touched: Vec::new(),
            source: RootSource::LaunchDir,
        };
        let git = GitState {
            is_repo: true,
            branch: Some("main".into()),
            status: vec![" M src/lib.rs".into()],
            diff_summary: Some("1 file changed, 2 insertions(+)".into()),
            recent_commits: vec!["abc1234 Add thing (2 hours ago)".into()],
            ..GitState::default()
        };
        (project, git)
    }

    #[test]
    fn formats_utc_dates() {
        assert_eq!(format_utc(UNIX_EPOCH), "1970-01-01 00:00 UTC");
        // 2026-12-12 21:05:00 UTC
        let t = UNIX_EPOCH + Duration::from_secs(1_797_109_500);
        assert_eq!(format_utc(t), "2026-12-12 21:05 UTC");
        // Leap day.
        let t = UNIX_EPOCH + Duration::from_secs(951_782_400);
        assert_eq!(format_utc(t), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn helpers() {
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(999), "999");
        assert_eq!(clip("a   b\n c", 10), "a b c");
        assert_eq!(clip("abcdefghij", 5), "abcd…");
        assert!(is_ack("yes"));
        assert!(is_ack("OK!"));
        assert!(!is_ack("yes, but rename the module first"));
        assert!(is_noise_command("sleep 5"));
        assert!(!is_noise_command("cargo test"));
        let home = Path::new("/Users/test");
        assert_eq!(tilde(Path::new("/Users/test/code/x"), home), "~/code/x");
        assert_eq!(tilde(Path::new("/opt/x"), home), "/opt/x");
    }

    #[test]
    fn renders_session_sections() {
        let home = Path::new("/Users/test");
        let root = home.join("code/app");
        let (project, git) = input_parts(&root);
        let mut d = SessionDigest::new(Harness::Claude, "e174818d");
        d.model = Some("claude-opus-5-5".into());
        d.context_tokens = Some(150_000);
        d.context_limit = Some(200_000);
        d.user_messages = vec![
            Msg {
                text: "Add a retry loop to the uploader and make the tests pass please".into(),
                at: None,
            },
            Msg {
                text: "yes".into(),
                at: None,
            },
            Msg {
                text: "Also log each retry attempt with its delay".into(),
                at: None,
            },
            Msg {
                text: "go ahead".into(),
                at: None,
            },
        ];
        d.edits = vec![
            Edit {
                path: root.join("src/upload.rs"),
                at: None,
            },
            Edit {
                path: root.join("src/upload.rs"),
                at: None,
            },
            Edit {
                path: root.join(".env"),
                at: None,
            },
            Edit {
                path: home.join("code/other/notes.md"),
                at: None,
            },
            Edit {
                path: home.join(".claude/projects/x/scratch.md"),
                at: None,
            },
        ];
        d.commands = vec![
            Command {
                cmd: "cargo test".into(),
                output_tail: "1 failed".into(),
                exit_code: Some(101),
                error: true,
                no_result: false,
            },
            Command {
                cmd: "pwd".into(),
                output_tail: "/x".into(),
                exit_code: Some(0),
                error: false,
                no_result: false,
            },
            Command {
                cmd: "TOKEN=abcdefgh12345 cargo test".into(),
                output_tail: "ok".into(),
                exit_code: Some(0),
                error: false,
                no_result: false,
            },
        ];
        d.last_agent_message = Some("Retries work; tests pass.".into());

        let scratch = Scratch::for_home(home);
        let input = RenderInput {
            digest: Some(&d),
            fallback_reason: None,
            project: &project,
            git: &git,
            home,
            scratch: &scratch,
            existing_handoff: None,
            moved_from: None,
            transcript: None,
            continues: None,
            generated_at: UNIX_EPOCH,
        };
        let redactor = Redactor::new(Vec::new());
        let md = markdown(&input, &redactor);

        assert!(md.contains("- **From:** Claude Code — `e174818d`"));
        assert!(md.contains("~150,000 tokens (claude-opus-5-5, 75% of 200,000)"));
        assert!(md.contains("**Original ask:** Add a retry loop"));
        assert!(md.contains("  - Also log each retry attempt with its delay"));
        assert!(!md.contains("  - yes"));
        assert!(md.contains("**Your last message:** go ahead"));
        assert!(md.contains("## Files edited in project (2) — 1 scratch edit ignored"));
        assert!(md.contains("- `src/upload.rs` ×2"));
        assert!(md.contains("- `.env` ×1 ⚠️ sensitive file"));
        assert!(md.contains("- `~/code/other/notes.md` ×1"));
        assert!(md.contains("## Last 2 commands → result"));
        assert!(md.contains("- ❌ `cargo test` → 1 failed"));
        assert!(md.contains("TOKEN=[REDACTED] cargo test"));
        assert!(!md.contains("abcdefgh12345"));
        assert!(md.contains("> Retries work; tests pass."));
        assert!(md.contains(
            "Read this handoff, run `git status` and `git diff` in `/Users/test/code/app`"
        ));
        assert_eq!(redactor.count(), 1);
    }

    fn msgs(texts: &[&str]) -> Vec<Msg> {
        texts
            .iter()
            .map(|t| Msg {
                text: t.to_string(),
                at: None,
            })
            .collect()
    }

    fn render_goal(d: &SessionDigest, transcript: Option<&Path>) -> String {
        let home = Path::new("/Users/test");
        let root = home.join("code/app");
        let (project, git) = input_parts(&root);
        let scratch = Scratch::for_home(home);
        let input = RenderInput {
            digest: Some(d),
            fallback_reason: None,
            project: &project,
            git: &git,
            home,
            scratch: &scratch,
            existing_handoff: None,
            moved_from: None,
            transcript,
            continues: None,
            generated_at: UNIX_EPOCH,
        };
        markdown(&input, &Redactor::new(Vec::new()))
    }

    #[test]
    fn keeps_every_short_message() {
        let mut d = SessionDigest::new(Harness::Claude, "s1");
        let long = |i: usize| format!("long request {i} {}", "x".repeat(320));
        let mut texts: Vec<String> = vec![
            "Add a retry loop to the uploader and make the tests pass please".into(),
            "don't touch the tests".into(),
            "ok".into(),
        ];
        texts.extend((0..8).map(long));
        texts.extend(["use thiserror, not anyhow".into(), "go".into()]);
        texts.push("ship it after the docs are updated".into());
        d.user_messages = msgs(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        let md = render_goal(&d, None);

        // Rules set mid-chat survive, however old; acknowledgments don't.
        assert!(md.contains("  - don't touch the tests"));
        assert!(md.contains("  - use thiserror, not anyhow"));
        assert!(!md.contains("  - ok\n"));
        assert!(!md.contains("  - go\n"));
        // Only the 5 most recent long messages, clipped.
        assert!(!md.contains("long request 2 "));
        assert!(md.contains("long request 3 "));
        assert!(md.contains("long request 7 "));
        // In order: the early rule comes before the later one.
        let a = md.find("don't touch the tests").unwrap();
        let b = md.find("use thiserror").unwrap();
        assert!(a < b);
        assert!(md.contains("**Your last message:** ship it after the docs are updated"));
    }

    #[test]
    fn drops_long_messages_before_short_ones() {
        let sections = vec![Section::new(
            "## Goal",
            vec![
                "ask".into(),
                "label".into(),
                "short rule".into(),
                format!("long {}", "x".repeat(50)),
                "short later".into(),
                "last".into(),
            ],
        )
        .trim(1, true)
        .keep(2, 1)
        .expendable(vec![false, false, false, true, false, false], 1)];
        let out = fit_budget(sections, 70);
        assert!(!out.contains("long "));
        assert!(out.contains("short rule"));
        assert!(out.contains("short later"));
        assert!(out.contains("last"));
    }

    #[test]
    fn short_messages_outlast_files_elsewhere() {
        let sections = vec![
            Section::new("## Goal", vec!["ask".into(), "rule".into(), "last".into()])
                .trim(4, true)
                .keep(1, 1)
                .expendable(vec![false, false, false], 1),
            Section::new("## Elsewhere", vec!["a".into(), "b".into(), "c".into()]).trim(2, false),
        ];
        let out = fit_budget(sections, 40);
        assert!(out.contains("rule"));
        assert!(!out.contains("\nc\n"));
    }

    #[test]
    fn a_resume_prompt_is_not_the_original_ask() {
        let mut d = SessionDigest::new(Harness::Codex, "s2");
        d.user_messages = msgs(&[
            "You are picking up work another agent started. Read `/x/.samekit/handoff.md`, run `git status` and `git diff` in `/x`, then tell me in 2–3 sentences where things stand.",
            "Now add a dry-run flag to the sync command and document it",
            "keep the output format unchanged",
            "done?",
        ]);
        let md = render_goal(&d, None);
        assert!(md.contains("**Original ask:** Now add a dry-run flag"));
        let goal = &md[md.find("## Goal").unwrap()..md.find("## Resume prompt").unwrap()];
        assert!(!goal.contains("You are picking up work"));
        assert!(md.contains("  - keep the output format unchanged"));
    }

    #[test]
    fn points_to_the_full_history() {
        let mut d = SessionDigest::new(Harness::Claude, "s3");
        d.user_messages = msgs(&["Explain how the sync engine resolves conflicts in detail"]);
        let log = Path::new("/Users/test/.claude/projects/-code-app/s3.jsonl");
        let md = render_goal(&d, Some(log));
        assert!(md.contains(
            "- **Full history:** `~/.claude/projects/-code-app/s3.jsonl` (Claude Code's log, JSON lines). Search it when you need detail instead of reading it all."
        ));
        assert!(!render_goal(&d, None).contains("Full history"));
    }

    #[test]
    fn trims_to_budget_oldest_requests_first() {
        let home = Path::new("/Users/test");
        let root = home.join("code/app");
        let (project, git) = input_parts(&root);
        let mut d = SessionDigest::new(Harness::Codex, "s1");
        d.user_messages = (0..6)
            .map(|i| Msg {
                text: format!("request number {i} {}", "x".repeat(280)),
                at: None,
            })
            .collect();
        d.commands = (0..8)
            .map(|i| Command {
                cmd: format!("step {i} {}", "y".repeat(120)),
                output_tail: "z".repeat(190),
                exit_code: Some(0),
                error: false,
                no_result: false,
            })
            .collect();
        let scratch = Scratch::for_home(home);
        let input = RenderInput {
            digest: Some(&d),
            fallback_reason: None,
            project: &project,
            git: &git,
            home,
            scratch: &scratch,
            existing_handoff: None,
            moved_from: None,
            transcript: None,
            continues: None,
            generated_at: UNIX_EPOCH,
        };
        let full = markdown(&input, &Redactor::new(Vec::new()));
        assert!(full.chars().count() <= MAX_CHARS);
        assert!(full.contains("request number 0")); // original ask always kept

        let sections = vec![
            Section::new("# H", vec!["keep".into()]),
            Section::new("## Goal", (0..6).map(|i| format!("req {i}")).collect())
                .trim(1, true)
                .keep(1, 1),
        ];
        let small = fit_budget(sections, 40);
        assert!(small.contains("keep"));
        assert!(small.contains("req 0")); // kept head
        assert!(small.contains("req 5")); // kept tail
        assert!(!small.contains("req 1")); // oldest trimmable goes first
        assert!(small.contains("req 4"));
    }
}
