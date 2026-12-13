//! Codex sessions (CLI, IDE extension and desktop app):
//! `~/.codex/sessions/YYYY/MM/DD/rollout-<timestamp>-<session-id>.jsonl`. Titles live in
//! `~/.codex/session_index.jsonl` (`{"id", "thread_name"}`, newest entry last).
//!
//! One JSON object per line, `{"timestamp", "type", "payload"}`. The first line is
//! `session_meta` (cwd, CLI version). Finished work arrives as `event_msg` lines of type
//! `item_completed` whose `item` is a `UserMessage`, `AgentMessage`, `CommandExecution` or
//! `FileChange`; `token_count` lines carry context size and rate limits. The `response_item`
//! lines repeat the same turns in model-API form and are skipped.

use super::{
    file_mentions, format_warnings, modified_secs, output_tail, unix_secs, warn_once,
    SessionAdapter,
};
use crate::handoff::digest::{
    parse_utc_timestamp, Command, Edit, Msg, RateLimit, SessionDigest, SessionRef, TurnRecord,
};
use crate::model::Harness;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Item types that neither edit files nor run commands. Anything else is reported as a
/// parser warning, so a new kind of edit doesn't go unnoticed.
const OTHER_ITEMS: &[&str] = &[
    "Reasoning",
    "McpToolCall",
    "WebSearch",
    "TodoList",
    "Plan",
    "ImageView",
    "ImageGeneration",
    "ContextCompaction",
    "Error",
];

pub struct CodexAdapter;

impl CodexAdapter {
    fn codex_dir(home: &Path) -> PathBuf {
        home.join(".codex")
    }
}

impl SessionAdapter for CodexAdapter {
    fn harness(&self) -> Harness {
        Harness::Codex
    }

    fn discover(&self, home: &Path, since: SystemTime) -> Result<Vec<SessionRef>> {
        let codex = Self::codex_dir(home);
        let since = unix_secs(since);
        let mut files = Vec::new();
        collect_rollouts(&codex.join("sessions"), 3, &mut files);
        let titles = read_titles(&codex.join("session_index.jsonl"));
        let mut sessions = Vec::new();
        for path in files {
            let Some(modified) = modified_secs(&path) else {
                continue;
            };
            if modified < since {
                continue;
            }
            let Some(id) = session_id(&path) else {
                continue;
            };
            sessions.push(SessionRef {
                harness: Harness::Codex,
                title: titles.get(&id).cloned(),
                hint_dir: meta_cwd(&path),
                id,
                path,
                modified,
            });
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
        let mut d = parse(BufReader::new(file), &session.id)?;
        d.title = session.title.clone();
        Ok(d)
    }
}

/// What the agent did since the last usage event. Codex writes a `token_count` event after
/// each model step, once that step's tool calls have finished, so the work in between belongs
/// to the step the event reports.
#[derive(Default)]
struct Activity {
    tools: Vec<String>,
    edits: u32,
    failed_commands: u32,
}

/// Parses a Codex rollout file. Public for fixture tests.
pub fn parse(reader: impl BufRead, session_id: &str) -> Result<SessionDigest> {
    let mut d = SessionDigest::new(Harness::Codex, session_id);
    let mut warnings = Vec::new();
    let mut malformed = 0usize;
    let mut items = 0usize;
    let mut legacy = 0usize;
    let mut commentary: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut activity = Activity::default();
    let mut last_total: Option<Value> = None;

    for line in reader.split(b'\n') {
        let line = line.context("Failed to read rollout")?;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            malformed += 1;
            continue;
        };
        let at = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_utc_timestamp);
        let payload = v.get("payload").unwrap_or(&Value::Null);
        let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");

        match (v.get("type").and_then(Value::as_str).unwrap_or(""), ptype) {
            ("session_meta", _) => {
                d.launch_dir = str_field(payload, "cwd").map(PathBuf::from);
                d.harness_version = str_field(payload, "cli_version");
            }
            ("turn_context", _) => {
                if let Some(m) = str_field(payload, "model") {
                    d.model = Some(m);
                }
                if let Some(e) = str_field(payload, "effort").filter(|e| !e.is_empty()) {
                    effort = Some(e);
                }
            }
            ("event_msg", "thread_settings_applied") => {
                if let Some(m) = payload
                    .get("thread_settings")
                    .and_then(|s| str_field(s, "model"))
                {
                    d.model = Some(m);
                }
            }
            ("event_msg", "token_count") => {
                let info = payload.get("info").unwrap_or(&Value::Null);
                // OpenAI counts cached input inside `input_tokens`.
                if let Some(input) = info
                    .pointer("/last_token_usage/input_tokens")
                    .and_then(Value::as_u64)
                    .filter(|n| *n > 0)
                {
                    d.context_tokens = Some(input);
                }
                if let Some(window) = info.get("model_context_window").and_then(Value::as_u64) {
                    d.context_limit = Some(window);
                }
                if let Some(rl) = rate_limit(payload.get("rate_limits").unwrap_or(&Value::Null)) {
                    d.rate_limit = Some(rl);
                }
                // Rate-limit refreshes repeat the last usage; count a step only when the
                // running total moves.
                let total = info.get("total_token_usage").cloned();
                if let Some(last) = info.get("last_token_usage").filter(|u| u.is_object()) {
                    if total.is_none() || total != last_total {
                        let n = |k: &str| last.get(k).and_then(Value::as_u64).unwrap_or(0);
                        let cached = n("cached_input_tokens");
                        let done = std::mem::take(&mut activity);
                        d.turns.push(TurnRecord {
                            at,
                            model: d.model.clone(),
                            effort: effort.clone(),
                            // OpenAI counts cached input inside `input_tokens`.
                            input: n("input_tokens").saturating_sub(cached),
                            cache_write: n("cache_write_input_tokens"),
                            cache_read: cached,
                            output: n("output_tokens"),
                            tools: done.tools,
                            edits: done.edits,
                            failed_commands: done.failed_commands,
                            subagent: false,
                        });
                    }
                }
                if total.is_some() {
                    last_total = total;
                }
            }
            ("event_msg", "item_completed") => {
                items += 1;
                let item = payload.get("item").unwrap_or(&Value::Null);
                match item.get("type").and_then(Value::as_str).unwrap_or("") {
                    "UserMessage" => {
                        let text = content_text(item);
                        if !text.is_empty() && !text.starts_with('<') {
                            d.user_messages.push(Msg { text, at });
                        }
                    }
                    "AgentMessage" => {
                        let text = content_text(item);
                        if text.is_empty() {
                        } else if item.get("phase").and_then(Value::as_str) == Some("commentary") {
                            commentary = Some(text);
                        } else {
                            d.last_agent_message = Some(text);
                            commentary = None;
                        }
                    }
                    "FileChange" => {
                        if is_rejected(item) {
                            continue;
                        }
                        let changes = item.get("changes").and_then(Value::as_object);
                        activity.tools.push("FileChange".to_string());
                        activity.edits += changes.map_or(0, |c| c.len() as u32);
                        for path in changes.into_iter().flat_map(|c| c.keys()) {
                            let path = PathBuf::from(path);
                            let path = match &d.launch_dir {
                                Some(cwd) if path.is_relative() => cwd.join(path),
                                _ => path,
                            };
                            d.edits.push(Edit { path, at });
                        }
                    }
                    "CommandExecution" => {
                        let exit_code = item
                            .get("exit_code")
                            .and_then(Value::as_i64)
                            .and_then(|c| i32::try_from(c).ok());
                        let output = item
                            .get("aggregated_output")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let mut tail = output_tail(output, 3);
                        if tail.is_empty()
                            && item.get("status").and_then(Value::as_str) == Some("declined")
                        {
                            tail = "(declined)".to_string();
                        }
                        let error = is_rejected(item) || exit_code.is_some_and(|c| c != 0);
                        activity.tools.push("CommandExecution".to_string());
                        activity.failed_commands += u32::from(error);
                        d.commands.push(Command {
                            cmd: command_line(item.get("command").unwrap_or(&Value::Null)),
                            output_tail: tail,
                            error,
                            exit_code,
                            no_result: false,
                        });
                    }
                    other if OTHER_ITEMS.contains(&other) => {
                        if !matches!(other, "Reasoning" | "ContextCompaction" | "Error") {
                            activity.tools.push(other.to_string());
                        }
                    }
                    other => warn_once(&mut warnings, format!("unknown item type `{other}`")),
                }
            }
            ("compacted", _) => {
                if let Some(summary) = str_field(payload, "message") {
                    d.harness_summary = vec![summary];
                    d.harness_summary_note =
                        Some("written when the context was compacted".to_string());
                }
            }
            ("response_item", "function_call" | "local_shell_call") => legacy += 1,
            _ => {} // repeated turns, usage records, world state, and new housekeeping lines
        }
    }

    if d.last_agent_message.is_none() {
        d.last_agent_message = commentary;
    }
    let mut parser_warnings = format_warnings(warnings);
    if items == 0 {
        parser_warnings.push(if legacy > 0 {
            "older Codex log layout: commands and edits not read".to_string()
        } else {
            "no completed items".to_string()
        });
    }
    if malformed > 0 {
        parser_warnings.push(format!("{malformed} malformed line(s) skipped"));
    }
    d.parser_warnings = parser_warnings;
    Ok(d)
}

/// `rollout-*.jsonl` files under `sessions/YYYY/MM/DD`.
fn collect_rollouts(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                collect_rollouts(&path, depth - 1, out);
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
        {
            out.push(path);
        }
    }
}

/// The session id is the UUID at the end of `rollout-<timestamp>-<uuid>.jsonl`.
fn session_id(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy();
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    (id.chars().filter(|c| *c == '-').count() == 4).then(|| id.to_string())
}

/// Thread names by session id; later entries (renames) win.
fn read_titles(index: &Path) -> HashMap<String, String> {
    let Ok(text) = fs::read_to_string(index) else {
        return HashMap::new();
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| Some((str_field(&v, "id")?, str_field(&v, "thread_name")?)))
        .collect()
}

/// `cwd` from the `session_meta` first line.
fn meta_cwd(path: &Path) -> Option<PathBuf> {
    let file = fs::File::open(path).ok()?;
    let first = BufReader::new(file).split(b'\n').next()?.ok()?;
    let v: Value = serde_json::from_slice(&first).ok()?;
    (v.get("type")?.as_str()? == "session_meta")
        .then(|| str_field(v.get("payload")?, "cwd").map(PathBuf::from))?
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Text blocks of a message item, joined.
fn content_text(item: &Value) -> String {
    item.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// `["/bin/zsh", "-lc", "npm test"]` → `npm test`; a plain string is kept as is.
fn command_line(command: &Value) -> String {
    match command {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let parts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
            match parts.as_slice() {
                [shell, flag, script]
                    if flag.starts_with('-') && flag.contains('c') && is_shell(shell) =>
                {
                    script.to_string()
                }
                _ => parts.join(" "),
            }
        }
        _ => String::new(),
    }
}

fn is_shell(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(name, "sh" | "bash" | "zsh" | "fish" | "dash")
}

/// Commands and patches the user declined or that failed to apply.
fn is_rejected(item: &Value) -> bool {
    matches!(
        item.get("status").and_then(Value::as_str),
        Some("failed" | "declined" | "rejected")
    )
}

/// The busier of the primary and secondary windows.
fn rate_limit(rl: &Value) -> Option<RateLimit> {
    let window = ["primary", "secondary"]
        .iter()
        .filter_map(|k| rl.get(*k).filter(|w| w.is_object()))
        .max_by(|a, b| {
            let pct = |w: &Value| w.get("used_percent").and_then(Value::as_f64).unwrap_or(0.0);
            pct(a).total_cmp(&pct(b))
        })?;
    Some(RateLimit {
        used_percent: window
            .get("used_percent")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        resets_at: window.get("resets_at").and_then(Value::as_u64),
        reached: rl
            .get("rate_limit_reached_type")
            .is_some_and(|r| !r.is_null()),
        plan: str_field(rl, "plan_type"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn helpers() {
        assert_eq!(
            command_line(&json!(["/bin/zsh", "-lc", "npm test"])),
            "npm test"
        );
        assert_eq!(command_line(&json!(["bash", "-c", "ls"])), "ls");
        assert_eq!(command_line(&json!(["git", "status"])), "git status");
        assert_eq!(command_line(&json!("cargo test")), "cargo test");

        let p = Path::new(
            "/x/2026/12/10/rollout-2026-12-10T19-26-27-01a262ec-5c55-7070-842b-2ce3041f0f7e.jsonl",
        );
        assert_eq!(
            session_id(p).as_deref(),
            Some("01a262ec-5c55-7070-842b-2ce3041f0f7e")
        );

        let rl = rate_limit(&json!({
            "primary": {"used_percent": 12.0, "resets_at": 100},
            "secondary": {"used_percent": 81.5, "resets_at": 200},
            "plan_type": "plus",
            "rate_limit_reached_type": null
        }))
        .unwrap();
        assert_eq!(
            (rl.used_percent, rl.resets_at, rl.reached),
            (81.5, Some(200), false)
        );
        assert_eq!(rl.plan.as_deref(), Some("plus"));
        assert!(rate_limit(&json!({"primary": null, "secondary": null})).is_none());
    }
}
