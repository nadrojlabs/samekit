//! Works out which project a session was really about.
//!
//! The launch folder is often not the project: harnesses start in a parent folder, a scratch
//! folder, or another repo entirely. So the most recent edits decide, weighted towards the end
//! of the session, and the launch folder is only the fallback.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Files that mark a folder as a project root when it is not a git repo.
const MARKERS: [&str; 7] = [
    "package.json",
    "pyproject.toml",
    "Cargo.toml",
    "go.mod",
    "README.md",
    "AGENTS.md",
    "CLAUDE.md",
];

/// How many of the most recent edits take part in the vote.
const RECENT_EDITS: usize = 15;

/// Paths whose edits are noise for project inference (temp files, harness scratch areas).
#[derive(Debug, Clone)]
pub struct Scratch {
    prefixes: Vec<PathBuf>,
    claude_app_support: PathBuf,
}

impl Scratch {
    pub fn for_home(home: &Path) -> Self {
        let mut prefixes = vec![
            PathBuf::from("/tmp"),
            PathBuf::from("/private/tmp"),
            // Harness settings, skills and logs. Edits there are setup work, not a project.
            home.join(".claude"),
            home.join(".codex"),
            home.join(".gemini"),
            // The Codex desktop app's throwaway per-chat workspaces: Documents/Codex/<date>/<slug>.
            home.join("Documents/Codex"),
        ];
        // A home folder inside /tmp (sandboxes, CI) makes /tmp the user's real workspace.
        prefixes.retain(|p| !home.starts_with(p));
        Self {
            prefixes,
            claude_app_support: home.join("Library/Application Support/Claude"),
        }
    }

    /// Same rules without `/tmp`, for tests whose temporary folders live there on Linux.
    pub fn without_tmp(mut self) -> Self {
        self.prefixes
            .retain(|p| p != Path::new("/tmp") && p != Path::new("/private/tmp"));
        self
    }

    pub fn is_scratch(&self, path: &Path) -> bool {
        if self.prefixes.iter().any(|p| path.starts_with(p)) {
            return true;
        }
        if let Ok(rest) = path.strip_prefix(&self.claude_app_support) {
            if let Some(first) = rest.components().next() {
                return first.as_os_str().to_string_lossy().starts_with("scratch");
            }
        }
        false
    }
}

/// Where the project root came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RootSource {
    /// Voted from the session's most recent edits.
    Edits,
    /// No usable edits, so the launch folder decided.
    LaunchDir,
    /// The folder the command ran from (`samekit handoff` in a project).
    CurrentDir,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectInference {
    pub root: PathBuf,
    /// Other project roots the session edited, most relevant first.
    pub also_touched: Vec<PathBuf>,
    pub source: RootSource,
}

/// Nearest folder at or above `path` that contains `.git` (a folder, or a file in worktrees).
/// A git repo at `$HOME` itself (dotfiles) does not count as a project.
pub fn git_root(path: &Path, home: &Path) -> Option<PathBuf> {
    let start = start_dir(path);
    start
        .ancestors()
        .find(|d| d.join(".git").exists())
        .filter(|d| *d != home)
        .map(Path::to_path_buf)
}

/// Git root, or else the nearest folder with a marker file, stopping before `$HOME`.
pub fn project_root(path: &Path, home: &Path) -> Option<PathBuf> {
    if let Some(root) = git_root(path, home) {
        return Some(root);
    }
    for dir in start_dir(path).ancestors() {
        if dir == home || dir.parent().is_none() {
            break;
        }
        if MARKERS.iter().any(|m| dir.join(m).is_file()) {
            return Some(dir.to_path_buf());
        }
    }
    None
}

/// Edits are files, so start from the parent unless the path is already a folder.
fn start_dir(path: &Path) -> &Path {
    if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    }
}

/// Picks the project from `edits` (oldest first). Later edits weigh more, so a session that
/// wandered into another repo at the end is attributed to where it ended up.
pub fn infer(
    edits: &[PathBuf],
    launch_dir: Option<&Path>,
    home: &Path,
    scratch: &Scratch,
) -> Option<ProjectInference> {
    let real: Vec<&PathBuf> = edits.iter().filter(|p| !scratch.is_scratch(p)).collect();
    let recent = &real[real.len().saturating_sub(RECENT_EDITS)..];

    // root -> (score, index of its latest edit, used to break ties towards recency)
    let mut scores: HashMap<PathBuf, (f64, usize)> = HashMap::new();
    let n = recent.len() as f64;
    for (i, path) in recent.iter().enumerate() {
        if let Some(root) = project_root(path, home) {
            let entry = scores.entry(root).or_insert((0.0, 0));
            entry.0 += 1.0 + i as f64 / n;
            entry.1 = i;
        }
    }

    if !scores.is_empty() {
        let mut ranked: Vec<(PathBuf, (f64, usize))> = scores.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1 .0
                .partial_cmp(&a.1 .0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1 .1.cmp(&a.1 .1))
        });
        let mut roots = ranked.into_iter().map(|(root, _)| root);
        let root = roots.next()?;
        return Some(ProjectInference {
            root,
            also_touched: roots.collect(),
            source: RootSource::Edits,
        });
    }

    let launch = launch_dir?;
    Some(ProjectInference {
        root: project_root(launch, home).unwrap_or_else(|| launch.to_path_buf()),
        also_touched: Vec::new(),
        source: RootSource::LaunchDir,
    })
}

/// Best guess at a project folder that no longer exists (moved or deleted), from the session's
/// recent edits: the deepest folder they share, or the latest edit's folder when they share
/// nothing below home. Used for listing only, never to write a handoff.
pub fn guess_missing_root(edits: &[PathBuf], home: &Path, scratch: &Scratch) -> Option<PathBuf> {
    let real: Vec<&PathBuf> = edits.iter().filter(|p| !scratch.is_scratch(p)).collect();
    let recent = &real[real.len().saturating_sub(RECENT_EDITS)..];
    let latest = recent.last()?.parent()?.to_path_buf();
    let mut common = latest.clone();
    for path in recent {
        while !path.starts_with(&common) {
            if !common.pop() {
                return Some(latest);
            }
        }
    }
    if home.starts_with(&common) {
        Some(latest)
    } else {
        Some(common)
    }
}

/// The folder `root` used to be at, when the session's edits point into a folder of the same
/// name that no longer exists (the project was moved or renamed above that level). The most
/// edited such folder wins.
pub fn moved_from(
    edits: &[PathBuf],
    root: &Path,
    home: &Path,
    scratch: &Scratch,
) -> Option<PathBuf> {
    if edits.iter().any(|e| e.starts_with(root)) {
        return None; // the session already worked here
    }
    let name = root.file_name()?;
    let mut counts: HashMap<&Path, usize> = HashMap::new();
    for edit in edits.iter().filter(|e| !scratch.is_scratch(e)) {
        let old = edit
            .ancestors()
            .skip(1)
            .take_while(|a| *a != home) // never home itself or above it
            .find(|a| a.file_name() == Some(name));
        if let Some(old) = old.filter(|o| *o != root && !o.exists()) {
            *counts.entry(old).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .map(|(p, _)| p.to_path_buf())
}

/// Folders a moved project may now sit in: home and up to two levels below it, skipping
/// hidden folders and `Library`. Gathered once per listing.
pub fn relocation_parents(home: &Path) -> Vec<PathBuf> {
    fn subdirs(dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && name != "Library"
            })
            .map(|e| e.path())
            .collect()
    }
    let first = subdirs(home);
    let second: Vec<PathBuf> = first.iter().flat_map(|d| subdirs(d)).collect();
    std::iter::once(home.to_path_buf())
        .chain(first)
        .chain(second)
        .collect()
}

/// Where a project folder that no longer exists most likely moved to, so the menu bar can
/// still hand it off. Looks for the folder's trailing path (longest first, e.g.
/// `AI Agent Projects/app`, then `app`) under each of `parents`. A match counts only when it
/// is the one folder found at that length; ambiguous moves stay unresolved.
pub fn find_moved(old: &Path, home: &Path, parents: &[PathBuf]) -> Option<PathBuf> {
    if old.exists() {
        return None;
    }
    let rel = old.strip_prefix(home).ok()?;
    let parts: Vec<_> = rel.components().collect();
    for skip in 0..parts.len() {
        let suffix: PathBuf = parts[skip..].iter().collect();
        let mut hits: Vec<PathBuf> = parents
            .iter()
            .map(|p| p.join(&suffix))
            .filter(|c| c != old && c.is_dir())
            .collect();
        hits.dedup();
        match hits.len() {
            0 => continue,
            1 => return hits.pop(),
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn layout() -> (TempDir, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        for repo in ["code/alpha", "code/beta"] {
            fs::create_dir_all(home.join(repo).join(".git")).unwrap();
            fs::create_dir_all(home.join(repo).join("src")).unwrap();
        }
        fs::create_dir_all(home.join("notes/plain/sub")).unwrap();
        fs::write(home.join("notes/plain/README.md"), "# notes\n").unwrap();
        fs::create_dir_all(home.join("loose")).unwrap();
        (tmp, home)
    }

    #[test]
    fn git_root_wins_over_markers_and_ignores_home_repo() {
        let (_tmp, home) = layout();
        fs::create_dir_all(home.join(".git")).unwrap(); // dotfiles repo at $HOME
        let file = home.join("code/alpha/src/main.rs");
        assert_eq!(git_root(&file, &home), Some(home.join("code/alpha")));
        assert_eq!(git_root(&home.join("loose/x.txt"), &home), None);
    }

    #[test]
    fn marker_file_marks_non_git_projects() {
        let (_tmp, home) = layout();
        let file = home.join("notes/plain/sub/todo.md");
        assert_eq!(project_root(&file, &home), Some(home.join("notes/plain")));
        assert_eq!(project_root(&home.join("loose/x.txt"), &home), None);
    }

    #[test]
    fn recent_edits_outweigh_older_ones() {
        let (_tmp, home) = layout();
        let scratch = Scratch::for_home(&home).without_tmp();
        let a = home.join("code/alpha/src/a.rs");
        let b = home.join("code/beta/src/b.rs");
        // Three older edits in alpha, three newer ones in beta: beta wins on recency weight.
        let edits = vec![a.clone(), a.clone(), a, b.clone(), b.clone(), b];
        let got = infer(&edits, Some(&home.join("loose")), &home, &scratch).unwrap();
        assert_eq!(got.root, home.join("code/beta"));
        assert_eq!(got.also_touched, vec![home.join("code/alpha")]);
        assert_eq!(got.source, RootSource::Edits);
    }

    #[test]
    fn detects_a_moved_project() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path().to_path_buf();
        let scratch = Scratch::for_home(&home).without_tmp();
        let root = home.join("Developer/app");
        std::fs::create_dir_all(&root).unwrap();
        let old = home.join("Documents/app");
        let edits = vec![old.join("src/a.rs"), old.join("src/b.rs")];
        assert_eq!(
            moved_from(&edits, &root, &home, &scratch),
            Some(old.clone())
        );
        // Edits in the current folder, a different name, or an old folder that still exists: no move.
        assert_eq!(
            moved_from(&[root.join("x.rs")], &root, &home, &scratch),
            None
        );
        let other = vec![home.join("Documents/web/a.rs")];
        assert_eq!(moved_from(&other, &root, &home, &scratch), None);
        // Edits to another project alongside don't hide the move.
        let mixed = vec![
            old.join("src/a.rs"),
            home.join("code/tokens/x.json"),
            old.join("b.rs"),
        ];
        assert_eq!(
            moved_from(&mixed, &root, &home, &scratch),
            Some(old.clone())
        );
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(moved_from(&edits, &root, &home, &scratch), None);
    }

    #[test]
    fn guesses_a_moved_project_from_its_edits() {
        let home = PathBuf::from("/Users/test");
        let scratch = Scratch::for_home(&home).without_tmp();
        let old = home.join("Documents/old/app");
        let edits = vec![
            old.join("src/a.rs"),
            home.join(".claude/projects/x/notes.md"),
            old.join("tests/b.rs"),
            old.join("src/c.rs"),
        ];
        assert_eq!(
            guess_missing_root(&edits, &home, &scratch),
            Some(old.clone())
        );
        // Edits sharing nothing below home: the latest edit's folder.
        let spread = vec![home.join("one/x.rs"), home.join("two/y.rs")];
        assert_eq!(
            guess_missing_root(&spread, &home, &scratch),
            Some(home.join("two"))
        );
        assert_eq!(guess_missing_root(&[], &home, &scratch), None);
    }

    #[test]
    fn scratch_edits_are_ignored() {
        let (_tmp, home) = layout();
        let scratch = Scratch::for_home(&home).without_tmp();
        let brain = home.join(".gemini/antigravity/brain/abc/plan.md");
        let claude_scratch = home.join("Library/Application Support/Claude/scratchpad/x.py");
        assert!(scratch.is_scratch(&brain));
        assert!(scratch.is_scratch(&claude_scratch));
        assert!(scratch.is_scratch(&home.join("Documents/Codex/2026-12-10/are-x20/hello.py")));
        assert!(!scratch.is_scratch(&home.join("Library/Application Support/Claude/config.json")));
        // Harness settings and skills are setup work, not a project.
        assert!(scratch.is_scratch(&home.join(".claude/skills/deslop/SKILL.md")));
        assert!(scratch.is_scratch(&home.join(".codex/config.toml")));
        assert!(!scratch.is_scratch(&home.join(".claudette/x.md")));

        // /tmp is scratch, unless the home folder itself lives there.
        let normal = Scratch::for_home(Path::new("/Users/test"));
        assert!(normal.is_scratch(Path::new("/tmp/x.py")));
        let sandboxed = Scratch::for_home(Path::new("/tmp/ci/home"));
        assert!(!sandboxed.is_scratch(Path::new("/tmp/ci/home/code/app/x.py")));
        assert!(sandboxed.is_scratch(Path::new("/tmp/ci/home/.claude/projects/x.md")));

        let edits = vec![home.join("code/alpha/src/a.rs"), brain, claude_scratch];
        let got = infer(&edits, None, &home, &scratch).unwrap();
        assert_eq!(got.root, home.join("code/alpha"));
        assert!(got.also_touched.is_empty());
    }

    #[test]
    fn falls_back_to_launch_dir() {
        let (_tmp, home) = layout();
        let scratch = Scratch::for_home(&home).without_tmp();
        let got = infer(&[], Some(&home.join("code/alpha/src")), &home, &scratch).unwrap();
        assert_eq!(got.root, home.join("code/alpha"));
        assert_eq!(got.source, RootSource::LaunchDir);

        // Not a project at all: the folder itself.
        let got = infer(&[], Some(&home.join("loose")), &home, &scratch).unwrap();
        assert_eq!(got.root, home.join("loose"));

        assert!(infer(&[], None, &home, &scratch).is_none());
    }

    #[test]
    fn finds_where_a_missing_project_moved() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let new = home.join("Developer/AI Agent Projects/voice-app");
        fs::create_dir_all(new.join(".git")).unwrap();
        fs::create_dir_all(home.join("Developer/AI Agent Projects/other")).unwrap();
        let parents = relocation_parents(&home);
        let old = home.join("Documents/AI Agent Projects/voice-app");
        assert_eq!(find_moved(&old, &home, &parents), Some(new.clone()));
        // The parent folder itself moved too.
        let old_parent = home.join("Documents/AI Agent Projects");
        assert_eq!(
            find_moved(&old_parent, &home, &parents),
            Some(home.join("Developer/AI Agent Projects"))
        );
        // A folder that still exists isn't "moved".
        assert_eq!(find_moved(&new, &home, &parents), None);
    }

    #[test]
    fn leaves_an_ambiguous_or_deleted_project_alone() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("a/app")).unwrap();
        fs::create_dir_all(home.join("b/app")).unwrap();
        fs::create_dir_all(home.join(".hidden/gone")).unwrap();
        let parents = relocation_parents(&home);
        assert_eq!(find_moved(&home.join("old/app"), &home, &parents), None);
        assert_eq!(find_moved(&home.join("old/gone"), &home, &parents), None);
        assert_eq!(
            find_moved(&home.join("old/never-existed"), &home, &parents),
            None
        );
    }
}
