//! `samekit statusline` and `samekit optimize statusline on|off|status`: reading the tool's
//! status line input, the segment per lever, and the settings edit, which keeps the user's
//! own status line running first and puts it back when turned off.

use samekit::handoff::digest::{Msg, SessionDigest, TurnRecord};
use samekit::model::Harness;
use samekit::optimize::models::{rung, AvailableModel, Source, ToolModels};
use samekit::optimize::statusline::{apply, combine, parse_input, segment, LiveInput};
use samekit::optimize::suggest::suggest;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn claude() -> ToolModels {
    ToolModels {
        harness: Harness::Claude,
        harness_name: Harness::Claude.display_name(),
        models: ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5"]
            .iter()
            .map(|id| AvailableModel {
                id: id.to_string(),
                name: None,
                rung: rung(id),
                efforts: Vec::new(),
                sources: vec![Source::Account],
            })
            .collect(),
        default_model: None,
        notes: Vec::new(),
    }
}

/// A short Claude chat that has been searching and reading on Opus.
fn searching_on_opus() -> SessionDigest {
    let mut d = SessionDigest::new(Harness::Claude, "s1");
    d.user_messages.push(Msg {
        text: "find where the parser handles dates and explain it".into(),
        at: Some(1_796_896_800),
    });
    for i in 0..8 {
        d.turns.push(TurnRecord {
            at: Some(1_796_896_800 + 60 * (i + 1)),
            model: Some("claude-opus-5-5".into()),
            cache_read: 12_000,
            tools: vec!["Read".into(), "Grep".into()],
            ..TurnRecord::default()
        });
    }
    d
}

#[test]
fn reads_claude_and_antigravity_input() {
    let claude = parse_input(&json!({
        "session_id": "abc",
        "transcript_path": "/tmp/abc.jsonl",
        "model": {"id": "claude-opus-5-5[1m]", "display_name": "Opus 5.5"},
        "effort": {"level": "high"},
        "context_window": {"context_window_size": 1_000_000, "current_usage": {
            "input_tokens": 10, "output_tokens": 500,
            "cache_creation_input_tokens": 2_000, "cache_read_input_tokens": 150_000}}
    }));
    assert_eq!(
        claude,
        LiveInput {
            session_id: Some("abc".into()),
            transcript: Some("/tmp/abc.jsonl".into()),
            model: Some("claude-opus-5-5[1m]".into()),
            effort: Some("high".into()),
            context: Some(152_010),
        }
    );
    let agy = parse_input(&json!({
        "conversation_id": "conv-1",
        "model": "gemini-4-neon-high",
        "context_window": {"current_usage": 90_000}
    }));
    assert_eq!(agy.session_id.as_deref(), Some("conv-1"));
    assert_eq!(agy.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(agy.context, Some(90_000));
    assert_eq!(parse_input(&json!({})), LiveInput::default());
}

#[test]
fn segment_follows_the_live_model() {
    let tool = claude();
    let d = searching_on_opus();
    let s = suggest(&d, &tool).unwrap();
    let seg = segment(&s).unwrap();
    assert!(
        seg.starts_with("Opus 5.5 · search and read → Haiku 5.5"),
        "{seg}"
    );

    // After `/model haiku`, the status line knows before the next response is logged.
    let mut d = searching_on_opus();
    apply(
        &mut d,
        &LiveInput {
            model: Some("claude-haiku-5-5".into()),
            ..LiveInput::default()
        },
    );
    assert_eq!(segment(&suggest(&d, &tool).unwrap()), None);

    // Same model, but the context has grown long: compact.
    apply(
        &mut d,
        &LiveInput {
            context: Some(200_000),
            ..LiveInput::default()
        },
    );
    assert_eq!(
        segment(&suggest(&d, &tool).unwrap()).as_deref(),
        Some("Haiku 5.5 · 200K context → /compact")
    );
}

#[test]
fn combines_with_the_users_own_status_line() {
    assert_eq!(
        combine(Some("repo | Opus\n"), Some("x → y")),
        "repo | Opus · x → y"
    );
    assert_eq!(combine(Some("repo\n"), None), "repo");
    assert_eq!(combine(None, Some("x → y")), "x → y");
    assert_eq!(combine(Some("  \n"), None), "");
}

fn samekit(home: &Path, args: &[&str], stdin: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_samekit"))
        .arg("--home")
        .arg(home)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn settings(home: &Path) -> String {
    fs::read_to_string(home.join(".claude/settings.json")).unwrap()
}

#[test]
fn wraps_the_existing_status_line_and_puts_it_back() {
    let home = TempDir::new().unwrap();
    let h = home.path();
    fs::create_dir_all(h.join(".claude")).unwrap();
    let before = serde_json::to_string_pretty(&json!({
        "theme": "dark",
        "statusLine": {"type": "command", "command": "echo mine", "padding": 1},
        "alwaysThinkingEnabled": true
    }))
    .unwrap()
        + "\n";
    fs::write(h.join(".claude/settings.json"), &before).unwrap();

    let out = samekit(h, &["optimize", "statusline", "on"], "");
    assert!(out.contains("after your own status line"), "{out}");
    let on: Value = serde_json::from_str(&settings(h)).unwrap();
    let line = &on["statusLine"];
    assert!(line["command"]
        .as_str()
        .unwrap()
        .ends_with("statusline --tool claude"));
    assert_eq!(line["padding"], 1);
    // Other settings keep their values and their order.
    let keys: Vec<&String> = on.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["theme", "statusLine", "alwaysThinkingEnabled"]);
    assert!(h.join(".samekit/backups").is_dir());

    // Turning it on twice keeps the user's command as the original.
    samekit(h, &["optimize", "statusline", "on"], "");
    assert!(samekit(h, &["optimize", "statusline", "status"], "").starts_with("On:"));

    // The tool runs samekit; the user's own line still prints, with no segment for an
    // input samekit can't match to a session.
    assert_eq!(samekit(h, &["statusline"], "{}"), "mine\n");
    assert_eq!(samekit(h, &["statusline"], "not json"), "mine\n");

    let out = samekit(h, &["optimize", "statusline", "off"], "");
    assert!(out.starts_with("Off:"), "{out}");
    assert_eq!(settings(h), before);
}

#[test]
fn leaves_a_status_line_changed_by_hand_alone() {
    let home = TempDir::new().unwrap();
    let h = home.path();

    // No settings file and no status line before: off removes the key again.
    samekit(h, &["optimize", "statusline", "on"], "");
    samekit(h, &["optimize", "statusline", "off"], "");
    let off: Value = serde_json::from_str(&settings(h)).unwrap();
    assert!(off.get("statusLine").is_none());
    assert_eq!(samekit(h, &["statusline"], "{}"), "");

    samekit(h, &["optimize", "statusline", "on"], "");
    let changed = json!({"statusLine": {"type": "command", "command": "my-new-line"}});
    fs::write(h.join(".claude/settings.json"), changed.to_string()).unwrap();
    let out = samekit(h, &["optimize", "statusline", "off"], "");
    assert!(out.contains("left it alone"), "{out}");
    let after: Value = serde_json::from_str(&settings(h)).unwrap();
    assert_eq!(after, changed);
}
