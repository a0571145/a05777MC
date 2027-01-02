//! End-to-End integration test verifying full English (`ServerLanguage::En`) server operation
//! with Lobby + BedWars + Skins + KillTitle + BwAddons running concurrently over real TCP
//! across both 1.8.9 and 1.21.4 clients, asserting zero stray CJK characters in English UI.

use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_bwaddons::{BwAddonsConfig, BwAddonsPlugin};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_killtitle::KillTitlePlugin;
use a05777mc_lobby::{LobbyConfig, LobbyPlugin};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{PlayClientbound, ScoreboardObjectiveMode, TitleAction};
use a05777mc_server::ServerBuilder;
use a05777mc_skins::{SkinProvider, SkinTexture, SkinsConfig, SkinsPlugin};
use a05777mc_types::{ServerConfig, ServerLanguage};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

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

fn assert_packets_have_no_cjk(label: &str, packets: &[PlayClientbound]) {
    for pkt in packets {
        match pkt {
            PlayClientbound::ChatMessage { message, .. } => {
                let text = message.to_plain_text();
                assert!(!has_cjk(&text), "{label}: ChatMessage contained CJK: {text}");
            }
            PlayClientbound::PlayerListHeaderAndFooter { header, footer } => {
                let h = header.to_plain_text();
                let f = footer.to_plain_text();
                assert!(!has_cjk(&h), "{label}: TabList header contained CJK: {h}");
                assert!(!has_cjk(&f), "{label}: TabList footer contained CJK: {f}");
            }
            PlayClientbound::ScoreboardObjective {
                value: Some(val), ..
            } => {
                assert!(!has_cjk(val), "{label}: ScoreboardObjective title contained CJK: {val}");
            }
            PlayClientbound::UpdateScore { score_name, .. } => {
                assert!(!has_cjk(score_name), "{label}: UpdateScore line contained CJK: {score_name}");
            }
            PlayClientbound::OpenWindow { window_title, .. } => {
                let title = window_title.to_plain_text();
                assert!(!has_cjk(&title), "{label}: OpenWindow title contained CJK: {title}");
            }
            PlayClientbound::Title(TitleAction::SetTitle(c) | TitleAction::SetSubtitle(c)) => {
                let text = c.to_plain_text();
                assert!(!has_cjk(&text), "{label}: Title contained CJK: {text}");
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_stack_english_server_lobby_bedwars_skins_killtitle_bwaddons_e2e() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    // 1. Prepare English lobby config & BedWars configs pointing to real repo maps
    let maps_lobby = repo.join("maps/bw_lobby");
    let maps_bw_lobby = repo.join("maps/bedwars_lobby");
    let maps_duels_lobby = repo.join("maps/duels_lobby");
    let maps_skywars_lobby = repo.join("maps/skywars_lobby");
    let maps_sunspire = repo.join("maps/arenas/sunspire");

    let lobby_en_raw = std::fs::read_to_string(repo.join("config/lobby.en.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_en_raw)?;
    lobby_cfg.world_dir = maps_lobby.display().to_string();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = maps_bw_lobby.display().to_string();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = maps_duels_lobby.display().to_string();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = maps_skywars_lobby.display().to_string();
    }
    let lobby_en_toml = root.join("lobby.en.toml");
    std::fs::write(&lobby_en_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&data_dir)?;

    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!(
                "stats_file = \"{}\"",
                data_dir.join("bedwars_stats.json").display()
            ),
        )
        .replace("fast_countdown_seconds = 5", "fast_countdown_seconds = 1")
        .replace("countdown_seconds = 20", "countdown_seconds = 1")
        .replace("respawn_seconds = 5", "respawn_seconds = 1");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    let arena_raw =
        std::fs::read_to_string(repo.join("config/bedwars/arenas/sunspire.toml"))?;
    let arena_rewritten = arena_raw.replace(
        "world_dir = \"maps/arenas/sunspire\"",
        &format!("world_dir = \"{}\"", maps_sunspire.display()),
    );
    std::fs::write(arenas_dir.join("sunspire.toml"), arena_rewritten)?;

    let skin_provider = Arc::new(MockSkinProvider::new());
    skin_provider.insert("Dream", "EN_DREAM_VAL", "EN_DREAM_SIG");
    let skins_cfg = SkinsConfig {
        enabled: true,
        restore_on_join: true,
        command_cooldown_secs: 0,
        ..SkinsConfig::default()
    };

    // 2. Start English-mode server with all 5 built-in plugins
    let mut srv_cfg = ServerConfig::default_for_language(ServerLanguage::En);
    srv_cfg.network.bind_address = "127.0.0.1:0".to_string();
    srv_cfg.network.online_mode = false;
    srv_cfg.world.level_type = "flat".to_string();
    srv_cfg.world.view_distance = 2;
    srv_cfg.world.lobby_world = None;
    srv_cfg.plugins.enabled = true;
    srv_cfg.anticheat.enabled = false;

    let lobby_plugin = LobbyPlugin::with_config_path(lobby_en_toml);
    let lobby_rt = lobby_plugin.runtime();
    let bw_plugin = BedwarsPlugin::with_config_root(root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(BwAddonsPlugin::with_config(BwAddonsConfig::default())))
        .with_plugin(Box::new(KillTitlePlugin::with_data_path(
            data_dir.join("kill_titles.json"),
        )))
        .with_plugin(Box::new(SkinsPlugin::with_config_and_provider(
            skins_cfg,
            data_dir.join("skins_cache.json"),
            Arc::clone(&skin_provider) as Arc<dyn SkinProvider>,
        )))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    assert_eq!(handle.language(), ServerLanguage::En);

    // 3. Status ping MOTD must be English with zero CJK
    let status = MockMcClient::status_ping(addr, "127.0.0.1", addr.port(), 12345).await?;
    assert!(
        status.raw_json.contains("a05777MC")
            && status.raw_json.contains("Multi-Version BedWars Server"),
        "English status MOTD unexpected: {}",
        status.raw_json
    );
    assert!(
        !has_cjk(&status.raw_json),
        "Status JSON contained CJK: {}",
        status.raw_json
    );

    // 4. Connect both 1.8.9 and 1.21.4 clients into English Lobby
    let mut c1 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "EnPlayerOne")
            .await?;
    let mut pkts1 = c1.collect_for(Duration::from_millis(500), true).await?;

    let mut c2 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_21_4, "EnPlayerTwo")
            .await?;
    let pkts2 = c2.collect_for(Duration::from_millis(500), true).await?;
    pkts1.extend(c1.collect_for(Duration::from_millis(250), true).await?);

    let u1 = c1.uuid().expect("u1");
    let u2 = c2.uuid().expect("u2");
    assert_eq!(handle.player_world(u1).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(u2).as_deref(), Some("bw_lobby"));

    assert_packets_have_no_cjk("lobby-1.8.9", &pkts1);
    assert_packets_have_no_cjk("lobby-1.21.4", &pkts2);

    // Verify English 4-Tier Main Lobby TabList + Scoreboard + all 27 English NPCs across all 4 lobbies
    for (label, pkts) in [("1.8.9", &pkts1), ("1.21.4", &pkts2)] {
        assert!(
            pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::PlayerListHeaderAndFooter { header, footer }
                    if header.to_plain_text().contains("a05777MC")
                        && header.to_plain_text().contains("Main Lobby")
                        && footer.to_plain_text().contains("test.rustmc.dev")
            )),
            "{label} missing English Main Lobby TabList"
        );
        assert!(
            pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::ScoreboardObjective {
                    mode: ScoreboardObjectiveMode::Create,
                    value: Some(val),
                    ..
                } if val.contains("Main Lobby") || val.contains("MAIN LOBBY")
            )),
            "{label} missing English Main Lobby sidebar title"
        );
        assert!(
            pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::UpdateScore {
                    score_name,
                    value: Some(1),
                    ..
                } if score_name == "§7by a05777"
            )),
            "{label} missing §7by a05777 last scoreboard line"
        );
    }

    let npcs = lobby_rt.active_npcs();
    assert_eq!(
        npcs.len(),
        27,
        "expected 27 English NPCs across 4-tier lobbies (3 + 8 + 10 + 6)"
    );
    for npc in &npcs {
        assert!(!has_cjk(&npc.name), "English lobby NPC has CJK: {}", npc.name);
        for line in &npc.last_rendered_lines {
            assert!(!has_cjk(line), "English lobby NPC hologram has CJK: {line}");
        }
    }

    // Verify English BedWars Lobby, Duels Lobby, & SkyWars Lobby TabLists + Scoreboards have zero CJK
    c1.send_command("bwlobby").await?;
    let bwlobby_pkts = c1.collect_for(Duration::from_millis(500), true).await?;
    assert_eq!(handle.player_world(u1).as_deref(), Some("bedwars_lobby"));
    assert_packets_have_no_cjk("bedwars-lobby-1.8.9", &bwlobby_pkts);
    assert!(
        bwlobby_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerListHeaderAndFooter { header, footer }
                if header.to_plain_text().contains("BedWars Lobby")
                    && footer.to_plain_text().contains("test.rustmc.dev")
        )),
        "1.8.9 missing English BedWars Lobby TabList"
    );
    c1.send_command("duellobby").await?;
    let duellobby_pkts = c1.collect_for(Duration::from_millis(500), true).await?;
    assert_eq!(handle.player_world(u1).as_deref(), Some("duels_lobby"));
    assert_packets_have_no_cjk("duels-lobby-1.8.9", &duellobby_pkts);
    assert!(
        duellobby_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerListHeaderAndFooter { header, footer }
                if header.to_plain_text().contains("Duels Lobby")
                    && footer.to_plain_text().contains("test.rustmc.dev")
        )),
        "1.8.9 missing English Duels Lobby TabList"
    );
    c1.send_command("swlobby").await?;
    let swlobby_pkts = c1.collect_for(Duration::from_millis(500), true).await?;
    assert_eq!(handle.player_world(u1).as_deref(), Some("skywars_lobby"));
    assert_packets_have_no_cjk("skywars-lobby-1.8.9", &swlobby_pkts);
    assert!(
        swlobby_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerListHeaderAndFooter { header, footer }
                if header.to_plain_text().contains("SkyWars Lobby")
                    && footer.to_plain_text().contains("test.rustmc.dev")
        )),
        "1.8.9 missing English SkyWars Lobby TabList"
    );

    // 5. Built-in commands + KillTitle chat + `/skin` command in English
    c1.send_command("help").await?;
    c1.send_command("list").await?;
    c1.send_command("skin").await?;
    c1.send_command("skin Dream").await?;
    c1.send_chat("hello english server").await?;
    let cmd_pkts = c1.collect_for(Duration::from_millis(600), true).await?;
    let _ = c2.collect_for(Duration::from_millis(300), true).await?;
    assert_packets_have_no_cjk("commands-and-chat", &cmd_pkts);

    let chat_lines: Vec<String> = cmd_pkts
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::ChatMessage { message, .. } => Some(message.to_plain_text()),
            _ => None,
        })
        .collect();
    assert!(
        chat_lines.iter().any(|m| m.contains("Online players")),
        "missing English /list output: {chat_lines:?}"
    );
    assert!(
        chat_lines.iter().any(|m| m.contains("[Skins] Command Usage:")),
        "missing English /skin help output: {chat_lines:?}"
    );
    assert!(
        chat_lines.iter().any(|m| m.contains("[Recruit]") && m.contains("hello english server")),
        "missing English KillTitle [Recruit] chat prefix: {chat_lines:?}"
    );

    // 6. Join BedWars `sunspire` arena with both players -> wait for match start -> verify English UI
    c1.send_command("bw join sunspire").await?;
    c2.send_command("bw join sunspire").await?;
    let bw_pkts1 = c1.collect_for(Duration::from_millis(2200), true).await?;
    let bw_pkts2 = c2.collect_for(Duration::from_millis(800), true).await?;
    assert_packets_have_no_cjk("bedwars-1.8.9", &bw_pkts1);
    assert_packets_have_no_cjk("bedwars-1.21.4", &bw_pkts2);

    assert!(
        bw_pkts1.iter().any(|p| matches!(
            p,
            PlayClientbound::ScoreboardObjective {
                mode: ScoreboardObjectiveMode::Create,
                value: Some(val),
                ..
            } if val.contains("BED WARS")
        )),
        "missing English BED WARS sidebar scoreboard"
    );
    assert!(
        bw_pkts1.iter().any(|p| matches!(
            p,
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("GAME STARTED!")
        )),
        "missing English GAME STARTED! broadcast"
    );

    // 7. Open English Item Shop & Team Upgrades via BedwarsApi and verify OpenWindow titles have zero CJK
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");
    bw_api.open_item_shop(u1)?;
    let shop_pkts = c1.collect_for(Duration::from_millis(250), true).await?;
    assert_packets_have_no_cjk("bedwars-shop", &shop_pkts);
    assert!(
        shop_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::OpenWindow { window_title, .. }
                if window_title.to_plain_text().contains("Quick Buy")
        )),
        "missing English Quick Buy shop window title"
    );

    bw_api.open_upgrades_shop(u1)?;
    let upg_pkts = c1.collect_for(Duration::from_millis(250), true).await?;
    assert_packets_have_no_cjk("bedwars-upgrades", &upg_pkts);
    assert!(
        upg_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::OpenWindow { window_title, .. }
                if window_title.to_plain_text().contains("Upgrades")
        )),
        "missing English Team Upgrades window title"
    );

    c1.disconnect().await?;
    c2.disconnect().await?;
    server.shutdown();
    Ok(())
}
