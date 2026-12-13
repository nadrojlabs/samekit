//! `samekit optimize --models`: each source on a temporary home folder, how they merge, and
//! the command's output. A cached `agy models` list keeps the test from running `agy`.

use samekit::model::Harness;
use samekit::optimize::models::{assemble, gather, Source, ToolModels};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

fn write(home: &Path, rel: &str, body: &str) {
    let p = home.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn home_with_sources() -> TempDir {
    let home = TempDir::new().unwrap();
    let h = home.path();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // Antigravity, from today's cached `agy models`.
    let agy = "Fetching available models...\ngemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\ngemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\ngemini-4-neon-high\tGemini 4 Neon (High)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\nclaude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n";
    write(
        h,
        ".samekit/agy-models-cache.json",
        &serde_json::json!({"fetched_at": now, "output": agy}).to_string(),
    );
    // Codex: the account's list; hidden models are left out.
    write(
        h,
        ".codex/models_cache.json",
        &serde_json::json!({"models": [
            {"slug": "gpt-6-luna", "display_name": "GPT-6-Luna", "visibility": "list",
             "supported_reasoning_levels": [{"effort": "medium"}, {"effort": "low"}]},
            {"slug": "gpt-reserve", "visibility": "hide", "supported_reasoning_levels": []}
        ]})
        .to_string(),
    );
    write(h, ".codex/config.toml", "model = \"gpt-6-luna\"\n");
    // Claude Code: only a setting, plus T3's catalog.
    write(h, ".claude/settings.json", r#"{"model": "opus[1m]"}"#);
    write(
        h,
        ".t3/userdata/model-manifest.json",
        &serde_json::json!({"manifest": {
            "currentModels": {"claudeAgent": ["claude-sonnet-5-5"], "codex": ["gpt-6.3-astra"]},
            "providers": {"claudeAgent": {"models": [{"slug": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5"}]}}
        }})
        .to_string(),
    );
    // Your fixes.
    write(
        h,
        ".samekit/optimize.toml",
        "[models.grok]\nadd = [\"grok-4.7\"]\nremove = [\"grok-4.5\", \"grok-4.6\", \"composer-2.5\"]\n",
    );
    home
}

fn tool(tools: &[ToolModels], h: Harness) -> &ToolModels {
    tools.iter().find(|t| t.harness == h).unwrap()
}

fn ids(t: &ToolModels) -> Vec<&str> {
    t.models.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn merges_every_source() {
    let home = home_with_sources();
    let tools = assemble(&gather(home.path(), false));

    // Codex: the account list wins; T3's catalog (Astra) isn't added on top of it.
    let codex = tool(&tools, Harness::Codex);
    assert_eq!(ids(codex), vec!["gpt-6-luna"]);
    assert_eq!(codex.models[0].efforts, vec!["low", "medium"]);
    assert_eq!(
        codex.models[0].sources,
        vec![Source::Account, Source::Settings]
    );
    assert_eq!(codex.default_model.as_deref(), Some("gpt-6-luna"));

    // Antigravity: efforts grouped under one model, light to heavy, the orchestrator last.
    let agy = tool(&tools, Harness::Antigravity);
    assert_eq!(
        ids(agy),
        vec![
            "claude-opus-5-5",
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "gemini-pro-orchestrator"
        ]
    );
    let hydrogen = &agy.models[1];
    assert_eq!(hydrogen.efforts, vec!["low", "high"]);
    assert_eq!(hydrogen.name.as_deref(), Some("Gemini 4 Hydrogen"));
    assert_eq!(hydrogen.rung.unwrap().rung, 2);
    assert!(agy.notes.is_empty());

    // Claude Code: no list of its own, so settings, the catalog and the plan table.
    let claude = tool(&tools, Harness::Claude);
    assert_eq!(
        ids(claude),
        vec![
            "claude-haiku-5-5",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "claude-fable-5-2"
        ]
    );
    assert_eq!(
        claude.models[1].sources,
        vec![Source::Catalog, Source::PlanTable]
    );
    assert!(claude.models[2].sources.contains(&Source::Settings));
    assert_eq!(claude.default_model.as_deref(), Some("opus[1m]"));

    // Grok Build: optimize.toml added and removed models.
    let grok = tool(&tools, Harness::Cursor);
    assert_eq!(ids(grok), vec!["grok-4.7"]);
    assert!(grok.models[0].sources.contains(&Source::YourConfig));
}

#[test]
fn command_lists_models() {
    let home = home_with_sources();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_samekit"))
            .arg("--home")
            .arg(home.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let text = run(&["optimize", "--models"]);
    assert!(text.starts_with("Claude Code\n"), "{text}");
    assert!(text.contains("  gpt-6-luna  OpenAI 1/4"), "{text}");
    assert!(
        text.contains("effort: low, medium  [your account, settings]"),
        "{text}"
    );
    assert!(
        text.contains("gemini-pro-orchestrator  not on the ladder"),
        "{text}"
    );
    assert!(text.contains("Default for new chats: opus[1m]"), "{text}");

    let json: serde_json::Value =
        serde_json::from_str(&run(&["--json", "optimize", "--models"])).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 4);
    assert_eq!(json[1]["harness"], "codex");
    assert_eq!(json[1]["models"][0]["rung"]["vendor"], "openai");

    // No session in this empty home: says how to point it at one.
    let plain = run(&["optimize"]);
    assert!(plain.contains("No session found"), "{plain}");
}
