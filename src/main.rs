use anyhow::Result;
use clap::{Parser, Subcommand};
use owo_colors::OwoColorize;
use samekit::config::{
    load_machine_config, load_store_config, save_machine_config, save_store_config, SameKitPaths,
};
use samekit::git::{detect_gh_auth, run_isolated_gh_login};
use samekit::handoff::limits::{limit_warnings, Thresholds};
use samekit::handoff::output::Clipboard;
use samekit::handoff::{
    build_handoff, check_harnesses, current_sessions, list_sessions, HandoffOptions, Selection,
};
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
        /// List recent sessions across all harnesses and projects
        #[arg(long, conflicts_with_all = ["stdout", "no_clipboard", "session", "check"])]
        list: bool,
        /// Only consider sessions from this harness (claude, codex, antigravity, grok)
        #[arg(long, value_name = "HARNESS")]
        from: Option<Harness>,
        /// Hand off this exact session: an id or a unique prefix from --list. Works for older
        /// sessions and for projects that moved folders
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Check that each harness's newest session still parses (run after harness updates)
        #[arg(long, conflicts_with_all = ["stdout", "no_clipboard", "session", "from"])]
        check: bool,
        /// How many sessions --list shows
        #[arg(long, default_value_t = 10, requires = "list")]
        limit: usize,
        /// Show sessions close to their context window or rate limit (used by the menu bar)
        #[arg(long, conflicts_with_all = ["stdout", "no_clipboard", "session", "check", "list", "from"])]
        warnings: bool,
    },

    /// Suggest the model, effort and context that fit the work in front of you (suggestions only)
    Optimize {
        /// What you're about to do, e.g. "write unit tests for the upload client"
        task: Option<String>,
        /// List the models each tool lets you pick, light to heavy, and where that came from
        #[arg(long, conflicts_with = "task")]
        models: bool,
        /// Show the signals behind the suggestion
        #[arg(long)]
        why: bool,
        /// Look at this session (full id or unique prefix) instead of the newest one here
        #[arg(long, value_name = "ID", conflicts_with = "task")]
        session: Option<String>,
        /// Don't copy the command or sentence to the clipboard
        #[arg(long)]
        no_clipboard: bool,
        /// Suggestions for every session active in the last 2 hours (for the menu bar)
        #[arg(long, conflicts_with_all = ["task", "models", "session"])]
        live: bool,
        /// With --live: how far back a session counts as active
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..=168), requires = "live")]
        hours: u64,
        /// Ask Antigravity for its model list again instead of using today's cached one
        #[arg(long)]
        refresh: bool,
        #[command(subcommand)]
        action: Option<OptimizeCommands>,
    },

    /// Print the optimize segment for a tool's status line (the tool runs this; reads its JSON on stdin)
    Statusline {
        /// The tool whose status line runs this (claude or antigravity)
        #[arg(long, default_value = "claude")]
        tool: Harness,
    },

    /// Show where your AI subscriptions' tokens went, by task type, tool and model (local logs, no LLM)
    Usage {
        /// How many days back to look
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=365))]
        days: u64,
        /// Only sessions started in this folder or below it
        #[arg(long, value_name = "DIR")]
        project: Option<PathBuf>,
        /// Only this harness (claude, codex, antigravity, grok)
        #[arg(long, value_name = "HARNESS")]
        tool: Option<Harness>,
        /// Split tokens into input, cache writes, cache reads and output
        #[arg(long)]
        detail: bool,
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
enum OptimizeCommands {
    /// Show suggestions in the tool's own status line (Claude Code, Antigravity CLI)
    Statusline {
        #[arg(value_enum)]
        state: Toggle,
        /// Which tool's status line (claude or antigravity)
        #[arg(long, default_value = "claude")]
        tool: Harness,
    },
    /// Keep Claude Code's setup for a project matched to how you work there (opt-in)
    Autopilot {
        #[arg(value_enum)]
        action: AutopilotAction,
        /// The project (defaults to the one around the current folder)
        #[arg(long, value_name = "DIR")]
        project: Option<PathBuf>,
        /// With on or run: show what it would change without changing anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Show what samekit has learned from your choices and results
    Learned {
        /// Count warning signs again now instead of using the last count
        #[arg(long)]
        refresh: bool,
        /// Forget everything learned on this machine
        #[arg(long, conflicts_with = "refresh")]
        reset: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum AutopilotAction {
    /// Turn it on for the project and set things up from its history
    On,
    /// Turn it off and undo every change it made
    Off,
    /// Show the current setup and what's waiting on more history
    Status,
    /// Re-tune now instead of waiting for the background pass
    Run,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Toggle {
    On,
    Off,
    Status,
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
    /// Choose which harnesses `samekit handoff` reads sessions from (separate from sync).
    /// With no arguments, shows the current choice
    Handoff {
        /// Harnesses to hand off from, e.g. `claude codex`
        #[arg(conflicts_with = "all")]
        harnesses: Vec<String>,
        /// Hand off from every harness with sessions on this machine (the default)
        #[arg(long)]
        all: bool,
    },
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
            list,
            from,
            session,
            check,
            limit,
            warnings,
        } => {
            let machine = load_machine_config(&paths.machine_config).ok();
            // `samekit harness handoff` decides which harnesses to read; empty means all.
            let harnesses = machine
                .as_ref()
                .map(|m| m.handoff_harnesses.clone())
                .unwrap_or_default();
            let select = Selection {
                from,
                session,
                exclude: current_sessions(|name| std::env::var(name).ok()),
            };
            if warnings {
                let defaults = Thresholds::default();
                let thresholds = Thresholds {
                    context: machine
                        .as_ref()
                        .and_then(|m| m.handoff_context_warn_percent)
                        .unwrap_or(defaults.context),
                    rate_limit: machine
                        .as_ref()
                        .and_then(|m| m.handoff_rate_limit_warn_percent)
                        .unwrap_or(defaults.rate_limit),
                };
                run_handoff_warnings(&paths, &harnesses, thresholds, cli.json)?;
            } else if list {
                run_handoff_list(&paths, &harnesses, &select, limit, cli.json)?;
            } else if check {
                run_handoff_check(&paths, &harnesses, cli.json)?;
            } else {
                run_handoff(
                    &paths,
                    secrets.as_ref(),
                    harnesses,
                    select,
                    stdout,
                    no_clipboard,
                    cli.json,
                )?;
            }
        }

        Commands::Optimize {
            task,
            models,
            why,
            session,
            no_clipboard,
            live,
            hours,
            refresh,
            action,
        } => {
            use samekit::optimize::{models as m, statusline as sl, suggest as sg};
            if let Some(OptimizeCommands::Autopilot {
                action: ap,
                project,
                dry_run,
            }) = action
            {
                return autopilot_command(&paths, ap, project, dry_run, cli.json);
            }
            if let Some(OptimizeCommands::Learned { refresh, reset }) = action {
                use samekit::optimize::learn;
                if reset {
                    let p = learn::path(&paths.home);
                    if p.exists() {
                        std::fs::remove_file(&p)?;
                    }
                    println!("Forgot everything optimize had learned on this machine.");
                    return Ok(());
                }
                let harnesses = load_machine_config(&paths.machine_config)
                    .map(|c| c.handoff_harnesses)
                    .unwrap_or_default();
                let mut h = learn::History::load(&paths.home);
                if refresh || h.signs_stale(learn::now()) {
                    h.signs = learn::gather_signs(&paths.home, &harnesses);
                    h.signs_at = learn::now();
                    h.save(&paths.home)?;
                }
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&h)?);
                } else {
                    print!("{}", learn::render(&h));
                }
                return Ok(());
            }
            if let Some(OptimizeCommands::Statusline { state, tool }) = action {
                let path = sl::settings_path(&paths.home, tool)?;
                let name = tool.display_name();
                let setup = match state {
                    Toggle::On => sl::enable(&paths, tool, &std::env::current_exe()?)?,
                    Toggle::Off => sl::disable(&paths, tool)?,
                    Toggle::Status => sl::status(&paths, tool)?,
                };
                let msg = match (state, setup) {
                    (Toggle::On, sl::Setup::On { wrapped: true }) => format!(
                        "{name}'s status line now ends with samekit's suggestion, after your own status line. Changed {}; the old file is in {}.",
                        path.display(),
                        paths.backups_dir.display()
                    ),
                    (Toggle::On, _) => format!(
                        "{name}'s status line now shows samekit's suggestion. Changed {}.",
                        path.display()
                    ),
                    (_, sl::Setup::On { .. }) => {
                        format!("On: {name}'s status line shows samekit's suggestion.")
                    }
                    (Toggle::Off, sl::Setup::Off) => format!(
                        "Off: {name}'s status line is back to what it was before samekit."
                    ),
                    (_, sl::Setup::Off) => format!("Off for {name}."),
                    (_, sl::Setup::Replaced) => format!(
                        "{name}'s status line was changed since samekit set it up, so samekit left it alone."
                    ),
                };
                println!("{msg}");
                return Ok(());
            }
            if live {
                let harnesses = load_machine_config(&paths.machine_config)
                    .map(|c| c.handoff_harnesses)
                    .unwrap_or_default();
                let sessions = samekit::handoff::live_sessions(
                    &paths.home,
                    &harnesses,
                    std::time::Duration::from_secs(hours * 60 * 60),
                    12,
                );
                let agy = sessions
                    .iter()
                    .any(|(_, d)| d.harness == Harness::Antigravity);
                let tools = m::assemble(&m::gather_with(&paths.home, refresh, agy));
                let mut history = samekit::optimize::learn::load_fresh(&paths.home, &harnesses);
                let t3 = samekit::handoff::t3::T3Index::load(&paths.home);
                let out: Vec<sg::LiveSuggestion> = sessions
                    .iter()
                    .filter_map(|(sref, d)| {
                        let tool = tools.iter().find(|t| t.harness == d.harness)?;
                        let s = sg::suggest_with(d, tool, Some(&history));
                        samekit::optimize::learn::note(&paths.home, &mut history, d, s.as_ref());
                        let mut s = s?;
                        if let Some(t) = t3.get(d.harness, &d.session_id).filter(|t| t.runs_now(d))
                        {
                            sg::in_t3(&mut s, &t.title);
                        }
                        let project = d
                            .launch_dir
                            .as_deref()
                            .or(sref.hint_dir.as_deref())
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned());
                        sg::live(d, s, project, sref.modified)
                    })
                    .collect();
                // Autopilot's background re-tune, for projects not tuned in a while.
                for project in samekit::optimize::autopilot::due(&paths) {
                    let _ = samekit::optimize::autopilot::tune(
                        &paths, &project, &tools, &history, false,
                    );
                }
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&out)?);
                } else if out.is_empty() {
                    println!("No suggestions for sessions active in the last {hours} hour(s).");
                } else {
                    for l in &out {
                        let s = &l.suggestion;
                        println!(
                            "{} · {} · {}",
                            l.project.as_deref().unwrap_or("?"),
                            s.harness_name,
                            s.headline
                        );
                    }
                }
                return Ok(());
            }
            if models {
                let tools = m::assemble(&m::gather(&paths.home, refresh));
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&tools)?);
                } else {
                    print!("{}", m::render(&tools));
                }
                return Ok(());
            }
            if let Some(text) = task {
                let tools = m::assemble(&m::gather(&paths.home, refresh));
                let Some((kind, picks)) = sg::for_text(&text, &tools) else {
                    println!("Couldn't tell what kind of task that is. Try a few more words.");
                    return Ok(());
                };
                if cli.json {
                    let picks: Vec<_> = picks
                        .iter()
                        .map(|(tool, p)| serde_json::json!({"tool": tool, "pick": p}))
                        .collect();
                    let out = serde_json::json!({"task": kind, "task_label": kind.label(), "picks": picks});
                    println!("{}", serde_json::to_string_pretty(&out)?);
                } else {
                    for (i, (tool, p)) in picks.iter().enumerate() {
                        let note = if p.best_available {
                            " (closest you have)"
                        } else {
                            ""
                        };
                        if i == 0 {
                            println!("{} → {} in {tool}{note}", kind.label(), p.label());
                        } else {
                            println!("  Also: {} in {tool}{note}", p.label());
                        }
                    }
                }
                return Ok(());
            }
            let machine = load_machine_config(&paths.machine_config).ok();
            let harnesses = machine
                .as_ref()
                .map(|c| c.handoff_harnesses.clone())
                .unwrap_or_default();
            let cwd = std::env::current_dir()?;
            let Some((_, digest)) =
                samekit::handoff::session_for(&paths.home, &cwd, &harnesses, session.as_deref())?
            else {
                println!(
                    "No session found for this folder in the last 7 days. Run it in a project folder, or pass --session <id> (see `samekit handoff --list`)."
                );
                return Ok(());
            };
            let gathered =
                m::gather_with(&paths.home, refresh, digest.harness == Harness::Antigravity);
            let tools = m::assemble(&gathered);
            let Some(tool) = tools.iter().find(|t| t.harness == digest.harness) else {
                println!(
                    "{} isn't covered by optimize yet.",
                    digest.harness.display_name()
                );
                return Ok(());
            };
            let mut history = samekit::optimize::learn::load_fresh(&paths.home, &harnesses);
            let s = sg::suggest_with(&digest, tool, Some(&history));
            samekit::optimize::learn::note(&paths.home, &mut history, &digest, s.as_ref());
            let Some(mut s) = s else {
                println!(
                    "The recent work in this {} session is too short or too mixed to name one task. Try again after a few more responses.",
                    digest.harness.display_name()
                );
                return Ok(());
            };
            if let Some(t) = samekit::handoff::t3::T3Index::load(&paths.home)
                .get(digest.harness, &digest.session_id)
                .filter(|t| t.runs_now(&digest))
            {
                sg::in_t3(&mut s, &t.title);
            }
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&s)?);
                return Ok(());
            }
            let project = digest
                .launch_dir
                .as_deref()
                .unwrap_or(cwd.as_path())
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            print!("{}", sg::render(&s, &project, why));
            if let (Some(text), false) = (&s.copy, no_clipboard) {
                if let samekit::handoff::output::Clipboard::Copied { .. } =
                    samekit::handoff::output::copy_to_clipboard(text)
                {
                    println!("  (copied: {})", text.replace('\n', " then "));
                }
            }
        }

        Commands::Statusline { tool } => {
            use samekit::optimize::{models as m, statusline as sl, suggest as sg};
            use std::io::Read;
            let mut input = String::new();
            let _ = std::io::stdin().read_to_string(&mut input);
            // A status line must never print an error: anything that fails gives no segment.
            let segment = (|| {
                let v: serde_json::Value = serde_json::from_str(&input).ok()?;
                let live = sl::parse_input(&v);
                let mut d = samekit::handoff::session_live(
                    &paths.home,
                    tool,
                    live.session_id.as_deref(),
                    live.transcript.as_deref(),
                )?;
                sl::apply(&mut d, &live);
                let tools = m::assemble(&m::gather_with(
                    &paths.home,
                    false,
                    tool == Harness::Antigravity,
                ));
                let t = tools.iter().find(|t| t.harness == tool)?;
                // Only reads what's learned: counting warning signs is too slow for a
                // status line, so `samekit optimize` and the menu bar keep them current.
                let mut history = samekit::optimize::learn::History::load(&paths.home);
                let s = sg::suggest_with(&d, t, Some(&history));
                samekit::optimize::learn::note(&paths.home, &mut history, &d, s.as_ref());
                sl::segment(&s?)
            })();
            let original = sl::run_original(&paths, tool, &input);
            let out = sl::combine(original.as_deref(), segment.as_deref());
            if !out.is_empty() {
                println!("{out}");
            }
            return Ok(());
        }
        Commands::Usage {
            days,
            project,
            tool,
            detail,
        } => {
            let machine = load_machine_config(&paths.machine_config).ok();
            let harnesses = machine
                .as_ref()
                .map(|m| m.handoff_harnesses.clone())
                .unwrap_or_default();
            let project = project.map(|p| std::fs::canonicalize(&p).unwrap_or(p));
            let report =
                samekit::optimize::usage::collect(&samekit::optimize::usage::UsageOptions {
                    home: paths.home.clone(),
                    harnesses,
                    days,
                    project,
                    tool,
                });
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", samekit::optimize::usage::render(&report, detail));
            }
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
            HarnessCommands::Handoff { harnesses, all } => {
                let mut machine = load_machine_config(&paths.machine_config)?;
                if all || !harnesses.is_empty() {
                    machine.handoff_harnesses = parse_handoff_harnesses(&harnesses)?;
                    save_machine_config(&paths.machine_config, &machine)?;
                }
                if cli.json {
                    let ids: Vec<&str> = machine.handoff_harnesses.iter().map(|h| h.id()).collect();
                    println!("{}", serde_json::json!({ "handoff_harnesses": ids }));
                } else {
                    let shown = if machine.handoff_harnesses.is_empty() {
                        "every harness with sessions on this machine".to_string()
                    } else {
                        machine
                            .handoff_harnesses
                            .iter()
                            .map(|h| h.display_name())
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    let verb = if all || !harnesses.is_empty() {
                        "now hands off"
                    } else {
                        "hands off"
                    };
                    println!(
                        "{} `samekit handoff` {verb} from {shown}",
                        "ok".green().bold()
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
    harnesses: Vec<Harness>,
    select: Selection,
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
        cwd: logical_cwd()?,
        home: paths.home.clone(),
        write_file: !stdout,
        clipboard: !no_clipboard,
        known_secrets,
        // From `samekit harness handoff`; an empty list reads every harness.
        harnesses,
        select,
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
    if let Some(skipped) = &report.skipped_current {
        println!(
            "{ok} Skipped the {} session this runs in ({})",
            skipped.harness_name,
            short_id(&skipped.session_id)
        );
    }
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
        (None, reason) => {
            println!(
                "{warn} {}; wrote a git-only handoff",
                capitalize(reason.as_deref().unwrap_or("no harness session found"))
            );
            println!("  Moved the project, or need an older session? Run `samekit handoff --list`, then --session <id>.");
        }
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

fn run_handoff_list(
    paths: &SameKitPaths,
    harnesses: &[Harness],
    select: &Selection,
    limit: usize,
    json: bool,
) -> Result<()> {
    let rows = list_sessions(&paths.home, harnesses, select, limit);
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No harness sessions in the last 7 days.");
        return Ok(());
    }
    for r in &rows {
        let project = match &r.project {
            Some(_) if r.scratch => "scratch workspace".to_string(),
            Some(p) => {
                let shown = samekit::handoff::render::tilde(p, &paths.home);
                if r.project_exists {
                    shown
                } else {
                    format!("{shown} (folder not found)")
                }
            }
            None => "project unknown".to_string(),
        };
        let mut status = Vec::new();
        if let Some(t) = r.context_tokens {
            status.push(match r.context_limit.filter(|l| *l > 0) {
                Some(l) => format!("{}% context", t * 100 / l),
                None => format!("~{}k context", t.div_ceil(1000)),
            });
        }
        if let Some(p) = r.rate_limit_percent {
            status.push(format!("{p:.0}% of rate limit"));
        }
        if r.current {
            status.push("this session".to_string());
        }
        if r.error.is_some() {
            status.push("unreadable".to_string());
        }
        let status = if status.is_empty() {
            String::new()
        } else {
            format!(" · {}", status.join(", "))
        };
        println!(
            "{:<12} {}  {:<12} {project}{status}",
            r.harness_name,
            short_id(&r.session_id).bold(),
            ago(r.modified)
        );
        if let Some(title) = &r.title {
            println!("{:<12} {:<8}  \"{title}\"", "", "");
        }
    }
    println!();
    println!("Hand off one: samekit handoff --session <id> (run it in the project folder)");
    Ok(())
}

fn run_handoff_check(paths: &SameKitPaths, harnesses: &[Harness], json: bool) -> Result<()> {
    let checks = check_harnesses(&paths.home, harnesses);
    let failed = checks.iter().any(|c| c.status == "error");
    if json {
        println!("{}", serde_json::to_string_pretty(&checks)?);
    } else {
        for c in &checks {
            let mark = match c.status.as_str() {
                "ok" => "ok".green().bold().to_string(),
                "warnings" => " !".yellow().bold().to_string(),
                "error" => "✗".red().bold().to_string(),
                _ => " -".dimmed().to_string(),
            };
            let Some(id) = &c.session_id else {
                let why = if c.status == "turned off" {
                    "turned off (samekit harness handoff)"
                } else {
                    "no sessions in the last 7 days"
                };
                println!("{mark} {:<12} {why}", c.harness_name);
                continue;
            };
            let version = c
                .harness_version
                .as_deref()
                .map(|v| format!(", v{v}"))
                .unwrap_or_default();
            println!(
                "{mark} {:<12} newest of {} session(s): {} ({}{version})",
                c.harness_name,
                c.recent_sessions,
                short_id(id),
                ago(c.modified.unwrap_or(0))
            );
            match &c.error {
                Some(e) => println!("   {:<12} couldn't read it: {e}", ""),
                None => println!(
                    "   {:<12} {} message(s), {} edit(s), {} command(s) read",
                    "", c.user_messages, c.edits, c.commands
                ),
            }
            for w in &c.warnings {
                println!("   {:<12} {w}", "");
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
    Ok(())
}

/// The current folder as the shell names it. `current_dir()` resolves symlinks (on macOS
/// `/var/...` becomes `/private/var/...`), but harness logs record the path the user's shell
/// showed, so `$PWD` is preferred whenever it points at the same folder.
fn logical_cwd() -> Result<PathBuf> {
    let real = std::env::current_dir()?;
    let logical = std::env::var_os("PWD")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .filter(|p| p.canonicalize().ok() == real.canonicalize().ok());
    Ok(logical.unwrap_or(real))
}

fn run_handoff_warnings(
    paths: &SameKitPaths,
    harnesses: &[Harness],
    thresholds: Thresholds,
    json: bool,
) -> Result<()> {
    let warnings = limit_warnings(
        &paths.home,
        harnesses,
        thresholds,
        std::time::SystemTime::now(),
    );
    if json {
        println!("{}", serde_json::to_string_pretty(&warnings)?);
        return Ok(());
    }
    if warnings.is_empty() {
        println!(
            "{} No session is near its context window ({}%) or rate limit ({}%).",
            "ok".green().bold(),
            thresholds.context,
            thresholds.rate_limit
        );
    }
    for w in &warnings {
        println!(
            "{} {}  {}",
            "!".yellow().bold(),
            w.message,
            format!("(session {})", short_id(&w.session_id)).dimmed()
        );
    }
    Ok(())
}

/// Parses `samekit harness handoff` arguments, refusing harnesses without a session reader.
fn parse_handoff_harnesses(names: &[String]) -> Result<Vec<Harness>> {
    let mut out = Vec::new();
    for name in names {
        let h = name.parse::<Harness>()?;
        if h == Harness::Gemini {
            anyhow::bail!("{} handoffs aren't supported yet", h.display_name());
        }
        if !out.contains(&h) {
            out.push(h);
        }
    }
    Ok(out)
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

fn autopilot_command(
    paths: &SameKitPaths,
    action: AutopilotAction,
    project: Option<PathBuf>,
    dry_run: bool,
    json: bool,
) -> Result<()> {
    use samekit::optimize::{autopilot as ap, learn, models as m};
    let root = |dir: PathBuf| -> PathBuf {
        let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        samekit::handoff::project::project_root(&dir, &paths.home).unwrap_or(dir)
    };
    let project = match project {
        Some(p) => Some(root(p)),
        None if action == AutopilotAction::Status => None,
        None => Some(root(std::env::current_dir()?)),
    };
    let print_plan = |p: &ap::Plan, lines: &[String]| {
        for l in lines {
            println!("  - {l}");
        }
        for w in &p.waiting {
            println!("  Waiting: {w}");
        }
        for s in &p.suggestions {
            println!("  Suggestion: {s}");
        }
    };
    match action {
        AutopilotAction::On | AutopilotAction::Run => {
            let project = project.expect("set above");
            let harnesses = load_machine_config(&paths.machine_config)
                .map(|c| c.handoff_harnesses)
                .unwrap_or_default();
            let history = learn::load_fresh(&paths.home, &harnesses);
            let tools = m::assemble(&m::gather_with(&paths.home, false, true));
            let enabled = ap::State::load(paths).projects.contains_key(&project);
            if dry_run {
                let (p, _) = ap::tune(paths, &project, &tools, &history, true)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&p)?);
                    return Ok(());
                }
                println!("Autopilot for {} would:", project.display());
                let mut lines = Vec::new();
                if let Some(w) = &p.searcher {
                    lines.push(format!("send searches to {}: {}.", w.name, w.reason));
                }
                if let Some(w) = &p.default_model {
                    lines.push(format!("start new chats on {}: {}.", w.name, w.reason));
                }
                if lines.is_empty() {
                    lines.push("change nothing yet.".into());
                }
                print_plan(&p, &lines);
                return Ok(());
            }
            if action == AutopilotAction::Run && !enabled {
                anyhow::bail!(
                    "Autopilot is off for {}. Turn it on with `samekit optimize autopilot on`, or preview with `--dry-run`.",
                    project.display()
                );
            }
            if action == AutopilotAction::On && !ap::enable(paths, &project)? {
                println!("Autopilot is already on for {}.", project.display());
            }
            let (p, lines) = ap::tune(paths, &project, &tools, &history, false)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"plan": p, "changes": lines})
                    )?
                );
                return Ok(());
            }
            if action == AutopilotAction::On {
                println!(
                    "Autopilot is on for {}. It re-tunes every 6 hours while the menu bar runs, and `samekit optimize autopilot off` undoes everything.",
                    project.display()
                );
            }
            if lines.is_empty() {
                println!("No changes this time.");
            }
            print_plan(&p, &lines);
            println!("Log: {}", ap::log_path(paths).display());
        }
        AutopilotAction::Off => {
            let project = project.expect("set above");
            match ap::disable(paths, &project)? {
                None => println!("Autopilot wasn't on for {}.", project.display()),
                Some(lines) => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&lines)?);
                        return Ok(());
                    }
                    println!("Autopilot is off for {}.", project.display());
                    for l in lines {
                        println!("  - {l}");
                    }
                }
            }
        }
        AutopilotAction::Status => {
            let state = ap::State::load(paths);
            let rows: Vec<serde_json::Value> = state
                .projects
                .iter()
                .filter(|(p, _)| project.as_ref().is_none_or(|want| want == *p))
                .map(|(p, st)| {
                    serde_json::json!({
                        "project": p,
                        "name": p.file_name().map(|n| n.to_string_lossy().into_owned()),
                        "enabled_at": st.enabled_at,
                        "last_run": st.last_run,
                        "summary": st.summary,
                        "waiting": st.waiting,
                        "brief": st.brief,
                        "suggestions": st.suggestions,
                    })
                })
                .collect();
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(());
            }
            if rows.is_empty() {
                println!(
                    "Autopilot is off{}. Turn it on in a project with `samekit optimize autopilot on`.",
                    project
                        .as_ref()
                        .map(|p| format!(" for {}", p.display()))
                        .unwrap_or_default()
                );
                return Ok(());
            }
            for (p, st) in state
                .projects
                .iter()
                .filter(|(p, _)| project.as_ref().is_none_or(|want| want == *p))
            {
                let setup = if st.summary.is_empty() {
                    "no changes yet".to_string()
                } else {
                    st.summary.join(", ")
                };
                println!(
                    "{}: {setup} (last tuned {})",
                    p.display(),
                    if st.last_run == 0 {
                        "never".into()
                    } else {
                        ap::utc(st.last_run)
                    }
                );
                for w in &st.waiting {
                    println!("  Waiting: {w}");
                }
                for s in &st.suggestions {
                    println!("  Suggestion: {s}");
                }
            }
        }
    }
    Ok(())
}
