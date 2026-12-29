use crate::config::{
    load_machine_config, load_store_config, save_machine_config, save_store_config, MachineConfig,
    SameKitPaths, StoreConfig,
};
use crate::git::{ensure_private_github_store_repo, GitTransport, SyncTransport};
use crate::harnesses;
use crate::model::{
    now_epoch, ConflictRecord, ConflictSide, ConnectReport, Harness, HarnessStatus, ImportReport,
    ItemKey, ItemKind, McpTransport, StatusReport, SyncAction, SyncItem, SyncReport,
};
use crate::secrets::{resolve_mcp_for_harness, sanitize_mcp_for_store, SecretStore};
use crate::state::{load_state, save_state, ItemBaseline, SyncState};
use crate::store;
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};

pub struct InitOptions {
    pub remote: Option<String>,
    pub active_profiles: Vec<String>,
    pub default_profile: String,
    pub harnesses: Vec<Harness>,
    pub machine_name: Option<String>,
}

pub fn init_samekit(paths: &SameKitPaths, opts: InitOptions) -> Result<MachineConfig> {
    std::fs::create_dir_all(&paths.root)?;
    std::fs::create_dir_all(&paths.backups_dir)?;
    std::fs::create_dir_all(&paths.local_profiles_dir)?;

    GitTransport::init_store_repo(&paths.store_dir, opts.remote.as_deref())?;

    let mut store_cfg = if paths.store_config_path().is_file() {
        load_store_config(&paths.store_config_path())?
    } else {
        StoreConfig::default()
    };

    for p in &opts.active_profiles {
        if !store_cfg.profiles.contains(p) {
            store_cfg.profiles.push(p.clone());
        }
    }
    if !store_cfg.profiles.contains(&opts.default_profile) {
        store_cfg.profiles.push(opts.default_profile.clone());
    }

    let mut machine = if paths.machine_config.is_file() {
        load_machine_config(&paths.machine_config)?
    } else {
        MachineConfig::default()
    };
    if let Some(name) = opts.machine_name {
        machine.machine_name = name;
    }
    if !opts.active_profiles.is_empty() {
        machine.active_profiles = opts.active_profiles;
    }
    machine.default_profile = opts.default_profile;
    if !opts.harnesses.is_empty() {
        machine.enabled_harnesses = opts.harnesses;
    }
    if opts.remote.is_some() {
        machine.git_remote = opts.remote;
    }

    for p in &store_cfg.profiles {
        store::ensure_profile_dirs(paths, p, machine.is_local_only(p))?;
    }
    save_store_config(&paths.store_config_path(), &store_cfg)?;
    save_machine_config(&paths.machine_config, &machine)?;
    if !paths.state_file.is_file() {
        save_state(&paths.state_file, &SyncState::default())?;
    }

    Ok(machine)
}

pub fn import_from_harnesses(
    paths: &SameKitPaths,
    secrets: &dyn SecretStore,
    target_profile: Option<&str>,
    only_kind: Option<ItemKind>,
    dry_run: bool,
) -> Result<ImportReport> {
    let machine = load_machine_config(&paths.machine_config)?;
    let profile = target_profile
        .unwrap_or(&machine.default_profile)
        .to_string();
    let enabled = harnesses::active_harnesses(&paths.home, &machine.enabled_harnesses);
    let mut state = load_state(&paths.state_file)?;
    let existing_store = store::load_merged_active_items(paths, &machine)?;

    let mut report = ImportReport {
        dry_run,
        profile: profile.clone(),
        ..Default::default()
    };

    let mut seen_this_run: BTreeMap<ItemKey, SyncItem> = BTreeMap::new();
    let ignored_set: BTreeSet<&str> = machine.ignored_items.iter().map(String::as_str).collect();

    for harness in &enabled {
        let raw_items = harnesses::read_all_items(*harness, &paths.home)?;
        for (key, item) in raw_items {
            if let Some(filter) = only_kind {
                if key.kind != filter {
                    continue;
                }
            }
            if ignored_set.contains(key.canonical_id().as_str()) || is_built_into_tool(&item) {
                continue;
            }
            let (canonical_item, extracted) =
                canonicalize_item_from_harness(item, &paths.home, secrets, !dry_run)?;
            for sec in extracted {
                if !report.extracted_secrets.contains(&sec) {
                    report.extracted_secrets.push(sec);
                }
            }

            if existing_store.contains_key(&key) {
                let id = key.canonical_id();
                if !report.skipped_existing.contains(&id) {
                    report.skipped_existing.push(id);
                }
                continue;
            }

            if seen_this_run.contains_key(&key) {
                continue;
            }
            seen_this_run.insert(key, canonical_item);
        }
    }

    for (key, item) in seen_this_run {
        let id = key.canonical_id();
        let hash = item.content_hash();
        report.imported.push(id.clone());

        if !dry_run {
            let mut store_cfg = load_store_config(&paths.store_config_path())?;
            if !store_cfg.profiles.contains(&profile) {
                store_cfg.profiles.push(profile.clone());
                save_store_config(&paths.store_config_path(), &store_cfg)?;
            }
            store::write_item_to_profile(paths, &machine, &profile, &item)?;

            // Record baseline for every harness that already has an identical copy.
            let mut harness_hashes = BTreeMap::new();
            for harness in &enabled {
                if let Ok(h_items) = harnesses::read_all_items(*harness, &paths.home) {
                    if let Some(h_item) = h_items.get(&key) {
                        let (canon, _) = canonicalize_item_from_harness(
                            h_item.clone(),
                            &paths.home,
                            secrets,
                            false,
                        )?;
                        if canon.content_hash() == hash {
                            harness_hashes.insert(*harness, hash.clone());
                        }
                    }
                }
            }

            state.items.insert(
                id,
                ItemBaseline {
                    profile: profile.clone(),
                    store_hash: Some(hash),
                    harness_hashes,
                },
            );
        }
    }

    if !dry_run {
        save_state(&paths.state_file, &state)?;
    }

    Ok(report)
}

pub fn run_sync(
    paths: &SameKitPaths,
    secrets: &dyn SecretStore,
    dry_run: bool,
    use_git: bool,
) -> Result<SyncReport> {
    let machine = load_machine_config(&paths.machine_config)?;
    let enabled = harnesses::active_harnesses(&paths.home, &machine.enabled_harnesses);
    let mut state = load_state(&paths.state_file)?;
    let transport = GitTransport;
    let run_id = format!("{}", now_epoch());

    let mut report = SyncReport {
        dry_run,
        ..Default::default()
    };

    // 1. Pull remote Git changes before computing diffs.
    if use_git && !dry_run {
        match transport.pull(&paths.store_dir) {
            Ok(pulled) => report.git_pulled = pulled,
            Err(err) => report.warnings.push(format!("Git pull skipped: {err}")),
        }
    }

    // 2. Load merged active store items and snapshot every enabled harness.
    let mut store_items = store::load_merged_active_items(paths, &machine)?;
    let mut harness_maps: BTreeMap<Harness, BTreeMap<ItemKey, SyncItem>> = BTreeMap::new();
    for harness in &enabled {
        let raw = harnesses::read_all_items(*harness, &paths.home)?;
        let mut canonical_map = BTreeMap::new();
        for (key, item) in raw {
            let (canon, _) = canonicalize_item_from_harness(item, &paths.home, secrets, false)?;
            canonical_map.insert(key, canon);
        }
        harness_maps.insert(*harness, canonical_map);
    }

    // 3. Handle items whose previously synced profile was deactivated on this machine.
    let active_set: BTreeSet<&str> = machine.active_profiles.iter().map(String::as_str).collect();
    let deactivated_ids: Vec<String> = state
        .items
        .iter()
        .filter(|(id, base)| {
            !active_set.contains(base.profile.as_str())
                && !store_items.keys().any(|k| k.canonical_id() == **id)
        })
        .map(|(id, _)| id.clone())
        .collect();

    for id in deactivated_ids {
        if let Ok(key) = id.parse::<ItemKey>() {
            let prof = state
                .items
                .get(&id)
                .map(|b| b.profile.clone())
                .unwrap_or_default();
            for harness in &enabled {
                if harness_maps
                    .get(harness)
                    .and_then(|m| m.get(&key))
                    .is_some_and(|item| !is_built_into_tool(item))
                {
                    report.actions.push(SyncAction {
                        item: id.clone(),
                        profile: prof.clone(),
                        action: "deactivate".to_string(),
                        detail: format!("removed from {} (profile '{}' inactive)", harness, prof),
                    });
                    if !dry_run {
                        remove_item_from_harness(paths, &run_id, *harness, &key)?;
                    }
                }
            }
            if !dry_run {
                state.items.remove(&id);
            }
        }
    }

    // 4. Collect the complete universe of item keys across store, baselines, and enabled harnesses.
    let mut all_keys: BTreeSet<ItemKey> = BTreeSet::new();
    for k in store_items.keys() {
        all_keys.insert(k.clone());
    }
    for id in state.items.keys() {
        if let Ok(k) = id.parse::<ItemKey>() {
            all_keys.insert(k);
        }
    }
    for map in harness_maps.values() {
        for k in map.keys() {
            all_keys.insert(k.clone());
        }
    }

    let mut new_conflicts: Vec<ConflictRecord> = Vec::new();
    let mut store_mutated = false;
    let ignored_set: BTreeSet<&str> = machine.ignored_items.iter().map(String::as_str).collect();

    for key in all_keys {
        let id = key.canonical_id();
        if ignored_set.contains(id.as_str()) {
            continue;
        }
        let baseline = state.items.get(&id).cloned();
        let store_entry = store_items.get(&key).cloned();

        let store_hash = store_entry.as_ref().map(|(_, item)| item.content_hash());
        let owning_profile = store_entry
            .as_ref()
            .map(|(p, _)| p.clone())
            .or_else(|| baseline.as_ref().map(|b| b.profile.clone()))
            .unwrap_or_else(|| machine.default_profile.clone());

        // Compute current state of each enabled harness for this key.
        let mut present_in: BTreeMap<Harness, (String, SyncItem)> = BTreeMap::new();
        for harness in &enabled {
            if let Some(item) = harness_maps.get(harness).and_then(|m| m.get(&key)) {
                present_in.insert(*harness, (item.content_hash(), item.clone()));
            }
        }

        // A server built into one tool's app stays in that tool: never adopt, push, or remove it.
        // The store copy decides when there is one, so a shared server with the same name still syncs.
        let built_into_tool = match &store_entry {
            Some((_, item)) => is_built_into_tool(item),
            None => present_in
                .values()
                .any(|(_, item)| is_built_into_tool(item)),
        };
        if built_into_tool {
            continue;
        }

        // Case A: Completely new item discovered in harness(es), never tracked and not in store.
        if baseline.is_none() && store_entry.is_none() {
            let unique_hashes: BTreeSet<&str> =
                present_in.values().map(|(h, _)| h.as_str()).collect();
            if unique_hashes.len() == 1 {
                let (source_harness, (hash, item)) = present_in.iter().next().unwrap();
                let target_prof = machine.default_profile.clone();

                // Persist extracted secrets if this is an MCP with literal secrets.
                let canonical_item = if !dry_run {
                    if let Ok(raw_map) = harnesses::read_all_items(*source_harness, &paths.home) {
                        if let Some(raw_item) = raw_map.get(&key) {
                            let (canon, _) = canonicalize_item_from_harness(
                                raw_item.clone(),
                                &paths.home,
                                secrets,
                                true,
                            )?;
                            canon
                        } else {
                            item.clone()
                        }
                    } else {
                        item.clone()
                    }
                } else {
                    item.clone()
                };

                report.actions.push(SyncAction {
                    item: id.clone(),
                    profile: target_prof.clone(),
                    action: "adopt".to_string(),
                    detail: format!(
                        "adopted new item from {} into profile '{}'",
                        source_harness, target_prof
                    ),
                });

                if !dry_run {
                    store::write_item_to_profile(paths, &machine, &target_prof, &canonical_item)?;
                    if !machine.is_local_only(&target_prof) {
                        store_mutated = true;
                    }
                }

                let mut new_harness_hashes = BTreeMap::new();
                for harness in &enabled {
                    if present_in.contains_key(harness) {
                        new_harness_hashes.insert(*harness, hash.clone());
                    } else {
                        let pushed = push_item_to_harness(
                            paths,
                            secrets,
                            &run_id,
                            *harness,
                            &canonical_item,
                            &target_prof,
                            false,
                            dry_run,
                            &mut state,
                            &mut report,
                        )?;
                        if pushed {
                            new_harness_hashes.insert(*harness, hash.clone());
                        }
                    }
                }

                if !dry_run {
                    state.items.insert(
                        id,
                        ItemBaseline {
                            profile: target_prof,
                            store_hash: Some(hash.clone()),
                            harness_hashes: new_harness_hashes,
                        },
                    );
                }
            } else if unique_hashes.len() > 1 {
                let sides = present_in
                    .iter()
                    .map(|(h, (hash, _))| ConflictSide {
                        source: h.id().to_string(),
                        hash: hash.clone(),
                    })
                    .collect();
                new_conflicts.push(ConflictRecord {
                    item: id,
                    profile: machine.default_profile.clone(),
                    sides,
                    detected_at: now_epoch(),
                });
            }
            continue;
        }

        // Case B: Item exists in store, no local baseline yet (e.g., pulled from Git from another Mac).
        if baseline.is_none() {
            if let Some((prof, item)) = store_entry {
                let hash = item.content_hash();
                let mut conflicting_sides = Vec::new();
                for (h, (h_hash, _)) in &present_in {
                    if h_hash != &hash {
                        conflicting_sides.push(ConflictSide {
                            source: h.id().to_string(),
                            hash: h_hash.clone(),
                        });
                    }
                }
                if !conflicting_sides.is_empty() {
                    conflicting_sides.insert(
                        0,
                        ConflictSide {
                            source: "store".to_string(),
                            hash,
                        },
                    );
                    new_conflicts.push(ConflictRecord {
                        item: id,
                        profile: prof,
                        sides: conflicting_sides,
                        detected_at: now_epoch(),
                    });
                    continue;
                }

                let mut new_harness_hashes = BTreeMap::new();
                for harness in &enabled {
                    if present_in.contains_key(harness) {
                        new_harness_hashes.insert(*harness, hash.clone());
                    } else {
                        let pushed = push_item_to_harness(
                            paths,
                            secrets,
                            &run_id,
                            *harness,
                            &item,
                            &prof,
                            false,
                            dry_run,
                            &mut state,
                            &mut report,
                        )?;
                        if pushed {
                            new_harness_hashes.insert(*harness, hash.clone());
                        }
                    }
                }
                if !dry_run {
                    state.items.insert(
                        id,
                        ItemBaseline {
                            profile: prof,
                            store_hash: Some(hash),
                            harness_hashes: new_harness_hashes,
                        },
                    );
                }
            }
            continue;
        }

        // Case C: Previously synced item (has 3-way baseline).
        let base = baseline.unwrap();
        let store_changed = store_hash != base.store_hash;

        // Classify harness mutations relative to their baseline.
        let mut modified_harnesses: Vec<(Harness, String, SyncItem)> = Vec::new();
        let mut deleted_harnesses: Vec<Harness> = Vec::new();
        let mut missing_from_uninitialized: Vec<Harness> = Vec::new();

        for harness in &enabled {
            let base_h = base.harness_hashes.get(harness);
            let cur = present_in.get(harness);
            match (base_h, cur) {
                (Some(bh), Some((ch, item))) if ch != bh => {
                    modified_harnesses.push((*harness, ch.clone(), item.clone()));
                }
                (Some(_), None) => {
                    deleted_harnesses.push(*harness);
                }
                (None, Some((ch, item))) => {
                    if Some(ch) != base.store_hash.as_ref() {
                        modified_harnesses.push((*harness, ch.clone(), item.clone()));
                    }
                }
                (None, None) => {
                    missing_from_uninitialized.push(*harness);
                }
                _ => {}
            }
        }

        // Subcase C1: Store was deleted (e.g., deleted on another Mac and pulled via Git).
        if store_entry.is_none() {
            if !modified_harnesses.is_empty() {
                let mut sides = vec![ConflictSide {
                    source: "store".to_string(),
                    hash: "deleted".to_string(),
                }];
                for (h, hash, _) in &modified_harnesses {
                    sides.push(ConflictSide {
                        source: h.id().to_string(),
                        hash: hash.clone(),
                    });
                }
                new_conflicts.push(ConflictRecord {
                    item: id,
                    profile: owning_profile,
                    sides,
                    detected_at: now_epoch(),
                });
                continue;
            }
            for harness in &enabled {
                if present_in.contains_key(harness) {
                    report.actions.push(SyncAction {
                        item: id.clone(),
                        profile: owning_profile.clone(),
                        action: "delete".to_string(),
                        detail: format!("removed from {} (deleted in store)", harness),
                    });
                    if !dry_run {
                        remove_item_from_harness(paths, &run_id, *harness, &key)?;
                    }
                }
            }
            if !dry_run {
                state.items.remove(&id);
            }
            continue;
        }

        let (prof, store_item) = store_entry.unwrap();
        let cur_store_hash = store_hash.unwrap();

        // Subcase C2: Deletion in a harness while store and other harnesses are untouched.
        if !store_changed && modified_harnesses.is_empty() && !deleted_harnesses.is_empty() {
            let del_from = deleted_harnesses[0];
            report.actions.push(SyncAction {
                item: id.clone(),
                profile: prof.clone(),
                action: "delete".to_string(),
                detail: format!("deleted in {} -> propagating deletion", del_from),
            });
            if !dry_run {
                store::remove_item_from_profile(paths, &machine, &prof, &key)?;
                if !machine.is_local_only(&prof) {
                    store_mutated = true;
                }
                for harness in &enabled {
                    if present_in.contains_key(harness) {
                        remove_item_from_harness(paths, &run_id, *harness, &key)?;
                    }
                }
                state.items.remove(&id);
            }
            continue;
        }

        // Subcase C3: Both store and a harness changed (or multiple harnesses diverged).
        let unique_mod_hashes: BTreeSet<&str> = modified_harnesses
            .iter()
            .map(|(_, h, _)| h.as_str())
            .collect();

        let has_conflict = (store_changed
            && (!modified_harnesses.is_empty() || !deleted_harnesses.is_empty()))
            || unique_mod_hashes.len() > 1
            || (!modified_harnesses.is_empty() && !deleted_harnesses.is_empty());

        if has_conflict {
            let mut sides = Vec::new();
            if store_changed {
                sides.push(ConflictSide {
                    source: "store".to_string(),
                    hash: cur_store_hash,
                });
            }
            for (h, hash, _) in &modified_harnesses {
                sides.push(ConflictSide {
                    source: h.id().to_string(),
                    hash: hash.clone(),
                });
            }
            for h in &deleted_harnesses {
                sides.push(ConflictSide {
                    source: h.id().to_string(),
                    hash: "deleted".to_string(),
                });
            }
            new_conflicts.push(ConflictRecord {
                item: id,
                profile: prof,
                sides,
                detected_at: now_epoch(),
            });
            continue;
        }

        // Subcase C4: Only harness(es) changed (and all edits agree) -> pull to store, push to others.
        if !modified_harnesses.is_empty() {
            let (source_harness, new_hash, edited_item) = modified_harnesses[0].clone();

            // Persist any newly introduced literal secret from the edited harness.
            let canonical_item = if !dry_run {
                if let Ok(raw_map) = harnesses::read_all_items(source_harness, &paths.home) {
                    if let Some(raw_item) = raw_map.get(&key) {
                        let (canon, _) = canonicalize_item_from_harness(
                            raw_item.clone(),
                            &paths.home,
                            secrets,
                            true,
                        )?;
                        canon
                    } else {
                        edited_item
                    }
                } else {
                    edited_item
                }
            } else {
                edited_item
            };

            report.actions.push(SyncAction {
                item: id.clone(),
                profile: prof.clone(),
                action: "pull".to_string(),
                detail: format!(
                    "pulled edit from {} into profile '{}'",
                    source_harness, prof
                ),
            });

            if !dry_run {
                store::write_item_to_profile(paths, &machine, &prof, &canonical_item)?;
                if !machine.is_local_only(&prof) {
                    store_mutated = true;
                }
                store_items.insert(key.clone(), (prof.clone(), canonical_item.clone()));
            }

            let mut new_harness_hashes = base.harness_hashes.clone();
            for harness in &enabled {
                let already_matches = present_in
                    .get(harness)
                    .map(|(h, _)| h == &new_hash)
                    .unwrap_or(false);
                if already_matches {
                    new_harness_hashes.insert(*harness, new_hash.clone());
                } else {
                    let existed = present_in.contains_key(harness);
                    let pushed = push_item_to_harness(
                        paths,
                        secrets,
                        &run_id,
                        *harness,
                        &canonical_item,
                        &prof,
                        existed,
                        dry_run,
                        &mut state,
                        &mut report,
                    )?;
                    if pushed {
                        new_harness_hashes.insert(*harness, new_hash.clone());
                    }
                }
            }

            if !dry_run {
                state.items.insert(
                    id,
                    ItemBaseline {
                        profile: prof,
                        store_hash: Some(new_hash),
                        harness_hashes: new_harness_hashes,
                    },
                );
            }
            continue;
        }

        // Subcase C5: Store changed, OR new harness installed/missing this item -> push store to harnesses.
        if store_changed || !missing_from_uninitialized.is_empty() {
            let mut new_harness_hashes = base.harness_hashes.clone();
            for harness in &enabled {
                let already_matches = present_in
                    .get(harness)
                    .map(|(h, _)| h == &cur_store_hash)
                    .unwrap_or(false);
                if already_matches {
                    new_harness_hashes.insert(*harness, cur_store_hash.clone());
                } else {
                    let existed = present_in.contains_key(harness);
                    let pushed = push_item_to_harness(
                        paths,
                        secrets,
                        &run_id,
                        *harness,
                        &store_item,
                        &prof,
                        existed,
                        dry_run,
                        &mut state,
                        &mut report,
                    )?;
                    if pushed {
                        new_harness_hashes.insert(*harness, cur_store_hash.clone());
                    }
                }
            }
            if !dry_run {
                state.items.insert(
                    id,
                    ItemBaseline {
                        profile: prof,
                        store_hash: Some(cur_store_hash),
                        harness_hashes: new_harness_hashes,
                    },
                );
            }
        }
    }

    report.conflicts = new_conflicts.clone();
    report.oauth_reminders = state.oauth_reminders.clone();

    if !dry_run {
        state.conflicts = new_conflicts;
        state.last_sync_epoch = Some(now_epoch());
        state.last_sync_status = if !state.conflicts.is_empty() {
            format!("{} conflict(s)", state.conflicts.len())
        } else if !report.missing_secrets.is_empty() {
            format!("{} missing secret(s)", report.missing_secrets.len())
        } else {
            "up to date".to_string()
        };
        save_state(&paths.state_file, &state)?;

        if use_git {
            let msg = if store_mutated {
                format!(
                    "sync({}): {} change(s)",
                    machine.machine_name,
                    report.actions.len()
                )
            } else {
                format!("sync({}): store update", machine.machine_name)
            };
            match transport.push(&paths.store_dir, &msg, machine.auto_push) {
                Ok(pushed) => report.git_pushed = pushed,
                Err(err) => report.warnings.push(format!("Git push skipped: {err}")),
            }
        }
    }

    Ok(report)
}

pub fn resolve_conflict(
    paths: &SameKitPaths,
    secrets: &dyn SecretStore,
    key: &ItemKey,
    pick: &str,
) -> Result<()> {
    let machine = load_machine_config(&paths.machine_config)?;
    let enabled = harnesses::active_harnesses(&paths.home, &machine.enabled_harnesses);
    let mut state = load_state(&paths.state_file)?;
    let id = key.canonical_id();
    let run_id = format!("{}", now_epoch());

    let store_items = store::load_merged_active_items(paths, &machine)?;
    let owning_profile = store_items
        .get(key)
        .map(|(p, _)| p.clone())
        .or_else(|| state.items.get(&id).map(|b| b.profile.clone()))
        .unwrap_or_else(|| machine.default_profile.clone());

    let winning_item: Option<SyncItem> = if pick.eq_ignore_ascii_case("store") {
        store_items.get(key).map(|(_, item)| item.clone())
    } else {
        let harness: Harness = pick.parse()?;
        let raw_items = harnesses::read_all_items(harness, &paths.home)?;
        match raw_items.get(key) {
            Some(raw) => {
                let (canon, _) =
                    canonicalize_item_from_harness(raw.clone(), &paths.home, secrets, true)?;
                Some(canon)
            }
            None => None,
        }
    };

    let mut dummy_report = SyncReport::default();

    match winning_item {
        Some(item) => {
            let hash = item.content_hash();
            store::write_item_to_profile(paths, &machine, &owning_profile, &item)?;
            let mut harness_hashes = BTreeMap::new();
            for harness in &enabled {
                let pushed = push_item_to_harness(
                    paths,
                    secrets,
                    &run_id,
                    *harness,
                    &item,
                    &owning_profile,
                    true,
                    false,
                    &mut state,
                    &mut dummy_report,
                )?;
                if pushed {
                    harness_hashes.insert(*harness, hash.clone());
                }
            }
            state.items.insert(
                id.clone(),
                ItemBaseline {
                    profile: owning_profile,
                    store_hash: Some(hash),
                    harness_hashes,
                },
            );
        }
        None => {
            store::remove_item_from_profile(paths, &machine, &owning_profile, key)?;
            for harness in &enabled {
                remove_item_from_harness(paths, &run_id, *harness, key)?;
            }
            state.items.remove(&id);
        }
    }

    state.conflicts.retain(|c| c.item != id);
    if state.conflicts.is_empty() {
        state.last_sync_status = "up to date".to_string();
    }
    save_state(&paths.state_file, &state)?;
    Ok(())
}

pub fn move_item_profile(
    paths: &SameKitPaths,
    key: &ItemKey,
    target_profile: &str,
) -> Result<(String, String)> {
    let machine = load_machine_config(&paths.machine_config)?;
    let mut store_cfg = load_store_config(&paths.store_config_path())?;
    let mut found: Option<(String, SyncItem)> = None;
    for prof in &store_cfg.profiles {
        let items = store::load_profile_items(paths, &machine, prof)?;
        if let Some(item) = items.get(key) {
            found = Some((prof.clone(), item.clone()));
            break;
        }
    }
    let (from_profile, item) = found.with_context(|| {
        format!(
            "Item '{}' not found in any profile ({})",
            key,
            store_cfg.profiles.join(", ")
        )
    })?;

    if from_profile == target_profile {
        return Ok((from_profile, target_profile.to_string()));
    }

    if !store_cfg.profiles.iter().any(|p| p == target_profile) {
        store_cfg.profiles.push(target_profile.to_string());
        save_store_config(&paths.store_config_path(), &store_cfg)?;
    }

    store::write_item_to_profile(paths, &machine, target_profile, &item)?;
    store::remove_item_from_profile(paths, &machine, &from_profile, key)?;

    let mut state = load_state(&paths.state_file)?;
    if let Some(base) = state.items.get_mut(&key.canonical_id()) {
        base.profile = target_profile.to_string();
        save_state(&paths.state_file, &state)?;
    }

    Ok((from_profile, target_profile.to_string()))
}

/// Move every item of `kind` across all profiles into `target_profile` in one batch.
pub fn move_all_kind_to_profile(
    paths: &SameKitPaths,
    kind: ItemKind,
    target_profile: &str,
) -> Result<Vec<String>> {
    let machine = load_machine_config(&paths.machine_config)?;
    let mut store_cfg = load_store_config(&paths.store_config_path())?;
    if !store_cfg.profiles.iter().any(|p| p == target_profile) {
        store_cfg.profiles.push(target_profile.to_string());
        save_store_config(&paths.store_config_path(), &store_cfg)?;
    }

    let mut state = load_state(&paths.state_file)?;
    let mut moved = Vec::new();

    for prof in store_cfg.profiles.clone() {
        if prof == target_profile {
            continue;
        }
        let items = store::load_profile_items(paths, &machine, &prof)?;
        for (key, item) in items {
            if key.kind != kind {
                continue;
            }
            store::write_item_to_profile(paths, &machine, target_profile, &item)?;
            store::remove_item_from_profile(paths, &machine, &prof, &key)?;
            let id = key.canonical_id();
            if let Some(base) = state.items.get_mut(&id) {
                base.profile = target_profile.to_string();
            }
            moved.push(id);
        }
    }

    save_state(&paths.state_file, &state)?;
    Ok(moved)
}

/// Switch a profile between local-only (`~/.samekit/local-profiles/<p>`) and Git-synced (`~/.samekit/store/profiles/<p>`).
pub fn set_profile_mode(paths: &SameKitPaths, profile: &str, local_only: bool) -> Result<usize> {
    if profile == "shared" && local_only {
        anyhow::bail!("The 'shared' profile is always synced via Git and cannot be local-only.");
    }

    let mut machine = load_machine_config(&paths.machine_config)?;
    let was_local = machine.is_local_only(profile);

    let from_dir = paths.resolved_profile_dir(profile, was_local);
    let to_dir = paths.resolved_profile_dir(profile, local_only);

    let mut migrated = 0usize;
    if was_local != local_only {
        let items = store::load_profile_items_from_dir(&from_dir)?;
        store::ensure_profile_dirs(paths, profile, local_only)?;
        for (key, item) in &items {
            store::write_item_to_dir(&to_dir, item)?;
            let _ = store::remove_item_from_dir(&from_dir, key);
            migrated += 1;
        }
        if from_dir.is_dir() {
            let _ = std::fs::remove_dir_all(&from_dir);
        }

        if local_only {
            if !machine.local_only_profiles.iter().any(|p| p == profile) {
                machine.local_only_profiles.push(profile.to_string());
                machine.local_only_profiles.sort();
            }
        } else {
            machine.local_only_profiles.retain(|p| p != profile);
        }
        save_machine_config(&paths.machine_config, &machine)?;
    }

    Ok(migrated)
}

pub struct ConnectOptions {
    pub remote: Option<String>,
    pub repo_name: String,
    /// When connecting on an uninitialized machine, initialize as a work computer
    /// (`shared,work`, default `work`) when true, or personal (`shared,personal`, default `shared`) when false.
    pub default_work_preset: bool,
    /// Explicitly opt into global `gh` auth on github.com instead of isolated `~/.samekit/gh-auth`.
    pub use_global_gh: bool,
}

/// Disconnect this machine's `~/.samekit/store` from its Git remote and optionally clear SameKit's isolated GitHub login
/// and `.git` history (keeping all profile files in `~/.samekit/store/profiles/` intact).
pub fn disconnect_git_remote(paths: &SameKitPaths, logout: bool) -> Result<()> {
    GitTransport::detach_remote(&paths.store_dir)?;
    if paths.machine_config.is_file() {
        let mut machine = load_machine_config(&paths.machine_config)?;
        machine.git_remote = None;
        save_machine_config(&paths.machine_config, &machine)?;
    }
    if logout {
        if paths.gh_auth_dir.exists() {
            let _ = std::fs::remove_dir_all(&paths.gh_auth_dir);
        }
        let store_git = paths.store_dir.join(".git");
        if store_git.exists() {
            let _ = std::fs::remove_dir_all(&store_git);
        }
    }
    Ok(())
}

/// Connect this machine's `~/.samekit/store` to a private Git remote:
/// - Auto-initializes `~/.samekit/` if `samekit init` has not been run yet
/// - Uses `--remote <url>` if provided, or auto-finds/creates `<gh-user>/<repo_name>` via isolated `~/.samekit/gh-auth`
/// - Configures a repo-local Git credential helper inside `~/.samekit/store` only (leaving work Git/gh untouched)
/// - Safely merges unrelated local + remote histories without clobbering existing items
/// - Auto-enables Git mode for any active non-shared profile (e.g. `personal`) already populated in the remote repo
/// - Runs an immediate sync so remote items land in harnesses and local `shared` items push cleanly
pub fn connect_git_remote(
    paths: &SameKitPaths,
    secrets: &dyn SecretStore,
    opts: ConnectOptions,
) -> Result<ConnectReport> {
    if !paths.machine_config.is_file() {
        let (active_profiles, default_profile) = if opts.default_work_preset {
            (
                vec!["shared".to_string(), "work".to_string()],
                "work".to_string(),
            )
        } else {
            (
                vec!["shared".to_string(), "personal".to_string()],
                "shared".to_string(),
            )
        };
        init_samekit(
            paths,
            InitOptions {
                remote: None,
                active_profiles,
                default_profile,
                harnesses: Vec::new(),
                machine_name: None,
            },
        )?;
    }

    let mut machine = load_machine_config(&paths.machine_config)?;

    let (remote_url, created_repo, use_isolated_cred) = match opts.remote {
        Some(url) => {
            let trimmed = url.trim().to_string();
            if trimmed.is_empty() {
                anyhow::bail!("Git remote URL cannot be empty.");
            }
            let has_isolated = paths.gh_auth_dir.exists() && !opts.use_global_gh;
            (trimmed, false, has_isolated)
        }
        None => {
            let (url, created) = ensure_private_github_store_repo(
                &opts.repo_name,
                &paths.gh_auth_dir,
                opts.use_global_gh,
            )?;
            (url, created, !opts.use_global_gh)
        }
    };

    let isolated_dir = if use_isolated_cred {
        Some(paths.gh_auth_dir.as_path())
    } else {
        None
    };
    let pulled = GitTransport::attach_and_pull_remote(&paths.store_dir, &remote_url, isolated_dir)?;
    machine.git_remote = Some(remote_url.clone());

    // Auto-enable Git mode for any active non-shared profile (e.g. `personal`) that already has items in Git.
    let mut auto_enabled_git_profiles = Vec::new();
    let active_candidates: Vec<String> = machine
        .active_profiles
        .iter()
        .filter(|p| p.as_str() != "shared" && machine.is_local_only(p))
        .cloned()
        .collect();

    for prof in active_candidates {
        let git_dir = paths.profile_dir(&prof);
        let git_items = store::load_profile_items_from_dir(&git_dir)?;
        if !git_items.is_empty() {
            // Merge any pre-existing local items into the Git profile dir before switching mode.
            let local_dir = paths.local_profile_dir(&prof);
            let local_items = store::load_profile_items_from_dir(&local_dir)?;
            for (key, item) in &local_items {
                if !git_items.contains_key(key) {
                    store::write_item_to_dir(&git_dir, item)?;
                }
            }
            if local_dir.is_dir() {
                let _ = std::fs::remove_dir_all(&local_dir);
            }
            machine.local_only_profiles.retain(|p| p != &prof);
            auto_enabled_git_profiles.push(prof);
        }
    }

    save_machine_config(&paths.machine_config, &machine)?;

    let sync_report = run_sync(paths, secrets, false, true)?;

    Ok(ConnectReport {
        remote_url,
        created_repo,
        pulled: pulled || sync_report.git_pulled,
        pushed: sync_report.git_pushed,
        auto_enabled_git_profiles,
    })
}

pub fn build_status(paths: &SameKitPaths, secrets: &dyn SecretStore) -> Result<StatusReport> {
    let machine = load_machine_config(&paths.machine_config)?;
    let store_cfg = load_store_config(&paths.store_config_path())?;
    let state = load_state(&paths.state_file)?;
    let enabled = harnesses::active_harnesses(&paths.home, &machine.enabled_harnesses);

    let mut harness_statuses = Vec::new();
    for h in Harness::ALL {
        let detected = harnesses::is_detected(h, &paths.home);
        let is_enabled = enabled.contains(&h);
        let (skill_count, rule_count, mcp_count) = if detected || is_enabled {
            (
                harnesses::read_skills(h, &paths.home)
                    .map(|m| m.len())
                    .unwrap_or(0),
                harnesses::read_rules(h, &paths.home)
                    .map(|m| m.len())
                    .unwrap_or(0),
                harnesses::read_mcps(h, &paths.home)
                    .map(|m| m.len())
                    .unwrap_or(0),
            )
        } else {
            (0, 0, 0)
        };
        harness_statuses.push(HarnessStatus {
            harness: h,
            display_name: h.display_name().to_string(),
            detected,
            enabled: is_enabled,
            skill_count,
            rule_count,
            mcp_count,
        });
    }

    let profiles = store::summarize_profiles(paths, &store_cfg.profiles, &machine)?;

    // Inspect active MCPs for missing local secrets.
    let active_items = store::load_merged_active_items(paths, &machine)?;
    let mut missing_secrets = Vec::new();
    for (_, item) in active_items.values() {
        if let SyncItem::Mcp(server) = item {
            let (_, missing) = resolve_mcp_for_harness(server, &paths.home, secrets)?;
            for m in missing {
                if !missing_secrets.contains(&m) {
                    missing_secrets.push(m);
                }
            }
        }
    }

    Ok(StatusReport {
        machine_name: machine.machine_name,
        active_profiles: machine.active_profiles,
        default_profile: machine.default_profile,
        git_remote: machine.git_remote,
        last_sync_epoch: state.last_sync_epoch,
        last_sync_status: state.last_sync_status,
        harnesses: harness_statuses,
        profiles,
        conflicts: state.conflicts,
        oauth_reminders: state.oauth_reminders,
        missing_secrets,
        ignored_items: machine.ignored_items,
    })
}

fn is_built_into_tool(item: &SyncItem) -> bool {
    matches!(item, SyncItem::Mcp(server) if server.is_built_into_tool())
}

fn canonicalize_item_from_harness(
    item: SyncItem,
    home: &std::path::Path,
    secrets: &dyn SecretStore,
    persist_secrets: bool,
) -> Result<(SyncItem, Vec<String>)> {
    match item {
        SyncItem::Mcp(server) => {
            let (sanitized, extracted) =
                sanitize_mcp_for_store(&server, home, secrets, persist_secrets)?;
            Ok((SyncItem::Mcp(sanitized), extracted))
        }
        other => Ok((other, Vec::new())),
    }
}

#[allow(clippy::too_many_arguments)]
fn push_item_to_harness(
    paths: &SameKitPaths,
    secrets: &dyn SecretStore,
    run_id: &str,
    harness: Harness,
    item: &SyncItem,
    profile: &str,
    existed_in_harness: bool,
    dry_run: bool,
    state: &mut SyncState,
    report: &mut SyncReport,
) -> Result<bool> {
    let id = item.key().canonical_id();
    match item {
        SyncItem::Skill(bundle) => {
            report.actions.push(SyncAction {
                item: id,
                profile: profile.to_string(),
                action: "push".to_string(),
                detail: format!("wrote skill to {}", harness),
            });
            if !dry_run {
                harnesses::write_skill(harness, &paths.home, bundle)?;
            }
            Ok(true)
        }
        SyncItem::Rule(doc) => {
            report.actions.push(SyncAction {
                item: id,
                profile: profile.to_string(),
                action: "push".to_string(),
                detail: format!("wrote rule to {}", harness),
            });
            if !dry_run {
                harnesses::write_rule(paths, run_id, harness, doc)?;
            }
            Ok(true)
        }
        SyncItem::Mcp(server) => {
            let (resolved, missing) = resolve_mcp_for_harness(server, &paths.home, secrets)?;
            if !missing.is_empty() {
                for m in missing {
                    if !report.missing_secrets.contains(&m) {
                        report.missing_secrets.push(m);
                    }
                }
                report.actions.push(SyncAction {
                    item: id,
                    profile: profile.to_string(),
                    action: "skip_missing_secret".to_string(),
                    detail: format!("skipped pushing MCP to {} (missing local secret)", harness),
                });
                return Ok(false);
            }

            report.actions.push(SyncAction {
                item: id,
                profile: profile.to_string(),
                action: "push".to_string(),
                detail: format!("wrote MCP to {}", harness),
            });

            if !dry_run {
                harnesses::write_mcp(paths, run_id, harness, &resolved)?;
                if !existed_in_harness && server.requires_oauth_signin() {
                    if let McpTransport::Http { url, .. } = &server.transport {
                        state.record_oauth_reminder(harness, &server.name, url);
                    }
                }
            }
            Ok(true)
        }
    }
}

fn remove_item_from_harness(
    paths: &SameKitPaths,
    run_id: &str,
    harness: Harness,
    key: &ItemKey,
) -> Result<()> {
    match key.kind {
        ItemKind::Skill => {
            harnesses::remove_skill(harness, &paths.home, &key.name)?;
        }
        ItemKind::Rule => {
            harnesses::remove_rule(paths, run_id, harness, &key.name)?;
        }
        ItemKind::Mcp => {
            harnesses::remove_mcp(paths, run_id, harness, &key.name)?;
        }
    }
    Ok(())
}
