//! `samekit handoff`: lets another AI harness pick up where one stopped.
//!
//! Builds the handoff from logs the harnesses already keep on this machine, plus git. No model,
//! no tokens, no network. If no session can be read, it still writes a git-only handoff.

pub mod digest;
pub mod gitstate;
pub mod output;
pub mod project;
pub mod redact;
pub mod render;

use anyhow::{bail, Result};
use digest::SessionDigest;
use output::Clipboard;
use project::{ProjectInference, RootSource, Scratch};
use redact::Redactor;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
}

/// Short description of the session a handoff came from.
#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub harness: String,
    pub harness_name: String,
    pub session_id: String,
    pub title: Option<String>,
    pub context_tokens: Option<u64>,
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
}

/// Builds the handoff for the project around `opts.cwd`, writes it, and copies the prompt.
pub fn build_handoff(opts: &HandoffOptions) -> Result<HandoffReport> {
    let scratch = Scratch::for_home(&opts.home);

    // Harness adapters arrive in later milestones; until then every handoff is git-only.
    let digest: Option<SessionDigest> = None;
    let fallback_reason = digest
        .is_none()
        .then(|| "no harness session found for this project".to_string());

    let edits: Vec<PathBuf> = digest
        .iter()
        .flat_map(|d| d.edits.iter().map(|e| e.path.clone()))
        .collect();
    let launch = digest
        .as_ref()
        .and_then(|d| d.launch_dir.clone())
        .unwrap_or_else(|| opts.cwd.clone());
    let project =
        project::infer(&edits, Some(&launch), &opts.home, &scratch).unwrap_or(ProjectInference {
            root: opts.cwd.clone(),
            also_touched: Vec::new(),
            source: RootSource::LaunchDir,
        });
    let root = project.root.clone();

    if opts.write_file && is_home_or_above(&root, &opts.home) {
        bail!(
            "No project found around {}. Run `samekit handoff` inside a project folder, or add --stdout to print the handoff instead.",
            opts.cwd.display()
        );
    }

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
        session: digest.as_ref().map(|d| SessionSummary {
            harness: d.harness.id().to_string(),
            harness_name: d.harness.display_name().to_string(),
            session_id: d.session_id.clone(),
            title: d.title.clone(),
            context_tokens: d.context_tokens,
        }),
        fallback_reason,
        handoff_path,
        git_exclude_added,
        tokens_estimate: render::estimate_tokens(&markdown),
        redactions: redactor.count(),
        markdown,
        resume_prompt,
        clipboard,
    })
}

/// `$HOME` itself (where `~/.samekit` already lives) or any folder above it is never a project.
fn is_home_or_above(root: &Path, home: &Path) -> bool {
    home.starts_with(root)
}
