//! Autopilot (optimize milestone 11): what it plans from a project's history, the files it
//! writes, and undoing them exactly.

use samekit::config::SameKitPaths;
use samekit::model::Harness;
use samekit::optimize::autopilot::{
    agent_file, antigravity_tip, apply, plan, utc, without_block, Evidence, Plan, ProjectState,
    Want, SEARCHER,
};
use samekit::optimize::classify::TaskType;
use samekit::optimize::learn::{History, Outcome, Shown, Signs};
use samekit::optimize::models::{rung, AvailableModel, Source, ToolModels};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn tool(h: Harness, ids: &[&str]) -> ToolModels {
    ToolModels {
        harness: h,
        harness_name: h.display_name(),
        models: ids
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

fn claude() -> ToolModels {
    tool(
        Harness::Claude,
        &["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5"],
    )
}

/// Main-chat responses on Opus by task type, plus who else did what.
fn evidence(tasks: &[(TaskType, usize)], used: &[(TaskType, &str, usize)]) -> Evidence {
    let mut ev = Evidence::default();
    for (t, n) in tasks {
        ev.by_task.insert(*t, *n);
        *ev.by_model.entry("claude-opus-5-5".into()).or_default() += n;
        *ev.used.entry((*t, "claude-opus-5-5".into())).or_default() += n;
    }
    for (t, m, n) in used {
        *ev.used.entry((*t, m.to_string())).or_default() += n;
    }
    ev
}

fn accepted(n: usize, task: TaskType, model: &str) -> History {
    History {
        shown: (0..n)
            .map(|i| Shown {
                harness: Harness::Claude,
                session_id: format!("s{i}"),
                task,
                from: Some("claude-opus-5-5".into()),
                suggested: model.into(),
                at: 0,
                responses: 5,
                outcome: Some(Outcome::Accepted),
            })
            .collect(),
        ..History::default()
    }
}

#[test]
fn moves_searches_down_only_with_evidence() {
    let tool = claude();
    let tasks = [(TaskType::SearchRead, 60), (TaskType::PlanDecide, 40)];

    // Enough searching, but Haiku has never searched here and no suggestion was accepted.
    let p = plan(&evidence(&tasks, &[]), &tool, &History::default());
    assert_eq!(p.searcher, None);
    assert!(
        p.waiting[0].contains("ready to move to Haiku 5.5") && p.waiting[0].contains("(0 so far)"),
        "{:?}",
        p.waiting
    );
    assert_eq!(
        p.brief,
        vec!["Try Haiku 5.5 for searches first".to_string()]
    );

    // Haiku has done searches here (as a subagent, say).
    let ev = evidence(&tasks, &[(TaskType::SearchRead, "claude-haiku-5-5", 12)]);
    let p = plan(&ev, &tool, &History::default());
    let s = p.searcher.unwrap();
    assert_eq!(s.model, "claude-haiku-5-5");
    assert!(
        s.reason
            .starts_with("60 search and read responses on Opus 5.5"),
        "{}",
        s.reason
    );

    // Or you switched to it three times when samekit suggested it.
    let h = accepted(3, TaskType::SearchRead, "claude-haiku-5-5");
    let p = plan(&evidence(&tasks, &[]), &tool, &h);
    assert!(p
        .searcher
        .unwrap()
        .reason
        .contains("you switched to Haiku 5.5 for it 3 times"));

    // Too little searching.
    let p = plan(
        &evidence(&[(TaskType::SearchRead, 49)], &[]),
        &tool,
        &History::default(),
    );
    assert_eq!(p.searcher, None);
    assert!(p.waiting[0].contains("49 of the 50"), "{:?}", p.waiting);
    assert_eq!(p.brief, vec!["Needs 1 more search".to_string()]);

    // Already on a light model: nothing to move down to.
    let mut ev = evidence(&tasks, &[(TaskType::SearchRead, "claude-haiku-5-5", 12)]);
    ev.by_model.clear();
    ev.by_model.insert("claude-haiku-5-5".into(), 100);
    assert_eq!(plan(&ev, &tool, &History::default()).searcher, None);
}

#[test]
fn default_model_follows_mostly_building_and_moves_back_up() {
    let tool = claude();
    let used = [(TaskType::StandardBuild, "claude-sonnet-5-5", 30)];
    let ev = evidence(
        &[(TaskType::StandardBuild, 70), (TaskType::Debug, 30)],
        &used,
    );
    let p = plan(&ev, &tool, &History::default());
    let d = p.default_model.unwrap();
    assert_eq!(d.model, "claude-sonnet-5-5");
    assert!(
        d.reason
            .starts_with("70% of your work here is standard building"),
        "{}",
        d.reason
    );
    assert!(d.reason.contains("Planning and debugging stay on Opus 5.5"));

    // Under half building: the default stays.
    let ev = evidence(
        &[(TaskType::StandardBuild, 50), (TaskType::Debug, 60)],
        &used,
    );
    let p = plan(&ev, &tool, &History::default());
    assert_eq!(p.default_model, None);
    assert!(
        p.waiting.iter().any(|w| w.contains("45%")),
        "{:?}",
        p.waiting
    );

    // Sonnet's warning signs for building stand out: no lighter default.
    let ev = evidence(
        &[(TaskType::StandardBuild, 70), (TaskType::Debug, 30)],
        &used,
    );
    let flagged = History {
        signs: vec![
            Signs {
                harness: Some(Harness::Claude),
                model: "claude-sonnet-5-5".into(),
                task: Some(TaskType::StandardBuild),
                responses: 40,
                failed: 14,
                ..Signs::default()
            },
            Signs {
                harness: Some(Harness::Claude),
                model: "claude-opus-5-5".into(),
                task: Some(TaskType::StandardBuild),
                responses: 100,
                failed: 3,
                ..Signs::default()
            },
        ],
        ..History::default()
    };
    assert_eq!(plan(&ev, &tool, &flagged).default_model, None);
}

#[test]
fn suggests_orchestrator_for_light_antigravity_work() {
    let agy = tool(
        Harness::Antigravity,
        &[
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "gemini-pro-orchestrator",
        ],
    );
    let mut ev = Evidence::default();
    ev.by_task.insert(TaskType::StandardBuild, 60);
    ev.by_task.insert(TaskType::Debug, 40);
    ev.by_model.insert("gemini-4-neon".into(), 100);
    let tip = antigravity_tip(&ev, &agy).unwrap();
    assert!(tip.contains("60% of your 100 responses"), "{tip}");
    assert!(tip.contains("mostly on Gemini 4 Neon"), "{tip}");

    // Already using Orchestrator, or no Orchestrator in the plan: no tip.
    ev.by_model.insert("gemini-pro-orchestrator".into(), 30);
    assert_eq!(antigravity_tip(&ev, &agy), None);
    ev.by_model.remove("gemini-pro-orchestrator");
    let no_orch = tool(Harness::Antigravity, &["gemini-4-neon"]);
    assert_eq!(antigravity_tip(&ev, &no_orch), None);
    // Mostly debugging: no tip.
    ev.by_task.insert(TaskType::Debug, 200);
    assert_eq!(antigravity_tip(&ev, &agy), None);
}

fn want(model: &str, name: &str) -> Want {
    Want {
        model: model.into(),
        name: name.into(),
        reason: "test".into(),
    }
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap()
}

#[test]
fn writes_files_and_undoes_them_exactly() {
    let home = TempDir::new().unwrap();
    let paths = SameKitPaths::from_home(home.path().to_path_buf());
    let project = TempDir::new().unwrap();
    let pr = project.path();
    let claude_md = pr.join("CLAUDE.md");
    let settings = pr.join(".claude/settings.local.json");
    let agent = pr.join(format!(".claude/agents/{SEARCHER}.md"));
    let my_md = "# My project\n\nRun tests with `cargo test`.";
    let my_settings =
        "{\n  \"permissions\": {\n    \"allow\": []\n  },\n  \"model\": \"opus\"\n}\n";
    fs::write(&claude_md, my_md).unwrap();
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, my_settings).unwrap();

    let full = Plan {
        searcher: Some(want("claude-haiku-5-5", "Haiku 5.5")),
        default_model: Some(want("claude-sonnet-5-5", "Sonnet 5.5")),
        ..Plan::default()
    };
    let mut st = ProjectState::default();
    let lines = apply(&paths, pr, &full, &mut st).unwrap();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(read(&agent), agent_file("claude-haiku-5-5", "Haiku 5.5"));
    assert!(read(&agent).contains("model: claude-haiku-5-5\n"));
    let md = read(&claude_md);
    assert!(md.starts_with(my_md));
    assert!(md.contains("use the samekit-searcher subagent"));
    let s: serde_json::Value = serde_json::from_str(&read(&settings)).unwrap();
    assert_eq!(s["model"], "claude-sonnet-5-5");
    assert!(s["permissions"].is_object());
    assert_eq!(
        st.summary,
        ["searches on Haiku 5.5", "new chats on Sonnet 5.5"]
    );
    assert!(paths.backups_dir.is_dir());

    // Same plan again: nothing to do.
    assert!(apply(&paths, pr, &full, &mut st).unwrap().is_empty());

    // Building's default no longer fits: back to your own default, the rest stays.
    let searcher_only = Plan {
        searcher: full.searcher.clone(),
        ..Plan::default()
    };
    let lines = apply(&paths, pr, &searcher_only, &mut st).unwrap();
    assert!(lines[0].starts_with("New chats are back on your own default"));
    assert_eq!(read(&settings), my_settings);
    assert!(agent.exists());

    // Nothing fits any more: everything is undone, your text exactly as it was.
    let lines = apply(&paths, pr, &Plan::default(), &mut st).unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(!agent.exists());
    assert_eq!(read(&claude_md), my_md);
    assert!(st.changes.is_empty());
}

#[test]
fn creates_and_removes_files_it_made_and_leaves_edited_ones() {
    let home = TempDir::new().unwrap();
    let paths = SameKitPaths::from_home(home.path().to_path_buf());
    let project = TempDir::new().unwrap();
    let pr = project.path();
    let full = Plan {
        searcher: Some(want("claude-haiku-5-5", "Haiku 5.5")),
        default_model: Some(want("claude-sonnet-5-5", "Sonnet 5.5")),
        ..Plan::default()
    };
    let mut st = ProjectState::default();
    apply(&paths, pr, &full, &mut st).unwrap();
    assert!(pr.join("CLAUDE.md").is_file());
    assert!(pr.join(".claude/settings.local.json").is_file());

    // You edit the subagent file: samekit leaves it.
    let agent = pr.join(format!(".claude/agents/{SEARCHER}.md"));
    fs::write(&agent, "mine now").unwrap();
    let lines = apply(&paths, pr, &Plan::default(), &mut st).unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("was edited after samekit wrote it")),
        "{lines:?}"
    );
    assert_eq!(read(&agent), "mine now");
    // Files samekit created are gone again.
    assert!(!pr.join("CLAUDE.md").exists());
    assert!(!pr.join(".claude/settings.local.json").exists());

    // An existing subagent with samekit's name that samekit didn't write isn't replaced.
    let mut st = ProjectState::default();
    apply(&paths, pr, &full, &mut st).unwrap();
    assert_eq!(read(&agent), "mine now");
    assert!(st.waiting.iter().any(|w| w.contains("isn't samekit's")));
    assert!(
        !pr.join("CLAUDE.md").exists(),
        "no line pointing at someone else's file"
    );
}

#[test]
fn removes_only_its_own_block() {
    for original in ["a\n", "a", "a\n\n", "# Title\n\nbody\n", "x\r\n"] {
        let home = TempDir::new().unwrap();
        let paths = SameKitPaths::from_home(home.path().to_path_buf());
        let project = TempDir::new().unwrap();
        let md = project.path().join("CLAUDE.md");
        fs::write(&md, original).unwrap();
        let mut st = ProjectState::default();
        let plan = Plan {
            searcher: Some(want("claude-haiku-5-5", "Haiku 5.5")),
            ..Plan::default()
        };
        apply(&paths, project.path(), &plan, &mut st).unwrap();
        assert!(read(&md).contains("samekit-searcher"));
        apply(&paths, project.path(), &Plan::default(), &mut st).unwrap();
        assert_eq!(read(&md), original, "{original:?}");
    }
    assert_eq!(without_block("no block here\n", "\n"), "no block here\n");
}

#[test]
fn formats_utc_times() {
    assert_eq!(utc(0), "1970-01-01 00:00 UTC");
    assert_eq!(utc(1_796_896_800), "2026-12-10 10:00 UTC");
    assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
}

#[test]
fn command_turns_on_and_off() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_samekit"))
            // Without `agy` on the PATH, so the test doesn't ask Antigravity for its models.
            .env("PATH", "/usr/bin:/bin")
            .arg("--home")
            .arg(home.path())
            .args(["optimize", "autopilot"])
            .args(args)
            .arg("--project")
            .arg(project.path())
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let (ok, out) = run(&["run"]);
    assert!(!ok, "run needs it on: {out}");
    let (ok, out) = run(&["on", "--dry-run"]);
    assert!(ok && out.contains("change nothing yet"), "{out}");
    let (ok, out) = run(&["on"]);
    assert!(ok && out.contains("Autopilot is on for"), "{out}");
    assert!(
        out.contains("No Claude Code responses in this project"),
        "{out}"
    );
    let (ok, out) = run(&["status"]);
    assert!(ok && out.contains("no changes yet"), "{out}");
    assert!(home
        .path()
        .join(".samekit/optimize-autopilot.log")
        .is_file());
    let (ok, out) = run(&["off"]);
    assert!(ok && out.starts_with("Autopilot is off for"), "{out}");
    let (_, out) = run(&["status"]);
    assert!(out.starts_with("Autopilot is off for"), "{out}");
}
