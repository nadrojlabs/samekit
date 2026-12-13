//! Grok Build (formerly Cursor) chats, stored in one SQLite database:
//! `~/Library/Application Support/Cursor/User/globalStorage/state.vscdb` on macOS,
//! `~/.config/Cursor/User/globalStorage/state.vscdb` on Linux.
//!
//! - `composerHeaders`: one row per chat (`composerId`, `lastUpdatedAt` in ms, `isSubagent`,
//!   `isArchived`) with a JSON `value` holding the title and the workspace folder.
//! - `cursorDiskKV`: `composerData:<id>` (context used and limit, model) and
//!   `bubbleId:<id>:<bubble>` (one message each: `type` 1 is yours, 2 is the agent's, with
//!   tool calls in `toolFormerData`).
//!
//! The database is opened read-only; Grok Build may be running and writing to it.

use super::{format_warnings, output_tail, warn_once, SessionAdapter};
use crate::handoff::digest::{
    parse_utc_timestamp, Command, Edit, Msg, SessionDigest, SessionRef, TurnRecord,
};
use crate::model::Harness;
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Where Grok Build keeps its data, relative to home: macOS first, then Linux.
const DB_LOCATIONS: [&str; 2] = [
    "Library/Application Support/Cursor/User/globalStorage/state.vscdb",
    ".config/Cursor/User/globalStorage/state.vscdb",
];

/// Edit tools other than the `edit_file*` family.
const EDIT_TOOLS: &[&str] = &["write", "search_replace", "create_file", "delete_file"];

/// Tools that neither edit files nor run commands. Anything else (besides MCP tools) is
/// reported as a parser warning, so a new edit tool doesn't go unnoticed.
const OTHER_TOOLS: &[&str] = &[
    "read_file",
    "read_file_v2",
    "list_dir",
    "list_dir_v2",
    "grep",
    "grep_search",
    "codebase_search",
    "semantic_search_full",
    "file_search",
    "glob_file_search",
    "todo_write",
    "web_search",
    "fetch_rules",
    "read_lints",
    "get_mcp_tools",
    "create_plan",
    "ask_question",
    "task",
];

pub struct GrokAdapter;

impl GrokAdapter {
    fn database(home: &Path) -> Option<PathBuf> {
        DB_LOCATIONS
            .iter()
            .map(|p| home.join(p))
            .find(|p| p.is_file())
    }
}

impl SessionAdapter for GrokAdapter {
    fn harness(&self) -> Harness {
        Harness::Cursor
    }

    fn discover(&self, home: &Path, since: SystemTime) -> Result<Vec<SessionRef>> {
        let Some(db) = Self::database(home) else {
            return Ok(Vec::new()); // Grok Build not used on this machine
        };
        let since_ms = since
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let con = open(&db)?;
        let mut stmt = con.prepare(
            "SELECT composerId, lastUpdatedAt, value FROM composerHeaders \
             WHERE isSubagent IS NOT 1 AND isArchived IS NOT 1 AND lastUpdatedAt >= ?1",
        )?;
        let rows = stmt.query_map([since_ms], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut sessions = Vec::new();
        for row in rows {
            let (id, updated_ms, value) = row?;
            let header: Value = value
                .as_deref()
                .and_then(|v| serde_json::from_str(v).ok())
                .unwrap_or(Value::Null);
            if header.get("isDraft").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            sessions.push(SessionRef {
                harness: Harness::Cursor,
                title: header
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|n| !n.trim().is_empty())
                    .map(str::to_string),
                hint_dir: workspace_dir(&header),
                id,
                path: db.clone(),
                modified: (updated_ms / 1000).max(0) as u64,
            });
        }
        Ok(sessions)
    }

    /// The chat's workspace folder, or any message mentioning a path in the project.
    fn touches(&self, session: &SessionRef, project: &Path) -> bool {
        if session
            .hint_dir
            .as_deref()
            .is_some_and(|d| d.starts_with(project))
        {
            return true;
        }
        let Ok(con) = open(&session.path) else {
            return false;
        };
        let (from, to) = bubble_range(&session.id);
        con.query_row(
            "SELECT EXISTS(SELECT 1 FROM cursorDiskKV WHERE key >= ?1 AND key < ?2 \
             AND instr(CAST(value AS TEXT), ?3) > 0)",
            [from, to, format!("{}/", project.display())],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    }

    fn digest(&self, session: &SessionRef) -> Result<SessionDigest> {
        let con = open(&session.path)?;
        let data: Value = con
            .query_row(
                "SELECT CAST(value AS TEXT) FROM cursorDiskKV WHERE key = ?1",
                [format!("composerData:{}", session.id)],
                |r| r.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or(Value::Null);
        let (from, to) = bubble_range(&session.id);
        let mut stmt = con
            .prepare("SELECT CAST(value AS TEXT) FROM cursorDiskKV WHERE key >= ?1 AND key < ?2")?;
        let bubbles: Vec<String> = stmt
            .query_map([from, to], |r| r.get::<_, Option<String>>(0))?
            .filter_map(|r| r.ok().flatten())
            .collect();
        let mut d = parse(&session.id, &data, &bubbles, session.hint_dir.as_deref());
        d.title = session.title.clone();
        Ok(d)
    }
}

/// Builds a digest from a chat's `composerData` and its bubbles (JSON text, any order).
/// Public for fixture tests.
pub fn parse(
    session_id: &str,
    data: &Value,
    bubbles: &[String],
    workspace: Option<&Path>,
) -> SessionDigest {
    let mut d = SessionDigest::new(Harness::Cursor, session_id);
    d.launch_dir = workspace.map(Path::to_path_buf);
    d.context_tokens = data.get("contextTokensUsed").and_then(Value::as_u64);
    d.context_limit = data.get("contextTokenLimit").and_then(Value::as_u64);
    d.model = data
        .pointer("/modelConfig/modelName")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty() && *m != "default")
        .map(str::to_string);

    let mut warnings = Vec::new();
    let mut malformed = 0usize;
    let mut parsed: Vec<Value> = bubbles
        .iter()
        .filter_map(|b| match serde_json::from_str::<Value>(b) {
            Ok(v) => Some(v),
            Err(_) => {
                malformed += 1;
                None
            }
        })
        .collect();
    // ISO 8601 timestamps in UTC sort as strings.
    parsed.sort_by(|a, b| created(a).cmp(created(b)));

    for b in &parsed {
        let at = parse_utc_timestamp(created(b));
        let text = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
        let tokens = |k: &str| {
            b.pointer(&format!("/tokenCount/{k}"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        if b.get("type").and_then(Value::as_i64) == Some(1) {
            // One record per message you send; the agent's replies add to it. Grok Build
            // stores the model per message, so a mid-chat switch shows here.
            d.turns.push(TurnRecord {
                at,
                model: b
                    .pointer("/modelInfo/modelName")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty() && *m != "default")
                    .map(str::to_string)
                    .or_else(|| d.model.clone()),
                input: tokens("inputTokens"),
                output: tokens("outputTokens"),
                ..TurnRecord::default()
            });
            if !text.is_empty() {
                d.user_messages.push(Msg {
                    text: text.to_string(),
                    at,
                });
            }
            if let Some(m) = b
                .pointer("/modelInfo/modelName")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty() && *m != "default")
            {
                d.model = Some(m.to_string());
            }
            continue;
        }
        let tool = json_value(b.get("toolFormerData"));
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
        if let Some(turn) = d.turns.last_mut() {
            turn.input += tokens("inputTokens");
            turn.output += tokens("outputTokens");
            if !name.is_empty() {
                turn.tools.push(name.to_string());
            }
        }
        if name.is_empty() {
            if !text.is_empty() {
                d.last_agent_message = Some(text.to_string());
            }
            continue;
        }
        let params = json_value(tool.get("params"));
        let result = json_value(tool.get("result"));
        if name.starts_with("edit_file") || EDIT_TOOLS.contains(&name) {
            let path = ["relativeWorkspacePath", "path", "file_path", "targetFile"]
                .iter()
                .find_map(|k| params.get(*k).and_then(Value::as_str));
            if let Some(path) = path {
                let path = PathBuf::from(path);
                let path = match workspace {
                    Some(ws) if path.is_relative() => ws.join(path),
                    _ => path,
                };
                d.edits.push(Edit { path, at });
                if let Some(turn) = d.turns.last_mut() {
                    turn.edits += 1;
                }
            }
        } else if name.starts_with("run_terminal_command") {
            let output = result.get("output").and_then(Value::as_str).unwrap_or("");
            let exit_code = result
                .get("exitCode")
                .and_then(Value::as_i64)
                .and_then(|c| i32::try_from(c).ok());
            let rejected = result.get("rejected").and_then(Value::as_bool) == Some(true);
            let mut tail = output_tail(output, 3);
            if tail.is_empty() && rejected {
                tail = "(declined)".to_string();
            }
            let error = tool.get("status").and_then(Value::as_str) == Some("error")
                || rejected
                || exit_code.is_some_and(|c| c != 0);
            if let (true, Some(turn)) = (error, d.turns.last_mut()) {
                turn.failed_commands += 1;
            }
            d.commands.push(Command {
                cmd: params
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                output_tail: tail,
                error,
                exit_code,
                no_result: tool.get("result").is_none_or(Value::is_null),
            });
        } else if !name.starts_with("mcp") && !OTHER_TOOLS.contains(&name) {
            warn_once(&mut warnings, format!("unknown tool `{name}`"));
        }
    }

    let mut parser_warnings = format_warnings(warnings);
    if parsed.is_empty() {
        parser_warnings.push("no messages stored for this chat".to_string());
    }
    if malformed > 0 {
        parser_warnings.push(format!("{malformed} malformed message(s) skipped"));
    }
    d.parser_warnings = parser_warnings;
    d
}

/// Read-only connection that waits briefly if Grok Build is mid-write.
fn open(db: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let con = Connection::open_with_flags(db, flags)
        .with_context(|| format!("Failed to open {} read-only", db.display()))?;
    con.busy_timeout(Duration::from_secs(2))?;
    Ok(con)
}

/// Key range covering `bubbleId:<id>:*` (`;` sorts right after `:`).
fn bubble_range(id: &str) -> (String, String) {
    (format!("bubbleId:{id}:"), format!("bubbleId:{id};"))
}

/// `workspaceIdentifier.uri.fsPath`; chats opened without a folder have none.
fn workspace_dir(header: &Value) -> Option<PathBuf> {
    header
        .pointer("/workspaceIdentifier/uri/fsPath")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

fn created(b: &Value) -> &str {
    b.get("createdAt").and_then(Value::as_str).unwrap_or("")
}

/// Tool fields are sometimes JSON objects and sometimes JSON-encoded strings.
fn json_value(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn helpers() {
        let (from, to) = bubble_range("abc");
        assert!(from.as_str() < "bubbleId:abc:zzz" && "bubbleId:abc:zzz" < to.as_str());
        assert!(!("bubbleId:abcd:1" >= from.as_str() && "bubbleId:abcd:1" < to.as_str()));
        assert_eq!(json_value(Some(&json!("{\"a\":1}"))), json!({"a": 1}));
        assert_eq!(json_value(Some(&json!({"a": 1}))), json!({"a": 1}));
        assert_eq!(
            workspace_dir(&json!({"workspaceIdentifier": {"uri": {"fsPath": "/w/app"}}})),
            Some(PathBuf::from("/w/app"))
        );
        assert_eq!(
            workspace_dir(&json!({"workspaceIdentifier": {"id": "empty-window"}})),
            None
        );
    }
}
