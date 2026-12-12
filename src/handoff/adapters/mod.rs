//! One adapter per harness. Each reads that harness's local session logs, read-only, and turns
//! them into a [`SessionDigest`]. Adapters are lenient: unknown entries become parser warnings,
//! malformed lines are skipped, and nothing here panics on bad input.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod grok;

use super::digest::{SessionDigest, SessionRef};
use crate::model::Harness;
use anyhow::Result;
use regex::Regex;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub trait SessionAdapter {
    fn harness(&self) -> Harness;

    /// Sessions modified at or after `since`. Cheap: no full parse.
    fn discover(&self, home: &Path, since: SystemTime) -> Result<Vec<SessionRef>>;

    /// Cheap check that the session worked on `project` (folder or mentioned path).
    fn touches(&self, session: &SessionRef, project: &Path) -> bool;

    /// Full streaming parse.
    fn digest(&self, session: &SessionRef) -> Result<SessionDigest>;
}

/// Adapters for the harnesses enabled on this machine. An empty list means all of them.
pub fn registry(enabled: &[Harness]) -> Vec<Box<dyn SessionAdapter>> {
    let all: Vec<Box<dyn SessionAdapter>> = vec![
        Box::new(claude::ClaudeAdapter),
        Box::new(antigravity::AntigravityAdapter),
        Box::new(codex::CodexAdapter),
        Box::new(grok::GrokAdapter),
    ];
    all.into_iter()
        .filter(|a| enabled.is_empty() || enabled.contains(&a.harness()))
        .collect()
}

pub(crate) fn unix_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn modified_secs(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .map(unix_secs)
}

/// True when the file mentions a path inside `project`. Streams the file line by line, so
/// large logs are fine.
pub(crate) fn file_mentions(path: &Path, project: &Path) -> bool {
    let needle = format!("{}/", project.display());
    let Ok(re) = regex::bytes::Regex::new(&regex::escape(&needle)) else {
        return false;
    };
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    BufReader::new(file)
        .split(b'\n')
        .map_while(|line| line.ok())
        .any(|line| re.is_match(&line))
}

/// Last few meaningful lines of a command's output, joined on one line. Keeps only the final
/// frame of progress bars and drops git/transfer chatter.
pub(crate) fn output_tail(output: &str, max_lines: usize) -> String {
    static NOISE: OnceLock<Regex> = OnceLock::new();
    let noise = NOISE.get_or_init(|| {
        Regex::new(
            r"^(remote: (Resolving|Counting|Compressing|Enumerating)|(Resolving|Counting|Compressing|Writing|Enumerating) (deltas|objects)|Command running in background|Output is being written to)",
        )
        .expect("valid noise pattern")
    });
    let lines: Vec<&str> = output
        .lines()
        .map(|l| l.rsplit('\r').next().unwrap_or(l).trim())
        .filter(|l| !l.is_empty() && !noise.is_match(l))
        .collect();
    lines[lines.len().saturating_sub(max_lines)..].join(" ⏎ ")
}

/// Records an unknown entry once, with a running count, instead of one warning per line.
pub(crate) fn warn_once(warnings: &mut Vec<(String, usize)>, what: String) {
    match warnings.iter_mut().find(|(w, _)| *w == what) {
        Some((_, n)) => *n += 1,
        None => warnings.push((what, 1)),
    }
}

pub(crate) fn format_warnings(warnings: Vec<(String, usize)>) -> Vec<String> {
    warnings
        .into_iter()
        .map(|(w, n)| if n > 1 { format!("{w} (×{n})") } else { w })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_tail_keeps_last_meaningful_lines() {
        let out = "Compiling a\r50%\r100%\nremote: Counting objects: 3\nline two\n\nline three\n";
        assert_eq!(output_tail(out, 2), "line two ⏎ line three");
        assert_eq!(output_tail(out, 5), "100% ⏎ line two ⏎ line three");
        assert_eq!(output_tail("", 3), "");
    }
}
