//! Read-only snapshot of a project's git state, by shelling out to `git`.
//! Every command runs with `--no-optional-locks` so a handoff never touches the index.

use serde::Serialize;
use std::path::Path;
use std::process::Command;

/// Most recent commits to list.
const RECENT_COMMITS: usize = 5;

#[derive(Debug, Clone, Default, Serialize)]
pub struct GitState {
    pub is_repo: bool,
    /// Branch name, or `detached at <sha>`.
    pub branch: Option<String>,
    /// Upstream branch, when one is set.
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    /// `git status --short` lines (staged, unstaged and untracked).
    pub status: Vec<String>,
    /// Per-file lines of `git diff --stat HEAD`, without the summary line.
    pub diff_stat: Vec<String>,
    /// Summary line of `git diff --stat HEAD`, e.g. `3 files changed, 40 insertions(+)`.
    pub diff_summary: Option<String>,
    /// `<short sha> <subject> (<relative date>)`, newest first.
    pub recent_commits: Vec<String>,
}

impl GitState {
    pub fn uncommitted(&self) -> usize {
        self.status.len()
    }
}

/// Collects the git state of `root`. A folder that is not a repo (or a machine without git)
/// gives an empty state rather than an error, so the handoff still renders.
pub fn collect(root: &Path) -> GitState {
    if git(root, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        return GitState::default();
    }

    let branch = git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).or_else(|| {
        git(root, &["rev-parse", "--short", "HEAD"]).map(|sha| format!("detached at {sha}"))
    });
    let upstream = git(
        root,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    );
    let (behind, ahead) = match upstream {
        Some(_) => git(
            root,
            &["rev-list", "--left-right", "--count", "@{u}...HEAD"],
        )
        .and_then(|out| {
            let mut parts = out.split_whitespace().map(|n| n.parse::<u32>().ok());
            Some((parts.next()??, parts.next()??))
        })
        .map_or((None, None), |(b, a)| (Some(b), Some(a))),
        None => (None, None),
    };

    let status = lines(git(
        root,
        &["status", "--short", "--untracked-files=normal"],
    ));

    // `HEAD` fails in a repo with no commits yet; fall back to the plain working-tree diff.
    let stat = git(root, &["diff", "--stat", "HEAD"]).or_else(|| git(root, &["diff", "--stat"]));
    let mut diff_stat = lines(stat);
    let diff_summary = match diff_stat.last() {
        Some(last) if last.contains("changed") => diff_stat.pop(),
        _ => None,
    };
    let diff_stat = diff_stat
        .into_iter()
        .map(|l| l.trim().to_string())
        .collect();

    let log_count = format!("-{RECENT_COMMITS}");
    let recent_commits = lines(git(
        root,
        &["log", &log_count, "--format=%h %s (%cr)", "--no-color"],
    ));

    GitState {
        is_repo: true,
        branch,
        upstream,
        ahead,
        behind,
        status,
        diff_stat,
        diff_summary,
        recent_commits,
    }
}

/// Runs `git -C <dir> <args>` and returns trimmed stdout, or `None` on any failure.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    Some(text)
}

fn lines(out: Option<String>) -> Vec<String> {
    out.map(|s| {
        s.lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}
