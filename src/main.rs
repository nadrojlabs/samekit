use anyhow::Result;
use clap::{Parser, Subcommand};
use owo_colors::OwoColorize;
use samekit::config::{
    load_machine_config, load_store_config, save_machine_config, save_store_config, SameKitPaths,
};
use samekit::git::{detect_gh_auth, run_isolated_gh_login};
use samekit::handoff::output::Clipboard;
use samekit::handoff::{build_handoff, HandoffOptions};
use samekit::model::{Harness, ItemKey, ItemKind};
use samekit::secrets::default_secret_store;
use samekit::state::{load_state, save_state};
use samekit::store;
use samekit::sync::{
    build_status, connect_git_remote, disconnect_git_remote, import_from_harnesses, init_samekit,
    move_all_kind_to_profile, move_item_profile, resolve_conflict, run_sync, set_profile_mode,
    ConnectOptions, InitOptions,
};
use samekit::watch::run_watch;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "samekit",
    version,
    about = "Two-way sync for AI coding skills, rules, and MCP servers across harnesses and machines"
)]
struct Cli {
    /// Override home directory (useful for testing or isolated runs)
    #[arg(long, global = true, hide = true)]
    home: Option<PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize SameKit store, machine profile config, and optional Git remote
    Init {
        /// Private Git repository URL for cross-device sync
        #[arg(long)]
        remote: Option<String>,
        /// Comma-separated active profiles on this machine (e.g. shared,work or shared,personal)
        #[arg(long, default_value = "shared,personal")]
        profiles: String,
        /// Default profile for newly created items on this machine (e.g. work on work Mac)
        #[arg(long, default_value = "shared")]
        default_profile: String,
        /// Optional friendly machine name
        #[arg(long)]
        machine_name: Option<String>,
        /// Optional comma-separated harnesses to enable (auto-detects installed harnesses if omitted)
        #[arg(long)]
        harnesses: Option<String>,
    },

    /// Scan installed harnesses and import existing skills, rules, and MCPs into the store
    Import {
        /// Target profile (defaults to this machine's default_profile)
        #[arg(long)]
        profile: Option<String>,
        /// Only import one item kind: skills, rules, or mcps
        #[arg(long)]
        only: Option<String>,
        /// Preview what would be imported without writing anything
        #[arg(long)]
        dry_run: bool,
    },

    /// Run a two-way sync across all enabled harnesses and optional Git remote
    Sync {
        /// Preview all actions without modifying any files
        #[arg(long)]
        dry_run: bool,
        /// Skip Git pull and push (local cross-harness sync only)
        #[arg(long)]
        no_git: bool,
    },

    /// Show active profiles, connected harnesses, conflicts, and MCP auth/secret reminders
    Status,

    /// Write a handoff so another AI harness can pick up where this one stopped (no tokens, no LLM)
    Handoff {
        /// Print the handoff instead of writing `.samekit/handoff.md`
        #[arg(long)]
        stdout: bool,
        /// Don't copy the resume prompt to the clipboard
        #[arg(long)]
        no_clipboard: bool,
    },

    /// Watch harness folders and sync automatically in the background
    Watch {
        /// Remote Git poll interval in seconds
        #[arg(long, default_value_t = 60)]
        interval_secs: u64,
        /// Skip Git pull and push (local cross-harness watch only)
        #[arg(long)]
        no_git: bool,
    },

    /// Manage active profiles on this machine
    Profile {
        #[command(subcommand)]
        action: ProfileCommands,
    },

    /// Move an item (e.g. skill:foo, rule:bar, mcp:atlassian) to another profile
    Move {
        /// Item key formatted as <skill|rule|mcp>:<name>
        item: String,
        /// Destination profile (e.g. shared, work, personal)
        target_profile: String,
    },

    /// Move all items of one kind (skills, rules, or mcps) into a target profile
    MoveAll {
        /// Item kind: skills, rules, or mcps
        kind: String,
        /// Destination profile (e.g. shared, work, personal)
        target_profile: String,
    },

    /// Resolve a sync conflict by choosing the winning source
    Resolve {
        /// Item key formatted as <skill|rule|mcp>:<name>
        item: String,
        /// Winner: store, antigravity, claude, grok (or cursor), codex, or gemini
        #[arg(long)]
        pick: String,
    },

    /// Manage local Keychain secrets referenced by ${secret:NAME} placeholders in MCP configs
    Secret {
        #[command(subcommand)]
        action: SecretCommands,
    },

    /// Dismiss an OAuth sign-in reminder after authenticating an MCP inside a harness
    AckOauth {
        /// Harness id (antigravity, claude, grok (or cursor), codex, gemini)
        harness: String,
        /// MCP server name
        server: String,
    },

    /// Manage machine-local ignored items (left unmanaged by SameKit on this machine)
    Ignore {
        #[command(subcommand)]
        action: IgnoreCommands,
    },

    /// Enable or disable specific harnesses on this machine
    Harness {
        #[command(subcommand)]
        action: HarnessCommands,
    },

    /// Connect to a private Git repo (auto-initializes on fresh machines; uses isolated GitHub login so work git/gh stay untouched)
    Connect {
        /// Private Git repository URL (if omitted, uses SameKit's isolated GitHub.com login to find or create `<user>/samekit-store`)
        #[arg(long)]
        remote: Option<String>,
        /// Repository name to find or create under your GitHub account when `--remote` is omitted
        #[arg(long, default_value = "samekit-store")]
        repo_name: String,
        /// Initialize this fresh computer as a work machine (`shared,work`, default `work`) without prompting
        #[arg(long, conflicts_with = "personal")]
        work: bool,
        /// Initialize this fresh computer as a personal machine (`shared,personal`, default `shared`) without prompting
        #[arg(long, conflicts_with = "work")]
        personal: bool,
        /// Force a fresh personal GitHub.com browser sign-in (isolated in `~/.samekit/gh-auth`)
        #[arg(long)]
        login: bool,
        /// Explicitly reuse global `gh` CLI login on github.com instead of isolated `~/.samekit/gh-auth`
        #[arg(long)]
        use_global_gh: bool,
        /// Only check SameKit's isolated GitHub auth status
        #[arg(long)]
        check: bool,
    },

    /// Disconnect this computer from its Git sync remote (and optionally sign out of SameKit's isolated GitHub login)
    Disconnect {
        /// Also remove SameKit's isolated GitHub login in `~/.samekit/gh-auth` so you can switch accounts
        #[arg(long)]
        logout: bool,
    },
}

#[derive(Subcommand)]
enum HarnessCommands {
    /// Explicitly enable the listed harnesses on this machine
    Set {
        #[arg(required = true)]
        harnesses: Vec<String>,
    },
    /// Reset to auto-detecting installed harnesses on this machine
    Auto,
}

#[derive(Subcommand)]
enum IgnoreCommands {
    /// Add an item key (e.g. mcp:obsidian, skill:local-only) to this machine's ignore list
    Add { item: String },
    /// Remove an item key from this machine's ignore list
    Remove { item: String },
    /// List ignored items on this machine
    List,
}

#[derive(Subcommand)]
enum ProfileCommands {
    /// List available profiles and show which are active on this machine
    List,
    /// Set active profiles on this machine (space-separated, in precedence order)
    Set {
        #[arg(required = true)]
        profiles: Vec<String>,
    },
    /// Set the default profile for newly created items on this machine
    Default { profile: String },
    /// Switch a profile between local-only (stays on this Mac) and git (synced across Macs)
    Mode {
        /// Profile name (e.g. work or personal; shared is always git)
        profile: String,
        /// Storage mode: local or git
        mode: String,
    },
}

#[derive(Subcommand)]
enum SecretCommands {
    /// Store a secret value in local Keychain (or read from stdin if omitted)
    Set { name: String, value: Option<String> },
    /// List secret names stored on this machine (values are never printed)
    List,
    /// Delete a secret from local Keychain
    Delete { name: String },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = SameKitPaths::resolve(cli.home)?;
    let secrets = default_secret_store(&paths);

    match cli.command {
        Commands::Init {
            remote,
            profiles,
            default_profile,
            machine_name,
            harnesses,
        } => {
            let active_profiles: Vec<String> = profiles
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let enabled_harnesses = match harnesses {
                Some(list) => list
                    .split(',')
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse::<Harness>())
                    .collect::<Result<Vec<_>>>()?,
                None => Vec::new(),
            };
            let cfg = init_samekit(
                &paths,
                InitOptions {
                    remote,
                    active_profiles,
                    default_profile,
                    harnesses: enabled_harnesses,
                    machine_name,
                },
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
            } else {
                println!(
                    "{} Initialized SameKit for '{}' (profiles: {}, default: {})",
                    "ok".green().bold(),
                    cfg.machine_name,
                    cfg.active_profiles.join(", "),
                    cfg.default_profile
                );
                println!("  Store: {}", paths.store_dir.display());
            }
        }

        Commands::Import {
            profile,
            only,
            dry_run,
        } => {
            let only_kind = match only {
                Some(raw) => Some(raw.parse::<ItemKind>()?),
                None => None,
            };
            let report = import_from_harnesses(
                &paths,
                secrets.as_ref(),
                profile.as_deref(),
                only_kind,
                dry_run,
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let prefix = if dry_run { "[dry-run] " } else { "" };
                println!(
                    "{}{} Imported {} item(s) into profile '{}'",
                    prefix,
                    "ok".green().bold(),
                    report.imported.len(),
                    report.profile
                );
                for item in &report.imported {
                    println!("  + {item}");
                }
                if !report.extracted_secrets.is_empty() {
                    println!(
                        "  Extracted {} secret(s) to local Keychain: {}",
                        report.extracted_secrets.len(),
                        report.extracted_secrets.join(", ")
                    );
                }
                if !report.skipped_existing.is_empty() {
                    println!(
                        "  Skipped {} item(s) already in store",
                        report.skipped_existing.len()
                    );
                }
            }
        }

        Commands::Sync { dry_run, no_git } => {
            let report = run_sync(&paths, secrets.as_ref(), dry_run, !no_git)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let prefix = if dry_run { "[dry-run] " } else { "" };
                if report.actions.is_empty() && report.conflicts.is_empty() {
                    println!(
                        "{}{} Everything is up to date.",
                        prefix,
                        "ok".green().bold()
                    );
                } else {
                    println!(
                        "{}{} Sync finished: {} action(s), {} conflict(s)",
                        prefix,
                        if report.conflicts.is_empty() {
                            "ok".green().bold().to_string()
                        } else {
                            "!".yellow().bold().to_string()
                        },
                        report.actions.len(),
                        report.conflicts.len()
                    );
                    for a in &report.actions {
                        println!("  [{}] {} ({}) - {}", a.action, a.item, a.profile, a.detail);
                    }
                }
                for c in &report.conflicts {
                    let sources: Vec<&str> = c.sides.iter().map(|s| s.source.as_str()).collect();
                    println!(
                        "  {} Conflict on {} (diverged: {}). Run `samekit resolve {} --pick <source>`",
                        "CONFLICT".red().bold(),
                        c.item,
                        sources.join(", "),
                        c.item
                    );
                }
                for m in &report.missing_secrets {
                    println!(
                        "  {} MCP '{}' needs local secret '{}'. Run `samekit secret set {} <value>`",
                        "SECRET".yellow().bold(),
                        m.server,
                        m.secret_name,
                        m.secret_name
                    );
                }
                for o in &report.oauth_reminders {
                    println!(
                        "  {} MCP '{}' synced to {} ({}). Authenticate inside {}.",
                        "OAUTH".cyan().bold(),
                        o.server,
                        o.harness.display_name(),
                        o.url,
                        o.harness.display_name()
                    );
                }
                for w in &report.warnings {
                    println!("  {} {w}", "WARN".yellow().bold());
                }
            }
        }

        Commands::Status => {
            let report = build_status(&paths, secrets.as_ref())?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "{} ({}) | status: {}",
                    "SameKit".bold(),
                    report.machine_name,
                    report.last_sync_status
                );
                println!(
                    "  Profiles: {} (default for new items: {})",
                    report.active_profiles.join(", "),
                    report.default_profile
                );
                if let Some(remote) = &report.git_remote {
                    println!("  Git remote: {remote}");
                }
                println!("\nHarnesses:");
                for h in &report.harnesses {
                    let tag = if h.enabled {
                        "active".green().to_string()
                    } else if h.detected {
                        "detected".yellow().to_string()
                    } else {
                        "not installed".dimmed().to_string()
                    };
                    println!(
                        "  {:<12} [{}] skills: {}, rules: {}, mcps: {}",
                        h.display_name, tag, h.skill_count, h.rule_count, h.mcp_count
                    );
                }
                println!("\nProfiles:");
                for p in &report.profiles {
                    let marker = if p.active { "*" } else { " " };
                    let mode = if p.local_only { "local" } else { "git" };
                    let def = if p.is_default { ", default" } else { "" };
                    println!(
                        "  {} {} ({}{}) -> {} skill(s), {} rule(s), {} mcp(s)",
                        marker,
                        p.name,
                        mode,
                        def,
                        p.skills.len(),
                        p.rules.len(),
                        p.mcps.len()
                    );
                }
                if !report.conflicts.is_empty() {
                    println!("\nConflicts ({}):", report.conflicts.len());
                    for c in &report.conflicts {
                        println!("  - {} (profile: {})", c.item, c.profile);
                    }
                }
                if !report.missing_secrets.is_empty() {
                    println!(
                        "\nMissing local secrets ({}):",
                        report.missing_secrets.len()
                    );
                    for m in &report.missing_secrets {
                        println!("  - {} (needed by mcp:{})", m.secret_name, m.server);
                    }
                }
                if !report.oauth_reminders.is_empty() {
                    println!(
                        "\nOAuth sign-in reminders ({}):",
                        report.oauth_reminders.len()
                    );
                    for o in &report.oauth_reminders {
                        println!(
                            "  - mcp:{} in {} ({})",
                            o.server,
                            o.harness.display_name(),
                            o.url
                        );
                    }
                }
                if !report.ignored_items.is_empty() {
                    println!(
                        "\nIgnored on this machine ({}):",
                        report.ignored_items.len()
                    );
                    for item in &report.ignored_items {
                        println!("  - {item}");
                    }
                }
            }
        }

        Commands::Handoff {
            stdout,
            no_clipboard,
        } => {
            run_handoff(&paths, secrets.as_ref(), stdout, no_clipboard, cli.json)?;
        }

        Commands::Watch {
            interval_secs,
            no_git,
        } => {
            run_watch(&paths, secrets.as_ref(), interval_secs, !no_git, cli.json)?;
        }

        Commands::Profile { action } => match action {
            ProfileCommands::List => {
                let machine = load_machine_config(&paths.machine_config)?;
                let store_cfg = load_store_config(&paths.store_config_path())?;
                let summaries = store::summarize_profiles(&paths, &store_cfg.profiles, &machine)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&summaries)?);
                } else {
                    for p in summaries {
                        let status = if p.active { "active" } else { "inactive" };
                        let mode = if p.local_only { "local" } else { "git" };
                        let def = if p.is_default { ", default" } else { "" };
                        println!(
                            "  {:<12} ({}, {}{}) - {} skill(s), {} rule(s), {} mcp(s)",
                            p.name,
                            status,
                            mode,
                            def,
                            p.skills.len(),
                            p.rules.len(),
                            p.mcps.len()
                        );
                    }
                }
            }
            ProfileCommands::Set { profiles } => {
                let mut machine = load_machine_config(&paths.machine_config)?;
                let mut store_cfg = load_store_config(&paths.store_config_path())?;
                for p in &profiles {
                    if !store_cfg.profiles.contains(p) {
                        store_cfg.profiles.push(p.clone());
                    }
                    store::ensure_profile_dirs(&paths, p, machine.is_local_only(p))?;
                }
                save_store_config(&paths.store_config_path(), &store_cfg)?;
                machine.active_profiles = profiles;
                save_machine_config(&paths.machine_config, &machine)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&machine)?);
                } else {
                    println!(
                        "{} Active profiles set to: {}",
                        "ok".green().bold(),
                        machine.active_profiles.join(", ")
                    );
                }
            }
            ProfileCommands::Default { profile } => {
                let mut machine = load_machine_config(&paths.machine_config)?;
                let mut store_cfg = load_store_config(&paths.store_config_path())?;
                if !store_cfg.profiles.contains(&profile) {
                    store_cfg.profiles.push(profile.clone());
                    save_store_config(&paths.store_config_path(), &store_cfg)?;
                }
                store::ensure_profile_dirs(&paths, &profile, machine.is_local_only(&profile))?;
                machine.default_profile = profile.clone();
                save_machine_config(&paths.machine_config, &machine)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&machine)?);
                } else {
                    println!(
                        "{} Default profile for new items set to '{}'",
                        "ok".green().bold(),
                        profile
                    );
                }
            }
            ProfileCommands::Mode { profile, mode } => {
                let local_only = match mode.trim().to_ascii_lowercase().as_str() {
                    "local" | "local-only" => true,
                    "git" | "shared" | "sync" => false,
                    other => {
                        anyhow::bail!("Unknown mode '{other}'. Expected 'local' or 'git'.")
                    }
                };
                let migrated = set_profile_mode(&paths, &profile, local_only)?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "profile": profile,
                            "local_only": local_only,
                            "migrated_items": migrated
                        })
                    );
                } else {
                    let label = if local_only {
                        "local-only (stays on this Mac)"
                    } else {
                        "Git-synced (shared across Macs)"
                    };
                    println!(
                        "{} Profile '{}' is now {} ({} item(s) migrated)",
                        "ok".green().bold(),
                        profile,
                        label,
                        migrated
                    );
                }
            }
        },

        Commands::MoveAll {
            kind,
            target_profile,
        } => {
            let item_kind: ItemKind = kind.parse()?;
            let moved = move_all_kind_to_profile(&paths, item_kind, &target_profile)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "kind": item_kind.as_str(),
                        "target_profile": target_profile,
                        "moved": moved
                    })
                );
            } else {
                println!(
                    "{} Moved {} {}(s) to '{}'",
                    "ok".green().bold(),
                    moved.len(),
                    item_kind.as_str(),
                    target_profile
                );
            }
        }

        Commands::Move {
            item,
            target_profile,
        } => {
            let key: ItemKey = item.parse()?;
            let (from, to) = move_item_profile(&paths, &key, &target_profile)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "item": key.canonical_id(), "from": from, "to": to })
                );
            } else {
                println!(
                    "{} Moved {} from '{}' to '{}'",
                    "ok".green().bold(),
                    key,
                    from,
                    to
                );
            }
        }

        Commands::Resolve { item, pick } => {
            let key: ItemKey = item.parse()?;
            resolve_conflict(&paths, secrets.as_ref(), &key, &pick)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "resolved": key.canonical_id(), "winner": pick })
                );
            } else {
                println!(
                    "{} Resolved conflict on {} using '{}'",
                    "ok".green().bold(),
                    key,
                    pick
                );
            }
        }

        Commands::Secret { action } => match action {
            SecretCommands::Set { name, value } => {
                let val = match value {
                    Some(v) => v,
                    None => {
                        let mut buf = String::new();
                        std::io::stdin().read_line(&mut buf)?;
                        buf.trim_end_matches(&['\r', '\n'][..]).to_string()
                    }
                };
                secrets.set(&name, &val)?;
                if cli.json {
                    println!("{}", serde_json::json!({ "stored": name }));
                } else {
                    println!("{} Stored secret '{}'", "ok".green().bold(), name);
                }
            }
            SecretCommands::List => {
                let names = secrets.list_names()?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&names)?);
                } else if names.is_empty() {
                    println!("No secrets stored on this machine.");
                } else {
                    for n in names {
                        println!("  - {n}");
                    }
                }
            }
            SecretCommands::Delete { name } => {
                let removed = secrets.delete(&name)?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({ "deleted": name, "found": removed })
                    );
                } else if removed {
                    println!("{} Deleted secret '{}'", "ok".green().bold(), name);
                } else {
                    println!("Secret '{}' was not found.", name);
                }
            }
        },

        Commands::AckOauth { harness, server } => {
            let h: Harness = harness.parse()?;
            let mut state = load_state(&paths.state_file)?;
            let removed = state.ack_oauth(h, &server);
            save_state(&paths.state_file, &state)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "acknowledged": removed, "harness": h, "server": server })
                );
            } else if removed {
                println!(
                    "{} Dismissed OAuth reminder for '{}' in {}",
                    "ok".green().bold(),
                    server,
                    h.display_name()
                );
            } else {
                println!(
                    "No pending OAuth reminder for '{}' in {}.",
                    server,
                    h.display_name()
                );
            }
        }

        Commands::Ignore { action } => match action {
            IgnoreCommands::Add { item } => {
                let key: ItemKey = item.parse()?;
                let id = key.canonical_id();
                let mut machine = load_machine_config(&paths.machine_config)?;
                if !machine.ignored_items.contains(&id) {
                    machine.ignored_items.push(id.clone());
                    machine.ignored_items.sort();
                    save_machine_config(&paths.machine_config, &machine)?;
                }
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&machine.ignored_items)?);
                } else {
                    println!("{} Ignoring '{}' on this machine", "ok".green().bold(), id);
                }
            }
            IgnoreCommands::Remove { item } => {
                let key: ItemKey = item.parse()?;
                let id = key.canonical_id();
                let mut machine = load_machine_config(&paths.machine_config)?;
                let before = machine.ignored_items.len();
                machine.ignored_items.retain(|i| i != &id);
                let removed = machine.ignored_items.len() < before;
                if removed {
                    save_machine_config(&paths.machine_config, &machine)?;
                }
                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({ "removed": removed, "item": id, "ignored_items": machine.ignored_items })
                    );
                } else if removed {
                    println!("{} Removed '{}' from ignore list", "ok".green().bold(), id);
                } else {
                    println!("'{}' was not in this machine's ignore list.", id);
                }
            }
            IgnoreCommands::List => {
                let machine = load_machine_config(&paths.machine_config)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&machine.ignored_items)?);
                } else if machine.ignored_items.is_empty() {
                    println!("No ignored items on this machine.");
                } else {
                    for i in &machine.ignored_items {
                        println!("  - {i}");
                    }
                }
            }
        },

        Commands::Harness { action } => match action {
            HarnessCommands::Set { harnesses } => {
                let parsed: Vec<Harness> = harnesses
                    .iter()
                    .map(|s| s.parse::<Harness>())
                    .collect::<Result<Vec<_>>>()?;
                let mut machine = load_machine_config(&paths.machine_config)?;
                machine.enabled_harnesses = parsed;
                save_machine_config(&paths.machine_config, &machine)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&machine)?);
                } else {
                    let names: Vec<&str> =
                        machine.enabled_harnesses.iter().map(|h| h.id()).collect();
                    println!(
                        "{} Enabled harnesses set to: {}",
                        "ok".green().bold(),
                        names.join(", ")
                    );
                }
            }
            HarnessCommands::Auto => {
                let mut machine = load_machine_config(&paths.machine_config)?;
                machine.enabled_harnesses.clear();
                save_machine_config(&paths.machine_config, &machine)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&machine)?);
                } else {
                    println!("{} Reset harnesses to auto-detection", "ok".green().bold());
                }
            }
        },

        Commands::Connect {
            mut remote,
            repo_name,
            work,
            personal,
            login,
            mut use_global_gh,
            check,
        } => {
            if check {
                let auth = detect_gh_auth(&paths.gh_auth_dir);
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&auth)?);
                } else if auth.authenticated {
                    println!(
                        "{} Signed in for SameKit as @{} on github.com (isolated in ~/.samekit/gh-auth)",
                        "ok".green().bold(),
                        auth.username.unwrap_or_default()
                    );
                } else if auth.gh_installed {
                    println!("Not signed in to SameKit's isolated GitHub.com auth yet. Run `samekit connect` to sign in.");
                    if let Some(global_u) = auth.global_github_username {
                        println!(
                            "  (Detected global gh account @{global_u} on github.com; SameKit will not use it unless you confirm.)"
                        );
                    }
                } else {
                    println!("GitHub CLI (`gh`) not installed. Pass `--remote <url>` to connect.");
                }
            } else {
                let is_tty = std::io::stdin().is_terminal() && !cli.json;

                // Step 1: On a brand-new computer, ask Personal vs Work preset.
                let mut use_work_preset = work;
                if !paths.machine_config.is_file() && !work && !personal && is_tty {
                    println!("First-time setup on this computer. Choose your profile preset:");
                    println!("  [1] Personal computer (shared + personal, default: shared)");
                    println!("  [2] Work computer (shared + work, new items stay local in work)");
                    print!("Choose [1/2] (default 1): ");
                    let _ = std::io::stdout().flush();
                    let mut input = String::new();
                    if std::io::stdin().read_line(&mut input).is_ok() {
                        let choice = input.trim().to_ascii_lowercase();
                        if choice == "2" || choice == "work" || choice == "w" {
                            use_work_preset = true;
                        }
                    }
                }

                // Step 2: Never silently grab a corporate/global `gh` login.
                // Always verify or ask which GitHub.com account should hold your personal sync repo.
                if remote.is_none() {
                    if login {
                        if paths.gh_auth_dir.exists() {
                            let _ = std::fs::remove_dir_all(&paths.gh_auth_dir);
                        }
                        let user = run_isolated_gh_login(&paths.gh_auth_dir)?;
                        println!(
                            "{} Signed in for SameKit as @{} on github.com",
                            "ok".green().bold(),
                            user
                        );
                    } else if !use_global_gh {
                        let auth = detect_gh_auth(&paths.gh_auth_dir);
                        if !auth.authenticated && is_tty {
                            println!();
                            println!("Choose which GitHub account should store your private SameKit sync repo:");
                            println!("  (SameKit stores its login isolated in ~/.samekit/gh-auth so your work git/gh stay untouched.)");
                            println!();
                            if auth.gh_installed {
                                println!("  [1] Sign in to your personal GitHub.com account in browser (recommended)");
                                if let Some(ref global_u) = auth.global_github_username {
                                    println!(
                                        "  [2] Reuse existing global gh account on github.com (@{global_u})"
                                    );
                                    println!("  [3] Paste a private Git repo URL (SSH or HTTPS)");
                                    print!("Choose [1/2/3] (default 1): ");
                                } else {
                                    println!("  [2] Paste a private Git repo URL (SSH or HTTPS)");
                                    print!("Choose [1/2] (default 1): ");
                                }
                                let _ = std::io::stdout().flush();
                                let mut choice_buf = String::new();
                                let _ = std::io::stdin().read_line(&mut choice_buf);
                                let choice = choice_buf.trim();
                                let has_global = auth.global_github_username.is_some();

                                if has_global && choice == "2" {
                                    use_global_gh = true;
                                } else if (has_global && choice == "3")
                                    || (!has_global && choice == "2")
                                {
                                    print!("Private Git repo URL: ");
                                    let _ = std::io::stdout().flush();
                                    let mut url_buf = String::new();
                                    let _ = std::io::stdin().read_line(&mut url_buf);
                                    let trimmed = url_buf.trim().to_string();
                                    if trimmed.is_empty() {
                                        anyhow::bail!("Git repo URL cannot be empty.");
                                    }
                                    remote = Some(trimmed);
                                } else {
                                    let user = run_isolated_gh_login(&paths.gh_auth_dir)?;
                                    println!(
                                        "{} Signed in for SameKit as @{} on github.com",
                                        "ok".green().bold(),
                                        user
                                    );
                                }
                            } else {
                                println!("GitHub CLI (`gh`) is not installed. Paste any private Git repo URL:");
                                print!("Private Git repo URL: ");
                                let _ = std::io::stdout().flush();
                                let mut url_buf = String::new();
                                let _ = std::io::stdin().read_line(&mut url_buf);
                                let trimmed = url_buf.trim().to_string();
                                if trimmed.is_empty() {
                                    anyhow::bail!("Git repo URL cannot be empty.");
                                }
                                remote = Some(trimmed);
                            }
                        }
                    }
                }

                let was_uninitialized = !paths.machine_config.is_file();
                let report = connect_git_remote(
                    &paths,
                    secrets.as_ref(),
                    ConnectOptions {
                        remote,
                        repo_name,
                        default_work_preset: use_work_preset,
                        use_global_gh,
                    },
                )?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    if was_uninitialized {
                        let preset_desc = if use_work_preset {
                            "work (profiles: shared, work; default: work)"
                        } else {
                            "personal (profiles: shared, personal; default: shared)"
                        };
                        println!(
                            "{} Initialized SameKit as {}",
                            "ok".green().bold(),
                            preset_desc
                        );
                    }
                    let verb = if report.created_repo {
                        "Created private repo and connected"
                    } else {
                        "Connected"
                    };
                    println!("{} {} {}", "ok".green().bold(), verb, report.remote_url);
                    if !report.auto_enabled_git_profiles.is_empty() {
                        println!(
                            "  Auto-enabled Git sync for existing remote profile(s): {}",
                            report.auto_enabled_git_profiles.join(", ")
                        );
                    }
                }
            }
        }

        Commands::Disconnect { logout } => {
            disconnect_git_remote(&paths, logout)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "disconnected": true, "logged_out": logout })
                );
            } else if logout {
                println!(
                    "{} Disconnected Git remote and signed out of SameKit's isolated GitHub login.",
                    "ok".green().bold()
                );
            } else {
                println!("{} Disconnected Git remote.", "ok".green().bold());
            }
        }
    }

    Ok(())
}

fn run_handoff(
    paths: &SameKitPaths,
    secrets: &dyn samekit::secrets::SecretStore,
    stdout: bool,
    no_clipboard: bool,
    json: bool,
) -> Result<()> {
    // Scrub the exact values SameKit keeps in the Keychain, on top of the pattern-based redaction.
    let known_secrets = secrets
        .list_names()
        .unwrap_or_default()
        .iter()
        .filter_map(|name| secrets.get(name).ok().flatten())
        .collect();
    let report = build_handoff(&HandoffOptions {
        cwd: std::env::current_dir()?,
        home: paths.home.clone(),
        write_file: !stdout,
        clipboard: !no_clipboard,
        known_secrets,
        // Respect `samekit harness set`; an empty list (auto-detect) reads every harness.
        harnesses: load_machine_config(&paths.machine_config)
            .map(|m| m.enabled_harnesses)
            .unwrap_or_default(),
    })?;

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if stdout {
        print!("{}", report.markdown);
        return Ok(());
    }

    let ok = "ok".green().bold().to_string();
    let warn = "!".yellow().bold().to_string();
    match (&report.session, &report.fallback_reason) {
        (Some(s), _) => {
            let context = s
                .context_tokens
                .map(|t| format!(", ~{}k context tokens", t.div_ceil(1000)))
                .unwrap_or_default();
            let title = s
                .title
                .as_deref()
                .map(|t| format!(" \"{t}\""))
                .unwrap_or_default();
            println!(
                "{ok} Found {} session {}{title} ({}{context})",
                s.harness_name,
                short_id(&s.session_id),
                ago(s.modified)
            );
        }
        (None, reason) => println!(
            "{warn} {}; wrote a git-only handoff",
            capitalize(reason.as_deref().unwrap_or("no harness session found"))
        ),
    }
    let project = samekit::handoff::render::tilde(&report.project, &paths.home);
    let git = if report.is_git_repo {
        format!(
            " (branch {}, {} uncommitted)",
            report.branch.as_deref().unwrap_or("unknown"),
            report.uncommitted
        )
    } else {
        " (not a git repo)".to_string()
    };
    println!("{ok} Project: {project}{git}");
    if let Some(path) = &report.handoff_path {
        let shown = path.strip_prefix(&report.project).unwrap_or(path);
        let redacted = match report.redactions {
            0 => String::new(),
            1 => ", 1 value redacted".to_string(),
            n => format!(", {n} values redacted"),
        };
        println!(
            "{ok} Wrote {} (~{} tokens{redacted})",
            shown.display(),
            report.tokens_estimate
        );
    }
    if report.git_exclude_added {
        println!("{ok} Added .samekit/ to .git/info/exclude so handoffs stay out of commits");
    }
    if !report.parser_warnings.is_empty() {
        println!(
            "{warn} Parser skipped unknown entries: {}",
            report.parser_warnings.join("; ")
        );
    }
    match &report.clipboard {
        Clipboard::Copied { .. } => {
            println!("{ok} Resume prompt copied. Paste it into your next harness.")
        }
        Clipboard::Skipped => {}
        Clipboard::Unavailable | Clipboard::Failed { .. } => {
            println!("{warn} Couldn't copy to the clipboard. Resume prompt:");
            println!("  {}", report.resume_prompt);
        }
    }
    Ok(())
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// `5 min ago`, `3 h ago`, `2 days ago`.
fn ago(unix_secs: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let secs = now.saturating_sub(unix_secs);
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => match secs / 86_400 {
            1 => "1 day ago".to_string(),
            n => format!("{n} days ago"),
        },
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
