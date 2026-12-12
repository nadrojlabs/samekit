//! `samekit handoff`: lets another AI harness pick up where one stopped.
//!
//! Builds the handoff from logs the harnesses already keep on this machine, plus git. No model,
//! no tokens, no network. If no session can be read, it still writes a git-only handoff.

pub mod adapters;
pub mod digest;
pub mod gitstate;
pub mod output;
pub mod project;
pub mod redact;
pub mod render;

use crate::model::Harness;
use adapters::SessionAdapter;
use anyhow::{bail, Result};
use digest::SessionRef;
use output::Clipboard;
use project::{ProjectInference, RootSource, Scratch};
use redact::Redactor;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How far back to look for sessions.
pub const LOOKBACK: Duration = Duration::from_secs(7 * 24 * 3600);

pub struct HandoffOptions {
    /// Folder the command runs from.
    pub cwd: PathBuf,
    pub home: PathBuf,
    /// Write `<project>/.samekit/handoff.md`. When false, the handoff is only returned.
    pub write_file: bool,
    /// Copy the resume prompt to the clipboard (only when the file is written).
    pub clipboard: bool,
    /// Exact secret values to scrub, for example the ones SameKit keeps in the Keychain.
    pub known_secrets: Vec<String>,
    /// Harnesses whose sessions to read. Empty means all of them.
    pub harnesses: Vec<Harness>,
}

/// Short description of the session a handoff came from.
#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub harness: String,
    pub harness_name: String,
    pub session_id: String,
    pub title: Option<String>,
    pub path: PathBuf,
    /// Last modified time of the session log, in Unix seconds.
    pub modified: u64,
    pub context_tokens: Option<u64>,
    pub harness_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HandoffReport {
    pub project: PathBuf,
    pub project_source: RootSource,
    pub also_touched: Vec<PathBuf>,
    pub branch: Option<String>,
    pub uncommitted: usize,
    pub is_git_repo: bool,
    /// `None` for a git-only handoff.
    pub session: Option<SessionSummary>,
    /// Why the handoff is git-only, when it is.
    pub fallback_reason: Option<String>,
    pub handoff_path: Option<PathBuf>,
    /// True when `.samekit/` was just added to `.git/info/exclude`.
    pub git_exclude_added: bool,
    pub markdown: String,
    pub resume_prompt: String,
    pub tokens_estimate: usize,
    pub redactions: usize,
    pub clipboard: Clipboard,
    /// Unknown entries the session parser skipped. Never fatal.
    pub parser_warnings: Vec<String>,
}

/// Builds the handoff for the project around `opts.cwd`, writes it, and copies the prompt.
pub fn build_handoff(opts: &HandoffOptions) -> Result<HandoffReport> {
    let scratch = Scratch::for_home(&opts.home);
    let root = project::project_root(&opts.cwd, &opts.home).unwrap_or_else(|| opts.cwd.clone());
    if opts.write_file && is_home_or_above(&root, &opts.home) {
        bail!(
            "No project found around {}. Run `samekit handoff` inside a project folder, or add --stdout to print the handoff instead.",
            opts.cwd.display()
        );
    }

    // The most recent session that worked on this project; git-only if none can be read.
    let since = SystemTime::now()
        .checked_sub(LOOKBACK)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let adapters = adapters::registry(&opts.harnesses);
    let (session, digest, fallback_reason) = match find_session(&adapters, &opts.home, &root, since)
    {
        Some((adapter, sref)) => match adapter.digest(&sref) {
            Ok(d) => (Some(sref), Some(d), None),
            Err(e) => (
                None,
                None,
                Some(format!(
                    "couldn't read {} session {}: {e:#}",
                    adapter.harness().display_name(),
                    sref.id
                )),
            ),
        },
        None => (
            None,
            None,
            Some("no harness session found for this project in the last 7 days".to_string()),
        ),
    };

    // The project is where the command runs; other roots the session edited show as "also touched".
    let edits: Vec<PathBuf> = digest
        .iter()
        .flat_map(|d| d.edits.iter().map(|e| e.path.clone()))
        .collect();
    let inferred = project::infer(&edits, None, &opts.home, &scratch);
    let also_touched = inferred
        .map(|p| {
            std::iter::once(p.root)
                .chain(p.also_touched)
                .filter(|r| *r != root && !root.starts_with(r))
                .collect()
        })
        .unwrap_or_default();
    let project = ProjectInference {
        root: root.clone(),
        also_touched,
        source: RootSource::CurrentDir,
    };

    let git = gitstate::collect(&root);
    let existing = output::existing_handoff(&root);
    let redactor = Redactor::new(opts.known_secrets.iter().cloned());
    let markdown = render::markdown(
        &render::RenderInput {
            digest: digest.as_ref(),
            fallback_reason: fallback_reason.as_deref(),
            project: &project,
            git: &git,
            home: &opts.home,
            scratch: &scratch,
            existing_handoff: existing.as_deref(),
            generated_at: SystemTime::now(),
        },
        &redactor,
    );

    let (handoff_path, git_exclude_added) = if opts.write_file {
        let path = output::write_handoff(&root, &markdown)?;
        let added = output::ensure_git_exclude(&root)?;
        (Some(path), added)
    } else {
        (None, false)
    };
    let resume_prompt =
        render::resume_prompt(handoff_path.as_deref(), &root, &git, existing.is_some());
    let clipboard = if opts.clipboard && handoff_path.is_some() {
        output::copy_to_clipboard(&resume_prompt)
    } else {
        Clipboard::Skipped
    };

    Ok(HandoffReport {
        project: root,
        project_source: project.source,
        also_touched: project.also_touched,
        branch: git.branch.clone(),
        uncommitted: git.uncommitted(),
        is_git_repo: git.is_repo,
        session: digest
            .as_ref()
            .zip(session.as_ref())
            .map(|(d, s)| SessionSummary {
                harness: d.harness.id().to_string(),
                harness_name: d.harness.display_name().to_string(),
                session_id: d.session_id.clone(),
                title: d.title.clone(),
                path: s.path.clone(),
                modified: s.modified,
                context_tokens: d.context_tokens,
                harness_version: d.harness_version.clone(),
            }),
        fallback_reason,
        handoff_path,
        git_exclude_added,
        tokens_estimate: render::estimate_tokens(&markdown),
        redactions: redactor.count(),
        markdown,
        resume_prompt,
        clipboard,
        parser_warnings: digest.map(|d| d.parser_warnings).unwrap_or_default(),
    })
}

/// Newest session, across all adapters, that worked on `project`. An adapter that fails to
/// list its sessions is skipped rather than failing the handoff.
fn find_session<'a>(
    adapters: &'a [Box<dyn SessionAdapter>],
    home: &Path,
    project: &Path,
    since: SystemTime,
) -> Option<(&'a dyn SessionAdapter, SessionRef)> {
    let mut candidates: Vec<(&dyn SessionAdapter, SessionRef)> = adapters
        .iter()
        .flat_map(|a| {
            a.discover(home, since)
                .unwrap_or_default()
                .into_iter()
                .map(move |s| (a.as_ref(), s))
        })
        .collect();
    candidates.sort_by_key(|c| std::cmp::Reverse(c.1.modified));
    candidates.into_iter().find(|(a, s)| a.touches(s, project))
}

/// `$HOME` itself (where `~/.samekit` already lives) or any folder above it is never a project.
fn is_home_or_above(root: &Path, home: &Path) -> bool {
    home.starts_with(root)
}
