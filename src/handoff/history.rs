//! A local record of the handoffs made on this machine, so a handoff from a chat that itself
//! started from a handoff can link back to the earlier session. Holds ids, times and paths,
//! never message text. Lives in `~/.samekit/handoff-history.json` and never syncs.

use super::digest::SessionDigest;
use super::render::is_resume_prompt;
use crate::model::Harness;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Records kept; older ones are dropped.
const MAX_RECORDS: usize = 200;
/// How many of a chat's first messages can be the pasted handoff.
const FIRST_MESSAGES: usize = 3;
/// Leeway for clocks: a handoff a little after the pasted message still counts.
const SLACK_SECS: u64 = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffRecord {
    /// Unix seconds.
    pub at: u64,
    pub harness: Harness,
    pub session_id: String,
    pub project: PathBuf,
    /// The session's own log.
    pub transcript: Option<PathBuf>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join(".samekit").join("handoff-history.json")
}

/// Every record, oldest first. A missing or unreadable file reads as empty.
pub fn load(home: &Path) -> Vec<HandoffRecord> {
    fs::read_to_string(path(home))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Adds a record, keeping the newest [`MAX_RECORDS`].
pub fn record(home: &Path, rec: HandoffRecord) -> Result<()> {
    let file = path(home);
    let mut all = load(home);
    all.push(rec);
    let drop = all.len().saturating_sub(MAX_RECORDS);
    all.drain(..drop);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&all)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, &file).with_context(|| format!("writing {}", file.display()))?;
    Ok(())
}

/// The pasted handoff that started this chat, if one of its first messages is a resume
/// prompt or a whole handoff: its text and time.
pub fn pasted_handoff(d: &SessionDigest) -> Option<(&str, Option<u64>)> {
    d.user_messages
        .iter()
        .take(FIRST_MESSAGES)
        .find(|m| is_resume_prompt(&m.text))
        .map(|m| (m.text.as_str(), m.at))
}

/// The handoff this chat continues: the record whose session id the pasted text names, or else
/// the newest handoff of this project made before the paste. Never the chat itself.
pub fn parent<'a>(
    records: &'a [HandoffRecord],
    d: &SessionDigest,
    project: &Path,
) -> Option<&'a HandoffRecord> {
    let (text, at) = pasted_handoff(d)?;
    let others = || {
        records
            .iter()
            .rev()
            .filter(|r| !(r.harness == d.harness && r.session_id == d.session_id))
    };
    others().find(|r| text.contains(&r.session_id)).or_else(|| {
        others().find(|r| {
            r.project == project && at.is_none_or(|a| r.at <= a.saturating_add(SLACK_SECS))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::digest::Msg;
    use tempfile::TempDir;

    fn rec(at: u64, harness: Harness, id: &str, project: &str) -> HandoffRecord {
        HandoffRecord {
            at,
            harness,
            session_id: id.into(),
            project: PathBuf::from(project),
            transcript: None,
        }
    }

    fn chat(harness: Harness, id: &str, first: &str, at: u64) -> SessionDigest {
        let mut d = SessionDigest::new(harness, id);
        d.user_messages.push(Msg {
            text: first.into(),
            at: Some(at),
        });
        d
    }

    const PROMPT: &str = "You are picking up work another agent started. Read `/w/app/.samekit/handoff.md`, run `git status` and `git diff` in `/w/app`, then tell me in 2–3 sentences where things stand.";

    #[test]
    fn keeps_the_newest_records() {
        let home = TempDir::new().unwrap();
        assert!(load(home.path()).is_empty());
        for i in 0..(MAX_RECORDS as u64 + 5) {
            record(home.path(), rec(i, Harness::Claude, "c", "/w/app")).unwrap();
        }
        let all = load(home.path());
        assert_eq!(all.len(), MAX_RECORDS);
        assert_eq!(all[0].at, 5);
        fs::write(path(home.path()), "not json").unwrap();
        assert!(load(home.path()).is_empty());
    }

    #[test]
    fn finds_the_session_a_chat_continues() {
        let records = vec![
            rec(1_000, Harness::Claude, "claude-old", "/w/app"),
            rec(2_000, Harness::Claude, "claude-1", "/w/app"),
            rec(3_000, Harness::Antigravity, "agy-1", "/w/other"),
            rec(9_000, Harness::Claude, "claude-later", "/w/app"),
        ];
        let project = Path::new("/w/app");

        // A pasted resume prompt: the newest handoff of this project before it.
        let codex = chat(Harness::Codex, "codex-1", PROMPT, 2_500);
        assert_eq!(
            parent(&records, &codex, project).unwrap().session_id,
            "claude-1"
        );

        // A pasted whole handoff names its session.
        let pasted = "# Handoff (auto-generated from local logs and git, no LLM)\n\n- **From:** Claude Code — `claude-old`";
        let codex = chat(Harness::Codex, "codex-2", pasted, 9_500);
        assert_eq!(
            parent(&records, &codex, project).unwrap().session_id,
            "claude-old"
        );

        // A chat that didn't start from a handoff continues nothing.
        let plain = chat(Harness::Codex, "codex-3", "Add a dry-run flag", 2_500);
        assert!(parent(&records, &plain, project).is_none());

        // Handoffs of other projects, or made after the paste, don't count.
        let early = chat(Harness::Codex, "codex-4", PROMPT, 50);
        assert!(parent(&records, &early, project).is_none());

        // Never the chat itself (its own earlier handoff).
        let own = vec![rec(2_000, Harness::Codex, "codex-5", "/w/app")];
        let codex = chat(Harness::Codex, "codex-5", PROMPT, 2_500);
        assert!(parent(&own, &codex, project).is_none());
    }
}
