//! Antigravity sessions (the app and the VS Code extension share this storage):
//! `~/.gemini/antigravity/brain/<conversation-id>/`, holding
//! `.system_generated/logs/transcript_full.jsonl` (or `transcript.jsonl`) plus the agent's
//! markdown artifacts (`task.md`, `implementation_plan.md`, named plans). Titles live in
//! `annotations/<conversation-id>.pbtxt`. `~/.gemini/antigravity-ide` keeps older copies of
//! some conversations under the same ids; the newest copy wins.
//!
//! Transcript steps: `USER_INPUT` (your message, inside `<USER_REQUEST>`), `PLANNER_RESPONSE`
//! (model text and `tool_calls`), and `GENERIC` (tool results, one per call, in call order).
//! Tool calls carry no ids, so results are matched by position within a turn.

use super::{
    file_mentions, format_warnings, modified_secs, output_tail, unix_secs, warn_once,
    SessionAdapter,
};
use crate::handoff::digest::{
    parse_utc_timestamp, split_effort, Command, Edit, Msg, SessionDigest, SessionRef, TurnRecord,
};
use crate::model::Harness;
use anyhow::{Context, Result};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

/// Storage roots under `~/.gemini`, newest layout first.
const ROOTS: [&str; 2] = ["antigravity", "antigravity-ide"];

/// Edit tools, current and older names, with the argument holding the file path.
const EDIT_TOOLS: [(&str, &str); 5] = [
    ("write_file", "Path"),
    ("edit_file", "Path"),
    ("write_to_file", "TargetFile"),
    ("replace_file_content", "TargetFile"),
    ("multi_replace_file_content", "TargetFile"),
];

/// Tools that neither edit files nor run commands. Anything else (besides MCP tools) is
/// reported as a parser warning, so a new edit tool doesn't go unnoticed.
const OTHER_TOOLS: &[&str] = &[
    "read_file",
    "view_file",
    "view_file_outline",
    "list_dir",
    "grep_search",
    "find_by_name",
    "codebase_search",
    "search_web",
    "read_url_content",
    "update_focus",
    "update_steps",
    "manage_task",
    "task_boundary",
    "schedule",
    "invoke_subagent",
    "define_subagent",
    "browser_subagent",
    "send_message",
    "notify_user",
    "ask_question",
    "command_status",
    "send_command_input",
    "read_terminal",
    "generate_image",
    "call_mcp_tool",
    "webview_browser",
    "enter_plan_mode",
    "exit_plan_mode",
    "list_plugin_accounts",
    "search_marketplace",
];

/// Artifacts shown first, in this order; other markdown artifacts follow, newest first.
const PREFERRED_ARTIFACTS: [&str; 2] = ["task.md", "implementation_plan.md"];
/// Lines kept from each artifact.
const ARTIFACT_LINES: usize = 25;
/// At most this many artifacts go into the handoff.
const MAX_ARTIFACTS: usize = 3;

pub struct AntigravityAdapter;

impl AntigravityAdapter {
    /// The transcript of a conversation folder, if it has one (older ones only keep artifacts).
    fn transcript(dir: &Path) -> Option<PathBuf> {
        let logs = dir.join(".system_generated").join("logs");
        ["transcript_full.jsonl", "transcript.jsonl"]
            .iter()
            .map(|f| logs.join(f))
            .find(|p| p.is_file())
    }
}

impl SessionAdapter for AntigravityAdapter {
    fn harness(&self) -> Harness {
        Harness::Antigravity
    }

    fn discover(&self, home: &Path, since: SystemTime) -> Result<Vec<SessionRef>> {
        let since = unix_secs(since);
        let mut by_id: HashMap<String, SessionRef> = HashMap::new();
        for root in ROOTS {
            let root = home.join(".gemini").join(root);
            let Ok(dirs) = fs::read_dir(root.join("brain")) else {
                continue;
            };
            for dir in dirs.flatten() {
                let dir = dir.path();
                let Some(id) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                if !dir.is_dir() || !looks_like_conversation_id(&id) {
                    continue; // e.g. tempmediaStorage
                }
                let transcript = Self::transcript(&dir);
                let has_artifacts = !artifact_files(&dir).is_empty();
                if transcript.is_none() && !has_artifacts {
                    continue;
                }
                let title = read_title(&root, &id);
                if title.is_none() && transcript.as_deref().is_some_and(is_subagent) {
                    continue;
                }
                let path = transcript.unwrap_or_else(|| dir.clone());
                let Some(modified) = newest_mtime(&dir, &path) else {
                    continue;
                };
                if modified < since {
                    continue;
                }
                let session = SessionRef {
                    harness: Harness::Antigravity,
                    id: id.clone(),
                    path,
                    modified,
                    title,
                    hint_dir: None, // only the app's SQLite index records the workspace
                };
                match by_id.get(&id) {
                    Some(existing) if existing.modified >= session.modified => {}
                    _ => {
                        by_id.insert(id, session);
                    }
                }
            }
        }
        Ok(by_id.into_values().collect())
    }

    /// Antigravity's workspace is often a parent folder, so this checks whether the
    /// transcript (or, for older conversations, an artifact) mentions paths in the project.
    fn touches(&self, session: &SessionRef, project: &Path) -> bool {
        if session.path.is_file() {
            return file_mentions(&session.path, project);
        }
        artifact_files(&session.path)
            .iter()
            .any(|f| file_mentions(f, project))
    }

    fn digest(&self, session: &SessionRef) -> Result<SessionDigest> {
        let dir = conversation_dir(&session.path);
        let mut d = if session.path.is_file() {
            let file = fs::File::open(&session.path)
                .with_context(|| format!("Failed to open {}", session.path.display()))?;
            parse(BufReader::new(file), &session.id)?
        } else {
            let mut d = SessionDigest::new(Harness::Antigravity, &session.id);
            d.parser_warnings
                .push("no transcript (older conversation): artifacts only".to_string());
            d
        };
        d.title = session.title.clone();
        d.harness_summary = artifact_summaries(&dir);
        if !d.harness_summary.is_empty() {
            d.harness_summary_note = Some("the agent's own artifacts".to_string());
        }
        Ok(d)
    }
}

/// Parses an Antigravity transcript. Public for fixture tests.
pub fn parse(reader: impl BufRead, session_id: &str) -> Result<SessionDigest> {
    let mut d = SessionDigest::new(Harness::Antigravity, session_id);
    let mut warnings = Vec::new();
    let mut malformed = 0usize;
    // One slot per tool call of the current turn: `Some(index)` for a command awaiting its result.
    let mut queue: VecDeque<Option<usize>> = VecDeque::new();
    let mut steps = 0usize;

    for line in reader.split(b'\n') {
        let line = line.context("Failed to read transcript")?;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            malformed += 1;
            continue;
        };
        steps += 1;
        let at = v
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(parse_utc_timestamp);
        let content = v.get("content").and_then(Value::as_str).unwrap_or("");

        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "USER_INPUT" => {
                queue.clear(); // results never cross a new message
                if let Some(text) = user_request(content) {
                    d.user_messages.push(Msg { text, at });
                }
            }
            "PLANNER_RESPONSE" => {
                queue.clear();
                if let Some(model) = v
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                {
                    d.model = Some(model.to_string());
                }
                let input = v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                // The model id carries the effort level as a suffix: `gemini-4-neon-high`.
                let (model, effort) = match v.get("model").and_then(Value::as_str) {
                    Some(m) if !m.is_empty() => {
                        let (base, effort) = split_effort(m);
                        (Some(base), effort)
                    }
                    _ => (None, None),
                };
                let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
                let mut turn = TurnRecord {
                    at,
                    model,
                    effort,
                    input, // uncached only; no cache-write field is recorded
                    cache_read: n("cache_read_tokens"),
                    output: n("output_tokens"),
                    ..TurnRecord::default()
                };
                if input > 0 {
                    let cached = v
                        .get("cache_read_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    d.context_tokens = Some(input + cached);
                }
                if !content.trim().is_empty() {
                    d.last_agent_message = Some(content.trim().to_string());
                }
                for call in v
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = call.get("args").unwrap_or(&Value::Null);
                    turn.tools.push(name.to_string());
                    if let Some((_, key)) = EDIT_TOOLS.iter().find(|(tool, _)| *tool == name) {
                        turn.edits += 1;
                        if let Some(p) = arg_str(args, key) {
                            d.edits.push(Edit {
                                path: PathBuf::from(p),
                                at,
                            });
                        }
                        queue.push_back(None);
                    } else if name == "run_command" {
                        queue.push_back(Some(d.commands.len()));
                        d.commands.push(Command {
                            cmd: arg_str(args, "CommandLine").unwrap_or_default(),
                            output_tail: String::new(),
                            exit_code: None,
                            error: false,
                            no_result: true,
                        });
                    } else {
                        if !name.starts_with("mcp_") && !OTHER_TOOLS.contains(&name) {
                            warn_once(&mut warnings, format!("unknown tool `{name}`"));
                        }
                        queue.push_back(None);
                    }
                }
                d.turns.push(turn);
            }
            "GENERIC" => {
                if let Some(Some(idx)) = queue.pop_front() {
                    let cmd = &mut d.commands[idx];
                    cmd.exit_code = exit_code(content);
                    let failed = v.get("error").is_some_and(|e| !e.is_null() && e != "");
                    cmd.error = failed || cmd.exit_code.is_some_and(|c| c != 0);
                    if cmd.error {
                        if let Some(turn) = d.turns.last_mut() {
                            turn.failed_commands += 1;
                        }
                    }
                    let output = content
                        .split_once("Command output:")
                        .map_or(content, |(_, o)| o);
                    cmd.output_tail = output_tail(&strip_timing(output), 3);
                    cmd.no_result = false;
                }
            }
            "SYSTEM_MESSAGE" | "CHECKPOINT" | "ERROR_MESSAGE" => {}
            other => warn_once(&mut warnings, format!("unknown step type `{other}`")),
        }
    }

    let mut parser_warnings = format_warnings(warnings);
    if steps == 0 {
        parser_warnings.push("empty transcript".to_string());
    }
    if malformed > 0 {
        parser_warnings.push(format!("{malformed} malformed line(s) skipped"));
    }
    d.parser_warnings = parser_warnings;
    Ok(d)
}

/// Conversation ids are UUIDs; this skips helper folders such as `tempmediaStorage`.
fn looks_like_conversation_id(name: &str) -> bool {
    name.len() == 36 && name.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// `<root>/brain/<id>` for a transcript path or the folder itself.
fn conversation_dir(path: &Path) -> PathBuf {
    if path.is_dir() {
        return path.to_path_buf();
    }
    // <dir>/.system_generated/logs/transcript*.jsonl
    path.ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.to_path_buf())
}

/// Newest modified time among the transcript and the artifacts.
fn newest_mtime(dir: &Path, transcript_or_dir: &Path) -> Option<u64> {
    std::iter::once(transcript_or_dir.to_path_buf())
        .chain(artifact_files(dir))
        .filter_map(|p| modified_secs(&p))
        .max()
}

/// Subagent conversations start with a system message and never hold a message from you.
fn is_subagent(transcript: &Path) -> bool {
    let Ok(file) = fs::File::open(transcript) else {
        return false;
    };
    let first = BufReader::new(file)
        .split(b'\n')
        .map_while(|l| l.ok())
        .find(|l| !l.iter().all(u8::is_ascii_whitespace));
    let Some(first) = first else {
        return false;
    };
    serde_json::from_slice::<Value>(&first)
        .ok()
        .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_string))
        .is_some_and(|t| t != "USER_INPUT")
}

/// `title:"..."` from `annotations/<id>.pbtxt` (protobuf text format).
fn read_title(root: &Path, id: &str) -> Option<String> {
    static TITLE: OnceLock<Regex> = OnceLock::new();
    let re =
        TITLE.get_or_init(|| Regex::new(r#"title:"((?:[^"\\]|\\.)*)""#).expect("valid pattern"));
    let text = fs::read_to_string(root.join("annotations").join(format!("{id}.pbtxt"))).ok()?;
    let raw = re.captures(&text)?.get(1)?.as_str();
    let title = raw.replace("\\\"", "\"").replace("\\\\", "\\");
    (!title.trim().is_empty()).then_some(title)
}

/// Markdown artifacts at the top of a conversation folder.
fn artifact_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect()
}

/// The agent's planning artifacts, trimmed: preferred names first, then newest. `walkthrough.md`
/// only when nothing else exists.
fn artifact_summaries(dir: &Path) -> Vec<String> {
    let mut files = artifact_files(dir);
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if files.len() > 1 {
        files.retain(|p| name(p) != "walkthrough.md");
    }
    files.sort_by_key(|p| {
        let n = name(p);
        let rank = PREFERRED_ARTIFACTS
            .iter()
            .position(|w| *w == n)
            .unwrap_or(PREFERRED_ARTIFACTS.len());
        (rank, std::cmp::Reverse(modified_secs(p).unwrap_or(0)))
    });
    files
        .iter()
        .take(MAX_ARTIFACTS)
        .filter_map(|p| {
            let text = fs::read_to_string(p).ok()?;
            let body: Vec<&str> = text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(ARTIFACT_LINES)
                .collect();
            (!body.is_empty()).then(|| format!("`{}`: {}", name(p), body.join("\n")))
        })
        .collect()
}

/// The text inside `<USER_REQUEST>`; inputs without one (settings changes) are skipped.
fn user_request(content: &str) -> Option<String> {
    static REQUEST: OnceLock<Regex> = OnceLock::new();
    let re = REQUEST.get_or_init(|| {
        Regex::new(r"(?s)<USER_REQUEST>(.*?)</USER_REQUEST>").expect("valid pattern")
    });
    let text = match re.captures(content) {
        Some(c) => c.get(1).map_or("", |m| m.as_str()).trim().to_string(),
        None if !content.trim_start().starts_with('<') => content.trim().to_string(),
        None => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// Tool arguments are sometimes JSON-encoded strings (`"\"/path\""`); this unwraps both forms.
fn arg_str(args: &Value, key: &str) -> Option<String> {
    let raw = args.get(key)?.as_str()?;
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(inner)) => Some(inner),
        _ => Some(raw.to_string()),
    }
}

/// `Command exited with code 101.`
fn exit_code(content: &str) -> Option<i32> {
    static EXIT: OnceLock<Regex> = OnceLock::new();
    let re =
        EXIT.get_or_init(|| Regex::new(r"(?i)exited with code (-?\d+)").expect("valid pattern"));
    re.captures(content)?.get(1)?.as_str().parse().ok()
}

/// Drops the `Created At:` / `Completed At:` lines every result starts with.
fn strip_timing(output: &str) -> String {
    output
        .lines()
        .filter(|l| !l.starts_with("Created At:") && !l.starts_with("Completed At:"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(
            user_request("<USER_REQUEST>\n fix it \n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"),
            Some("fix it".to_string())
        );
        assert_eq!(
            user_request("<USER_SETTINGS_CHANGE>x</USER_SETTINGS_CHANGE>"),
            None
        );
        assert_eq!(user_request("plain text"), Some("plain text".to_string()));

        let args = serde_json::json!({"Path": "\"/a/b.rs\"", "TargetFile": "/c.rs"});
        assert_eq!(arg_str(&args, "Path").as_deref(), Some("/a/b.rs"));
        assert_eq!(arg_str(&args, "TargetFile").as_deref(), Some("/c.rs"));

        assert_eq!(exit_code("Command exited with code 101.\n"), Some(101));
        assert_eq!(exit_code("still running"), None);
        assert!(looks_like_conversation_id(
            "5644f032-0334-4b2a-a0ef-2304b2245a5a"
        ));
        assert!(!looks_like_conversation_id("tempmediaStorage"));
    }
}
