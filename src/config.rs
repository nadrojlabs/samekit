use crate::model::Harness;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineConfig {
    pub machine_name: String,
    pub active_profiles: Vec<String>,
    pub default_profile: String,
    #[serde(default)]
    pub enabled_harnesses: Vec<Harness>,
    #[serde(default)]
    pub git_remote: Option<String>,
    #[serde(default = "default_true")]
    pub auto_push: bool,
    #[serde(default)]
    pub ignored_items: Vec<String>,
    #[serde(default = "default_local_only_profiles")]
    pub local_only_profiles: Vec<String>,
    /// Harnesses whose sessions `samekit handoff` reads. Separate from `enabled_harnesses`,
    /// which is about sync. Empty means every harness with sessions on this machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_harnesses: Vec<Harness>,
    /// Warn when a session's context passes this percent of its window (default 85).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_context_warn_percent: Option<u8>,
    /// Warn when a harness's rate limit passes this percent (default 80).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_rate_limit_warn_percent: Option<u8>,
}

fn default_true() -> bool {
    true
}

fn default_local_only_profiles() -> Vec<String> {
    vec!["work".to_string(), "personal".to_string()]
}

impl MachineConfig {
    pub fn is_local_only(&self, profile: &str) -> bool {
        if profile == "shared" {
            return false;
        }
        self.local_only_profiles.iter().any(|p| p == profile)
    }
}

impl Default for MachineConfig {
    fn default() -> Self {
        Self {
            machine_name: default_machine_name(),
            active_profiles: vec!["shared".to_string(), "personal".to_string()],
            default_profile: "shared".to_string(),
            enabled_harnesses: Vec::new(),
            git_remote: None,
            auto_push: true,
            ignored_items: Vec::new(),
            local_only_profiles: default_local_only_profiles(),
            handoff_harnesses: Vec::new(),
            handoff_context_warn_percent: None,
            handoff_rate_limit_warn_percent: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreConfig {
    pub version: u32,
    pub profiles: Vec<String>,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            version: 1,
            profiles: vec![
                "shared".to_string(),
                "work".to_string(),
                "personal".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub struct SameKitPaths {
    pub home: PathBuf,
    pub root: PathBuf,
    pub machine_config: PathBuf,
    pub state_file: PathBuf,
    pub backups_dir: PathBuf,
    pub store_dir: PathBuf,
    pub local_profiles_dir: PathBuf,
    pub local_secrets_file: PathBuf,
    pub gh_auth_dir: PathBuf,
}

impl SameKitPaths {
    pub fn from_home(home: PathBuf) -> Self {
        let root = home.join(".samekit");
        Self {
            machine_config: root.join("machine.toml"),
            state_file: root.join("state.json"),
            backups_dir: root.join("backups"),
            store_dir: root.join("store"),
            local_profiles_dir: root.join("local-profiles"),
            local_secrets_file: root.join("secrets.local.json"),
            gh_auth_dir: root.join("gh-auth"),
            home,
            root,
        }
    }

    pub fn resolve(home_override: Option<PathBuf>) -> Result<Self> {
        let home = match home_override {
            Some(h) => h,
            None => resolve_home_dir().context("Could not determine home directory")?,
        };
        Ok(Self::from_home(home))
    }

    pub fn store_config_path(&self) -> PathBuf {
        self.store_dir.join("samekit.toml")
    }

    /// Git-synced profile directory inside `~/.samekit/store/profiles/<profile>`.
    pub fn profile_dir(&self, profile: &str) -> PathBuf {
        self.store_dir.join("profiles").join(profile)
    }

    /// Machine-local profile directory inside `~/.samekit/local-profiles/<profile>` (never pushed to Git).
    pub fn local_profile_dir(&self, profile: &str) -> PathBuf {
        self.local_profiles_dir.join(profile)
    }

    /// Resolve the profile directory according to whether `profile` is local-only on this machine.
    pub fn resolved_profile_dir(&self, profile: &str, local_only: bool) -> PathBuf {
        if local_only && profile != "shared" {
            self.local_profile_dir(profile)
        } else {
            self.profile_dir(profile)
        }
    }
}

pub fn load_machine_config(path: &Path) -> Result<MachineConfig> {
    if !path.is_file() {
        anyhow::bail!(
            "SameKit is not initialized yet ({}). Run `samekit init` first.",
            path.display()
        );
    }
    let raw =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("Failed to parse {}", path.display()))
}

pub fn save_machine_config(path: &Path, config: &MachineConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(config)?;
    fs::write(path, body).with_context(|| format!("Failed to write {}", path.display()))
}

pub fn load_store_config(path: &Path) -> Result<StoreConfig> {
    if !path.is_file() {
        return Ok(StoreConfig::default());
    }
    let raw =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("Failed to parse {}", path.display()))
}

pub fn save_store_config(path: &Path, config: &StoreConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(config)?;
    fs::write(path, body).with_context(|| format!("Failed to write {}", path.display()))
}

pub fn resolve_home_dir() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return Some(PathBuf::from(home));
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.trim().is_empty() {
            return Some(PathBuf::from(profile));
        }
    }
    None
}

fn default_machine_name() -> String {
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if let Ok(out) = std::process::Command::new("hostname").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    "local-machine".to_string()
}
