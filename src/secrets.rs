use crate::config::SameKitPaths;
use crate::model::{McpServer, McpTransport, MissingSecret};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;

#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "dev.samekit.secrets";

pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>>;
    fn set(&self, name: &str, value: &str) -> Result<()>;
    fn delete(&self, name: &str) -> Result<bool>;
    fn list_names(&self) -> Result<Vec<String>>;
}

pub fn default_secret_store(paths: &SameKitPaths) -> Box<dyn SecretStore> {
    if std::env::var("SAMEKIT_SECRET_BACKEND")
        .map(|v| v.eq_ignore_ascii_case("file"))
        .unwrap_or(false)
    {
        return Box::new(FileSecretStore::new(paths.local_secrets_file.clone()));
    }

    #[cfg(target_os = "macos")]
    {
        let index_path = paths.root.join("secrets.index.json");
        Box::new(MacOsKeychainStore::new(index_path))
    }

    #[cfg(not(target_os = "macos"))]
    {
        Box::new(FileSecretStore::new(paths.local_secrets_file.clone()))
    }
}

/// File-backed local secret store (chmod 0600 on Unix). Used on Linux/Windows and in tests.
pub struct FileSecretStore {
    path: PathBuf,
}

impl FileSecretStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn load_map(&self) -> Result<BTreeMap<String, String>> {
        if !self.path.is_file() {
            return Ok(BTreeMap::new());
        }
        let raw = fs::read_to_string(&self.path)
            .with_context(|| format!("Failed to read {}", self.path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("Failed to parse {}", self.path.display()))
    }

    fn save_map(&self, map: &BTreeMap<String, String>) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(map)?;
        fs::write(&self.path, format!("{body}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

impl SecretStore for FileSecretStore {
    fn get(&self, name: &str) -> Result<Option<String>> {
        Ok(self.load_map()?.get(name).cloned())
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        let mut map = self.load_map()?;
        map.insert(name.to_string(), value.to_string());
        self.save_map(&map)
    }

    fn delete(&self, name: &str) -> Result<bool> {
        let mut map = self.load_map()?;
        let removed = map.remove(name).is_some();
        if removed {
            self.save_map(&map)?;
        }
        Ok(removed)
    }

    fn list_names(&self) -> Result<Vec<String>> {
        Ok(self.load_map()?.keys().cloned().collect())
    }
}

/// macOS Keychain secret store backed by `/usr/bin/security`, with a non-secret local name index.
#[cfg(target_os = "macos")]
pub struct MacOsKeychainStore {
    index_path: PathBuf,
}

#[cfg(target_os = "macos")]
impl MacOsKeychainStore {
    pub fn new(index_path: PathBuf) -> Self {
        Self { index_path }
    }

    fn load_index(&self) -> Vec<String> {
        if !self.index_path.is_file() {
            return Vec::new();
        }
        fs::read_to_string(&self.index_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default()
    }

    fn save_index(&self, mut names: Vec<String>) -> Result<()> {
        names.sort();
        names.dedup();
        if let Some(parent) = self.index_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&self.index_path, serde_json::to_string_pretty(&names)?)?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl SecretStore for MacOsKeychainStore {
    fn get(&self, name: &str) -> Result<Option<String>> {
        let out = Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                name,
                "-w",
            ])
            .output()
            .context("Failed to invoke macOS security CLI")?;
        if !out.status.success() {
            return Ok(None);
        }
        let val = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(&['\r', '\n'][..])
            .to_string();
        Ok(Some(val))
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        let out = Command::new("/usr/bin/security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                name,
                "-w",
                value,
            ])
            .output()
            .context("Failed to invoke macOS security CLI")?;
        if !out.status.success() {
            anyhow::bail!(
                "Failed to save secret '{}' in macOS Keychain: {}",
                name,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let mut names = self.load_index();
        names.push(name.to_string());
        self.save_index(names)
    }

    fn delete(&self, name: &str) -> Result<bool> {
        let out = Command::new("/usr/bin/security")
            .args([
                "delete-generic-password",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                name,
            ])
            .output()
            .context("Failed to invoke macOS security CLI")?;
        let mut names = self.load_index();
        names.retain(|n| n != name);
        let _ = self.save_index(names);
        Ok(out.status.success())
    }

    fn list_names(&self) -> Result<Vec<String>> {
        Ok(self.load_index())
    }
}

/// Normalize home-directory prefixes (`/Users/alice/...`) to `~/...` for cross-machine portability.
pub fn normalize_home_path(value: &str, home: &Path) -> String {
    let home_str = home.to_string_lossy();
    let trimmed = home_str.trim_end_matches('/');
    if trimmed.is_empty() {
        return value.to_string();
    }
    if value == trimmed {
        return "~".to_string();
    }
    let prefix = format!("{trimmed}/");
    if let Some(rest) = value.strip_prefix(&prefix) {
        return format!("~/{rest}");
    }
    value.to_string()
}

/// Expand `~/...` back into the local machine's home directory path.
pub fn expand_home_path(value: &str, home: &Path) -> String {
    let home_str = home.to_string_lossy();
    let trimmed = home_str.trim_end_matches('/');
    if value == "~" {
        return trimmed.to_string();
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return format!("{trimmed}/{rest}");
    }
    value.to_string()
}

pub fn is_placeholder(value: &str) -> bool {
    value.contains("${secret:") || value.contains("${env:")
}

pub fn looks_like_secret_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    let needles = [
        "TOKEN",
        "SECRET",
        "API_KEY",
        "APIKEY",
        "ACCESS_KEY",
        "PRIVATE_KEY",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTHORIZATION",
        "X-API-KEY",
        "BEARER",
        "COOKIE",
    ];
    if needles.iter().any(|n| upper.contains(n)) {
        return true;
    }
    upper.ends_with("_KEY") || upper.ends_with("-KEY")
}

fn looks_like_non_secret_value(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() || v.len() < 4 {
        return true;
    }
    if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false") {
        return true;
    }
    if v.starts_with('/') || v.starts_with("~/") || v.starts_with("./") {
        return true;
    }
    if v.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    false
}

fn sanitize_secret_name(server: &str, key: &str) -> String {
    let raw = format!("{server}_{key}");
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Sanitize a harness-sourced MCP server for storage:
/// - Normalize home-directory paths to `~/`
/// - Extract secret-looking env/header values into the local SecretStore as `${secret:NAME}`
pub fn sanitize_mcp_for_store(
    server: &McpServer,
    home: &Path,
    secrets: &dyn SecretStore,
    persist_secrets: bool,
) -> Result<(McpServer, Vec<String>)> {
    let mut extracted = Vec::new();
    let transport = match &server.transport {
        McpTransport::Stdio { command, args, env } => {
            let norm_cmd = normalize_home_path(command, home);
            let norm_args = args.iter().map(|a| normalize_home_path(a, home)).collect();
            let mut norm_env = BTreeMap::new();
            for (k, v) in env {
                if !is_placeholder(v) && looks_like_secret_key(k) && !looks_like_non_secret_value(v)
                {
                    let sec_name = sanitize_secret_name(&server.name, k);
                    if persist_secrets {
                        secrets.set(&sec_name, v)?;
                    }
                    extracted.push(sec_name.clone());
                    norm_env.insert(k.clone(), format!("${{secret:{sec_name}}}"));
                } else {
                    norm_env.insert(k.clone(), normalize_home_path(v, home));
                }
            }
            McpTransport::Stdio {
                command: norm_cmd,
                args: norm_args,
                env: norm_env,
            }
        }
        McpTransport::Http { url, headers } => {
            let mut norm_headers = BTreeMap::new();
            for (k, v) in headers {
                if !is_placeholder(v) && looks_like_secret_key(k) && !looks_like_non_secret_value(v)
                {
                    let sec_name = sanitize_secret_name(&server.name, k);
                    let (prefix, secret_val) = split_auth_prefix(v);
                    if persist_secrets {
                        secrets.set(&sec_name, secret_val)?;
                    }
                    extracted.push(sec_name.clone());
                    norm_headers.insert(k.clone(), format!("{prefix}${{secret:{sec_name}}}"));
                } else {
                    norm_headers.insert(k.clone(), v.clone());
                }
            }
            McpTransport::Http {
                url: url.clone(),
                headers: norm_headers,
            }
        }
    };

    Ok((
        McpServer {
            name: server.name.clone(),
            transport,
        },
        extracted,
    ))
}

/// Resolve a stored MCP server for writing to a local harness:
/// - Expand `~/` paths to this machine's home directory
/// - Resolve `${secret:NAME}` from local SecretStore (or process env fallback)
///
/// Returns missing secrets if any placeholder could not be resolved locally.
pub fn resolve_mcp_for_harness(
    server: &McpServer,
    home: &Path,
    secrets: &dyn SecretStore,
) -> Result<(McpServer, Vec<MissingSecret>)> {
    let mut missing = Vec::new();
    let transport = match &server.transport {
        McpTransport::Stdio { command, args, env } => {
            let cmd = expand_home_path(command, home);
            let exp_args = args.iter().map(|a| expand_home_path(a, home)).collect();
            let mut exp_env = BTreeMap::new();
            for (k, v) in env {
                let resolved = resolve_placeholders(v, &server.name, secrets, &mut missing)?;
                exp_env.insert(k.clone(), expand_home_path(&resolved, home));
            }
            McpTransport::Stdio {
                command: cmd,
                args: exp_args,
                env: exp_env,
            }
        }
        McpTransport::Http { url, headers } => {
            let mut exp_headers = BTreeMap::new();
            for (k, v) in headers {
                let resolved = resolve_placeholders(v, &server.name, secrets, &mut missing)?;
                exp_headers.insert(k.clone(), resolved);
            }
            McpTransport::Http {
                url: url.clone(),
                headers: exp_headers,
            }
        }
    };

    Ok((
        McpServer {
            name: server.name.clone(),
            transport,
        },
        missing,
    ))
}

fn split_auth_prefix(value: &str) -> (&str, &str) {
    for scheme in ["Bearer ", "bearer ", "Basic ", "basic ", "Token ", "token "] {
        if let Some(rest) = value.strip_prefix(scheme) {
            return (scheme, rest);
        }
    }
    ("", value)
}

fn resolve_placeholders(
    input: &str,
    server_name: &str,
    secrets: &dyn SecretStore,
    missing: &mut Vec<MissingSecret>,
) -> Result<String> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${secret:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "${secret:".len()..];
        if let Some(end) = after.find('}') {
            let sec_name = &after[..end];
            if let Some(val) = secrets.get(sec_name)? {
                out.push_str(&val);
            } else if let Ok(env_val) = std::env::var(sec_name) {
                out.push_str(&env_val);
            } else {
                missing.push(MissingSecret {
                    server: server_name.to_string(),
                    secret_name: sec_name.to_string(),
                });
                out.push_str(&format!("${{secret:{sec_name}}}"));
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn extracts_and_resolves_mcp_secrets_and_home_paths() {
        let tmp = TempDir::new().unwrap();
        let store = FileSecretStore::new(tmp.path().join("secrets.json"));
        let home_a = Path::new("/Users/work-alice");
        let home_b = Path::new("/Users/home-alice");

        let mut env = BTreeMap::new();
        env.insert("GITHUB_TOKEN".to_string(), "ghp_supersecret123".to_string());
        env.insert(
            "DATA_DIR".to_string(),
            "/Users/work-alice/.local/share/mcp".to_string(),
        );
        let raw = McpServer {
            name: "github".to_string(),
            transport: McpTransport::Stdio {
                command: "/Users/work-alice/.local/bin/gh-mcp".to_string(),
                args: vec!["--root".to_string(), "/Users/work-alice/code".to_string()],
                env,
            },
        };

        let (sanitized, extracted) = sanitize_mcp_for_store(&raw, home_a, &store, true).unwrap();
        assert_eq!(extracted, vec!["GITHUB_GITHUB_TOKEN"]);
        match &sanitized.transport {
            McpTransport::Stdio { command, args, env } => {
                assert_eq!(command, "~/.local/bin/gh-mcp");
                assert_eq!(args[1], "~/code");
                assert_eq!(env["GITHUB_TOKEN"], "${secret:GITHUB_GITHUB_TOKEN}");
                assert_eq!(env["DATA_DIR"], "~/.local/share/mcp");
            }
            _ => panic!("expected stdio"),
        }

        let (resolved, missing) = resolve_mcp_for_harness(&sanitized, home_b, &store).unwrap();
        assert!(missing.is_empty());
        match &resolved.transport {
            McpTransport::Stdio { command, args, env } => {
                assert_eq!(command, "/Users/home-alice/.local/bin/gh-mcp");
                assert_eq!(args[1], "/Users/home-alice/code");
                assert_eq!(env["GITHUB_TOKEN"], "ghp_supersecret123");
                assert_eq!(env["DATA_DIR"], "/Users/home-alice/.local/share/mcp");
            }
            _ => panic!("expected stdio"),
        }
    }

    #[test]
    fn preserves_bearer_prefix_on_http_headers() {
        let tmp = TempDir::new().unwrap();
        let store = FileSecretStore::new(tmp.path().join("secrets.json"));
        let mut headers = BTreeMap::new();
        headers.insert(
            "Authorization".to_string(),
            "Bearer sk-live-987654321".to_string(),
        );
        let raw = McpServer {
            name: "linear".to_string(),
            transport: McpTransport::Http {
                url: "https://mcp.linear.app/sse".to_string(),
                headers,
            },
        };

        let (sanitized, extracted) =
            sanitize_mcp_for_store(&raw, Path::new("/Users/a"), &store, true).unwrap();
        assert_eq!(extracted, vec!["LINEAR_AUTHORIZATION"]);
        match &sanitized.transport {
            McpTransport::Http { headers, .. } => {
                assert_eq!(
                    headers["Authorization"],
                    "Bearer ${secret:LINEAR_AUTHORIZATION}"
                );
            }
            _ => panic!("expected http"),
        }

        let (resolved, missing) =
            resolve_mcp_for_harness(&sanitized, Path::new("/Users/a"), &store).unwrap();
        assert!(missing.is_empty());
        match &resolved.transport {
            McpTransport::Http { headers, .. } => {
                assert_eq!(headers["Authorization"], "Bearer sk-live-987654321");
            }
            _ => panic!("expected http"),
        }
    }
}
