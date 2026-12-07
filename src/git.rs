use anyhow::{Context, Result};
use std::path::Path;
use std::process::Command;

/// Sync transport abstraction so v0.1 uses a private Git repo and v0.2 can plug in E2E cloud sync.
pub trait SyncTransport {
    fn pull(&self, store_dir: &Path) -> Result<bool>;
    fn push(&self, store_dir: &Path, message: &str, auto_push: bool) -> Result<bool>;
}

pub struct GitTransport;

impl GitTransport {
    pub fn init_store_repo(store_dir: &Path, remote: Option<&str>) -> Result<()> {
        if let Some(url) = remote {
            if !store_dir.join(".git").exists() {
                if store_dir.exists() && is_dir_non_empty(store_dir)? {
                    // Initialize in-place and attach remote.
                    run_git(store_dir, &["init", "-b", "main"])?;
                    set_or_add_origin(store_dir, url)?;
                    return Ok(());
                }
                if let Some(parent) = store_dir.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let clone = Command::new("git")
                    .args(["clone", url, &store_dir.to_string_lossy()])
                    .output()
                    .context("Failed to execute git clone")?;
                if clone.status.success() {
                    return Ok(());
                }
                // Empty remote repo or unreachable remote: fall back to local init + origin.
                std::fs::create_dir_all(store_dir)?;
                run_git(store_dir, &["init", "-b", "main"])?;
                set_or_add_origin(store_dir, url)?;
                return Ok(());
            } else {
                set_or_add_origin(store_dir, url)?;
                return Ok(());
            }
        }

        std::fs::create_dir_all(store_dir)?;
        if !store_dir.join(".git").exists() {
            run_git(store_dir, &["init", "-b", "main"])?;
        }
        Ok(())
    }

    pub fn has_origin(store_dir: &Path) -> bool {
        Command::new("git")
            .args([
                "-C",
                &store_dir.to_string_lossy(),
                "remote",
                "get-url",
                "origin",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    pub fn current_branch(store_dir: &Path) -> String {
        Command::new("git")
            .args([
                "-C",
                &store_dir.to_string_lossy(),
                "rev-parse",
                "--abbrev-ref",
                "HEAD",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty() && s != "HEAD")
            .unwrap_or_else(|| "main".to_string())
    }
}

impl SyncTransport for GitTransport {
    fn pull(&self, store_dir: &Path) -> Result<bool> {
        if !store_dir.join(".git").exists() || !Self::has_origin(store_dir) {
            return Ok(false);
        }
        let branch = Self::current_branch(store_dir);
        let out = Command::new("git")
            .args([
                "-C",
                &store_dir.to_string_lossy(),
                "pull",
                "--rebase",
                "--autostash",
                "origin",
                &branch,
            ])
            .output()
            .context("Failed to run git pull")?;

        if out.status.success() {
            return Ok(true);
        }

        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("couldn't find remote ref")
            || stderr.contains("does not appear to be a git repository")
        {
            return Ok(false);
        }
        anyhow::bail!("git pull failed: {}", stderr.trim())
    }

    fn push(&self, store_dir: &Path, message: &str, auto_push: bool) -> Result<bool> {
        if !store_dir.join(".git").exists() {
            return Ok(false);
        }

        ensure_git_identity(store_dir);
        run_git(store_dir, &["add", "-A"])?;

        let status = Command::new("git")
            .args(["-C", &store_dir.to_string_lossy(), "status", "--porcelain"])
            .output()
            .context("Failed to check git status")?;
        let dirty = !String::from_utf8_lossy(&status.stdout).trim().is_empty();
        if dirty {
            run_git(store_dir, &["commit", "-m", message])?;
        }

        if auto_push
            && Self::has_origin(store_dir)
            && has_any_commit(store_dir)
            && (dirty || has_unpushed_commits(store_dir))
        {
            let branch = Self::current_branch(store_dir);
            let out = Command::new("git")
                .args([
                    "-C",
                    &store_dir.to_string_lossy(),
                    "push",
                    "-u",
                    "origin",
                    &branch,
                ])
                .output()
                .context("Failed to run git push")?;
            if !out.status.success() {
                anyhow::bail!(
                    "git push failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            return Ok(true);
        }

        Ok(false)
    }
}

fn has_unpushed_commits(store_dir: &Path) -> bool {
    let branch = GitTransport::current_branch(store_dir);
    let remote_ref = format!("origin/{branch}");
    let has_remote_ref = Command::new("git")
        .args([
            "-C",
            &store_dir.to_string_lossy(),
            "rev-parse",
            "--verify",
            &remote_ref,
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !has_remote_ref {
        return true;
    }
    let range = format!("{remote_ref}..HEAD");
    Command::new("git")
        .args([
            "-C",
            &store_dir.to_string_lossy(),
            "rev-list",
            "--count",
            &range,
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u32>()
                .ok()
        })
        .map(|count| count > 0)
        .unwrap_or(false)
}

fn set_or_add_origin(store_dir: &Path, url: &str) -> Result<()> {
    if GitTransport::has_origin(store_dir) {
        run_git(store_dir, &["remote", "set-url", "origin", url])
    } else {
        run_git(store_dir, &["remote", "add", "origin", url])
    }
}

fn has_any_commit(store_dir: &Path) -> bool {
    Command::new("git")
        .args([
            "-C",
            &store_dir.to_string_lossy(),
            "rev-parse",
            "--verify",
            "HEAD",
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn ensure_git_identity(store_dir: &Path) {
    let has_name = Command::new("git")
        .args(["-C", &store_dir.to_string_lossy(), "config", "user.name"])
        .output()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false);
    if !has_name {
        let _ = run_git(store_dir, &["config", "user.name", "SameKit"]);
    }
    let has_email = Command::new("git")
        .args(["-C", &store_dir.to_string_lossy(), "config", "user.email"])
        .output()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false);
    if !has_email {
        let _ = run_git(store_dir, &["config", "user.email", "sync@samekit.dev"]);
    }
}

fn is_dir_non_empty(dir: &Path) -> Result<bool> {
    let mut entries = std::fs::read_dir(dir)?;
    Ok(entries.next().is_some())
}

fn run_git(dir: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .with_context(|| format!("Failed to execute git {:?}", args))?;
    if !out.status.success() {
        anyhow::bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}
