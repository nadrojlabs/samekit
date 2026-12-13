//! T3 Code grouping (optimize milestone 10): T3's database maps its threads to the native
//! sessions samekit reads; only responses during T3's own runs count as T3's, and sessions
//! T3 is running get T3's steps.

use samekit::handoff::digest::{Msg, SessionDigest, TurnRecord};
use samekit::handoff::t3::{db_path, T3Index};
use samekit::model::Harness;
use samekit::optimize::models::{rung, AvailableModel, Source, ToolModels};
use samekit::optimize::suggest::{in_t3, suggest, Lever};
use samekit::optimize::usage::t3_usage;
use std::fs;
use tempfile::TempDir;

const T0: u64 = 1_796_896_800;

/// A T3 database with the tables and columns samekit reads: an imported Claude thread T3
/// has never run, and a Codex thread T3 ran from T0 + 100 to T0 + 400 and is running again
/// from T0 + 1000.
fn t3_home() -> TempDir {
    let home = TempDir::new().unwrap();
    let db = db_path(home.path());
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let con = rusqlite::Connection::open(&db).unwrap();
    con.execute_batch(
        "CREATE TABLE orchestration_v2_projection_threads (
            thread_id TEXT PRIMARY KEY, project_id TEXT NOT NULL, title TEXT NOT NULL,
            active_provider_thread_id TEXT, deleted_at TEXT, payload_json TEXT NOT NULL);
         CREATE TABLE orchestration_v2_projection_provider_threads (
            provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, provider TEXT NOT NULL,
            driver TEXT, payload_json TEXT NOT NULL);
         CREATE TABLE orchestration_v2_projection_runs (
            run_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, provider_thread_id TEXT,
            requested_at TEXT NOT NULL, completed_at TEXT);
         INSERT INTO orchestration_v2_projection_threads VALUES
            ('import:c1', 'p', 'Old Claude chat', 'pt-claude', NULL, '{}'),
            ('t-codex', 'p', 'Upload client', 'pt-codex', NULL, '{}'),
            ('t-gone', 'p', 'Deleted', 'pt-gone', '2026-12-01T00:00:00Z', '{}');
         INSERT INTO orchestration_v2_projection_provider_threads VALUES
            ('pt-claude', 'import:c1', 'claudeAgent', 'claudeAgent',
             '{\"nativeThreadRef\":{\"driver\":\"claudeAgent\",\"nativeId\":\"claude-1\"}}'),
            ('pt-codex', 't-codex', 'codex', 'codex',
             '{\"nativeThreadRef\":{\"driver\":\"codex\",\"nativeId\":\"codex-1\"}}'),
            ('pt-old', 't-codex', 'claudeAgent', 'claudeAgent',
             '{\"nativeThreadRef\":{\"driver\":\"claudeAgent\",\"nativeId\":\"claude-2\"}}'),
            ('pt-gone', 't-gone', 'codex', 'codex',
             '{\"nativeThreadRef\":{\"driver\":\"codex\",\"nativeId\":\"codex-gone\"}}'),
            ('pt-other', 't-codex', 'opencode', 'opencode',
             '{\"nativeThreadRef\":{\"driver\":\"opencode\",\"nativeId\":\"oc-1\"}}');",
    )
    .unwrap();
    for (id, start, end) in [("r1", T0 + 100, Some(T0 + 400)), ("r2", T0 + 1000, None)] {
        con.execute(
            "INSERT INTO orchestration_v2_projection_runs VALUES (?1, 't-codex', 'pt-codex',
                strftime('%Y-%m-%dT%H:%M:%fZ', ?2, 'unixepoch'),
                CASE WHEN ?3 IS NULL THEN NULL ELSE strftime('%Y-%m-%dT%H:%M:%fZ', ?3, 'unixepoch') END)",
            rusqlite::params![id, start as i64, end.map(|e| e as i64)],
        )
        .unwrap();
    }
    home
}

fn session(h: Harness, id: &str, model: &str, times: &[u64], tools: &[&str]) -> SessionDigest {
    let mut d = SessionDigest::new(h, id);
    d.user_messages.push(Msg {
        text: "find where the parser handles dates and explain it".into(),
        at: Some(T0),
    });
    for at in times {
        d.turns.push(TurnRecord {
            at: Some(*at),
            model: Some(model.into()),
            cache_read: 10_000,
            output: 100,
            tools: tools.iter().map(|t| t.to_string()).collect(),
            ..TurnRecord::default()
        });
    }
    d
}

#[test]
fn maps_t3_threads_to_native_sessions() {
    let home = t3_home();
    let index = T3Index::load(home.path());
    let codex = index.get(Harness::Codex, "codex-1").unwrap();
    assert_eq!(codex.title, "Upload client");
    assert!(codex.active);
    assert_eq!(codex.runs.len(), 2);
    // The thread's earlier Claude session, before it moved to Codex.
    let old = index.get(Harness::Claude, "claude-2").unwrap();
    assert_eq!(old.id, "t-codex");
    assert!(!old.active);
    let imported = index.get(Harness::Claude, "claude-1").unwrap();
    assert!(imported.runs.is_empty());
    // Deleted threads and providers samekit doesn't read are left out.
    assert!(index.get(Harness::Codex, "codex-gone").is_none());

    assert!(codex.ran_at(T0 + 200));
    assert!(codex.ran_at(T0 + 403), "a few seconds of leeway");
    assert!(!codex.ran_at(T0 + 700));
    assert!(codex.ran_at(T0 + 5000), "a run still going has no end");
    assert!(!imported.ran_at(T0 + 200));

    // No T3, or not a T3 database: no labels, no error.
    let empty = TempDir::new().unwrap();
    assert!(T3Index::load(empty.path()).is_empty());
    fs::create_dir_all(db_path(empty.path()).parent().unwrap()).unwrap();
    fs::write(db_path(empty.path()), "not sqlite").unwrap();
    assert!(T3Index::load(empty.path()).is_empty());
}

#[test]
fn counts_only_responses_t3_ran() {
    let home = t3_home();
    let index = T3Index::load(home.path());
    let digests = vec![
        // Two responses during T3's first run, one between runs (outside T3).
        session(
            Harness::Codex,
            "codex-1",
            "gpt-6-luna",
            &[T0 + 150, T0 + 300, T0 + 700],
            &["exec_command"],
        ),
        // Imported and never run by T3: none of it is T3's.
        session(
            Harness::Claude,
            "claude-1",
            "claude-opus-5-5",
            &[T0 + 150, T0 + 300],
            &["Read"],
        ),
        session(
            Harness::Claude,
            "not-t3",
            "claude-opus-5-5",
            &[T0 + 150],
            &["Read"],
        ),
    ];
    let u = t3_usage(&digests, &index, 0).unwrap();
    assert_eq!((u.threads, u.sessions, u.responses), (1, 1, 2));
    assert_eq!(u.tokens.total(), 2 * 10_100);
    assert!(t3_usage(&digests[1..], &index, 0).is_none());
}

fn claude_tool() -> ToolModels {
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

#[test]
fn sessions_t3_runs_get_t3_steps() {
    let tool = claude_tool();
    let times: Vec<u64> = (1..=8).map(|i| T0 + 100 + i * 30).collect();
    let d = session(
        Harness::Claude,
        "c",
        "claude-opus-5-5",
        &times,
        &["Read", "Grep"],
    );

    // Short chat: switch in T3's model picker, nothing to paste.
    let mut s = suggest(&d, &tool).unwrap();
    assert_eq!(s.lever, Lever::SwitchInPlace);
    in_t3(&mut s, "Upload client");
    assert_eq!(s.t3_thread.as_deref(), Some("Upload client"));
    assert_eq!(s.copy, None);
    assert_eq!(
        s.steps,
        ["In the T3 Code thread \"Upload client\", pick Haiku 5.5 in the model picker, at low effort if it offers one"]
    );

    // Long chat: a new T3 thread from samekit's summary, not /compact. (Four searches,
    // below the five that would make it a delegate suggestion.)
    let mut d = session(
        Harness::Claude,
        "c1",
        "claude-opus-5-5",
        &times[..4],
        &["Read", "Grep"],
    );
    d.context_tokens = Some(120_000);
    let mut s = suggest(&d, &tool).unwrap();
    assert_eq!(s.lever, Lever::CompactThenSwitch);
    in_t3(&mut s, "Upload client");
    assert_eq!(s.lever, Lever::FreshChat);
    assert_eq!(s.copy.as_deref(), Some("samekit handoff"));
    assert!(s.steps[1].starts_with("Start a new thread in T3 Code on Haiku 5.5"));
    assert!(
        s.headline.contains("re-reads 120K tokens"),
        "{}",
        s.headline
    );

    // Right model, long chat: compact becomes a new thread too.
    let mut d = session(
        Harness::Claude,
        "c2",
        "claude-haiku-5-5",
        &times,
        &["Read", "Grep"],
    );
    d.context_tokens = Some(200_000);
    let mut s = suggest(&d, &tool).unwrap();
    assert_eq!(s.lever, Lever::Compact);
    in_t3(&mut s, "t");
    assert_eq!(s.lever, Lever::Compact);
    assert!(
        s.headline.contains("Start a new T3 thread"),
        "{}",
        s.headline
    );
    assert_eq!(s.copy.as_deref(), Some("samekit handoff"));
}

#[test]
fn t3_steps_only_while_t3_runs_the_session() {
    let home = t3_home();
    let index = T3Index::load(home.path());
    let codex = index.get(Harness::Codex, "codex-1").unwrap();
    let in_run = session(
        Harness::Codex,
        "codex-1",
        "gpt-6-sol",
        &[T0 + 150, T0 + 1200],
        &[],
    );
    let after = session(
        Harness::Codex,
        "codex-1",
        "gpt-6-sol",
        &[T0 + 150, T0 + 500],
        &[],
    );
    assert!(codex.runs_now(&in_run));
    assert!(!codex.runs_now(&after));
}
