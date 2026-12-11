use crate::config::SameKitPaths;
use crate::model::{
    normalize_newlines, Harness, ItemKey, ItemKind, McpServer, McpTransport, RuleDoc, SkillBundle,
    SyncItem,
};
use crate::store::{
    backup_file_if_exists, has_skill_manifest, is_ignored_name, read_skill_dir, write_skill_dir,
};
use anyhow::{Context, Result};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use toml_edit::{Array, DocumentMut, Item as TomlItem, Table};

const BLOCK_START: &str = "<!-- samekit:start -->";
const BLOCK_END: &str = "<!-- samekit:end -->";

pub fn is_detected(harness: Harness, home: &Path) -> bool {
    match harness {
        Harness::Antigravity => {
            home.join(".gemini/config").is_dir() || home.join(".gemini/antigravity").is_dir()
        }
        Harness::Claude => home.join(".claude").is_dir() || home.join(".claude.json").is_file(),
        // Grok Build (formerly Cursor) still uses ~/.cursor/.
        Harness::Cursor => home.join(".cursor").is_dir(),
        Harness::Codex => home.join(".codex").is_dir(),
        Harness::Gemini => home.join(".gemini/settings.json").is_file(),
    }
}

pub fn active_harnesses(home: &Path, configured: &[Harness]) -> Vec<Harness> {
    if !configured.is_empty() {
        return configured.to_vec();
    }
    Harness::ALL
        .iter()
        .copied()
        .filter(|h| is_detected(*h, home))
        .collect()
}

pub fn skills_dir(harness: Harness, home: &Path) -> PathBuf {
    match harness {
        Harness::Antigravity => home.join(".gemini/config/skills"),
        Harness::Claude => home.join(".claude/skills"),
        Harness::Cursor => home.join(".cursor/skills"),
        Harness::Codex => home.join(".codex/skills"),
        Harness::Gemini => home.join(".gemini/skills"),
    }
}

pub fn mcp_config_path(harness: Harness, home: &Path) -> PathBuf {
    match harness {
        Harness::Antigravity => home.join(".gemini/config/mcp_config.json"),
        Harness::Claude => home.join(".claude.json"),
        Harness::Cursor => home.join(".cursor/mcp.json"),
        Harness::Codex => home.join(".codex/config.toml"),
        Harness::Gemini => home.join(".gemini/settings.json"),
    }
}

pub fn rules_location(harness: Harness, home: &Path) -> RulesLocation {
    match harness {
        Harness::Antigravity => RulesLocation::Directory {
            dir: home.join(".gemini/config/rules"),
            ext: "md",
            cursor_mdc: false,
        },
        Harness::Cursor => RulesLocation::Directory {
            dir: home.join(".cursor/rules"),
            ext: "mdc",
            cursor_mdc: true,
        },
        Harness::Claude => RulesLocation::ManagedFile(home.join(".claude/CLAUDE.md")),
        Harness::Codex => RulesLocation::ManagedFile(home.join(".codex/AGENTS.md")),
        Harness::Gemini => RulesLocation::ManagedFile(home.join(".gemini/GEMINI.md")),
    }
}

pub enum RulesLocation {
    Directory {
        dir: PathBuf,
        ext: &'static str,
        cursor_mdc: bool,
    },
    ManagedFile(PathBuf),
}

pub fn watch_paths(harness: Harness, home: &Path) -> Vec<PathBuf> {
    let mut paths = vec![skills_dir(harness, home), mcp_config_path(harness, home)];
    match rules_location(harness, home) {
        RulesLocation::Directory { dir, .. } => paths.push(dir),
        RulesLocation::ManagedFile(file) => paths.push(file),
    }
    paths
}

pub fn read_all_items(harness: Harness, home: &Path) -> Result<BTreeMap<ItemKey, SyncItem>> {
    let mut items = BTreeMap::new();
    for (name, bundle) in read_skills(harness, home)? {
        items.insert(ItemKey::new(ItemKind::Skill, name), SyncItem::Skill(bundle));
    }
    for (name, doc) in read_rules(harness, home)? {
        items.insert(ItemKey::new(ItemKind::Rule, name), SyncItem::Rule(doc));
    }
    for (name, server) in read_mcps(harness, home)? {
        items.insert(ItemKey::new(ItemKind::Mcp, name), SyncItem::Mcp(server));
    }
    Ok(items)
}

pub fn read_skills(harness: Harness, home: &Path) -> Result<BTreeMap<String, SkillBundle>> {
    let mut out = BTreeMap::new();
    let dir = skills_dir(harness, home);
    if !dir.is_dir() {
        return Ok(out);
    }
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if is_ignored_name(&name) {
                continue;
            }
            let bundle = read_skill_dir(&name, &path)?;
            if has_skill_manifest(&bundle) {
                out.insert(name, bundle);
            }
        }
    }
    Ok(out)
}

pub fn write_skill(harness: Harness, home: &Path, bundle: &SkillBundle) -> Result<()> {
    let target = skills_dir(harness, home).join(&bundle.name);
    write_skill_dir(&target, bundle)
}

pub fn remove_skill(harness: Harness, home: &Path, name: &str) -> Result<bool> {
    let target = skills_dir(harness, home).join(name);
    if target.exists() {
        fs::remove_dir_all(&target)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn read_rules(harness: Harness, home: &Path) -> Result<BTreeMap<String, RuleDoc>> {
    let mut out = BTreeMap::new();
    match rules_location(harness, home) {
        RulesLocation::Directory {
            dir,
            ext,
            cursor_mdc,
        } => {
            if !dir.is_dir() {
                return Ok(out);
            }
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some(ext) {
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if is_ignored_name(stem) {
                        continue;
                    }
                    let raw = fs::read_to_string(&path)
                        .with_context(|| format!("Failed to read {}", path.display()))?;
                    let body = if cursor_mdc {
                        strip_frontmatter(&raw)
                    } else {
                        normalize_newlines(&raw)
                    };
                    out.insert(
                        stem.to_string(),
                        RuleDoc {
                            name: stem.to_string(),
                            body: body.trim().to_string(),
                        },
                    );
                }
            }
        }
        RulesLocation::ManagedFile(file) => {
            if !file.is_file() {
                return Ok(out);
            }
            let raw = fs::read_to_string(&file)
                .with_context(|| format!("Failed to read {}", file.display()))?;
            for (name, body) in parse_managed_rule_blocks(&raw) {
                out.insert(name.clone(), RuleDoc { name, body });
            }
        }
    }
    Ok(out)
}

pub fn write_rule(
    paths: &SameKitPaths,
    run_id: &str,
    harness: Harness,
    doc: &RuleDoc,
) -> Result<()> {
    match rules_location(harness, &paths.home) {
        RulesLocation::Directory {
            dir,
            ext,
            cursor_mdc,
        } => {
            fs::create_dir_all(&dir)?;
            let target = dir.join(format!("{}.{ext}", doc.name));
            backup_file_if_exists(paths, run_id, &target)?;
            let content = if cursor_mdc {
                format!(
                    "---\ndescription: SameKit rule ({})\nalwaysApply: true\n---\n\n{}\n",
                    doc.name,
                    doc.normalized_body()
                )
            } else {
                format!("{}\n", doc.normalized_body())
            };
            fs::write(&target, content)
                .with_context(|| format!("Failed to write {}", target.display()))?;
        }
        RulesLocation::ManagedFile(file) => {
            backup_file_if_exists(paths, run_id, &file)?;
            let existing = if file.is_file() {
                fs::read_to_string(&file)?
            } else {
                String::new()
            };
            let mut rules = parse_managed_rule_blocks(&existing);
            rules.insert(doc.name.clone(), doc.normalized_body());
            let updated = render_managed_file(&existing, &rules);
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&file, updated)
                .with_context(|| format!("Failed to write {}", file.display()))?;
        }
    }
    Ok(())
}

pub fn remove_rule(
    paths: &SameKitPaths,
    run_id: &str,
    harness: Harness,
    name: &str,
) -> Result<bool> {
    match rules_location(harness, &paths.home) {
        RulesLocation::Directory { dir, ext, .. } => {
            let target = dir.join(format!("{name}.{ext}"));
            if target.is_file() {
                backup_file_if_exists(paths, run_id, &target)?;
                fs::remove_file(&target)?;
                return Ok(true);
            }
            Ok(false)
        }
        RulesLocation::ManagedFile(file) => {
            if !file.is_file() {
                return Ok(false);
            }
            let existing = fs::read_to_string(&file)?;
            let mut rules = parse_managed_rule_blocks(&existing);
            if rules.remove(name).is_none() {
                return Ok(false);
            }
            backup_file_if_exists(paths, run_id, &file)?;
            let updated = render_managed_file(&existing, &rules);
            fs::write(&file, updated)?;
            Ok(true)
        }
    }
}

pub fn read_mcps(harness: Harness, home: &Path) -> Result<BTreeMap<String, McpServer>> {
    let path = mcp_config_path(harness, home);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    match harness {
        Harness::Codex => read_codex_mcps(&path),
        _ => read_json_mcps(&path),
    }
}

pub fn write_mcp(
    paths: &SameKitPaths,
    run_id: &str,
    harness: Harness,
    server: &McpServer,
) -> Result<()> {
    let path = mcp_config_path(harness, &paths.home);
    backup_file_if_exists(paths, run_id, &path)?;
    match harness {
        Harness::Codex => write_codex_mcp(&path, server),
        _ => write_json_mcp(&path, harness, server),
    }
}

pub fn remove_mcp(
    paths: &SameKitPaths,
    run_id: &str,
    harness: Harness,
    name: &str,
) -> Result<bool> {
    let path = mcp_config_path(harness, &paths.home);
    if !path.is_file() {
        return Ok(false);
    }
    backup_file_if_exists(paths, run_id, &path)?;
    match harness {
        Harness::Codex => remove_codex_mcp(&path, name),
        _ => remove_json_mcp(&path, name),
    }
}

fn read_json_mcps(path: &Path) -> Result<BTreeMap<String, McpServer>> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let root: Value = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse JSON in {}", path.display()))?;
    let mut out = BTreeMap::new();
    let Some(servers) = root.get("mcpServers").and_then(Value::as_object) else {
        return Ok(out);
    };
    for (name, val) in servers {
        let Some(obj) = val.as_object() else {
            continue;
        };
        if let Some(url) = obj
            .get("serverUrl")
            .or_else(|| obj.get("httpUrl"))
            .or_else(|| obj.get("url"))
            .and_then(Value::as_str)
        {
            let mut headers = BTreeMap::new();
            if let Some(hdrs) = obj.get("headers").and_then(Value::as_object) {
                for (k, v) in hdrs {
                    if let Some(s) = v.as_str() {
                        headers.insert(k.clone(), s.to_string());
                    }
                }
            }
            out.insert(
                name.clone(),
                McpServer {
                    name: name.clone(),
                    transport: McpTransport::Http {
                        url: url.to_string(),
                        headers,
                    },
                },
            );
        } else if let Some(command) = obj.get("command").and_then(Value::as_str) {
            let args = obj
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut env = BTreeMap::new();
            if let Some(env_obj) = obj.get("env").and_then(Value::as_object) {
                for (k, v) in env_obj {
                    if let Some(s) = v.as_str() {
                        env.insert(k.clone(), s.to_string());
                    }
                }
            }
            out.insert(
                name.clone(),
                McpServer {
                    name: name.clone(),
                    transport: McpTransport::Stdio {
                        command: command.to_string(),
                        args,
                        env,
                    },
                },
            );
        }
    }
    Ok(out)
}

fn write_json_mcp(path: &Path, harness: Harness, server: &McpServer) -> Result<()> {
    let mut root: Value = if path.is_file() {
        let raw = fs::read_to_string(path)?;
        if raw.trim().is_empty() {
            Value::Object(Map::new())
        } else {
            serde_json::from_str(&raw)
                .with_context(|| format!("Failed to parse JSON in {}", path.display()))?
        }
    } else {
        Value::Object(Map::new())
    };

    let obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("Expected JSON object root in {}", path.display()))?;
    let servers = obj
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let servers_map = servers
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("Expected `mcpServers` object in {}", path.display()))?;

    let mut entry = Map::new();
    match &server.transport {
        McpTransport::Stdio { command, args, env } => {
            entry.insert("command".to_string(), Value::String(command.clone()));
            entry.insert(
                "args".to_string(),
                Value::Array(args.iter().cloned().map(Value::String).collect()),
            );
            if !env.is_empty() {
                let mut env_map = Map::new();
                for (k, v) in env {
                    env_map.insert(k.clone(), Value::String(v.clone()));
                }
                entry.insert("env".to_string(), Value::Object(env_map));
            }
        }
        McpTransport::Http { url, headers } => {
            match harness {
                Harness::Antigravity => {
                    entry.insert("serverUrl".to_string(), Value::String(url.clone()));
                }
                Harness::Claude => {
                    entry.insert("type".to_string(), Value::String("http".to_string()));
                    entry.insert("url".to_string(), Value::String(url.clone()));
                }
                Harness::Gemini => {
                    entry.insert("httpUrl".to_string(), Value::String(url.clone()));
                }
                Harness::Cursor | Harness::Codex => {
                    entry.insert("url".to_string(), Value::String(url.clone()));
                }
            }
            if !headers.is_empty() {
                let mut hdr_map = Map::new();
                for (k, v) in headers {
                    hdr_map.insert(k.clone(), Value::String(v.clone()));
                }
                entry.insert("headers".to_string(), Value::Object(hdr_map));
            }
        }
    }

    servers_map.insert(server.name.clone(), Value::Object(entry));

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let pretty = serde_json::to_string_pretty(&root)?;
    fs::write(path, format!("{pretty}\n"))
        .with_context(|| format!("Failed to write {}", path.display()))
}

fn remove_json_mcp(path: &Path, name: &str) -> Result<bool> {
    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(false);
    }
    let mut root: Value = serde_json::from_str(&raw)?;
    let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let removed = servers.remove(name).is_some();
    if removed {
        let pretty = serde_json::to_string_pretty(&root)?;
        fs::write(path, format!("{pretty}\n"))?;
    }
    Ok(removed)
}

fn read_codex_mcps(path: &Path) -> Result<BTreeMap<String, McpServer>> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let doc: DocumentMut = raw
        .parse()
        .with_context(|| format!("Failed to parse TOML in {}", path.display()))?;
    let mut out = BTreeMap::new();
    let Some(servers) = doc.get("mcp_servers").and_then(TomlItem::as_table) else {
        return Ok(out);
    };

    for (name, item) in servers.iter() {
        let Some(tbl) = item.as_table() else {
            continue;
        };
        if let Some(url) = tbl.get("url").and_then(TomlItem::as_str) {
            let mut headers = BTreeMap::new();
            if let Some(hdrs) = tbl
                .get("http_headers")
                .or_else(|| tbl.get("headers"))
                .and_then(TomlItem::as_table)
            {
                for (k, v) in hdrs.iter() {
                    if let Some(s) = v.as_str() {
                        headers.insert(k.to_string(), s.to_string());
                    }
                }
            }
            out.insert(
                name.to_string(),
                McpServer {
                    name: name.to_string(),
                    transport: McpTransport::Http {
                        url: url.to_string(),
                        headers,
                    },
                },
            );
        } else if let Some(command) = tbl.get("command").and_then(TomlItem::as_str) {
            let args = tbl
                .get("args")
                .and_then(TomlItem::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut env = BTreeMap::new();
            if let Some(env_tbl) = tbl.get("env").and_then(TomlItem::as_table) {
                for (k, v) in env_tbl.iter() {
                    if let Some(s) = v.as_str() {
                        env.insert(k.to_string(), s.to_string());
                    }
                }
            }
            out.insert(
                name.to_string(),
                McpServer {
                    name: name.to_string(),
                    transport: McpTransport::Stdio {
                        command: command.to_string(),
                        args,
                        env,
                    },
                },
            );
        }
    }
    Ok(out)
}

fn write_codex_mcp(path: &Path, server: &McpServer) -> Result<()> {
    let mut doc: DocumentMut = if path.is_file() {
        let raw = fs::read_to_string(path)?;
        if raw.trim().is_empty() {
            DocumentMut::new()
        } else {
            raw.parse()
                .with_context(|| format!("Failed to parse TOML in {}", path.display()))?
        }
    } else {
        DocumentMut::new()
    };

    if doc.get("mcp_servers").is_none() {
        let mut t = Table::new();
        t.set_implicit(true);
        doc["mcp_servers"] = TomlItem::Table(t);
    }

    let servers = doc["mcp_servers"]
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("Expected [mcp_servers] table in {}", path.display()))?;

    let mut entry = Table::new();
    match &server.transport {
        McpTransport::Stdio { command, args, env } => {
            entry["command"] = toml_edit::value(command.clone());
            let mut arr = Array::new();
            for a in args {
                arr.push(a.clone());
            }
            entry["args"] = toml_edit::value(arr);
            if !env.is_empty() {
                let mut env_tbl = Table::new();
                for (k, v) in env {
                    env_tbl[k] = toml_edit::value(v.clone());
                }
                entry["env"] = TomlItem::Table(env_tbl);
            }
        }
        McpTransport::Http { url, headers } => {
            entry["url"] = toml_edit::value(url.clone());
            if !headers.is_empty() {
                let mut hdr_tbl = Table::new();
                for (k, v) in headers {
                    hdr_tbl[k] = toml_edit::value(v.clone());
                }
                entry["http_headers"] = TomlItem::Table(hdr_tbl);
            }
        }
    }

    servers.insert(&server.name, TomlItem::Table(entry));

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, doc.to_string()).with_context(|| format!("Failed to write {}", path.display()))
}

fn remove_codex_mcp(path: &Path, name: &str) -> Result<bool> {
    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(false);
    }
    let mut doc: DocumentMut = raw.parse()?;
    let Some(servers) = doc.get_mut("mcp_servers").and_then(TomlItem::as_table_mut) else {
        return Ok(false);
    };
    let removed = servers.remove(name).is_some();
    if removed {
        fs::write(path, doc.to_string())?;
    }
    Ok(removed)
}

pub fn strip_frontmatter(raw: &str) -> String {
    let norm = normalize_newlines(raw);
    let trimmed = norm.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---\n") {
        if let Some(idx) = rest.find("\n---") {
            let after = &rest[idx + 4..];
            return after.trim_start_matches('\n').to_string();
        }
    }
    norm
}

pub fn parse_managed_rule_blocks(raw: &str) -> BTreeMap<String, String> {
    let norm = normalize_newlines(raw);
    let mut out = BTreeMap::new();
    let Some(block_start) = norm.find(BLOCK_START) else {
        return out;
    };
    let after_start = &norm[block_start + BLOCK_START.len()..];
    let Some(block_end) = after_start.find(BLOCK_END) else {
        return out;
    };
    let block = &after_start[..block_end];

    let prefix = "<!-- samekit:rule:";
    let start_suffix = ":start -->";
    let mut cursor = block;
    while let Some(pos) = cursor.find(prefix) {
        let after_prefix = &cursor[pos + prefix.len()..];
        let Some(end_tag_pos) = after_prefix.find(start_suffix) else {
            break;
        };
        let rule_name = after_prefix[..end_tag_pos].trim().to_string();
        let body_start = &after_prefix[end_tag_pos + start_suffix.len()..];
        let end_marker = format!("<!-- samekit:rule:{rule_name}:end -->");
        let Some(body_end_pos) = body_start.find(&end_marker) else {
            break;
        };
        let body = body_start[..body_end_pos].trim().to_string();
        if !rule_name.is_empty() {
            out.insert(rule_name, body);
        }
        cursor = &body_start[body_end_pos + end_marker.len()..];
    }

    out
}

pub fn render_managed_file(existing: &str, rules: &BTreeMap<String, String>) -> String {
    let norm = normalize_newlines(existing);
    let (before, after) = if let Some(start) = norm.find(BLOCK_START) {
        let after_start = &norm[start + BLOCK_START.len()..];
        if let Some(end_rel) = after_start.find(BLOCK_END) {
            let end = start + BLOCK_START.len() + end_rel + BLOCK_END.len();
            (
                norm[..start].trim_end().to_string(),
                norm[end..].trim_start().to_string(),
            )
        } else {
            (norm.trim_end().to_string(), String::new())
        }
    } else {
        (norm.trim_end().to_string(), String::new())
    };

    if rules.is_empty() {
        let mut combined = String::new();
        if !before.is_empty() {
            combined.push_str(&before);
            combined.push('\n');
        }
        if !after.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&after);
            combined.push('\n');
        }
        return combined;
    }

    let mut managed = String::new();
    managed.push_str(BLOCK_START);
    managed.push('\n');
    for (name, body) in rules {
        managed.push_str(&format!("<!-- samekit:rule:{name}:start -->\n"));
        managed.push_str(body.trim());
        managed.push('\n');
        managed.push_str(&format!("<!-- samekit:rule:{name}:end -->\n"));
    }
    managed.push_str(BLOCK_END);

    let mut out = String::new();
    if !before.is_empty() {
        out.push_str(&before);
        out.push_str("\n\n");
    }
    out.push_str(&managed);
    if !after.is_empty() {
        out.push_str("\n\n");
        out.push_str(&after);
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_rule_blocks_preserve_user_notes_and_round_trip() {
        let initial = "# Personal Notes\nKeep me untouched.\n";
        let mut rules = BTreeMap::new();
        rules.insert(
            "ask-before-acting".to_string(),
            "Always confirm before editing.".to_string(),
        );
        let rendered = render_managed_file(initial, &rules);
        assert!(rendered.contains("Keep me untouched."));
        let parsed = parse_managed_rule_blocks(&rendered);
        assert_eq!(
            parsed["ask-before-acting"],
            "Always confirm before editing."
        );

        let removed = render_managed_file(&rendered, &BTreeMap::new());
        assert_eq!(removed.trim(), "# Personal Notes\nKeep me untouched.");
    }

    #[test]
    fn cursor_frontmatter_strips_cleanly() {
        let mdc =
            "---\ndescription: SameKit rule (style)\nalwaysApply: true\n---\n\nNo em dashes.\n";
        assert_eq!(strip_frontmatter(mdc).trim(), "No em dashes.");
    }
}
