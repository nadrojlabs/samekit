//! Task classification for `samekit optimize`: one scenario per task type, plus how the
//! recent stretch and difficulty are judged.

use samekit::handoff::adapters::claude;
use samekit::handoff::digest::{Command, Edit, Msg, SessionDigest, TurnRecord};
use samekit::model::Harness;
use samekit::optimize::classify::{classify, label_turns, Difficulty, TaskType};
use std::io::Cursor;
use std::path::PathBuf;

const T0: u64 = 1_796_896_800; // 2026-12-10T10:00:00Z

/// A session under construction: responses one minute apart.
struct Session {
    d: SessionDigest,
    clock: u64,
}

impl Session {
    fn new() -> Self {
        Self {
            d: SessionDigest::new(Harness::Claude, "s"),
            clock: T0,
        }
    }

    fn say(mut self, text: &str) -> Self {
        self.clock += 10;
        self.d.user_messages.push(Msg {
            text: text.into(),
            at: Some(self.clock),
        });
        self
    }

    fn turn(mut self, tools: &[&str], edited: &[&str], failed: u32) -> Self {
        self.clock += 60;
        let at = Some(self.clock);
        for path in edited {
            self.d.edits.push(Edit {
                path: PathBuf::from(path),
                at: Some(self.clock + 1),
            });
        }
        self.d.turns.push(TurnRecord {
            at,
            model: Some("claude-opus-5-5".into()),
            tools: tools.iter().map(|t| t.to_string()).collect(),
            edits: edited.len() as u32,
            failed_commands: failed,
            ..TurnRecord::default()
        });
        self
    }

    fn turns(mut self, n: usize, tools: &[&str]) -> Self {
        for _ in 0..n {
            self = self.turn(tools, &[], 0);
        }
        self
    }

    /// A response that runs shell commands; `failed` marks which ones failed.
    fn run(mut self, commands: &[(&str, bool)]) -> Self {
        for (cmd, failed) in commands {
            self.d.commands.push(Command {
                cmd: cmd.to_string(),
                output_tail: String::new(),
                exit_code: Some(if *failed { 1 } else { 0 }),
                error: *failed,
                no_result: false,
            });
        }
        let failed = commands.iter().filter(|(_, f)| *f).count() as u32;
        let tools = vec!["Bash"; commands.len()];
        self.turn(&tools, &[], failed)
    }

    fn agent_says(mut self, text: &str) -> Self {
        self.d.last_agent_message = Some(text.into());
        self
    }
}

fn task(s: &Session) -> TaskType {
    classify(&s.d).expect("a classification").task
}

#[test]
fn search_and_read() {
    let s = Session::new()
        .say("Where is the retry logic for uploads?")
        .turns(6, &["Grep", "Read"])
        .turns(2, &["Glob"]);
    let c = classify(&s.d).unwrap();
    assert_eq!(c.task, TaskType::SearchRead);
    assert_eq!(c.difficulty, Difficulty::Normal);
    assert!(c
        .signals
        .iter()
        .any(|s| s.contains("8 of 8 responses only read")));
    assert!(c
        .signals
        .iter()
        .any(|s| s.contains("\u{201c}where is\u{201d}")));
}

#[test]
fn small_edit() {
    let s = Session::new()
        .say("Rename upload_file to send_file in src/upload.rs")
        .turn(&["Read"], &[], 0)
        .turn(&["Edit"], &["/w/src/upload.rs"], 0);
    assert_eq!(task(&s), TaskType::SmallEdit);
}

#[test]
fn standard_build() {
    let s = Session::new()
        .say("Add retries with backoff to the uploader and write tests")
        .turn(&["Read", "Read"], &[], 0)
        .turn(&["Edit"], &["/w/src/upload.rs"], 0)
        .turn(&["Write"], &["/w/src/backoff.rs"], 0)
        .turn(&["Edit", "Bash"], &["/w/tests/upload.rs"], 0);
    let c = classify(&s.d).unwrap();
    assert_eq!(c.task, TaskType::StandardBuild);
    assert!(c.signals.iter().any(|s| s == "3 edits across 3 files"));
}

#[test]
fn debug_and_difficulty() {
    let s = Session::new()
        .say("Why does the upload test fail on CI?")
        .turn(&["Bash"], &[], 1)
        .turn(&["Read"], &[], 0)
        .turn(&["Edit", "Bash"], &["/w/src/upload.rs"], 1);
    let c = classify(&s.d).unwrap();
    assert_eq!(c.task, TaskType::Debug);
    assert_eq!(c.difficulty, Difficulty::Normal);

    // The third failed run makes it harder: the pick moves up the ladder.
    let s = s.turn(&["Edit", "Bash"], &["/w/src/upload.rs"], 1);
    let c = classify(&s.d).unwrap();
    assert_eq!(c.task, TaskType::Debug);
    assert_eq!(c.difficulty, Difficulty::Hard);
}

#[test]
fn a_build_that_keeps_failing_becomes_debug() {
    let s = Session::new()
        .say("Implement the new export command")
        .turn(&["Write"], &["/w/src/export.rs"], 0)
        .turn(&["Edit", "Bash"], &["/w/src/main.rs"], 1)
        .turn(&["Edit", "Bash"], &["/w/src/export.rs"], 1)
        .turn(&["Bash"], &[], 1);
    assert_eq!(task(&s), TaskType::Debug);
}

#[test]
fn plan_or_decide() {
    let s = Session::new()
        .say("Should we store sessions in SQLite or in JSON files? Compare the trade-offs.")
        .turns(1, &["Read"])
        .turns(3, &[])
        .agent_says("Option A is simpler; option B scales better. Which would you like?");
    let c = classify(&s.d).unwrap();
    assert_eq!(c.task, TaskType::PlanDecide);
    assert!(c.signals.iter().any(|s| s.contains("asks you to decide")));
}

#[test]
fn writing_for_people() {
    let s = Session::new()
        .say("Draft the release notes for v0.3 from the changelog")
        .turns(1, &["Read"])
        .turn(&["Write"], &["/w/RELEASE_NOTES.md"], 0);
    assert_eq!(task(&s), TaskType::WritingForPeople);
}

#[test]
fn only_the_recent_stretch_counts() {
    // A long design discussion, then a run of searching: the search wins.
    let s = Session::new()
        .say("Let's plan the architecture for sync")
        .turns(12, &[])
        .say("ok, find every place that reads the config")
        .turns(12, &["Grep", "Read"]);
    assert_eq!(task(&s), TaskType::SearchRead);
}

#[test]
fn labels_follow_the_work_turn_by_turn() {
    let mut s = Session::new()
        .say("Let's plan the architecture for sync")
        .turns(4, &[])
        .say("ok, find every place that reads the config")
        .turns(12, &["Grep", "Read"]);
    // A subagent response takes the main chat's current type.
    s.d.turns.push(TurnRecord {
        at: Some(s.clock + 5),
        subagent: true,
        tools: vec!["Glob".into()],
        ..TurnRecord::default()
    });
    let labels = label_turns(&s.d);
    assert_eq!(labels.len(), s.d.turns.len());
    assert_eq!(labels[0], Some(TaskType::PlanDecide));
    assert_eq!(labels[3], Some(TaskType::PlanDecide));
    assert_eq!(labels[15], Some(TaskType::SearchRead));
    assert_eq!(labels[16], Some(TaskType::SearchRead)); // the subagent
}

#[test]
fn nothing_to_go_on() {
    assert_eq!(classify(&SessionDigest::new(Harness::Codex, "empty")), None);
}

#[test]
fn works_on_a_parsed_claude_session() {
    let d = claude::parse(
        Cursor::new(include_str!("fixtures/optimize/claude.jsonl")),
        "s1",
    )
    .unwrap();
    // "Find where uploads retry": one search, one edit with a failed run, one reply.
    let c = classify(&d).unwrap();
    assert_eq!(c.task, TaskType::SearchRead);
    assert_eq!(c.turns, 3); // the subagent's response isn't part of the main stretch
    assert_eq!(label_turns(&d).len(), d.turns.len());
}

#[test]
fn read_only_shell_commands_count_as_searching() {
    let s = Session::new()
        .say("Check how the GitHub API returns file contents")
        .run(&[("gh api repos/o/r/contents/src/lib.rs", false)])
        .run(&[("cd /w && rg -n retry src | head -20", false)])
        .run(&[("git log --oneline -10", false), ("cat Cargo.toml", false)])
        .turns(1, &["Read"]);
    let c = classify(&s.d).unwrap();
    assert_eq!(c.task, TaskType::SearchRead);
    assert!(c
        .signals
        .iter()
        .any(|s| s.contains("4 of 4 responses only read")));
}

#[test]
fn commands_that_change_things_are_not_searching() {
    let s = Session::new()
        .say("Get the build green")
        .run(&[("cargo build", false)])
        .run(&[("cargo test", false)])
        .run(&[("rg -n todo src", false), ("cargo fmt", false)]);
    let c = classify(&s.d).unwrap();
    // Running builds and tests, with nothing edited, is build work.
    assert_eq!(c.task, TaskType::StandardBuild);
    assert!(c
        .signals
        .iter()
        .any(|s| s.contains("3 of 3 responses ran builds or tests")));
}
