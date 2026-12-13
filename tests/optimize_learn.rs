//! Learning (optimize milestone 9): outcomes of suggestions, choices that replace the
//! suggestion, warning signs per model and task type, and models passed over for them.

use samekit::handoff::digest::{Edit, Msg, SessionDigest, TurnRecord};
use samekit::model::Harness;
use samekit::optimize::classify::TaskType;
use samekit::optimize::learn::{count_signs, is_correction, History, Outcome, Signs};
use samekit::optimize::models::{rung, AvailableModel, Source, ToolModels};
use samekit::optimize::suggest::{suggest, suggest_with, Lever};
use std::collections::BTreeMap;
use std::process::Command;
use tempfile::TempDir;

const T0: u64 = 1_796_896_800;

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

fn push(d: &mut SessionDigest, model: &str, tools: &[&str]) {
    let at = T0 + 60 * (d.turns.len() as u64 + 1);
    d.turns.push(TurnRecord {
        at: Some(at),
        model: Some(model.into()),
        cache_read: 12_000,
        tools: tools.iter().map(|t| t.to_string()).collect(),
        ..TurnRecord::default()
    });
}

/// A short chat searching and reading on Opus: samekit suggests Haiku, in place.
fn searching(id: &str) -> SessionDigest {
    let mut d = SessionDigest::new(Harness::Claude, id);
    d.user_messages.push(Msg {
        text: "find where the parser handles dates and explain it".into(),
        at: Some(T0),
    });
    for _ in 0..8 {
        push(&mut d, "claude-opus-5-5", &["Read", "Grep"]);
    }
    d
}

#[test]
fn outcomes_follow_the_next_responses() {
    let tool = claude();
    let mut h = History::default();
    let cases = [
        (
            "accepted",
            Some("claude-haiku-5-5"),
            1,
            Some(Outcome::Accepted),
        ),
        (
            "chose",
            Some("claude-sonnet-5-5"),
            1,
            Some(Outcome::Chose("claude-sonnet-5-5".into())),
        ),
        ("ignored", None, 3, Some(Outcome::Ignored)),
        ("open", None, 2, None),
    ];
    for (id, switch_to, after, want) in cases {
        let mut d = searching(id);
        let s = suggest(&d, &tool).unwrap();
        assert_eq!(s.lever, Lever::SwitchInPlace);
        assert_eq!(s.pick.model, "claude-haiku-5-5");
        assert!(h.record(&s, 8, T0));
        // The same suggestion again isn't a second entry.
        assert!(!h.record(&s, 9, T0));
        for _ in 0..after {
            push(
                &mut d,
                switch_to.unwrap_or("claude-opus-5-5"),
                &["Read", "Grep"],
            );
        }
        h.resolve(&d, T0 + 3600);
        let shown = h.shown.iter().find(|s| s.session_id == id).unwrap();
        assert_eq!(shown.outcome, want, "{id}");
    }
    // Open suggestions are dropped after a week.
    h.resolve(&searching("open"), T0 + 8 * 86_400);
    assert!(h.shown.iter().all(|s| s.session_id != "open"));
}

#[test]
fn a_model_you_keep_choosing_becomes_the_suggestion() {
    let tool = claude();
    let mut h = History::default();
    for i in 0..3 {
        let id = format!("s{i}");
        let mut d = searching(&id);
        let s = suggest_with(&d, &tool, Some(&h)).unwrap();
        assert_eq!(s.pick.model, "claude-haiku-5-5", "choice {i}");
        h.record(&s, 8, T0);
        push(&mut d, "claude-sonnet-5-5", &["Read"]);
        h.resolve(&d, T0);
    }
    let s = suggest_with(&searching("s3"), &tool, Some(&h)).unwrap();
    assert_eq!(s.pick.model, "claude-sonnet-5-5");
    assert!(
        s.learned[0].contains("picked Sonnet 5.5 over Haiku 5.5"),
        "{:?}",
        s.learned
    );

    // Ignoring counts half: five ignores stay below three choices, six reach it.
    let mut h = History::default();
    for i in 0..6 {
        let id = format!("i{i}");
        let mut d = searching(&id);
        let s = suggest_with(&d, &tool, Some(&h)).unwrap();
        assert_eq!(s.pick.model, "claude-haiku-5-5", "ignore {i}");
        h.record(&s, 8, T0);
        for _ in 0..3 {
            push(&mut d, "claude-opus-5-5", &["Read"]);
        }
        h.resolve(&d, T0);
    }
    let s = suggest_with(&searching("i6"), &tool, Some(&h)).unwrap();
    assert_eq!(s.pick.model, "claude-opus-5-5");
    assert_eq!(s.lever, Lever::Stay);
}

#[test]
fn counts_warning_signs_per_model_and_task() {
    let mut d = SessionDigest::new(Harness::Claude, "w");
    d.user_messages.push(Msg {
        text: "fix the off-by-one in parse_date".into(),
        at: Some(T0),
    });
    // Haiku edits date.rs twice in a row, a command fails, you say it's wrong, then Sonnet.
    push(&mut d, "claude-haiku-5-5", &["Edit"]);
    d.edits.push(Edit {
        path: "/p/src/date.rs".into(),
        at: Some(T0 + 60),
    });
    push(&mut d, "claude-haiku-5-5", &["Edit", "Bash"]);
    d.edits.push(Edit {
        path: "/p/src/date.rs".into(),
        at: Some(T0 + 120),
    });
    d.turns[1].failed_commands = 1;
    d.user_messages.push(Msg {
        text: "No, that's the wrong line".into(),
        at: Some(T0 + 150),
    });
    push(&mut d, "claude-sonnet-5-5", &["Edit"]);
    let mut all = BTreeMap::new();
    count_signs(&d, 0, &mut all);
    // The first response is too early to name a task, so only the second one counts; the
    // task type is whatever the classifier calls it.
    let haiku: Vec<&Signs> = all
        .values()
        .filter(|s| s.model == "claude-haiku-5-5")
        .collect();
    assert_eq!(haiku.len(), 1);
    let h = haiku[0];
    assert_eq!(
        (h.responses, h.failed, h.redone, h.escalated, h.corrected),
        (1, 1, 1, 1, 1)
    );
    assert!(is_correction("undo that"));
    assert!(is_correction("That's wrong"));
    assert!(!is_correction("Now add tests"));
}

fn signs(model: &str, responses: u32, failed: u32) -> Signs {
    Signs {
        harness: Some(Harness::Claude),
        model: model.into(),
        task: Some(TaskType::SearchRead),
        responses,
        failed,
        ..Signs::default()
    }
}

#[test]
fn a_model_whose_warning_signs_stand_out_is_passed_over() {
    let tool = claude();
    let mut h = History {
        signs: vec![
            signs("claude-haiku-5-5", 40, 12),
            signs("claude-opus-5-5", 100, 5),
        ],
        ..History::default()
    };
    let flags = h.flagged(Harness::Claude, TaskType::SearchRead);
    assert_eq!(flags.len(), 1);
    assert!(flags[0].reason.contains("30% of 40"), "{}", flags[0].reason);
    let s = suggest_with(&searching("f"), &tool, Some(&h)).unwrap();
    assert_eq!(s.pick.model, "claude-sonnet-5-5");
    assert!(s.learned[0].starts_with("Not suggesting Haiku 5.5"));

    // Too few responses, or not far enough above the others: nothing changes.
    h.signs = vec![
        signs("claude-haiku-5-5", 10, 5),
        signs("claude-opus-5-5", 100, 5),
    ];
    assert!(h.flagged(Harness::Claude, TaskType::SearchRead).is_empty());
    h.signs = vec![
        signs("claude-haiku-5-5", 40, 8),
        signs("claude-opus-5-5", 100, 15),
    ];
    assert!(h.flagged(Harness::Claude, TaskType::SearchRead).is_empty());
    let s = suggest_with(&searching("g"), &tool, Some(&h)).unwrap();
    assert_eq!(s.pick.model, "claude-haiku-5-5");
    assert!(s.learned.is_empty());
}

#[test]
fn learned_command_reports_and_resets() {
    let home = TempDir::new().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_samekit"))
            .arg("--home")
            .arg(home.path())
            .args(["optimize", "learned"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let out = run(&[]);
    assert!(out.contains("Learned choices: none yet"), "{out}");
    assert!(
        out.contains("nothing stands out across 0 responses"),
        "{out}"
    );
    assert!(home.path().join(".samekit/optimize-history.json").is_file());
    assert!(run(&["--reset"]).starts_with("Forgot"));
    assert!(!home.path().join(".samekit/optimize-history.json").exists());
}
