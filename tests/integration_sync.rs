use samekit::config::{load_machine_config, save_machine_config, SameKitPaths};
use samekit::harnesses;
use samekit::model::{Harness, ItemKey, ItemKind, SyncItem};
use samekit::secrets::{FileSecretStore, SecretStore};
use samekit::state::{load_state, save_state, ItemBaseline};
use samekit::store;
use samekit::sync::{
    build_status, connect_git_remote, disconnect_git_remote, import_from_harnesses, init_samekit,
    move_all_kind_to_profile, move_item_profile, resolve_conflict, run_sync, set_profile_mode,
    ConnectOptions, InitOptions,
};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn setup_all_five_harnesses(home: &Path) {
    fs::create_dir_all(home.join(".gemini/config/skills")).unwrap();
    fs::create_dir_all(home.join(".gemini/config/rules")).unwrap();
    fs::create_dir_all(home.join(".claude/skills")).unwrap();
    fs::create_dir_all(home.join(".cursor/skills")).unwrap();
    fs::create_dir_all(home.join(".cursor/rules")).unwrap();
    fs::create_dir_all(home.join(".codex/skills")).unwrap();
    fs::create_dir_all(home.join(".gemini/skills")).unwrap();

    // Seed pre-existing harness files that SameKit must preserve cleanly.
    fs::write(
        home.join(".claude/CLAUDE.md"),
        "# My Personal Claude Notes\nDo not erase this.\n",
    )
    .unwrap();
    fs::write(
        home.join(".codex/config.toml"),
        "# Codex user settings\nmodel = \"gpt-5\"\n",
    )
    .unwrap();
    fs::write(
        home.join(".gemini/settings.json"),
        "{\n  \"theme\": \"dark\"\n}\n",
    )
    .unwrap();
    fs::write(
        home.join(".claude.json"),
        "{\n  \"hasCompletedOnboarding\": true\n}\n",
    )
    .unwrap();
}

#[test]
fn cross_harness_import_two_way_sync_oauth_secrets_and_conflicts() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().to_path_buf();
    setup_all_five_harnesses(&home);

    // Seed a skill, a rule, an OAuth MCP (Atlassian), and an API-key MCP (GitHub) in Claude/Antigravity.
    fs::create_dir_all(home.join(".claude/skills/review")).unwrap();
    fs::write(
        home.join(".claude/skills/review/SKILL.md"),
        "# Review Skill\nCheck edge cases.\n",
    )
    .unwrap();
    fs::write(
        home.join(".gemini/config/rules/concise.md"),
        "Keep responses short and direct.\n",
    )
    .unwrap();
    fs::write(
        home.join(".claude.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "hasCompletedOnboarding": true,
            "mcpServers": {
                "atlassian": {
                    "type": "http",
                    "url": "https://mcp.atlassian.com/v1/sse"
                },
                "github": {
                    "command": format!("{}/.local/bin/gh-mcp", home.display()),
                    "args": ["--workspace", format!("{}/code", home.display())],
                    "env": {
                        "GITHUB_TOKEN": "ghp_secret_value_999"
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let paths = SameKitPaths::from_home(home.clone());
    let secrets = FileSecretStore::new(paths.local_secrets_file.clone());

    init_samekit(
        &paths,
        InitOptions {
            remote: None,
            active_profiles: vec!["shared".to_string()],
            default_profile: "shared".to_string(),
            harnesses: vec![],
            machine_name: Some("dev-mac".to_string()),
        },
    )
    .unwrap();

    // 1. Import into store: should extract GITHUB_TOKEN into local secrets store.
    let imp = import_from_harnesses(&paths, &secrets, Some("shared"), None, false).unwrap();
    assert!(imp.imported.contains(&"skill:review".to_string()));
    assert!(imp.imported.contains(&"rule:concise".to_string()));
    assert!(imp.imported.contains(&"mcp:atlassian".to_string()));
    assert!(imp.imported.contains(&"mcp:github".to_string()));
    assert_eq!(imp.extracted_secrets, vec!["GITHUB_GITHUB_TOKEN"]);

    // Verify stored mcp.toml NEVER contains the raw secret or machine-specific home dir.
    let mcp_toml = fs::read_to_string(paths.profile_dir("shared").join("mcp.toml")).unwrap();
    assert!(!mcp_toml.contains("ghp_secret_value_999"));
    assert!(mcp_toml.contains("${secret:GITHUB_GITHUB_TOKEN}"));
    assert!(mcp_toml.contains("~/.local/bin/gh-mcp"));

    // 2. Sync out to all 5 harnesses.
    let sync1 = run_sync(&paths, &secrets, false, false).unwrap();
    assert!(sync1.conflicts.is_empty());
    assert!(sync1.missing_secrets.is_empty());

    // Codex config.toml must preserve existing `model = "gpt-5"` comment & setting AND have both MCPs.
    let codex_toml = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(codex_toml.contains("# Codex user settings"));
    assert!(codex_toml.contains("model = \"gpt-5\""));
    assert!(codex_toml.contains("[mcp_servers.atlassian]"));
    assert!(codex_toml.contains("https://mcp.atlassian.com/v1/sse"));
    assert!(codex_toml.contains("[mcp_servers.github]"));
    assert!(codex_toml.contains("ghp_secret_value_999"));

    // Claude CLAUDE.md must preserve user notes AND contain the synced rule.
    let claude_md = fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap();
    assert!(claude_md.contains("Do not erase this."));
    assert!(claude_md.contains("Keep responses short and direct."));

    // Cursor rule must have .mdc frontmatter.
    let cursor_mdc = fs::read_to_string(home.join(".cursor/rules/concise.mdc")).unwrap();
    assert!(cursor_mdc.contains("alwaysApply: true"));
    assert!(cursor_mdc.contains("Keep responses short and direct."));

    // Gemini settings.json must preserve `theme: dark`.
    let gemini_json = fs::read_to_string(home.join(".gemini/settings.json")).unwrap();
    assert!(gemini_json.contains("\"theme\": \"dark\""));
    assert!(gemini_json.contains("\"atlassian\""));

    // OAuth reminder must fire for Codex/Cursor/Antigravity/Gemini, NOT Claude (where it originated).
    assert!(sync1
        .oauth_reminders
        .iter()
        .any(|r| r.harness == Harness::Codex && r.server == "atlassian"));
    assert!(!sync1
        .oauth_reminders
        .iter()
        .any(|r| r.harness == Harness::Claude && r.server == "atlassian"));

    // 3. Two-way edit in Cursor propagates to store + all other harnesses.
    fs::write(
        home.join(".cursor/skills/review/SKILL.md"),
        "# Review Skill\nCheck edge cases AND performance.\n",
    )
    .unwrap();
    let sync2 = run_sync(&paths, &secrets, false, false).unwrap();
    assert!(sync2.conflicts.is_empty());
    assert!(sync2
        .actions
        .iter()
        .any(|a| a.action == "pull" && a.item == "skill:review"));
    let codex_skill = fs::read_to_string(home.join(".codex/skills/review/SKILL.md")).unwrap();
    assert!(codex_skill.contains("AND performance."));

    // 4. Divergent edits in Claude and Cursor trigger a conflict without clobbering either side.
    fs::write(
        home.join(".claude/skills/review/SKILL.md"),
        "# Review Skill\nClaude version.\n",
    )
    .unwrap();
    fs::write(
        home.join(".cursor/skills/review/SKILL.md"),
        "# Review Skill\nCursor version.\n",
    )
    .unwrap();
    let sync3 = run_sync(&paths, &secrets, false, false).unwrap();
    assert_eq!(sync3.conflicts.len(), 1);
    assert_eq!(sync3.conflicts[0].item, "skill:review");
    assert!(
        fs::read_to_string(home.join(".claude/skills/review/SKILL.md"))
            .unwrap()
            .contains("Claude version.")
    );
    assert!(
        fs::read_to_string(home.join(".cursor/skills/review/SKILL.md"))
            .unwrap()
            .contains("Cursor version.")
    );

    // 5. Resolve conflict picking Cursor -> overwrites store and all harnesses cleanly.
    resolve_conflict(
        &paths,
        &secrets,
        &ItemKey::new(ItemKind::Skill, "review"),
        "cursor",
    )
    .unwrap();
    let claude_after = fs::read_to_string(home.join(".claude/skills/review/SKILL.md")).unwrap();
    assert!(claude_after.contains("Cursor version."));
    let status = build_status(&paths, &secrets).unwrap();
    assert!(status.conflicts.is_empty());

    // 6. Deletion in Antigravity propagates cleanly to store and other harnesses.
    fs::remove_dir_all(home.join(".gemini/config/skills/review")).unwrap();
    let sync4 = run_sync(&paths, &secrets, false, false).unwrap();
    assert!(sync4
        .actions
        .iter()
        .any(|a| a.action == "delete" && a.item == "skill:review"));
    assert!(!home.join(".claude/skills/review").exists());
    assert!(!home.join(".codex/skills/review").exists());
}

#[test]
fn work_and_home_macs_sync_shared_items_via_git_without_leaking_work_profile() {
    let tmp = TempDir::new().unwrap();
    let bare_remote = tmp.path().join("remote.git");
    let work_home = tmp.path().join("work-mac");
    let home_home = tmp.path().join("home-mac");

    // Create bare Git remote.
    fs::create_dir_all(&bare_remote).unwrap();
    let git_init = Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&bare_remote)
        .output()
        .unwrap();
    assert!(git_init.status.success());

    setup_all_five_harnesses(&work_home);
    setup_all_five_harnesses(&home_home);

    let work_paths = SameKitPaths::from_home(work_home.clone());
    let home_paths = SameKitPaths::from_home(home_home.clone());
    let work_secrets = FileSecretStore::new(work_paths.local_secrets_file.clone());
    let home_secrets = FileSecretStore::new(home_paths.local_secrets_file.clone());

    // Work Mac: active = [shared, work], default = work (prevents accidental leakage!).
    init_samekit(
        &work_paths,
        InitOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            active_profiles: vec!["shared".to_string(), "work".to_string()],
            default_profile: "work".to_string(),
            harnesses: vec![Harness::Claude, Harness::Codex],
            machine_name: Some("work-mac".to_string()),
        },
    )
    .unwrap();

    // Add a shared skill and a shared API-key MCP via import into `shared`.
    fs::create_dir_all(work_home.join(".claude/skills/git-review")).unwrap();
    fs::write(
        work_home.join(".claude/skills/git-review/SKILL.md"),
        "# Git Review\nAlways inspect diffs.\n",
    )
    .unwrap();
    fs::write(
        work_home.join(".claude.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "mcpServers": {
                "brave": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-brave-search"],
                    "env": {
                        "BRAVE_API_KEY": "BSA_work_secret_key"
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    import_from_harnesses(&work_paths, &work_secrets, Some("shared"), None, false).unwrap();

    // Now create a brand-new work-only skill directly in Claude Code.
    fs::create_dir_all(work_home.join(".claude/skills/internal-deploy")).unwrap();
    fs::write(
        work_home.join(".claude/skills/internal-deploy/SKILL.md"),
        "# Internal Deploy\nCompany prod cluster steps.\n",
    )
    .unwrap();

    // Sync on Work Mac: adopts internal-deploy into local-only `work`, syncs to Codex, pushes Git remote.
    let work_sync = run_sync(&work_paths, &work_secrets, false, true).unwrap();
    assert!(work_sync.git_pushed);
    assert!(work_home
        .join(".codex/skills/internal-deploy/SKILL.md")
        .is_file());
    // Work is local-only by default: stored in local-profiles/work and NEVER committed to Git store!
    assert!(work_paths
        .local_profile_dir("work")
        .join("skills/internal-deploy/SKILL.md")
        .is_file());
    assert!(!work_paths.profile_dir("work").exists());

    // Home Mac: active = [shared, personal], default = shared.
    init_samekit(
        &home_paths,
        InitOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            active_profiles: vec!["shared".to_string(), "personal".to_string()],
            default_profile: "shared".to_string(),
            harnesses: vec![Harness::Claude, Harness::Cursor],
            machine_name: Some("home-mac".to_string()),
        },
    )
    .unwrap();

    let home_sync1 = run_sync(&home_paths, &home_secrets, false, true).unwrap();
    assert!(home_sync1.conflicts.is_empty());

    // Shared skill arrived on Home Mac across Claude & Cursor.
    assert!(home_home
        .join(".claude/skills/git-review/SKILL.md")
        .is_file());
    assert!(home_home
        .join(".cursor/skills/git-review/SKILL.md")
        .is_file());

    // Work-only skill NEVER leaked to Home Mac harnesses or even to the Git store on Home Mac!
    assert!(!home_home.join(".claude/skills/internal-deploy").exists());
    assert!(!home_home.join(".cursor/skills/internal-deploy").exists());
    assert!(!home_paths.profile_dir("work").exists());

    // Shared API-key MCP flagged missing secret on Home Mac (didn't write broken literal).
    assert_eq!(home_sync1.missing_secrets.len(), 1);
    assert_eq!(
        home_sync1.missing_secrets[0].secret_name,
        "BRAVE_BRAVE_API_KEY"
    );
    let home_mcps_before = harnesses::read_mcps(Harness::Cursor, &home_home).unwrap();
    assert!(!home_mcps_before.contains_key("brave"));

    // Once Home Mac sets the secret locally, next sync pushes `brave` cleanly.
    home_secrets
        .set("BRAVE_BRAVE_API_KEY", "BSA_home_secret_key")
        .unwrap();
    let home_sync2 = run_sync(&home_paths, &home_secrets, false, true).unwrap();
    assert!(home_sync2.missing_secrets.is_empty());
    let home_mcps_after = harnesses::read_mcps(Harness::Cursor, &home_home).unwrap();
    assert!(home_mcps_after.contains_key("brave"));

    // Promote `internal-deploy` from `work` -> `shared` on Work Mac, sync, and verify Home Mac gets it.
    let (from, to) = move_item_profile(
        &work_paths,
        &ItemKey::new(ItemKind::Skill, "internal-deploy"),
        "shared",
    )
    .unwrap();
    assert_eq!(from, "work");
    assert_eq!(to, "shared");
    let work_sync2 = run_sync(&work_paths, &work_secrets, false, true).unwrap();
    assert!(work_sync2.git_pushed);

    let home_sync3 = run_sync(&home_paths, &home_secrets, false, true).unwrap();
    assert!(home_sync3.git_pulled);
    assert!(home_home
        .join(".claude/skills/internal-deploy/SKILL.md")
        .is_file());

    // Test profile deactivation on Work Mac: deactivate `shared`, verify local harnesses remove it
    // while store/profiles/shared keeps it intact.
    let mut work_cfg = load_machine_config(&work_paths.machine_config).unwrap();
    work_cfg.active_profiles = vec!["work".to_string()];
    save_machine_config(&work_paths.machine_config, &work_cfg).unwrap();

    let deact = run_sync(&work_paths, &work_secrets, false, false).unwrap();
    assert!(deact.actions.iter().any(|a| a.action == "deactivate"));
    assert!(!work_home.join(".claude/skills/git-review").exists());
    assert!(work_paths
        .profile_dir("shared")
        .join("skills/git-review/SKILL.md")
        .is_file());
}

#[test]
fn skips_non_skill_wrapper_dirs_and_honors_machine_ignore_list() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().to_path_buf();
    setup_all_five_harnesses(&home);

    // Non-skill wrapper directory (no SKILL.md) + valid skill.
    fs::create_dir_all(home.join(".claude/skills/synced/nested")).unwrap();
    fs::write(
        home.join(".claude/skills/synced/nested/README.md"),
        "wrapper",
    )
    .unwrap();
    fs::create_dir_all(home.join(".claude/skills/real-skill")).unwrap();
    fs::write(home.join(".claude/skills/real-skill/SKILL.md"), "# Real\n").unwrap();

    // Machine-specific MCP that should be ignored.
    fs::write(
        home.join(".claude.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "mcpServers": {
                "obsidian": { "command": "obsidian-mcp", "args": [] },
                "callbluff": { "command": "callbluff", "args": ["mcp"] }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let paths = SameKitPaths::from_home(home.clone());
    let secrets = FileSecretStore::new(paths.local_secrets_file.clone());
    init_samekit(
        &paths,
        InitOptions {
            remote: None,
            active_profiles: vec!["shared".to_string()],
            default_profile: "shared".to_string(),
            harnesses: vec![Harness::Claude, Harness::Cursor],
            machine_name: Some("test-mac".to_string()),
        },
    )
    .unwrap();

    let mut cfg = load_machine_config(&paths.machine_config).unwrap();
    cfg.ignored_items = vec!["mcp:obsidian".to_string()];
    save_machine_config(&paths.machine_config, &cfg).unwrap();

    let imp = import_from_harnesses(&paths, &secrets, Some("shared"), None, false).unwrap();
    assert!(imp.imported.contains(&"skill:real-skill".to_string()));
    assert!(imp.imported.contains(&"mcp:callbluff".to_string()));
    assert!(!imp.imported.contains(&"skill:synced".to_string()));
    assert!(!imp.imported.contains(&"mcp:obsidian".to_string()));

    let sync = run_sync(&paths, &secrets, false, false).unwrap();
    assert!(sync.conflicts.is_empty());
    assert!(home.join(".cursor/skills/real-skill/SKILL.md").is_file());
    assert!(!home.join(".cursor/skills/synced").exists());
    let cursor_mcps = harnesses::read_mcps(Harness::Cursor, &home).unwrap();
    assert!(cursor_mcps.contains_key("callbluff"));
    assert!(!cursor_mcps.contains_key("obsidian"));
    // Ignored MCP remains intact in Claude Code.
    let claude_mcps = harnesses::read_mcps(Harness::Claude, &home).unwrap();
    assert!(claude_mcps.contains_key("obsidian"));
}

#[test]
fn servers_built_into_a_tools_app_stay_in_that_tool() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().to_path_buf();
    setup_all_five_harnesses(&home);

    let codex_config = r#"[mcp_servers.node_repl]
command = "/Applications/ChatGPT.app/Contents/Resources/bin/node_repl"
args = []
env_vars = ["CODEX_ONLY_PIPE"]
startup_timeout_sec = 120

[mcp_servers.shared_tool]
command = "shared-tool"
args = []
env_vars = ["SHARED_TOOL_TOKEN"]

[mcp_servers.other_app]
command = "/Applications/Other.app/Contents/MacOS/mcp"
args = []
"#;
    fs::write(home.join(".codex/config.toml"), codex_config).unwrap();

    let paths = SameKitPaths::from_home(home.clone());
    let secrets = FileSecretStore::new(paths.local_secrets_file.clone());
    init_samekit(
        &paths,
        InitOptions {
            remote: None,
            active_profiles: vec!["shared".to_string(), "work".to_string()],
            default_profile: "shared".to_string(),
            harnesses: vec![Harness::Claude, Harness::Codex],
            machine_name: Some("test-mac".to_string()),
        },
    )
    .unwrap();

    // Import and sync both share the ordinary servers and leave the built-in one alone.
    let imp = import_from_harnesses(&paths, &secrets, Some("shared"), None, true).unwrap();
    assert!(imp.imported.contains(&"mcp:shared_tool".to_string()));
    assert!(!imp.imported.contains(&"mcp:node_repl".to_string()));

    let sync = run_sync(&paths, &secrets, false, false).unwrap();
    assert!(sync.conflicts.is_empty());
    assert!(!sync.actions.iter().any(|a| a.item == "mcp:node_repl"));
    let claude = harnesses::read_mcps(Harness::Claude, &home).unwrap();
    assert!(claude.contains_key("shared_tool"));
    assert!(claude.contains_key("other_app"));
    assert!(!claude.contains_key("node_repl"));
    assert_eq!(
        fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
        codex_config
    );

    // An older version already tracked it. Neither its removal from the store nor turning its
    // profile off may delete the tool's own copy.
    for profile in ["shared", "work"] {
        let mut state = load_state(&paths.state_file).unwrap();
        state.items.insert(
            "mcp:node_repl".to_string(),
            ItemBaseline {
                profile: profile.to_string(),
                store_hash: Some("old".to_string()),
                harness_hashes: Default::default(),
            },
        );
        save_state(&paths.state_file, &state).unwrap();
        let mut cfg = load_machine_config(&paths.machine_config).unwrap();
        cfg.active_profiles = vec!["shared".to_string()];
        save_machine_config(&paths.machine_config, &cfg).unwrap();

        run_sync(&paths, &secrets, false, false).unwrap();
        assert_eq!(
            fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
            codex_config
        );
    }

    // A store copy left by an older version on another Mac isn't pushed to this Mac's tools.
    let node_repl = harnesses::read_mcps(Harness::Codex, &home).unwrap()["node_repl"].clone();
    let machine = load_machine_config(&paths.machine_config).unwrap();
    store::write_item_to_profile(&paths, &machine, "shared", &SyncItem::Mcp(node_repl)).unwrap();
    run_sync(&paths, &secrets, false, false).unwrap();
    let claude = harnesses::read_mcps(Harness::Claude, &home).unwrap();
    assert!(!claude.contains_key("node_repl"));
}

#[test]
fn import_only_filter_bulk_move_and_opt_in_git_profile_mode() {
    let tmp = TempDir::new().unwrap();
    let bare_remote = tmp.path().join("remote.git");
    let mac1_home = tmp.path().join("personal-mac-1");
    let mac2_home = tmp.path().join("personal-mac-2");

    fs::create_dir_all(&bare_remote).unwrap();
    assert!(Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&bare_remote)
        .output()
        .unwrap()
        .status
        .success());

    setup_all_five_harnesses(&mac1_home);
    setup_all_five_harnesses(&mac2_home);

    // Seed 2 skills and 2 MCPs on Mac 1.
    for s in ["skill-a", "skill-b"] {
        fs::create_dir_all(mac1_home.join(format!(".claude/skills/{s}"))).unwrap();
        fs::write(
            mac1_home.join(format!(".claude/skills/{s}/SKILL.md")),
            format!("# {s}\n"),
        )
        .unwrap();
    }
    fs::write(
        mac1_home.join(".claude.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "mcpServers": {
                "callbluff": { "command": "callbluff", "args": ["mcp"] },
                "home-notes": { "command": "notes-mcp", "args": [] }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let p1 = SameKitPaths::from_home(mac1_home.clone());
    let p2 = SameKitPaths::from_home(mac2_home.clone());
    let s1 = FileSecretStore::new(p1.local_secrets_file.clone());
    let s2 = FileSecretStore::new(p2.local_secrets_file.clone());

    init_samekit(
        &p1,
        InitOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            active_profiles: vec!["shared".to_string(), "personal".to_string()],
            default_profile: "personal".to_string(),
            harnesses: vec![Harness::Claude, Harness::Cursor],
            machine_name: Some("home-1".to_string()),
        },
    )
    .unwrap();

    // 1. `--only skills` imports ONLY skills into `shared`.
    let imp_skills =
        import_from_harnesses(&p1, &s1, Some("shared"), Some(ItemKind::Skill), false).unwrap();
    assert_eq!(imp_skills.imported.len(), 2);
    assert!(imp_skills.imported.iter().all(|i| i.starts_with("skill:")));

    // 2. `--only mcps` imports ONLY MCPs into local-only `personal`.
    let imp_mcps =
        import_from_harnesses(&p1, &s1, Some("personal"), Some(ItemKind::Mcp), false).unwrap();
    assert_eq!(imp_mcps.imported.len(), 2);
    assert!(imp_mcps.imported.iter().all(|i| i.starts_with("mcp:")));
    assert!(p1.local_profile_dir("personal").join("mcp.toml").is_file());
    assert!(!p1.profile_dir("personal").exists());

    // 3. `shared` cannot be switched to local-only.
    assert!(set_profile_mode(&p1, "shared", true).is_err());

    // 4. Bulk move all skills to `personal`, then back to `shared`.
    let moved_local = move_all_kind_to_profile(&p1, ItemKind::Skill, "personal").unwrap();
    assert_eq!(moved_local.len(), 2);
    assert!(p1
        .local_profile_dir("personal")
        .join("skills/skill-a/SKILL.md")
        .is_file());
    let moved_back = move_all_kind_to_profile(&p1, ItemKind::Skill, "shared").unwrap();
    assert_eq!(moved_back.len(), 2);
    assert!(p1
        .profile_dir("shared")
        .join("skills/skill-a/SKILL.md")
        .is_file());

    // 5. Opt `personal` into Git sync (for users with 2 personal Macs).
    let migrated = set_profile_mode(&p1, "personal", false).unwrap();
    assert_eq!(migrated, 2);
    assert!(p1.profile_dir("personal").join("mcp.toml").is_file());
    assert!(!p1.local_profile_dir("personal").exists());
    run_sync(&p1, &s1, false, true).unwrap();

    // Second personal Mac opts `personal` into Git mode and receives both `shared` skills & `personal` MCPs.
    init_samekit(
        &p2,
        InitOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            active_profiles: vec!["shared".to_string(), "personal".to_string()],
            default_profile: "personal".to_string(),
            harnesses: vec![Harness::Claude],
            machine_name: Some("home-2".to_string()),
        },
    )
    .unwrap();
    set_profile_mode(&p2, "personal", false).unwrap();
    run_sync(&p2, &s2, false, true).unwrap();

    assert!(mac2_home.join(".claude/skills/skill-a/SKILL.md").is_file());
    let mac2_mcps = harnesses::read_mcps(Harness::Claude, &mac2_home).unwrap();
    assert!(mac2_mcps.contains_key("home-notes"));
}

#[test]
fn connect_joins_unrelated_local_store_auto_enables_personal_git_and_isolates_work_mac() {
    let tmp = TempDir::new().unwrap();
    let bare_remote = tmp.path().join("remote.git");
    let home1 = tmp.path().join("personal-1");
    let home2 = tmp.path().join("personal-2");
    let work = tmp.path().join("work-mac");

    fs::create_dir_all(&bare_remote).unwrap();
    assert!(Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&bare_remote)
        .output()
        .unwrap()
        .status
        .success());

    setup_all_five_harnesses(&home1);
    setup_all_five_harnesses(&home2);
    setup_all_five_harnesses(&work);

    // Personal Mac 1 starts offline (no remote), imports shared + personal, opts personal into Git, then connects.
    fs::create_dir_all(home1.join(".claude/skills/shared-skill")).unwrap();
    fs::write(
        home1.join(".claude/skills/shared-skill/SKILL.md"),
        "# Shared\n",
    )
    .unwrap();
    fs::write(
        home1.join(".claude.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "mcpServers": {
                "obsidian": { "command": "obsidian-mcp", "args": [] }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let p1 = SameKitPaths::from_home(home1.clone());
    let s1 = FileSecretStore::new(p1.local_secrets_file.clone());
    init_samekit(
        &p1,
        InitOptions {
            remote: None,
            active_profiles: vec!["shared".to_string(), "personal".to_string()],
            default_profile: "shared".to_string(),
            harnesses: vec![Harness::Claude],
            machine_name: Some("personal-1".to_string()),
        },
    )
    .unwrap();
    import_from_harnesses(&p1, &s1, Some("shared"), Some(ItemKind::Skill), false).unwrap();
    import_from_harnesses(&p1, &s1, Some("personal"), Some(ItemKind::Mcp), false).unwrap();
    set_profile_mode(&p1, "personal", false).unwrap();

    let c1 = connect_git_remote(
        &p1,
        &s1,
        ConnectOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            repo_name: "samekit-store".to_string(),
            default_work_preset: false,
            use_global_gh: false,
        },
    )
    .unwrap();
    assert!(c1.pushed);

    // Personal Mac 2 starts offline with its OWN local shared skill, then connects to the existing remote.
    fs::create_dir_all(home2.join(".claude/skills/mac2-skill")).unwrap();
    fs::write(
        home2.join(".claude/skills/mac2-skill/SKILL.md"),
        "# Mac 2\n",
    )
    .unwrap();
    let p2 = SameKitPaths::from_home(home2.clone());
    let s2 = FileSecretStore::new(p2.local_secrets_file.clone());
    init_samekit(
        &p2,
        InitOptions {
            remote: None,
            active_profiles: vec!["shared".to_string(), "personal".to_string()],
            default_profile: "shared".to_string(),
            harnesses: vec![Harness::Claude],
            machine_name: Some("personal-2".to_string()),
        },
    )
    .unwrap();
    import_from_harnesses(&p2, &s2, Some("shared"), Some(ItemKind::Skill), false).unwrap();

    let c2 = connect_git_remote(
        &p2,
        &s2,
        ConnectOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            repo_name: "samekit-store".to_string(),
            default_work_preset: false,
            use_global_gh: false,
        },
    )
    .unwrap();
    assert!(c2.pulled);
    assert_eq!(c2.auto_enabled_git_profiles, vec!["personal"]);
    // Personal Mac 2 receives BOTH shared-skill AND personal obsidian MCP, AND keeps mac2-skill!
    assert!(home2.join(".claude/skills/shared-skill/SKILL.md").is_file());
    assert!(home2.join(".claude/skills/mac2-skill/SKILL.md").is_file());
    let mac2_mcps = harnesses::read_mcps(Harness::Claude, &home2).unwrap();
    assert!(mac2_mcps.contains_key("obsidian"));

    // Work Mac connects to the exact same remote with active=[shared, work]:
    // MUST pull shared skills, MUST NOT auto-enable personal or install obsidian!
    let pw = SameKitPaths::from_home(work.clone());
    let sw = FileSecretStore::new(pw.local_secrets_file.clone());
    init_samekit(
        &pw,
        InitOptions {
            remote: None,
            active_profiles: vec!["shared".to_string(), "work".to_string()],
            default_profile: "work".to_string(),
            harnesses: vec![Harness::Claude],
            machine_name: Some("work-mac".to_string()),
        },
    )
    .unwrap();
    let cw = connect_git_remote(
        &pw,
        &sw,
        ConnectOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            repo_name: "samekit-store".to_string(),
            default_work_preset: false,
            use_global_gh: false,
        },
    )
    .unwrap();
    assert!(cw.auto_enabled_git_profiles.is_empty());
    assert!(work.join(".claude/skills/shared-skill/SKILL.md").is_file());
    assert!(work.join(".claude/skills/mac2-skill/SKILL.md").is_file());
    let work_mcps = harnesses::read_mcps(Harness::Claude, &work).unwrap();
    assert!(!work_mcps.contains_key("obsidian"));

    // Fresh Work Mac 2 runs `samekit connect --work` WITHOUT ever running `samekit init` first:
    // auto-initializes with active=[shared, work], default=work, pulls shared skills, and stays isolated from personal!
    let fresh_work_tmp = TempDir::new().unwrap();
    let fresh_work = fresh_work_tmp.path().to_path_buf();
    fs::create_dir_all(fresh_work.join(".claude/skills")).unwrap();
    let p_fresh = SameKitPaths::from_home(fresh_work.clone());
    let s_fresh = FileSecretStore::new(p_fresh.local_secrets_file.clone());
    assert!(!p_fresh.machine_config.exists());

    let c_fresh = connect_git_remote(
        &p_fresh,
        &s_fresh,
        ConnectOptions {
            remote: Some(bare_remote.to_string_lossy().to_string()),
            repo_name: "samekit-store".to_string(),
            default_work_preset: true,
            use_global_gh: false,
        },
    )
    .unwrap();
    assert!(c_fresh.pulled);
    assert!(c_fresh.auto_enabled_git_profiles.is_empty());
    let fresh_cfg = load_machine_config(&p_fresh.machine_config).unwrap();
    assert_eq!(fresh_cfg.active_profiles, vec!["shared", "work"]);
    assert_eq!(fresh_cfg.default_profile, "work");
    assert!(fresh_work
        .join(".claude/skills/shared-skill/SKILL.md")
        .is_file());
    let fresh_mcps = harnesses::read_mcps(Harness::Claude, &fresh_work).unwrap();
    assert!(!fresh_mcps.contains_key("obsidian"));

    // Verify `disconnect_git_remote` cleanly removes origin, clears git_remote, and deletes isolated gh-auth on logout.
    fs::create_dir_all(&p_fresh.gh_auth_dir).unwrap();
    fs::write(p_fresh.gh_auth_dir.join("hosts.yml"), "github.com:\n").unwrap();
    disconnect_git_remote(&p_fresh, true).unwrap();
    let after_disc = load_machine_config(&p_fresh.machine_config).unwrap();
    assert!(after_disc.git_remote.is_none());
    assert!(!p_fresh.gh_auth_dir.exists());
    assert!(!p_fresh.store_dir.join(".git").exists());
}
