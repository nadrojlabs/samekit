use crate::model::{ConflictRecord, Harness, OauthReminder};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemBaseline {
    pub profile: String,
    pub store_hash: Option<String>,
    #[serde(default)]
    pub harness_hashes: BTreeMap<Harness, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncState {
    pub version: u32,
    #[serde(default)]
    pub items: BTreeMap<String, ItemBaseline>,
    #[serde(default)]
    pub conflicts: Vec<ConflictRecord>,
    #[serde(default)]
    pub oauth_reminders: Vec<OauthReminder>,
    #[serde(default)]
    pub last_sync_epoch: Option<u64>,
    #[serde(default = "default_status")]
    pub last_sync_status: String,
}

fn default_status() -> String {
    "never synced".to_string()
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            version: 1,
            items: BTreeMap::new(),
            conflicts: Vec::new(),
            oauth_reminders: Vec::new(),
            last_sync_epoch: None,
            last_sync_status: default_status(),
        }
    }
}

impl SyncState {
    pub fn record_oauth_reminder(&mut self, harness: Harness, server: &str, url: &str) {
        let exists = self
            .oauth_reminders
            .iter()
            .any(|r| r.harness == harness && r.server == server);
        if !exists {
            self.oauth_reminders.push(OauthReminder {
                harness,
                server: server.to_string(),
                url: url.to_string(),
            });
        }
    }

    pub fn ack_oauth(&mut self, harness: Harness, server: &str) -> bool {
        let before = self.oauth_reminders.len();
        self.oauth_reminders
            .retain(|r| !(r.harness == harness && r.server == server));
        self.oauth_reminders.len() < before
    }
}

pub fn load_state(path: &Path) -> Result<SyncState> {
    if !path.is_file() {
        return Ok(SyncState::default());
    }
    let raw =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("Failed to parse {}", path.display()))
}

pub fn save_state(path: &Path, state: &SyncState) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(state)?;
    fs::write(path, format!("{body}\n"))
        .with_context(|| format!("Failed to write {}", path.display()))
}
