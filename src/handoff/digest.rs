//! Normalized model every harness adapter produces. Rendering and project inference only ever
//! see these types, so adding a harness never touches the output code.

use crate::model::Harness;
use serde::Serialize;
use std::path::PathBuf;

/// Cheap description of a session found on disk, before its log is parsed.
#[derive(Debug, Clone, Serialize)]
pub struct SessionRef {
    pub harness: Harness,
    pub id: String,
    /// Log file (or database) the session lives in.
    pub path: PathBuf,
    /// Last modified time, in Unix seconds.
    pub modified: u64,
    pub title: Option<String>,
    /// Folder the harness recorded for the session (launch folder or workspace), if any.
    pub hint_dir: Option<PathBuf>,
}

/// One message typed by the user.
#[derive(Debug, Clone, Serialize)]
pub struct Msg {
    pub text: String,
    /// Unix seconds, when the log records it.
    pub at: Option<u64>,
}

/// One file edit made by the agent, in the order it happened.
#[derive(Debug, Clone, Serialize)]
pub struct Edit {
    pub path: PathBuf,
    pub at: Option<u64>,
}

/// One shell command the agent ran, with the end of its output.
#[derive(Debug, Clone, Serialize)]
pub struct Command {
    pub cmd: String,
    pub output_tail: String,
    pub exit_code: Option<i32>,
    /// True when the command failed (non-zero exit, rejected, or the tool reported an error).
    pub error: bool,
}

/// Rate-limit state, where the harness records it (Codex today).
#[derive(Debug, Clone, Serialize)]
pub struct RateLimit {
    pub used_percent: f64,
    /// Unix seconds when the limit resets.
    pub resets_at: Option<u64>,
    /// True when the harness says the limit has been reached.
    pub reached: bool,
    pub plan: Option<String>,
}

/// Everything a handoff needs from one session, whatever harness it came from.
#[derive(Debug, Clone, Serialize)]
pub struct SessionDigest {
    pub harness: Harness,
    pub session_id: String,
    pub title: Option<String>,
    pub launch_dir: Option<PathBuf>,
    pub branch: Option<String>,
    pub model: Option<String>,
    /// Harness version string, recorded for debugging parser breakage.
    pub harness_version: Option<String>,
    pub context_tokens: Option<u64>,
    pub context_limit: Option<u64>,
    pub rate_limit: Option<RateLimit>,
    pub user_messages: Vec<Msg>,
    pub edits: Vec<Edit>,
    pub commands: Vec<Command>,
    pub last_agent_message: Option<String>,
    /// The harness's own summaries: Claude compaction sections, Antigravity `task.md`, and so on.
    pub harness_summary: Vec<String>,
    /// Unknown event or tool types met while parsing. Never fatal.
    pub parser_warnings: Vec<String>,
}

impl SessionDigest {
    pub fn new(harness: Harness, session_id: impl Into<String>) -> Self {
        Self {
            harness,
            session_id: session_id.into(),
            title: None,
            launch_dir: None,
            branch: None,
            model: None,
            harness_version: None,
            context_tokens: None,
            context_limit: None,
            rate_limit: None,
            user_messages: Vec::new(),
            edits: Vec::new(),
            commands: Vec::new(),
            last_agent_message: None,
            harness_summary: Vec::new(),
            parser_warnings: Vec::new(),
        }
    }
}
