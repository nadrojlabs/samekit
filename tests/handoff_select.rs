//! Picking the session: newest first, `--from`, `--session`, skipping the session the command
//! runs inside of, projects that moved folders, plus `--list` and `--check`.

use samekit::handoff::project::RootSource;
use samekit::handoff::{
    build_handoff, check_harnesses, current_sessions, list_sessions, HandoffOptions, Selection,
};
use samekit::model::Harness;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const CLAUDE_ID: &str = "11111111-2222-3333-4444-555555555555";
const CODEX_ID: &str = "0b0b0b0b-1111-7222-8333-444444444444";

struct Env {
    _tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
}

/// HOME with a one-commit git repo at `code/app`.
fn setup() -> Env {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let repo = home.join("code/app");
    fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["-c", "init.defaultBranch=main"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    fs::write(repo.join("README.md"), "app\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "Initial commit"]);
    Env {
        _tmp: tmp,
        home,
        repo,
    }
}

fn fill(sample: &str, home: &Path, project: &Path) -> String {
    sample
        .replace("{{HOME}}", &home.display().to_string())
        .replace("{{PROJECT}}", &project.display().to_string())
}

fn set_age(path: &Path, secs_ago: u64) {
    let t = SystemTime::now() - Duration::from_secs(secs_ago);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

/// A Claude Code session that worked on `project`, `secs_ago` old.
fn add_claude(env: &Env, id: &str, project: &Path, secs_ago: u64) -> PathBuf {
    let dir = env.home.join(".claude/projects/-encoded");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{id}.jsonl"));
    let sample = include_str!("fixtures/handoff/claude/session.jsonl");
    fs::write(&path, fill(sample, &env.home, project)).unwrap();
    set_age(&path, secs_ago);
    path
}

/// A Codex session that worked on `project`, `secs_ago` old.
fn add_codex(env: &Env, project: &Path, secs_ago: u64) -> PathBuf {
    let dir = env.home.join(".codex/sessions/2026/12/03");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("rollout-2026-12-03T10-00-00-{CODEX_ID}.jsonl"));
    let sample = include_str!("fixtures/handoff/codex/rollout.jsonl");
    fs::write(&path, fill(sample, &env.home, project)).unwrap();
    set_age(&path, secs_ago);
    fs::write(
        env.home.join(".codex/session_index.jsonl"),
        include_str!("fixtures/handoff/codex/session_index.jsonl"),
    )
    .unwrap();
    path
}

fn options(env: &Env, cwd: &Path, select: Selection) -> HandoffOptions {
    HandoffOptions {
        cwd: cwd.to_path_buf(),
        home: env.home.clone(),
        write_file: false,
        clipboard: false,
        known_secrets: Vec::new(),
        harnesses: Vec::new(),
        select,
    }
}

fn picked(env: &Env, select: Selection) -> Option<String> {
    let report = build_handoff(&options(env, &env.repo, select)).unwrap();
    report.session.map(|s| s.harness)
}

#[test]
fn newest_session_wins_and_from_narrows_the_harness() {
    let env = setup();
    add_claude(&env, CLAUDE_ID, &env.repo, 600);
    add_codex(&env, &env.repo, 60);

    assert_eq!(picked(&env, Selection::default()).as_deref(), Some("codex"));
    let from_claude = Selection {
        from: Some(Harness::Claude),
        ..Default::default()
    };
    assert_eq!(picked(&env, from_claude).as_deref(), Some("claude"));

    // --from a harness with no session for this project: git-only, saying which harness.
    let from_grok = Selection {
        from: Some(Harness::Cursor),
        ..Default::default()
    };
    let report = build_handoff(&options(&env, &env.repo, from_grok)).unwrap();
    assert!(report.session.is_none());
    assert_eq!(
        report.fallback_reason.as_deref(),
        Some("no Grok Build session found for this project in the last 7 days")
    );
}

#[test]
fn the_session_running_the_command_is_skipped() {
    let env = setup();
    add_claude(&env, CLAUDE_ID, &env.repo, 600);
    add_codex(&env, &env.repo, 60);

    // Run from inside the newer Codex session: the handoff comes from the Claude session.
    let inside_codex = Selection {
        exclude: vec![(Harness::Codex, CODEX_ID.to_string())],
        ..Default::default()
    };
    let report = build_handoff(&options(&env, &env.repo, inside_codex)).unwrap();
    assert_eq!(report.session.as_ref().unwrap().harness, "claude");
    let skipped = report.skipped_current.unwrap();
    assert_eq!(
        (skipped.harness.as_str(), skipped.session_id.as_str()),
        ("codex", CODEX_ID)
    );

    // With no other session, it is git-only and says so.
    let both = Selection {
        exclude: vec![
            (Harness::Codex, CODEX_ID.to_string()),
            (Harness::Claude, CLAUDE_ID.to_string()),
        ],
        ..Default::default()
    };
    let report = build_handoff(&options(&env, &env.repo, both)).unwrap();
    assert!(report.session.is_none());
    assert_eq!(
        report.fallback_reason.as_deref(),
        Some("no other harness session found for this project in the last 7 days")
    );

    // Naming the session explicitly overrides the exclusion.
    let explicit = Selection {
        session: Some(CODEX_ID.to_string()),
        exclude: vec![(Harness::Codex, CODEX_ID.to_string())],
        ..Default::default()
    };
    assert_eq!(picked(&env, explicit).as_deref(), Some("codex"));
}

#[test]
fn current_sessions_come_from_harness_environment_variables() {
    let vars = |name: &str| match name {
        "CLAUDE_CODE_SESSION_ID" => Some("abc".to_string()),
        "CODEX_THREAD_ID" => Some("  ".to_string()), // blank: ignored
        "CURSOR_CONVERSATION_ID" => Some("def".to_string()),
        _ => None,
    };
    assert_eq!(
        current_sessions(vars),
        vec![
            (Harness::Claude, "abc".to_string()),
            (Harness::Cursor, "def".to_string())
        ]
    );
    assert!(current_sessions(|_| None).is_empty());
}

#[test]
fn session_flag_picks_a_moved_project_and_maps_its_paths() {
    let env = setup();
    // The session ran when the project lived at ~/Documents/app; it is now ~/code/app.
    let old = env.home.join("Documents/app");
    add_codex(&env, &old, 60);

    // Without --session nothing matches the new folder.
    let report = build_handoff(&options(&env, &env.repo, Selection::default())).unwrap();
    assert!(report.session.is_none());

    // With a prefix of the id, the session is used and its edits land in the current folder.
    let select = Selection {
        session: Some("0B0B0B0B".to_string()), // case-insensitive
        ..Default::default()
    };
    let report = build_handoff(&options(&env, &env.repo, select)).unwrap();
    assert_eq!(report.session.as_ref().unwrap().session_id, CODEX_ID);
    assert_eq!(report.moved_from.as_deref(), Some(old.as_path()));
    assert!(report
        .markdown
        .contains("(moved from `~/Documents/app`; paths below use the new folder)"));
    assert!(
        report.markdown.contains("## Files edited in project (2)"),
        "{}",
        report.markdown
    );
    assert!(report.markdown.contains("- `src/upload.rs` ×1"));
    assert!(!report.markdown.contains("Documents/app/src"));
    // The other project the session touched is still listed.
    assert!(report
        .markdown
        .contains("`~/code/design-tokens/limits.json`"));

    // --list finds the project's new folder, so the menu bar can hand it off from there.
    let rows = list_sessions(&env.home, &[], &Selection::default(), 10);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].project.as_deref(), Some(env.repo.as_path()));
    assert_eq!(rows[0].moved_from.as_deref(), Some(old.as_path()));
    assert!(rows[0].project_exists);

    // Handing off from the folder --list reports (what the menu bar does) maps the paths too.
    let select = Selection {
        session: Some(rows[0].session_id.clone()),
        ..Default::default()
    };
    let report = build_handoff(&options(&env, rows[0].project.as_ref().unwrap(), select)).unwrap();
    assert_eq!(report.moved_from.as_deref(), Some(old.as_path()));
    assert!(report.markdown.contains("- `src/upload.rs` ×1"));
}

#[test]
fn list_keeps_a_deleted_project_flagged_as_missing() {
    let env = setup();
    let gone = env.home.join("Documents/deleted-app");
    add_codex(&env, &gone, 60);
    let rows = list_sessions(&env.home, &[], &Selection::default(), 10);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].project.as_deref(), Some(gone.as_path()));
    assert!(rows[0].moved_from.is_none());
    assert!(!rows[0].project_exists);
}

#[test]
fn session_flag_outside_a_project_uses_the_sessions_project() {
    let env = setup();
    add_codex(&env, &env.repo, 60);
    let elsewhere = env.home.join("Downloads");
    fs::create_dir_all(&elsewhere).unwrap();

    let select = Selection {
        session: Some(CODEX_ID[..8].to_string()),
        ..Default::default()
    };
    let report = build_handoff(&options(&env, &elsewhere, select)).unwrap();
    assert_eq!(report.project, env.repo);
    assert_eq!(report.project_source, RootSource::Edits);
}

#[test]
fn session_flag_reports_unknown_and_ambiguous_ids() {
    let env = setup();
    add_claude(&env, CLAUDE_ID, &env.repo, 600);
    add_claude(&env, "11111111-9999-3333-4444-555555555555", &env.repo, 300);
    let try_id = |id: &str| {
        let select = Selection {
            session: Some(id.to_string()),
            ..Default::default()
        };
        build_handoff(&options(&env, &env.repo, select))
            .map(|r| r.session.unwrap().session_id)
            .map_err(|e| e.to_string())
    };

    let err = try_id("ffff").unwrap_err();
    assert!(err.starts_with("No session matches `ffff`"), "{err}");
    let err = try_id("1111").unwrap_err();
    assert!(err.starts_with("`1111` matches 2 sessions"), "{err}");
    assert!(err.contains(CLAUDE_ID), "{err}");
    assert_eq!(try_id("11111111-2").unwrap(), CLAUDE_ID);
    assert!(try_id(" ").unwrap_err().contains("needs a session id"));
}

#[test]
fn list_shows_recent_sessions_across_harnesses() {
    let env = setup();
    add_claude(&env, CLAUDE_ID, &env.repo, 600);
    add_codex(&env, &env.repo, 60);
    // Outside the 7-day window: not listed.
    let old = add_claude(&env, "22222222-2222-3333-4444-555555555555", &env.repo, 0);
    set_age(&old, 8 * 24 * 3600);

    let select = Selection {
        exclude: vec![(Harness::Codex, CODEX_ID.to_string())],
        ..Default::default()
    };
    let rows = list_sessions(&env.home, &[], &select, 10);
    let summary: Vec<(&str, &str, bool)> = rows
        .iter()
        .map(|r| (r.harness.as_str(), r.session_id.as_str(), r.current))
        .collect();
    assert_eq!(
        summary,
        vec![("codex", CODEX_ID, true), ("claude", CLAUDE_ID, false)]
    );

    let codex = &rows[0];
    assert_eq!(codex.title.as_deref(), Some("Rate limit uploads"));
    assert_eq!(codex.project.as_deref(), Some(env.repo.as_path()));
    assert!(codex.project_exists);
    assert_eq!(
        (codex.context_tokens, codex.context_limit),
        (Some(64_500), Some(272_000))
    );
    assert_eq!(codex.rate_limit_percent, Some(83.0));
    assert!(codex.error.is_none());

    // The limit and --from apply.
    assert_eq!(
        list_sessions(&env.home, &[], &Selection::default(), 1).len(),
        1
    );
    let from_claude = Selection {
        from: Some(Harness::Claude),
        ..Default::default()
    };
    let rows = list_sessions(&env.home, &[], &from_claude, 10);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].harness, "claude");
}

#[test]
fn check_reports_parser_health_per_harness() {
    let env = setup();
    add_claude(&env, CLAUDE_ID, &env.repo, 600);
    add_codex(&env, &env.repo, 60);

    let checks = check_harnesses(&env.home, &[Harness::Claude, Harness::Codex]);
    let status: Vec<(&str, &str)> = checks
        .iter()
        .map(|c| (c.harness.as_str(), c.status.as_str()))
        .collect();
    assert_eq!(
        status,
        vec![
            ("claude", "warnings"),
            ("antigravity", "turned off"),
            ("codex", "warnings"),
            ("cursor", "turned off"),
        ]
    );
    let codex = &checks[2];
    assert_eq!(codex.session_id.as_deref(), Some(CODEX_ID));
    assert_eq!(codex.harness_version.as_deref(), Some("0.180.0"));
    assert_eq!(
        (codex.user_messages, codex.edits, codex.commands),
        (3, 4, 3)
    );
    assert_eq!(
        codex.warnings,
        vec![
            "unknown item type `BrandNewItem`",
            "1 malformed line(s) skipped"
        ]
    );

    // With every harness on, one without sessions says so.
    let all = check_harnesses(&env.home, &[]);
    assert_eq!(all[1].status, "no sessions");
    assert_eq!(all[1].recent_sessions, 0);
}

/// `samekit harness handoff` saves which harnesses to hand off from, separately from the sync
/// list, and `samekit handoff` follows it. Runs the real binary against a temporary home.
#[test]
fn harness_handoff_setting_limits_the_handoff() {
    let env = setup();
    add_claude(&env, CLAUDE_ID, &env.repo, 600);
    add_codex(&env, &env.repo, 60);
    let config = env.home.join(".samekit/machine.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    // Sync is limited to Claude Code; that must not limit handoffs.
    fs::write(
        &config,
        "machine_name = \"test\"\nactive_profiles = [\"shared\"]\ndefault_profile = \"shared\"\nenabled_harnesses = [\"claude\"]\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_samekit"))
            .arg("--home")
            .arg(&env.home)
            .args(args)
            .current_dir(&env.repo)
            // As a shell would set it: the symlinked form the session logs also use.
            .env("PWD", &env.repo)
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("CURSOR_CONVERSATION_ID")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        (out.status.success(), text)
    };
    let picked = || {
        let (ok, out) = run(&["--json", "handoff", "--stdout"]);
        assert!(ok, "{out}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        v["session"]["harness"].as_str().map(str::to_string)
    };

    // Default: every harness, so the newer Codex session wins despite the sync list.
    let (ok, out) = run(&["harness", "handoff"]);
    assert!(
        ok && out.contains("every harness with sessions on this machine"),
        "{out}"
    );
    assert_eq!(picked().as_deref(), Some("codex"));

    // Limit handoffs to Claude Code.
    let (ok, out) = run(&["harness", "handoff", "claude"]);
    assert!(
        ok && out.contains("now hands off from Claude Code"),
        "{out}"
    );
    assert!(fs::read_to_string(&config)
        .unwrap()
        .contains("handoff_harnesses = [\"claude\"]"));
    assert_eq!(picked().as_deref(), Some("claude"));
    let (_, out) = run(&["handoff", "--check"]);
    assert!(
        out.contains("Codex CLI    turned off (samekit harness handoff)"),
        "{out}"
    );
    // An explicit --from still reaches a harness left out.
    let (ok, out) = run(&["--json", "handoff", "--stdout", "--from", "codex"]);
    assert!(ok && out.contains("\"harness\": \"codex\""), "{out}");

    // Unsupported harnesses are refused; --all resets and leaves no key behind.
    let (ok, out) = run(&["harness", "handoff", "gemini"]);
    assert!(
        !ok && out.contains("Gemini CLI handoffs aren't supported yet"),
        "{out}"
    );
    let (ok, _) = run(&["harness", "handoff", "--all"]);
    assert!(ok);
    let saved = fs::read_to_string(&config).unwrap();
    assert!(!saved.contains("handoff_harnesses"), "{saved}");
    assert!(
        saved.contains("enabled_harnesses = [\"claude\"]"),
        "{saved}"
    );
    assert_eq!(picked().as_deref(), Some("codex"));
}

/// `--warnings`: context against the window (estimated for Claude Code from its model) and the
/// Codex rate limit, which counts only until its window resets.
#[test]
fn warnings_flag_sessions_near_their_limits() {
    use samekit::handoff::limits::{limit_warnings, Thresholds};
    let env = setup();
    add_claude(&env, CLAUDE_ID, &env.repo, 600);
    add_codex(&env, &env.repo, 60);
    // Before the Codex fixture's weekly window resets (secondary: 83% used).
    let before_reset = SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_378_000);
    let thresholds = Thresholds {
        context: 40,
        rate_limit: 80,
    };

    let found = limit_warnings(&env.home, &[], thresholds, before_reset);
    let summary: Vec<(&str, &str, u64)> = found
        .iter()
        .map(|w| (w.harness.as_str(), w.kind.as_str(), w.percent))
        .collect();
    // Claude: 85,005 of an estimated 200,000 = 42%. Codex context is 23% of 272,000.
    assert_eq!(
        summary,
        [("claude", "context", 42), ("codex", "rate_limit", 83)]
    );
    assert_eq!(
        found[1].message,
        "Codex CLI is at 83% of its rate limit. Prepare a handoff?"
    );
    assert_eq!(found[1].resets_at, Some(1_796_900_000));

    // Defaults (85% context): only the rate limit.
    let found = limit_warnings(&env.home, &[], Thresholds::default(), before_reset);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, "rate_limit");

    // Once the window has reset, the old reading no longer warns.
    let after_reset = SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_900_001);
    assert!(limit_warnings(&env.home, &[], Thresholds::default(), after_reset).is_empty());

    // The handoff harness setting applies here too.
    let found = limit_warnings(&env.home, &[Harness::Claude], thresholds, before_reset);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].harness, "claude");
}
