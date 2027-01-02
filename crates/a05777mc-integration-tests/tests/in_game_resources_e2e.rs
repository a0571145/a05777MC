//! Comprehensive multi-version (1.8.9..=26.4) in-game resource, item NBT / Data Component,
//! Chest GUI, NPC nametag/tablist, held equipment, team armor, and invisibility E2E verification.

use anyhow::{bail, Context};
use a05777mc_bedwars::shop::{
    QUICK_BUY_CLEAR_MODE_SLOT, QUICK_BUY_EDITOR_WINDOW_ID, QUICK_BUY_NEXT_PAGE_SLOT,
    QUICK_BUY_PALETTE_SLOTS, QUICK_BUY_PREV_PAGE_SLOT, QUICK_BUY_SELECTED_SLOT, QUICK_BUY_SLOTS,
    SHOP_WINDOW_ID, UPGRADES_WINDOW_ID,
};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, ArenaState, BedwarsApi, TeamColor};
use a05777mc_bwaddons::BwAddonsPlugin;
use a05777mc_integration_tests::{DecodedClientbound, MockMcClient};
use a05777mc_lobby::{
    lobby_hotbar_game_selector, lobby_hotbar_quick_play, lobby_hotbar_stats,
    lobby_hotbar_visibility, LobbyConfig, LobbyPlugin, GAME_SELECTOR_WINDOW_ID, ITEM_BED,
    ITEM_BOOK, ITEM_CLOCK, ITEM_COMPASS, ITEM_DYE, ITEM_EMERALD, ITEM_EYE_OF_ENDER, ITEM_FEATHER,
    ITEM_NETHER_STAR, ITEM_PAPER, SLOT_GAME_SELECTOR, SLOT_LOBBY_SWITCHER, SLOT_MAIN_FRIENDS,
    SLOT_MAIN_PARTY, SLOT_MAIN_SWITCHER, SLOT_QUICK_PLAY, SLOT_REPLAYS, SLOT_STATS,
    SLOT_VISIBILITY,
};
use a05777mc_protocol::multiversion::items::translate_item_id;
use a05777mc_protocol::multiversion::{ProtocolVersion, VersionTranslator};
use a05777mc_protocol::{
    MetadataValue, PlayClientbound, PlayerListAction, TeamMode,
};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{
    hide_flags, offline_uuid, CustomPotionEffect, ItemStack, ServerConfig, Slot,
};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use uuid::Uuid;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn contains_chinese(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn strip_legacy_formatting(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            let _ = chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

struct ResourceTestEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    bwaddons_toml: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_resource_env() -> anyhow::Result<ResourceTestEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = repo.join("maps/bw_lobby").display().to_string();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = repo.join("maps/bedwars_lobby").display().to_string();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = repo.join("maps/duels_lobby").display().to_string();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = repo.join("maps/skywars_lobby").display().to_string();
    }
    let lobby_toml = root.join("lobby.toml");
    std::fs::write(&lobby_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let plugins_dir = root.join("plugins");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&data_dir)?;
    let stats_file = data_dir.join("bedwars_stats.json");

    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!("stats_file = \"{}\"", stats_file.display()),
        )
        .replace("fast_countdown_seconds = 5", "fast_countdown_seconds = 10")
        .replace("countdown_seconds = 20", "countdown_seconds = 15");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for (file_name, map_rel) in [
        ("sunspire.toml", "maps/arenas/sunspire"),
        ("jade_pagoda.toml", "maps/arenas/jade_pagoda"),
    ] {
        let raw = std::fs::read_to_string(repo.join("config/bedwars/arenas").join(file_name))?;
        let rewritten = raw.replace(
            &format!("world_dir = \"{map_rel}\""),
            &format!("world_dir = \"{}\"", repo.join(map_rel).display()),
        );
        std::fs::write(arenas_dir.join(file_name), rewritten)?;
    }

    let bwaddons_toml = root.join("bwaddons.toml");
    std::fs::copy(repo.join("config/bwaddons.toml"), &bwaddons_toml)?;

    Ok(ResourceTestEnv {
        _temp: temp,
        root,
        lobby_toml,
        bwaddons_toml,
        plugins_dir,
    })
}

fn base_server_config(plugins_dir: &Path) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat.enabled = false;
    cfg
}

async fn login_wait_lobby_with_meta(
    addr: SocketAddr,
    ver: ProtocolVersion,
    name: &str,
) -> anyhow::Result<(MockMcClient, Vec<DecodedClientbound>)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, initial) = client
        .recv_until_with_meta(Duration::from_secs(5), true, |d| {
            matches!(d.packet, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    let mut all = initial;
    all.extend(
        client
            .collect_for_with_meta(Duration::from_millis(350), true)
            .await?,
    );
    Ok((client, all))
}

/// Reconstructs the latest player window (`window_id == 0`) slot snapshot from received packets.
fn reconstruct_player_inventory(pkts: &[DecodedClientbound]) -> HashMap<usize, ItemStack> {
    let mut inv: HashMap<usize, ItemStack> = HashMap::new();
    for d in pkts {
        match &d.packet {
            PlayClientbound::WindowItems { window_id: 0, slots } => {
                inv.clear();
                for (idx, slot) in slots.iter().enumerate() {
                    if let Some(item) = slot {
                        inv.insert(idx, item.clone());
                    }
                }
            }
            PlayClientbound::SetSlot {
                window_id: 0,
                slot,
                item,
            } if *slot >= 0 => {
                let idx = *slot as usize;
                match item {
                    Some(it) => {
                        inv.insert(idx, it.clone());
                    }
                    None => {
                        inv.remove(&idx);
                    }
                }
            }
            _ => {}
        }
    }
    inv
}

fn collect_npc_team_members(pkts: &[DecodedClientbound]) -> (Option<String>, HashSet<String>) {
    let mut visibility: Option<String> = None;
    let mut members: HashSet<String> = HashSet::new();
    for d in pkts {
        if let PlayClientbound::Teams { team_name, mode } = &d.packet {
            if team_name == "_a05777mc_npcs" {
                match mode {
                    TeamMode::Create {
                        name_tag_visibility,
                        players,
                        ..
                    } => {
                        visibility = Some(name_tag_visibility.clone());
                        members.extend(players.iter().cloned());
                    }
                    TeamMode::UpdateInfo {
                        name_tag_visibility,
                        ..
                    } => {
                        visibility = Some(name_tag_visibility.clone());
                    }
                    TeamMode::AddPlayers(players) => {
                        members.extend(players.iter().cloned());
                    }
                    _ => {}
                }
            }
        }
    }
    (visibility, members)
}

fn collect_player_list_listed(pkts: &[DecodedClientbound]) -> HashMap<String, bool> {
    let mut by_name: HashMap<String, bool> = HashMap::new();
    for d in pkts {
        if let (
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)),
            Some(listed_pairs),
        ) = (&d.packet, &d.player_list_listed)
        {
            for entry in entries {
                if let Some(&(_, listed)) = listed_pairs
                    .iter()
                    .find(|(u, _)| *u == entry.profile.uuid)
                {
                    if !entry.profile.name.is_empty() {
                        by_name.insert(entry.profile.name.clone(), listed);
                    }
                }
            }
        }
    }
    by_name
}

fn collect_hologram_names(pkts: &[DecodedClientbound]) -> Vec<String> {
    let mut names = Vec::new();
    for d in pkts {
        match &d.packet {
            PlayClientbound::SpawnMob { metadata, .. }
            | PlayClientbound::EntityMetadata { metadata, .. } => {
                if let Some(MetadataValue::String(s)) = metadata.get(2) {
                    if !s.is_empty() {
                        names.push(s.clone());
                    }
                }
            }
            _ => {}
        }
    }
    names
}

fn assert_custom_potion_effect(
    stack: &ItemStack,
    expected_id: i8,
    expected_amp: i8,
    expected_dur: i32,
    ctx: &str,
) {
    let root = stack
        .nbt_compound()
        .unwrap_or_else(|| panic!("{ctx}: missing NBT compound on potion"));
    let list = root
        .get_list("CustomPotionEffects")
        .unwrap_or_else(|| panic!("{ctx}: missing CustomPotionEffects list"));
    let found = list.iter().any(|tag| {
        tag.as_compound().is_some_and(|c| {
            c.get_byte("Id") == Some(expected_id)
                && c.get_byte("Amplifier") == Some(expected_amp)
                && c.get_int("Duration") == Some(expected_dur)
        })
    });
    assert!(
        found,
        "{ctx}: expected CustomPotionEffects ({expected_id}, amp={expected_amp}, dur={expected_dur}), got: {list:?}"
    );
}

// ===========================================================================
// Test 1: Lobby Hotbar, Visibility Toggle, Game Selector GUI, NPCs, Held Equipment
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lobby_hotbar_selector_npcs_and_held_equipment_multiversion_e2e() -> anyhow::Result<()> {
    let env = prepare_resource_env()?;
    let srv_cfg = base_server_config(&env.plugins_dir);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();
    let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let versions = [
        (ProtocolVersion::V1_8_9, "LobV189"),
        (ProtocolVersion::V1_11_2, "LobV1112"),
        (ProtocolVersion::V1_12_2, "LobV1122"),
        (ProtocolVersion::V1_20_4, "LobV1204"),
        (ProtocolVersion::V1_21_4, "LobV1214"),
        (ProtocolVersion::V1_21_5, "LobV1215"),
        (ProtocolVersion::V26_4, "LobV264"),
    ];

    // Connect Player A (1.8.9) first so A is already in bw_lobby holding slot 0 (Compass with NBT)
    let (mut client_a, mut pkts_a) =
        login_wait_lobby_with_meta(addr, versions[0].0, versions[0].1).await?;
    let uuid_a = client_a.uuid().expect("player A uuid");
    let eid_a = handle.get_player(uuid_a).expect("player A snap").entity_id;
    assert_eq!(handle.player_world(uuid_a).as_deref(), Some("bw_lobby"));

    // Connect all 6 remaining versions simultaneously alongside Player A
    let mut others: Vec<(ProtocolVersion, &'static str, MockMcClient, Vec<DecodedClientbound>)> =
        Vec::with_capacity(versions.len() - 1);
    for &(ver, name) in &versions[1..] {
        let (c, pkts) = login_wait_lobby_with_meta(addr, ver, name).await?;
        let u = c.uuid().expect("client uuid");
        assert_eq!(
            handle.player_world(u).as_deref(),
            Some("bw_lobby"),
            "{name} ({ver}) not in bw_lobby"
        );
        others.push((ver, name, c, pkts));
    }
    // Drain Player A's packets so A also received everyone else's spawn + held equipment
    pkts_a.extend(
        client_a
            .collect_for_with_meta(Duration::from_millis(300), true)
            .await?,
    );

    let mut clients: Vec<(ProtocolVersion, &'static str, MockMcClient, Vec<DecodedClientbound>)> =
        Vec::with_capacity(versions.len());
    clients.push((versions[0].0, versions[0].1, client_a, pkts_a));
    clients.extend(others);

    let active_npcs = lobby_rt.active_npcs();
    assert_eq!(active_npcs.len(), 27, "expected 27 total 4-tier Lobby NPCs");
    let bw_lobby_npcs: Vec<_> = active_npcs
        .iter()
        .filter(|n| n.world == "bw_lobby")
        .collect();
    assert_eq!(bw_lobby_npcs.len(), 3, "expected 3 MainHub NPCs in bw_lobby");
    assert_eq!(
        active_npcs.iter().filter(|n| n.world == "bedwars_lobby").count(),
        8,
        "expected 8 BedWars Lobby NPCs in bedwars_lobby"
    );
    assert_eq!(
        active_npcs.iter().filter(|n| n.world == "duels_lobby").count(),
        10,
        "expected 10 Duels Lobby NPCs in duels_lobby"
    );
    assert_eq!(
        active_npcs.iter().filter(|n| n.world == "skywars_lobby").count(),
        6,
        "expected 6 SkyWars Lobby NPCs in skywars_lobby"
    );

    // 1. Verify ALL 7 clients received all 5 MainHub (`bw_lobby`) hotbar items with Chinese display_name,
    //    lore, hide_flags, AND `_a05777mc_npcs` team with nameTagVisibility == "never", AND NPC `listed == false`
    //    for NPCs in the client's current world (`bw_lobby`) on >= 761.
    for (ver, name, _client, pkts) in &clients {
        let inv = reconstruct_player_inventory(pkts);
        let expected_slots = [
            (SLOT_MAIN_SWITCHER, ITEM_COMPASS, 0i16, "大厅与游戏选择"),
            (SLOT_MAIN_FRIENDS, ITEM_BOOK, 0i16, "好友列表"),
            (SLOT_MAIN_PARTY, ITEM_PAPER, 0i16, "组队管理"),
            (SLOT_REPLAYS, ITEM_CLOCK, 0i16, "对局录像回放"),
            (SLOT_VISIBILITY, ITEM_DYE, 10i16, "已显示"),
        ];
        for (slot_idx, expected_id, expected_dmg, expected_substr) in expected_slots {
            let stack = inv.get(&slot_idx).unwrap_or_else(|| {
                panic!("{name} ({ver}): missing MainHub hotbar slot {slot_idx}")
            });
            assert_eq!(
                (stack.item_id, stack.damage),
                (expected_id, expected_dmg),
                "{name} ({ver}): hotbar slot {slot_idx} item/damage mismatch"
            );
            let disp = stack.display_name().unwrap_or_else(|| {
                panic!("{name} ({ver}): hotbar slot {slot_idx} missing display.Name")
            });
            assert!(
                contains_chinese(&disp) && disp.contains(expected_substr),
                "{name} ({ver}): hotbar slot {slot_idx} unexpected display.Name: {disp}"
            );
            let lore = stack.lore();
            assert!(
                !lore.is_empty() && lore.iter().all(|l| contains_chinese(l)),
                "{name} ({ver}): hotbar slot {slot_idx} missing Chinese lore: {lore:?}"
            );
            assert!(
                stack.hide_flags().unwrap_or(0) & hide_flags::ATTRIBUTES != 0,
                "{name} ({ver}): hotbar slot {slot_idx} missing hide_flags: {:?}",
                stack.hide_flags()
            );
        }

        // Verify `_a05777mc_npcs` team with nameTagVisibility == "never" covers all bw_lobby NPCs
        let (team_vis, team_members) = collect_npc_team_members(pkts);
        assert_eq!(
            team_vis.as_deref(),
            Some("never"),
            "{name} ({ver}): expected _a05777mc_npcs team with name_tag_visibility=='never'"
        );
        for npc in &bw_lobby_npcs {
            let npc_profile = format!("NPC_{}", npc.entity_id.0);
            assert!(
                team_members.contains(&npc_profile),
                "{name} ({ver}): NPC {npc_profile} missing from _a05777mc_npcs team: {team_members:?}"
            );
        }

        // Verify PlayerInfoUpdate `listed == false` for bw_lobby NPCs and `listed == true` for real players on >= 761
        if ver.uses_player_info_update() {
            let listed_map = collect_player_list_listed(pkts);
            for npc in &bw_lobby_npcs {
                let npc_profile = format!("NPC_{}", npc.entity_id.0);
                assert_eq!(
                    listed_map.get(&npc_profile).copied(),
                    Some(false),
                    "{name} ({ver}): expected NPC {npc_profile} to have listed==false in PlayerInfoUpdate"
                );
            }
            assert_eq!(
                listed_map.get(*name).copied(),
                Some(true),
                "{name} ({ver}): expected real player {name} to have listed==true in PlayerInfoUpdate"
            );
        }
    }

    // 2. Verify Player A's held item (EntityEquipment slot=0) arrived on EVERY joining Player B with full NBT!
    for (ver, name, _client, pkts) in &clients[1..] {
        let saw_a_held_with_nbt = pkts.iter().any(|d| match &d.packet {
            PlayClientbound::EntityEquipment {
                entity_id,
                slot: 0,
                item: Some(it),
            } if *entity_id == eid_a => {
                it.item_id == ITEM_COMPASS
                    && it.display_name().is_some_and(|n| n.contains("游戏选择"))
                    && !it.lore().is_empty()
            }
            _ => false,
        });
        assert!(
            saw_a_held_with_nbt,
            "{name} ({ver}) did not receive Player A's held EntityEquipment(slot=0) with full NBT!"
        );
    }
    // Also verify Player A received Player B's held item with full NBT
    let uuid_b = clients[4].2.uuid().expect("1.21.4 uuid");
    let eid_b = handle.get_player(uuid_b).expect("1.21.4 snap").entity_id;
    let a_saw_b_held = clients[0].3.iter().any(|d| match &d.packet {
        PlayClientbound::EntityEquipment {
            entity_id,
            slot: 0,
            item: Some(it),
        } if *entity_id == eid_b => {
            it.item_id == ITEM_COMPASS && it.display_name().is_some_and(|n| n.contains("游戏选择"))
        }
        _ => false,
    });
    assert!(
        a_saw_b_held,
        "Player A (1.8.9) did not receive Player B's (1.21.4) held EntityEquipment(slot=0) with NBT!"
    );

    // 3. Toggle visibility dye (slot 44): verify SetSlot updates damage 10 -> 8 -> 10 AND display_name (已显示 <-> 已隐藏)
    for (ver, name, client, _pkts) in &mut clients {
        client.send_held_item_change(8).await?;
        tokio::time::sleep(Duration::from_millis(25)).await;
        client
            .send_use_item(Some(ItemStack::new(ITEM_DYE, 1, 10)))
            .await?;
        let (hidden_item, _) = client
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot,
                    item: Some(it),
                } if *slot as usize == SLOT_VISIBILITY && it.damage == 8 => Some(it.clone()),
                _ => None,
            })
            .await
            .with_context(|| format!("{name} ({ver}): waiting for visibility dye -> 8"))?;
        assert_eq!(hidden_item.item_id, ITEM_DYE);
        assert_eq!(hidden_item.damage, 8);
        assert!(
            hidden_item
                .display_name()
                .is_some_and(|n| n.contains("已隐藏")),
            "{name} ({ver}): expected '已隐藏' after first toggle, got {:?}",
            hidden_item.display_name()
        );
        assert!(!hidden_item.lore().is_empty());

        // Wait past 500ms visibility toggle anti-spam cooldown before toggling back on
        tokio::time::sleep(Duration::from_millis(520)).await;
        client
            .send_use_item(Some(ItemStack::new(ITEM_DYE, 1, 8)))
            .await?;
        let (shown_item, _) = client
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot,
                    item: Some(it),
                } if *slot as usize == SLOT_VISIBILITY && it.damage == 10 => Some(it.clone()),
                _ => None,
            })
            .await
            .with_context(|| format!("{name} ({ver}): waiting for visibility dye -> 10"))?;
        assert_eq!(shown_item.item_id, ITEM_DYE);
        assert_eq!(shown_item.damage, 10);
        assert!(
            shown_item
                .display_name()
                .is_some_and(|n| n.contains("已显示")),
            "{name} ({ver}): expected '已显示' after second toggle, got {:?}",
            shown_item.display_name()
        );
        assert!(!shown_item.lore().is_empty());

        client.send_held_item_change(0).await?;
    }

    // 4. Transition all clients to `bedwars_lobby` (`/bwlobby`), verify BedWars Lobby hotbar
    //    (Compass, Nether Star Quick Play, Eye of Ender Lobby Switcher, Emerald Stats, Visibility Dye),
    //    then open Game Selector GUI (window_id = 40) on 1.8.9, 1.11.2, 1.12.2, 1.21.4, 1.21.5, 26.4
    for (ver, name, client, _pkts) in &mut clients {
        client.send_command("bwlobby").await?;
        let (_, mut bw_pkts) = client
            .recv_until_with_meta(Duration::from_secs(4), true, |d| {
                matches!(
                    d.packet,
                    PlayClientbound::PlayerPositionAndLook { y, z, .. }
                        if (y - 65.0).abs() < 1.5 && (z - 12.5).abs() < 2.0
                )
                .then_some(())
            })
            .await
            .with_context(|| format!("{name} ({ver}): waiting for /bwlobby transfer"))?;
        bw_pkts.extend(
            client
                .collect_for_with_meta(Duration::from_millis(250), true)
                .await?,
        );
        let u = client.uuid().expect("client uuid");
        assert_eq!(
            handle.player_world(u).as_deref(),
            Some("bedwars_lobby"),
            "{name} ({ver}) not in bedwars_lobby after /bwlobby"
        );

        let bw_inv = reconstruct_player_inventory(&bw_pkts);
        let expected_bw_slots = [
            (SLOT_GAME_SELECTOR, ITEM_COMPASS, 0i16, "游戏选择"),
            (SLOT_QUICK_PLAY, ITEM_NETHER_STAR, 0i16, "快速加入"),
            (SLOT_LOBBY_SWITCHER, ITEM_EYE_OF_ENDER, 0i16, "切换大厅"),
            (SLOT_STATS, ITEM_EMERALD, 0i16, "个人战绩"),
            (SLOT_VISIBILITY, ITEM_DYE, 10i16, "已显示"),
        ];
        for (slot_idx, expected_id, expected_dmg, expected_substr) in expected_bw_slots {
            let stack = bw_inv.get(&slot_idx).unwrap_or_else(|| {
                panic!("{name} ({ver}): missing BedWars Lobby hotbar slot {slot_idx}")
            });
            assert_eq!(
                (stack.item_id, stack.damage),
                (expected_id, expected_dmg),
                "{name} ({ver}): bedwars_lobby hotbar slot {slot_idx} item/damage mismatch"
            );
            let disp = stack.display_name().unwrap_or_else(|| {
                panic!("{name} ({ver}): bedwars_lobby hotbar slot {slot_idx} missing display.Name")
            });
            assert!(
                contains_chinese(&disp) && disp.contains(expected_substr),
                "{name} ({ver}): bedwars_lobby hotbar slot {slot_idx} unexpected display.Name: {disp}"
            );
            let lore = stack.lore();
            assert!(
                !lore.is_empty() && lore.iter().all(|l| contains_chinese(l)),
                "{name} ({ver}): bedwars_lobby hotbar slot {slot_idx} missing Chinese lore: {lore:?}"
            );
            assert!(
                stack.hide_flags().unwrap_or(0) & hide_flags::ATTRIBUTES != 0,
                "{name} ({ver}): bedwars_lobby hotbar slot {slot_idx} missing hide_flags: {:?}",
                stack.hide_flags()
            );
        }
    }

    let selector_indices = [0usize, 1, 2, 4, 5, 6];
    for idx in selector_indices {
        let (ver, name, client, _) = &mut clients[idx];
        client.send_held_item_change(0).await?;
        tokio::time::sleep(Duration::from_millis(25)).await;
        client
            .send_use_item(Some(ItemStack::new(ITEM_COMPASS, 1, 0)))
            .await?;

        let mut open_title: Option<String> = None;
        let mut window_slots: Option<Vec<Slot>> = None;
        client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                match pkt {
                    PlayClientbound::OpenWindow {
                        window_id,
                        window_title,
                        ..
                    } if *window_id == GAME_SELECTOR_WINDOW_ID => {
                        open_title = Some(window_title.to_plain_text());
                    }
                    PlayClientbound::WindowItems { window_id, slots }
                        if *window_id == GAME_SELECTOR_WINDOW_ID =>
                    {
                        window_slots = Some(slots.clone());
                    }
                    _ => {}
                }
                (open_title.is_some() && window_slots.is_some()).then_some(())
            })
            .await
            .with_context(|| format!("{name} ({ver}): waiting for Game Selector GUI"))?;

        let title = open_title.expect("selector title");
        assert_eq!(
            title, "起床战争 · 模式选择",
            "{name} ({ver}): OpenWindow(40) title must be structured without raw '§8': {title:?}"
        );
        assert!(
            !title.contains('§'),
            "{name} ({ver}): OpenWindow(40) plain text leaked raw section code: {title:?}"
        );

        let slots = window_slots.expect("selector slots");
        assert!(slots.len() >= 27, "{name} ({ver}): expected >= 27 selector slots");

        // Verify ALL 8 menu slots (4, 10, 12, 14, 16, 20, 22, 24) have non-empty Chinese display_name & lore
        for slot_idx in [4usize, 10, 12, 14, 16, 20, 22, 24] {
            let item = slots[slot_idx].as_ref().unwrap_or_else(|| {
                panic!("{name} ({ver}): selector slot {slot_idx} is empty")
            });
            let disp = item.display_name().unwrap_or_else(|| {
                panic!("{name} ({ver}): selector slot {slot_idx} missing display.Name")
            });
            assert!(
                contains_chinese(&disp),
                "{name} ({ver}): selector slot {slot_idx} display.Name not Chinese: {disp:?}"
            );
            let lore = item.lore();
            assert!(
                !lore.is_empty() && lore.iter().any(|l| contains_chinese(l)),
                "{name} ({ver}): selector slot {slot_idx} missing Chinese lore: {lore:?}"
            );
        }

        // Verify Row 0 has Rush centered at slot 4 (slots 2 & 6 empty) and Slot 16 is Eye of Ender
        assert!(slots[2].is_none(), "{name} ({ver}): slot 2 must be empty");
        assert!(slots[6].is_none(), "{name} ({ver}): slot 6 must be empty");
        let s4 = slots[4].as_ref().expect("slot 4");
        let s16 = slots[16].as_ref().expect("slot 16");
        assert_eq!(s4.item_id, ITEM_FEATHER, "{name} ({ver}): slot 4 must be Feather");
        assert_eq!(s16.item_id, ITEM_EYE_OF_ENDER, "{name} ({ver}): slot 16 must be Eye of Ender");

        // Verify Bed slots 10, 12, 14 across eras
        let bed10 = slots[10].as_ref().expect("slot 10 red bed");
        let bed12 = slots[12].as_ref().expect("slot 12 light_blue bed");
        let bed14 = slots[14].as_ref().expect("slot 14 yellow bed");
        assert_eq!(bed10.item_id, ITEM_BED);
        assert_eq!(bed12.item_id, ITEM_BED);
        assert_eq!(bed14.item_id, ITEM_BED);

        if ver.protocol < 335 {
            // 1.8.9 (47) & 1.11.2 (316): damage MUST be clamped to 0 (ZERO missing purple-black textures!)
            assert_eq!(bed10.damage, 0, "{name} ({ver}): slot 10 bed must have damage==0");
            assert_eq!(bed12.damage, 0, "{name} ({ver}): slot 12 bed must have damage==0");
            assert_eq!(bed14.damage, 0, "{name} ({ver}): slot 14 bed must have damage==0");
        } else if ver.protocol == 340 {
            // 1.12.2: red bed encodes as wire damage 14 and reverse-decodes to canonical damage 0;
            // light_blue (3) and yellow (4) preserve their colored bed metadata.
            assert_eq!(bed10.damage, 0, "{name} ({ver}): slot 10 red bed must canonicalize to damage 0");
            assert_eq!(bed12.damage, 3, "{name} ({ver}): slot 12 must be light_blue bed (3)");
            assert_eq!(bed14.damage, 4, "{name} ({ver}): slot 14 must be yellow bed (4)");
        } else {
            // 1.21.4 / 1.21.5 / 26.4: distinct Mojang colored beds (red_bed / light_blue_bed / yellow_bed)
            let w10 = translate_item_id(bed10.item_id, bed10.damage, *ver);
            let w12 = translate_item_id(bed12.item_id, bed12.damage, *ver);
            let w14 = translate_item_id(bed14.item_id, bed14.damage, *ver);
            assert_eq!(w10, translate_item_id(ITEM_BED, 14, *ver), "{name} ({ver}): slot 10 must be red_bed");
            assert_eq!(w12, translate_item_id(ITEM_BED, 3, *ver), "{name} ({ver}): slot 12 must be light_blue_bed");
            assert_eq!(w14, translate_item_id(ITEM_BED, 4, *ver), "{name} ({ver}): slot 14 must be yellow_bed");
            assert_ne!(w10, w12);
            assert_ne!(w10, w14);
            assert_ne!(w12, w14);
        }

        client.send_close_window(GAME_SELECTOR_WINDOW_ID).await?;
    }

    for (_, _, client, _) in clients {
        client.disconnect().await?;
    }
    server.shutdown();
    Ok(())
}

// ===========================================================================
// Test 2: BedWars Shop (All 8 Tabs), Upgrades, QuickBuy, Team Armor, Sharpness & Invisibility
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedwars_shop_all_tabs_upgrades_quickbuy_armor_invis_multiversion_e2e() -> anyhow::Result<()>
{
    let env = prepare_resource_env()?;
    let srv_cfg = base_server_config(&env.plugins_dir);

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(env.root.clone())))
        .with_plugin(Box::new(BwAddonsPlugin::with_config_path(&env.bwaddons_toml)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let admin_uuid = offline_uuid("BwV189");
    server.permission_manager().add_op(admin_uuid);
    server
        .permission_manager()
        .grant_permission(admin_uuid, "a05777mc.bedwars.admin");

    let players_spec = [
        (ProtocolVersion::V1_8_9, "BwV189"),
        (ProtocolVersion::V1_12_2, "BwV1122"),
        (ProtocolVersion::V1_20_4, "BwV1204"),
        (ProtocolVersion::V1_21_4, "BwV1214"),
        (ProtocolVersion::V1_21_5, "BwV1215"),
        (ProtocolVersion::V26_4, "BwV264"),
    ];

    let arena_id = "jade_pagoda";
    let arena_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/jade_pagoda.toml"),
    )?)?;
    let waiting_y = arena_cfg.waiting_lobby.y;
    let spawn_ys: Vec<f64> = arena_cfg.teams.iter().map(|t| t.spawn.y).collect();

    // Connect all 6 players across versions
    let mut clients: Vec<(ProtocolVersion, &'static str, MockMcClient, Uuid)> =
        Vec::with_capacity(players_spec.len());
    for &(ver, name) in &players_spec {
        let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
        let uuid = client.uuid().expect("player uuid");
        // Drain initial join packets briefly
        let _ = client.collect_for(Duration::from_millis(120), true).await?;
        client.send_command(&format!("bw join {arena_id}")).await?;
        client
            .recv_until(Duration::from_secs(4), true, |pkt| {
                matches!(
                    pkt,
                    PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - waiting_y).abs() < 1.5
                )
                .then_some(())
            })
            .await
            .with_context(|| format!("{name} ({ver}) failed joining {arena_id}"))?;
        clients.push((ver, name, client, uuid));
    }

    // Force-start the match!
    clients[0]
        .2
        .send_command(&format!("bw forcestart {arena_id}"))
        .await?;

    let mut start_packets: Vec<Vec<DecodedClientbound>> = Vec::with_capacity(clients.len());
    for (ver, name, client, _uuid) in &mut clients {
        let mut saw_chat = false;
        let mut saw_tp = false;
        let (_, mut seen) = client
            .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                match &d.packet {
                    PlayClientbound::ChatMessage { message, .. }
                        if message.to_plain_text().contains("游戏开始！") =>
                    {
                        saw_chat = true;
                    }
                    PlayClientbound::PlayerPositionAndLook { y, .. }
                        if (*y - waiting_y).abs() > 2.0
                            && spawn_ys.iter().any(|sy| (*y - *sy).abs() < 1.5) =>
                    {
                        saw_tp = true;
                    }
                    _ => {}
                }
                (saw_chat && saw_tp).then_some(())
            })
            .await
            .with_context(|| format!("{name} ({ver}) waiting for match start"))?;
        seen.extend(
            client
                .collect_for_with_meta(Duration::from_millis(300), true)
                .await?,
        );
        start_packets.push(seen);
    }
    assert_eq!(
        bw_api.get_arena(arena_id).expect("arena").state,
        ArenaState::Playing
    );

    // 1. Verify Shop & Upgrades NPCs + ArmorStand holograms ("物品商店", "团队升级") + `_a05777mc_npcs` team
    //    + Team Leather Armor (slots 5..=8 with team.leather_rgb() and Unbreakable) on EVERY client!
    for (idx, (ver, name, _client, uuid)) in clients.iter().enumerate() {
        let pkts = &start_packets[idx];
        let team = bw_api
            .player_team(*uuid)
            .unwrap_or_else(|| panic!("{name} ({ver}) has no team"));

        let holos = collect_hologram_names(pkts);
        assert!(
            holos.iter().any(|h| h.contains("物品商店")),
            "{name} ({ver}): missing '物品商店' ArmorStand hologram: {holos:?}"
        );
        assert!(
            holos.iter().any(|h| h.contains("团队升级")),
            "{name} ({ver}): missing '团队升级' ArmorStand hologram: {holos:?}"
        );

        let (team_vis, team_members) = collect_npc_team_members(pkts);
        assert_eq!(
            team_vis.as_deref(),
            Some("never"),
            "{name} ({ver}): missing _a05777mc_npcs team with nameTagVisibility=='never'"
        );
        assert!(
            !team_members.is_empty(),
            "{name} ({ver}): expected BedWars NPCs inside _a05777mc_npcs team"
        );
        if ver.uses_player_info_update() {
            let listed_map = collect_player_list_listed(pkts);
            assert!(
                listed_map
                    .iter()
                    .any(|(k, &v)| k.starts_with("NPC_") && !v),
                "{name} ({ver}): expected BedWars NPC entries with listed==false"
            );
        }

        // Team Leather Armor (slots 5..=8)
        let inv = reconstruct_player_inventory(pkts);
        let expected_rgb = team.leather_rgb();
        for (slot_idx, armor_id) in [(5usize, 298i16), (6, 299), (7, 300), (8, 301)] {
            let armor = inv.get(&slot_idx).unwrap_or_else(|| {
                panic!("{name} ({ver}): missing starter leather armor slot {slot_idx}")
            });
            assert_eq!(armor.item_id, armor_id, "{name} ({ver}): armor slot {slot_idx} id");
            assert_eq!(
                armor.leather_color(),
                Some(expected_rgb),
                "{name} ({ver}): armor slot {slot_idx} leather_color mismatch for team {team:?}"
            );
            assert!(
                armor.is_unbreakable(),
                "{name} ({ver}): armor slot {slot_idx} must be Unbreakable"
            );
        }
    }

    // 2. Open `/bw shop` on ALL 6 clients (1.8.9, 1.12.2, 1.20.4, 1.21.4, 1.21.5, 26.4) and click through ALL 8 tabs!
    for (ver, name, client, uuid) in &mut clients {
        // Give modest currency so both affordable ("点击购买") & shortage ("不足") lore appear
        assert!(handle.give_item(*uuid, ItemStack::new(265, 16, 0))); // 16 Iron
        assert!(handle.give_item(*uuid, ItemStack::new(266, 4, 0))); // 4 Gold
        assert!(handle.give_item(*uuid, ItemStack::new(264, 2, 0))); // 2 Diamond
        assert!(handle.give_item(*uuid, ItemStack::new(388, 1, 0))); // 1 Emerald

        client.send_command("bw shop").await?;
        let mut init_title: Option<String> = None;
        let mut init_slots: Option<Vec<Slot>> = None;
        client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                match pkt {
                    PlayClientbound::OpenWindow {
                        window_id,
                        window_title,
                        ..
                    } if *window_id == SHOP_WINDOW_ID => {
                        init_title = Some(window_title.to_plain_text());
                    }
                    PlayClientbound::WindowItems { window_id, slots }
                        if *window_id == SHOP_WINDOW_ID =>
                    {
                        init_slots = Some(slots.clone());
                    }
                    _ => {}
                }
                (init_title.is_some() && init_slots.is_some()).then_some(())
            })
            .await
            .with_context(|| format!("{name} ({ver}): opening /bw shop"))?;

        let t0 = init_title.expect("shop title");
        assert!(t0.contains("物品商店") && !t0.contains('§'), "{name} ({ver}): bad shop title {t0:?}");
        verify_shop_tab_slots(*ver, name, 0, &init_slots.expect("tab 0 slots"));

        // Click through tabs 1..=7 and then back to 0 (testing cursor resync on EVERY tab click!)
        for (action_num, tab_slot) in (1_i16..).zip([1usize, 2, 3, 4, 5, 6, 7, 0]) {
            client
                .send_click_window(SHOP_WINDOW_ID, tab_slot as i16, 0, action_num, 0, None)
                .await?;

            let mut tab_title: Option<String> = None;
            let mut tab_slots: Option<Vec<Slot>> = None;
            let mut saw_cursor_resync = false;
            client
                .recv_until(Duration::from_secs(3), true, |pkt| {
                    match pkt {
                        PlayClientbound::OpenWindow {
                            window_id,
                            window_title,
                            ..
                        } if *window_id == SHOP_WINDOW_ID => {
                            tab_title = Some(window_title.to_plain_text());
                        }
                        PlayClientbound::WindowItems { window_id, slots }
                            if *window_id == SHOP_WINDOW_ID =>
                        {
                            tab_slots = Some(slots.clone());
                        }
                        PlayClientbound::SetSlot {
                            window_id: -1,
                            slot: -1,
                            item: None,
                        } => {
                            saw_cursor_resync = true;
                        }
                        _ => {}
                    }
                    (tab_title.is_some() && tab_slots.is_some() && saw_cursor_resync).then_some(())
                })
                .await
                .with_context(|| {
                    format!("{name} ({ver}): clicking shop tab {tab_slot} + waiting cursor resync")
                })?;

            let title = tab_title.expect("tab title");
            assert!(
                title.contains("物品商店") && !title.contains('§'),
                "{name} ({ver}) tab {tab_slot}: bad title {title:?}"
            );
            assert!(
                saw_cursor_resync,
                "{name} ({ver}) tab {tab_slot}: missing SetSlot(-1, -1, None) cursor resync"
            );
            verify_shop_tab_slots(*ver, name, tab_slot, &tab_slots.expect("tab slots"));
        }
        client.send_close_window(SHOP_WINDOW_ID).await?;
    }

    // 3. Open `/bw upgrades` on 1.8.9 (0), 1.21.4 (3), 26.4 (5)
    for idx in [0usize, 3, 5] {
        let (ver, name, client, _uuid) = &mut clients[idx];
        client.send_command("bw upgrades").await?;
        let mut title: Option<String> = None;
        let mut slots: Option<Vec<Slot>> = None;
        client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                match pkt {
                    PlayClientbound::OpenWindow {
                        window_id,
                        window_title,
                        ..
                    } if *window_id == UPGRADES_WINDOW_ID => {
                        title = Some(window_title.to_plain_text());
                    }
                    PlayClientbound::WindowItems { window_id, slots: s }
                        if *window_id == UPGRADES_WINDOW_ID =>
                    {
                        slots = Some(s.clone());
                    }
                    _ => {}
                }
                (title.is_some() && slots.is_some()).then_some(())
            })
            .await
            .with_context(|| format!("{name} ({ver}): opening /bw upgrades"))?;

        let title = title.expect("upgrades title");
        assert_eq!(title, "团队升级与陷阱", "{name} ({ver}): upgrades title mismatch");
        let slots = slots.expect("upgrades slots");
        assert_eq!(slots.len(), 54);

        // All 6 upgrades (10..=15), all 4 traps (28..=31), queue indicators (48..=50)
        for s in (10..=15).chain(28..=31).chain(48..=50) {
            let item = slots[s].as_ref().unwrap_or_else(|| {
                panic!("{name} ({ver}): upgrades GUI missing slot {s}")
            });
            let disp = item.display_name().unwrap_or_else(|| {
                panic!("{name} ({ver}): upgrades slot {s} missing display.Name")
            });
            assert!(
                contains_chinese(&disp),
                "{name} ({ver}): upgrades slot {s} display.Name must be Chinese: {disp:?}"
            );
            let lore = item.lore();
            assert!(
                !lore.is_empty() && lore.iter().any(|l| contains_chinese(l)),
                "{name} ({ver}): upgrades slot {s} missing Chinese lore: {lore:?}"
            );
        }
        // Separator panes (36..45)
        for (s, slot) in slots.iter().enumerate().take(45).skip(36) {
            let pane = slot.as_ref().unwrap_or_else(|| {
                panic!("{name} ({ver}): upgrades GUI missing separator pane {s}")
            });
            assert_eq!((pane.item_id, pane.damage), (160, 7));
            let disp = pane.display_name().unwrap_or_else(|| {
                panic!("{name} ({ver}): upgrades separator {s} missing display.Name")
            });
            assert!(
                !disp.is_empty() && strip_legacy_formatting(&disp).trim().is_empty(),
                "{name} ({ver}): upgrades separator {s} expected blank name, got {disp:?}"
            );
            assert!(
                pane.lore().iter().any(|l| contains_chinese(l)),
                "{name} ({ver}): upgrades separator {s} missing Chinese lore"
            );
        }

        // Exact trap icon IDs & max_stack_size invariants
        assert_eq!(
            slots[29].as_ref().expect("slot 29").item_id,
            ITEM_FEATHER,
            "{name} ({ver}): slot 29 (Counter-Offensive Trap) must be Feather (288)"
        );
        assert_eq!(
            slots[31].as_ref().expect("slot 31").item_id,
            257,
            "{name} ({ver}): slot 31 (Miner Fatigue Trap) must be Iron Pickaxe (257)"
        );
        for (slot_idx, slot) in slots.iter().enumerate() {
            if let Some(it) = slot {
                assert!(
                    it.count <= it.max_stack_size(),
                    "{name} ({ver}): upgrades slot {slot_idx} count {} exceeds max_stack_size {}",
                    it.count,
                    it.max_stack_size()
                );
            }
        }
        client.send_close_window(UPGRADES_WINDOW_ID).await?;
    }

    // 4. Open `/bw quickbuy` on 1.8.9 (0), 1.21.4 (3), 26.4 (5)
    for idx in [0usize, 3, 5] {
        let (ver, name, client, _uuid) = &mut clients[idx];
        client.send_command("bw quickbuy").await?;
        let mut title: Option<String> = None;
        let mut slots: Option<Vec<Slot>> = None;
        client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                match pkt {
                    PlayClientbound::OpenWindow {
                        window_id,
                        window_title,
                        ..
                    } if *window_id == QUICK_BUY_EDITOR_WINDOW_ID => {
                        title = Some(window_title.to_plain_text());
                    }
                    PlayClientbound::WindowItems { window_id, slots: s }
                        if *window_id == QUICK_BUY_EDITOR_WINDOW_ID =>
                    {
                        slots = Some(s.clone());
                    }
                    _ => {}
                }
                (title.is_some() && slots.is_some()).then_some(())
            })
            .await
            .with_context(|| format!("{name} ({ver}): opening /bw quickbuy"))?;

        assert_eq!(title.as_deref(), Some("快捷购买配置"));
        let slots = slots.expect("quickbuy slots");
        assert_eq!(slots.len(), 54);

        let guide = slots[QUICK_BUY_SELECTED_SLOT].as_ref().expect("paper guide");
        assert_eq!(guide.item_id, 339);
        assert!(guide.display_name().is_some_and(|n| n.contains("快捷购买配置指南")));
        let clear = slots[QUICK_BUY_CLEAR_MODE_SLOT].as_ref().expect("red dye clear mode");
        assert_eq!((clear.item_id, clear.damage), (351, 1));
        assert!(clear.display_name().is_some_and(|n| n.contains("清空槽位模式")));
        let next_arrow = slots[QUICK_BUY_NEXT_PAGE_SLOT].as_ref().expect("next page arrow");
        assert_eq!(next_arrow.item_id, 262);
        assert!(next_arrow.display_name().is_some_and(|n| n.contains("下一页")));

        // Verify EVERY non-empty slot has non-empty display_name & Chinese lore
        for (slot_idx, slot) in slots.iter().enumerate() {
            if let Some(it) = slot {
                let disp = it.display_name().unwrap_or_else(|| {
                    panic!("{name} ({ver}): quickbuy slot {slot_idx} missing display.Name")
                });
                assert!(!disp.is_empty(), "{name} ({ver}): quickbuy slot {slot_idx} empty name");
                if !(9..18).contains(&slot_idx) {
                    assert!(
                        contains_chinese(&disp) || disp.contains("TNT"),
                        "{name} ({ver}): quickbuy slot {slot_idx} not localized: {disp:?}"
                    );
                }
                let lore = it.lore();
                assert!(
                    !lore.is_empty() && lore.iter().any(|l| contains_chinese(l)),
                    "{name} ({ver}): quickbuy slot {slot_idx} missing Chinese lore: {lore:?}"
                );
            }
        }
        for &s in &QUICK_BUY_SLOTS {
            assert!(slots[s].is_some(), "{name} ({ver}): missing QuickBuy slot {s}");
        }
        for &s in &QUICK_BUY_PALETTE_SLOTS {
            assert!(slots[s].is_some(), "{name} ({ver}): missing QuickBuy palette slot {s}");
        }

        // Also click next page arrow on 1.21.4 to verify previous page arrow (slot 45)
        if *ver == ProtocolVersion::V1_21_4 {
            client
                .send_click_window(
                    QUICK_BUY_EDITOR_WINDOW_ID,
                    QUICK_BUY_NEXT_PAGE_SLOT as i16,
                    0,
                    20,
                    0,
                    None,
                )
                .await?;
            let (p2_slots, _) = client
                .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                    PlayClientbound::WindowItems { window_id, slots }
                        if *window_id == QUICK_BUY_EDITOR_WINDOW_ID =>
                    {
                        Some(slots.clone())
                    }
                    _ => None,
                })
                .await?;
            let prev_arrow = p2_slots[QUICK_BUY_PREV_PAGE_SLOT]
                .as_ref()
                .expect("prev page arrow on page 2");
            assert_eq!(prev_arrow.item_id, 262);
            assert!(prev_arrow.display_name().is_some_and(|n| n.contains("上一页")));
            assert!(prev_arrow.lore().iter().any(|l| contains_chinese(l)));
        }

        client.send_close_window(QUICK_BUY_EDITOR_WINDOW_ID).await?;
    }

    // 5. Purchase Sharpness on 1.21.4 player -> verify sword keeps Unbreakable AND gains Sharpness I!
    {
        let (ver, name, client, uuid) = &mut clients[3];
        assert!(handle.give_item(*uuid, ItemStack::new(264, 4, 0)));
        client.send_command("bw upgrades").await?;
        client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(
                    pkt,
                    PlayClientbound::WindowItems { window_id, .. } if *window_id == UPGRADES_WINDOW_ID
                )
                .then_some(())
            })
            .await?;
        client
            .send_click_window(UPGRADES_WINDOW_ID, 10, 0, 30, 0, None)
            .await?;
        let (sharp_sword, _) = client
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::SetSlot {
                    window_id: 0,
                    item: Some(it),
                    ..
                } if matches!(it.item_id, 268 | 272 | 267 | 276 | 283)
                    && it.enchants().contains(&(16, 1)) =>
                {
                    Some(it.clone())
                }
                _ => None,
            })
            .await
            .with_context(|| format!("{name} ({ver}): waiting for Sharpness I sword SetSlot"))?;
        assert!(
            sharp_sword.is_unbreakable(),
            "{name} ({ver}): Sharpness purchase stripped Unbreakable from sword!"
        );
        assert!(
            sharp_sword.enchants().contains(&(16, 1)),
            "{name} ({ver}): Sharpness sword missing Sharpness I: {:?}",
            sharp_sword.enchants()
        );
        client.send_close_window(UPGRADES_WINDOW_ID).await?;
    }

    // 6. Drink Invisibility Potion (8206) -> verify opponent client receives EntityEquipment(slot=1..=4, None) hiding armor!
    let drinker_uuid = clients[0].3; // 1.8.9 player
    let drinker_team = bw_api.player_team(drinker_uuid).expect("drinker team");
    let drinker_eid = handle
        .get_player(drinker_uuid)
        .expect("drinker snap")
        .entity_id;
    let opp_idx = clients
        .iter()
        .position(|(_, _, _, u)| bw_api.player_team(*u) != Some(drinker_team))
        .expect("expected an opponent on a different team");

    // Move opponent within drinker's loaded chunks (view_distance=2) so chunk-scoped entity
    // tracking spawns drinker to opponent before drinking Invisibility.
    let drinker_loc = handle
        .get_player(drinker_uuid)
        .expect("drinker snap")
        .location;
    let opp_uuid = clients[opp_idx].3;
    let opp_obs = a05777mc_types::Location::new(
        drinker_loc.x + 4.0,
        drinker_loc.y,
        drinker_loc.z,
        0.0,
        0.0,
        true,
    );
    handle.teleport_player(opp_uuid, opp_obs)?;
    // Flush any queued packets on opponent before drinking
    let _ = clients[opp_idx]
        .2
        .collect_for(Duration::from_millis(160), true)
        .await?;

    let invis_pot = ItemStack::new(373, 1, 8206)
        .with_custom_potion_effects(&[CustomPotionEffect::new(14, 0, 600)])
        .with_display("§f隐身药水 §7(30秒)", ["§7饮用后完全隐身 30 秒"])
        .with_hide_flags(hide_flags::POTION_EFFECTS);
    assert!(handle.set_player_slot(drinker_uuid, 44, Some(invis_pot.clone())));
    clients[0].2.send_held_item_change(8).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    clients[0].2.send_use_item(Some(invis_pot)).await?;

    let mut hidden_armor_slots: HashSet<i16> = HashSet::new();
    let mut saw_invis_meta = false;
    let (opp_ver, opp_name, opp_client, _) = &mut clients[opp_idx];
    opp_client
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::EntityEquipment {
                    entity_id,
                    slot,
                    item: None,
                } if *entity_id == drinker_eid && (1..=4).contains(slot) => {
                    hidden_armor_slots.insert(*slot);
                }
                PlayClientbound::EntityMetadata {
                    entity_id,
                    metadata,
                } if *entity_id == drinker_eid => {
                    if let Some(MetadataValue::Byte(flags)) = metadata.get(0) {
                        if (*flags & 0x20) != 0 {
                            saw_invis_meta = true;
                        }
                    }
                }
                _ => {}
            }
            (hidden_armor_slots.len() == 4 && saw_invis_meta).then_some(())
        })
        .await
        .with_context(|| {
            format!(
                "{opp_name} ({opp_ver}): expected EntityEquipment(1..=4, None) + invisible metadata, got slots={hidden_armor_slots:?}, meta={saw_invis_meta}"
            )
        })?;
    assert_eq!(
        hidden_armor_slots,
        HashSet::from([1, 2, 3, 4]),
        "{opp_name} ({opp_ver}): all 4 armor slots must be cleared on Invisibility"
    );

    for (_, _, client, _) in clients {
        client.disconnect().await?;
    }
    server.shutdown();
    Ok(())
}

fn verify_shop_tab_slots(
    ver: ProtocolVersion,
    name: &str,
    tab_slot: usize,
    slots: &[Slot],
) {
    assert_eq!(slots.len(), 54, "{name} ({ver}) tab {tab_slot}: expected 54 chest slots");

    // Verify all 8 category tabs (slots 0..8)
    for (cat_slot, slot) in slots.iter().enumerate().take(8) {
        let icon = slot.as_ref().unwrap_or_else(|| {
            panic!("{name} ({ver}) tab {tab_slot}: missing category icon at slot {cat_slot}")
        });
        let disp = icon.display_name().unwrap_or_else(|| {
            panic!("{name} ({ver}) tab {tab_slot}: category {cat_slot} missing display.Name")
        });
        assert!(
            contains_chinese(&disp),
            "{name} ({ver}) tab {tab_slot}: category {cat_slot} name not Chinese: {disp:?}"
        );
        assert!(
            icon.lore().iter().any(|l| contains_chinese(l)),
            "{name} ({ver}) tab {tab_slot}: category {cat_slot} missing Chinese lore"
        );
    }

    // Verify separator row (slots 9..18): active tab has Lime Glass Pane (160:5), others Gray (160:7) with blank "§8 "
    for (sep, slot) in slots.iter().enumerate().take(18).skip(9) {
        let pane = slot.as_ref().unwrap_or_else(|| {
            panic!("{name} ({ver}) tab {tab_slot}: missing separator pane at slot {sep}")
        });
        let disp = pane.display_name().unwrap_or_else(|| {
            panic!("{name} ({ver}) tab {tab_slot}: separator pane {sep} missing display.Name")
        });
        if sep == 9 + tab_slot {
            assert_eq!(
                (pane.item_id, pane.damage),
                (160, 5),
                "{name} ({ver}) tab {tab_slot}: active separator slot {sep} must be Lime Glass Pane (160:5)"
            );
            assert!(
                disp.contains("当前分类"),
                "{name} ({ver}) tab {tab_slot}: active separator name mismatch: {disp:?}"
            );
        } else {
            assert_eq!(
                (pane.item_id, pane.damage),
                (160, 7),
                "{name} ({ver}) tab {tab_slot}: inactive separator slot {sep} must be Gray Glass Pane (160:7)"
            );
            assert!(
                !disp.is_empty() && strip_legacy_formatting(&disp).trim().is_empty(),
                "{name} ({ver}) tab {tab_slot}: inactive separator {sep} must have blank '§8 ' name, got {disp:?}"
            );
            assert!(
                !disp.contains("Glass") && !disp.contains("Pane"),
                "{name} ({ver}) tab {tab_slot}: leaked vanilla pane name: {disp:?}"
            );
        }
        assert!(
            pane.lore().iter().any(|l| contains_chinese(l)),
            "{name} ({ver}) tab {tab_slot}: separator {sep} missing Chinese lore"
        );
    }

    // Verify EVERY non-empty shop item (slot >= 18) has custom display_name + price lore + click/shortage status lore
    let mut item_count = 0usize;
    for (slot_idx, slot) in slots.iter().enumerate().skip(18) {
        let Some(item) = slot else { continue };
        item_count += 1;
        let disp = item.display_name().unwrap_or_else(|| {
            panic!("{name} ({ver}) tab {tab_slot} slot {slot_idx}: missing display.Name")
        });
        assert!(
            contains_chinese(&disp) || disp.contains("TNT"),
            "{name} ({ver}) tab {tab_slot} slot {slot_idx}: raw/non-Chinese item name {disp:?}"
        );
        let lore = item.lore();
        assert!(
            lore.iter().any(|l| l.contains("价格：")),
            "{name} ({ver}) tab {tab_slot} slot {slot_idx}: missing price lore: {lore:?}"
        );
        assert!(
            lore.iter().any(|l| l.contains("点击购买") || l.contains("不足")),
            "{name} ({ver}) tab {tab_slot} slot {slot_idx}: missing click/shortage status lore: {lore:?}"
        );
    }
    assert!(
        item_count >= 3,
        "{name} ({ver}) tab {tab_slot}: expected at least 3 shop items, got {item_count}"
    );

    // Tab 6 (Potions): Speed II, Jump V, Invisibility (canonical 8206) + HideFlags + CustomPotionEffects
    if tab_slot == 6 {
        let speed = slots[19].as_ref().expect("speed potion");
        assert_eq!((speed.item_id, speed.damage), (373, 8226), "{name} ({ver}): Speed II");
        assert!(speed.display_name().is_some_and(|n| n.contains("速度 II")));
        assert!(speed.hide_flags().unwrap_or(0) & hide_flags::POTION_EFFECTS != 0);
        assert_custom_potion_effect(speed, 1, 1, 900, &format!("{name} ({ver}) Speed II"));

        let jump = slots[20].as_ref().expect("jump potion");
        assert_eq!((jump.item_id, jump.damage), (373, 8203), "{name} ({ver}): Jump V");
        assert!(jump.display_name().is_some_and(|n| n.contains("跳跃提升 V")));
        assert!(jump.hide_flags().unwrap_or(0) & hide_flags::POTION_EFFECTS != 0);
        assert_custom_potion_effect(jump, 8, 4, 900, &format!("{name} ({ver}) Jump V"));

        let invis = slots[21].as_ref().expect("invis potion");
        assert_eq!(
            (invis.item_id, invis.damage),
            (373, 8206),
            "{name} ({ver}): Invisibility potion must be canonical 373:8206"
        );
        assert!(invis.display_name().is_some_and(|n| n.contains("隐身药水")));
        assert!(invis.hide_flags().unwrap_or(0) & hide_flags::POTION_EFFECTS != 0);
        assert_custom_potion_effect(invis, 14, 0, 600, &format!("{name} ({ver}) Invisibility"));
    }

    // Tab 7 (Utility): Dream Defender, Fireball, Bridge Egg, Bedbug, Magic Milk, Pop-Up Tower
    if tab_slot == 7 {
        let bedbug = slots[20].as_ref().expect("bedbug");
        assert_eq!(bedbug.item_id, 332);
        assert!(bedbug.display_name().is_some_and(|n| n.contains("床虱")));

        let defender = slots[21].as_ref().expect("dream defender");
        assert_eq!(defender.item_id, 383);
        let expected_egg_dmg = if ver.protocol < 393 { 56 } else { 99 };
        assert_eq!(
            defender.damage, expected_egg_dmg,
            "{name} ({ver}): Dream Defender spawn egg damage mismatch"
        );
        assert!(defender.display_name().is_some_and(|n| n.contains("梦境守护者")));

        let fireball = slots[22].as_ref().expect("fireball");
        assert_eq!(fireball.item_id, 385);
        assert!(fireball.display_name().is_some_and(|n| n.contains("火球")));

        let bridge_egg = slots[28].as_ref().expect("bridge egg");
        assert_eq!(bridge_egg.item_id, 344);
        assert!(bridge_egg.display_name().is_some_and(|n| n.contains("搭路蛋")));

        let magic_milk = slots[29].as_ref().expect("magic milk");
        assert_eq!(magic_milk.item_id, 335);
        assert!(magic_milk.display_name().is_some_and(|n| n.contains("魔法牛奶")));

        let popup_tower = slots[31].as_ref().expect("popup tower");
        assert_eq!(popup_tower.item_id, 54);
        assert!(popup_tower.display_name().is_some_and(|n| n.contains("紧凑型防御塔")));
    }
}

// ===========================================================================
// Test 3: Independent Raw Wire Byte Slot & Data Component Verification
//         (Standalone binary parser — DOES NOT call `items::decode_slot`!)
// ===========================================================================

struct RawCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> RawCursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        if self.pos + n > self.buf.len() {
            bail!(
                "unexpected EOF: need {n} bytes at pos {}, total len {}",
                self.pos,
                self.buf.len()
            );
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn read_u8(&mut self) -> anyhow::Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_i8(&mut self) -> anyhow::Result<i8> {
        Ok(self.read_u8()? as i8)
    }

    fn read_bool(&mut self) -> anyhow::Result<bool> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => bail!("invalid bool byte 0x{other:02X}"),
        }
    }

    fn read_u16(&mut self) -> anyhow::Result<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_i16(&mut self) -> anyhow::Result<i16> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    fn read_i32(&mut self) -> anyhow::Result<i32> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i64(&mut self) -> anyhow::Result<i64> {
        let b = self.read_bytes(8)?;
        Ok(i64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_varint(&mut self) -> anyhow::Result<i32> {
        let mut result: u32 = 0;
        let mut shift = 0u32;
        loop {
            let b = self.read_u8()?;
            result |= u32::from(b & 0x7F) << shift;
            if (b & 0x80) == 0 {
                return Ok(result as i32);
            }
            shift += 7;
            if shift >= 35 {
                bail!("VarInt exceeds 5 bytes");
            }
        }
    }

    fn read_mc_string(&mut self) -> anyhow::Result<String> {
        let len = self.read_varint()?;
        if len < 0 {
            bail!("negative string length {len}");
        }
        let bytes = self.read_bytes(len as usize)?;
        Ok(std::str::from_utf8(bytes)?.to_string())
    }

    fn read_nbt_str(&mut self) -> anyhow::Result<String> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_bytes(len)?;
        decode_modified_utf8_standalone(bytes)
    }
}

fn decode_modified_utf8_standalone(bytes: &[u8]) -> anyhow::Result<String> {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Ok(s.to_string());
    }
    let mut u16s = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 < 0x80 {
            u16s.push(u16::from(b0));
            i += 1;
        } else if (b0 & 0xE0) == 0xC0 {
            let b1 = *bytes.get(i + 1).context("truncated 2-byte MUTF-8")?;
            u16s.push(((u16::from(b0 & 0x1F)) << 6) | u16::from(b1 & 0x3F));
            i += 2;
        } else if (b0 & 0xF0) == 0xE0 {
            let b1 = *bytes.get(i + 1).context("truncated 3-byte MUTF-8")?;
            let b2 = *bytes.get(i + 2).context("truncated 3-byte MUTF-8")?;
            u16s.push(
                ((u16::from(b0 & 0x0F)) << 12)
                    | ((u16::from(b1 & 0x3F)) << 6)
                    | u16::from(b2 & 0x3F),
            );
            i += 3;
        } else {
            bail!("invalid MUTF-8 lead byte 0x{b0:02X}");
        }
    }
    Ok(String::from_utf16(&u16s)?)
}

#[derive(Clone, Debug, PartialEq)]
enum RawNbt {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<RawNbt>),
    Compound(Vec<(String, RawNbt)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl RawNbt {
    fn as_compound(&self) -> Option<&[(String, RawNbt)]> {
        match self {
            RawNbt::Compound(entries) => Some(entries),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&RawNbt> {
        self.as_compound()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            RawNbt::String(s) => Some(s),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[RawNbt]> {
        match self {
            RawNbt::List(items) => Some(items),
            _ => None,
        }
    }
}

fn read_raw_nbt_payload(cur: &mut RawCursor<'_>, tag_id: u8) -> anyhow::Result<RawNbt> {
    match tag_id {
        1 => Ok(RawNbt::Byte(cur.read_i8()?)),
        2 => Ok(RawNbt::Short(cur.read_i16()?)),
        3 => Ok(RawNbt::Int(cur.read_i32()?)),
        4 => Ok(RawNbt::Long(cur.read_i64()?)),
        5 => Ok(RawNbt::Float(f32::from_bits(cur.read_i32()? as u32))),
        6 => Ok(RawNbt::Double(f64::from_bits(cur.read_i64()? as u64))),
        7 => {
            let len = cur.read_i32()?;
            if len < 0 {
                bail!("negative ByteArray len");
            }
            Ok(RawNbt::ByteArray(cur.read_bytes(len as usize)?.to_vec()))
        }
        8 => Ok(RawNbt::String(cur.read_nbt_str()?)),
        9 => {
            let elem_tag = cur.read_u8()?;
            let len = cur.read_i32()?;
            if len < 0 {
                bail!("negative List len");
            }
            let mut items = Vec::with_capacity(len as usize);
            for _ in 0..len {
                items.push(read_raw_nbt_payload(cur, elem_tag)?);
            }
            Ok(RawNbt::List(items))
        }
        10 => {
            let mut entries = Vec::new();
            loop {
                let child_tag = cur.read_u8()?;
                if child_tag == 0 {
                    return Ok(RawNbt::Compound(entries));
                }
                let key = cur.read_nbt_str()?;
                let val = read_raw_nbt_payload(cur, child_tag)?;
                entries.push((key, val));
            }
        }
        11 => {
            let len = cur.read_i32()?;
            if len < 0 {
                bail!("negative IntArray len");
            }
            let mut out = Vec::with_capacity(len as usize);
            for _ in 0..len {
                out.push(cur.read_i32()?);
            }
            Ok(RawNbt::IntArray(out))
        }
        12 => {
            let len = cur.read_i32()?;
            if len < 0 {
                bail!("negative LongArray len");
            }
            let mut out = Vec::with_capacity(len as usize);
            for _ in 0..len {
                out.push(cur.read_i64()?);
            }
            Ok(RawNbt::LongArray(out))
        }
        other => bail!("unknown NBT tag id {other}"),
    }
}

fn read_raw_slot_nbt(cur: &mut RawCursor<'_>, anonymous_network: bool) -> anyhow::Result<Option<RawNbt>> {
    let tag_id = cur.read_u8()?;
    if tag_id == 0 {
        return Ok(None);
    }
    if tag_id != 10 {
        bail!("expected TAG_Compound (0x0A) for slot NBT, got 0x{tag_id:02X}");
    }
    if !anonymous_network {
        let _root_name = cur.read_nbt_str()?;
    }
    Ok(Some(read_raw_nbt_payload(cur, 10)?))
}

fn read_raw_network_text_nbt(cur: &mut RawCursor<'_>) -> anyhow::Result<RawNbt> {
    let tag_id = cur.read_u8()?;
    if !matches!(tag_id, 8..=10) {
        bail!("expected TAG_String/TAG_List/TAG_Compound for network text NBT, got 0x{tag_id:02X}");
    }
    read_raw_nbt_payload(cur, tag_id)
}

#[derive(Clone, Copy, Debug)]
struct ExpectedComponentIds {
    custom_data: i32,
    damage: i32,
    unbreakable: i32,
    custom_name: i32,
    lore: i32,
    enchantments: i32,
    attribute_modifiers: i32,
    hide_additional_tooltip: Option<i32>,
    hide_tooltip: Option<i32>,
    tooltip_display: Option<i32>,
    dyed_color: i32,
    potion_contents: i32,
}

/// Independent hardcoded Mojang `minecraft:data_component_type` numeric ID table for `766..=778`.
fn expected_component_ids(proto: i32) -> ExpectedComponentIds {
    match proto {
        766 => ExpectedComponentIds {
            custom_data: 0,
            damage: 3,
            unbreakable: 4,
            custom_name: 5,
            lore: 7,
            enchantments: 9,
            attribute_modifiers: 12,
            hide_additional_tooltip: Some(14),
            hide_tooltip: Some(15),
            tooltip_display: None,
            dyed_color: 24,
            potion_contents: 31,
        },
        769 => ExpectedComponentIds {
            custom_data: 0,
            damage: 3,
            unbreakable: 4,
            custom_name: 5,
            lore: 8,
            enchantments: 10,
            attribute_modifiers: 13,
            hide_additional_tooltip: Some(15),
            hide_tooltip: Some(16),
            tooltip_display: None,
            dyed_color: 34,
            potion_contents: 41,
        },
        770 => ExpectedComponentIds {
            custom_data: 0,
            damage: 3,
            unbreakable: 4,
            custom_name: 5,
            lore: 8,
            enchantments: 10,
            attribute_modifiers: 13,
            hide_additional_tooltip: None,
            hide_tooltip: None,
            tooltip_display: Some(15),
            dyed_color: 35,
            potion_contents: 42,
        },
        774 => ExpectedComponentIds {
            custom_data: 0,
            damage: 3,
            unbreakable: 4,
            custom_name: 6,
            lore: 11,
            enchantments: 13,
            attribute_modifiers: 16,
            hide_additional_tooltip: None,
            hide_tooltip: None,
            tooltip_display: Some(18),
            dyed_color: 42,
            potion_contents: 49,
        },
        775 => ExpectedComponentIds {
            custom_data: 0,
            damage: 3,
            unbreakable: 4,
            custom_name: 6,
            lore: 11,
            enchantments: 13,
            attribute_modifiers: 16,
            hide_additional_tooltip: None,
            hide_tooltip: None,
            tooltip_display: Some(18),
            dyed_color: 44,
            potion_contents: 51,
        },
        778 | 779 => ExpectedComponentIds {
            custom_data: 0,
            damage: 3,
            unbreakable: 4,
            custom_name: 6,
            lore: 11,
            enchantments: 13,
            attribute_modifiers: 16,
            hide_additional_tooltip: None,
            hide_tooltip: None,
            tooltip_display: Some(18),
            dyed_color: 48,
            potion_contents: 54,
        },
        other => panic!("unexpected protocol {other} for expected_component_ids"),
    }
}

/// Independent hardcoded Mojang numeric item ID table across all 13 tested protocols.
fn expected_wire_item_id(proto: i32, item_name: &str) -> i32 {
    if proto < 393 {
        return match item_name {
            "compass" => 345,
            "nether_star" => 399,
            "eye_of_ender" => 381,
            "red_bed" | "light_blue_bed" | "yellow_bed" => 355,
            "lime_dye" | "gray_dye" => 351,
            "feather" => 288,
            "iron_golem_spawn_egg" => 383,
            "potion" => 373,
            "leather_helmet" => 298,
            other => panic!("unknown legacy item {other}"),
        };
    }
    match (proto, item_name) {
        (404, "compass") => 567,
        (404, "nether_star") => 710,
        (404, "eye_of_ender") => 637,
        (404, "red_bed") => 610,
        (404, "light_blue_bed") => 599,
        (404, "yellow_bed") => 600,
        (404, "lime_dye") => 587,
        (404, "gray_dye") => 585,
        (404, "feather") => 505,
        (404, "iron_golem_spawn_egg") => 653, // ghast_spawn_egg fallback pre-1.19.3
        (404, "potion") => 629,
        (404, "leather_helmet") => 515,

        (498, "compass") => 621,
        (498, "nether_star") => 775,
        (498, "eye_of_ender") => 695,
        (498, "red_bed") => 668,
        (498, "light_blue_bed") => 657,
        (498, "yellow_bed") => 658,
        (498, "lime_dye") => 641,
        (498, "gray_dye") => 639,
        (498, "feather") => 553,
        (498, "iron_golem_spawn_egg") => 713, // ghast_spawn_egg fallback pre-1.19.3
        (498, "potion") => 687,
        (498, "leather_helmet") => 563,

        (754, "compass") => 683,
        (754, "nether_star") => 844,
        (754, "eye_of_ender") => 757,
        (754, "red_bed") => 730,
        (754, "light_blue_bed") => 719,
        (754, "yellow_bed") => 720,
        (754, "lime_dye") => 701,
        (754, "gray_dye") => 703,
        (754, "feather") => 617,
        (754, "iron_golem_spawn_egg") => 776, // ghast_spawn_egg fallback pre-1.19.3
        (754, "potion") => 749,
        (754, "leather_helmet") => 622,

        (765, "compass") => 925,
        (765, "nether_star") => 1103,
        (765, "eye_of_ender") => 1003,
        (765, "red_bed") => 975,
        (765, "light_blue_bed") => 964,
        (765, "yellow_bed") => 965,
        (765, "lime_dye") => 946,
        (765, "gray_dye") => 948,
        (765, "feather") => 848,
        (765, "iron_golem_spawn_egg") => 1035,
        (765, "potion") => 995,
        (765, "leather_helmet") => 853,

        (766, "compass") => 928,
        (766, "nether_star") => 1110,
        (766, "eye_of_ender") => 1006,
        (766, "red_bed") => 978,
        (766, "light_blue_bed") => 967,
        (766, "yellow_bed") => 968,
        (766, "lime_dye") => 949,
        (766, "gray_dye") => 951,
        (766, "feather") => 851,
        (766, "iron_golem_spawn_egg") => 1040,
        (766, "potion") => 998,
        (766, "leather_helmet") => 856,

        (769, "compass") => 961,
        (769, "nether_star") => 1161,
        (769, "eye_of_ender") => 1055,
        (769, "red_bed") => 1027,
        (769, "light_blue_bed") => 1016,
        (769, "yellow_bed") => 1017,
        (769, "lime_dye") => 998,
        (769, "gray_dye") => 1000,
        (769, "feather") => 882,
        (769, "iron_golem_spawn_egg") => 1089,
        (769, "potion") => 1048,
        (769, "leather_helmet") => 887,

        (770, "compass") => 972,
        (770, "nether_star") => 1172,
        (770, "eye_of_ender") => 1066,
        (770, "red_bed") => 1038,
        (770, "light_blue_bed") => 1027,
        (770, "yellow_bed") => 1028,
        (770, "lime_dye") => 1009,
        (770, "gray_dye") => 1011,
        (770, "feather") => 891,
        (770, "iron_golem_spawn_egg") => 1100,
        (770, "potion") => 1059,
        (770, "leather_helmet") => 896,

        (774, "compass") => 1034,
        (774, "nether_star") => 1240,
        (774, "eye_of_ender") => 1128,
        (774, "red_bed") => 1100,
        (774, "light_blue_bed") => 1089,
        (774, "yellow_bed") => 1090,
        (774, "lime_dye") => 1071,
        (774, "gray_dye") => 1073,
        (774, "feather") => 949,
        (774, "iron_golem_spawn_egg") => 1167,
        (774, "potion") => 1121,
        (774, "leather_helmet") => 954,

        (775, "compass") => 1035,
        (775, "nether_star") => 1241,
        (775, "eye_of_ender") => 1129,
        (775, "red_bed") => 1101,
        (775, "light_blue_bed") => 1090,
        (775, "yellow_bed") => 1091,
        (775, "lime_dye") => 1072,
        (775, "gray_dye") => 1074,
        (775, "feather") => 950,
        (775, "iron_golem_spawn_egg") => 1168,
        (775, "potion") => 1122,
        (775, "leather_helmet") => 955,

        (778 | 779, "compass") => 1175,
        (778 | 779, "nether_star") => 1416,
        (778 | 779, "eye_of_ender") => 1302,
        (778 | 779, "red_bed") => 1257,
        (778 | 779, "light_blue_bed") => 1246,
        (778 | 779, "yellow_bed") => 1247,
        (778 | 779, "lime_dye") => 1228,
        (778 | 779, "gray_dye") => 1230,
        (778 | 779, "feather") => 1086,
        (778 | 779, "iron_golem_spawn_egg") => 1342,
        (778 | 779, "potion") => 1295,
        (778 | 779, "leather_helmet") => 1091,

        other => panic!("unexpected (proto, item) lookup: {other:?}"),
    }
}

#[derive(Debug)]
struct ParsedPotionContents {
    potion_id: Option<i32>,
    _custom_color: Option<i32>,
    effects: Vec<(i32, i32, i32)>,
}

#[derive(Debug, Default)]
struct ParsedRawComponentPatch {
    comp_ids: Vec<i32>,
    custom_name: Option<RawNbt>,
    lore: Option<Vec<RawNbt>>,
    enchantments: Vec<(i32, i32)>,
    dyed_color: Option<i32>,
    unbreakable: bool,
    hide_additional_tooltip: bool,
    attribute_modifiers_hidden: bool,
    tooltip_display: Option<(bool, Vec<i32>)>,
    potion_contents: Option<ParsedPotionContents>,
}

#[derive(Debug)]
struct ParsedRawSlot {
    wire_item_id: i32,
    count: i32,
    legacy_damage: Option<i16>,
    legacy_nbt: Option<RawNbt>,
    components: Option<ParsedRawComponentPatch>,
}

fn parse_raw_slot_standalone(
    cur: &mut RawCursor<'_>,
    proto: i32,
) -> anyhow::Result<Option<ParsedRawSlot>> {
    if proto < 393 {
        let raw_id = cur.read_i16()?;
        if raw_id < 0 {
            return Ok(None);
        }
        let count = i32::from(cur.read_i8()?);
        let damage = cur.read_i16()?;
        let nbt = read_raw_slot_nbt(cur, false)?;
        return Ok(Some(ParsedRawSlot {
            wire_item_id: i32::from(raw_id),
            count,
            legacy_damage: Some(damage),
            legacy_nbt: nbt,
            components: None,
        }));
    }
    if proto < 766 {
        let present = cur.read_bool()?;
        if !present {
            return Ok(None);
        }
        let wire_id = cur.read_varint()?;
        let count = i32::from(cur.read_i8()?);
        let anonymous_network = proto >= 764;
        let nbt = read_raw_slot_nbt(cur, anonymous_network)?;
        return Ok(Some(ParsedRawSlot {
            wire_item_id: wire_id,
            count,
            legacy_damage: None,
            legacy_nbt: nbt,
            components: None,
        }));
    }

    // 1.20.5+ (>= 766): Data Component Slot format
    let count = cur.read_varint()?;
    if count <= 0 {
        return Ok(None);
    }
    let wire_id = cur.read_varint()?;
    let added = cur.read_varint()?;
    let removed = cur.read_varint()?;
    if added < 0 || removed < 0 {
        bail!("negative component counts added={added}, removed={removed} on proto {proto}");
    }

    let cids = expected_component_ids(proto);
    let mut patch = ParsedRawComponentPatch::default();
    let mut seen_ids: HashSet<i32> = HashSet::new();

    for _ in 0..added {
        let cid = cur.read_varint()?;
        if !seen_ids.insert(cid) {
            bail!("DUPLICATE data component ID {cid} inside single item patch on proto {proto}!");
        }
        patch.comp_ids.push(cid);

        if cid == cids.custom_name {
            patch.custom_name = Some(read_raw_network_text_nbt(cur)?);
        } else if cid == cids.lore {
            let line_cnt = cur.read_varint()?;
            let mut lines = Vec::with_capacity(line_cnt.max(0) as usize);
            for _ in 0..line_cnt {
                lines.push(read_raw_network_text_nbt(cur)?);
            }
            patch.lore = Some(lines);
        } else if cid == cids.enchantments {
            let cnt = cur.read_varint()?;
            for _ in 0..cnt {
                let eid = cur.read_varint()?;
                let lvl = cur.read_varint()?;
                patch.enchantments.push((eid, lvl));
            }
            if proto < 770 {
                let _show_in_tooltip = cur.read_bool()?;
            }
        } else if cid == cids.attribute_modifiers {
            let cnt = cur.read_varint()?;
            if cnt != 0 {
                bail!("unexpected non-zero attribute_modifiers entries ({cnt}) on proto {proto}");
            }
            if proto < 770 {
                let show_in_tooltip = cur.read_bool()?;
                patch.attribute_modifiers_hidden = !show_in_tooltip;
            }
        } else if Some(cid) == cids.hide_additional_tooltip {
            // 0-byte unit payload
            patch.hide_additional_tooltip = true;
        } else if Some(cid) == cids.hide_tooltip {
            bail!("hide_tooltip (id {cid}) must NEVER be emitted on proto {proto} because it hides custom_name and lore!");
        } else if Some(cid) == cids.tooltip_display {
            if proto >= 778 {
                let _split_lines = cur.read_bool()?;
            }
            let hide_tooltip = cur.read_bool()?;
            let hidden_cnt = cur.read_varint()?;
            let mut hidden = Vec::with_capacity(hidden_cnt.max(0) as usize);
            for _ in 0..hidden_cnt {
                hidden.push(cur.read_varint()?);
            }
            patch.tooltip_display = Some((hide_tooltip, hidden));
        } else if cid == cids.dyed_color {
            let rgb = cur.read_i32()?;
            if proto < 770 {
                let _show_in_tooltip = cur.read_bool()?;
            }
            patch.dyed_color = Some(rgb);
        } else if cid == cids.potion_contents {
            let pot_id = if cur.read_bool()? {
                Some(cur.read_varint()?)
            } else {
                None
            };
            let custom_color = if cur.read_bool()? {
                Some(cur.read_i32()?)
            } else {
                None
            };
            let eff_cnt = cur.read_varint()?;
            let mut effs = Vec::with_capacity(eff_cnt.max(0) as usize);
            for _ in 0..eff_cnt {
                let eid = cur.read_varint()?;
                let amp = cur.read_varint()?;
                let dur = cur.read_varint()?;
                let _ambient = cur.read_bool()?;
                let _show_particles = cur.read_bool()?;
                let _show_icon = cur.read_bool()?;
                if cur.read_bool()? {
                    bail!("unexpected nested hidden_effect on proto {proto}");
                }
                effs.push((eid, amp, dur));
            }
            if proto >= 768 && cur.read_bool()? {
                let _custom_name = cur.read_mc_string()?;
            }
            patch.potion_contents = Some(ParsedPotionContents {
                potion_id: pot_id,
                _custom_color: custom_color,
                effects: effs,
            });
        } else if cid == cids.unbreakable {
            if proto < 770 {
                let _show_in_tooltip = cur.read_bool()?;
            }
            patch.unbreakable = true;
        } else if cid == cids.damage {
            let _dmg = cur.read_varint()?;
        } else if cid == cids.custom_data {
            let tag = cur.read_u8()?;
            if tag != 10 {
                bail!("expected TAG_Compound for custom_data, got 0x{tag:02X}");
            }
            let _ = read_raw_nbt_payload(cur, 10)?;
        } else {
            bail!("unexpected data component ID {cid} on proto {proto}");
        }
    }
    for _ in 0..removed {
        let _ = cur.read_varint()?;
    }

    Ok(Some(ParsedRawSlot {
        wire_item_id: wire_id,
        count,
        legacy_damage: None,
        legacy_nbt: None,
        components: Some(patch),
    }))
}

fn parse_raw_set_slot_packet(
    payload: &[u8],
    proto: i32,
) -> anyhow::Result<(i32, i16, Option<ParsedRawSlot>)> {
    let mut cur = RawCursor::new(payload);
    let window_id = if proto >= 768 {
        cur.read_varint()?
    } else {
        i32::from(cur.read_i8()?)
    };
    if proto >= 756 {
        let _state_id = cur.read_varint()?;
    }
    let slot = cur.read_i16()?;
    let item = parse_raw_slot_standalone(&mut cur, proto)?;
    if cur.remaining() != 0 {
        bail!(
            "SetSlot had {} trailing bytes on proto {proto}",
            cur.remaining()
        );
    }
    Ok((window_id, slot, item))
}

fn parse_raw_window_items_packet(
    payload: &[u8],
    proto: i32,
) -> anyhow::Result<(i32, Vec<Option<ParsedRawSlot>>)> {
    let mut cur = RawCursor::new(payload);
    let window_id = if proto >= 768 {
        cur.read_varint()?
    } else {
        i32::from(cur.read_u8()?)
    };
    let count = if proto >= 756 {
        let _state_id = cur.read_varint()?;
        cur.read_varint()? as usize
    } else {
        cur.read_i16()? as usize
    };
    let mut slots = Vec::with_capacity(count);
    for _ in 0..count {
        slots.push(parse_raw_slot_standalone(&mut cur, proto)?);
    }
    if proto >= 756 {
        let _carried = parse_raw_slot_standalone(&mut cur, proto)?;
    }
    if cur.remaining() != 0 {
        bail!(
            "WindowItems had {} trailing bytes on proto {proto}",
            cur.remaining()
        );
    }
    Ok((window_id, slots))
}

/// Verifies `italic: false` and explicit non-`dark_purple` color on a `1.14–1.20.4` JSON text component.
fn assert_json_text_no_italic_and_explicit_color(val: &serde_json::Value, ctx: &str) {
    let obj = val
        .as_object()
        .unwrap_or_else(|| panic!("{ctx}: expected JSON object text component, got {val}"));
    assert_eq!(
        obj.get("italic").and_then(|v| v.as_bool()),
        Some(false),
        "{ctx}: root JSON component must explicitly set italic=false: {val}"
    );
    let root_text = obj.get("text").and_then(|v| v.as_str()).unwrap_or("");
    if !root_text.is_empty() || obj.get("extra").is_none() {
        let color = obj
            .get("color")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("{ctx}: JSON text node missing explicit color: {val}"));
        assert_ne!(
            color, "dark_purple",
            "{ctx}: unexpected dark_purple color on item text: {val}"
        );
    }
    if let Some(extra) = obj.get("extra").and_then(|v| v.as_array()) {
        for (i, child) in extra.iter().enumerate() {
            let cobj = child
                .as_object()
                .unwrap_or_else(|| panic!("{ctx}: extra[{i}] not an object: {child}"));
            assert_eq!(
                cobj.get("italic").and_then(|v| v.as_bool()),
                Some(false),
                "{ctx}: extra[{i}] must explicitly set italic=false: {child}"
            );
            let color = cobj
                .get("color")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| {
                    panic!("{ctx}: extra[{i}] missing explicit color (would inherit dark_purple!): {child}")
                });
            assert_ne!(
                color, "dark_purple",
                "{ctx}: extra[{i}] unexpectedly dark_purple: {child}"
            );
        }
    }
}

/// Verifies `italic: 0b` and explicit non-`dark_purple` color on a `1.20.6–26.4` Network NBT text component.
fn assert_nbt_text_no_italic_and_explicit_color(nbt: &RawNbt, ctx: &str) {
    assert_eq!(
        nbt.get("italic"),
        Some(&RawNbt::Byte(0)),
        "{ctx}: root NBT text component must set italic=0b: {nbt:?}"
    );
    let root_text = nbt.get("text").and_then(RawNbt::as_str).unwrap_or("");
    if !root_text.is_empty() || nbt.get("extra").is_none() {
        let color = nbt
            .get("color")
            .and_then(RawNbt::as_str)
            .unwrap_or_else(|| panic!("{ctx}: NBT text node missing explicit color: {nbt:?}"));
        assert_ne!(
            color, "dark_purple",
            "{ctx}: unexpected dark_purple color in NBT text: {nbt:?}"
        );
    }
    if let Some(extra) = nbt.get("extra").and_then(RawNbt::as_list) {
        for (i, child) in extra.iter().enumerate() {
            assert_eq!(
                child.get("italic"),
                Some(&RawNbt::Byte(0)),
                "{ctx}: extra[{i}] must set italic=0b: {child:?}"
            );
            let color = child.get("color").and_then(RawNbt::as_str).unwrap_or_else(|| {
                panic!("{ctx}: extra[{i}] missing explicit color (would inherit dark_purple!): {child:?}")
            });
            assert_ne!(
                color, "dark_purple",
                "{ctx}: extra[{i}] unexpectedly dark_purple: {child:?}"
            );
        }
    }
}

#[test]
fn independent_raw_wire_slot_and_component_verification() -> anyhow::Result<()> {
    // All 13 requested protocols + 498 (1.14.4) to verify the exact 1.14 JSON Lore boundary too!
    let protocols: [i32; 14] = [
        47, 316, 340, 404, 498, 754, 765, 766, 769, 770, 774, 775, 778, 779,
    ];

    // Real Lobby + BedWars Shop + Upgrades + Dyed Armor + Custom Potion ItemStacks
    let items_under_test: Vec<(&'static str, ItemStack)> = vec![
        ("compass", lobby_hotbar_game_selector()),
        ("nether_star", lobby_hotbar_quick_play()),
        (
            "eye_of_ender",
            ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)
                .with_display("§6§l快速加入对局", ["§7自动为你匹配最快开局的房间"])
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            "red_bed",
            ItemStack::new(ITEM_BED, 1, 14)
                .with_display("§c§l起床战争 · 单人模式", ["§78 支队伍 · 每队 1 人", "§e点击加入单人模式！"])
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            "light_blue_bed",
            ItemStack::new(ITEM_BED, 1, 3)
                .with_display("§b§l起床战争 · 双人模式", ["§78 支队伍 · 每队 2 人"])
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            "yellow_bed",
            ItemStack::new(ITEM_BED, 1, 4)
                .with_display("§e§l起床战争 · 4v4v4v4", ["§74 支队伍 · 每队 4 人"])
                .with_hide_flags(hide_flags::ALL),
        ),
        ("lime_dye", lobby_hotbar_visibility(false)),
        ("gray_dye", lobby_hotbar_visibility(true)),
        (
            "feather",
            ItemStack::new(ITEM_FEATHER, 1, 0)
                .with_display(
                    "§a§l反攻陷阱",
                    [
                        "§7敌人进入基地时己方获得速度 I 与跳跃提升 II（10秒）",
                        "",
                        "普通无颜色说明行",
                        "§a绿字§r重置白字",
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            "iron_golem_spawn_egg",
            ItemStack::new(383, 1, 99)
                .with_display("§a梦境守护者", ["§7价格：§f120 铁锭", "§e点击购买！"])
                .with_hide_flags(hide_flags::ATTRIBUTES | hide_flags::POTION_EFFECTS | hide_flags::UNBREAKABLE),
        ),
        (
            "potion",
            ItemStack::new(373, 1, 8206)
                .with_custom_potion_effects(&[CustomPotionEffect::new(14, 0, 600)])
                .with_display(
                    "§f隐身药水 §7(30秒)",
                    ["§7价格：§22 绿宝石", "§7饮用后完全隐身 30 秒", "§e点击购买！"],
                )
                .with_hide_flags(hide_flags::POTION_EFFECTS),
        ),
        (
            "leather_helmet",
            ItemStack::new(298, 1, 0)
                .with_display("§c§l红队头盔", ["§7团队护甲", "§e无法破坏"])
                .with_leather_color(TeamColor::Red.leather_rgb())
                .with_enchants(&[(0, 2)])
                .with_unbreakable(true)
                .with_hide_flags(hide_flags::ALL),
        ),
    ];

    // Also include lobby_hotbar_stats in WindowItems batch alongside all 12 items above
    let mut window_slots: Vec<Slot> = vec![None; 27];
    for (idx, (_, stack)) in items_under_test.iter().enumerate() {
        window_slots[idx] = Some(stack.clone());
    }
    window_slots[22] = Some(lobby_hotbar_stats());

    for proto in protocols {
        let ver = ProtocolVersion { protocol: proto };
        let mut vt = VersionTranslator::new(ver);

        // A. Verify each item independently via `SetSlot`
        for (slot_idx, (item_name, stack)) in items_under_test.iter().enumerate() {
            let encoded = vt.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: 1,
                slot: slot_idx as i16,
                item: Some(stack.clone()),
            })?;
            assert_eq!(encoded.len(), 1);
            let (wire_pkt_id, wire_payload) = &encoded[0];
            assert_eq!(*wire_pkt_id, ver.clientbound_ids().set_slot);

            let (dec_wid, dec_slot, parsed_opt) = parse_raw_set_slot_packet(wire_payload, proto)
                .with_context(|| format!("SetSlot raw wire parse failed for {item_name} on {ver}"))?;
            assert_eq!(dec_wid, 1);
            assert_eq!(dec_slot, slot_idx as i16);
            let parsed = parsed_opt.unwrap_or_else(|| {
                panic!("empty slot parsed for {item_name} on {ver}")
            });

            verify_parsed_raw_item(proto, item_name, &parsed);
        }

        // B. Verify ALL items together in a real `WindowItems(1)` packet (exact byte alignment + zero trailing bytes)
        let wi_encoded = vt.encode_play_clientbound(&PlayClientbound::WindowItems {
            window_id: 1,
            slots: window_slots.clone(),
        })?;
        assert_eq!(wi_encoded.len(), 1);
        let (wi_pkt_id, wi_payload) = &wi_encoded[0];
        assert_eq!(*wi_pkt_id, ver.clientbound_ids().window_items);

        let (dec_wid, parsed_slots) = parse_raw_window_items_packet(wi_payload, proto)
            .with_context(|| format!("WindowItems raw wire parse failed on {ver}"))?;
        assert_eq!(dec_wid, 1);
        assert_eq!(parsed_slots.len(), 27);
        for (idx, (item_name, _)) in items_under_test.iter().enumerate() {
            let parsed = parsed_slots[idx]
                .as_ref()
                .unwrap_or_else(|| panic!("WindowItems slot {idx} ({item_name}) empty on {ver}"));
            verify_parsed_raw_item(proto, item_name, parsed);
        }
        assert!(parsed_slots[22].is_some(), "WindowItems slot 22 stats emerald missing on {ver}");
        assert!(parsed_slots[26].is_none(), "WindowItems slot 26 must remain empty on {ver}");
    }

    Ok(())
}

fn verify_parsed_raw_item(proto: i32, item_name: &str, parsed: &ParsedRawSlot) {
    let ctx = format!("proto={proto} item={item_name}");

    // 1. Exact Mojang numeric item ID check
    let expected_id = expected_wire_item_id(proto, item_name);
    assert_eq!(
        parsed.wire_item_id, expected_id,
        "{ctx}: Mojang numeric item ID mismatch"
    );
    assert_eq!(parsed.count, 1, "{ctx}: item count mismatch");

    // 2. Era-specific wire checks
    if proto < 393 {
        let dmg = parsed.legacy_damage.expect("legacy damage");
        let nbt = parsed
            .legacy_nbt
            .as_ref()
            .unwrap_or_else(|| panic!("{ctx}: missing legacy NBT"));
        match (proto, item_name) {
            (47 | 316, "red_bed" | "light_blue_bed" | "yellow_bed") => {
                assert_eq!(dmg, 0, "{ctx}: pre-1.12 beds MUST have wire damage == 0");
            }
            (340, "red_bed") => assert_eq!(dmg, 14),
            (340, "light_blue_bed") => assert_eq!(dmg, 3),
            (340, "yellow_bed") => assert_eq!(dmg, 4),
            (_, "lime_dye") => assert_eq!(dmg, 10),
            (_, "gray_dye") => assert_eq!(dmg, 8),
            (47, "iron_golem_spawn_egg") => assert_eq!(dmg, 56),
            (316 | 340, "iron_golem_spawn_egg") => {
                assert_eq!(dmg, 0);
                let ent_id = nbt
                    .get("EntityTag")
                    .and_then(|c| c.get("id"))
                    .and_then(RawNbt::as_str);
                assert_eq!(ent_id, Some("minecraft:ghast"), "{ctx}: EntityTag.id");
            }
            (47, "potion") => assert_eq!(dmg, 8206),
            (316 | 340, "potion") => {
                assert_eq!(dmg, 0);
                assert_eq!(
                    nbt.get("Potion").and_then(RawNbt::as_str),
                    Some("minecraft:invisibility"),
                    "{ctx}: 1.11/1.12 Potion NBT"
                );
            }
            (_, "leather_helmet") => {
                let color = nbt.get("display").and_then(|d| d.get("color"));
                assert_eq!(color, Some(&RawNbt::Int(TeamColor::Red.leather_rgb())));
                assert_eq!(nbt.get("Unbreakable"), Some(&RawNbt::Byte(1)));
                assert!(nbt.get("ench").is_some());
            }
            _ => {}
        }
        return;
    }

    if proto < 766 {
        // 1.13.2 (404), 1.14.4 (498), 1.16.5 (754), 1.20.4 (765): Flattened ID + NBT
        let nbt = parsed
            .legacy_nbt
            .as_ref()
            .unwrap_or_else(|| panic!("{ctx}: missing 1.13-1.20.4 NBT"));
        let disp = nbt
            .get("display")
            .unwrap_or_else(|| panic!("{ctx}: missing display compound"));

        // display.Name MUST be valid JSON with italic:false & explicit non-dark_purple color
        let name_str = disp
            .get("Name")
            .and_then(RawNbt::as_str)
            .unwrap_or_else(|| panic!("{ctx}: missing display.Name"));
        let name_json: serde_json::Value = serde_json::from_str(name_str)
            .unwrap_or_else(|e| panic!("{ctx}: display.Name is not valid JSON ({e}): {name_str}"));
        assert_json_text_no_italic_and_explicit_color(&name_json, &format!("{ctx} display.Name"));

        // 1.14+ (498, 754, 765): display.Lore lines MUST be valid JSON with italic:false & explicit color!
        let lore_list = disp
            .get("Lore")
            .and_then(RawNbt::as_list)
            .unwrap_or_else(|| panic!("{ctx}: missing display.Lore"));
        assert!(!lore_list.is_empty());
        if proto >= 477 {
            for (li, entry) in lore_list.iter().enumerate() {
                let s = entry
                    .as_str()
                    .unwrap_or_else(|| panic!("{ctx}: Lore[{li}] not string"));
                let j: serde_json::Value = serde_json::from_str(s)
                    .unwrap_or_else(|e| panic!("{ctx}: Lore[{li}] not valid JSON ({e}): {s}"));
                assert_json_text_no_italic_and_explicit_color(&j, &format!("{ctx} Lore[{li}]"));
            }
        }

        if item_name == "potion" {
            assert_eq!(
                nbt.get("Potion").and_then(RawNbt::as_str),
                Some("minecraft:invisibility"),
                "{ctx}: Potion NBT"
            );
            if proto >= 764 {
                assert!(
                    nbt.get("custom_potion_effects").is_some()
                        && nbt.get("CustomPotionEffects").is_none(),
                    "{ctx}: 1.20.4 must emit snake_case custom_potion_effects"
                );
            } else {
                assert!(nbt.get("CustomPotionEffects").is_some());
            }
        }
        if item_name == "leather_helmet" {
            assert_eq!(
                disp.get("color"),
                Some(&RawNbt::Int(TeamColor::Red.leather_rgb()))
            );
            assert_eq!(nbt.get("Unbreakable"), Some(&RawNbt::Byte(1)));
            assert!(
                nbt.get("Enchantments").is_some() && nbt.get("ench").is_none(),
                "{ctx}: 1.13+ must emit Enchantments (not legacy ench)"
            );
        }
        return;
    }

    // 1.20.6..=26.4 (>= 766): Data Components!
    let cids = expected_component_ids(proto);
    let patch = parsed
        .components
        .as_ref()
        .unwrap_or_else(|| panic!("{ctx}: missing Data Component patch"));

    // Verify ZERO duplicate component IDs (also enforced in parser)
    let unique: HashSet<i32> = patch.comp_ids.iter().copied().collect();
    assert_eq!(
        unique.len(),
        patch.comp_ids.len(),
        "{ctx}: duplicate component IDs in patch: {:?}",
        patch.comp_ids
    );

    // Every tested item has custom_name and lore with italic=0b and explicit non-dark_purple color
    assert!(
        patch.comp_ids.contains(&cids.custom_name),
        "{ctx}: missing custom_name component (id {})",
        cids.custom_name
    );
    let cname_nbt = patch.custom_name.as_ref().expect("custom_name NBT");
    assert_nbt_text_no_italic_and_explicit_color(cname_nbt, &format!("{ctx} custom_name"));

    assert!(
        patch.comp_ids.contains(&cids.lore),
        "{ctx}: missing lore component (id {})",
        cids.lore
    );
    let lore_nbt = patch.lore.as_ref().expect("lore NBT");
    assert!(!lore_nbt.is_empty());
    for (li, line) in lore_nbt.iter().enumerate() {
        assert_nbt_text_no_italic_and_explicit_color(line, &format!("{ctx} lore[{li}]"));
    }

    // HideFlags translation verification:
    // - 766..=769: attribute_modifiers (show_in_tooltip=false) + hide_additional_tooltip (NEVER hide_tooltip!)
    // - >= 770: tooltip_display (hide_tooltip=false, hidden component IDs)
    if proto < 770 {
        if item_name == "potion" {
            assert!(
                patch.hide_additional_tooltip,
                "{ctx}: expected hide_additional_tooltip (id {:?})",
                cids.hide_additional_tooltip
            );
        } else if matches!(item_name, "leather_helmet" | "iron_sword" | "diamond_sword") {
            // On 1.20.5–1.21.4, empty `attribute_modifiers` wipes default armor points and weapon damage,
            // so equipment intentionally omits empty `attribute_modifiers` while preserving `hide_additional_tooltip`.
            assert!(
                !patch.attribute_modifiers_hidden && patch.hide_additional_tooltip,
                "{ctx}: armor/weapon on 1.20.5–1.21.4 must preserve default stats (no empty attribute_modifiers) + hide_additional_tooltip"
            );
        } else {
            assert!(
                patch.attribute_modifiers_hidden && patch.hide_additional_tooltip,
                "{ctx}: expected attribute_modifiers(show=false) + hide_additional_tooltip"
            );
        }
    } else {
        let (hide_all, hidden_ids) = patch
            .tooltip_display
            .as_ref()
            .unwrap_or_else(|| panic!("{ctx}: missing tooltip_display (id {:?})", cids.tooltip_display));
        assert!(
            !*hide_all,
            "{ctx}: tooltip_display.hide_tooltip MUST be false so custom_name & lore remain visible"
        );
        if item_name == "potion" {
            assert!(
                hidden_ids.contains(&cids.potion_contents),
                "{ctx}: tooltip_display must hide potion_contents ({})",
                cids.potion_contents
            );
        } else {
            assert!(
                hidden_ids.contains(&cids.attribute_modifiers),
                "{ctx}: tooltip_display must hide attribute_modifiers ({})",
                cids.attribute_modifiers
            );
        }
    }

    // Item-specific component assertions
    if item_name == "potion" {
        assert!(
            patch.comp_ids.contains(&cids.potion_contents),
            "{ctx}: missing potion_contents (id {})",
            cids.potion_contents
        );
        let pot = patch
            .potion_contents
            .as_ref()
            .expect("potion_contents decoded");
        assert!(pot.potion_id.is_some(), "{ctx}: potion_contents missing base potion ID");
        assert_eq!(pot.effects.len(), 1, "{ctx}: expected 1 custom potion effect");
        assert_eq!(pot.effects[0].1, 0, "{ctx}: invis amplifier");
        assert_eq!(pot.effects[0].2, 600, "{ctx}: invis duration");
        assert!(
            !patch.comp_ids.contains(&cids.custom_data),
            "{ctx}: CustomPotionEffects must NOT leak into custom_data"
        );
    }

    if item_name == "leather_helmet" {
        assert!(patch.comp_ids.contains(&cids.dyed_color));
        assert_eq!(patch.dyed_color, Some(TeamColor::Red.leather_rgb()));
        assert!(patch.comp_ids.contains(&cids.unbreakable));
        assert!(patch.unbreakable);
        assert!(patch.comp_ids.contains(&cids.enchantments));
        assert_eq!(patch.enchantments.len(), 1);
        assert_eq!(patch.enchantments[0].1, 2, "{ctx}: Protection II level");
    }
}
