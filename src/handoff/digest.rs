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
    /// True when the log holds no result for it (interrupted, or still running at the end).
    pub no_result: bool,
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

/// One model response: what it cost in tokens and what it did. Feeds `samekit optimize`
/// (per-task token use), not the handoff output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TurnRecord {
    /// Unix seconds, when the log records it.
    pub at: Option<u64>,
    /// Model id without any effort suffix, e.g. `claude-opus-5-5`, `gemini-4-neon`.
    pub model: Option<String>,
    /// Effort level in use for this response, when the log records it.
    pub effort: Option<String>,
    /// Input tokens read without the cache.
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    /// Output tokens, reasoning included where the harness counts it there.
    pub output: u64,
    /// Tools the response called, in order.
    pub tools: Vec<String>,
    /// Files edited by this response's tool calls.
    pub edits: u32,
    /// Commands from this response that failed.
    pub failed_commands: u32,
    /// True for a subagent's response rather than the main chat's.
    pub subagent: bool,
}

impl TurnRecord {
    /// Everything the model read for this response: uncached, cache writes and cache reads.
    pub fn context(&self) -> u64 {
        self.input + self.cache_write + self.cache_read
    }
}

/// Splits a trailing effort level off a model id: `gemini-4-neon-high` becomes
/// (`gemini-4-neon`, `high`). Ids without a known suffix come back unchanged.
pub fn split_effort(model: &str) -> (String, Option<String>) {
    const LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
    match model.rsplit_once('-') {
        Some((base, level)) if !base.is_empty() && LEVELS.contains(&level) => {
            (base.to_string(), Some(level.to_string()))
        }
        _ => (model.to_string(), None),
    }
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
    /// True when `context_limit` comes from the model table, not from the log.
    pub context_limit_estimated: bool,
    pub rate_limit: Option<RateLimit>,
    pub user_messages: Vec<Msg>,
    pub edits: Vec<Edit>,
    pub commands: Vec<Command>,
    pub last_agent_message: Option<String>,
    /// The harness's own summaries: Claude compaction sections, Antigravity `task.md`, and so on.
    pub harness_summary: Vec<String>,
    /// How current that summary is, e.g. `written 6 messages before the end`.
    pub harness_summary_note: Option<String>,
    /// Unknown event or tool types met while parsing. Never fatal.
    pub parser_warnings: Vec<String>,
    /// One record per model response, in order. Empty where the harness records no usage.
    pub turns: Vec<TurnRecord>,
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
            context_limit_estimated: false,
            rate_limit: None,
            user_messages: Vec::new(),
            edits: Vec::new(),
            commands: Vec::new(),
            last_agent_message: None,
            harness_summary: Vec::new(),
            harness_summary_note: None,
            parser_warnings: Vec::new(),
            turns: Vec::new(),
        }
    }
}

/// Parses an RFC 3339 UTC timestamp such as `2026-12-12T15:33:07.123Z` into Unix seconds.
/// Returns `None` for anything else; timestamps are only used for ordering and display.
pub fn parse_utc_timestamp(s: &str) -> Option<u64> {
    let s = s.trim();
    let (date, rest) = s.split_once('T')?;
    let mut d = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let time = rest.trim_end_matches('Z');
    let time = time.split(['+', '.']).next()?;
    let mut t = time.splitn(3, ':').map(|p| p.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss;
    u64::try_from(secs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timestamps() {
        assert_eq!(parse_utc_timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_utc_timestamp("2026-12-12T21:05:00.123Z"),
            Some(1_797_109_500)
        );
        assert_eq!(
            parse_utc_timestamp("2000-02-29T00:00:00Z"),
            Some(951_782_400)
        );
        assert_eq!(parse_utc_timestamp("not a date"), None);
    }

    #[test]
    fn splits_effort_suffixes() {
        assert_eq!(
            split_effort("gemini-4-neon-high"),
            ("gemini-4-neon".to_string(), Some("high".to_string()))
        );
        assert_eq!(
            split_effort("claude-opus-5-5-medium"),
            ("claude-opus-5-5".to_string(), Some("medium".to_string()))
        );
        assert_eq!(
            split_effort("gemini-4-hydrogen-xhigh").1.as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            split_effort("claude-opus-5-5"),
            ("claude-opus-5-5".to_string(), None)
        );
        assert_eq!(split_effort("gemini-pro-orchestrator-neon").1, None);
        assert_eq!(split_effort("high"), ("high".to_string(), None));
    }
}
