//! End-to-end: a temporary HOME and git repo, through `build_handoff`, to the written file.

use regex::Regex;
use samekit::handoff::output::Clipboard;
use samekit::handoff::{build_handoff, HandoffOptions, Selection};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

mod common;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        status.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// HOME with one git project in it: two commits, one modified file, one untracked file.
fn setup() -> (TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let repo = home.join("code/app");
    fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "Initial commit"]);
    fs::write(
        repo.join("src/main.rs"),
        "fn main() {\n    println!(\"hi\");\n}\n",
    )
    .unwrap();
    git(
        &repo,
        &[
            "commit",
            "-q",
            "-am",
            "Say hi with key sk-abcdefghijklmnopqrstu",
        ],
    );
    fs::write(
        repo.join("src/main.rs"),
        "fn main() {\n    println!(\"hello\");\n}\n",
    )
    .unwrap();
    fs::write(repo.join("notes.txt"), "todo\n").unwrap();
    (tmp, home, repo)
}

fn options(cwd: PathBuf, home: &Path) -> HandoffOptions {
    HandoffOptions {
        cwd,
        home: home.to_path_buf(),
        write_file: true,
        clipboard: false,
        known_secrets: vec!["keychain-value-123".to_string()],
        harnesses: Vec::new(),
        select: Selection::default(),
    }
}

/// Replaces the parts that change from run to run.
fn normalize(markdown: &str, tmp: &Path) -> String {
    let generated = Regex::new(r"\*\*Generated:\*\* .* UTC").unwrap();
    let commit = Regex::new(r"- [0-9a-f]{7,} (.*) \(.* ago\)").unwrap();
    let out = generated.replace_all(markdown, "**Generated:** <time>");
    let out = commit.replace_all(&out, "- <sha> $1 (<when>)");
    out.replace(&tmp.display().to_string(), "<tmp>")
}

#[test]
fn git_only_handoff_from_a_subfolder() {
    let (tmp, home, repo) = setup();
    let report = build_handoff(&options(repo.join("src"), &home)).unwrap();

    assert_eq!(report.project, repo);
    assert!(report.session.is_none());
    assert!(report.is_git_repo);
    assert_eq!(report.branch.as_deref(), Some("main"));
    assert_eq!(report.uncommitted, 2);
    assert_eq!(report.redactions, 1);
    assert!(report.git_exclude_added);
    assert!(matches!(report.clipboard, Clipboard::Skipped));

    let path = report.handoff_path.clone().unwrap();
    assert_eq!(path, repo.join(".samekit/handoff.md"));
    assert_eq!(fs::read_to_string(&path).unwrap(), report.markdown);

    let expected = "\
# Handoff (auto-generated from local logs and git, no LLM)

- **From:** git only (no harness session found for this project in the last 7 days)
- **Project:** `~/code/app`
- **Branch:** `main`
- **Generated:** <time>

## Recent commits

- <sha> Say hi with key [REDACTED] (<when>)
- <sha> Initial commit (<when>)

## Uncommitted git state (2 entries)

```
 M src/main.rs
?? notes.txt

1 file changed, 1 insertion(+), 1 deletion(-)
```

## Resume prompt

> You are picking up work another agent started. Read this handoff, run `git status` and `git diff` in `<tmp>/home/code/app`, then tell me in 2–3 sentences where things stand and what you think the next step is. Wait for my go-ahead before changing anything.
";
    assert_eq!(normalize(&report.markdown, tmp.path()), expected);

    // The clipboard prompt points at the written file by absolute path.
    assert!(report
        .resume_prompt
        .contains(&format!("Read `{}`", path.display())));

    // `.samekit/` is excluded locally and never shows up as untracked.
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|l| l == ".samekit/"));
    let status = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["status", "--short"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&status.stdout).contains(".samekit"));
}

#[test]
fn second_run_keeps_previous_and_does_not_duplicate_exclude() {
    let (_tmp, home, repo) = setup();
    let first = build_handoff(&options(repo.clone(), &home)).unwrap();
    fs::write(repo.join("HANDOFF.md"), "# my notes\n").unwrap();
    let second = build_handoff(&options(repo.clone(), &home)).unwrap();

    assert!(!second.git_exclude_added);
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.lines().filter(|l| *l == ".samekit/").count(), 1);
    assert_eq!(
        fs::read_to_string(repo.join(".samekit/handoff.prev.md")).unwrap(),
        first.markdown
    );
    assert!(second
        .markdown
        .contains("This project also has `HANDOFF.md`"));
    assert!(second
        .resume_prompt
        .contains("Also read the project's own `HANDOFF.md`"));
}

#[test]
fn stdout_mode_writes_nothing() {
    let (_tmp, home, repo) = setup();
    let mut opts = options(repo.clone(), &home);
    opts.write_file = false;
    opts.clipboard = true; // ignored without a file
    let report = build_handoff(&opts).unwrap();
    assert!(report.handoff_path.is_none());
    assert!(matches!(report.clipboard, Clipboard::Skipped));
    assert!(!repo.join(".samekit").exists());
    assert!(report.resume_prompt.contains("Read this handoff"));
}

#[test]
fn non_git_project_uses_marker_files() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let project = home.join("notes/plan");
    fs::create_dir_all(project.join("drafts")).unwrap();
    fs::write(project.join("README.md"), "# plan\n").unwrap();

    let report = build_handoff(&options(project.join("drafts"), &home)).unwrap();
    assert_eq!(report.project, project);
    assert!(!report.is_git_repo);
    assert!(report.markdown.contains("Not a git repository."));
    assert!(report.resume_prompt.contains("look at the files it lists"));
    assert!(project.join(".samekit/handoff.md").is_file());
}

#[test]
fn refuses_to_write_into_home() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let err = build_handoff(&options(home.clone(), &home)).unwrap_err();
    assert!(err.to_string().contains("No project found"), "{err}");
    assert!(!home.join(".samekit").exists());

    // Printing is still fine.
    let mut opts = options(home.clone(), &home);
    opts.write_file = false;
    assert!(build_handoff(&opts).is_ok());
}

/// A Claude Code session that worked on the repo (and briefly on a sibling repo) becomes a full
/// handoff. Compared with `tests/fixtures/handoff/claude/expected.md`; set
/// `SAMEKIT_UPDATE_GOLDEN=1` to rewrite that file after an intended change.
#[test]
fn claude_session_handoff_matches_golden() {
    let (tmp, home, repo) = setup();
    fs::create_dir_all(home.join("code/shared-lib/.git")).unwrap();
    let sample = include_str!("fixtures/handoff/claude/session.jsonl")
        .replace("{{HOME}}", &home.display().to_string())
        .replace("{{PROJECT}}", &repo.display().to_string());
    let sessions = home.join(".claude/projects/-encoded-uploader");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join("11111111-2222-3333-4444-555555555555.jsonl"),
        sample,
    )
    .unwrap();

    let report = build_handoff(&options(repo.clone(), &home)).unwrap();
    let session = report.session.as_ref().expect("session found");
    assert_eq!(session.harness, "claude");
    assert_eq!(
        session.title.as_deref(),
        Some("Uploader retries with backoff")
    );
    assert_eq!(report.also_touched, vec![home.join("code/shared-lib")]);
    assert!(report.fallback_reason.is_none());
    assert_eq!(report.parser_warnings.len(), 2);
    // The API key from the session (sk-...) and the commit message are both redacted.
    assert!(!report.markdown.contains("sk-fixture"));
    assert!(!report.markdown.contains("sk-abcdefghij"));

    let got = normalize(&report.markdown, tmp.path());
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handoff/claude/expected.md");
    if std::env::var_os("SAMEKIT_UPDATE_GOLDEN").is_some() {
        fs::write(&golden, &got).unwrap();
    }
    assert_eq!(got, fs::read_to_string(&golden).unwrap());
}

/// An Antigravity conversation launched from a parent folder that worked on the repo becomes a
/// full handoff, with `task.md` as the harness's own summary. Compared with
/// `tests/fixtures/handoff/antigravity/expected.md` (`SAMEKIT_UPDATE_GOLDEN=1` rewrites it).
#[test]
fn antigravity_session_handoff_matches_golden() {
    let (tmp, home, repo) = setup();
    fs::create_dir_all(home.join("code/design-tokens/.git")).unwrap();
    let fill = |s: &str| {
        s.replace("{{HOME}}", &home.display().to_string())
            .replace("{{PROJECT}}", &repo.display().to_string())
    };
    let root = home.join(".gemini/antigravity");
    let id = "aaaaaaaa-1111-2222-3333-444444444444";
    let logs = root.join("brain").join(id).join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("transcript_full.jsonl"),
        fill(include_str!(
            "fixtures/handoff/antigravity/transcript_full.jsonl"
        )),
    )
    .unwrap();
    fs::write(
        root.join("brain").join(id).join("task.md"),
        include_str!("fixtures/handoff/antigravity/task.md"),
    )
    .unwrap();
    fs::create_dir_all(root.join("annotations")).unwrap();
    fs::write(
        root.join("annotations").join(format!("{id}.pbtxt")),
        include_str!("fixtures/handoff/antigravity/annotations.pbtxt"),
    )
    .unwrap();

    let report = build_handoff(&options(repo.clone(), &home)).unwrap();
    let session = report.session.as_ref().expect("session found");
    assert_eq!(session.harness, "antigravity");
    assert_eq!(report.also_touched, vec![home.join("code/design-tokens")]);
    assert!(!report.markdown.contains("AIzaFixture"));

    let got = normalize(&report.markdown, tmp.path());
    let golden = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/handoff/antigravity/expected.md");
    if std::env::var_os("SAMEKIT_UPDATE_GOLDEN").is_some() {
        fs::write(&golden, &got).unwrap();
    }
    assert_eq!(got, fs::read_to_string(&golden).unwrap());
}

/// A Codex session launched in the repo becomes a full handoff with context %, rate limit and
/// the compaction summary. Compared with `tests/fixtures/handoff/codex/expected.md`
/// (`SAMEKIT_UPDATE_GOLDEN=1` rewrites it).
#[test]
fn codex_session_handoff_matches_golden() {
    let (tmp, home, repo) = setup();
    fs::create_dir_all(home.join("code/design-tokens/.git")).unwrap();
    let fill = |s: &str| {
        s.replace("{{HOME}}", &home.display().to_string())
            .replace("{{PROJECT}}", &repo.display().to_string())
    };
    let day = home.join(".codex/sessions/2026/12/03");
    fs::create_dir_all(&day).unwrap();
    fs::write(
        day.join("rollout-2026-12-03T10-00-00-0b0b0b0b-1111-7222-8333-444444444444.jsonl"),
        fill(include_str!("fixtures/handoff/codex/rollout.jsonl")),
    )
    .unwrap();
    fs::write(
        home.join(".codex/session_index.jsonl"),
        include_str!("fixtures/handoff/codex/session_index.jsonl"),
    )
    .unwrap();

    let report = build_handoff(&options(repo.clone(), &home)).unwrap();
    let session = report.session.as_ref().expect("session found");
    assert_eq!(session.harness, "codex");
    assert_eq!(report.also_touched, vec![home.join("code/design-tokens")]);
    assert!(!report.markdown.contains("sk-fixture"));

    let got = normalize(&report.markdown, tmp.path());
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handoff/codex/expected.md");
    if std::env::var_os("SAMEKIT_UPDATE_GOLDEN").is_some() {
        fs::write(&golden, &got).unwrap();
    }
    assert_eq!(got, fs::read_to_string(&golden).unwrap());
}

/// A Grok Build chat opened on the repo becomes a full handoff, read from a SQLite database
/// built from `tests/fixtures/handoff/grok/state.json`. Compared with
/// `tests/fixtures/handoff/grok/expected.md` (`SAMEKIT_UPDATE_GOLDEN=1` rewrites it).
#[test]
fn grok_session_handoff_matches_golden() {
    let (tmp, home, repo) = setup();
    fs::create_dir_all(home.join("code/shared-config/.git")).unwrap();
    let state = include_str!("fixtures/handoff/grok/state.json")
        .replace("{{HOME}}", &home.display().to_string())
        .replace("{{PROJECT}}", &repo.display().to_string());
    common::write_grok_db(
        &home.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb"),
        &state,
    );

    let report = build_handoff(&options(repo.clone(), &home)).unwrap();
    let session = report.session.as_ref().expect("session found");
    assert_eq!(session.harness, "cursor");
    assert_eq!(report.also_touched, vec![home.join("code/shared-config")]);
    assert!(!report.markdown.contains("ghp_fixture"));

    let got = normalize(&report.markdown, tmp.path());
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handoff/grok/expected.md");
    if std::env::var_os("SAMEKIT_UPDATE_GOLDEN").is_some() {
        fs::write(&golden, &got).unwrap();
    }
    assert_eq!(got, fs::read_to_string(&golden).unwrap());
}

/// A chat that starts from a handoff links back to the session it continues: a "Continues"
/// line, the earlier log, and the earlier session's original ask.
#[test]
fn a_chat_started_from_a_handoff_links_back() {
    let (_tmp, home, repo) = setup();
    fs::create_dir_all(home.join("code/shared-lib/.git")).unwrap();
    let sample = include_str!("fixtures/handoff/claude/session.jsonl")
        .replace("{{HOME}}", &home.display().to_string())
        .replace("{{PROJECT}}", &repo.display().to_string());
    let sessions = home.join(".claude/projects/-encoded-uploader");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join("11111111-2222-3333-4444-555555555555.jsonl"),
        sample,
    )
    .unwrap();

    // First handoff: from the original session. It links to nothing and is recorded.
    let first = build_handoff(&options(repo.clone(), &home)).unwrap();
    assert!(first.continues.is_none());
    assert!(!first.markdown.contains("**Continues:**"));
    let records = samekit::handoff::history::load(&home);
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].session_id,
        "11111111-2222-3333-4444-555555555555"
    );

    // A new chat starts with the resume prompt, then works on.
    let id = "99999999-8888-7777-6666-555555555555";
    let cwd = repo.display().to_string();
    let line = |kind: &str, n: u32, message: serde_json::Value| {
        serde_json::json!({"type": kind, "isSidechain": false, "cwd": cwd, "sessionId": id,
                           "timestamp": format!("2099-01-01T00:00:{n:02}.000Z"),
                           "uuid": format!("x{n}"), "message": message})
        .to_string()
    };
    let log = [
        line(
            "user",
            1,
            serde_json::json!({"role": "user", "content": first.resume_prompt}),
        ),
        line(
            "assistant",
            2,
            serde_json::json!({"id": "a1", "role": "assistant", "model": "claude-sonnet-5-5",
                "content": [{"type": "text", "text": "Read it. Next: the retry cap."}]}),
        ),
        line(
            "user",
            3,
            serde_json::json!({"role": "user", "content": "cap the delay at 10 s, not 30"}),
        ),
    ]
    .join("\n");
    fs::write(sessions.join(format!("{id}.jsonl")), log + "\n").unwrap();

    let mut opts = options(repo.clone(), &home);
    opts.select.session = Some(id.into());
    let second = build_handoff(&opts).unwrap();
    let c = second.continues.as_ref().expect("links back");
    assert_eq!(c.session_id, "11111111-2222-3333-4444-555555555555");
    let md = &second.markdown;
    assert!(md.contains(
        "- **Continues:** Claude Code session `11111111-2222-3333-4444-555555555555`, handed off "
    ), "{md}");
    assert!(md.contains("Its log: `~/.claude/projects/-encoded-uploader/11111111-2222-3333-4444-555555555555.jsonl`."), "{md}");
    assert!(
        md.contains("- **Original ask** (from the earlier Claude Code session): Add a retry loop"),
        "{md}"
    );
    assert!(
        md.contains("  - cap the delay at 10 s, not 30")
            || md.contains("**Your last message:** cap the delay at 10 s, not 30"),
        "{md}"
    );
    let goal = &md[md.find("## Goal").unwrap()..md.find("## Resume prompt").unwrap()];
    assert!(!goal.contains("You are picking up work"), "{goal}");
    assert_eq!(samekit::handoff::history::load(&home).len(), 2);
}
