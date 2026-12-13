//! Claude Code sessions: `~/.claude/projects/<encoded-path>/<session-id>.jsonl`.
//!
//! One JSON object per line. Only `user` and `assistant` lines on the main chain carry the
//! conversation; `custom-title` / `ai-title` lines carry the title. Every other line type
//! (request copies, file-history snapshots, telemetry, and the new ones each release adds) is
//! skipped without a warning. Subagent logs live in
//! `<session-id>/subagents/` and are never discovered.

use super::{
    file_mentions, format_warnings, modified_secs, output_tail, unix_secs, warn_once,
    SessionAdapter,
};
use crate::handoff::digest::{
    parse_utc_timestamp, Command, Edit, Msg, SessionDigest, SessionRef, TurnRecord,
};
use crate::model::Harness;
use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

const EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// Tools that neither edit files nor run commands. Anything else (besides MCP tools) is
/// reported as a parser warning, so a new edit tool doesn't go unnoticed.
const OTHER_TOOLS: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "LS",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
    "Task",
    "Agent",
    "ToolSearch",
    "TaskStop",
    "TaskCreate",
    "TaskUpdate",
    "TaskList",
    "TaskGet",
    "TaskOutput",
    "BashOutput",
    "KillShell",
    "SendUserFile",
    "ExitPlanMode",
    "EnterPlanMode",
    "AskUserQuestion",
    "Skill",
    "SlashCommand",
    "Artifact",
    "ReadNotifications",
    "computer",
    "Monitor",
    "NotebookRead",
    "Workflow",
    "ScheduleWakeup",
    "SendMessage",
    "ListAgents",
    "EnterWorktree",
    "ExitWorktree",
    "CronCreate",
    "CronDelete",
    "CronList",
    "ReportFindings",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
];

/// Lines read from the top of a log to find its working folder.
const HEAD_LINES: usize = 200;

pub struct ClaudeAdapter;

impl ClaudeAdapter {
    fn projects_dir(home: &Path) -> PathBuf {
        home.join(".claude").join("projects")
    }
}

impl SessionAdapter for ClaudeAdapter {
    fn harness(&self) -> Harness {
        Harness::Claude
    }

    fn discover(&self, home: &Path, since: SystemTime) -> Result<Vec<SessionRef>> {
        let root = Self::projects_dir(home);
        let Ok(dirs) = fs::read_dir(&root) else {
            return Ok(Vec::new()); // Claude Code not used on this machine
        };
        let since = unix_secs(since);
        let mut sessions = Vec::new();
        for dir in dirs.flatten() {
            let Ok(files) = fs::read_dir(dir.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                let Some(modified) = modified_secs(&path) else {
                    continue;
                };
                if modified < since {
                    continue;
                }
                let id = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                sessions.push(SessionRef {
                    harness: Harness::Claude,
                    id,
                    hint_dir: first_cwd(&path),
                    path,
                    modified,
                    title: None,
                });
            }
        }
        Ok(sessions)
    }

    fn touches(&self, session: &SessionRef, project: &Path) -> bool {
        session
            .hint_dir
            .as_deref()
            .is_some_and(|d| d.starts_with(project))
            || file_mentions(&session.path, project)
    }

    fn digest(&self, session: &SessionRef) -> Result<SessionDigest> {
        let file = fs::File::open(&session.path)
            .with_context(|| format!("Failed to open {}", session.path.display()))?;
        parse(BufReader::new(file), &session.id)
    }
}

/// Just the line type; serde skips every other field without building values.
#[derive(Deserialize)]
struct Head {
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// The effort level of an API request: `params.output_config.effort` on `api-request` lines,
/// `message.output_config.effort` on `api-request-blob` lines. Typed, so serde skips the
/// (large) rest of the line without building values.
#[derive(Deserialize)]
struct RequestLine {
    params: Option<RequestBody>,
    message: Option<RequestBody>,
}

#[derive(Deserialize)]
struct RequestBody {
    output_config: Option<OutputConfig>,
}

#[derive(Deserialize)]
struct OutputConfig {
    effort: Option<String>,
}

impl RequestLine {
    fn effort(self) -> Option<String> {
        self.params
            .or(self.message)?
            .output_config?
            .effort
            .filter(|e| !e.is_empty())
    }
}

/// Per-turn bookkeeping while parsing.
#[derive(Default)]
struct Turns {
    records: Vec<TurnRecord>,
    /// API message id -> record index. Claude Code writes one line per content block, each
    /// repeating the message's usage, so a message must be counted once.
    by_message: HashMap<String, usize>,
    /// Bash tool_use id -> record index, to count failed commands when results arrive.
    by_command: HashMap<String, usize>,
    /// Latest effort level seen on a request line.
    effort: Option<String>,
}

impl Turns {
    /// Records the usage and tool calls of one assistant line.
    fn add(&mut self, line: &Value, subagent: bool) {
        let message = line.get("message").unwrap_or(&Value::Null);
        let Some(usage) = message.get("usage").filter(|u| u.is_object()) else {
            return;
        };
        let n = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
        let id = message
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let idx = match id.as_ref().and_then(|id| self.by_message.get(id)) {
            Some(&idx) => idx,
            None => {
                self.records.push(TurnRecord {
                    at: line
                        .get("timestamp")
                        .and_then(Value::as_str)
                        .and_then(parse_utc_timestamp),
                    model: message
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|m| !m.is_empty() && !m.starts_with('<'))
                        .map(str::to_string),
                    effort: self.effort.clone(),
                    subagent,
                    ..TurnRecord::default()
                });
                let idx = self.records.len() - 1;
                if let Some(id) = id {
                    self.by_message.insert(id, idx);
                }
                idx
            }
        };
        let rec = &mut self.records[idx];
        // Same usage on every line of a message; the last line has the final output count.
        rec.input = n("input_tokens");
        rec.cache_write = n("cache_creation_input_tokens");
        rec.cache_read = n("cache_read_input_tokens");
        rec.output = n("output_tokens");
        let content = message.get("content").and_then(Value::as_array);
        for block in content.into_iter().flatten() {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let name = block.get("name").and_then(Value::as_str).unwrap_or("");
            rec.tools.push(name.to_string());
            if EDIT_TOOLS.contains(&name) {
                rec.edits += 1;
            } else if name == "Bash" {
                if let Some(id) = block.get("id").and_then(Value::as_str) {
                    self.by_command.insert(id.to_string(), idx);
                }
            }
        }
    }

    /// Counts a failed command against the turn that ran it.
    fn command_failed(&mut self, tool_use_id: &str) {
        if let Some(&idx) = self.by_command.get(tool_use_id) {
            self.records[idx].failed_commands += 1;
        }
    }
}

/// Parses a Claude Code session log. Public for fixture tests.
pub fn parse(reader: impl BufRead, session_id: &str) -> Result<SessionDigest> {
    let mut d = SessionDigest::new(Harness::Claude, session_id);
    let mut warnings = Vec::new();
    let mut malformed = 0usize;
    let mut pending: HashMap<String, usize> = HashMap::new(); // tool_use id -> command index
    let mut since_compaction: Option<usize> = None;
    let (mut custom_title, mut ai_title) = (None, None);
    let mut conversation_lines = 0usize;
    let mut turns = Turns::default();

    for line in reader.split(b'\n') {
        let line = line.context("Failed to read session log")?;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(head) = serde_json::from_slice::<Head>(&line) else {
            malformed += 1;
            continue;
        };
        let kind = head.kind.unwrap_or_default();
        match kind.as_str() {
            "user" | "assistant" => {}
            "custom-title" | "ai-title" => {
                let key = if kind == "custom-title" {
                    "customTitle"
                } else {
                    "aiTitle"
                };
                if let Some(t) = serde_json::from_slice::<Value>(&line)
                    .ok()
                    .and_then(|v| v.get(key).and_then(Value::as_str).map(str::to_string))
                {
                    if kind == "custom-title" {
                        custom_title = Some(t);
                    } else {
                        ai_title = Some(t);
                    }
                }
                continue;
            }
            "api-request" | "api-request-blob" => {
                if let Some(effort) = serde_json::from_slice::<RequestLine>(&line)
                    .ok()
                    .and_then(RequestLine::effort)
                {
                    turns.effort = Some(effort);
                }
                continue;
            }
            _ => continue,
        }

        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            malformed += 1;
            continue;
        };
        conversation_lines += 1;
        let sidechain = v.get("isSidechain").and_then(Value::as_bool) == Some(true);
        if kind == "assistant" {
            turns.add(&v, sidechain);
        }
        if sidechain {
            continue; // subagent turns
        }
        if d.launch_dir.is_none() {
            d.launch_dir = v.get("cwd").and_then(Value::as_str).map(PathBuf::from);
        }
        if let Some(b) = v
            .get("gitBranch")
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty())
        {
            d.branch = Some(b.to_string());
        }
        if let Some(ver) = v.get("version").and_then(Value::as_str) {
            d.harness_version = Some(ver.to_string());
        }
        let at = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_utc_timestamp);
        let message = v.get("message").unwrap_or(&Value::Null);
        let content = message.get("content").unwrap_or(&Value::Null);

        if kind == "user" {
            if v.get("isCompactSummary").and_then(Value::as_bool) == Some(true) {
                let text = content_text(content);
                d.harness_summary = compaction_sections(&text);
                if d.harness_summary.is_empty() {
                    // Unrecognized layout: keep the summary itself rather than nothing.
                    warn_once(
                        &mut warnings,
                        "compaction summary layout not recognized".into(),
                    );
                    d.harness_summary = vec![summary_body(&text)];
                }
                since_compaction = Some(0);
                continue;
            }
            if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                continue; // skill bodies, command expansions
            }
            for text in user_texts(content) {
                d.user_messages.push(Msg { text, at });
                if let Some(n) = since_compaction.as_mut() {
                    *n += 1;
                }
            }
            for block in content.as_array().into_iter().flatten() {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let Some(idx) = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .and_then(|id| pending.remove(id))
                else {
                    continue;
                };
                let output = content_text(block.get("content").unwrap_or(&Value::Null));
                let cmd = &mut d.commands[idx];
                cmd.exit_code = exit_code(&output);
                cmd.error = block.get("is_error").and_then(Value::as_bool) == Some(true)
                    || cmd.exit_code.is_some_and(|c| c != 0);
                if cmd.error {
                    if let Some(id) = block.get("tool_use_id").and_then(Value::as_str) {
                        turns.command_failed(id);
                    }
                }
                cmd.output_tail = output_tail(strip_exit_line(&output), 3);
                cmd.no_result = false;
            }
            continue;
        }

        // assistant
        if let Some(model) = message
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.starts_with('<'))
        {
            d.model = Some(model.to_string());
        }
        if let Some(usage) = message.get("usage") {
            let total: u64 = [
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            ]
            .iter()
            .filter_map(|k| usage.get(*k).and_then(Value::as_u64))
            .sum();
            if total > 0 {
                d.context_tokens = Some(total);
            }
        }
        for block in content.as_array().into_iter().flatten() {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        if !t.trim().is_empty() {
                            d.last_agent_message = Some(t.trim().to_string());
                        }
                    }
                }
                Some("tool_use") => {
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    let input = block.get("input").unwrap_or(&Value::Null);
                    if EDIT_TOOLS.contains(&name) {
                        let path = input
                            .get("file_path")
                            .or_else(|| input.get("notebook_path"))
                            .and_then(Value::as_str);
                        if let Some(p) = path {
                            let p = PathBuf::from(p);
                            let p = match (&d.launch_dir, p.is_relative()) {
                                (Some(cwd), true) => cwd.join(p),
                                _ => p,
                            };
                            d.edits.push(Edit { path: p, at });
                        }
                    } else if name == "Bash" {
                        let cmd = input.get("command").and_then(Value::as_str).unwrap_or("");
                        if let Some(id) = block.get("id").and_then(Value::as_str) {
                            pending.insert(id.to_string(), d.commands.len());
                        }
                        d.commands.push(Command {
                            cmd: cmd.to_string(),
                            output_tail: String::new(),
                            exit_code: None,
                            error: false,
                            no_result: true,
                        });
                    } else if !name.starts_with("mcp__") && !OTHER_TOOLS.contains(&name) {
                        warn_once(&mut warnings, format!("unknown tool `{name}`"));
                    }
                }
                _ => {}
            }
        }
    }

    d.title = custom_title.or(ai_title);
    d.turns = turns.records;
    d.harness_summary_note = since_compaction.map(|n| match n {
        0 => "written at the end of the session".to_string(),
        1 => "written 1 message before the end".to_string(),
        n => format!("written {n} messages before the end"),
    });
    let mut parser_warnings = format_warnings(warnings);
    if conversation_lines == 0 {
        parser_warnings
            .push("no user or assistant lines found; the log format may have changed".into());
    }
    if malformed > 0 {
        parser_warnings.push(format!("{malformed} malformed line(s) skipped"));
    }
    d.parser_warnings = parser_warnings;
    Ok(d)
}

/// Working folder recorded near the top of a log.
fn first_cwd(path: &Path) -> Option<PathBuf> {
    let file = fs::File::open(path).ok()?;
    BufReader::new(file)
        .split(b'\n')
        .take(HEAD_LINES)
        .map_while(|l| l.ok())
        .filter(|l| l.windows(6).any(|w| w == b"\"cwd\":"))
        .find_map(|l| {
            serde_json::from_slice::<Value>(&l)
                .ok()?
                .get("cwd")?
                .as_str()
                .map(PathBuf::from)
        })
}

/// Text of a message or tool result: a plain string, or the `text` of its blocks.
fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What the user actually typed: skips wrappers the harness injects (`<system-reminder>`,
/// `<command-name>`, local command output) and interruption markers.
fn user_texts(content: &Value) -> Vec<String> {
    let texts: Vec<&str> = match content {
        Value::String(s) => vec![s.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    };
    texts
        .into_iter()
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.starts_with('<') && !t.starts_with("[Request interrupted"))
        .map(str::to_string)
        .collect()
}

/// Claude Code prefixes failed Bash results with `Exit code N`.
fn exit_code(output: &str) -> Option<i32> {
    output
        .lines()
        .next()?
        .trim()
        .strip_prefix("Exit code ")?
        .trim()
        .parse()
        .ok()
}

fn strip_exit_line(output: &str) -> &str {
    match output.split_once('\n') {
        Some((first, rest)) if first.trim().starts_with("Exit code ") => rest,
        _ if output.trim().starts_with("Exit code ") => "",
        _ => output,
    }
}

/// A compaction summary without the harness's preamble and injected reminders.
fn summary_body(summary: &str) -> String {
    static REMINDER: OnceLock<Regex> = OnceLock::new();
    let reminder = REMINDER.get_or_init(|| {
        Regex::new(r"(?s)<system-reminder>.*?</system-reminder>").expect("valid pattern")
    });
    let text = reminder.replace_all(summary, "");
    let body = text
        .split_once("Summary:")
        .map_or(text.as_ref(), |(_, rest)| rest);
    body.trim().to_string()
}

/// The nine numbered sections every Claude Code compaction summary has, lowercased.
const SUMMARY_SECTIONS: [&str; 9] = [
    "primary request",
    "key technical concepts",
    "files and code sections",
    "errors and fixes",
    "problem solving",
    "all user messages",
    "pending tasks",
    "current work",
    "optional next step",
];

/// The ones worth carrying into a handoff.
const KEPT_SECTIONS: [&str; 4] = [
    "primary request",
    "pending tasks",
    "current work",
    "optional next step",
];

/// Keeps the useful numbered sections of a compaction summary: the original request, pending
/// tasks, current work and next step. Headings are recognized by name whatever their
/// formatting (`7. Pending Tasks:`, `7. **Pending Tasks:**`, `7. **Pending tasks**`), so
/// ordinary numbered list items inside a section are never mistaken for headings.
fn compaction_sections(summary: &str) -> Vec<String> {
    static REMINDER: OnceLock<Regex> = OnceLock::new();
    static HEADING: OnceLock<Regex> = OnceLock::new();
    let reminder = REMINDER.get_or_init(|| {
        Regex::new(r"(?s)<system-reminder>.*?</system-reminder>").expect("valid pattern")
    });
    let heading = HEADING.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*\d+\.[ \t]+(?:\*\*)?([A-Za-z][^\n:*]*)").expect("valid pattern")
    });
    let text = reminder.replace_all(summary, "");
    let starts: Vec<(usize, String)> = heading
        .captures_iter(&text)
        .filter_map(|c| Some((c.get(0)?.start(), c[1].trim().to_ascii_lowercase())))
        .filter(|(_, title)| SUMMARY_SECTIONS.iter().any(|s| title.starts_with(s)))
        .collect();
    starts
        .iter()
        .enumerate()
        .filter(|(_, (_, title))| KEPT_SECTIONS.iter().any(|w| title.starts_with(w)))
        .map(|(i, (start, _))| {
            let end = starts.get(i + 1).map_or(text.len(), |(s, _)| *s);
            text[*start..end].trim().to_string()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code("Exit code 1\nboom"), Some(1));
        assert_eq!(exit_code("all good"), None);
        assert_eq!(strip_exit_line("Exit code 2\nerr: x"), "err: x");
        assert_eq!(strip_exit_line("Exit code 2"), "");
        assert_eq!(strip_exit_line("fine\nmore"), "fine\nmore");
    }

    #[test]
    fn picks_compaction_sections() {
        let s = "This session is being continued.\n<system-reminder>\nnoise\n</system-reminder>\n\
                 Summary:\n1. Primary Request and Intent:\n   Build X.\n2. Key Technical Concepts:\n   - Rust\n\
                 7. Pending Tasks:\n   - Tests\n8. Current Work:\n   Parser.\n9. Optional Next Step:\n   Run it.\n";
        let got = compaction_sections(s);
        assert_eq!(got.len(), 4);
        assert!(got[0].starts_with("1. Primary Request and Intent:"));
        assert!(got[0].contains("Build X."));
        assert!(!got[0].contains("Rust"));
        assert!(got[3].starts_with("9. Optional Next Step:"));
        assert!(!got.join(" ").contains("noise"));

        let bold = "Summary:\n1. **Primary Request and Intent:**\n   Build Y.\n3. **Files and Code Sections:**\n   x\n\
                    8. **Current Work:**\n   Now.\n";
        let got = compaction_sections(bold);
        assert_eq!(got.len(), 2);
        assert!(got[0].contains("Build Y."));
        assert!(got[1].starts_with("8. **Current Work:**"));

        // Sentence case without a colon, and numbered items inside a section.
        let plain = "Summary:\n1. **Primary request and intent**\n   1. Fix the login: soon\n   2. Ship it\n\
                     2. **Key technical concepts**\n   x\n7. **Pending tasks**\n   - none\n";
        let got = compaction_sections(plain);
        assert_eq!(got.len(), 2);
        assert!(got[0].contains("1. Fix the login: soon"));
        assert!(got[0].contains("2. Ship it"));
        assert!(got[1].starts_with("7. **Pending tasks**"));

        assert!(compaction_sections("Summary:\nfree-form text only").is_empty());
        assert_eq!(
            summary_body("intro\nSummary:\n  free-form text only "),
            "free-form text only"
        );
    }

    #[test]
    fn user_texts_skip_injected_wrappers() {
        let v: Value = serde_json::json!([
            {"type": "text", "text": "<system-reminder>x</system-reminder>"},
            {"type": "text", "text": "  real request  "},
            {"type": "text", "text": "[Request interrupted by user]"},
            {"type": "image", "source": {}}
        ]);
        assert_eq!(user_texts(&v), vec!["real request".to_string()]);
    }
}
