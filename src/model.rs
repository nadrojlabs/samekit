use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Antigravity,
    Claude,
    /// Grok Build (formerly Cursor). It still keeps its config under `~/.cursor/`, and the
    /// serialized id stays `cursor` so existing `machine.toml` / `state.json` files keep working.
    Cursor,
    Codex,
    Gemini,
}

impl Harness {
    pub const ALL: [Harness; 5] = [
        Harness::Antigravity,
        Harness::Claude,
        Harness::Cursor,
        Harness::Codex,
        Harness::Gemini,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Harness::Antigravity => "antigravity",
            Harness::Claude => "claude",
            Harness::Cursor => "cursor",
            Harness::Codex => "codex",
            Harness::Gemini => "gemini",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Harness::Antigravity => "Antigravity",
            Harness::Claude => "Claude Code",
            Harness::Cursor => "Grok Build",
            Harness::Codex => "Codex CLI",
            Harness::Gemini => "Gemini CLI",
        }
    }
}

impl fmt::Display for Harness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl FromStr for Harness {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "antigravity" => Ok(Harness::Antigravity),
            "claude" | "claude-code" => Ok(Harness::Claude),
            "cursor" | "grok" | "grok-build" | "grokbuild" => Ok(Harness::Cursor),
            "codex" | "codex-cli" => Ok(Harness::Codex),
            "gemini" | "gemini-cli" => Ok(Harness::Gemini),
            other => anyhow::bail!(
                "Unknown harness '{other}'. Expected one of: antigravity, claude, grok (or cursor), codex, gemini"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Skill,
    Rule,
    Mcp,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Skill => "skill",
            ItemKind::Rule => "rule",
            ItemKind::Mcp => "mcp",
        }
    }
}

impl fmt::Display for ItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "skill" | "skills" => Ok(ItemKind::Skill),
            "rule" | "rules" => Ok(ItemKind::Rule),
            "mcp" | "mcps" => Ok(ItemKind::Mcp),
            other => anyhow::bail!("Unknown item kind '{other}'. Expected skill, rule, or mcp"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ItemKey {
    pub kind: ItemKind,
    pub name: String,
}

impl ItemKey {
    pub fn new(kind: ItemKind, name: impl Into<String>) -> Self {
        Self {
            kind,
            name: name.into(),
        }
    }

    pub fn canonical_id(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.name)
    }
}

impl fmt::Display for ItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind.as_str(), self.name)
    }
}

impl FromStr for ItemKey {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (kind_str, name) = s.split_once(':').ok_or_else(|| {
            anyhow::anyhow!("Expected item key as <skill|rule|mcp>:<name>, got '{s}'")
        })?;
        let kind = ItemKind::from_str(kind_str)?;
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!("Item name cannot be empty in '{s}'");
        }
        Ok(Self::new(kind, name))
    }
}

/// A portable skill directory bundle (relative unix path -> bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillBundle {
    pub name: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl SkillBundle {
    pub fn content_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"skill-v1\n");
        for (rel, bytes) in &self.files {
            hasher.update(rel.as_bytes());
            hasher.update(b"\0");
            let normalized = normalize_if_utf8(bytes);
            hasher.update((normalized.len() as u64).to_be_bytes());
            hasher.update(&normalized);
            hasher.update(b"\n");
        }
        hex::encode(hasher.finalize())
    }
}

/// A portable global rule/instruction document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDoc {
    pub name: String,
    pub body: String,
}

impl RuleDoc {
    pub fn normalized_body(&self) -> String {
        normalize_newlines(&self.body).trim().to_string()
    }

    pub fn content_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"rule-v1\n");
        hasher.update(self.normalized_body().as_bytes());
        hex::encode(hasher.finalize())
    }
}

/// Canonical transport-neutral MCP server definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    #[serde(flatten)]
    pub transport: McpTransport,
}

/// App bundles of the AI tools themselves. A server that runs from inside one of these was set up
/// by that tool for its own use (e.g. Codex's `node_repl` inside ChatGPT.app).
/// Servers inside other apps are left out on purpose: those are often meant for every tool.
const AI_TOOL_APP_BUNDLES: [&str; 8] = [
    "ChatGPT.app",
    "Codex.app",
    "Claude.app",
    "Cursor.app",
    "Grok Build.app",
    "Antigravity.app",
    "Antigravity IDE.app",
    "Gemini.app",
];

impl McpServer {
    /// Whether this server is built into one AI tool's app, so it can't be shared with the others.
    pub fn is_built_into_tool(&self) -> bool {
        match &self.transport {
            McpTransport::Stdio { command, .. } => AI_TOOL_APP_BUNDLES
                .iter()
                .any(|app| command.contains(&format!("/{app}/Contents/"))),
            McpTransport::Http { .. } => false,
        }
    }

    pub fn is_remote_oauth_candidate(&self) -> bool {
        match &self.transport {
            McpTransport::Http { url, headers } => headers.is_empty() && !is_loopback_url(url),
            McpTransport::Stdio { .. } => false,
        }
    }

    /// Probe a remote HTTP MCP endpoint to determine whether it actually requires OAuth sign-in.
    /// Public MCP servers returning 2xx (e.g. docs MCPs) do not need OAuth reminders.
    /// Servers returning 401/403 or advertising `WWW-Authenticate` do require sign-in.
    /// Falls back conservatively to `true` if offline or the probe cannot complete.
    pub fn requires_oauth_signin(&self) -> bool {
        if !self.is_remote_oauth_candidate() {
            return false;
        }
        let McpTransport::Http { url, .. } = &self.transport else {
            return false;
        };
        if std::env::var("SAMEKIT_OAUTH_PROBE")
            .map(|v| v.eq_ignore_ascii_case("off"))
            .unwrap_or(false)
        {
            return true;
        }
        probe_remote_mcp_requires_oauth(url).unwrap_or(true)
    }

    pub fn content_hash(&self) -> String {
        let canonical = serde_json::to_vec(&self.transport).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(b"mcp-v1\n");
        hasher.update(&canonical);
        hex::encode(hasher.finalize())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SyncItem {
    Skill(SkillBundle),
    Rule(RuleDoc),
    Mcp(McpServer),
}

impl SyncItem {
    pub fn key(&self) -> ItemKey {
        match self {
            SyncItem::Skill(s) => ItemKey::new(ItemKind::Skill, s.name.clone()),
            SyncItem::Rule(r) => ItemKey::new(ItemKind::Rule, r.name.clone()),
            SyncItem::Mcp(m) => ItemKey::new(ItemKind::Mcp, m.name.clone()),
        }
    }

    pub fn content_hash(&self) -> String {
        match self {
            SyncItem::Skill(s) => s.content_hash(),
            SyncItem::Rule(r) => r.content_hash(),
            SyncItem::Mcp(m) => m.content_hash(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictSide {
    pub source: String,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictRecord {
    pub item: String,
    pub profile: String,
    pub sides: Vec<ConflictSide>,
    pub detected_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OauthReminder {
    pub harness: Harness,
    pub server: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingSecret {
    pub server: String,
    pub secret_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncAction {
    pub item: String,
    pub profile: String,
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncReport {
    pub dry_run: bool,
    pub git_pulled: bool,
    pub git_pushed: bool,
    pub actions: Vec<SyncAction>,
    pub conflicts: Vec<ConflictRecord>,
    pub oauth_reminders: Vec<OauthReminder>,
    pub missing_secrets: Vec<MissingSecret>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessStatus {
    pub harness: Harness,
    pub display_name: String,
    pub detected: bool,
    pub enabled: bool,
    pub skill_count: usize,
    pub rule_count: usize,
    pub mcp_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub name: String,
    pub active: bool,
    pub is_default: bool,
    #[serde(default)]
    pub local_only: bool,
    pub skills: Vec<String>,
    pub rules: Vec<String>,
    pub mcps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusReport {
    pub machine_name: String,
    pub active_profiles: Vec<String>,
    pub default_profile: String,
    pub git_remote: Option<String>,
    pub last_sync_epoch: Option<u64>,
    pub last_sync_status: String,
    pub harnesses: Vec<HarnessStatus>,
    pub profiles: Vec<ProfileSummary>,
    pub conflicts: Vec<ConflictRecord>,
    pub oauth_reminders: Vec<OauthReminder>,
    pub missing_secrets: Vec<MissingSecret>,
    #[serde(default)]
    pub ignored_items: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportReport {
    pub dry_run: bool,
    pub profile: String,
    pub imported: Vec<String>,
    pub skipped_existing: Vec<String>,
    pub extracted_secrets: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GhAuthInfo {
    pub gh_installed: bool,
    /// True only when SameKit's isolated `~/.samekit/gh-auth` is signed in to github.com.
    pub authenticated: bool,
    /// Username signed in to SameKit's isolated `~/.samekit/gh-auth` on github.com.
    pub username: Option<String>,
    /// Optional informational username if global `gh` is signed in to github.com (never auto-used).
    #[serde(default)]
    pub global_github_username: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConnectReport {
    pub remote_url: String,
    pub created_repo: bool,
    pub pulled: bool,
    pub pushed: bool,
    pub auto_enabled_git_profiles: Vec<String>,
}

pub fn normalize_newlines(input: &str) -> String {
    input.replace("\r\n", "\n").replace('\r', "\n")
}

fn normalize_if_utf8(bytes: &[u8]) -> Vec<u8> {
    match std::str::from_utf8(bytes) {
        Ok(text) => normalize_newlines(text).into_bytes(),
        Err(_) => bytes.to_vec(),
    }
}

pub fn is_loopback_url(url: &str) -> bool {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();

    matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "0.0.0.0")
        || host.ends_with(".localhost")
}

/// Classify raw HTTP response headers (possibly spanning redirects) from an MCP endpoint probe.
/// Returns `Some(true)` if OAuth is required, `Some(false)` if publicly accessible (2xx),
/// or `None` if inconclusive (e.g. 405 Method Not Allowed or network error).
pub fn classify_oauth_probe_response(raw_headers: &str) -> Option<bool> {
    let mut last_status: Option<u16> = None;
    let mut has_www_auth = false;

    for line in raw_headers.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("HTTP/") {
            if let Some(code_str) = trimmed.split_whitespace().nth(1) {
                if let Ok(code) = code_str.parse::<u16>() {
                    last_status = Some(code);
                    has_www_auth = false;
                }
            }
        } else if trimmed
            .to_ascii_lowercase()
            .starts_with("www-authenticate:")
        {
            has_www_auth = true;
        }
    }

    if has_www_auth {
        return Some(true);
    }
    match last_status {
        Some(401) | Some(403) => Some(true),
        Some(code) if (200..300).contains(&code) => Some(false),
        _ => None,
    }
}

fn probe_remote_mcp_requires_oauth(url: &str) -> Option<bool> {
    // 1. Try standard Streamable HTTP MCP initialize request.
    let init_payload = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"samekit","version":"0.1.0"}}}"#;
    if let Some(headers) = run_curl_probe(&[
        "-sS",
        "-o",
        "/dev/null",
        "-D",
        "-",
        "-L",
        "--connect-timeout",
        "1",
        "--max-time",
        "2",
        "-X",
        "POST",
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json, text/event-stream",
        "-d",
        init_payload,
        url,
    ]) {
        if let Some(res) = classify_oauth_probe_response(&headers) {
            return Some(res);
        }
    }

    // 2. Fallback for SSE-only GET endpoints (e.g. when POST returns 405).
    if let Some(headers) = run_curl_probe(&[
        "-sS",
        "-o",
        "/dev/null",
        "-D",
        "-",
        "-L",
        "--connect-timeout",
        "1",
        "--max-time",
        "2",
        "-H",
        "Accept: text/event-stream",
        url,
    ]) {
        return classify_oauth_probe_response(&headers);
    }

    None
}

fn run_curl_probe(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("curl")
        .args(args)
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if stdout.contains("HTTP/") {
        Some(stdout)
    } else {
        None
    }
}

pub fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_loopback_urls_for_remote_oauth_candidates() {
        let local_cases = [
            "http://localhost:22360/sse",
            "http://127.0.0.1:8080/mcp",
            "http://[::1]:3000/sse",
            "http://app.localhost:5173/mcp",
        ];
        for url in local_cases {
            let s = McpServer {
                name: "local".to_string(),
                transport: McpTransport::Http {
                    url: url.to_string(),
                    headers: BTreeMap::new(),
                },
            };
            assert!(
                !s.is_remote_oauth_candidate(),
                "expected loopback for {url}"
            );
        }

        let remote = McpServer {
            name: "atlassian".to_string(),
            transport: McpTransport::Http {
                url: "https://mcp.atlassian.com/v1/sse".to_string(),
                headers: BTreeMap::new(),
            },
        };
        assert!(remote.is_remote_oauth_candidate());
    }

    #[test]
    fn classifies_oauth_probe_headers_accurately() {
        let public_ok = "HTTP/2 200 \r\ncontent-type: application/json\r\n\r\n";
        assert_eq!(classify_oauth_probe_response(public_ok), Some(false));

        let oauth_401 = "HTTP/2 401 \r\nwww-authenticate: Bearer resource_metadata=\"https://mcp.atlassian.com/.well-known/oauth-protected-resource\"\r\n\r\n";
        assert_eq!(classify_oauth_probe_response(oauth_401), Some(true));

        let redirect_then_ok =
            "HTTP/1.1 301 Moved Permanently\r\nLocation: https://docs.livekit.io/mcp\r\n\r\nHTTP/2 200 \r\n\r\n";
        assert_eq!(classify_oauth_probe_response(redirect_then_ok), Some(false));

        let method_not_allowed = "HTTP/1.1 405 Method Not Allowed\r\n\r\n";
        assert_eq!(classify_oauth_probe_response(method_not_allowed), None);
    }

    #[test]
    fn grok_build_aliases_map_to_legacy_cursor_id() {
        for alias in ["cursor", "grok", "grok-build", "GrokBuild", " Grok "] {
            assert_eq!(
                alias.parse::<Harness>().unwrap(),
                Harness::Cursor,
                "alias {alias}"
            );
        }
        // The stored id must stay `cursor` so existing machine.toml / state.json keep working.
        assert_eq!(Harness::Cursor.id(), "cursor");
        assert_eq!(
            serde_json::to_string(&Harness::Cursor).unwrap(),
            "\"cursor\""
        );
        assert_eq!(Harness::Cursor.display_name(), "Grok Build");
    }
}
