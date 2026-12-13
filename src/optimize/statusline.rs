//! The status line segment (`samekit statusline`) and its opt-in setup
//! (`samekit optimize statusline on|off|status`).
//!
//! Claude Code and the Antigravity CLI run a status line command on every turn and pipe the
//! session's state to it as JSON. samekit's command reads that state, runs the user's own
//! status line command (if they had one) with the same input, and adds a short suggestion
//! after its output. It prints only model names and task types, never message text.

use crate::config::SameKitPaths;
use crate::handoff::digest::SessionDigest;
use crate::model::Harness;
use crate::optimize::suggest::{Lever, Suggestion};
use crate::store::backup_file_if_exists;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What the tool's status line input says about the session, read leniently: field names
/// differ between tools and versions, and anything missing falls back to the log.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LiveInput {
    pub session_id: Option<String>,
    pub transcript: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Tokens the next response will read: the current context.
    pub context: Option<u64>,
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for key in path {
        cur = cur.get(key)?;
    }
    cur.as_str().filter(|s| !s.trim().is_empty())
}

fn u64_at(v: &Value, path: &[&str]) -> Option<u64> {
    let mut cur = v;
    for key in path {
        cur = cur.get(key)?;
    }
    cur.as_u64()
}

/// Reads the JSON a status line command receives on stdin.
pub fn parse_input(v: &Value) -> LiveInput {
    let model = str_at(v, &["model", "id"])
        .or_else(|| str_at(v, &["model", "name"]))
        .or_else(|| str_at(v, &["model"]))
        .or_else(|| str_at(v, &["model_name"]))
        .map(str::to_string);
    let effort = str_at(v, &["effort", "level"])
        .or_else(|| str_at(v, &["effort"]))
        .or_else(|| str_at(v, &["model", "effort"]))
        .map(str::to_string);
    let usage = ["context_window", "current_usage"];
    let context = match v.pointer("/context_window/current_usage") {
        Some(u) if u.is_object() => {
            let part = |k: &str| u64_at(v, &[usage[0], usage[1], k]).unwrap_or(0);
            let sum = part("input_tokens")
                + part("cache_creation_input_tokens")
                + part("cache_read_input_tokens");
            (sum > 0).then_some(sum)
        }
        Some(u) => u.as_u64(),
        None => u64_at(v, &["context_window", "used_tokens"])
            .or_else(|| u64_at(v, &["context_window", "used"])),
    };
    LiveInput {
        session_id: str_at(v, &["session_id"])
            .or_else(|| str_at(v, &["conversation_id"]))
            .map(str::to_string),
        transcript: str_at(v, &["transcript_path"]).map(PathBuf::from),
        model,
        effort,
        context,
    }
}

/// Puts the live model, effort and context on the digest, so the suggestion reflects a
/// `/model` or `/effort` change made since the last response was logged.
pub fn apply(d: &mut SessionDigest, live: &LiveInput) {
    if let Some(c) = live.context {
        d.context_tokens = Some(c);
    }
    if live.model.is_none() && live.effort.is_none() {
        return;
    }
    if let Some(m) = &live.model {
        d.model = Some(m.clone());
    }
    match d.turns.iter_mut().rev().find(|t| !t.subagent) {
        Some(t) => {
            if let Some(m) = &live.model {
                t.model = Some(m.clone());
            }
            if live.effort.is_some() {
                t.effort = live.effort.clone();
            }
        }
        None => {
            // No responses yet: the effort can only ride on the model id.
            if let (Some(m), Some(e)) = (&live.model, &live.effort) {
                d.model = Some(format!("{m}-{e}"));
            }
        }
    }
}

/// The short segment for a suggestion, or `None` when the current setup already fits.
pub fn segment(s: &Suggestion) -> Option<String> {
    let now = s
        .current
        .as_ref()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| s.harness_name.to_string());
    let task = s.task_label.to_lowercase();
    let text = match s.lever {
        Lever::Stay => return None,
        Lever::Effort => format!(
            "{now} · {task} → {} effort",
            s.pick.effort.as_deref().unwrap_or("default")
        ),
        Lever::SwitchInPlace => format!("{now} · {task} → {}", s.pick.label()),
        Lever::CompactThenSwitch => {
            format!("{now} · {task} → {}, /compact first", s.pick.label())
        }
        Lever::FreshChat => format!("{now} · {task} → {} in a fresh chat", s.pick.label()),
        Lever::Delegate => format!("{now} · lots of searching → subagent"),
        Lever::Compact => format!(
            "{now} · {}K context → /compact",
            s.context_tokens.unwrap_or(0).div_ceil(1000)
        ),
    };
    Some(text)
}

/// The user's own status line output followed by samekit's segment, on its last line.
pub fn combine(original: Option<&str>, segment: Option<&str>) -> String {
    let original = original.map(str::trim_end).filter(|s| !s.is_empty());
    match (original, segment) {
        (Some(o), Some(s)) => format!("{o} · {s}"),
        (Some(o), None) => o.to_string(),
        (None, Some(s)) => s.to_string(),
        (None, None) => String::new(),
    }
}

/// The settings file that holds a tool's `statusLine`.
pub fn settings_path(home: &Path, harness: Harness) -> Result<PathBuf> {
    match harness {
        Harness::Claude => Ok(home.join(".claude").join("settings.json")),
        Harness::Antigravity => Ok(home
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json")),
        other => bail!(
            "{} has no custom status line. Its suggestions show in the menu bar and `samekit optimize`.",
            other.display_name()
        ),
    }
}

/// What samekit remembers per tool: the status line it replaced.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    tools: BTreeMap<String, SavedTool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedTool {
    /// The `statusLine` value before samekit's, or null when there was none.
    original: Value,
    /// The command samekit set, to tell whether it's still in place.
    command: String,
}

fn saved_path(paths: &SameKitPaths) -> PathBuf {
    paths.root.join("statusline.json")
}

fn load_saved(paths: &SameKitPaths) -> Saved {
    std::fs::read_to_string(saved_path(paths))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn store_saved(paths: &SameKitPaths, saved: &Saved) -> Result<()> {
    std::fs::create_dir_all(&paths.root)?;
    std::fs::write(
        saved_path(paths),
        serde_json::to_string_pretty(saved)? + "\n",
    )?;
    Ok(())
}

fn read_settings(path: &Path) -> Result<Map<String, Value>> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Map::new()),
        Ok(text) => match serde_json::from_str(&text)
            .with_context(|| format!("{} isn't valid JSON; not touching it", path.display()))?
        {
            Value::Object(m) => Ok(m),
            _ => bail!("{} isn't a JSON object; not touching it", path.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e).with_context(|| format!("Failed to read {}", path.display())),
    }
}

fn write_settings(paths: &SameKitPaths, path: &Path, settings: &Map<String, Value>) -> Result<()> {
    let run_id = format!("statusline-{}", crate::model::now_epoch());
    backup_file_if_exists(paths, &run_id, path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(&Value::Object(settings.clone()))? + "\n";
    let tmp = path.with_extension("json.samekit-tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The command samekit puts in a tool's settings.
pub fn our_command(exe: &Path, harness: Harness) -> String {
    let exe = exe.to_string_lossy().replace('\'', r"'\''");
    format!("'{exe}' statusline --tool {}", harness.id())
}

fn command_of(status_line: Option<&Value>) -> Option<&str> {
    status_line?.get("command")?.as_str()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Setup {
    /// samekit's segment is on; `wrapped` is true when it runs after the user's own command.
    On {
        wrapped: bool,
    },
    Off,
    /// samekit set it up, but the status line has since been changed by hand.
    Replaced,
}

/// Turns the segment on: samekit's command becomes the status line, and the old one (kept
/// in `~/.samekit/statusline.json`) runs first. The settings file is backed up.
pub fn enable(paths: &SameKitPaths, harness: Harness, exe: &Path) -> Result<Setup> {
    let path = settings_path(&paths.home, harness)?;
    let mut settings = read_settings(&path)?;
    let mut saved = load_saved(paths);
    let ours = our_command(exe, harness);
    let current = settings.get("statusLine").cloned();
    let already = saved
        .tools
        .get(harness.id())
        .is_some_and(|t| command_of(current.as_ref()) == Some(t.command.as_str()));
    let original = match (already, saved.tools.get(harness.id())) {
        (true, Some(t)) => t.original.clone(),
        _ => current.clone().unwrap_or(Value::Null),
    };
    let mut line = match &original {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };
    line.insert("type".into(), Value::String("command".into()));
    line.insert("command".into(), Value::String(ours.clone()));
    if current.as_ref() != Some(&Value::Object(line.clone())) {
        settings.insert("statusLine".into(), Value::Object(line));
        write_settings(paths, &path, &settings)?;
    }
    let wrapped = command_of(Some(&original)).is_some();
    saved.tools.insert(
        harness.id().to_string(),
        SavedTool {
            original,
            command: ours,
        },
    );
    store_saved(paths, &saved)?;
    Ok(Setup::On { wrapped })
}

/// Turns the segment off and puts the old status line back. Leaves a status line that was
/// changed by hand since alone.
pub fn disable(paths: &SameKitPaths, harness: Harness) -> Result<Setup> {
    let path = settings_path(&paths.home, harness)?;
    let mut saved = load_saved(paths);
    let Some(tool) = saved.tools.remove(harness.id()) else {
        return Ok(Setup::Off);
    };
    let mut settings = read_settings(&path)?;
    let result = if command_of(settings.get("statusLine")) == Some(tool.command.as_str()) {
        match tool.original {
            Value::Null => settings.remove("statusLine"),
            v => settings.insert("statusLine".into(), v),
        };
        write_settings(paths, &path, &settings)?;
        Setup::Off
    } else {
        Setup::Replaced
    };
    store_saved(paths, &saved)?;
    Ok(result)
}

pub fn status(paths: &SameKitPaths, harness: Harness) -> Result<Setup> {
    let path = settings_path(&paths.home, harness)?;
    let saved = load_saved(paths);
    let Some(tool) = saved.tools.get(harness.id()) else {
        return Ok(Setup::Off);
    };
    let settings = read_settings(&path)?;
    Ok(
        if command_of(settings.get("statusLine")) == Some(tool.command.as_str()) {
            Setup::On {
                wrapped: command_of(Some(&tool.original)).is_some(),
            }
        } else {
            Setup::Replaced
        },
    )
}

/// Runs the status line command samekit replaced, with the same input, and returns what it
/// printed. `None` when there was none or it failed.
pub fn run_original(paths: &SameKitPaths, harness: Harness, input: &str) -> Option<String> {
    let saved = load_saved(paths);
    let command = command_of(Some(&saved.tools.get(harness.id())?.original))?.to_string();
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(&command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let out = child.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}
