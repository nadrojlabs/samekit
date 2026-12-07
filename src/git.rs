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
    /// When `isolated_gh_auth_dir` is provided and `url` targets `https://github.com/`, configures a repo-local
    /// Git credential helper inside `~/.samekit/store/.git/config` ONLY so work/global Git credentials stay untouched.
    pub fn attach_and_pull_remote(
        store_dir: &Path,
        url: &str,
        isolated_gh_auth_dir: Option<&Path>,
    ) -> Result<bool> {
        std::fs::create_dir_all(store_dir)?;
        if !store_dir.join(".git").exists() {
            run_git(store_dir, &["init", "-b", "main"])?;
        }
        set_or_add_origin(store_dir, url)?;
        ensure_git_identity(store_dir);

        if let Some(gh_dir) = isolated_gh_auth_dir {
            if url.starts_with("https://github.com/") {
                configure_isolated_git_credentials(store_dir, gh_dir)?;
            }
        }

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

    pub fn detach_remote(store_dir: &Path) -> Result<()> {
        if !store_dir.join(".git").exists() {
            return Ok(());
        }
        if Self::has_origin(store_dir) {
            run_git(store_dir, &["remote", "remove", "origin"])?;
        }
        for key in ["credential.helper", "credential.https://github.com.helper"] {
            let _ = Command::new("git")
                .args([
                    "-C",
                    &store_dir.to_string_lossy(),
                    "config",
                    "--local",
                    "--unset-all",
                    key,
                ])
                .output();
        }
        Ok(())
    }
}

fn resolve_gh_binary() -> String {
    for candidate in ["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/usr/bin/gh"] {
        if Path::new(candidate).is_file() {
            return candidate.to_string();
        }
    }
    "gh".to_string()
}

fn gh_command(isolated_gh_auth_dir: Option<&Path>) -> Command {
    let mut cmd = Command::new(resolve_gh_binary());
    if let Some(dir) = isolated_gh_auth_dir {
        cmd.env("GH_CONFIG_DIR", dir);
    }
    cmd
}

fn query_github_com_login(isolated_gh_auth_dir: Option<&Path>) -> Option<String> {
    if let Some(dir) = isolated_gh_auth_dir {
        if !dir.exists() {
            return None;
        }
    }
    let out = gh_command(isolated_gh_auth_dir)
        .args(["api", "--hostname", "github.com", "user", "--jq", ".login"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let login = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if login.is_empty() {
        None
    } else {
        Some(login)
    }
}

/// Detect whether GitHub CLI (`gh`) is installed and whether SameKit's isolated
/// `~/.samekit/gh-auth` is signed in to `github.com`.
/// Never silently treats a corporate/global `gh` login as authenticated for SameKit.
pub fn detect_gh_auth(gh_auth_dir: &Path) -> GhAuthInfo {
    let installed = gh_command(None)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !installed {
        return GhAuthInfo::default();
    }

    let isolated_user = query_github_com_login(Some(gh_auth_dir));
    let global_user = query_github_com_login(None);

    GhAuthInfo {
        gh_installed: true,
        authenticated: isolated_user.is_some(),
        username: isolated_user,
        global_github_username: global_user,
    }
}

/// Launch interactive browser login into `github.com` stored exclusively inside
/// `~/.samekit/gh-auth` so global/work `gh` and Git credentials are never modified.
pub fn run_isolated_gh_login(gh_auth_dir: &Path) -> Result<String> {
    std::fs::create_dir_all(gh_auth_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(gh_auth_dir, std::fs::Permissions::from_mode(0o700));
    }

    println!("Tip: If your default browser is signed into a work GitHub account,");
    println!("     open the GitHub sign-in URL in an Incognito window or personal profile.");

    let status = gh_command(Some(gh_auth_dir))
        .args([
            "auth",
            "login",
            "--hostname",
            "github.com",
            "--git-protocol",
            "https",
            "--web",
        ])
        .status()
        .context("Failed to launch `gh auth login` for SameKit")?;
    if !status.success() {
        anyhow::bail!("GitHub sign-in was cancelled or failed.");
    }

    query_github_com_login(Some(gh_auth_dir)).ok_or_else(|| {
        anyhow::anyhow!("GitHub sign-in completed but could not determine github.com username.")
    })
}

/// Configure a repo-local Git credential helper inside `~/.samekit/store/.git/config` ONLY
/// so `git fetch`/`pull`/`push` for SameKit always authenticate using `~/.samekit/gh-auth`.
pub fn configure_isolated_git_credentials(store_dir: &Path, gh_auth_dir: &Path) -> Result<()> {
    for key in ["credential.helper", "credential.https://github.com.helper"] {
        let _ = Command::new("git")
            .args([
                "-C",
                &store_dir.to_string_lossy(),
                "config",
                "--local",
                "--unset-all",
                key,
            ])
            .output();
    }

    // Reset inherited global/corporate credential helpers (including top-level osxkeychain)
    // inside ~/.samekit/store/.git/config ONLY so work Git repos stay untouched.
    run_git(store_dir, &["config", "--local", "credential.helper", ""])?;
    run_git(
        store_dir,
        &[
            "config",
            "--local",
            "credential.https://github.com.helper",
            "",
        ],
    )?;

    let gh_bin = resolve_gh_binary();
    let dir_str = gh_auth_dir.to_string_lossy();
    #[cfg(windows)]
    let helper = {
        let escaped_dir = dir_str.replace('"', "\\\"");
        let escaped_bin = gh_bin.replace('"', "\\\"");
        format!("!sh -c 'GH_CONFIG_DIR=\"{escaped_dir}\" \"{escaped_bin}\" auth git-credential \"$@\"' --")
    };
    #[cfg(not(windows))]
    let helper = {
        let escaped_dir = dir_str.replace('\'', "'\\''");
        let escaped_bin = gh_bin.replace('\'', "'\\''");
        format!("!GH_CONFIG_DIR='{escaped_dir}' '{escaped_bin}' auth git-credential")
    };

    run_git(
        store_dir,
        &[
            "config",
            "--local",
            "--add",
            "credential.https://github.com.helper",
            &helper,
        ],
    )?;
    Ok(())
}

/// Find or create `<username>/<repo_name>` as a private `github.com` repository via `gh`.
/// Uses SameKit's isolated `~/.samekit/gh-auth` by default; only uses global `gh` if explicitly requested.
/// Returns `(remote_https_url, created_new_repo)`.
pub fn ensure_private_github_store_repo(
    repo_name: &str,
    gh_auth_dir: &Path,
    use_global_gh: bool,
) -> Result<(String, bool)> {
    let auth = detect_gh_auth(gh_auth_dir);
    if !auth.gh_installed {
        anyhow::bail!(
            "GitHub CLI (`gh`) is not installed. Paste a private Git repo URL with `--remote <url>`, or install `gh` first."
        );
    }

    let (gh_dir_opt, username) = if use_global_gh {
        let Some(u) = auth.global_github_username else {
            anyhow::bail!(
                "Global GitHub CLI (`gh`) is not signed in to github.com. Run `samekit connect` to sign in to your personal GitHub account, or pass `--remote <url>`."
            );
        };
        (None, u)
    } else {
        let Some(u) = auth.username else {
            anyhow::bail!(
                "Not signed in to SameKit's isolated GitHub.com auth yet. Run `samekit connect` interactively to sign in to your personal GitHub account (won't touch your work gh login), or pass `--remote <url>`."
            );
        };
        (Some(gh_auth_dir), u)
    };

    let full_name = format!("{username}/{repo_name}");
    let remote_url = format!("https://github.com/{full_name}.git");

    let view = gh_command(gh_dir_opt)
        .args([
            "repo",
            "view",
            &format!("github.com/{full_name}"),
            "--json",
            "name,isPrivate",
        ])
        .output()
        .context("Failed to query GitHub repository via gh")?;
    if view.status.success() {
        return Ok((remote_url, false));
    }

    let create = gh_command(gh_dir_opt)
        .args([
            "repo",
            "create",
            &format!("github.com/{full_name}"),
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
