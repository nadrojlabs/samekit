//! Names the kind of work a session is doing, from its digest and per-turn records. Fixed
//! rules, no model calls. Message text is read in memory only; nothing here stores it.
//!
//! The type describes the recent stretch (the last [`WINDOW`] responses), not one message, so a
//! single odd turn doesn't flip it.

use crate::handoff::digest::{Msg, SessionDigest, TurnRecord};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

/// Responses that make up the "recent stretch".
pub const WINDOW: usize = 12;

/// User messages, at most, whose wording counts toward one window.
const MESSAGES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskType {
    SearchRead,
    SmallEdit,
    StandardBuild,
    Debug,
    PlanDecide,
    WritingForPeople,
}

impl TaskType {
    /// Every type, in tie-break order: when two score the same, the one that needs the
    /// stronger model wins, so a tie never under-recommends.
    pub const ALL: [TaskType; 6] = [
        TaskType::Debug,
        TaskType::PlanDecide,
        TaskType::WritingForPeople,
        TaskType::StandardBuild,
        TaskType::SmallEdit,
        TaskType::SearchRead,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TaskType::SearchRead => "Search and read",
            TaskType::SmallEdit => "Small edit",
            TaskType::StandardBuild => "Standard build",
            TaskType::Debug => "Debug",
            TaskType::PlanDecide => "Plan or decide",
            TaskType::WritingForPeople => "Writing for people",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Difficulty {
    Normal,
    /// Moves the pick one step up the model ladder, e.g. after the third failed run.
    Hard,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Classification {
    pub task: TaskType,
    pub difficulty: Difficulty,
    /// Responses the decision was based on.
    pub turns: usize,
    /// Plain-language reasons, for `--why`. Never quotes message text, only matched keywords.
    pub signals: Vec<String>,
}

/// The task type of the session's recent stretch. `None` when there is nothing to go on.
pub fn classify(d: &SessionDigest) -> Option<Classification> {
    let main = main_steps(d);
    let window = &main[main.len().saturating_sub(WINDOW)..];
    classify_window(d, window, None, true)
}

/// One main-chat response with the shell commands it ran, where those can be matched up.
struct Step<'a> {
    rec: &'a TurnRecord,
    commands: Vec<&'a str>,
}

/// Main-chat responses in order, each with its commands. Every adapter adds a command to the
/// digest for each command tool call, in call order, so they line up; when the counts don't
/// match (an older log, say), commands are left out rather than guessed.
fn main_steps(d: &SessionDigest) -> Vec<Step<'_>> {
    let main: Vec<&TurnRecord> = d.turns.iter().filter(|t| !t.subagent).collect();
    let calls = |t: &TurnRecord| {
        t.tools
            .iter()
            .filter(|n| tool_kind(n) == ToolKind::Command)
            .count()
    };
    let aligned = main.iter().map(|t| calls(t)).sum::<usize>() == d.commands.len();
    let mut next = 0usize;
    main.into_iter()
        .map(|rec| {
            let commands = if aligned {
                let n = calls(rec);
                let v = d.commands[next..next + n]
                    .iter()
                    .map(|c| c.cmd.as_str())
                    .collect();
                next += n;
                v
            } else {
                Vec::new()
            };
            Step { rec, commands }
        })
        .collect()
}

/// A task type for every record in `d.turns`, in order, each judged on the stretch ending at
/// it (subagent records take the type of the main chat at that point). For reports of
/// tokens by task type.
pub fn label_turns(d: &SessionDigest) -> Vec<Option<TaskType>> {
    let main = main_steps(d);
    let mut labels = Vec::with_capacity(d.turns.len());
    let mut done = 0usize; // main records seen so far
    let mut current: Option<TaskType> = None;
    for turn in &d.turns {
        if !turn.subagent {
            done += 1;
            let window = &main[done.saturating_sub(WINDOW)..done];
            let next_at = main.get(done).and_then(|t| t.rec.at);
            // No signal means unknown: guessing from earlier work would misreport tokens.
            current = classify_window(d, window, next_at, false).map(|c| c.task);
        }
        labels.push(current);
    }
    labels
}

/// What one response's tool calls were for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolKind {
    Read,
    Edit,
    Command,
    Other,
}

/// Groups tool names across harnesses (Claude Code, Codex, Antigravity, Grok Build).
fn tool_kind(name: &str) -> ToolKind {
    let n = name.to_ascii_lowercase();
    if n.starts_with("mcp") {
        return ToolKind::Other;
    }
    const EDIT: &[&str] = &[
        "edit",
        "write",
        "multiedit",
        "notebookedit",
        "filechange",
        "write_file",
        "write_to_file",
        "replace_file_content",
        "multi_replace_file_content",
        "search_replace",
        "create_file",
        "delete_file",
    ];
    if EDIT.contains(&n.as_str()) || n.starts_with("edit_file") {
        return ToolKind::Edit;
    }
    if n == "bash" || n == "commandexecution" || n == "run_command" || n.starts_with("run_terminal")
    {
        return ToolKind::Command;
    }
    const READ: &[&str] = &[
        "read",
        "grep",
        "glob",
        "ls",
        "webfetch",
        "websearch",
        "notebookread",
        "find_by_name",
        "read_url_content",
    ];
    if READ.contains(&n.as_str())
        || n.contains("search")
        || n.contains("grep")
        || n.starts_with("read_file")
        || n.starts_with("view_")
        || n.starts_with("list_dir")
    {
        return ToolKind::Read;
    }
    ToolKind::Other
}

/// Keyword lists per type, matched on whole words, case-insensitive.
fn keywords() -> &'static [(TaskType, Regex)] {
    static KW: OnceLock<Vec<(TaskType, Regex)>> = OnceLock::new();
    KW.get_or_init(|| {
        let list: [(TaskType, &str); 6] = [
            (
                TaskType::SearchRead,
                r"where (is|are|do|does)|find|look for|search|summari[sz]e|explain|what does|how does|show me|walk me through",
            ),
            (
                TaskType::SmallEdit,
                r"rename|typo|format|bump|tweak|one[- ]line|nit|small change",
            ),
            (
                TaskType::StandardBuild,
                r"add|implement|build|create|write (unit |integration |e2e )?tests?|unit tests?|refactor|migrate|feature|support for",
            ),
            (
                TaskType::Debug,
                r"bug|error|failing|fails|broken|crash(es|ing)?|why (does|is|isn't|doesn't|did)|not working|exception|stack ?trace|regression|flaky",
            ),
            (
                TaskType::PlanDecide,
                r"plan|design|should (we|i)|compare|trade-?offs?|approach|architecture|options|pros and cons|recommend|strategy|which is better",
            ),
            (
                TaskType::WritingForPeople,
                r"e-?mail|pr description|write[- ]up|docs|documentation|release notes|readme|blog|announcement|changelog|newsletter|slack message|reply to",
            ),
        ];
        list.into_iter()
            .map(|(t, p)| {
                let re = Regex::new(&format!(r"(?i)\b({p})\b")).expect("valid keyword pattern");
                (t, re)
            })
            .collect()
    })
}

/// Judges one stretch of main-chat responses. `next_at` is when the response after the
/// stretch started (edits made after it belong to later work); `final_window` is true for the
/// session's current stretch, where the agent's last message also counts.
fn classify_window(
    d: &SessionDigest,
    window: &[Step<'_>],
    next_at: Option<u64>,
    final_window: bool,
) -> Option<Classification> {
    let start_at = window.first().and_then(|t| t.rec.at);
    let end_at = window.last().and_then(|t| t.rec.at);
    let messages = window_messages(&d.user_messages, start_at, end_at, final_window);
    if window.is_empty() && messages.is_empty() {
        return None;
    }

    // What the responses did.
    let n = window.len();
    let (mut search, mut talk, mut checks) = (0usize, 0usize, 0usize);
    let (mut edits, mut failed) = (0u32, 0u32);
    for step in window {
        let t = step.rec;
        // Commands that only look things up (`rg`, `cat`, `git log`, `gh api`) are reading.
        if step.commands.iter().any(|c| runs_build_or_tests(c)) {
            checks += 1;
        }
        let reads_only = !step.commands.is_empty() && step.commands.iter().all(|c| is_read_only(c));
        let kinds: Vec<ToolKind> = t
            .tools
            .iter()
            .map(|n| match tool_kind(n) {
                ToolKind::Command if reads_only => ToolKind::Read,
                kind => kind,
            })
            .collect();
        if kinds.is_empty() {
            talk += 1;
        } else if kinds.contains(&ToolKind::Read)
            && !kinds.contains(&ToolKind::Edit)
            && !kinds.contains(&ToolKind::Command)
        {
            search += 1;
        }
        edits += t.edits;
        failed += t.failed_commands;
    }

    // Which files: from the digest's timestamped edits when the stretch has times.
    let window_edits: Option<Vec<&Path>> = match (start_at, final_window) {
        (Some(start), true) => Some(edits_between(d, start, None)),
        (Some(start), false) => Some(edits_between(d, start, next_at)),
        (None, _) => None,
    };
    let (files, most_edits_one_file, docs_only) = match &window_edits {
        Some(paths) if !paths.is_empty() => {
            let mut per: HashMap<&Path, usize> = HashMap::new();
            for p in paths {
                *per.entry(p).or_default() += 1;
            }
            let docs = per.keys().all(|p| is_doc(p));
            (per.len(), per.values().copied().max().unwrap_or(0), docs)
        }
        // No paths: assume the edits went to one file.
        _ => (usize::from(edits > 0), edits as usize, false),
    };

    let mut score: HashMap<TaskType, i32> = HashMap::new();
    let mut signals = Vec::new();
    let mut add = |t: TaskType, points: i32| *score.entry(t).or_default() += points;

    if n > 0 {
        let share = search as f64 / n as f64;
        if share >= 0.6 {
            add(TaskType::SearchRead, 4);
        } else if share >= 0.3 {
            add(TaskType::SearchRead, 2);
        }
        if search > 0 {
            signals.push(format!("{search} of {n} responses only read or searched"));
        }
    }
    if n > 0 && checks * 10 >= n * 3 {
        add(TaskType::StandardBuild, 2);
        signals.push(format!("{checks} of {n} responses ran builds or tests"));
    }
    if edits > 0 {
        if files <= 1 && edits <= 2 {
            add(TaskType::SmallEdit, 3);
        }
        if files >= 2 {
            add(TaskType::StandardBuild, 3);
        }
        if edits >= 3 {
            add(TaskType::StandardBuild, 1);
        }
        if docs_only {
            add(TaskType::WritingForPeople, 2);
        }
        signals.push(match files {
            0 | 1 => format!("{edits} edit(s) to one file"),
            f => format!("{edits} edits across {f} files"),
        });
    }
    if failed > 0 {
        add(
            TaskType::Debug,
            match failed {
                1 => 2,
                2 => 4,
                // Three failed runs outweigh any build signal: the work is now debugging.
                _ => 7,
            },
        );
        if most_edits_one_file >= 3 {
            add(TaskType::Debug, 1);
        }
        signals.push(format!("{failed} failed command(s)"));
    }
    if edits == 0 && n > 0 && talk * 2 >= n {
        add(TaskType::PlanDecide, 2);
        add(TaskType::WritingForPeople, 1);
        signals.push(format!("{talk} of {n} responses used no tools"));
    }
    if final_window && edits == 0 && asks_a_question(d.last_agent_message.as_deref()) {
        add(TaskType::PlanDecide, 2);
        signals.push("the agent's last message asks you to decide".to_string());
    }
    for (task, re) in keywords() {
        if let Some(word) = messages.iter().find_map(|m| re.find(&m.text)) {
            add(
                *task,
                match task {
                    TaskType::WritingForPeople => 4,
                    TaskType::PlanDecide => 3,
                    _ => 2,
                },
            );
            signals.push(format!(
                "your message mentions \u{201c}{}\u{201d}",
                word.as_str().to_lowercase()
            ));
        }
    }

    let (task, best) = TaskType::ALL
        .iter()
        .map(|t| (*t, score.get(t).copied().unwrap_or(0)))
        .fold((TaskType::ALL[0], i32::MIN), |acc, cur| {
            if cur.1 > acc.1 {
                cur
            } else {
                acc
            }
        });
    if best <= 0 {
        return None;
    }
    let hard = failed >= 3 || (task == TaskType::Debug && most_edits_one_file >= 3);
    if hard {
        signals.push("repeated failures: harder than usual".to_string());
    }
    Some(Classification {
        task,
        difficulty: if hard {
            Difficulty::Hard
        } else {
            Difficulty::Normal
        },
        turns: n,
        signals,
    })
}

/// The user's wording that applies to a stretch: messages sent during it, plus the one that
/// started it, at most [`MESSAGES`]. Without times, the latest messages (current stretch only).
fn window_messages(
    all: &[Msg],
    start_at: Option<u64>,
    end_at: Option<u64>,
    final_window: bool,
) -> Vec<&Msg> {
    let chosen: Vec<&Msg> = match (start_at, end_at) {
        (Some(start), Some(end)) => {
            let mut v: Vec<&Msg> = all
                .iter()
                .filter(|m| m.at.is_some_and(|at| at >= start && at <= end))
                .collect();
            // The message that kicked the stretch off came just before its first response.
            if let Some(before) = all.iter().rev().find(|m| m.at.is_some_and(|at| at < start)) {
                v.insert(0, before);
            }
            v
        }
        _ if final_window => all.iter().collect(),
        _ => Vec::new(),
    };
    chosen[chosen.len().saturating_sub(MESSAGES)..].to_vec()
}

/// True when a shell command only reads: every program in it (split on `&&`, `||`, `;`, `|`
/// and new lines) is a lookup such as `rg`, `cat`, `ls`, `git log` or `gh api` without a
/// write method. Anything unknown counts as not read-only.
pub fn is_read_only(command: &str) -> bool {
    static SPLIT: OnceLock<Regex> = OnceLock::new();
    let split = SPLIT.get_or_init(|| Regex::new(r"&&|\|\||;|\||\n").expect("valid pattern"));
    const READERS: &[&str] = &[
        "rg",
        "grep",
        "egrep",
        "fgrep",
        "ag",
        "cat",
        "bat",
        "less",
        "head",
        "tail",
        "ls",
        "tree",
        "find",
        "fd",
        "wc",
        "file",
        "stat",
        "du",
        "df",
        "which",
        "whereis",
        "type",
        "pwd",
        "sort",
        "uniq",
        "cut",
        "tr",
        "nl",
        "column",
        "jq",
        "yq",
        "awk",
        "diff",
        "cmp",
        "basename",
        "dirname",
        "realpath",
        "readlink",
        "date",
        "uname",
        "whoami",
        "xxd",
        "hexdump",
        "strings",
        "md5",
        "shasum",
        "sha256sum",
        "printenv",
        "env",
    ];
    // Shell glue that neither reads nor writes on its own.
    const NEUTRAL: &[&str] = &[
        "cd", "echo", "printf", "export", "set", "true", "false", "test", "[", "[[", "for", "do",
        "done", "while", "if", "then", "else", "fi", "sleep",
    ];
    let mut programs = 0usize;
    for segment in split.split(command) {
        let words: Vec<&str> = segment
            .split_whitespace()
            .map(|w| w.trim_start_matches(['(', '{']))
            .skip_while(|w| ["do", "then", "else", "if", "while", "until", "!"].contains(w))
            .skip_while(|w| w.contains('=') && !w.starts_with('-')) // VAR=value prefixes
            .collect();
        let Some(&first) = words.first() else {
            continue;
        };
        if words.iter().any(|w| w.starts_with('>') || w.contains(">")) {
            return false; // redirects into a file
        }
        let program = first.rsplit('/').next().unwrap_or(first);
        let rest = &words[1..];
        let ok = if NEUTRAL.contains(&program) {
            continue;
        } else if READERS.contains(&program) {
            true
        } else {
            match program {
                "sed" => rest.contains(&"-n") && !rest.iter().any(|w| w.starts_with("-i")),
                "git" => {
                    rest.first().is_some_and(|sub| {
                        [
                            "log",
                            "show",
                            "diff",
                            "status",
                            "blame",
                            "grep",
                            "branch",
                            "rev-parse",
                            "ls-files",
                            "remote",
                            "describe",
                            "shortlog",
                            "reflog",
                        ]
                        .contains(sub)
                    }) && !rest
                        .iter()
                        .any(|w| ["-d", "-D", "-m", "add", "remove"].contains(w))
                }
                "gh" => {
                    let writes = rest.iter().any(|w| {
                        [
                            "-X",
                            "--method",
                            "-f",
                            "-F",
                            "--field",
                            "--raw-field",
                            "--input",
                        ]
                        .contains(w)
                    });
                    !writes
                        && match rest.first().copied() {
                            Some("api" | "search" | "status" | "browse") => true,
                            Some("pr" | "issue" | "repo" | "run" | "release" | "workflow") => {
                                rest.get(1).is_some_and(|v| {
                                    ["view", "list", "diff", "checks", "status"].contains(v)
                                })
                            }
                            _ => false,
                        }
                }
                "curl" => !rest.iter().any(|w| {
                    [
                        "-X",
                        "--request",
                        "-d",
                        "--data",
                        "-F",
                        "--form",
                        "-o",
                        "-O",
                        "-T",
                    ]
                    .contains(w)
                        || w.starts_with("--data")
                }),
                _ => false,
            }
        };
        if !ok {
            return false;
        }
        programs += 1;
    }
    programs > 0
}

/// True when a command builds, lints or tests code (`cargo test`, `npm run build`, `pytest`).
pub fn runs_build_or_tests(command: &str) -> bool {
    static RUNNER: OnceLock<Regex> = OnceLock::new();
    let runner = RUNNER.get_or_init(|| {
        Regex::new(
            r"(?:^|&&|;|\|\||\n)\s*(?:\w+=\S*\s+)*(?:cargo\s+(?:build|test|check|clippy|fmt|run)|(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?(?:build|test|lint|check|typecheck)|npx\s+(?:tsc|jest|vitest|eslint)|(?:uv\s+run\s+)?(?:pytest|ruff|mypy)|go\s+(?:build|test|vet)|make\b|swift\s+(?:build|test)|xcodebuild|tsc\b|gradle|mvn|dotnet\s+(?:build|test))",
        )
        .expect("valid pattern")
    });
    runner.is_match(command)
}

/// Paths edited from `start` up to (not including) `end`.
fn edits_between(d: &SessionDigest, start: u64, end: Option<u64>) -> Vec<&Path> {
    d.edits
        .iter()
        .filter(|e| {
            e.at.is_some_and(|at| at >= start && end.is_none_or(|end| at < end))
        })
        .map(|e| e.path.as_path())
        .collect()
}

fn is_doc(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("md" | "mdx" | "txt" | "rst" | "adoc")
    )
}

/// True when the agent ended by asking the user something or laying out options.
fn asks_a_question(message: Option<&str>) -> bool {
    let Some(m) = message.map(str::trim) else {
        return false;
    };
    m.ends_with('?') || {
        let lower = m.to_lowercase();
        lower.contains("option a")
            || lower.contains("options:")
            || lower.contains("which would you")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_tools_across_harnesses() {
        for read in [
            "Read",
            "Grep",
            "Glob",
            "grep_search",
            "view_file",
            "read_file_v2",
            "codebase_search",
            "list_dir",
        ] {
            assert_eq!(tool_kind(read), ToolKind::Read, "{read}");
        }
        for edit in [
            "Edit",
            "Write",
            "FileChange",
            "replace_file_content",
            "edit_file_v2",
            "search_replace",
        ] {
            assert_eq!(tool_kind(edit), ToolKind::Edit, "{edit}");
        }
        for cmd in [
            "Bash",
            "CommandExecution",
            "run_command",
            "run_terminal_command_v2",
        ] {
            assert_eq!(tool_kind(cmd), ToolKind::Command, "{cmd}");
        }
        for other in [
            "TodoWrite",
            "Task",
            "mcp__github__search_issues",
            "mcp_github_search",
        ] {
            assert_eq!(tool_kind(other), ToolKind::Other, "{other}");
        }
    }

    #[test]
    fn keywords_match_whole_words() {
        let kw = keywords();
        let debug = &kw.iter().find(|(t, _)| *t == TaskType::Debug).unwrap().1;
        assert!(debug.is_match("Why does the upload fail?"));
        assert!(debug.is_match("there's a BUG in login"));
        assert!(!debug.is_match("debugger setup")); // "bug" inside a word
        let build = &kw
            .iter()
            .find(|(t, _)| *t == TaskType::StandardBuild)
            .unwrap()
            .1;
        assert!(build.is_match("Add retries"));
        assert!(!build.is_match("the address field")); // "add" inside a word
    }

    #[test]
    fn read_only_commands() {
        for cmd in [
            "rg retry src",
            "cd /w/app && grep -rn upload src | head -20",
            "cat Cargo.toml; ls -la",
            "git log --oneline -5 && git status --short",
            "gh api repos/o/r/contents/x -H 'Accept: raw' | sed -n 1,40p",
            "gh pr view 12",
            "R=o/r; gh search code foo --repo $R",
            "for f in a b; do wc -l $f; done",
            "curl -s https://example.com/docs",
        ] {
            assert!(is_read_only(cmd), "{cmd}");
        }
        for cmd in [
            "cargo test",
            "npm run build",
            "rm -rf target",
            "cat a > b",
            "sed -i '' s/a/b/ f",
            "git commit -m x",
            "git branch -D old",
            "gh pr create --title x",
            "gh api -X POST repos/o/r/issues",
            "curl -X POST https://example.com",
            "python3 script.py",
            "cd /w",
            "",
        ] {
            assert!(!is_read_only(cmd), "{cmd}");
        }
    }

    #[test]
    fn build_and_test_commands() {
        for cmd in [
            "cargo test -q",
            "cd \"/w/My Project\" && cargo clippy --all-targets",
            "npm run build",
            "pnpm test",
            "uv run pytest tests/",
            "RUST_LOG=debug cargo run -- --help",
            "go test ./...",
        ] {
            assert!(runs_build_or_tests(cmd), "{cmd}");
        }
        for cmd in [
            "rg cargo",
            "cat Makefile",
            "git log",
            "npm install",
            "echo test",
        ] {
            assert!(!runs_build_or_tests(cmd), "{cmd}");
        }
    }

    #[test]
    fn spots_questions() {
        assert!(asks_a_question(Some("Which approach do you prefer?")));
        assert!(asks_a_question(Some(
            "Two options: A or B. Option A is simpler."
        )));
        assert!(!asks_a_question(Some("Done. Tests pass.")));
        assert!(!asks_a_question(None));
    }
}
