use crate::model::GhAuthInfo;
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

    /// Attach a remote to an existing (possibly already populated) local store repo and fetch/merge remote history safely.
    pub fn attach_and_pull_remote(store_dir: &Path, url: &str) -> Result<bool> {
        std::fs::create_dir_all(store_dir)?;
        if !store_dir.join(".git").exists() {
            run_git(store_dir, &["init", "-b", "main"])?;
        }
        set_or_add_origin(store_dir, url)?;
        ensure_git_identity(store_dir);

        // Fetch remote refs; if remote is brand-new/empty, nothing to pull yet.
        let fetch = Command::new("git")
            .args(["-C", &store_dir.to_string_lossy(), "fetch", "origin"])
            .output()
            .context("Failed to run git fetch origin")?;
        if !fetch.status.success() {
            let stderr = String::from_utf8_lossy(&fetch.stderr);
            anyhow::bail!("git fetch failed: {}", stderr.trim());
        }

        // Determine remote default branch (prefer main, then master).
        let remote_branch = if remote_ref_exists(store_dir, "origin/main") {
            Some("main")
        } else if remote_ref_exists(store_dir, "origin/master") {
            Some("master")
        } else {
            None
        };

        let Some(branch) = remote_branch else {
            return Ok(false);
        };

        // Commit any pending local files before joining remote history so nothing is lost.
        run_git(store_dir, &["add", "-A"])?;
        if is_working_tree_dirty(store_dir)? {
            run_git(
                store_dir,
                &["commit", "-m", "sync: local store snapshot before connect"],
            )?;
        }

        if !has_any_commit(store_dir) {
            run_git(
                store_dir,
                &["checkout", "-B", branch, &format!("origin/{branch}")],
            )?;
            return Ok(true);
        }

        // Try standard rebase first; if histories are unrelated (fresh local store + existing remote),
        // merge allowing unrelated histories cleanly (preferring remote on samekit.toml conflicts).
        let pull_rebase = Command::new("git")
            .args([
                "-C",
                &store_dir.to_string_lossy(),
                "pull",
                "--rebase",
                "--autostash",
                "origin",
                branch,
            ])
            .output()
            .context("Failed to run git pull --rebase")?;
        if pull_rebase.status.success() {
            return Ok(true);
        }

        let _ = Command::new("git")
            .args(["-C", &store_dir.to_string_lossy(), "rebase", "--abort"])
            .output();

        let merge = Command::new("git")
            .args([
                "-C",
                &store_dir.to_string_lossy(),
                "merge",
                "--allow-unrelated-histories",
                "-X",
                "theirs",
                "-m",
                "sync: connect existing remote store",
                &format!("origin/{branch}"),
            ])
            .output()
            .context("Failed to merge remote store history")?;
        if !merge.status.success() {
            anyhow::bail!(
                "Failed to connect remote store: {}",
                String::from_utf8_lossy(&merge.stderr).trim()
            );
        }
        Ok(true)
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

/// Detect whether GitHub CLI (`gh`) is installed and signed in.
pub fn detect_gh_auth() -> GhAuthInfo {
    let installed = Command::new("gh")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !installed {
        return GhAuthInfo {
            gh_installed: false,
            authenticated: false,
            username: None,
        };
    }

    let user_out = Command::new("gh")
        .args(["api", "user", "--jq", ".login"])
        .output();
    match user_out {
        Ok(o) if o.status.success() => {
            let login = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !login.is_empty() {
                GhAuthInfo {
                    gh_installed: true,
                    authenticated: true,
                    username: Some(login),
                }
            } else {
                GhAuthInfo {
                    gh_installed: true,
                    authenticated: false,
                    username: None,
                }
            }
        }
        _ => GhAuthInfo {
            gh_installed: true,
            authenticated: false,
            username: None,
        },
    }
}

/// Find or create `<username>/<repo_name>` as a private GitHub repository via `gh`.
/// Returns `(remote_https_url, created_new_repo)`.
pub fn ensure_private_github_store_repo(repo_name: &str) -> Result<(String, bool)> {
    let auth = detect_gh_auth();
    if !auth.gh_installed {
        anyhow::bail!(
            "GitHub CLI (`gh`) is not installed. Paste a private Git repo URL with `--remote <url>`, or install `gh` first."
        );
    }
    let Some(username) = auth.username else {
        anyhow::bail!(
            "Not signed in to GitHub CLI (`gh`). Run `gh auth login` first, or pass `--remote <url>`."
        );
    };

    let full_name = format!("{username}/{repo_name}");
    let remote_url = format!("https://github.com/{full_name}.git");

    let view = Command::new("gh")
        .args(["repo", "view", &full_name, "--json", "name,isPrivate"])
        .output()
        .context("Failed to query GitHub repository via gh")?;
    if view.status.success() {
        return Ok((remote_url, false));
    }

    let create = Command::new("gh")
        .args([
            "repo",
            "create",
            &full_name,
            "--private",
            "--description",
            "Private SameKit sync store for AI skills, rules, and MCP configs",
        ])
        .output()
        .context("Failed to create private GitHub repository via gh")?;
    if !create.status.success() {
        anyhow::bail!(
            "Failed to create private repo '{}': {}",
            full_name,
            String::from_utf8_lossy(&create.stderr).trim()
        );
    }

    Ok((remote_url, true))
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

        let dirty = is_working_tree_dirty(store_dir)?;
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

fn remote_ref_exists(store_dir: &Path, ref_name: &str) -> bool {
    Command::new("git")
        .args([
            "-C",
            &store_dir.to_string_lossy(),
            "rev-parse",
            "--verify",
            ref_name,
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn is_working_tree_dirty(store_dir: &Path) -> Result<bool> {
    let status = Command::new("git")
        .args(["-C", &store_dir.to_string_lossy(), "status", "--porcelain"])
        .output()
        .context("Failed to check git status")?;
    Ok(!String::from_utf8_lossy(&status.stdout).trim().is_empty())
}

fn has_unpushed_commits(store_dir: &Path) -> bool {
    let branch = GitTransport::current_branch(store_dir);
    let remote_ref = format!("origin/{branch}");
    if !remote_ref_exists(store_dir, &remote_ref) {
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
