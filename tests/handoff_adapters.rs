//! Per-harness parsing against synthetic session samples in `tests/fixtures/handoff/`.
//! Samples use `{{HOME}}` and `{{PROJECT}}` placeholders, filled in per test.

use samekit::handoff::adapters::antigravity::{self, AntigravityAdapter};
use samekit::handoff::adapters::claude::{self, ClaudeAdapter};
use samekit::handoff::adapters::codex::{self, CodexAdapter};
use samekit::handoff::adapters::grok::GrokAdapter;
use samekit::handoff::adapters::SessionAdapter;
use samekit::handoff::digest::SessionRef;
use samekit::model::Harness;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

mod common;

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

const AG_TRANSCRIPT: &str = include_str!("fixtures/handoff/antigravity/transcript_full.jsonl");
const AG_TASK: &str = include_str!("fixtures/handoff/antigravity/task.md");
const AG_WALKTHROUGH: &str = include_str!("fixtures/handoff/antigravity/walkthrough.md");
const AG_ANNOTATION: &str = include_str!("fixtures/handoff/antigravity/annotations.pbtxt");
const AG_SUBAGENT: &str = include_str!("fixtures/handoff/antigravity/subagent_transcript.jsonl");
const AG_ID: &str = "aaaaaaaa-1111-2222-3333-444444444444";

#[test]
fn antigravity_transcript_parses_into_a_digest() {
    let text = fill(AG_TRANSCRIPT, HOME, PROJECT);
    let d = antigravity::parse(Cursor::new(text), AG_ID).unwrap();

    assert_eq!(d.harness, Harness::Antigravity);
    assert_eq!(d.model.as_deref(), Some("gemini-4-pro"));
    assert_eq!(d.context_tokens, Some(43_500)); // last turn: 31,000 + 12,500 cached

    // Only text inside <USER_REQUEST>; settings changes and metadata are dropped.
    let users: Vec<&str> = d.user_messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        users,
        vec![
            format!("Add a dark mode toggle to the settings page in {PROJECT}/src/settings.tsx and persist the choice.").as_str(),
            "ok",
            "Also make the toggle respect the system theme by default.",
        ]
    );

    // Edits from current and older tool names, with JSON-encoded paths unwrapped.
    let edits: Vec<String> = d
        .edits
        .iter()
        .map(|e| e.path.display().to_string())
        .collect();
    assert_eq!(
        edits,
        vec![
            format!("{PROJECT}/src/settings.tsx"),
            format!("{PROJECT}/src/theme.ts"),
            format!(
                "{HOME}/.gemini/antigravity/brain/00000000-0000-0000-0000-000000000001/task.md"
            ),
            format!("{HOME}/code/design-tokens/colors.json"),
        ]
    );

    // Results matched by position within a turn. The interrupted turn's second command
    // gets no result, and the next turn's results don't shift onto it.
    let cmds: Vec<(&str, bool, Option<i32>, &str)> = d
        .commands
        .iter()
        .map(|c| (c.cmd.as_str(), c.error, c.exit_code, c.output_tail.as_str()))
        .collect();
    assert_eq!(
        cmds,
        vec![
            (
                "npm test",
                true,
                Some(1),
                "FAIL src/settings.test.tsx ⏎ ● toggle persists ⏎ Tests: 1 failed, 4 passed"
            ),
            ("npm run lint", false, Some(0), "No lint errors"),
            ("npm run build", false, None, ""),
            ("npm test", false, Some(0), "Tests: 6 passed"),
        ]
    );

    assert_eq!(
        d.last_agent_message.as_deref(),
        Some("Dark mode now follows the system theme by default and the choice is saved in localStorage. All 6 tests pass.")
    );
    assert_eq!(
        d.parser_warnings,
        vec![
            "unknown tool `brand_new_tool`".to_string(),
            "unknown step type `NEW_STEP_TYPE`".to_string(),
            "1 malformed line(s) skipped".to_string(),
        ]
    );
    let all = serde_json::to_string(&d).unwrap();
    assert!(!all.contains("must not appear"), "{all}");
}

/// Writes one Antigravity conversation folder: transcript, artifacts and title.
fn write_ag_conversation(root: &Path, id: &str, transcript: Option<&str>) -> PathBuf {
    let dir = root.join("brain").join(id);
    let logs = dir.join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    if let Some(t) = transcript {
        fs::write(logs.join("transcript_full.jsonl"), t).unwrap();
    }
    fs::write(dir.join("task.md"), AG_TASK).unwrap();
    fs::write(dir.join("walkthrough.md"), AG_WALKTHROUGH).unwrap();
    fs::create_dir_all(root.join("annotations")).unwrap();
    fs::write(
        root.join("annotations").join(format!("{id}.pbtxt")),
        AG_ANNOTATION,
    )
    .unwrap();
    dir
}

#[test]
fn antigravity_discovery_dedupes_and_skips_subagents() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let project = home.join("code/web");
    fs::create_dir_all(&project).unwrap();
    let transcript = fill(
        AG_TRANSCRIPT,
        &home.display().to_string(),
        &project.display().to_string(),
    );
    let app = home.join(".gemini/antigravity");
    let ide = home.join(".gemini/antigravity-ide");

    write_ag_conversation(&app, AG_ID, Some(&transcript));
    // An older copy of the same conversation in the IDE folder: the app copy wins.
    let old = write_ag_conversation(&ide, AG_ID, Some("{}"));
    let past = SystemTime::now() - Duration::from_secs(600);
    for f in [
        old.join(".system_generated/logs/transcript_full.jsonl"),
        old.join("task.md"),
        old.join("walkthrough.md"),
    ] {
        fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
    // A subagent: no title and a transcript that starts with a system message.
    let sub = app.join("brain/bbbbbbbb-1111-2222-3333-444444444444/.system_generated/logs");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("transcript_full.jsonl"), AG_SUBAGENT).unwrap();
    // An older conversation with artifacts only, and a helper folder that isn't a conversation.
    let artifacts_only = "cccccccc-1111-2222-3333-444444444444";
    let dir = app.join("brain").join(artifacts_only);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("implementation_plan.md"),
        format!("# Plan\n\nEdit {}/src/app.ts\n", project.display()),
    )
    .unwrap();
    fs::create_dir_all(app.join("brain/tempmediaStorage")).unwrap();

    let adapter = AntigravityAdapter;
    let mut found = adapter
        .discover(&home, SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    let ids: Vec<&str> = found.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec![AG_ID, artifacts_only]);
    let main = &found[0];
    assert!(
        main.path.starts_with(&app),
        "app copy wins: {}",
        main.path.display()
    );
    assert_eq!(main.title.as_deref(), Some("Dark mode \"toggle\""));

    // Matched by mentions, since Antigravity's workspace is often a parent folder.
    assert!(adapter.touches(main, &project));
    assert!(adapter.touches(main, &home.join("code/design-tokens")));
    assert!(!adapter.touches(main, &home.join("code/other")));
    assert!(adapter.touches(&found[1], &project)); // via its artifact

    let d = adapter.digest(main).unwrap();
    assert_eq!(d.title.as_deref(), Some("Dark mode \"toggle\""));
    assert_eq!(
        d.harness_summary.len(),
        1,
        "task.md only; walkthrough.md skipped"
    );
    assert!(d.harness_summary[0].starts_with("`task.md`: # Dark mode"));
    assert!(d.harness_summary[0].contains("- [ ] Follow system theme by default"));
    assert_eq!(
        d.harness_summary_note.as_deref(),
        Some("the agent's own artifacts")
    );

    let old_conv = adapter.digest(&found[1]).unwrap();
    assert!(old_conv.user_messages.is_empty());
    assert!(old_conv.harness_summary[0].starts_with("`implementation_plan.md`: # Plan"));
    assert_eq!(
        old_conv.parser_warnings,
        vec!["no transcript (older conversation): artifacts only".to_string()]
    );
}

const CODEX_ROLLOUT: &str = include_str!("fixtures/handoff/codex/rollout.jsonl");
const CODEX_INDEX: &str = include_str!("fixtures/handoff/codex/session_index.jsonl");
const CODEX_ID: &str = "0b0b0b0b-1111-7222-8333-444444444444";

#[test]
fn codex_rollout_parses_into_a_digest() {
    let text = fill(CODEX_ROLLOUT, HOME, PROJECT);
    let d = codex::parse(Cursor::new(text), CODEX_ID).unwrap();

    assert_eq!(d.harness, Harness::Codex);
    assert_eq!(d.launch_dir, Some(PathBuf::from(PROJECT)));
    assert_eq!(d.harness_version.as_deref(), Some("0.180.0"));
    assert_eq!(d.model.as_deref(), Some("gpt-6-codex")); // thread settings override the turn context
    assert_eq!(d.context_tokens, Some(64_500)); // cached input is already inside input_tokens
    assert_eq!(d.context_limit, Some(272_000));
    let rl = d.rate_limit.as_ref().unwrap();
    assert_eq!(
        (rl.used_percent, rl.resets_at, rl.reached),
        (83.0, Some(1_796_900_000), false)
    );
    assert_eq!(rl.plan.as_deref(), Some("plus"));

    // Typed messages only: the environment block and response_item copies are skipped.
    let users: Vec<&str> = d.user_messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        users,
        vec![
            "Add rate limiting to the /upload endpoint in the API, 10 requests per minute per user, and add tests.",
            "thanks",
            "Also share the limiter config with the design-tokens package.",
        ]
    );

    // Relative paths join the launch folder; the declined patch is left out.
    let edits: Vec<String> = d
        .edits
        .iter()
        .map(|e| e.path.display().to_string())
        .collect();
    assert_eq!(
        edits,
        vec![
            format!("{PROJECT}/src/upload.rs"),
            format!("{PROJECT}/src/limiter.rs"),
            // Paths within one change come back in the order the log lists them.
            format!("{HOME}/code/design-tokens/limits.json"),
            format!("{HOME}/Documents/Codex/2026-12-03/probe-x1/probe.rs"),
        ]
    );

    let cmds: Vec<(&str, bool, Option<i32>, &str)> = d
        .commands
        .iter()
        .map(|c| (c.cmd.as_str(), c.error, c.exit_code, c.output_tail.as_str()))
        .collect();
    assert_eq!(
        cmds,
        vec![
            ("cargo test upload", true, Some(101), "running 3 tests ⏎ test upload::limits ... FAILED ⏎ test result: FAILED. 2 passed; 1 failed"),
            ("rm -rf target", true, None, "(declined)"),
            ("OPENAI_API_KEY=sk-fixturefixturefixture1234 cargo test", false, Some(0), "running 4 tests ⏎ test result: ok. 4 passed; 0 failed"),
        ]
    );

    assert_eq!(
        d.last_agent_message.as_deref(),
        Some("Uploads are now limited to 10 per minute per user, and the limit lives in design-tokens/limits.json. All 4 tests pass.")
    );
    assert_eq!(d.harness_summary.len(), 1);
    assert!(d.harness_summary[0].starts_with("Summary: rate limiter added"));
    assert_eq!(
        d.parser_warnings,
        vec![
            "unknown item type `BrandNewItem`".to_string(),
            "1 malformed line(s) skipped".to_string(),
        ]
    );
    let all = serde_json::to_string(&d).unwrap();
    assert!(!all.contains("must not appear"), "{all}");
}

#[test]
fn codex_discovery_titles_and_touches() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let project = home.join("code/api");
    let other = home.join("code/other");
    fs::create_dir_all(&project).unwrap();
    let day = home.join(".codex/sessions/2026/12/03");
    fs::create_dir_all(&day).unwrap();
    let rollout = fill(
        CODEX_ROLLOUT,
        &home.display().to_string(),
        &project.display().to_string(),
    );
    fs::write(
        day.join(format!("rollout-2026-12-03T10-00-00-{CODEX_ID}.jsonl")),
        rollout,
    )
    .unwrap();
    fs::write(home.join(".codex/session_index.jsonl"), CODEX_INDEX).unwrap();
    // Not a rollout, and a file outside the date folders' depth: both ignored.
    fs::write(day.join("notes.jsonl"), "{}").unwrap();
    let deep = day.join("extra/deeper");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join(format!("rollout-x-{CODEX_ID}.jsonl")), "{}").unwrap();

    let adapter = CodexAdapter;
    let found = adapter
        .discover(&home, SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let s = &found[0];
    assert_eq!(s.id, CODEX_ID);
    assert_eq!(s.title.as_deref(), Some("Rate limit uploads")); // the later rename wins
    assert_eq!(s.hint_dir.as_deref(), Some(project.as_path()));
    assert!(adapter.touches(s, &project));
    assert!(adapter.touches(s, &home.join("code/design-tokens"))); // via an edit
    assert!(!adapter.touches(s, &other));

    let d = adapter.digest(s).unwrap();
    assert_eq!(d.title.as_deref(), Some("Rate limit uploads"));

    // Older sessions are outside the lookback window.
    assert!(adapter
        .discover(&home, SystemTime::now() + Duration::from_secs(60))
        .unwrap()
        .is_empty());
}

/// Opt-in check against a real Codex rollout file (read-only):
/// `SAMEKIT_REAL_CODEX_SESSION=~/.codex/sessions/.../rollout-....jsonl cargo test real_codex -- --ignored --nocapture`
#[test]
#[ignore]
fn real_codex_session_smoke() {
    let Ok(path) = std::env::var("SAMEKIT_REAL_CODEX_SESSION") else {
        eprintln!("set SAMEKIT_REAL_CODEX_SESSION to a rollout-*.jsonl file");
        return;
    };
    let file = fs::File::open(&path).unwrap();
    let started = std::time::Instant::now();
    let d = codex::parse(std::io::BufReader::new(file), "real").unwrap();
    eprintln!(
        "parsed in {:?}: model={:?} ctx={:?}/{:?} rate={:?} users={} edits={} commands={} failed={} final={} warnings={:?}",
        started.elapsed(),
        d.model,
        d.context_tokens,
        d.context_limit,
        d.rate_limit.as_ref().map(|r| (r.used_percent, r.plan.clone())),
        d.user_messages.len(),
        d.edits.len(),
        d.commands.len(),
        d.commands.iter().filter(|c| c.error).count(),
        d.last_agent_message.is_some(),
        d.parser_warnings
    );
}

const GROK_STATE: &str = include_str!("fixtures/handoff/grok/state.json");
const GROK_ID: &str = "c0c0c0c0-1111-4222-8333-444444444444";

#[test]
fn grok_database_discovery_and_digest() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let project = home.join("code/web");
    fs::create_dir_all(&project).unwrap();
    let db = home.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb");
    common::write_grok_db(
        &db,
        &fill(
            GROK_STATE,
            &home.display().to_string(),
            &project.display().to_string(),
        ),
    );

    let adapter = GrokAdapter;
    let mut found = adapter
        .discover(&home, SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    // Subagent, archived, draft and out-of-window chats are skipped; a chat without a folder stays.
    let ids: Vec<&str> = found.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec![GROK_ID, "f3f3f3f3-1111-4222-8333-444444444444"]);
    let s = &found[0];
    assert_eq!(s.harness, Harness::Cursor);
    assert_eq!(s.title.as_deref(), Some("Fix flaky upload test"));
    assert_eq!(s.hint_dir.as_deref(), Some(project.as_path()));
    assert_eq!(s.path, db);

    assert!(adapter.touches(s, &project));
    assert!(adapter.touches(s, &home.join("code/shared-config"))); // via a message in this chat
    assert!(!adapter.touches(s, &home.join("code/other")));
    assert!(!adapter.touches(&found[1], &project)); // no folder, no messages

    let d = adapter.digest(s).unwrap();
    assert_eq!(d.title.as_deref(), Some("Fix flaky upload test"));
    assert_eq!(d.launch_dir.as_deref(), Some(project.as_path()));
    assert_eq!(d.model.as_deref(), Some("grok-4.7-fast")); // the latest message's model, not "default"
    assert_eq!(
        (d.context_tokens, d.context_limit),
        (Some(97_800), Some(256_000))
    );

    // Messages in time order, though stored by bubble id; the other chat's bubble stays out.
    let users: Vec<&str> = d.user_messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        users,
        vec![
            "The upload test in tests/upload.test.ts fails about one run in five. Find the race and fix it without adding sleeps.",
            "ok",
            "Also bump the retry constant in the shared config package.",
        ]
    );

    // Relative paths join the workspace folder.
    let edits: Vec<PathBuf> = d.edits.iter().map(|e| e.path.clone()).collect();
    assert_eq!(
        edits,
        vec![
            project.join("src/upload.ts"),
            project.join("tests/upload.test.ts"),
            home.join("code/shared-config/retry.json"),
        ]
    );

    let cmds: Vec<(&str, bool, Option<i32>, &str, bool)> = d
        .commands
        .iter()
        .map(|c| {
            (
                c.cmd.as_str(),
                c.error,
                c.exit_code,
                c.output_tail.as_str(),
                c.no_result,
            )
        })
        .collect();
    assert_eq!(
        cmds,
        vec![
            (
                "npm test -- upload",
                true,
                Some(1),
                "FAIL tests/upload.test.ts ⏎ ● resolves after retry ⏎ Tests: 1 failed, 4 passed",
                false
            ),
            ("git push --force", true, None, "(declined)", false),
            (
                "GITHUB_TOKEN=ghp_fixturefixturefixturefixture1234 npm test",
                false,
                Some(0),
                "Tests: 5 passed",
                false
            ),
            ("npm run e2e", false, None, "", true),
        ]
    );
    assert_eq!(
        d.last_agent_message.as_deref(),
        Some("The race was the retry timer resolving before the upload promise. Uploads now await the retry, and all 5 tests pass.")
    );
    assert_eq!(
        d.parser_warnings,
        vec![
            "unknown tool `brand_new_tool`".to_string(),
            "1 malformed message(s) skipped".to_string(),
        ]
    );
    let all = serde_json::to_string(&d).unwrap();
    assert!(!all.contains("must not appear"), "{all}");
}

#[test]
fn grok_without_a_database_finds_nothing() {
    let tmp = TempDir::new().unwrap();
    let found = GrokAdapter
        .discover(tmp.path(), SystemTime::UNIX_EPOCH)
        .unwrap();
    assert!(found.is_empty());
}

/// Opt-in check against the real Grok Build database (read-only):
/// `SAMEKIT_REAL_GROK_HOME=$HOME cargo test real_grok -- --ignored --nocapture`
#[test]
#[ignore]
fn real_grok_database_smoke() {
    let Ok(home) = std::env::var("SAMEKIT_REAL_GROK_HOME") else {
        eprintln!("set SAMEKIT_REAL_GROK_HOME to the home folder holding the Grok Build database");
        return;
    };
    let started = std::time::Instant::now();
    let found = GrokAdapter
        .discover(Path::new(&home), SystemTime::UNIX_EPOCH)
        .unwrap();
    eprintln!(
        "discovered {} chat(s) in {:?}",
        found.len(),
        started.elapsed()
    );
    for s in &found {
        let started = std::time::Instant::now();
        let d = GrokAdapter.digest(s).unwrap();
        eprintln!(
            "  {} parsed in {:?}: model={:?} ctx={:?}/{:?} folder={} users={} edits={} commands={} failed={} final={} warnings={:?}",
            &s.id[..8.min(s.id.len())],
            started.elapsed(),
            d.model,
            d.context_tokens,
            d.context_limit,
            s.hint_dir.is_some(),
            d.user_messages.len(),
            d.edits.len(),
            d.commands.len(),
            d.commands.iter().filter(|c| c.error).count(),
            d.last_agent_message.is_some(),
            d.parser_warnings
        );
    }
}

/// Opt-in check against a real Antigravity conversation folder (read-only):
/// `SAMEKIT_REAL_AG_CONVERSATION=~/.gemini/antigravity/brain/<id> cargo test real_antigravity -- --ignored --nocapture`
#[test]
#[ignore]
fn real_antigravity_conversation_smoke() {
    let Ok(dir) = std::env::var("SAMEKIT_REAL_AG_CONVERSATION") else {
        eprintln!("set SAMEKIT_REAL_AG_CONVERSATION to a brain/<id> folder");
        return;
    };
    let dir = PathBuf::from(dir);
    let id = dir.file_name().unwrap().to_string_lossy().into_owned();
    let logs = dir.join(".system_generated/logs");
    let path = [
        logs.join("transcript_full.jsonl"),
        logs.join("transcript.jsonl"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .unwrap_or_else(|| dir.clone());
    let session = SessionRef {
        harness: Harness::Antigravity,
        id,
        path,
        modified: 0,
        title: None,
        hint_dir: None,
    };
    let started = std::time::Instant::now();
    let d = AntigravityAdapter.digest(&session).unwrap();
    eprintln!(
        "parsed in {:?}: model={:?} ctx={:?} users={} edits={} commands={} failed={} artifacts={} warnings={:?}",
        started.elapsed(),
        d.model,
        d.context_tokens,
        d.user_messages.len(),
        d.edits.len(),
        d.commands.len(),
        d.commands.iter().filter(|c| c.error).count(),
        d.harness_summary.len(),
        d.parser_warnings
    );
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
