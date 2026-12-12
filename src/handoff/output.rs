//! Writes `<project>/.samekit/handoff.md`, keeps it out of commits, and copies to the clipboard.

use super::gitstate::git;
use anyhow::{Context, Result};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const DIR: &str = ".samekit";
pub const FILE: &str = "handoff.md";
pub const PREV_FILE: &str = "handoff.prev.md";

pub fn handoff_path(root: &Path) -> PathBuf {
    root.join(DIR).join(FILE)
}

/// Hand-written handoff notes a project may already keep at its root.
pub fn existing_handoff(root: &Path) -> Option<PathBuf> {
    ["HANDOFF.md", "handoff.md"]
        .iter()
        .map(|name| root.join(name))
        .find(|p| p.is_file())
}

/// Writes the handoff, keeping the previous one as `handoff.prev.md`. Returns the file path.
pub fn write_handoff(root: &Path, markdown: &str) -> Result<PathBuf> {
    let dir = root.join(DIR);
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    let path = dir.join(FILE);
    if path.is_file() {
        fs::rename(&path, dir.join(PREV_FILE))
            .with_context(|| format!("Failed to keep the previous {}", path.display()))?;
    }
    fs::write(&path, markdown).with_context(|| format!("Failed to write {}", path.display()))?;
    Ok(path)
}

/// Adds `.samekit/` to the repo's `.git/info/exclude` (never `.gitignore`), so handoffs are
/// never committed. Returns `true` when the line was added. A no-op outside git repos.
pub fn ensure_git_exclude(root: &Path) -> Result<bool> {
    // `--git-path` resolves the right file in worktrees and submodules too.
    let Some(rel) = git(root, &["rev-parse", "--git-path", "info/exclude"]) else {
        return Ok(false);
    };
    let path = {
        let p = PathBuf::from(rel);
        if p.is_absolute() {
            p
        } else {
            root.join(p)
        }
    };
    let current = fs::read_to_string(&path).unwrap_or_default();
    let entry = format!("{DIR}/");
    if current
        .lines()
        .map(str::trim)
        .any(|l| l == entry || l == DIR || l == format!("/{DIR}/") || l == format!("/{DIR}"))
    {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut text = current;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("# SameKit handoffs (local only)\n");
    text.push_str(&entry);
    text.push('\n');
    fs::write(&path, text).with_context(|| format!("Failed to update {}", path.display()))?;
    Ok(true)
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Clipboard {
    Copied {
        tool: String,
    },
    Skipped,
    /// No clipboard tool was found (for example, a Linux machine without `wl-copy` or `xclip`).
    Unavailable,
    Failed {
        error: String,
    },
}

/// Copies `text` with the platform's clipboard tool, without any extra dependency.
pub fn copy_to_clipboard(text: &str) -> Clipboard {
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else if cfg!(windows) {
        &[("clip.exe", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
            ("clip.exe", &[]), // WSL
        ]
    };
    for (tool, args) in candidates {
        let child = Command::new(tool)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Clipboard::Failed {
                    error: e.to_string(),
                }
            }
        };
        let wrote = child
            .stdin
            .take()
            .map(|mut stdin| stdin.write_all(text.as_bytes()))
            .unwrap_or(Ok(()));
        return match (wrote, child.wait()) {
            (Ok(()), Ok(status)) if status.success() => Clipboard::Copied {
                tool: tool.to_string(),
            },
            (Err(e), _) => Clipboard::Failed {
                error: e.to_string(),
            },
            (_, Ok(status)) => Clipboard::Failed {
                error: format!("{tool} exited with {status}"),
            },
            (_, Err(e)) => Clipboard::Failed {
                error: e.to_string(),
            },
        };
    }
    Clipboard::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn rotates_previous_handoff() {
        let tmp = TempDir::new().unwrap();
        write_handoff(tmp.path(), "first\n").unwrap();
        let path = write_handoff(tmp.path(), "second\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
        assert_eq!(
            fs::read_to_string(tmp.path().join(DIR).join(PREV_FILE)).unwrap(),
            "first\n"
        );
    }

    #[test]
    fn exclude_is_a_noop_outside_git() {
        let tmp = TempDir::new().unwrap();
        assert!(!ensure_git_exclude(tmp.path()).unwrap());
    }
}
