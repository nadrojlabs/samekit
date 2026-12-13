//! Autopilot (optimize milestone 11): set it and forget it, but optimized.
//!
//! Turned on per project, it keeps Claude Code's setup for that project matched to how you
//! work there, through files Claude Code already reads, from the next chat on:
//!
//! - **Delegation:** a `samekit-searcher` subagent pinned to a light model, in
//!   `<project>/.claude/agents/`, and one standing line in the project's `CLAUDE.md`
//!   (between markers) telling the main model to send searches to it.
//! - **Default model for new chats:** `model` in `<project>/.claude/settings.local.json`,
//!   when most of the project's work is standard building and a lighter model fits it.
//!
//! Guardrails, from the spec: opt-in per project; only searching and standard building move
//! to lighter models; each change needs [`MIN_RESPONSES`] classified responses of that task
//! type in the project, and a model you've used for that task without standing-out warning
//! signs (or accepted the suggestion [`LEARN_AFTER`] times); every file is backed up first;
//! every change is logged in `~/.samekit/optimize-autopilot.log` with its reason; turning it
//! off undoes every change; never inside a running chat, never the user's own text.

use super::classify::{label_turns, Difficulty, TaskType};
use super::learn::{History, Outcome, LEARN_AFTER};
use super::models::{base_id, rung, ToolModels, Vendor};
use super::suggest::{display_name, model_name, pick_skipping};
use super::usage::in_project;
use crate::config::SameKitPaths;
use crate::handoff::adapters;
use crate::handoff::digest::SessionDigest;
use crate::model::Harness;
use crate::store::backup_file_if_exists;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Classified responses of a task type in the project before Autopilot changes anything for
/// it (`optimize_autopilot_min_responses`).
pub const MIN_RESPONSES: usize = 50;
/// Share of classified responses that standard building needs before it sets the default.
pub const BUILD_SHARE: f32 = 0.5;
/// How far back Autopilot looks.
pub const DAYS: u64 = 30;
/// How often the background pass re-tunes a project.
pub const RETUNE_SECS: u64 = 6 * 60 * 60;
pub const SEARCHER: &str = "samekit-searcher";
const MARK_START: &str =
    "<!-- samekit autopilot: start. `samekit optimize autopilot off` removes this block. -->";
const MARK_END: &str = "<!-- samekit autopilot: end -->";

/// What the project's history says, for Claude Code.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Evidence {
    /// Main-chat responses by task type.
    pub by_task: BTreeMap<TaskType, usize>,
    /// Main-chat responses by model.
    pub by_model: BTreeMap<String, usize>,
    /// Responses (main chat and subagents) by task type and model: who has done what.
    pub used: HashMap<(TaskType, String), usize>,
}

impl Evidence {
    pub fn add(&mut self, d: &SessionDigest, since: u64) {
        for (t, label) in d.turns.iter().zip(label_turns(d)) {
            if t.at.is_some_and(|a| a < since) {
                continue;
            }
            let Some(model) = t.model.as_deref().map(|m| base_id(m).0) else {
                continue;
            };
            if !t.subagent {
                *self.by_model.entry(model.clone()).or_default() += 1;
            }
            let Some(task) = label else { continue };
            if !t.subagent {
                *self.by_task.entry(task).or_default() += 1;
            }
            *self.used.entry((task, model)).or_default() += 1;
        }
    }

    fn classified(&self) -> usize {
        self.by_task.values().sum()
    }

    fn task(&self, t: TaskType) -> usize {
        self.by_task.get(&t).copied().unwrap_or(0)
    }

    /// The main model you use most here.
    pub fn main_model(&self) -> Option<&str> {
        self.by_model
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(m, _)| m.as_str())
    }
}

/// One change Autopilot wants, with the reason it gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Want {
    pub model: String,
    pub name: String,
    pub reason: String,
}

/// What Autopilot would set up for a project now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub searcher: Option<Want>,
    pub default_model: Option<Want>,
    /// Changes waiting on more evidence, and why.
    pub waiting: Vec<String>,
    /// The same, cut to a few words each for the menu bar ("Needs 2 more searches").
    pub brief: Vec<String>,
    /// Advice for tools Autopilot doesn't change, such as Orchestrator in Antigravity.
    pub suggestions: Vec<String>,
}

/// Decides the setup from the project's evidence. Pure, for tests.
pub fn plan(ev: &Evidence, tool: &ToolModels, history: &History) -> Plan {
    let mut out = Plan::default();
    let Some(current) = ev.main_model().map(str::to_string) else {
        out.waiting
            .push("No Claude Code responses in this project in the last 30 days.".into());
        out.brief
            .push("No Claude Code chats here in 30 days".into());
        return out;
    };
    let current_rung = rung(&current).map(|r| r.rung).unwrap_or(0);
    let lighter = |task: TaskType, out: &mut Plan| -> Option<Want> {
        let n = ev.task(task);
        let label = task.label().to_lowercase();
        if n < MIN_RESPONSES {
            out.waiting.push(format!(
                "{}: {n} of the {MIN_RESPONSES} {label} responses needed in this project.",
                capital(&label)
            ));
            out.brief.push(format!(
                "Needs {} more {}",
                MIN_RESPONSES - n,
                noun(task, MIN_RESPONSES - n)
            ));
            return None;
        }
        let flags = history.flagged(Harness::Claude, task);
        let skip: Vec<String> = flags.iter().map(|f| f.model.clone()).collect();
        let mut pick = pick_skipping(
            Vendor::Anthropic,
            task,
            Difficulty::Normal,
            &tool.models,
            &skip,
        )?;
        if let Some(p) = history.preference(Harness::Claude, task, &pick.model) {
            if let Some(m) = tool.models.iter().find(|m| m.id == p.model) {
                pick.model = m.id.clone();
                pick.name = display_name(m);
            }
        }
        let pick_rung = rung(&pick.model).map(|r| r.rung).unwrap_or(u8::MAX);
        if pick_rung >= current_rung {
            return None;
        }
        let used = ev
            .used
            .get(&(task, pick.model.clone()))
            .copied()
            .unwrap_or(0);
        let accepted = history
            .shown
            .iter()
            .filter(|s| {
                s.harness == Harness::Claude
                    && s.task == task
                    && s.suggested == pick.model
                    && s.outcome == Some(Outcome::Accepted)
            })
            .count();
        let tried = if used > 0 {
            format!(
                "{} has done {used} of them with no standing-out warning signs",
                pick.name
            )
        } else if accepted as f32 >= LEARN_AFTER {
            format!("you switched to {} for it {accepted} times", pick.name)
        } else {
            out.waiting.push(format!(
                "{}: ready to move to {} once you've used it for {label} here, or switched to it when samekit suggests it {LEARN_AFTER:.0} times ({accepted} so far).",
                capital(&label),
                pick.name
            ));
            out.brief
                .push(format!("Try {} for {} first", pick.name, noun(task, 2)));
            return None;
        };
        Some(Want {
            model: pick.model.clone(),
            name: pick.name.clone(),
            reason: format!(
                "{n} {label} responses on {} in the last {DAYS} days; {tried}",
                model_name(&current)
            ),
        })
    };
    out.searcher = lighter(TaskType::SearchRead, &mut out);
    let build = ev.task(TaskType::StandardBuild);
    let classified = ev.classified().max(1);
    let share = build as f32 / classified as f32;
    if share >= BUILD_SHARE {
        out.default_model = lighter(TaskType::StandardBuild, &mut out).map(|mut w| {
            w.reason = format!(
                "{:.0}% of your work here is standard building: {}. Planning and debugging stay on {} through the suggestions",
                share * 100.0,
                w.reason,
                model_name(&current)
            );
            w
        });
    } else if ev.classified() >= MIN_RESPONSES {
        out.waiting.push(format!(
            "Default model: unchanged, since standard building is {:.0}% of your work here (it takes {:.0}%).",
            share * 100.0,
            BUILD_SHARE * 100.0
        ));
    }
    out
}

/// A short name for a task type's responses, for one-line statuses.
fn noun(task: TaskType, count: usize) -> &'static str {
    let one = count == 1;
    match task {
        TaskType::SearchRead if one => "search",
        TaskType::SearchRead => "searches",
        TaskType::SmallEdit if one => "small edit",
        TaskType::SmallEdit => "small edits",
        TaskType::StandardBuild if one => "building response",
        TaskType::StandardBuild => "building responses",
        TaskType::Debug if one => "debugging response",
        TaskType::Debug => "debugging responses",
        TaskType::PlanDecide if one => "planning response",
        TaskType::PlanDecide => "planning responses",
        TaskType::WritingForPeople if one => "writing response",
        TaskType::WritingForPeople => "writing responses",
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A change Autopilot made, with what it needs to undo it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    /// A subagent file samekit wrote; removed on undo unless edited since.
    AgentFile {
        path: PathBuf,
        model: String,
        content: String,
    },
    /// samekit's block in `CLAUDE.md`; `created_file` when samekit created the file, and
    /// `separator` the newlines samekit put before the block.
    StandingLine {
        path: PathBuf,
        created_file: bool,
        #[serde(default)]
        separator: String,
    },
    /// `model` in `settings.local.json`; `previous` is the value before, null when none.
    DefaultModel {
        path: PathBuf,
        model: String,
        previous: Value,
        created_file: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectState {
    pub enabled_at: u64,
    pub last_run: u64,
    pub changes: Vec<Change>,
    /// The current setup, in words, for the menu bar.
    pub summary: Vec<String>,
    pub waiting: Vec<String>,
    /// Short forms of `waiting`, for the menu bar.
    #[serde(default)]
    pub brief: Vec<String>,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub projects: BTreeMap<PathBuf, ProjectState>,
}

pub fn state_path(paths: &SameKitPaths) -> PathBuf {
    paths.root.join("optimize-autopilot.json")
}

pub fn log_path(paths: &SameKitPaths) -> PathBuf {
    paths.root.join("optimize-autopilot.log")
}

impl State {
    pub fn load(paths: &SameKitPaths) -> Self {
        fs::read_to_string(state_path(paths))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &SameKitPaths) -> Result<()> {
        fs::create_dir_all(&paths.root)?;
        let p = state_path(paths);
        let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_string_pretty(self)? + "\n")?;
        fs::rename(tmp, p)?;
        Ok(())
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `2026-12-13 09:30 UTC`, without a date library.
pub fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

fn log(paths: &SameKitPaths, project: &Path, lines: &[String]) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(&paths.root)?;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(paths))?;
    let at = utc(now());
    for l in lines {
        writeln!(f, "{at} · {} · {l}", project.display())?;
    }
    Ok(())
}

fn backup(paths: &SameKitPaths, file: &Path) -> Result<()> {
    backup_file_if_exists(paths, &format!("autopilot-{}", now()), file)
}

/// The subagent file for `model`.
pub fn agent_file(model: &str, name: &str) -> String {
    format!(
        "---\nname: {SEARCHER}\ndescription: Searches files and reads code to answer where and what questions (where is X defined, which files use Y, what does Z do). Use it for file searches and code reading; it reports findings and never edits.\ntools: Read, Grep, Glob\nmodel: {model}\n---\n\nYou find things in this codebase and report back. Search with Grep and Glob, read only what you need, and answer with file paths, line numbers and short quotes. Don't edit files. Keep the answer short: the main agent only needs what it asked for.\n\nWritten by samekit Autopilot for {name}. `samekit optimize autopilot off` removes it.\n"
    )
}

const STANDING_LINE: &str =
    "For file searches and reading code to answer a question, use the samekit-searcher subagent.";

fn block() -> String {
    format!("{MARK_START}\n{STANDING_LINE}\n{MARK_END}\n")
}

/// Removes samekit's block from `text`, and `separator`, the newlines samekit put before
/// it, leaving everything else as it was.
pub fn without_block(text: &str, separator: &str) -> String {
    let (Some(start), Some(end)) = (text.find(MARK_START), text.find(MARK_END)) else {
        return text.to_string();
    };
    if end < start {
        return text.to_string();
    }
    let mut after = &text[end + MARK_END.len()..];
    after = after.strip_prefix('\n').unwrap_or(after);
    let before = &text[..start];
    let before = before.strip_suffix(separator).unwrap_or(before);
    format!("{before}{after}")
}

fn read_json(path: &Path) -> Result<Option<Map<String, Value>>> {
    match fs::read_to_string(path) {
        Ok(t) if t.trim().is_empty() => Ok(Some(Map::new())),
        Ok(t) => match serde_json::from_str(&t)
            .with_context(|| format!("{} isn't valid JSON; not touching it", path.display()))?
        {
            Value::Object(m) => Ok(Some(m)),
            _ => bail!("{} isn't a JSON object; not touching it", path.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn write_json(path: &Path, m: &Map<String, Value>) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(
        path,
        serde_json::to_string_pretty(&Value::Object(m.clone()))? + "\n",
    )?;
    Ok(())
}

/// Brings the project's files in line with `plan`: adds, updates or undoes changes.
/// Returns the log lines.
pub fn apply(
    paths: &SameKitPaths,
    project: &Path,
    plan: &Plan,
    st: &mut ProjectState,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let agent_path = project
        .join(".claude")
        .join("agents")
        .join(format!("{SEARCHER}.md"));
    let claude_md = project.join("CLAUDE.md");
    let settings = project.join(".claude").join("settings.local.json");

    // Delegation.
    let have_agent = st
        .changes
        .iter()
        .position(|c| matches!(c, Change::AgentFile { .. }));
    match (&plan.searcher, have_agent) {
        (Some(w), existing) => {
            let current = existing.and_then(|i| match &st.changes[i] {
                Change::AgentFile { model, .. } => Some(model.clone()),
                _ => None,
            });
            if current.as_deref() != Some(w.model.as_str()) {
                let ours = existing.and_then(|i| match &st.changes[i] {
                    Change::AgentFile { content, .. } => Some(content.clone()),
                    _ => None,
                });
                let on_disk = fs::read_to_string(&agent_path).ok();
                if on_disk.is_some() && on_disk != ours {
                    st.waiting.push(format!(
                        "Searches: {} already exists and isn't samekit's, so it was left alone.",
                        agent_path.display()
                    ));
                    st.brief
                        .push("A searcher file of yours is already there".into());
                } else {
                    let content = agent_file(&w.model, &w.name);
                    backup(paths, &agent_path)?;
                    fs::create_dir_all(agent_path.parent().unwrap_or(project))?;
                    fs::write(&agent_path, &content)?;
                    if let Some(i) = existing {
                        st.changes.remove(i);
                    }
                    st.changes.push(Change::AgentFile {
                        path: agent_path.clone(),
                        model: w.model.clone(),
                        content,
                    });
                    lines.push(format!("Searches moved to {}: {}.", w.name, w.reason));
                }
            }
            let has_line = st
                .changes
                .iter()
                .any(|c| matches!(c, Change::StandingLine { .. }));
            let agent_ok = st
                .changes
                .iter()
                .any(|c| matches!(c, Change::AgentFile { .. }));
            if agent_ok && !has_line {
                let text = fs::read_to_string(&claude_md).ok();
                let created_file = text.is_none();
                let mut text = text.unwrap_or_default();
                let separator = match () {
                    _ if text.is_empty() => "",
                    _ if text.ends_with("\n\n") => "",
                    _ if text.ends_with('\n') => "\n",
                    _ => "\n\n",
                };
                if !text.contains(MARK_START) {
                    backup(paths, &claude_md)?;
                    text.push_str(separator);
                    text.push_str(&block());
                    fs::write(&claude_md, text)?;
                }
                st.changes.push(Change::StandingLine {
                    path: claude_md.clone(),
                    created_file,
                    separator: separator.to_string(),
                });
                lines.push(format!(
                    "Added one line to {} telling Claude Code to use the searcher.",
                    claude_md.display()
                ));
            }
        }
        (None, Some(_)) => lines.extend(undo_delegation(paths, st)?),
        (None, None) => {}
    }

    // Default model for new chats.
    let have_default = st
        .changes
        .iter()
        .position(|c| matches!(c, Change::DefaultModel { .. }));
    match (&plan.default_model, have_default) {
        (Some(w), existing) => {
            let current = existing.and_then(|i| match &st.changes[i] {
                Change::DefaultModel { model, .. } => Some(model.clone()),
                _ => None,
            });
            if current.as_deref() != Some(w.model.as_str()) {
                let file = read_json(&settings)?;
                let created_file = match existing {
                    Some(i) => matches!(
                        &st.changes[i],
                        Change::DefaultModel {
                            created_file: true,
                            ..
                        }
                    ),
                    None => file.is_none(),
                };
                let mut m = file.unwrap_or_default();
                let previous = match existing {
                    Some(i) => match &st.changes[i] {
                        Change::DefaultModel { previous, .. } => previous.clone(),
                        _ => Value::Null,
                    },
                    None => m.get("model").cloned().unwrap_or(Value::Null),
                };
                backup(paths, &settings)?;
                m.insert("model".into(), Value::String(w.model.clone()));
                write_json(&settings, &m)?;
                if let Some(i) = existing {
                    st.changes.remove(i);
                }
                st.changes.push(Change::DefaultModel {
                    path: settings.clone(),
                    model: w.model.clone(),
                    previous,
                    created_file,
                });
                lines.push(format!("New chats start on {}: {}.", w.name, w.reason));
            }
        }
        (None, Some(i)) => lines.extend(undo_change(paths, st.changes.remove(i))?),
        (None, None) => {}
    }

    st.summary = summary(st);
    Ok(lines)
}

fn undo_delegation(paths: &SameKitPaths, st: &mut ProjectState) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let (mine, rest): (Vec<Change>, Vec<Change>) = st
        .changes
        .drain(..)
        .partition(|c| matches!(c, Change::AgentFile { .. } | Change::StandingLine { .. }));
    st.changes = rest;
    for c in mine {
        lines.extend(undo_change(paths, c)?);
    }
    Ok(lines)
}

/// Undoes one change, leaving anything edited by hand since alone.
fn undo_change(paths: &SameKitPaths, c: Change) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    match c {
        Change::AgentFile {
            path,
            model,
            content,
        } => match fs::read_to_string(&path) {
            Ok(t) if t == content => {
                backup(paths, &path)?;
                fs::remove_file(&path)?;
                lines.push(format!(
                    "Removed the searcher subagent on {}.",
                    model_name(&model)
                ));
            }
            Ok(_) => lines.push(format!(
                "Left {} in place: it was edited after samekit wrote it.",
                path.display()
            )),
            Err(_) => {}
        },
        Change::StandingLine {
            path,
            created_file,
            separator,
        } => {
            if let Ok(t) = fs::read_to_string(&path) {
                let out = without_block(&t, &separator);
                if out != t {
                    backup(paths, &path)?;
                    if created_file && out.trim().is_empty() {
                        fs::remove_file(&path)?;
                    } else {
                        fs::write(&path, out)?;
                    }
                    lines.push(format!("Removed samekit's line from {}.", path.display()));
                }
            }
        }
        Change::DefaultModel {
            path,
            model,
            previous,
            created_file,
        } => {
            if let Some(mut m) = read_json(&path)? {
                if m.get("model").and_then(Value::as_str) == Some(model.as_str()) {
                    backup(paths, &path)?;
                    match previous {
                        Value::Null => {
                            m.remove("model");
                        }
                        v => {
                            m.insert("model".into(), v);
                        }
                    }
                    if created_file && m.is_empty() {
                        fs::remove_file(&path)?;
                    } else {
                        write_json(&path, &m)?;
                    }
                    lines.push(format!(
                        "New chats are back on your own default (was {}).",
                        model_name(&model)
                    ));
                } else {
                    lines.push(format!(
                        "Left the default model in {} alone: it was changed after samekit set it.",
                        path.display()
                    ));
                }
            }
        }
    }
    Ok(lines)
}

fn summary(st: &ProjectState) -> Vec<String> {
    st.changes
        .iter()
        .filter_map(|c| match c {
            Change::AgentFile { model, .. } => Some(format!("searches on {}", model_name(model))),
            Change::DefaultModel { model, .. } => {
                Some(format!("new chats on {}", model_name(model)))
            }
            Change::StandingLine { .. } => None,
        })
        .collect()
}

/// Share of responses already on Orchestrator above which the tip isn't shown.
const ORCHESTRATOR_IN_USE: f32 = 0.2;
/// Share of light work (searching, small edits, standard building) the tip needs.
const LIGHT_SHARE: f32 = 0.5;

/// Antigravity's built-in delegation: Orchestrator plans with a strong model and hands the
/// execution to a light one. Autopilot suggests it rather than changing Antigravity's
/// settings, whose format isn't confirmed. Pure, for tests.
pub fn antigravity_tip(ev: &Evidence, tool: &ToolModels) -> Option<String> {
    let orchestrator = tool.models.iter().find(|m| m.id.contains("orchestrator"))?;
    let total: usize = ev.by_model.values().sum();
    if total < MIN_RESPONSES {
        return None;
    }
    let on_it: usize = ev
        .by_model
        .iter()
        .filter(|(m, _)| m.contains("orchestrator"))
        .map(|(_, n)| n)
        .sum();
    if on_it as f32 / total as f32 >= ORCHESTRATOR_IN_USE {
        return None;
    }
    let light: usize = [
        TaskType::SearchRead,
        TaskType::SmallEdit,
        TaskType::StandardBuild,
    ]
    .iter()
    .map(|t| ev.task(*t))
    .sum();
    let classified = ev.classified();
    if classified < MIN_RESPONSES || (light as f32 / classified as f32) < LIGHT_SHARE {
        return None;
    }
    let main = ev.main_model().map(model_name).unwrap_or_default();
    Some(format!(
        "In Antigravity, try {} for this project: {:.0}% of your {classified} responses here are searching, small edits and standard building, mostly on {main}. It plans with a strong model and hands the execution to a light one. Pick it in Antigravity's model picker; Autopilot doesn't change Antigravity's settings.",
        display_name(orchestrator),
        light as f32 * 100.0 / classified as f32
    ))
}

/// `harness` sessions in `project` from the last [`DAYS`] days, as evidence.
pub fn gather(home: &Path, project: &Path, harness: Harness) -> Evidence {
    let since_time = SystemTime::now()
        .checked_sub(Duration::from_secs(DAYS * 86_400))
        .unwrap_or(UNIX_EPOCH);
    let since = since_time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut ev = Evidence::default();
    for adapter in adapters::registry(&[harness]) {
        let Ok(sessions) = adapter.discover(home, since_time) else {
            continue;
        };
        for s in sessions {
            let Ok(d) = adapter.digest(&s) else { continue };
            let folder = d.launch_dir.clone().or(s.hint_dir.clone());
            // Antigravity records no launch folder: fall back to the paths the session
            // worked on, the way handoff finds a project's sessions.
            let here = match folder {
                Some(f) => in_project(Some(&f), Some(project)),
                None => adapter.touches(&s, project),
            };
            if here {
                ev.add(&d, since);
            }
        }
    }
    ev
}

/// Re-tunes one project: gathers evidence, plans, applies, logs, saves. `dry_run` plans
/// only.
pub fn tune(
    paths: &SameKitPaths,
    project: &Path,
    tools: &[ToolModels],
    history: &History,
    dry_run: bool,
) -> Result<(Plan, Vec<String>)> {
    let claude = tools
        .iter()
        .find(|t| t.harness == Harness::Claude)
        .context("No Claude Code models found")?;
    let ev = gather(&paths.home, project, Harness::Claude);
    let mut p = plan(&ev, claude, history);
    if let Some(agy) = tools.iter().find(|t| t.harness == Harness::Antigravity) {
        let ev = gather(&paths.home, project, Harness::Antigravity);
        p.suggestions.extend(antigravity_tip(&ev, agy));
    }
    if dry_run {
        return Ok((p, Vec::new()));
    }
    let mut state = State::load(paths);
    let Some(st) = state.projects.get_mut(project) else {
        return Ok((p, Vec::new()));
    };
    st.waiting = p.waiting.clone();
    st.brief = p.brief.clone();
    st.suggestions = p.suggestions.clone();
    let lines = apply(paths, project, &p, st)?;
    st.last_run = now();
    state.save(paths)?;
    log(paths, project, &lines)?;
    Ok((p, lines))
}

pub fn enable(paths: &SameKitPaths, project: &Path) -> Result<bool> {
    let mut state = State::load(paths);
    if state.projects.contains_key(project) {
        return Ok(false);
    }
    state.projects.insert(
        project.to_path_buf(),
        ProjectState {
            enabled_at: now(),
            ..ProjectState::default()
        },
    );
    state.save(paths)?;
    log(paths, project, &["Autopilot turned on.".to_string()])?;
    Ok(true)
}

/// Turns Autopilot off for a project and undoes every change it made. `None` when it
/// wasn't on.
pub fn disable(paths: &SameKitPaths, project: &Path) -> Result<Option<Vec<String>>> {
    let mut state = State::load(paths);
    let Some(st) = state.projects.remove(project) else {
        return Ok(None);
    };
    let mut lines = Vec::new();
    // Undo in reverse, so the standing line goes before the file it points to.
    for c in st.changes.into_iter().rev() {
        lines.extend(undo_change(paths, c)?);
    }
    state.save(paths)?;
    let mut logged = lines.clone();
    logged.push("Autopilot turned off.".into());
    log(paths, project, &logged)?;
    Ok(Some(lines))
}

/// Projects due for the background re-tune.
pub fn due(paths: &SameKitPaths) -> Vec<PathBuf> {
    let at = now();
    State::load(paths)
        .projects
        .into_iter()
        .filter(|(_, st)| at.saturating_sub(st.last_run) >= RETUNE_SECS)
        .map(|(p, _)| p)
        .collect()
}
