//! `samekit usage`: totals by task type and by tool and model, the text report, and the
//! command end to end against a temporary home folder.

use samekit::handoff::digest::{Msg, SessionDigest, TurnRecord};
use samekit::model::Harness;
use samekit::optimize::classify::TaskType;
use samekit::optimize::usage::{render, summarize};
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

const T0: u64 = 1_796_896_800; // 2026-12-10T10:00:00Z

fn turn(at: u64, model: &str, tools: &[&str], input: u64, cache_read: u64) -> TurnRecord {
    TurnRecord {
        at: Some(at),
        model: Some(model.into()),
        effort: Some("medium".into()),
        input,
        cache_read,
        output: 100,
        tools: tools.iter().map(|t| t.to_string()).collect(),
        ..TurnRecord::default()
    }
}

/// A Claude Code session: an old turn (before the report window), eight searches on Opus,
/// and one Haiku subagent response.
fn claude_session() -> SessionDigest {
    let mut d = SessionDigest::new(Harness::Claude, "c");
    d.user_messages.push(Msg {
        text: "Where is the retry logic?".into(),
        at: Some(T0),
    });
    d.turns.push(turn(
        T0 - 90_000,
        "claude-opus-5-5",
        &["Read"],
        5,
        1_000_000,
    ));
    for i in 0..8 {
        d.turns.push(turn(
            T0 + 60 * (i + 1),
            "claude-opus-5-5",
            &["Grep", "Read"],
            10,
            20_000,
        ));
    }
    let mut sub = turn(T0 + 600, "claude-haiku-5-5", &["Glob"], 3_000, 0);
    sub.subagent = true;
    d.turns.push(sub);
    d
}

/// A Grok Build chat: models per message, no token counts, and nothing that says what the
/// work was (a to-do update only).
fn grok_session() -> SessionDigest {
    let mut d = SessionDigest::new(Harness::Cursor, "g");
    d.turns.push(TurnRecord {
        at: Some(T0),
        model: Some("grok-4.7".into()),
        tools: vec!["todo_write".into()],
        ..TurnRecord::default()
    });
    d
}

#[test]
fn totals_by_task_and_model() {
    let r = summarize(&[claude_session(), grok_session()], T0 - 3600);

    assert_eq!(r.sessions, 2);
    assert_eq!(r.responses, 10); // the old turn is left out
                                 // 8 × (10 + 20,000 + 100) + (3,000 + 100) + 0
    assert_eq!(r.tokens.total(), 8 * 20_110 + 3_100);

    let search = &r.by_task[0];
    assert_eq!(search.task, Some(TaskType::SearchRead));
    assert_eq!(search.responses, 9); // the subagent takes the main chat's type
    assert_eq!(search.top_model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(search.top_model_percent, 98);
    // The Grok chat has no signal to classify: last row.
    assert_eq!(r.by_task.last().unwrap().task, None);
    assert_eq!(r.by_task.last().unwrap().label, "Unclassified");

    assert_eq!(r.by_model.len(), 2); // zero-token Grok rows are listed separately
    assert_eq!(r.by_model[0].model, "claude-opus-5-5");
    assert!(!r.by_model[0].subagent);
    assert_eq!(r.by_model[1].model, "claude-haiku-5-5");
    assert!(r.by_model[1].subagent);

    assert_eq!(r.no_tokens.len(), 1);
    assert_eq!(r.no_tokens[0].harness_name, "Grok Build");
    assert_eq!(r.no_tokens[0].responses, 1);
}

#[test]
fn renders_a_readable_report() {
    let mut r = summarize(&[claude_session(), grok_session()], T0 - 3600);
    r.days = 30;
    let text = render(&r, false);
    assert!(text.starts_with("Last 30 days · 2 sessions · 10 responses · 164.0K tokens\n"));
    assert!(text.contains("By task type"));
    assert!(text.contains("  Search and read"));
    assert!(text.contains("mostly claude-opus-5-5 (98%)"));
    assert!(text.contains("  Claude Code subagents   claude-haiku-5-5 (medium)"));
    assert!(text.contains("  Claude Code             claude-opus-5-5 (medium)"));
    assert!(!text.contains("Not read"));
    assert!(text.contains("Grok Build: 1 session, 1 responses; its logs record no token counts."));
    assert!(!text.contains("Cache write"));
    assert!(!text.contains('$'), "subscriptions: no dollar figures");

    let detailed = render(&r, true);
    assert!(detailed.contains("Cache write"));
    assert!(detailed.contains("Cache read"));

    r.not_read = vec!["Codex CLI"];
    assert!(render(&r, false)
        .contains("Not read (turned off in `samekit harness handoff`): Codex CLI."));

    let empty = summarize(&[], 0);
    assert!(render(&empty, false).contains("no sessions with recorded responses"));
}

/// `2026-12-12T10:00:00.000Z` for Unix seconds.
fn iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil from days (Howard Hinnant's algorithm).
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
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[test]
fn command_reports_on_a_home_folder() {
    let home = TempDir::new().unwrap();
    let project = home.path().join("code/app");
    fs::create_dir_all(&project).unwrap();

    // A fresh Claude Code session (an hour old): two searches, then a build that runs tests.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let start = now - 3600;
    let cwd = project.display().to_string();
    let line = |kind: &str, at: u64, message: serde_json::Value| {
        serde_json::json!({"type": kind, "isSidechain": false, "cwd": cwd, "sessionId": "s1",
                           "timestamp": iso(at), "message": message})
        .to_string()
    };
    let usage = serde_json::json!({"input_tokens": 10, "cache_creation_input_tokens": 1000,
                                   "cache_read_input_tokens": 50_000, "output_tokens": 200});
    let assistant = |id: &str, tools: serde_json::Value| {
        serde_json::json!({"id": id, "model": "claude-opus-5-5", "role": "assistant",
                           "content": tools, "usage": usage})
    };
    let log = [
        line(
            "user",
            start,
            serde_json::json!({"role": "user", "content": "Find where uploads retry"}),
        ),
        line(
            "assistant",
            start + 5,
            assistant(
                "m1",
                serde_json::json!([{"type": "tool_use", "id": "t1", "name": "Grep", "input": {}}]),
            ),
        ),
        line(
            "assistant",
            start + 10,
            assistant(
                "m2",
                serde_json::json!([{"type": "tool_use", "id": "t2", "name": "Read", "input": {}}]),
            ),
        ),
    ]
    .join("\n");
    let dir = home.path().join(".claude/projects/-code-app");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("s1.jsonl"), log + "\n").unwrap();

    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_samekit"))
            .arg("--home")
            .arg(home.path())
            .arg("usage")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };

    let text = run(&[]);
    assert!(
        text.starts_with("Last 30 days · 1 session · 2 responses"),
        "{text}"
    );
    assert!(text.contains("Search and read"), "{text}");
    assert!(text.contains("claude-opus-5-5 (medium)") || text.contains("claude-opus-5-5"));

    let json: serde_json::Value = serde_json::from_str(&run(&["--json"])).unwrap();
    assert_eq!(json["responses"], 2);
    assert_eq!(json["tokens"]["cache_read"], 100_000);
    assert_eq!(json["by_task"][0]["task"], "search_read");

    // Filters: another project, or another tool, finds nothing.
    let elsewhere = home.path().join("code/other");
    fs::create_dir_all(&elsewhere).unwrap();
    let other = run(&["--project", elsewhere.to_str().unwrap()]);
    assert!(
        other.contains("no sessions with recorded responses"),
        "{other}"
    );
    let codex = run(&["--tool", "codex"]);
    assert!(
        codex.contains("no sessions with recorded responses"),
        "{codex}"
    );
    let mine = run(&["--project", project.to_str().unwrap()]);
    assert!(mine.contains("2 responses"), "{mine}");
}
