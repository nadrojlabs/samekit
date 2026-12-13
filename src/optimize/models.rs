//! Which models each tool lets you pick, and where each sits on its vendor's ladder from light
//! to heavy. Sources, most trusted first:
//!
//! 1. the tool's own list for your account: `agy models` (Antigravity) and Codex's model cache
//!    (`~/.codex/models_cache*.json`);
//! 2. models seen in your session logs;
//! 3. the tool's settings (Claude Code `settings.json`, Codex `config.toml`);
//! 4. T3 Code's model manifest, a catalog of current models that isn't per account;
//! 5. the built-in plan tables, as a last resort.
//!
//! `~/.samekit/optimize.toml` can add or remove models per tool. Local only: the one network
//! call is `agy models`, which Antigravity's own CLI makes, cached for a day.

use crate::handoff::adapters;
use crate::handoff::digest::split_effort;
use crate::model::Harness;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How far back to look for models in the logs.
const LOG_DAYS: u64 = 30;
/// How long `agy models` output is reused.
const AGY_CACHE_SECS: u64 = 24 * 3600;
const AGY_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Vendor {
    Anthropic,
    OpenAI,
    Google,
    #[serde(rename = "xai")]
    XAi,
}

impl Vendor {
    pub fn name(self) -> &'static str {
        match self {
            Vendor::Anthropic => "Anthropic",
            Vendor::OpenAI => "OpenAI",
            Vendor::Google => "Google",
            Vendor::XAi => "xAI",
        }
    }

    /// Rungs on this vendor's ladder.
    pub fn rungs(self) -> u8 {
        match self {
            Vendor::XAi => 2,
            _ => 4,
        }
    }
}

/// A model's place on its vendor's ladder: rung 1 is the lightest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rung {
    pub vendor: Vendor,
    pub rung: u8,
    /// The family, for display: `Haiku`, `Luna`, `Neon`.
    pub family: &'static str,
}

/// The built-in ladder, by family keyword in the model id. Versions don't change the rung:
/// `gpt-5.6-luna` and `gpt-6-luna` are both Luna. Lightest first per vendor (see the spec's
/// Appendix). Gemini Flash and Flash-Lite share the lightest rung.
const LADDER: &[(&str, &str, Vendor, u8, &str)] = &[
    // (id must start with, family keyword, vendor, rung, family)
    ("claude-", "haiku", Vendor::Anthropic, 1, "Haiku"),
    ("claude-", "sonnet", Vendor::Anthropic, 2, "Sonnet"),
    ("claude-", "opus", Vendor::Anthropic, 3, "Opus"),
    ("claude-", "fable", Vendor::Anthropic, 4, "Fable"),
    ("gpt-", "luna", Vendor::OpenAI, 1, "Luna"),
    ("gpt-", "terra", Vendor::OpenAI, 2, "Terra"),
    ("gpt-", "sol", Vendor::OpenAI, 3, "Sol"),
    ("gpt-", "astra", Vendor::OpenAI, 4, "Astra"),
    ("gemini-", "flash", Vendor::Google, 1, "Flash"),
    ("gemini-", "hydrogen", Vendor::Google, 2, "Hydrogen"),
    ("gemini-", "neon", Vendor::Google, 3, "Neon"),
    ("gemini-", "carbon", Vendor::Google, 4, "Carbon"),
    ("composer-", "composer", Vendor::XAi, 1, "Composer"),
    ("grok-4.5", "grok", Vendor::XAi, 1, "Grok 4.5"),
    ("grok-4.6", "grok", Vendor::XAi, 1, "Grok 4.6"),
    ("grok-4.7", "grok", Vendor::XAi, 2, "Grok 4.7"),
];

/// Claude Code's model aliases.
const CLAUDE_ALIASES: &[(&str, &str)] = &[
    ("haiku", "claude-haiku-5-5"),
    ("sonnet", "claude-sonnet-5-5"),
    ("opus", "claude-opus-5-5"),
    ("fable", "claude-fable-5-2"),
];

/// Where a model's place on the ladder, if it has one. Orchestrators and unknown models have none.
pub fn rung(id: &str) -> Option<Rung> {
    let id = id.to_lowercase();
    if id.contains("orchestrator") {
        return None;
    }
    LADDER
        .iter()
        .find(|(prefix, word, ..)| id.starts_with(prefix) && id.contains(word))
        .map(|(_, _, vendor, rung, family)| Rung {
            vendor: *vendor,
            rung: *rung,
            family,
        })
}

/// A model id without its effort suffix, context tag or alias: `opus[1m]` becomes
/// `claude-opus-5-5`, `gemini-4-neon-high` becomes `gemini-4-neon`.
pub fn base_id(id: &str) -> (String, Option<String>) {
    let id = id.trim().to_lowercase();
    let id = id.split('[').next().unwrap_or(&id).to_string();
    if let Some((_, full)) = CLAUDE_ALIASES.iter().find(|(alias, _)| *alias == id) {
        return (full.to_string(), None);
    }
    split_effort(&id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The tool's own list for your account.
    Account,
    Logs,
    Settings,
    /// Added in `optimize.toml`.
    YourConfig,
    /// T3 Code's catalog: current models, not necessarily on your plan.
    Catalog,
    /// The built-in plan tables.
    PlanTable,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Account => "your account",
            Source::Logs => "your logs",
            Source::Settings => "settings",
            Source::YourConfig => "optimize.toml",
            Source::Catalog => "T3 catalog",
            Source::PlanTable => "plan table",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AvailableModel {
    /// Without the effort suffix.
    pub id: String,
    pub name: Option<String>,
    pub rung: Option<Rung>,
    /// Effort levels the tool offers for it, lightest first, when known.
    pub efforts: Vec<String>,
    pub sources: Vec<Source>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolModels {
    pub harness: Harness,
    pub harness_name: &'static str,
    /// Lightest first per vendor.
    pub models: Vec<AvailableModel>,
    /// The tool's default model for new chats, from its settings.
    pub default_model: Option<String>,
    /// Problems reading a source, for example `agy` not found. Never fatal.
    pub notes: Vec<String>,
}

/// A model as a tool lists it: id, display name, effort levels.
pub type Listed = (String, Option<String>, Vec<String>);

/// What `optimize.toml` can say about models.
#[derive(Debug, Default, Deserialize)]
pub struct OptimizeConfig {
    #[serde(default)]
    pub models: BTreeMap<String, ModelOverride>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ModelOverride {
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join(".samekit").join("optimize.toml")
}

/// Raw facts per source, gathered from disk (and `agy models`). Kept apart from [`assemble`]
/// so the merging can be tested without a machine.
#[derive(Debug, Default)]
pub struct Gathered {
    /// Per harness: (model id as listed, display name, efforts).
    pub account: BTreeMap<Harness, Vec<Listed>>,
    pub logs: BTreeMap<Harness, Vec<String>>,
    pub settings: BTreeMap<Harness, String>,
    pub catalog: BTreeMap<Harness, Vec<(String, Option<String>)>>,
    pub notes: BTreeMap<Harness, Vec<String>>,
    pub config: OptimizeConfig,
}

/// The built-in plan tables: models the tool's plans include, used when the tool has no list of
/// its own for your account. Grok Build's are the Plus plan's.
fn plan_table(h: Harness) -> &'static [&'static str] {
    match h {
        Harness::Claude => &[
            "claude-haiku-5-5",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "claude-fable-5-2",
        ],
        Harness::Codex => &["gpt-6-luna"],
        Harness::Antigravity => &["gemini-4-hydrogen"],
        Harness::Cursor => &["grok-4.7", "grok-4.6", "grok-4.5", "composer-2.5"],
        Harness::Gemini => &[],
    }
}

/// The tools optimize covers.
pub const TOOLS: [Harness; 4] = [
    Harness::Claude,
    Harness::Codex,
    Harness::Antigravity,
    Harness::Cursor,
];

/// Merges the sources into one list per tool.
pub fn assemble(g: &Gathered) -> Vec<ToolModels> {
    TOOLS
        .iter()
        .map(|&h| {
            let mut by_id: BTreeMap<String, AvailableModel> = BTreeMap::new();
            let add = |by_id: &mut BTreeMap<String, AvailableModel>,
                       raw: &str,
                       name: Option<String>,
                       efforts: Vec<String>,
                       src: Source| {
                let (id, effort) = base_id(raw);
                if id.is_empty() {
                    return;
                }
                let m = by_id.entry(id.clone()).or_insert_with(|| AvailableModel {
                    rung: rung(&id),
                    id,
                    name: None,
                    efforts: Vec::new(),
                    sources: Vec::new(),
                });
                if m.name.is_none() {
                    m.name = name.map(|n| strip_effort_name(&n));
                }
                for e in efforts.into_iter().chain(effort) {
                    if !m.efforts.contains(&e) {
                        m.efforts.push(e);
                    }
                }
                if !m.sources.contains(&src) {
                    m.sources.push(src);
                }
            };
            for (id, name, efforts) in g.account.get(&h).into_iter().flatten() {
                add(
                    &mut by_id,
                    id,
                    name.clone(),
                    efforts.clone(),
                    Source::Account,
                );
            }
            let has_account = g.account.get(&h).is_some_and(|l| !l.is_empty());
            for id in g.logs.get(&h).into_iter().flatten() {
                add(&mut by_id, id, None, Vec::new(), Source::Logs);
            }
            if let Some(id) = g.settings.get(&h) {
                add(&mut by_id, id, None, Vec::new(), Source::Settings);
            }
            let over = g.config.models.get(h.id()).or_else(|| match h {
                Harness::Cursor => g.config.models.get("grok"),
                _ => None,
            });
            for id in over.into_iter().flat_map(|o| &o.add) {
                add(&mut by_id, id, None, Vec::new(), Source::YourConfig);
            }
            // Without the tool's own list (Claude Code and Grok Build never have one), the
            // catalog and the plan table fill in.
            if !has_account {
                for (id, name) in g.catalog.get(&h).into_iter().flatten() {
                    add(&mut by_id, id, name.clone(), Vec::new(), Source::Catalog);
                }
                for id in plan_table(h) {
                    add(&mut by_id, id, None, Vec::new(), Source::PlanTable);
                }
            }
            for id in over.into_iter().flat_map(|o| &o.remove) {
                by_id.remove(&base_id(id).0);
            }
            let mut models: Vec<AvailableModel> = by_id.into_values().collect();
            for m in &mut models {
                m.efforts.sort_by_key(|e| effort_order(e));
            }
            models.sort_by(|a, b| {
                let key = |m: &AvailableModel| {
                    (
                        m.rung.is_none(),
                        m.rung.map(|r| r.vendor),
                        m.rung.map(|r| r.rung),
                    )
                };
                key(a).cmp(&key(b)).then(a.id.cmp(&b.id))
            });
            ToolModels {
                harness: h,
                harness_name: h.display_name(),
                models,
                default_model: g.settings.get(&h).cloned(),
                notes: g.notes.get(&h).cloned().unwrap_or_default(),
            }
        })
        .collect()
}

fn effort_order(e: &str) -> u8 {
    match e {
        "minimal" => 0,
        "low" => 1,
        "medium" => 2,
        "high" => 3,
        "xhigh" => 4,
        "max" => 5,
        "ultra" => 6,
        _ => 7,
    }
}

/// `Gemini 4 Neon (High)` becomes `Gemini 4 Neon`.
fn strip_effort_name(name: &str) -> String {
    match name.rsplit_once(" (") {
        Some((base, tail))
            if tail.ends_with(')')
                && effort_order(&tail.trim_end_matches(')').to_lowercase()) < 7 =>
        {
            base.to_string()
        }
        _ => name.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Reading the sources

/// Reads every source on this machine. `refresh` runs `agy models` even when its cache is fresh.
pub fn gather(home: &Path, refresh: bool) -> Gathered {
    gather_with(home, refresh, true)
}

/// Like [`gather`]; `agy` false skips Antigravity's own list (and its network call) when only
/// another tool's models are needed.
pub fn gather_with(home: &Path, refresh: bool, agy: bool) -> Gathered {
    let mut g = Gathered::default();
    if agy {
        match agy_models(home, refresh) {
            Ok(list) => {
                g.account.insert(Harness::Antigravity, list);
            }
            Err(note) => g.notes.entry(Harness::Antigravity).or_default().push(note),
        }
    }
    let codex = codex_cache(home);
    if !codex.is_empty() {
        g.account.insert(Harness::Codex, codex);
    }
    g.logs = models_in_logs(home);
    if let Some(m) = claude_setting(home) {
        g.settings.insert(Harness::Claude, m);
    }
    if let Some(m) = codex_setting(home) {
        g.settings.insert(Harness::Codex, m);
    }
    g.catalog = t3_catalog(home);
    if let Ok(raw) = fs::read_to_string(config_path(home)) {
        match toml::from_str(&raw) {
            Ok(c) => g.config = c,
            Err(e) => {
                for h in TOOLS {
                    g.notes
                        .entry(h)
                        .or_default()
                        .push(format!("couldn't read optimize.toml: {e}"));
                }
            }
        }
    }
    g
}

/// Parses `agy models`: one `id<TAB>Name` per line, after a "Fetching…" line.
pub fn parse_agy(out: &str) -> Vec<Listed> {
    out.lines()
        .filter_map(|l| {
            let (id, name) = l.split_once('\t')?;
            let id = id.trim();
            (!id.is_empty() && !id.contains(' ')).then(|| {
                let (_, effort) = split_effort(id);
                (
                    id.to_string(),
                    Some(name.trim().to_string()),
                    effort.into_iter().collect(),
                )
            })
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
struct AgyCache {
    fetched_at: u64,
    output: String,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn agy_models(home: &Path, refresh: bool) -> Result<Vec<Listed>, String> {
    let cache = home.join(".samekit").join("agy-models-cache.json");
    if !refresh {
        if let Some(c) = fs::read_to_string(&cache)
            .ok()
            .and_then(|s| serde_json::from_str::<AgyCache>(&s).ok())
            .filter(|c| now_secs().saturating_sub(c.fetched_at) < AGY_CACHE_SECS)
        {
            return Ok(parse_agy(&c.output));
        }
    }
    let Some(agy) = find_agy(home) else {
        return Err("`agy` not found, so Antigravity's own list wasn't read".into());
    };
    let output = run_with_timeout(&agy, &["models"], AGY_TIMEOUT)?;
    let list = parse_agy(&output);
    if list.is_empty() {
        return Err("`agy models` listed no models (signed out?)".into());
    }
    if let Some(dir) = cache.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(
        &cache,
        serde_json::to_string(&AgyCache {
            fetched_at: now_secs(),
            output,
        })
        .unwrap_or_default(),
    );
    Ok(list)
}

/// `agy` on PATH, or where its installer puts it (apps started from the Dock lack the shell PATH).
fn find_agy(home: &Path) -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join("agy"));
    on_path
        .chain([home.join(".local/bin/agy")])
        .find(|p| p.is_file())
}

fn run_with_timeout(cmd: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("couldn't run `agy models`: {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("`agy models` took more than {}s", limit.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("`agy models` failed: {e}")),
        }
    }
    let mut out = String::new();
    if let Some(mut s) = child.stdout.take() {
        use std::io::Read;
        let _ = s.read_to_string(&mut out);
    }
    Ok(out)
}

/// Codex's model cache for your account: models shown in its picker, with their effort levels.
pub fn codex_cache(home: &Path) -> Vec<Listed> {
    let Ok(dir) = fs::read_dir(home.join(".codex")) else {
        return Vec::new();
    };
    let mut out: Vec<Listed> = Vec::new();
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("models_cache") && name.ends_with(".json")) {
            continue;
        }
        let Some(v) = fs::read_to_string(entry.path())
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        else {
            continue;
        };
        for m in v
            .get("models")
            .and_then(|m| m.as_array())
            .into_iter()
            .flatten()
        {
            let visible = m.get("visibility").and_then(|v| v.as_str()) == Some("list");
            let Some(slug) = m.get("slug").and_then(|s| s.as_str()).filter(|_| visible) else {
                continue;
            };
            if out.iter().any(|(id, ..)| id == slug) {
                continue;
            }
            let efforts = m
                .get("supported_reasoning_levels")
                .and_then(|l| l.as_array())
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    e.get("effort")
                        .and_then(|x| x.as_str())
                        .or_else(|| e.as_str())
                        .map(str::to_string)
                })
                .collect();
            let display = m
                .get("display_name")
                .and_then(|d| d.as_str())
                .map(str::to_string);
            out.push((slug.to_string(), display, efforts));
        }
    }
    out
}

/// Models seen in the last [`LOG_DAYS`] days of logs, per tool.
fn models_in_logs(home: &Path) -> BTreeMap<Harness, Vec<String>> {
    let since = SystemTime::now()
        .checked_sub(Duration::from_secs(LOG_DAYS * 86_400))
        .unwrap_or(UNIX_EPOCH);
    let mut out: BTreeMap<Harness, Vec<String>> = BTreeMap::new();
    for adapter in adapters::registry(&[]) {
        for s in adapter.discover(home, since).unwrap_or_default() {
            let Ok(d) = adapter.digest(&s) else { continue };
            let list = out.entry(d.harness).or_default();
            for m in d
                .turns
                .iter()
                .filter_map(|t| t.model.as_deref())
                .chain(d.model.as_deref())
            {
                if !list.iter().any(|x| x == m) {
                    list.push(m.to_string());
                }
            }
        }
    }
    out
}

fn claude_setting(home: &Path) -> Option<String> {
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).ok()?).ok()?;
    v.get("model")?.as_str().map(str::to_string)
}

fn codex_setting(home: &Path) -> Option<String> {
    let v: toml::Value =
        toml::from_str(&fs::read_to_string(home.join(".codex/config.toml")).ok()?).ok()?;
    v.get("model")?.as_str().map(str::to_string)
}

/// T3 Code's model manifest: current models per provider. A catalog, not your account's list.
fn t3_catalog(home: &Path) -> BTreeMap<Harness, Vec<(String, Option<String>)>> {
    let mut out = BTreeMap::new();
    let Some(v) = fs::read_to_string(home.join(".t3/userdata/model-manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    else {
        return out;
    };
    let manifest = &v["manifest"];
    for (provider, harness) in [
        ("claudeAgent", Harness::Claude),
        ("codex", Harness::Codex),
        ("antigravity", Harness::Antigravity),
    ] {
        let names: BTreeMap<String, String> = manifest["providers"][provider]["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                Some((
                    m.get("slug")?.as_str()?.to_string(),
                    m.get("name")?.as_str()?.to_string(),
                ))
            })
            .collect();
        let list: Vec<(String, Option<String>)> = manifest["currentModels"][provider]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str())
            .map(|s| (s.to_string(), names.get(s).cloned()))
            .collect();
        if !list.is_empty() {
            out.insert(harness, list);
        }
    }
    out
}

/// `samekit optimize --models` as text.
pub fn render(tools: &[ToolModels]) -> String {
    let mut out = String::new();
    for t in tools {
        out.push_str(t.harness_name);
        out.push('\n');
        if t.models.is_empty() {
            out.push_str("  (no models found)\n");
        }
        let width = t.models.iter().map(|m| m.id.len()).max().unwrap_or(0);
        for m in &t.models {
            let place = match m.rung {
                Some(r) => format!("{} {}/{}", r.vendor.name(), r.rung, r.vendor.rungs()),
                None => "not on the ladder".to_string(),
            };
            let efforts = if m.efforts.is_empty() {
                String::new()
            } else {
                format!("  effort: {}", m.efforts.join(", "))
            };
            let sources: Vec<&str> = m.sources.iter().map(|s| s.label()).collect();
            out.push_str(&format!(
                "  {:<width$}  {:<18}{efforts}  [{}]\n",
                m.id,
                place,
                sources.join(", ")
            ));
        }
        if let Some(d) = &t.default_model {
            out.push_str(&format!("  Default for new chats: {d}\n"));
        }
        for n in &t.notes {
            out.push_str(&format!("  Note: {n}\n"));
        }
        out.push('\n');
    }
    out.push_str(
        "Ladder: 1 is the lightest model of its vendor. Sources: \"your account\" is the tool's \
         own list for you; \"T3 catalog\" and \"plan table\" are only guesses.\n",
    );
    out.push_str(&format!(
        "Fix a wrong guess in {}:\n  [models.codex]\n  add = [\"gpt-6.2-sol\"]\n  remove = [\"gpt-5.6-luna\"]\n",
        "~/.samekit/optimize.toml"
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_models_on_the_ladder() {
        let r = |id| rung(id).map(|r| (r.vendor, r.rung));
        assert_eq!(r("claude-haiku-5-5"), Some((Vendor::Anthropic, 1)));
        assert_eq!(r("claude-fable-5-2"), Some((Vendor::Anthropic, 4)));
        assert_eq!(r("gpt-6-luna"), Some((Vendor::OpenAI, 1)));
        assert_eq!(r("gpt-5.6-luna"), Some((Vendor::OpenAI, 1)));
        assert_eq!(r("gpt-6.3-astra"), Some((Vendor::OpenAI, 4)));
        assert_eq!(r("gemini-3.8-flash"), Some((Vendor::Google, 1)));
        assert_eq!(r("gemini-4-neon"), Some((Vendor::Google, 3)));
        assert_eq!(r("grok-4.7-fast"), Some((Vendor::XAi, 2)));
        assert_eq!(r("composer-2.5"), Some((Vendor::XAi, 1)));
        assert_eq!(r("gemini-pro-orchestrator-neon"), None);
        assert_eq!(r("gemini-4-argon"), None);
        assert_eq!(r("codex-auto-review"), None);
    }

    #[test]
    fn normalizes_ids() {
        assert_eq!(base_id("opus[1m]"), ("claude-opus-5-5".into(), None));
        assert_eq!(
            base_id("gemini-4-neon-high"),
            ("gemini-4-neon".into(), Some("high".into()))
        );
        assert_eq!(base_id("GPT-6-Luna"), ("gpt-6-luna".into(), None));
        assert_eq!(strip_effort_name("Gemini 4 Neon (High)"), "Gemini 4 Neon");
        assert_eq!(
            strip_effort_name("Orchestrator (Neon)"),
            "Orchestrator (Neon)"
        );
    }

    #[test]
    fn parses_agy_models() {
        let out = "Fetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-low\tGemini 4 Neon (Low)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\n";
        let list = parse_agy(out);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].2, vec!["high".to_string()]);
        assert!(list[2].2.is_empty());
    }
}
