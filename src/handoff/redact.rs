//! Scrubs secrets out of free text before it reaches a handoff file or the clipboard.
//!
//! Two layers: well-known token shapes plus `KEY=value` style assignments, and exact matches
//! of the secret values SameKit already holds in the Keychain.

use regex::Regex;
use std::cell::Cell;
use std::sync::OnceLock;

pub const REDACTED: &str = "[REDACTED]";

/// Known secrets shorter than this are skipped: they would match ordinary words.
const MIN_KNOWN_SECRET_LEN: usize = 8;

fn token_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            r"sk-[A-Za-z0-9_\-]{16,}",       // OpenAI / Anthropic style keys
            r"gh[pousr]_[A-Za-z0-9]{20,}",   // GitHub tokens
            r"github_pat_[A-Za-z0-9_]{20,}", // GitHub fine-grained tokens
            r"AKIA[0-9A-Z]{16}",             // AWS access key ids
            r"xox[abpr]-[A-Za-z0-9\-]{10,}", // Slack tokens
            r"AIza[0-9A-Za-z_\-]{30,}",      // Google API keys
            r"eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}", // JWTs
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("valid secret pattern"))
        .collect()
    })
}

/// `API_KEY=...`, `token: ...`, `password = "..."`: keeps the name, drops the value.
fn assignment_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r#"(?i)((?:api[_-]?key|token|secret|password|passwd|auth)[a-z_]*\s*[=:]\s*['"]?)([^\s'"$\[]{8,})"#,
        )
        .expect("valid assignment pattern")
    })
}

fn sensitive_file_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)(^|/)(\.env(\..*)?|.*\.pem|.*\.key|credentials.*|.*secret.*\.json|id_rsa.*|id_ed25519.*)$",
        )
        .expect("valid sensitive-file pattern")
    })
}

/// True for files whose contents must never appear in a handoff (`.env*`, keys, credentials).
pub fn is_sensitive_file(path: &str) -> bool {
    sensitive_file_pattern().is_match(path)
}

/// Redacts text and counts how many values it removed.
pub struct Redactor {
    known: Vec<String>,
    count: Cell<usize>,
}

impl Redactor {
    /// `known_secrets` are exact values to scrub (for example, from the Keychain).
    pub fn new(known_secrets: impl IntoIterator<Item = String>) -> Self {
        let mut known: Vec<String> = known_secrets
            .into_iter()
            .filter(|s| s.len() >= MIN_KNOWN_SECRET_LEN)
            .collect();
        // Longest first, so a secret that contains another is replaced whole.
        known.sort_by_key(|s| std::cmp::Reverse(s.len()));
        known.dedup();
        Self {
            known,
            count: Cell::new(0),
        }
    }

    /// Number of values redacted so far.
    pub fn count(&self) -> usize {
        self.count.get()
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        let mut found = 0;

        for secret in &self.known {
            let n = out.matches(secret.as_str()).count();
            if n > 0 {
                found += n;
                out = out.replace(secret.as_str(), REDACTED);
            }
        }
        for re in token_patterns() {
            let n = re.find_iter(&out).count();
            if n > 0 {
                found += n;
                out = re.replace_all(&out, REDACTED).into_owned();
            }
        }
        let re = assignment_pattern();
        let n = re.find_iter(&out).count();
        if n > 0 {
            found += n;
            out = re
                .replace_all(&out, |c: &regex::Captures| format!("{}{REDACTED}", &c[1]))
                .into_owned();
        }

        self.count.set(self.count.get() + found);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_token_shapes() {
        let r = Redactor::new(Vec::new());
        let text =
            "export OPENAI=sk-abcdefghijklmnopqrstuv and ghp_abcdefghijklmnopqrstuvwxyz0123 \
                    plus AKIAABCDEFGHIJKLMNOP";
        let out = r.redact(text);
        assert!(!out.contains("sk-abc"));
        assert!(!out.contains("ghp_"));
        assert!(!out.contains("AKIA"));
        assert_eq!(r.count(), 3);
    }

    #[test]
    fn redacts_assignments_but_keeps_the_name() {
        let r = Redactor::new(Vec::new());
        let out = r.redact("STRIPE_API_KEY=livevalue123456 password: \"hunter2hunter2\"");
        assert_eq!(out, "STRIPE_API_KEY=[REDACTED] password: \"[REDACTED]\"");
        assert_eq!(r.count(), 2);
    }

    #[test]
    fn redacts_private_key_blocks() {
        let r = Redactor::new(Vec::new());
        let out = r.redact(
            "key:\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\ndef\n-----END RSA PRIVATE KEY-----\nend",
        );
        assert_eq!(out, "key:\n[REDACTED]\nend");
    }

    #[test]
    fn redacts_known_values_exactly_and_skips_short_ones() {
        let r = Redactor::new(vec!["my-keychain-value-42".to_string(), "abc".to_string()]);
        let out = r.redact("curl -H 'X: my-keychain-value-42' https://abc.example");
        assert_eq!(out, "curl -H 'X: [REDACTED]' https://abc.example");
        assert_eq!(r.count(), 1);
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let r = Redactor::new(Vec::new());
        let text = "Fix the auth flow in src/login.rs and rerun cargo test";
        assert_eq!(r.redact(text), text);
        assert_eq!(
            r.redact("already [REDACTED] here"),
            "already [REDACTED] here"
        );
        assert_eq!(r.count(), 0);
    }

    #[test]
    fn flags_sensitive_files() {
        for p in [
            ".env",
            "app/.env.local",
            "certs/server.pem",
            "id_rsa",
            "aws/credentials",
        ] {
            assert!(is_sensitive_file(p), "{p}");
        }
        for p in ["src/env.rs", "README.md", "keyboard.rs"] {
            assert!(!is_sensitive_file(p), "{p}");
        }
    }
}
