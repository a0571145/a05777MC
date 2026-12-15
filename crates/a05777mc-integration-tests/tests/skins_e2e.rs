//! Live-TCP End-to-End integration tests for `a05777mc-skins` (SkinsRestorer-style automatic
//! offline skin restoration, live `/skin` switching, cross-version 1.8.9 + 1.21.4 self & observer
//! visual refresh, inventory/position preservation, and `.so` dynamic library loading).

use a05777mc_integration_tests::MockMcClient;
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{PlayClientbound, PlayerListAction};
use a05777mc_server::ServerBuilder;
use a05777mc_skins::{
    CachedSkinEntry, SkinProvider, SkinStorageFile, SkinTexture, SkinsConfig, SkinsPlugin,
};
use a05777mc_types::{Dimension, EntityId, ItemStack, Location, ServerConfig};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

struct MockSkinProvider {
    skins: RwLock<HashMap<String, SkinTexture>>,
}

impl MockSkinProvider {
    fn new() -> Self {
        Self {
            skins: RwLock::new(HashMap::new()),
        }
    }

    fn insert(&self, username: &str, value: &str, signature: &str) {
        self.skins.write().unwrap().insert(
            username.to_ascii_lowercase(),
            SkinTexture {
                value: value.to_string(),
                signature: signature.to_string(),
            },
        );
    }
}

impl SkinProvider for MockSkinProvider {
    fn fetch_skin(&self, username: &str) -> anyhow::Result<Option<SkinTexture>> {
        Ok(self
            .skins
            .read()
            .unwrap()
            .get(&username.to_ascii_lowercase())
            .cloned())
    }
}

fn find_textures_value_in_packets(packets: &[PlayClientbound], target_uuid: Uuid) -> Option<String> {
    let mut latest = None;
    for pkt in packets {
        if let PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) = pkt {
            for e in entries {
                if e.profile.uuid == target_uuid {
                    if let Some(prop) = e.profile.properties.iter().find(|p| p.name == "textures") {
                        latest = Some(prop.value.clone());
                    }
                }
            }
        }
    }
    latest
}

fn has_remove_player(packets: &[PlayClientbound], target_uuid: Uuid) -> bool {
    packets.iter().any(|pkt| {
        matches!(
            pkt,
            PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids))
                if uuids.contains(&target_uuid)
        )
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skins_offline_auto_restore_and_live_switch_1_8_9_and_1_21_4_e2e() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_path = dir.path().join("skins_cache.json");

    let provider = Arc::new(MockSkinProvider::new());
    provider.insert("Notch", "NOTCH_TEX_VAL", "NOTCH_TEX_SIG");
    provider.insert("Jeb_", "JEB_TEX_VAL", "JEB_TEX_SIG");
    provider.insert("Dream", "DREAM_TEX_VAL", "DREAM_TEX_SIG");
    provider.insert("Technoblade", "TECHNO_TEX_VAL", "TECHNO_TEX_SIG");

    let skins_cfg = SkinsConfig {
        enabled: true,
        restore_on_join: true,
        overwrite_existing_textures: false,
        cache_ttl_secs: 21_600,
        command_cooldown_secs: 0,
        http_timeout_secs: 5,
        fallback_api_enabled: false,
        default_skin: String::new(),
    };

    let mut srv_cfg = ServerConfig::default();
    srv_cfg.network.bind_address = "127.0.0.1:0".to_string();
    srv_cfg.network.online_mode = false;
    srv_cfg.network.compression_threshold = 256;
    srv_cfg.world.level_type = "flat".to_string();
    srv_cfg.world.view_distance = 2;
    srv_cfg.world.lobby_world = None;
    srv_cfg.plugins.enabled = true;
    srv_cfg.anticheat.enabled = true;

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(SkinsPlugin::with_config_and_provider(
            skins_cfg,
            &data_path,
            Arc::clone(&provider) as Arc<dyn SkinProvider>,
        )))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // === Phase 1: Cold-cache offline auto-restore on BOTH 1.8.9 and 1.21.4 ===
    let mut c189 = MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "Notch")
        .await?;
    let u189 = c189.uuid().expect("1.8.9 uuid");

    // Wait for initial join + async skin fetch AddPlayer carrying NOTCH_TEX_VAL
    let (matched_189, mut init_189) = c189
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
                    if entries.iter().any(|e| e.profile.uuid == u189
                        && e.profile.properties.iter().any(|p| p.name == "textures" && p.value == "NOTCH_TEX_VAL"))
            )
            .then(|| pkt.clone())
        })
        .await?;
    init_189.push(matched_189);
    assert_eq!(
        find_textures_value_in_packets(&init_189, u189).as_deref(),
        Some("NOTCH_TEX_VAL")
    );
    assert_eq!(
        handle.get_player_skin(u189),
        Some(("NOTCH_TEX_VAL".to_string(), Some("NOTCH_TEX_SIG".to_string())))
    );

    let mut c1214 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_21_4, "Jeb_").await?;
    let u1214 = c1214.uuid().expect("1.21.4 uuid");

    // Wait for 1.21.4 client to finish joining and receive its auto-restored JEB_TEX_VAL
    let (matched_1214, mut init_1214) = c1214
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
                    if entries.iter().any(|e| e.profile.uuid == u1214
                        && e.profile.properties.iter().any(|p| p.name == "textures" && p.value == "JEB_TEX_VAL"))
            )
            .then(|| pkt.clone())
        })
        .await?;
    init_1214.push(matched_1214);
    assert_eq!(
        find_textures_value_in_packets(&init_1214, u1214).as_deref(),
        Some("JEB_TEX_VAL")
    );
    // 1.21.4 client also received 1.8.9 player's live skin in initial TabList!
    assert_eq!(
        find_textures_value_in_packets(&init_1214, u189).as_deref(),
        Some("NOTCH_TEX_VAL")
    );

    // === Phase 2: Warm-cache reconnect injects textures on frame 1 (zero Respawn needed!) ===
    c189.disconnect().await?;
    c1214.disconnect().await?;
    for _ in 0..40 {
        if handle.online_players().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut c189 = MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "Notch")
        .await?;
    let (_, warm_189) = c189
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    assert_eq!(
        find_textures_value_in_packets(&warm_189, u189).as_deref(),
        Some("NOTCH_TEX_VAL"),
        "warm cache must inject Notch's skin directly into initial 1.8.9 PlayerListItem"
    );
    assert!(
        !warm_189
            .iter()
            .any(|p| matches!(p, PlayClientbound::Respawn { .. })),
        "warm cache pre-login injection must require zero Respawn packets"
    );

    let mut c1214 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_21_4, "Jeb_").await?;
    assert!(
        c1214
            .login_properties()
            .iter()
            .any(|p| p.name == "textures" && p.value == "JEB_TEX_VAL"),
        "1.21.4 LoginSuccess must carry cached textures immediately"
    );
    let (_, warm_1214) = c1214
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    assert_eq!(
        find_textures_value_in_packets(&warm_1214, u1214).as_deref(),
        Some("JEB_TEX_VAL")
    );
    assert!(
        !warm_1214
            .iter()
            .any(|p| matches!(p, PlayClientbound::Respawn { .. })),
        "warm cache pre-login injection on 1.21.4 must require zero Respawn packets"
    );

    // Ensure both players are promoted & visible to each other
    for _ in 0..30 {
        if handle.get_player(u189).is_some() && handle.get_player(u1214).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let eid_189: EntityId = handle.get_player(u189).unwrap().entity_id;
    let eid_1214: EntityId = handle.get_player(u1214).unwrap().entity_id;

    // Position & equip Notch (1.8.9) with Diamond Sword (slot 36) & Diamond Helmet (slot 5)
    let notch_loc = Location::new(3.5, 64.0, -2.5, 90.0, -15.0, true);
    handle.teleport_player(u189, notch_loc)?;
    assert!(handle.set_player_slot(u189, 36, Some(ItemStack::new(276, 1, 0))));
    assert!(handle.set_player_slot(u189, 5, Some(ItemStack::new(310, 1, 0))));

    // Position & equip Jeb_ (1.21.4) with 5 Golden Apples (slot 37)
    let jeb_loc = Location::new(-4.5, 64.0, 5.5, 180.0, 10.0, true);
    handle.teleport_player(u1214, jeb_loc)?;
    assert!(handle.set_player_slot(u1214, 37, Some(ItemStack::new(322, 5, 0))));

    // Drain setup packets from both clients
    let _ = c189.collect_for(Duration::from_millis(250), true).await?;
    let _ = c1214.collect_for(Duration::from_millis(250), true).await?;

    // === Phase 3: 1.8.9 client runs `/skin Dream` ===
    c189.send_command("skin Dream").await?;

    // Collect 1.8.9 self-refresh packets until PlayerPositionAndLook arrives after Respawn
    let (pos_189, mut self_189_all) = c189
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then(|| pkt.clone())
        })
        .await?;
    self_189_all.push(pos_189);
    self_189_all.extend(c189.collect_for(Duration::from_millis(250), true).await?);

    assert!(has_remove_player(&self_189_all, u189));
    assert_eq!(
        find_textures_value_in_packets(&self_189_all, u189).as_deref(),
        Some("DREAM_TEX_VAL")
    );
    let respawns_189: Vec<Dimension> = self_189_all
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
            _ => None,
        })
        .collect();
    assert_eq!(
        respawns_189,
        vec![Dimension::Nether, Dimension::Overworld],
        "1.8.9 client must receive cross-dimension double Respawn on /skin"
    );
    assert!(
        self_189_all.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (*x - 3.5).abs() < 1e-4 && (*y - 64.0).abs() < 1e-4 && (*z - (-2.5)).abs() < 1e-4
        )),
        "1.8.9 position must be restored exactly after /skin"
    );
    assert!(
        self_189_all.iter().any(|p| matches!(
            p,
            PlayClientbound::WindowItems { window_id: 0, slots }
                if slots.get(36).and_then(|s| s.as_ref()).is_some_and(|i| i.item_id == 276)
                    && slots.get(5).and_then(|s| s.as_ref()).is_some_and(|i| i.item_id == 310)
        )),
        "1.8.9 inventory (sword + helmet) must be preserved in WindowItems(0) after /skin"
    );
    assert!(
        self_189_all.iter().any(|p| matches!(
            p,
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("[皮肤]") && message.to_plain_text().contains("Dream")
        )),
        "1.8.9 player should receive Chinese /skin confirmation message"
    );

    // Observer (1.21.4) must receive RemovePlayer + AddPlayer(DREAM_TEX_VAL) + DestroyEntities + SpawnPlayer!
    let obs_1214_pkts = c1214.collect_for(Duration::from_millis(400), true).await?;
    assert!(has_remove_player(&obs_1214_pkts, u189));
    assert_eq!(
        find_textures_value_in_packets(&obs_1214_pkts, u189).as_deref(),
        Some("DREAM_TEX_VAL")
    );
    assert!(obs_1214_pkts.iter().any(|p| matches!(
        p,
        PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&eid_189)
    )));
    assert!(obs_1214_pkts.iter().any(|p| matches!(
        p,
        PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id == eid_189
    )));

    // === Phase 4: 1.21.4 client runs `/skin Technoblade` ===
    c1214.send_command("skin Technoblade").await?;

    let (pos_1214, mut self_1214_all) = c1214
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then(|| pkt.clone())
        })
        .await?;
    self_1214_all.push(pos_1214);
    self_1214_all.extend(c1214.collect_for(Duration::from_millis(250), true).await?);

    assert!(has_remove_player(&self_1214_all, u1214));
    assert_eq!(
        find_textures_value_in_packets(&self_1214_all, u1214).as_deref(),
        Some("TECHNO_TEX_VAL")
    );
    let respawns_1214: Vec<Dimension> = self_1214_all
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
            _ => None,
        })
        .collect();
    assert_eq!(
        respawns_1214,
        vec![Dimension::Overworld],
        "1.21.4 client must receive single same-dimension Respawn on /skin"
    );
    assert!(self_1214_all.iter().any(|p| matches!(
        p,
        PlayClientbound::ChangeGameState { reason: 13, .. }
    )));
    assert!(
        self_1214_all.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (*x - (-4.5)).abs() < 1e-4 && (*y - 64.0).abs() < 1e-4 && (*z - 5.5).abs() < 1e-4
        )),
        "1.21.4 position must be restored exactly after /skin"
    );
    assert!(
        self_1214_all.iter().any(|p| matches!(
            p,
            PlayClientbound::WindowItems { window_id: 0, slots }
                if slots
                    .get(37)
                    .and_then(|s| s.as_ref())
                    .is_some_and(|i| i.item_id == 322 && i.count == 5)
        )),
        "1.21.4 inventory (5 Golden Apples) must be preserved in WindowItems(0) after /skin"
    );

    // Observer (1.8.9) must receive RemovePlayer + AddPlayer(TECHNO_TEX_VAL) + DestroyEntities + SpawnPlayer!
    let obs_189_pkts = c189.collect_for(Duration::from_millis(400), true).await?;
    assert!(has_remove_player(&obs_189_pkts, u1214));
    assert_eq!(
        find_textures_value_in_packets(&obs_189_pkts, u1214).as_deref(),
        Some("TECHNO_TEX_VAL")
    );
    assert!(obs_189_pkts.iter().any(|p| matches!(
        p,
        PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&eid_1214)
    )));
    assert!(obs_189_pkts.iter().any(|p| matches!(
        p,
        PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id == eid_1214
    )));

    // === Phase 5: `/skin clear` restores Jeb_'s own skin ===
    c1214.send_command("skin clear").await?;
    let (clear_pos, mut clear_1214_pkts) = c1214
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then(|| pkt.clone())
        })
        .await?;
    clear_1214_pkts.push(clear_pos);
    assert_eq!(
        find_textures_value_in_packets(&clear_1214_pkts, u1214).as_deref(),
        Some("JEB_TEX_VAL")
    );

    c189.disconnect().await?;
    c1214.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;

    // Verify Notch's custom override (`Dream`) persisted to `skins_cache.json`
    let saved: SkinStorageFile = serde_json::from_str(&std::fs::read_to_string(&data_path)?)?;
    assert_eq!(
        saved.player_overrides.get(&u189).map(String::as_str),
        Some("Dream")
    );
    assert!(!saved.player_overrides.contains_key(&u1214));
    assert!(saved.skin_cache.contains_key("dream"));
    assert!(saved.skin_cache.contains_key("technoblade"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skins_dynamic_cdylib_live_tcp_e2e() -> anyhow::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let lib_name = format!(
        "{}a05777mc_skins.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    );
    let cdylib_src = ["debug", "release"]
        .into_iter()
        .map(|p| workspace_root.join("target").join(p).join(&lib_name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| {
            panic!("missing {lib_name}; build via `cargo build --lib -p a05777mc-skins` first")
        });

    let dir = tempfile::tempdir()?;
    let plugins_dir = dir.path().join("plugins");
    let plugin_data = plugins_dir.join("a05777mc-skins");
    std::fs::create_dir_all(&plugin_data)?;
    std::fs::copy(&cdylib_src, plugins_dir.join(&lib_name))?;
    std::fs::write(
        plugin_data.join("skins.toml"),
        "enabled = true\nrestore_on_join = true\ncache_ttl_secs = 21600\n",
    )?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut cache = SkinStorageFile::default();
    cache.skin_cache.insert(
        "soplayer".to_string(),
        CachedSkinEntry {
            value: "SO_LIVE_VAL".to_string(),
            signature: "SO_LIVE_SIG".to_string(),
            fetched_at_unix: now,
        },
    );
    std::fs::write(
        plugin_data.join("skins_cache.json"),
        serde_json::to_string_pretty(&cache)?,
    )?;

    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat.enabled = false;

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .build()?
        .start()?;
    let addr = server.local_addr();
    assert!(server
        .server_handle()
        .loaded_plugins()
        .iter()
        .any(|p| p.id == "a05777mc-skins"));

    let mut client =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "SoPlayer").await?;
    let uuid = client.uuid().unwrap();
    let (_, pkts) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    assert_eq!(
        find_textures_value_in_packets(&pkts, uuid).as_deref(),
        Some("SO_LIVE_VAL")
    );

    client.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
