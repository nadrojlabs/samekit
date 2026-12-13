//! `samekit optimize`: one scenario per lever (stay, effort, switch in place, compact then
//! switch, fresh chat, delegate), and the steps each tool gets.

use samekit::handoff::digest::{Command, Msg, SessionDigest, TurnRecord};
use samekit::model::Harness;
use samekit::optimize::models::{rung, AvailableModel, Source, ToolModels};
use samekit::optimize::suggest::{heavy_on_light, live, suggest, Lever, NOTIFY_LIGHT_RESPONSES};

const T0: u64 = 1_796_896_800;

fn tool(h: Harness, models: &[(&str, &[&str])]) -> ToolModels {
    ToolModels {
        harness: h,
        harness_name: h.display_name(),
        models: models
            .iter()
            .map(|(id, efforts)| AvailableModel {
                id: id.to_string(),
                name: None,
                rung: rung(id),
                efforts: efforts.iter().map(|e| e.to_string()).collect(),
                sources: vec![Source::Account],
            })
            .collect(),
        default_model: None,
        notes: Vec::new(),
    }
}

fn claude() -> ToolModels {
    tool(
        Harness::Claude,
        &[
            ("claude-haiku-5-5", &[]),
            ("claude-sonnet-5-5", &[]),
            ("claude-opus-5-5", &[]),
            ("claude-fable-5-2", &[]),
        ],
    )
}

/// A session on `model` at `effort` whose last response read `context` tokens.
fn session(h: Harness, model: &str, effort: &str, context: u64, ask: &str) -> SessionDigest {
    let mut d = SessionDigest::new(h, "s1");
    d.user_messages.push(Msg {
        text: ask.into(),
        at: Some(T0),
    });
    d.context_tokens = Some(context);
    d.model = Some(model.into());
    d.turns.clear();
    let _ = effort;
    d
}

fn turns(d: &mut SessionDigest, n: usize, tools: &[&str], model: &str, effort: &str, context: u64) {
    for _ in 0..n {
        let at = T0 + 60 * (d.turns.len() as u64 + 1);
        d.turns.push(TurnRecord {
            at: Some(at),
            model: Some(model.into()),
            effort: Some(effort.into()),
            cache_read: context,
            tools: tools.iter().map(|t| t.to_string()).collect(),
            ..TurnRecord::default()
        });
    }
}

fn failing_run(d: &mut SessionDigest, model: &str, context: u64) {
    d.commands.push(Command {
        cmd: "cargo test".into(),
        output_tail: "1 failed".into(),
        exit_code: Some(101),
        error: true,
        no_result: false,
    });
    let at = T0 + 60 * (d.turns.len() as u64 + 1);
    d.turns.push(TurnRecord {
        at: Some(at),
        model: Some(model.into()),
        effort: Some("medium".into()),
        cache_read: context,
        tools: vec!["Bash".into()],
        failed_commands: 1,
        ..TurnRecord::default()
    });
}

#[test]
fn a_short_search_switches_in_place() {
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        20_000,
        "Where is the retry logic and how does it work?",
    );
    turns(
        &mut d,
        6,
        &["Grep", "Read"],
        "claude-opus-5-5",
        "medium",
        20_000,
    );
    let s = suggest(&d, &claude()).unwrap();
    assert_eq!(s.lever, Lever::SwitchInPlace);
    assert_eq!(s.pick.label(), "Haiku 5.5 (low)");
    assert_eq!(s.current.as_ref().unwrap().label(), "Opus 5.5 (medium)");
    assert!(
        s.headline.starts_with("Search and read → Haiku 5.5 (low)."),
        "{}",
        s.headline
    );
    assert_eq!(s.steps[0], "Run /model haiku");
    assert_eq!(s.steps[1], "Run /effort low");
    assert_eq!(s.copy.as_deref(), Some("/model haiku\n/effort low"));
}

#[test]
fn a_long_claude_chat_compacts_first() {
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        180_000,
        "Implement the export feature and add tests",
    );
    for i in 0..4 {
        d.edits.push(samekit::handoff::digest::Edit {
            path: format!("/w/src/f{i}.rs").into(),
            at: Some(T0 + 61),
        });
    }
    turns(&mut d, 4, &["Edit"], "claude-opus-5-5", "medium", 180_000);
    let s = suggest(&d, &claude()).unwrap();
    assert_eq!(s.pick.label(), "Sonnet 5.5 (medium)");
    assert_eq!(s.lever, Lever::CompactThenSwitch);
    assert_eq!(s.steps[0], "Run /compact");
    assert!(
        s.headline.contains("re-reads 180K tokens"),
        "{}",
        s.headline
    );
}

#[test]
fn a_long_chat_elsewhere_starts_fresh() {
    let agy = tool(
        Harness::Antigravity,
        &[
            ("gemini-4-hydrogen", &["low", "medium", "high", "xhigh"]),
            ("gemini-4-neon", &["low", "medium", "high", "xhigh"]),
        ],
    );
    let mut d = session(
        Harness::Antigravity,
        "gemini-4-neon",
        "high",
        200_000,
        "Implement the export feature",
    );
    for i in 0..3 {
        d.edits.push(samekit::handoff::digest::Edit {
            path: format!("/w/src/f{i}.ts").into(),
            at: Some(T0 + 61),
        });
    }
    turns(
        &mut d,
        4,
        &["replace_file_content"],
        "gemini-4-neon",
        "high",
        200_000,
    );
    let s = suggest(&d, &agy).unwrap();
    assert_eq!(s.pick.label(), "Gemini 4 Hydrogen (high)");
    // Same vendor: Antigravity has /compact too, so compact, then switch.
    assert_eq!(s.lever, Lever::CompactThenSwitch);
    assert!(
        s.steps[0].starts_with("Run /compact (Antigravity app 2.21.0"),
        "{:?}",
        s.steps
    );
    assert!(
        s.steps[1].contains("Gemini 4 Hydrogen (High)"),
        "{:?}",
        s.steps
    );
    assert_eq!(s.copy.as_deref(), Some("/compact"));

    // Grok Build: a mid-chat switch isn't confirmed, so start fresh.
    let grok = tool(Harness::Cursor, &[("grok-4.5", &[]), ("grok-4.7", &[])]);
    let mut d = session(
        Harness::Cursor,
        "grok-4.5",
        "",
        200_000,
        "Implement the export feature",
    );
    for i in 0..3 {
        d.edits.push(samekit::handoff::digest::Edit {
            path: format!("/w/src/f{i}.ts").into(),
            at: Some(T0 + 61),
        });
    }
    turns(&mut d, 4, &["edit_file"], "grok-4.5", "medium", 200_000);
    let s = suggest(&d, &grok).unwrap();
    assert_eq!(s.pick.model, "grok-4.7");
    assert_eq!(s.lever, Lever::FreshChat);
    assert!(s.steps[0].contains("samekit handoff"));
    assert_eq!(s.copy.as_deref(), Some("samekit handoff"));

    // Codex compacts, then switches, too.
    let codex = tool(
        Harness::Codex,
        &[
            ("gpt-6-luna", &["low", "medium"]),
            ("gpt-6-sol", &["low", "medium"]),
        ],
    );
    let mut d = session(
        Harness::Codex,
        "gpt-6-sol",
        "medium",
        120_000,
        "Rename the config flag",
    );
    d.edits.push(samekit::handoff::digest::Edit {
        path: "/w/src/config.rs".into(),
        at: Some(T0 + 61),
    });
    turns(&mut d, 3, &["apply_patch"], "gpt-6-sol", "medium", 120_000);
    let s = suggest(&d, &codex).unwrap();
    assert_eq!(s.pick.model, "gpt-6-luna");
    assert_eq!(s.lever, Lever::CompactThenSwitch);
    assert_eq!(s.steps[0], "Run /compact");
}

#[test]
fn the_right_model_stays_or_changes_effort() {
    // One failure on Opus (medium): debug, and Opus at medium already fits.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        30_000,
        "Why does the upload test fail?",
    );
    failing_run(&mut d, "claude-opus-5-5", 30_000);
    let s = suggest(&d, &claude()).unwrap();
    assert_eq!(s.pick.label(), "Opus 5.5 (medium)");
    assert_eq!(s.lever, Lever::Stay);
    assert!(s.headline.ends_with("fits. Stay on it."), "{}", s.headline);

    // Planning on Opus at medium: same model, effort up.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        30_000,
        "Should we use SQLite or JSON? Compare the trade-offs",
    );
    turns(&mut d, 3, &[], "claude-opus-5-5", "medium", 30_000);
    let s = suggest(&d, &claude()).unwrap();
    assert_eq!(s.lever, Lever::Effort);
    assert_eq!(s.pick.label(), "Opus 5.5 (high)");
    assert!(
        s.headline.contains("at high effort; you're on medium"),
        "{}",
        s.headline
    );
    assert_eq!(s.copy.as_deref(), Some("/effort high"));
}

#[test]
fn a_long_chat_with_lots_of_searching_delegates() {
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        150_000,
        "Find every caller of the sync API and explain each",
    );
    turns(
        &mut d,
        8,
        &["Grep", "Read"],
        "claude-opus-5-5",
        "medium",
        150_000,
    );
    let s = suggest(&d, &claude()).unwrap();
    assert_eq!(s.lever, Lever::Delegate);
    assert!(s.headline.contains("Haiku 5.5 subagent"), "{}", s.headline);
    assert_eq!(
        s.copy.as_deref(),
        Some("Use a Haiku 5.5 subagent for file searches and reading; have it report findings with file paths.")
    );

    // In Antigravity, Orchestrator is the built-in way.
    let agy = tool(
        Harness::Antigravity,
        &[
            ("claude-sonnet-5-5", &["low", "medium", "high"]),
            ("claude-opus-5-5", &["low", "medium", "high"]),
            ("gemini-pro-orchestrator-neon", &[]),
        ],
    );
    let mut d = session(
        Harness::Antigravity,
        "claude-opus-5-5",
        "medium",
        150_000,
        "Find every caller of the sync API",
    );
    turns(
        &mut d,
        8,
        &["grep_search", "view_file"],
        "claude-opus-5-5",
        "medium",
        150_000,
    );
    let s = suggest(&d, &agy).unwrap();
    assert_eq!(s.lever, Lever::Delegate);
    assert!(s.steps[0].starts_with("Pick "), "{:?}", s.steps);
    assert!(s.steps[0].contains("orchestrator"), "{:?}", s.steps);
}

#[test]
fn free_codex_gets_luna_marked_as_closest() {
    let codex = tool(
        Harness::Codex,
        &[("gpt-6-luna", &["low", "medium", "high", "xhigh", "max"])],
    );
    let mut d = session(
        Harness::Codex,
        "gpt-6-luna",
        "medium",
        10_000,
        "Why does the build fail?",
    );
    failing_run(&mut d, "gpt-6-luna", 10_000);
    d.turns.last_mut().unwrap().model = Some("gpt-6-luna".into());
    let s = suggest(&d, &codex).unwrap();
    assert_eq!(s.pick.model, "gpt-6-luna");
    assert!(s.pick.best_available);
    assert_eq!(s.lever, Lever::Stay);
    assert!(
        s.headline.contains("closest you have in Codex CLI"),
        "{}",
        s.headline
    );
}

#[test]
fn a_long_chat_on_the_right_model_compacts_now() {
    // Debugging on Opus (medium) fits, but the chat is past 150K.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        240_000,
        "Why does the upload test fail?",
    );
    failing_run(&mut d, "claude-opus-5-5", 240_000);
    let mut tools = claude();
    tools.default_model = Some("opus[1m]".into());
    let s = suggest(&d, &tools).unwrap();
    assert_eq!(s.lever, Lever::Compact);
    assert!(
        s.headline
            .starts_with("Debug → Opus 5.5 fits, but every response re-reads 240K tokens"),
        "{}",
        s.headline
    );
    assert_eq!(s.steps, vec!["Run /compact".to_string()]);
    assert_eq!(s.copy.as_deref(), Some("/compact"));
    assert_eq!(s.tips.len(), 1);
    assert!(
        s.tips[0].contains("opus[1m]") && s.tips[0].contains("/model opus"),
        "{:?}",
        s.tips
    );

    // Planning on Opus: compact, and raise the effort in the same go.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        200_000,
        "Should we use SQLite or JSON? Compare the trade-offs",
    );
    turns(&mut d, 3, &[], "claude-opus-5-5", "medium", 200_000);
    let s = suggest(&d, &claude()).unwrap();
    assert_eq!(s.lever, Lever::Compact);
    assert!(
        s.headline
            .contains("Opus 5.5 fits, at high effort (you're on medium), but every response"),
        "{}",
        s.headline
    );
    assert_eq!(s.copy.as_deref(), Some("/compact\n/effort high"));
    assert!(s.tips.is_empty(), "no 1M default here");

    // Under 150K, the right model just stays.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        120_000,
        "Why does the upload test fail?",
    );
    failing_run(&mut d, "claude-opus-5-5", 120_000);
    let mut tools = claude();
    tools.default_model = Some("opus[1m]".into());
    let s = suggest(&d, &tools).unwrap();
    assert_eq!(s.lever, Lever::Stay);
    assert!(s.tips.is_empty(), "the 1M tip only for long chats");

    // Other tools compact too.
    let agy = tool(
        Harness::Antigravity,
        &[("gemini-4-neon", &["low", "medium", "high"])],
    );
    let mut d = session(
        Harness::Antigravity,
        "gemini-4-neon",
        "high",
        300_000,
        "Why does the build fail?",
    );
    failing_run(&mut d, "gemini-4-neon", 300_000);
    d.turns.last_mut().unwrap().effort = Some("high".into());
    let s = suggest(&d, &agy).unwrap();
    assert_eq!(s.lever, Lever::Compact);
    assert!(s.steps[0].starts_with("Run /compact"), "{:?}", s.steps);
    assert_eq!(s.copy.as_deref(), Some("/compact"));
}

#[test]
fn live_cards_skip_stay_and_notify_on_long_light_runs() {
    // 16 search-and-read responses on Opus: delegate, and worth a notification.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        150_000,
        "Find every caller of the sync API",
    );
    turns(
        &mut d,
        16,
        &["Grep", "Read"],
        "claude-opus-5-5",
        "medium",
        150_000,
    );
    assert_eq!(heavy_on_light(&d), 16);
    let s = suggest(&d, &claude()).unwrap();
    let l = live(&d, s, Some("app".into()), 42).unwrap();
    assert!(l.notify);
    assert_eq!(l.light_streak, 16);
    assert_eq!(
        l.dismiss_key,
        "s1:Search and read:Delegate:claude-haiku-5-5"
    );

    // The same run on Haiku: light work on a light model is no reason to notify.
    let mut d = session(
        Harness::Claude,
        "claude-haiku-5-5",
        "low",
        20_000,
        "Find every caller of the sync API",
    );
    turns(
        &mut d,
        NOTIFY_LIGHT_RESPONSES + 1,
        &["Grep", "Read"],
        "claude-haiku-5-5",
        "low",
        20_000,
    );
    assert_eq!(heavy_on_light(&d), 0);

    // A short run on Opus gets a card but no notification.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        20_000,
        "Where is the retry logic?",
    );
    turns(
        &mut d,
        6,
        &["Grep", "Read"],
        "claude-opus-5-5",
        "medium",
        20_000,
    );
    let s = suggest(&d, &claude()).unwrap();
    let l = live(&d, s, None, 0).unwrap();
    assert!(!l.notify);

    // A fitting model gets no card at all.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        30_000,
        "Why does the upload test fail?",
    );
    failing_run(&mut d, "claude-opus-5-5", 30_000);
    let s = suggest(&d, &claude()).unwrap();
    assert!(live(&d, s, None, 0).is_none());

    // The JSON the menu bar reads: suggestion fields sit next to the live ones.
    let mut d = session(
        Harness::Claude,
        "claude-opus-5-5",
        "medium",
        20_000,
        "Where is the retry logic?",
    );
    turns(
        &mut d,
        6,
        &["Grep", "Read"],
        "claude-opus-5-5",
        "medium",
        20_000,
    );
    let l = live(&d, suggest(&d, &claude()).unwrap(), None, 0).unwrap();
    let v = serde_json::to_value(&l).unwrap();
    for key in [
        "dismiss_key",
        "notify",
        "light_streak",
        "session_id",
        "headline",
        "pick",
        "lever",
        "copy",
    ] {
        assert!(v.get(key).is_some(), "missing {key}");
    }
    assert_eq!(v["pick"]["best_available"], false);
}
