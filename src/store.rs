use crate::config::{MachineConfig, SameKitPaths};
use crate::model::{
    ItemKey, ItemKind, McpServer, McpTransport, ProfileSummary, RuleDoc, SkillBundle, SyncItem,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize, Deserialize)]
struct McpProfileFile {
    #[serde(default)]
    servers: BTreeMap<String, McpTransport>,
}

/// Ensure profile directory skeleton exists in either the local-only folder or Git store.
pub fn ensure_profile_dirs(paths: &SameKitPaths, profile: &str, local_only: bool) -> Result<()> {
    let dir = paths.resolved_profile_dir(profile, local_only);
    fs::create_dir_all(dir.join("skills"))?;
    fs::create_dir_all(dir.join("rules"))?;
    Ok(())
}

/// Load all items belonging to a single profile from a concrete directory.
pub fn load_profile_items_from_dir(dir: &Path) -> Result<BTreeMap<ItemKey, SyncItem>> {
    let mut out = BTreeMap::new();
    if !dir.is_dir() {
        return Ok(out);
    }

    // Skills
    let skills_dir = dir.join("skills");
    if skills_dir.is_dir() {
        for entry in fs::read_dir(&skills_dir)? {
            let entry = entry?;
            let p = entry.path();
            if p.is_dir() {
                let name = entry.file_name().to_string_lossy().to_string();
                if is_ignored_name(&name) {
                    continue;
                }
                let bundle = read_skill_dir(&name, &p)?;
                if has_skill_manifest(&bundle) {
                    out.insert(ItemKey::new(ItemKind::Skill, name), SyncItem::Skill(bundle));
                }
            }
        }
    }

    // Rules
    let rules_dir = dir.join("rules");
    if rules_dir.is_dir() {
        for entry in fs::read_dir(&rules_dir)? {
            let entry = entry?;
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md") {
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if is_ignored_name(stem) {
                    continue;
                }
                let body = fs::read_to_string(&p)
                    .with_context(|| format!("Failed to read rule {}", p.display()))?;
                let doc = RuleDoc {
                    name: stem.to_string(),
                    body,
                };
                out.insert(ItemKey::new(ItemKind::Rule, stem), SyncItem::Rule(doc));
            }
        }
    }

    // MCP servers
    let mcp_path = dir.join("mcp.toml");
    if mcp_path.is_file() {
        let raw = fs::read_to_string(&mcp_path)
            .with_context(|| format!("Failed to read {}", mcp_path.display()))?;
        let parsed: McpProfileFile = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse {}", mcp_path.display()))?;
        for (name, transport) in parsed.servers {
            out.insert(
                ItemKey::new(ItemKind::Mcp, name.clone()),
                SyncItem::Mcp(McpServer { name, transport }),
            );
        }
    }

    Ok(out)
}

/// Load all items belonging to a single profile according to `machine`'s local-only rules.
pub fn load_profile_items(
    paths: &SameKitPaths,
    machine: &MachineConfig,
    profile: &str,
) -> Result<BTreeMap<ItemKey, SyncItem>> {
    let dir = paths.resolved_profile_dir(profile, machine.is_local_only(profile));
    load_profile_items_from_dir(&dir)
}

/// Merge all active profiles in precedence order (later profiles override earlier profiles).
/// Returns `(owning_profile, SyncItem)` for each active item key.
pub fn load_merged_active_items(
    paths: &SameKitPaths,
    machine: &MachineConfig,
) -> Result<BTreeMap<ItemKey, (String, SyncItem)>> {
    let mut merged = BTreeMap::new();
    for profile in &machine.active_profiles {
        let items = load_profile_items(paths, machine, profile)?;
        for (key, item) in items {
            merged.insert(key, (profile.clone(), item));
        }
    }
    Ok(merged)
}

pub fn summarize_profiles(
    paths: &SameKitPaths,
    all_profiles: &[String],
    machine: &MachineConfig,
) -> Result<Vec<ProfileSummary>> {
    let mut summaries = Vec::new();
    for profile in all_profiles {
        let items = load_profile_items(paths, machine, profile)?;
        let mut skills = Vec::new();
        let mut rules = Vec::new();
        let mut mcps = Vec::new();
        for key in items.keys() {
            match key.kind {
                ItemKind::Skill => skills.push(key.name.clone()),
                ItemKind::Rule => rules.push(key.name.clone()),
                ItemKind::Mcp => mcps.push(key.name.clone()),
            }
        }
        summaries.push(ProfileSummary {
            name: profile.clone(),
            active: machine.active_profiles.iter().any(|p| p == profile),
            is_default: profile == &machine.default_profile,
            local_only: machine.is_local_only(profile),
            skills,
            rules,
            mcps,
        });
    }
    Ok(summaries)
}

pub fn write_item_to_dir(dir: &Path, item: &SyncItem) -> Result<()> {
    fs::create_dir_all(dir.join("skills"))?;
    fs::create_dir_all(dir.join("rules"))?;
    match item {
        SyncItem::Skill(bundle) => {
            let skill_dir = dir.join("skills").join(&bundle.name);
            write_skill_dir(&skill_dir, bundle)?;
        }
        SyncItem::Rule(doc) => {
            let rule_path = dir.join("rules").join(format!("{}.md", doc.name));
            let content = format!("{}\n", doc.normalized_body());
            fs::write(&rule_path, content)
                .with_context(|| format!("Failed to write {}", rule_path.display()))?;
        }
        SyncItem::Mcp(server) => {
            let mcp_path = dir.join("mcp.toml");
            let mut file = if mcp_path.is_file() {
                let raw = fs::read_to_string(&mcp_path)?;
                toml::from_str::<McpProfileFile>(&raw)?
            } else {
                McpProfileFile::default()
            };
            file.servers
                .insert(server.name.clone(), server.transport.clone());
            let body = toml::to_string_pretty(&file)?;
            fs::write(&mcp_path, body)?;
        }
    }
    Ok(())
}

pub fn write_item_to_profile(
    paths: &SameKitPaths,
    machine: &MachineConfig,
    profile: &str,
    item: &SyncItem,
) -> Result<()> {
    let dir = paths.resolved_profile_dir(profile, machine.is_local_only(profile));
    write_item_to_dir(&dir, item)
}

pub fn remove_item_from_dir(dir: &Path, key: &ItemKey) -> Result<bool> {
    match key.kind {
        ItemKind::Skill => {
            let skill_dir = dir.join("skills").join(&key.name);
            if skill_dir.exists() {
                fs::remove_dir_all(&skill_dir)?;
                return Ok(true);
            }
            Ok(false)
        }
        ItemKind::Rule => {
            let rule_path = dir.join("rules").join(format!("{}.md", key.name));
            if rule_path.is_file() {
                fs::remove_file(&rule_path)?;
                return Ok(true);
            }
            Ok(false)
        }
        ItemKind::Mcp => {
            let mcp_path = dir.join("mcp.toml");
            if !mcp_path.is_file() {
                return Ok(false);
            }
            let raw = fs::read_to_string(&mcp_path)?;
            let mut file: McpProfileFile = toml::from_str(&raw)?;
            let removed = file.servers.remove(&key.name).is_some();
            if removed {
                let body = toml::to_string_pretty(&file)?;
                fs::write(&mcp_path, body)?;
            }
            Ok(removed)
        }
    }
}

pub fn remove_item_from_profile(
    paths: &SameKitPaths,
    machine: &MachineConfig,
    profile: &str,
    key: &ItemKey,
) -> Result<bool> {
    let dir = paths.resolved_profile_dir(profile, machine.is_local_only(profile));
    remove_item_from_dir(&dir, key)
}

pub fn read_skill_dir(name: &str, dir: &Path) -> Result<SkillBundle> {
    let mut files = BTreeMap::new();
    collect_skill_files(dir, dir, &mut files)?;
    Ok(SkillBundle {
        name: name.to_string(),
        files,
    })
}

fn collect_skill_files(
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().to_string();
        if is_ignored_name(&fname) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_skill_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&path)?;
            out.insert(rel, bytes);
        }
    }
    Ok(())
}

pub fn write_skill_dir(target_dir: &Path, bundle: &SkillBundle) -> Result<()> {
    if target_dir.exists() {
        fs::remove_dir_all(target_dir)?;
    }
    fs::create_dir_all(target_dir)?;
    for (rel, bytes) in &bundle.files {
        let dest = safe_join(target_dir, rel)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, bytes)
            .with_context(|| format!("Failed to write skill file {}", dest.display()))?;
    }
    Ok(())
}

fn safe_join(base: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        anyhow::bail!("Unsafe relative path in skill bundle: {rel}");
    }
    Ok(base.join(rel_path))
}

pub fn backup_file_if_exists(paths: &SameKitPaths, run_id: &str, target: &Path) -> Result<()> {
    if !target.is_file() {
        return Ok(());
    }
    let rel = target
        .strip_prefix(&paths.home)
        .unwrap_or(target)
        .to_string_lossy()
        .trim_start_matches('/')
        .to_string();
    let dest = paths.backups_dir.join(run_id).join(rel);
    if dest.exists() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(target, &dest)?;
    Ok(())
}

pub fn has_skill_manifest(bundle: &SkillBundle) -> bool {
    bundle
        .files
        .keys()
        .any(|rel| rel.eq_ignore_ascii_case("SKILL.md"))
}

pub fn is_ignored_name(name: &str) -> bool {
    name.starts_with('.') || name == "__pycache__" || name == "node_modules"
}
