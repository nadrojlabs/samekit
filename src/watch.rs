use crate::config::{load_machine_config, SameKitPaths};
use crate::harnesses;
use crate::secrets::SecretStore;
use crate::sync::run_sync;
use anyhow::Result;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Notices when the process that started `samekit watch` exits. The menu bar app runs the watch as
/// a child; if the app quits or is killed, the child would otherwise keep running and a second
/// watch starts with the next app. On Unix an orphaned process is re-parented, so a changed parent
/// id means the parent is gone. A watch started directly by launchd or systemd (parent id 1) is
/// left alone.
struct ParentWatch {
    #[cfg(unix)]
    started_under: u32,
}

impl ParentWatch {
    fn start() -> Self {
        Self {
            #[cfg(unix)]
            started_under: std::os::unix::process::parent_id(),
        }
    }

    fn is_gone(&self) -> bool {
        #[cfg(unix)]
        {
            self.started_under != 1 && std::os::unix::process::parent_id() != self.started_under
        }
        #[cfg(not(unix))]
        {
            false
        }
    }
}

pub fn run_watch(
    paths: &SameKitPaths,
    secrets: &dyn SecretStore,
    interval_secs: u64,
    use_git: bool,
    json_events: bool,
) -> Result<()> {
    let machine = load_machine_config(&paths.machine_config)?;
    let enabled = harnesses::active_harnesses(&paths.home, &machine.enabled_harnesses);

    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher: RecommendedWatcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })?;

    let mut watched_dirs = BTreeSet::new();
    if paths.store_dir.exists() {
        watched_dirs.insert(paths.store_dir.clone());
    }
    if paths.local_profiles_dir.exists() {
        watched_dirs.insert(paths.local_profiles_dir.clone());
    }
    for harness in &enabled {
        for p in harnesses::watch_paths(*harness, &paths.home) {
            if p.exists() {
                watched_dirs.insert(p);
            } else if let Some(parent) = p.parent() {
                if parent.exists() {
                    watched_dirs.insert(parent.to_path_buf());
                }
            }
        }
    }

    for dir in &watched_dirs {
        let mode = if dir.is_dir() {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        let _ = watcher.watch(dir, mode);
    }

    if !json_events {
        eprintln!(
            "samekit watch: monitoring {} path(s), polling remote every {}s (Ctrl+C to stop)",
            watched_dirs.len(),
            interval_secs
        );
    }

    let debounce = Duration::from_millis(800);
    let poll_interval = Duration::from_secs(interval_secs.max(5));
    let mut pending_since: Option<Instant> = None;
    let mut last_sync = Instant::now();
    // Ignore self-triggered FS events briefly right after a sync write.
    let mut suppress_until = Instant::now();
    let parent = ParentWatch::start();

    loop {
        if parent.is_gone() {
            // The app (or shell) that started this watch has exited; don't keep syncing alone.
            break;
        }
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Ok(event)) => {
                if Instant::now() < suppress_until {
                    continue;
                }
                if is_relevant_event(&event, &paths.store_dir) {
                    pending_since = Some(Instant::now());
                }
            }
            Ok(Err(err)) => {
                if !json_events {
                    eprintln!("watch warning: {err}");
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let due_debounce = pending_since
            .map(|t| t.elapsed() >= debounce)
            .unwrap_or(false);
        let due_poll = last_sync.elapsed() >= poll_interval;

        if due_debounce || due_poll {
            pending_since = None;
            match run_sync(paths, secrets, false, use_git) {
                Ok(report) => {
                    let has_activity = !report.actions.is_empty()
                        || !report.conflicts.is_empty()
                        || report.git_pulled
                        || report.git_pushed;
                    if json_events {
                        println!("{}", serde_json::to_string(&report)?);
                    } else if has_activity {
                        eprintln!(
                            "samekit sync: {} action(s), {} conflict(s)",
                            report.actions.len(),
                            report.conflicts.len()
                        );
                    }
                }
                Err(err) => {
                    if json_events {
                        println!("{}", serde_json::json!({ "error": err.to_string() }));
                    } else {
                        eprintln!("samekit sync error: {err}");
                    }
                }
            }
            suppress_until = Instant::now() + Duration::from_millis(600);
            last_sync = Instant::now();
        }
    }

    Ok(())
}

fn is_relevant_event(event: &Event, store_dir: &Path) -> bool {
    let git_dir = store_dir.join(".git");
    event.paths.iter().any(|p| {
        if p.starts_with(&git_dir) {
            return false;
        }
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            if name == ".DS_Store" || name.ends_with(".tmp") || name.ends_with(".swp") {
                return false;
            }
        }
        true
    })
}
