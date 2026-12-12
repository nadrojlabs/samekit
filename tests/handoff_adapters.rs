//! Per-harness parsing against synthetic session samples in `tests/fixtures/handoff/`.
//! Samples use `{{HOME}}` and `{{PROJECT}}` placeholders, filled in per test.

use samekit::handoff::adapters::claude::{self, ClaudeAdapter};
use samekit::handoff::adapters::SessionAdapter;
use samekit::handoff::digest::SessionRef;
use samekit::model::Harness;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const CLAUDE_SAMPLE: &str = include_str!("fixtures/handoff/claude/session.jsonl");
const HOME: &str = "/Users/test";
const PROJECT: &str = "/Users/test/code/uploader";

fn fill(sample: &str, home: &str, project: &str) -> String {
    sample
        .replace("{{HOME}}", home)
        .replace("{{PROJECT}}", project)
}

#[test]
fn claude_sample_parses_into_a_digest() {
    let text = fill(CLAUDE_SAMPLE, HOME, PROJECT);
    let d = claude::parse(Cursor::new(text), "11111111-2222-3333-4444-555555555555").unwrap();

    assert_eq!(d.harness, Harness::Claude);
    assert_eq!(d.title.as_deref(), Some("Uploader retries with backoff")); // custom title wins
    assert_eq!(d.launch_dir, Some(PathBuf::from(PROJECT)));
    assert_eq!(d.branch.as_deref(), Some("feat/retries")); // latest branch
    assert_eq!(d.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(d.harness_version.as_deref(), Some("2.1.90"));
    assert_eq!(d.context_tokens, Some(85_005)); // last main-chain usage: 5 + 84,000 + 1,000

    // Typed messages only: no skill bodies, reminders, request copies or interruption markers.
    let users: Vec<&str> = d.user_messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        users,
        vec![
            "Add a retry loop with exponential backoff to the uploader in src/upload.rs, and make sure the tests pass.",
            "yes",
            "Also log each retry attempt with its delay, and keep the API key out of the logs.",
        ]
    );
    assert!(d.user_messages[0].at.is_some());

    // Edits in order; the subagent's edit is excluded.
    let edits: Vec<String> = d
        .edits
        .iter()
        .map(|e| e.path.display().to_string())
        .collect();
    assert_eq!(
        edits,
        vec![
            format!("{PROJECT}/src/upload.rs"),
            format!("{PROJECT}/src/upload.rs"),
            format!("{PROJECT}/.env"),
            format!("{HOME}/code/shared-lib/README.md"),
            format!("{HOME}/.claude/projects/scratch-note.md"),
        ]
    );

    // Commands matched to their results, with exit codes and failures.
    assert_eq!(d.commands.len(), 2);
    assert_eq!(d.commands[0].cmd, "cargo test");
    assert!(d.commands[0].error);
    assert_eq!(d.commands[0].exit_code, Some(101));
    assert_eq!(
        d.commands[0].output_tail,
        "running 3 tests ⏎ test upload::retries ... FAILED ⏎ test result: FAILED. 2 passed; 1 failed"
    );
    assert!(!d.commands[1].error);
    assert!(d.commands[1]
        .output_tail
        .ends_with("test result: ok. 3 passed; 0 failed"));

    assert_eq!(
        d.last_agent_message.as_deref(),
        Some("Retries now back off exponentially (capped at 30 s) and each attempt is logged without the key. All 3 tests pass.")
    );

    // Compaction summary: sections 1, 7, 8 and 9 only, without the reminder block.
    assert_eq!(d.harness_summary.len(), 4);
    assert!(d.harness_summary[0].starts_with("1. Primary Request and Intent:"));
    assert!(d.harness_summary[3].starts_with("9. Optional Next Step:"));
    let summary = d.harness_summary.join("\n");
    assert!(!summary.contains("Concept text"));
    assert!(!summary.contains("Tool list"));
    assert_eq!(
        d.harness_summary_note.as_deref(),
        Some("written 1 message before the end")
    );

    // Unknown tools are reported, never fatal. MCP tools and new housekeeping line types
    // (`brand-new-line-type` in the sample) are not.
    assert_eq!(
        d.parser_warnings,
        vec![
            "unknown tool `FancyNewTool`".to_string(),
            "1 malformed line(s) skipped".to_string(),
        ]
    );

    // Nothing the user shouldn't see leaks into the digest.
    let all = serde_json::to_string(&d).unwrap();
    for hidden in [
        "must not appear",
        "secret reasoning",
        "sidechain.rs",
        "Skill body",
    ] {
        assert!(!all.contains(hidden), "leaked: {hidden}");
    }
}

#[test]
fn claude_discovery_and_touches() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let project = home.join("code/uploader");
    let dir = home.join(".claude/projects/-encoded-folder");
    fs::create_dir_all(dir.join("abc/subagents")).unwrap();
    fs::create_dir_all(&project).unwrap();
    let sample = fill(
        CLAUDE_SAMPLE,
        &home.display().to_string(),
        &project.display().to_string(),
    );
    fs::write(dir.join("abc.jsonl"), &sample).unwrap();
    fs::write(dir.join("abc/subagents/agent-1.jsonl"), &sample).unwrap(); // never discovered
    fs::write(dir.join("notes.txt"), "not a session").unwrap();

    let adapter = ClaudeAdapter;
    let found = adapter
        .discover(&home, SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    assert_eq!(found.len(), 1);
    let s = &found[0];
    assert_eq!(s.id, "abc");
    assert_eq!(s.hint_dir.as_deref(), Some(project.as_path()));

    assert!(adapter.touches(s, &project));
    // Launched in a parent folder, but mentions the project's files: still a match.
    let mentioned = SessionRef {
        hint_dir: Some(home.join("code")),
        ..s.clone()
    };
    assert!(adapter.touches(&mentioned, &home.join("code/shared-lib")));
    assert!(!adapter.touches(&mentioned, &home.join("code/other")));
    // A sibling whose name starts the same is not the project.
    assert!(!adapter.touches(&mentioned, &home.join("code/upload")));

    // Sessions older than the window are skipped; a missing ~/.claude is not an error.
    assert!(adapter
        .discover(&home, SystemTime::now() + Duration::from_secs(3600))
        .unwrap()
        .is_empty());
    assert!(adapter
        .discover(Path::new("/nonexistent"), SystemTime::UNIX_EPOCH)
        .unwrap()
        .is_empty());
}

/// Opt-in check against a real session on this machine (read-only):
/// `SAMEKIT_REAL_CLAUDE_SESSION=~/.claude/projects/<folder>/<id>.jsonl cargo test real_claude -- --ignored --nocapture`
#[test]
#[ignore]
fn real_claude_session_smoke() {
    let Ok(path) = std::env::var("SAMEKIT_REAL_CLAUDE_SESSION") else {
        eprintln!("set SAMEKIT_REAL_CLAUDE_SESSION to a session .jsonl");
        return;
    };
    let started = std::time::Instant::now();
    let file = fs::File::open(&path).unwrap();
    let d = claude::parse(std::io::BufReader::new(file), "real").unwrap();
    eprintln!(
        "parsed in {:?}: title={:?} model={:?} ctx={:?} users={} edits={} commands={} summary_sections={} warnings={:?}",
        started.elapsed(),
        d.title,
        d.model,
        d.context_tokens,
        d.user_messages.len(),
        d.edits.len(),
        d.commands.len(),
        d.harness_summary.len(),
        d.parser_warnings
    );
}
