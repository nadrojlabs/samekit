//! Context-window sizes for logs that don't record them, and the early warnings the menu bar
//! shows before a harness runs out of context or rate limit.
//!
//! Codex and Grok Build write the window size into their logs. Claude Code and Antigravity
//! record only the model, so the window comes from a small table of model families.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

use super::adapters;
use super::digest::SessionDigest;
use crate::model::Harness;

/// Sessions changed within this window count as in use for warnings.
pub const ACTIVE: Duration = Duration::from_secs(3 * 60 * 60);
/// At most this many in-use sessions per harness are parsed for context warnings.
const MAX_ACTIVE_PER_HARNESS: usize = 5;
pub const DEFAULT_CONTEXT_WARN_PERCENT: u8 = 85;
pub const DEFAULT_RATE_LIMIT_WARN_PERCENT: u8 = 80;

/// The window of a model family, given the context already used. Returns `None` for models
/// not in the table. Context use above a family's standard window means the larger window
/// is on (Claude's 1M-token option).
pub fn model_window(model: &str, used: u64, claude_1m: bool) -> Option<u64> {
    let m = model.to_ascii_lowercase();
    let window = if m.contains("[1m]") {
        1_000_000
    } else if m.contains("claude") {
        if claude_1m {
            1_000_000
        } else {
            200_000
        }
    } else if m.starts_with("gemini") {
        1_048_576
    } else {
        return None;
    };
    match window {
        w if used <= w => Some(w),
        w if w < 1_000_000 => Some(1_000_000),
        _ => None,
    }
}

/// True when Claude Code's settings pick a 1M-token model, such as `opus[1m]`.
fn claude_uses_1m(home: &Path) -> bool {
    std::fs::read_to_string(home.join(".claude/settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("model")?.as_str().map(|m| m.contains("[1m]")))
        .unwrap_or(false)
}

/// Fills in `context_limit` from the model when the log didn't record it.
pub fn fill_context_limit(d: &mut SessionDigest, home: &Path) {
    if d.context_limit.is_some() {
        return;
    }
    let (Some(used), Some(model)) = (d.context_tokens, d.model.as_deref()) else {
        return;
    };
    let claude_1m = d.harness == Harness::Claude && claude_uses_1m(home);
    if let Some(w) = model_window(model, used, claude_1m) {
        d.context_limit = Some(w);
        d.context_limit_estimated = true;
    }
}

/// Warning thresholds, in percent (`machine.toml`: `handoff_context_warn_percent`,
/// `handoff_rate_limit_warn_percent`).
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    pub context: u8,
    pub rate_limit: u8,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            context: DEFAULT_CONTEXT_WARN_PERCENT,
            rate_limit: DEFAULT_RATE_LIMIT_WARN_PERCENT,
        }
    }
}

/// One harness session close to a limit (`samekit handoff --warnings`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LimitWarning {
    pub harness: String,
    pub harness_name: String,
    pub session_id: String,
    pub title: Option<String>,
    /// `context` or `rate_limit`.
    pub kind: String,
    pub percent: u64,
    /// True when the harness says the rate limit has been reached.
    pub reached: bool,
    pub resets_at: Option<u64>,
    pub message: String,
}

/// Sessions changed in the last few hours that are close to their context window, plus each
/// harness whose rate limit is close (rate limits are per account, so once per harness).
pub fn limit_warnings(
    home: &Path,
    harnesses: &[Harness],
    thresholds: Thresholds,
    now: SystemTime,
) -> Vec<LimitWarning> {
    let since = now.checked_sub(ACTIVE).unwrap_or(UNIX_EPOCH);
    let now_secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut out = Vec::new();
    for adapter in adapters::registry(harnesses) {
        let harness = adapter.harness();
        let mut sessions = adapter.discover(home, since).unwrap_or_default();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
        let mut rate_checked = false;
        for s in sessions.iter().take(MAX_ACTIVE_PER_HARNESS) {
            let Ok(mut d) = adapter.digest(s) else {
                continue;
            };
            fill_context_limit(&mut d, home);
            let title = d.title.clone().or_else(|| s.title.clone());
            let warn =
                |kind: &str, percent: u64, reached, resets_at, message: String| LimitWarning {
                    harness: harness.id().to_string(),
                    harness_name: harness.display_name().to_string(),
                    session_id: s.id.clone(),
                    title: title.clone(),
                    kind: kind.to_string(),
                    percent,
                    reached,
                    resets_at,
                    message,
                };
            if let (Some(used), Some(limit)) =
                (d.context_tokens, d.context_limit.filter(|l| *l > 0))
            {
                let pct = used * 100 / limit;
                if pct >= u64::from(thresholds.context) {
                    out.push(warn(
                        "context",
                        pct,
                        false,
                        None,
                        format!(
                            "{} context is {pct}% full. Prepare a handoff?",
                            harness.display_name()
                        ),
                    ));
                }
            }
            // The newest session carries the current rate-limit reading.
            if rate_checked {
                continue;
            }
            rate_checked = true;
            let Some(rl) = &d.rate_limit else {
                continue;
            };
            if rl.resets_at.is_some_and(|t| t <= now_secs) {
                continue; // that window has already reset
            }
            let pct = rl.used_percent.round().max(0.0) as u64;
            if rl.reached {
                out.push(warn(
                    "rate_limit",
                    pct.max(100),
                    true,
                    rl.resets_at,
                    format!(
                        "{} has reached its rate limit. Hand off to keep going?",
                        harness.display_name()
                    ),
                ));
            } else if pct >= u64::from(thresholds.rate_limit) {
                out.push(warn(
                    "rate_limit",
                    pct,
                    false,
                    rl.resets_at,
                    format!(
                        "{} is at {pct}% of its rate limit. Prepare a handoff?",
                        harness.display_name()
                    ),
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_windows() {
        assert_eq!(
            model_window("claude-opus-5-5", 150_000, false),
            Some(200_000)
        );
        assert_eq!(
            model_window("claude-opus-5-5", 150_000, true),
            Some(1_000_000)
        );
        // More context than the standard window means the 1M option is on.
        assert_eq!(
            model_window("claude-opus-5-5", 332_000, false),
            Some(1_000_000)
        );
        assert_eq!(
            model_window("claude-sonnet-5-5[1m]", 10, false),
            Some(1_000_000)
        );
        assert_eq!(
            model_window("gemini-4-neon-high", 10, false),
            Some(1_048_576)
        );
        assert_eq!(model_window("gpt-5.5-codex", 10, false), None);
        assert_eq!(model_window("gemini-4-neon-high", 2_000_000, false), None);
    }
}
