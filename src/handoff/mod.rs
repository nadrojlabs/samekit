//! `samekit handoff`: lets another AI harness pick up where one stopped.
//!
//! Builds the handoff from logs the harnesses already keep on this machine, plus git. No model,
//! no tokens, no network. If no session can be read, it still writes a git-only handoff.

pub mod adapters;
pub mod digest;
pub mod gitstate;
pub mod history;
pub mod limits;
pub mod output;
pub mod project;
pub mod redact;
pub mod render;
pub mod t3;

use crate::model::Harness;
use adapters::SessionAdapter;
use anyhow::{bail, Result};
use digest::{SessionDigest, SessionRef};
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
    /// Harnesses whose sessions to read (`samekit harness handoff`). Empty means all of them.
    pub harnesses: Vec<Harness>,
    /// How to pick the session.
    pub select: Selection,
}

/// Which session a handoff comes from.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// Only this harness (`--from`).
    pub from: Option<Harness>,
    /// This exact session (`--session`): a full id or a unique prefix, of any age and any
    /// project. It also overrides `exclude`.
    pub session: Option<String>,
    /// Sessions to pass over, normally the one this command runs inside of
    /// (see [`current_sessions`]).
    pub exclude: Vec<(Harness, String)>,
}

impl Selection {
    fn excludes(&self, harness: Harness, id: &str) -> bool {
        self.exclude.iter().any(|(h, x)| *h == harness && x == id)
    }
}

/// Environment variables that name the session a command runs inside of. Antigravity sets
/// none that we know of.
const CURRENT_SESSION_VARS: [(&str, Harness); 3] = [
    ("CLAUDE_CODE_SESSION_ID", Harness::Claude),
    ("CODEX_THREAD_ID", Harness::Codex),
    ("CURSOR_CONVERSATION_ID", Harness::Cursor),
];

/// The harness sessions this process runs inside of, read from the environment through `var`.
/// A handoff run from inside a harness should come from the session that stopped, not the
/// one asking.
pub fn current_sessions(var: impl Fn(&str) -> Option<String>) -> Vec<(Harness, String)> {
    CURRENT_SESSION_VARS
        .iter()
        .filter_map(|(name, harness)| {
            var(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .map(|v| (*harness, v))
        })
        .collect()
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
    /// The session this command runs inside of, when it was passed over.
    pub skipped_current: Option<SkippedSession>,
    /// Where the project lived when the session ran, if it has moved since.
    pub moved_from: Option<PathBuf>,
    /// The earlier session this one started from a handoff of, if any.
    pub continues: Option<render::Continues>,
}

/// A session that was passed over because the command runs inside of it.
#[derive(Debug, Clone, Serialize)]
pub struct SkippedSession {
    pub harness: String,
    pub harness_name: String,
    pub session_id: String,
}

/// Builds the handoff for the project around `opts.cwd`, writes it, and copies the prompt.
pub fn build_handoff(opts: &HandoffOptions) -> Result<HandoffReport> {
    let scratch = Scratch::for_home(&opts.home);
    // An exact --session id searches every harness, even ones the config turns off.
    let harnesses = match (&opts.select.session, opts.select.from) {
        (Some(_), None) => Vec::new(),
        _ => enabled(&opts.harnesses, opts.select.from),
    };
    let adapters = adapters::registry(&harnesses);
    let cwd_root = project::project_root(&opts.cwd, &opts.home);

    // An exact session is found first, since it can also tell where the project is.
    let picked = match &opts.select.session {
        Some(wanted) => Some(find_by_id(&adapters, &opts.home, wanted)?),
        None => None,
    };
    let picked_digest = match &picked {
        Some((adapter, sref)) => Some(read_digest(*adapter, sref, &opts.home).map_err(|e| {
            anyhow::anyhow!(
                "Couldn't read {} session {}: {e:#}",
                adapter.harness().display_name(),
                sref.id
            )
        })?),
        None => None,
    };

    // The project is the one around the current folder. With --session from outside any
    // project, it is the project the session worked on, if that folder still exists.
    let (root, source) = match (&cwd_root, &picked_digest) {
        (Some(r), _) => (r.clone(), RootSource::CurrentDir),
        (None, Some(d)) => {
            let edits: Vec<PathBuf> = d.edits.iter().map(|e| e.path.clone()).collect();
            let launch = d.launch_dir.as_deref();
            match project::infer(&edits, launch, &opts.home, &scratch).filter(|p| p.root.is_dir()) {
                Some(p) => (p.root, p.source),
                None => (opts.cwd.clone(), RootSource::CurrentDir),
            }
        }
        (None, None) => (opts.cwd.clone(), RootSource::CurrentDir),
    };
    if opts.write_file && is_home_or_above(&root, &opts.home) {
        bail!(
            "No project found around {}. Run `samekit handoff` inside a project folder, or add --stdout to print the handoff instead.",
            opts.cwd.display()
        );
    }

    // Otherwise the most recent session that worked on this project; git-only if none can be read.
    let since = SystemTime::now()
        .checked_sub(LOOKBACK)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut skipped_current = None;
    let found = match picked {
        Some(p) => Some(p),
        None => {
            let (found, skipped) = find_session(&adapters, &opts.home, &root, since, &opts.select);
            skipped_current = skipped;
            found
        }
    };
    let (session, digest, fallback_reason) = match found {
        Some((_, sref)) if picked_digest.is_some() => (Some(sref), picked_digest, None),
        Some((adapter, sref)) => match read_digest(adapter, &sref, &opts.home) {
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
            Some(match (opts.select.from, &skipped_current) {
                (Some(h), _) => format!(
                    "no {} session found for this project in the last 7 days",
                    h.display_name()
                ),
                (None, Some(_)) => {
                    "no other harness session found for this project in the last 7 days".to_string()
                }
                (None, None) => {
                    "no harness session found for this project in the last 7 days".to_string()
                }
            }),
        ),
    };

    // A session from before the project moved: map its edits to the current folder.
    let mut digest = digest;
    let moved = digest.as_ref().and_then(|d| {
        let edits: Vec<PathBuf> = d.edits.iter().map(|e| e.path.clone()).collect();
        project::moved_from(&edits, &root, &opts.home, &scratch)
    });
    if let (Some(old), Some(d)) = (&moved, digest.as_mut()) {
        for e in &mut d.edits {
            if let Ok(rel) = e.path.strip_prefix(old) {
                e.path = root.join(rel);
            }
        }
    }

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
        source,
    };

    // A chat that started from a handoff links back to the session it continues.
    let continues = digest
        .as_ref()
        .and_then(|d| continued_session(d, &root, &opts.home));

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
            moved_from: moved.as_deref(),
            transcript: session.as_ref().map(|s| s.path.as_path()),
            continues: continues.as_ref(),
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
    if let (Some(d), Some(s)) = (&digest, &session) {
        // Best effort: a handoff still works when the history can't be written.
        let _ = history::record(
            &opts.home,
            history::HandoffRecord {
                at: unix_now(),
                harness: d.harness,
                session_id: d.session_id.clone(),
                project: root.clone(),
                transcript: Some(s.path.clone()),
            },
        );
    }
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
        skipped_current,
        moved_from: moved,
        continues,
    })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The earlier session `d` continues, with its original ask when its log can still be read.
fn continued_session(d: &SessionDigest, root: &Path, home: &Path) -> Option<render::Continues> {
    let records = history::load(home);
    let rec = history::parent(&records, d, root)?;
    let all = adapters::registry(&[]);
    let original_ask = find_by_id(&all, home, &rec.session_id)
        .ok()
        .filter(|(_, s)| s.harness == rec.harness)
        .and_then(|(adapter, s)| read_digest(adapter, &s, home).ok())
        .and_then(|p| render::original_ask(&p).map(str::to_string));
    Some(render::Continues {
        harness: rec.harness,
        session_id: rec.session_id.clone(),
        handed_off_at: rec.at,
        transcript: rec.transcript.clone(),
        original_ask,
    })
}

type Found<'a> = (&'a dyn SessionAdapter, SessionRef);

/// The session to look at for `cwd`: `session` (an id or unique prefix) when given, else the
/// newest session in the last 7 days that worked on the project around `cwd`. Unlike a
/// handoff, the session this command runs inside of is included: it's the one to look at.
pub fn session_for(
    home: &Path,
    cwd: &Path,
    harnesses: &[Harness],
    session: Option<&str>,
) -> Result<Option<(SessionRef, SessionDigest)>> {
    let adapters = adapters::registry(&match session {
        Some(_) => Vec::new(),
        None => harnesses.to_vec(),
    });
    let found = match session {
        Some(id) => Some(find_by_id(&adapters, home, id)?),
        None => {
            let root = project::project_root(cwd, home).unwrap_or_else(|| cwd.to_path_buf());
            let since = SystemTime::now()
                .checked_sub(LOOKBACK)
                .unwrap_or(SystemTime::UNIX_EPOCH);
            find_session(&adapters, home, &root, since, &Selection::default()).0
        }
    };
    let Some((adapter, sref)) = found else {
        return Ok(None);
    };
    let d = read_digest(adapter, &sref, home)?;
    Ok(Some((sref, d)))
}

/// Sessions changed in the last `within`, newest first, read in full; at most `limit`. For
/// the menu bar's live suggestions. Sessions that can't be read are skipped.
pub fn live_sessions(
    home: &Path,
    harnesses: &[Harness],
    within: std::time::Duration,
    limit: usize,
) -> Vec<(SessionRef, SessionDigest)> {
    let adapters = adapters::registry(harnesses);
    let since = SystemTime::now()
        .checked_sub(within)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    discover_all(&adapters, home, since)
        .into_iter()
        .take(limit)
        .filter_map(|(adapter, s)| read_digest(adapter, &s, home).ok().map(|d| (s, d)))
        .collect()
}

/// The session a tool's status line names: read straight from `transcript` when it's a
/// Claude Code log, else found by `id` among `harness`'s sessions. `None` when neither works.
pub fn session_live(
    home: &Path,
    harness: Harness,
    id: Option<&str>,
    transcript: Option<&Path>,
) -> Option<SessionDigest> {
    let adapters = adapters::registry(&[harness]);
    let adapter = adapters.iter().find(|a| a.harness() == harness)?;
    if harness == Harness::Claude {
        if let Some(path) = transcript.filter(|p| p.is_file()) {
            let sref = SessionRef {
                harness,
                id: path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path: path.to_path_buf(),
                modified: 0,
                title: None,
                hint_dir: None,
            };
            return read_digest(adapter.as_ref(), &sref, home).ok();
        }
    }
    let (adapter, sref) = find_by_id(&adapters, home, id?).ok()?;
    read_digest(adapter, &sref, home).ok()
}

/// The harnesses to read: the configured ones, narrowed to `from`.
fn enabled(configured: &[Harness], from: Option<Harness>) -> Vec<Harness> {
    match from {
        // `--from` names one harness, even one auto-detection would skip.
        Some(h) => vec![h],
        None => configured.to_vec(),
    }
}

/// Every session modified since `since`, newest first. An adapter that fails to list its
/// sessions is skipped rather than failing the command.
/// Parses a session and fills in the context window from the model when the log lacks it.
fn read_digest(adapter: &dyn SessionAdapter, s: &SessionRef, home: &Path) -> Result<SessionDigest> {
    let mut d = adapter.digest(s)?;
    limits::fill_context_limit(&mut d, home);
    Ok(d)
}

fn discover_all<'a>(
    adapters: &'a [Box<dyn SessionAdapter>],
    home: &Path,
    since: SystemTime,
) -> Vec<Found<'a>> {
    let mut all: Vec<Found<'a>> = adapters
        .iter()
        .flat_map(|a| {
            a.discover(home, since)
                .unwrap_or_default()
                .into_iter()
                .map(move |s| (a.as_ref(), s))
        })
        .collect();
    all.sort_by_key(|c| std::cmp::Reverse(c.1.modified));
    all
}

/// Newest session that worked on `project`, passing over excluded ones. Also returns the
/// excluded session it passed over, if any did touch the project.
fn find_session<'a>(
    adapters: &'a [Box<dyn SessionAdapter>],
    home: &Path,
    project: &Path,
    since: SystemTime,
    select: &Selection,
) -> (Option<Found<'a>>, Option<SkippedSession>) {
    let mut skipped = None;
    for (adapter, s) in discover_all(adapters, home, since) {
        if !adapter.touches(&s, project) {
            continue;
        }
        if select.excludes(s.harness, &s.id) {
            skipped.get_or_insert(SkippedSession {
                harness: s.harness.id().to_string(),
                harness_name: s.harness.display_name().to_string(),
                session_id: s.id.clone(),
            });
            continue;
        }
        return (Some((adapter, s)), skipped);
    }
    (None, skipped)
}

/// The session whose id is `wanted` or starts with it (case-insensitive), at any age.
fn find_by_id<'a>(
    adapters: &'a [Box<dyn SessionAdapter>],
    home: &Path,
    wanted: &str,
) -> Result<Found<'a>> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        bail!("--session needs a session id (see `samekit handoff --list`)");
    }
    let mut matches: Vec<Found<'a>> = discover_all(adapters, home, SystemTime::UNIX_EPOCH)
        .into_iter()
        .filter(|(_, s)| s.id.to_lowercase().starts_with(&wanted))
        .collect();
    // An exact id wins over longer ids that share it as a prefix.
    if let Some(i) = matches
        .iter()
        .position(|(_, s)| s.id.to_lowercase() == wanted)
    {
        return Ok(matches.swap_remove(i));
    }
    match matches.len() {
        0 => bail!(
            "No session matches `{wanted}`. Run `samekit handoff --list` to see recent sessions."
        ),
        1 => Ok(matches.remove(0)),
        n => {
            let ids: Vec<String> = matches
                .iter()
                .take(5)
                .map(|(_, s)| format!("{} {}", s.harness.display_name(), s.id))
                .collect();
            bail!(
                "`{wanted}` matches {n} sessions; use more of the id:\n  {}",
                ids.join("\n  ")
            )
        }
    }
}

/// One row of `samekit handoff --list`.
#[derive(Debug, Clone, Serialize)]
pub struct SessionListing {
    pub harness: String,
    pub harness_name: String,
    pub session_id: String,
    pub title: Option<String>,
    /// Last modified time, in Unix seconds.
    pub modified: u64,
    /// The project the session worked on, from its edits or launch folder.
    pub project: Option<PathBuf>,
    /// False when that folder no longer exists (moved or deleted).
    pub project_exists: bool,
    /// The folder the session originally used, when the project has moved since and
    /// `project` is its new location.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<PathBuf>,
    /// True when the session only worked in a scratch folder (temporary workspace).
    pub scratch: bool,
    pub context_tokens: Option<u64>,
    pub context_limit: Option<u64>,
    pub rate_limit_percent: Option<f64>,
    /// True for the session this command runs inside of.
    pub current: bool,
    /// Why the session couldn't be read, when it couldn't.
    pub error: Option<String>,
}

/// Recent sessions across harnesses and projects, newest first, at most `limit`.
pub fn list_sessions(
    home: &Path,
    harnesses: &[Harness],
    select: &Selection,
    limit: usize,
) -> Vec<SessionListing> {
    let scratch = Scratch::for_home(home);
    let mut parents: Option<Vec<PathBuf>> = None; // gathered only if a project is missing
    let adapters = adapters::registry(&enabled(harnesses, select.from));
    let since = SystemTime::now()
        .checked_sub(LOOKBACK)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    discover_all(&adapters, home, since)
        .into_iter()
        .take(limit)
        .map(|(adapter, s)| {
            let digest = read_digest(adapter, &s, home);
            let d = digest.as_ref().ok();
            let project = d.and_then(|d| {
                let edits: Vec<PathBuf> = d.edits.iter().map(|e| e.path.clone()).collect();
                let launch = d.launch_dir.as_deref().or(s.hint_dir.as_deref());
                project::infer(&edits, launch, home, &scratch)
                    .map(|p| p.root)
                    .or_else(|| project::guess_missing_root(&edits, home, &scratch))
            });
            // A project folder that moved (for example to another parent folder) is found again,
            // so the menu bar can still hand it off from the new location.
            let mut moved_from = None;
            let project = match project {
                Some(p) if !p.exists() && !scratch.is_scratch(&p) => {
                    let parents = parents.get_or_insert_with(|| project::relocation_parents(home));
                    match project::find_moved(&p, home, parents) {
                        Some(new) => {
                            moved_from = Some(p);
                            Some(new)
                        }
                        None => Some(p),
                    }
                }
                other => other,
            };
            let in_scratch = project.as_deref().is_some_and(|p| scratch.is_scratch(p));
            SessionListing {
                harness: s.harness.id().to_string(),
                harness_name: s.harness.display_name().to_string(),
                current: select.excludes(s.harness, &s.id),
                title: d.and_then(|d| d.title.clone()).or_else(|| s.title.clone()),
                modified: s.modified,
                project_exists: project.as_deref().is_some_and(Path::is_dir),
                moved_from,
                scratch: in_scratch,
                project,
                context_tokens: d.and_then(|d| d.context_tokens),
                context_limit: d.and_then(|d| d.context_limit),
                rate_limit_percent: d.and_then(|d| d.rate_limit.as_ref().map(|r| r.used_percent)),
                error: digest.as_ref().err().map(|e| format!("{e:#}")),
                session_id: s.id,
            }
        })
        .collect()
}

/// Parser health for one harness (`samekit handoff --check`).
#[derive(Debug, Clone, Serialize)]
pub struct HarnessCheck {
    pub harness: String,
    pub harness_name: String,
    /// `ok`, `warnings`, `error`, `no sessions`, or `turned off` (left out by
    /// `samekit harness handoff`).
    pub status: String,
    /// Sessions modified in the last 7 days.
    pub recent_sessions: usize,
    /// The newest session, which is the one parsed.
    pub session_id: Option<String>,
    pub modified: Option<u64>,
    pub harness_version: Option<String>,
    pub user_messages: usize,
    pub edits: usize,
    pub commands: usize,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

impl HarnessCheck {
    fn empty(harness: Harness, status: &str) -> Self {
        Self {
            harness: harness.id().to_string(),
            harness_name: harness.display_name().to_string(),
            status: status.to_string(),
            recent_sessions: 0,
            session_id: None,
            modified: None,
            harness_version: None,
            user_messages: 0,
            edits: 0,
            commands: 0,
            warnings: Vec::new(),
            error: None,
        }
    }
}

/// Parses the newest session of each harness and reports what the parser couldn't read.
/// Run after a harness update to see whether its log format changed.
pub fn check_harnesses(home: &Path, harnesses: &[Harness]) -> Vec<HarnessCheck> {
    let since = SystemTime::now()
        .checked_sub(LOOKBACK)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    adapters::registry(&[])
        .iter()
        .map(|adapter| {
            let harness = adapter.harness();
            if !harnesses.is_empty() && !harnesses.contains(&harness) {
                return HarnessCheck::empty(harness, "turned off");
            }
            let mut sessions = adapter.discover(home, since).unwrap_or_default();
            sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
            let mut check = HarnessCheck::empty(harness, "no sessions");
            check.recent_sessions = sessions.len();
            let Some(newest) = sessions.first() else {
                return check;
            };
            check.session_id = Some(newest.id.clone());
            check.modified = Some(newest.modified);
            match adapter.digest(newest) {
                Ok(d) => {
                    check.status = if d.parser_warnings.is_empty() {
                        "ok"
                    } else {
                        "warnings"
                    }
                    .to_string();
                    check.harness_version = d.harness_version;
                    check.user_messages = d.user_messages.len();
                    check.edits = d.edits.len();
                    check.commands = d.commands.len();
                    check.warnings = d.parser_warnings;
                }
                Err(e) => {
                    check.status = "error".to_string();
                    check.error = Some(format!("{e:#}"));
                }
            }
            check
        })
        .collect()
}

/// `$HOME` itself (where `~/.samekit` already lives) or any folder above it is never a project.
fn is_home_or_above(root: &Path, home: &Path) -> bool {
    home.starts_with(root)
}
