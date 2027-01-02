//! Comprehensive Real-TCP Multi-Version End-to-End integration tests for `a05777mc-skywars`
//! and the 4-Tier Lobby Architecture (`bw_lobby`, `bedwars_lobby`, `duels_lobby`, `skywars_lobby`)
//! with `AnticheatConfig::default()` ENABLED across Minecraft `1.8.9 (47)`, `1.21.4 (769)`,
//! and `26.4.1 (779)`.
//!
//! Covers:
//! 1. `skywars_four_tier_lobby_navigation_npcs_switcher_gui_and_commands`:
//!    Main Hub `goto_skywars` NPC (skin + hologram), Lobby Switcher GUI (`window_id = 41`, slot `16`),
//!    `skywars_lobby` spawn/hotbar/scoreboard/6 NPCs, `/hub` + `/swlobby` + `/lobby sw`,
//!    Mode Selector (`90`), Kit Selector (`91`), Perk Manager (`92`) locked Gray Dye (`351:8`) state
//!    at 0 games played + locked click rejection & JSON persistence.
//! 2. `skywars_solo_normal_full_match_cages_chests_snowball_void_kill_perks_spectator_and_rollback`:
//!    3-player cross-version (`1.8.9`, `1.21.4`, `26.4.1`) Solo Normal match: waiting-cage leave
//!    anti-farm (`games_played` unchanged), Match 0 locked-perk non-trigger + real perk unlock
//!    broadcast (OFF by default), Match 1 `3×4×3` glass cages, waiting hotbar, kit selection &
//!    manual perk enable in GUI `92` (`Nourishment`/`Juggernaut`/`Bulldozer`) + JSON persistence,
//!    `/sw forcestart`, cage drop (`y=76 -> 66`) with 0 fall dmg & 0 AC FP, island chest open/loot
//!    (`window_id = 50`), chest break item spill, ore auto-smelt (`15`/`56` -> `265`/`264`), native
//!    Snowball/Egg (`SpawnObject` 61/62) knockback void kill triggering manually enabled
//!    `Bulldozer` + `Juggernaut` + `Nourishment` perks, soft spectator mode (`93` Teleporter GUI,
//!    isolated spectator chat, Leave Red Bed return), Victory, stats persistence & block rollback.
//! 3. `skywars_solo_insane_refill_ender_pearl_mastery_and_play_again`:
//!    Solo Insane loot tier, short real-time Refill 1 & Refill 2 broadcasts + chest refills
//!    (broken chests NOT restored!), Ender Pearl (`368`) unlocked-but-OFF (`5.0` self-damage) vs
//!    manually enabled `EnderMastery` (safe landing, 0 dmg, 0 AC Fly/Phase FP), and eliminated
//!    spectator `Play Again` Paper (`slot 43`) into a fresh match.
//! 4. `skywars_replay_recording_playback_report_auth_and_cross_plugin_mutual_exclusion`:
//!    Full 8-plugin stack (`Auth` + `Lobby` + `SkyWars` + `Replay` + `Moderation` + `Social` +
//!    `BedWars` + `Duels`): active SkyWars blocks `/logout`, `/unregister`, BedWars join, Duels
//!    queue/challenge, Replay watch, and `/p warp`; admin `/auth changepassword` cleanly evicts to
//!    `bw_lobby` before lockdown; finished match saves `S-...` SkyWars replay, `/report` locks it,
//!    and `/replay watch` spawns recorded NPC playback & exits cleanly back to `skywars_lobby`.
//! 5. `skywars_english_bilingual_zero_cjk_and_no_forbidden_strings`:
//!    Full `ServerLanguage::En` boot with `lobby.en.toml`, `skywars.en.toml`, `replay.en.toml`:
//!    GUIs `41`, `90`, `91`, `92` (locked, unlocked-OFF, enabled), `/sw perks bulldozer` locked
//!    progress, `/sw help`, `/sw stats`, `/sw top`, and full Solo Normal match + unlock announcement
//!    asserting 0 CJK characters and 0 forbidden ranking/ELO strings across all player-facing packets.
//! 6. `skywars_crafting_hotbar_armor_equip_bucket_airplace_and_soft_spec_chest_protection`:
//!    `1.8.9` + `26.4.1` (AC enabled): 2×2 inventory crafting (Logs -> Planks -> Sticks),
//!    3×3 island `CRAFTING_TABLE (58)` crafting (`OpenWindow(52, "minecraft:crafting_table")` +
//!    Diamond Sword + leftover grid return on close), hotbar right-click armor equip & swap
//!    (`SetSlot` + opponent `EntityEquipment`), mid-air Water Bucket AirPlace rejection, soft
//!    spectator open-chest close + click block, and ore auto-smelt pickaxe tier enforcement.
//! 7. `skywars_void_y_lobby_rescue_and_rapid_warm_arena_reuse_isolation`:
//!    `1.8.9` + `26.4.1` (AC enabled): `skywars_lobby` `void_y = 60.5` rescue strictly above
//!    `y = 51..59` decorative clouds back to `(0.5, 65.0, 12.5)`, plus single-arena pool
//!    (`1` template, `max_instances_per_map = 1`) Match 1 -> Match 2 rapid warm reuse verifying
//!    100% intact Match 2 cages, zero surviving Match 1 Snowball/Splash Potion entities, and 0 AC FP.
//! 8. `skywars_enchanting_table_and_exp_bottles_multiversion`:
//!    `1.8.9` + `26.4.1` (AC enabled): Solo Normal island chest `Bottle o' Enchanting (384)` +
//!    `Lapis Lazuli (351:4)` verification, downward EXP Bottle throws (`SpawnObject(75)` +
//!    `Effect(2002)` + `SetExperience` increase), and Mid `ENCHANTING_TABLE (116)` (`WINDOW_ID = 53`)
//!    full real-TCP flow (`OpenWindow`, 38-slot `WindowItems`, slot 1 non-lapis rejection,
//!    `WindowProperty` costs & clues including `26.4.1` split `7..=9`, `EnchantItem`, `SetSlot`
//!    enchanted sword & consumed lapis, `SetExperience` -1 level, and zero-dupe `CloseWindow`).
//! 9. `skywars_anvil_combine_repair_and_rename_multiversion`:
//!    `1.8.9` + `26.4.1` (AC enabled): Mid `ANVIL (145)` (`WINDOW_ID = 54`) full real-TCP flow
//!    (`OpenWindow(54, "minecraft:anvil")`, 39-slot `WindowItems(54)`, `WindowProperty(54, 0, 0)`),
//!    Sharpness I + Sharpness I Diamond Sword combine + `RenameItem("§cSky Blade")` sanitization,
//!    XP deduction, `"random.anvil_use"` / `"minecraft:block.anvil.use"` sound, damaged sword
//!    material repair consuming only 2 of 5 Diamonds via shift-click (`mode = 1`), and lossless
//!    `CloseWindow(54)` return of remaining 3x Diamonds with 0 dupes & 0 AC FP.

use anyhow::{bail, Context};
use a05777mc_anticheat::expected_break_time_ms;
use a05777mc_auth::{AuthApi, AuthConfig, AuthPlugin};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_duels::{DuelsConfig, DuelsPlugin};
use a05777mc_integration_tests::{DecodedClientbound, MockMcClient};
use a05777mc_lobby::{
    LobbyConfig, LobbyPlugin, ITEM_BOW as LOBBY_ITEM_BOW, ITEM_CLOCK as LOBBY_ITEM_CLOCK,
    ITEM_COMPASS as LOBBY_ITEM_COMPASS, ITEM_DYE as LOBBY_ITEM_DYE,
    ITEM_EYE_OF_ENDER as LOBBY_ITEM_EYE_OF_ENDER, ITEM_FEATHER as LOBBY_ITEM_FEATHER,
    LOBBY_SWITCHER_WINDOW_ID, SLOT_LOBBY_SWITCHER, SLOT_MAIN_SWITCHER, SLOT_REPLAYS,
    SLOT_SKYWARS_KITS, SLOT_SKYWARS_SELECTOR, SLOT_VISIBILITY, WINDOW_ID_CHEST,
};
use a05777mc_moderation::{ModerationConfig, ModerationPlugin};
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, EventPriority, ReplayMatchKind, ServerHandle,
};
use a05777mc_protocol::multiversion::{generated, ProtocolVersion};
use a05777mc_protocol::{
    ChatPosition, MetadataValue, PlayClientbound, PlayerListAction, TeamMode, TitleAction,
    UseEntityAction,
};
use a05777mc_replay::{
    ReplayPlugin, HOTBAR_SLOT_EXIT as REPLAY_HOTBAR_SLOT_EXIT, ITEM_BED as REPLAY_ITEM_BED,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_skywars::{
    PerkUnlockGamesConfig, SkywarsConfig, SkywarsKit, SkywarsPerk, SkywarsPlugin, BLOCK_ANVIL,
    BLOCK_CHEST, BLOCK_DIAMOND_ORE, BLOCK_ENCHANTING_TABLE, BLOCK_GLASS, BLOCK_IRON_ORE,
    DEFAULT_PEARL_LANDING_DAMAGE, DYE_GRAY, DYE_LAPIS, HOTBAR_START, ITEM_DYE, ITEM_EXP_BOTTLE,
    OBJECT_TYPE_ENDER_PEARL, PERK_GUI_SLOTS, SKYWARS_KIT_WINDOW_ID, SKYWARS_PERK_WINDOW_ID,
    SKYWARS_SELECTOR_WINDOW_ID, SKYWARS_SPECTATOR_TP_WINDOW_ID, SLOT_HELMET, SLOT_KIT_CLOSE,
    SLOT_LEGGINGS, SLOT_MODE_NORMAL, SLOT_OPEN_KITS, SLOT_PERK_CLOSE, SLOT_PERK_INFO,
    SPECTATOR_TOOL_COMPASS_SLOT, SPECTATOR_TOOL_LEAVE_BED_SLOT, SPECTATOR_TOOL_PLAY_AGAIN_SLOT,
    WAITING_SLOT_KIT_BOW, WAITING_SLOT_LEAVE_BED, WAITING_SLOT_PERK_BLAZE, WINDOW_ID_ANVIL,
    WINDOW_ID_ENCHANTING_TABLE,
};
use a05777mc_social::{SocialConfig, SocialPlugin};
use a05777mc_types::{
    AnticheatConfig, BlockPos, EntityId, GameMode, ItemStack, Location, ProfileProperty,
    ServerConfig, ServerLanguage,
};
use a05777mc_world::skywars_maps::skywars_map_metadata;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

// ============================================================================
// Vanilla Physics, Packet & Item Constants
// ============================================================================

const MC_GRAVITY: f64 = 0.08;
const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
const MC_AIR_SLIP: f64 = 0.91;
const MC_STONE_SLIP: f64 = 0.6 * MC_AIR_SLIP;
const MC_GROUND_FRICTION_NUM: f64 = 0.162_771_36;
const MC_BASE_MOVE_SPEED: f64 = 0.10;
const MC_AIR_FRICTION: f64 = 0.02;
const MC_INPUT_SCALE: f64 = 0.98;

const DIG_START: u8 = 0;
const DIG_FINISH: u8 = 2;

const OBJECT_TYPE_DROPPED_ITEM: i8 = 2;
const OBJECT_TYPE_SNOWBALL: i8 = 61;
const OBJECT_TYPE_EGG: i8 = 62;
const OBJECT_TYPE_SPLASH_POTION: i8 = 73;
const OBJECT_TYPE_EXP_BOTTLE: i8 = 75;

const BLOCK_CRAFTING_TABLE: u16 = 58;
const WINDOW_ID_CRAFTING_TABLE: u8 = 52;

const EFFECT_STRENGTH: i8 = 5;
const EFFECT_REGENERATION: i8 = 10;

const ENCH_SHARPNESS: i16 = 16;

const ITEM_OAK_PLANKS: i16 = 5;
const ITEM_OAK_LOG: i16 = 17;
const ITEM_IRON_PICKAXE: i16 = 257;
const ITEM_BOW: i16 = 261;
const ITEM_DIAMOND: i16 = 264;
const ITEM_IRON_INGOT: i16 = 265;
const ITEM_STONE_SWORD: i16 = 272;
const ITEM_DIAMOND_SWORD: i16 = 276;
const ITEM_STICK: i16 = 280;
const ITEM_GOLD_SWORD: i16 = 283;
const ITEM_IRON_HELMET: i16 = 306;
const ITEM_IRON_LEGGINGS: i16 = 308;
const ITEM_DIAMOND_HELMET: i16 = 310;
const ITEM_GOLD_HELMET: i16 = 314;
const ITEM_GOLDEN_APPLE: i16 = 322;
const ITEM_WATER_BUCKET: i16 = 326;
const ITEM_SNOWBALL: i16 = 332;
const ITEM_PAPER: i16 = 339;
const ITEM_BOOK: i16 = 340;
const ITEM_EGG: i16 = 344;
const ITEM_COMPASS: i16 = 345;
const ITEM_BED: i16 = 355;
const ITEM_ENDER_PEARL: i16 = 368;
const ITEM_POTION: i16 = 373;
const ITEM_BLAZE_POWDER: i16 = 377;

const POTION_SPLASH_SWIFT_II: i16 = 16418;
const POTION_SPLASH_HEAL_II: i16 = 16421;

const KIT_SLOT_KNIGHT: i16 = 12;
const KIT_SLOT_SCOUT: i16 = 16;
const KIT_SLOT_FARMER: i16 = 25;
const PERK_SLOT_NOURISHMENT: i16 = 10;
const PERK_SLOT_JUGGERNAUT: i16 = 12;
const PERK_SLOT_ENDER_MASTERY: i16 = 15;
const PERK_SLOT_BULLDOZER: i16 = 16;

// ============================================================================
// Workspace Bootstrapping & Temporary Environment
// ============================================================================

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct SkywarsTestEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    skywars_toml: PathBuf,
    skywars_cfg: SkywarsConfig,
    skywars_data: PathBuf,
    duels_toml: PathBuf,
    duels_data: PathBuf,
    auth_data: PathBuf,
    moderation_data: PathBuf,
    social_data: PathBuf,
    replay_toml: PathBuf,
    replay_data: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_skywars_env(
    lang: ServerLanguage,
    countdown_seconds: u32,
    ending_seconds: u32,
    warm_instances: usize,
    arena_limit: usize,
) -> anyhow::Result<SkywarsTestEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let maps_main = repo.join("maps/bw_lobby");
    let maps_bw_lobby = repo.join("maps/bedwars_lobby");
    let maps_duels_lobby = repo.join("maps/duels_lobby");
    let maps_sw_lobby = repo.join("maps/skywars_lobby");
    let maps_sunspire = repo.join("maps/arenas/sunspire");

    for dir in [
        &maps_main,
        &maps_bw_lobby,
        &maps_duels_lobby,
        &maps_sw_lobby,
        &maps_sunspire,
    ] {
        assert!(dir.is_dir(), "missing map directory at {}", dir.display());
    }

    // 1. Rewritten 4-Tier lobby TOML pointing to all 4 real on-disk maps
    let lobby_src = if lang.is_en() {
        repo.join("config/lobby.en.toml")
    } else {
        repo.join("config/lobby.toml")
    };
    let lobby_raw = std::fs::read_to_string(&lobby_src)?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = maps_main.display().to_string();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = maps_bw_lobby.display().to_string();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = maps_duels_lobby.display().to_string();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = maps_sw_lobby.display().to_string();
    }
    let lobby_toml = root.join(if lang.is_en() {
        "lobby.en.toml"
    } else {
        "lobby.toml"
    });
    std::fs::write(&lobby_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    // 2. Rewritten SkyWars TOML pointing to real on-disk maps/skywars/*
    let sw_src = if lang.is_en() {
        repo.join("config/skywars.en.toml")
    } else {
        repo.join("config/skywars.toml")
    };
    let sw_raw = std::fs::read_to_string(&sw_src)?;
    let mut sw_cfg: SkywarsConfig = toml::from_str(&sw_raw)?;
    sw_cfg.countdown_seconds = countdown_seconds;
    sw_cfg.fast_countdown_seconds = 1;
    sw_cfg.ending_seconds = ending_seconds;
    sw_cfg.warm_instances_per_map = warm_instances;
    sw_cfg.max_instances_per_map = warm_instances.max(4);
    sw_cfg.arenas.truncate(arena_limit.max(1));
    for arena in &mut sw_cfg.arenas {
        let abs = repo.join(&arena.template_dir);
        assert!(
            abs.is_dir(),
            "missing SkyWars arena map directory at {}",
            abs.display()
        );
        arena.template_dir = abs.display().to_string();
    }
    let skywars_toml = root.join(if lang.is_en() {
        "skywars.en.toml"
    } else {
        "skywars.toml"
    });
    std::fs::write(&skywars_toml, toml::to_string_pretty(&sw_cfg)?)?;

    // 3. Rewritten Duels TOML (1 template for fast startup in cross-plugin mutual exclusion test)
    let duels_raw = std::fs::read_to_string(repo.join("config/duels.toml"))?;
    let mut duels_cfg: DuelsConfig = toml::from_str(&duels_raw)?;
    duels_cfg.countdown_secs = 1;
    duels_cfg.ending_secs = 1;
    duels_cfg.warm_instances_per_map = 1;
    duels_cfg.arenas.truncate(1);
    for arena in &mut duels_cfg.arenas {
        arena.template_dir = repo.join(&arena.template_dir).display().to_string();
    }
    let duels_toml = root.join("duels.toml");
    std::fs::write(&duels_toml, toml::to_string_pretty(&duels_cfg)?)?;

    // 4. Rewritten BedWars configs (for cross-plugin mutual exclusion test)
    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let plugins_dir = root.join("plugins");
    let data_dir = root.join("data");
    let replay_data = data_dir.join("replays");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&replay_data)?;

    let bw_stats = data_dir.join("bedwars_stats.json");
    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!("stats_file = \"{}\"", bw_stats.display()),
        );
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    let arena_raw = std::fs::read_to_string(repo.join("config/bedwars/arenas/sunspire.toml"))?;
    let arena_rewritten = arena_raw.replace(
        "world_dir = \"maps/arenas/sunspire\"",
        &format!("world_dir = \"{}\"", maps_sunspire.display()),
    );
    std::fs::write(arenas_dir.join("sunspire.toml"), arena_rewritten)?;

    // 5. Replay TOML copy (zh or en)
    let replay_src = if lang.is_en() {
        repo.join("config/replay.en.toml")
    } else {
        repo.join("config/replay.toml")
    };
    let replay_toml = root.join(if lang.is_en() {
        "replay.en.toml"
    } else {
        "replay.toml"
    });
    std::fs::copy(&replay_src, &replay_toml)?;

    Ok(SkywarsTestEnv {
        _temp: temp,
        root,
        lobby_toml,
        skywars_toml,
        skywars_cfg: sw_cfg,
        skywars_data: data_dir.join("skywars.json"),
        duels_toml,
        duels_data: data_dir.join("duels.json"),
        auth_data: data_dir.join("auth.json"),
        moderation_data: data_dir.join("moderation.json"),
        social_data: data_dir.join("social.json"),
        replay_toml,
        replay_data,
        plugins_dir,
    })
}

fn server_config_with_default_ac(plugins_dir: &Path, lang: ServerLanguage) -> ServerConfig {
    let mut cfg = ServerConfig::default_for_language(lang);
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 4;
    cfg.world.lobby_world = None; // LobbyPlugin loads all 4 real maps cleanly
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat = AnticheatConfig::default();
    assert!(
        cfg.anticheat.enabled,
        "AnticheatConfig::default() must have anticheat enabled"
    );
    cfg
}

// ============================================================================
// Anticheat Zero-FP Audit Listener
// ============================================================================

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct AcViolationRecord {
    uuid: Uuid,
    check: String,
    vl: f64,
    detail: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct AcPunishRecord {
    uuid: Uuid,
    check: String,
    action: String,
}

struct AcAudit {
    violations: Arc<Mutex<Vec<AcViolationRecord>>>,
    punishments: Arc<Mutex<Vec<AcPunishRecord>>>,
}

impl AcAudit {
    fn attach(server: &RunningServer) -> Self {
        let violations = Arc::new(Mutex::new(Vec::new()));
        let punishments = Arc::new(Mutex::new(Vec::new()));
        {
            let v = Arc::clone(&violations);
            server
                .plugin_events()
                .register::<AnticheatViolationEvent, _>(
                    "skywars-e2e-ac-audit",
                    EventPriority::Monitor,
                    move |ev| {
                        if !ev.cancelled {
                            v.lock().unwrap().push(AcViolationRecord {
                                uuid: ev.uuid,
                                check: ev.check_name.clone(),
                                vl: ev.vl,
                                detail: ev.detail.clone(),
                            });
                        }
                    },
                );
        }
        {
            let p = Arc::clone(&punishments);
            server
                .plugin_events()
                .register::<AnticheatPunishEvent, _>(
                    "skywars-e2e-ac-audit",
                    EventPriority::Monitor,
                    move |ev| {
                        if !ev.cancelled {
                            p.lock().unwrap().push(AcPunishRecord {
                                uuid: ev.uuid,
                                check: ev.check_name.clone(),
                                action: ev.action.clone(),
                            });
                        }
                    },
                );
        }
        Self {
            violations,
            punishments,
        }
    }

    fn assert_zero_fp(&self, context: &str) {
        let vs = self.violations.lock().unwrap();
        let ps = self.punishments.lock().unwrap();
        assert!(
            vs.is_empty(),
            "[{context}] expected 0 anticheat violations, got {}: {:#?}",
            vs.len(),
            *vs
        );
        assert!(
            ps.is_empty(),
            "[{context}] expected 0 anticheat punishments/kicks, got {}: {:#?}",
            ps.len(),
            *ps
        );
    }
}

// ============================================================================
// Text Auditors (Zero-CJK & Zero-Forbidden-Strings)
// ============================================================================

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3400}'..='\u{4DBF}').contains(&c)
            || ('\u{3000}'..='\u{303F}').contains(&c)
            || matches!(
                c,
                '，' | '。' | '！' | '？' | '：' | '；' | '（' | '）' | '【' | '】' | '、'
            )
    })
}

fn check_forbidden_strings(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    if text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.eq_ignore_ascii_case("elo"))
    {
        return Some("elo");
    }
    if text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.eq_ignore_ascii_case("mmr"))
    {
        return Some("mmr");
    }
    if text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.eq_ignore_ascii_case("ranked"))
    {
        return Some("ranked");
    }
    if lower.contains("matchmaking") {
        return Some("matchmaking");
    }
    if text.contains("匹配机制") {
        return Some("匹配机制");
    }
    if text.contains("段位") {
        return Some("段位");
    }
    if text.contains("排位") {
        return Some("排位");
    }
    None
}

// ============================================================================
// Faithful Multi-Version Vanilla Client (`1.8.9`, `1.21.4`, `26.4.1`)
// ============================================================================

fn is_support_block_id(block_id: u16) -> bool {
    !matches!(
        block_id,
        0 | 6
            | 8..=11
            | 30..=32
            | 37..=40
            | 50
            | 51
            | 55
            | 59
            | 63
            | 65
            | 66
            | 68..=72
            | 75..=78
            | 83
            | 90
            | 104..=106
            | 115
            | 119
            | 131
            | 132
            | 141..=143
            | 147
            | 148
            | 157
            | 175..=177
    )
}

fn compute_support_y(handle: &dyn ServerHandle, uuid: Uuid, x: f64, y: f64, z: f64) -> f64 {
    let Some(world) = handle.player_world(uuid) else {
        return -128.0;
    };
    let min_bx = (x - 0.29).floor() as i32;
    let max_bx = (x + 0.29).floor() as i32;
    let min_bz = (z - 0.29).floor() as i32;
    let max_bz = (z + 0.29).floor() as i32;
    let start_by = (y - 1e-4).floor().clamp(0.0, 255.0) as i32;

    let mut highest = -128.0_f64;
    for by in (0..=start_by).rev() {
        for bx in min_bx..=max_bx {
            for bz in min_bz..=max_bz {
                let id = handle
                    .get_block_in(&world, BlockPos::new(bx, by, bz))
                    .block_id();
                if is_support_block_id(id) {
                    let top = if matches!(id, 54 | 130 | 146) {
                        f64::from(by) + 0.875
                    } else {
                        f64::from(by + 1)
                    };
                    if top <= y + 0.05 && top > highest {
                        highest = top;
                    }
                }
            }
        }
        if highest > -100.0 {
            break;
        }
    }
    highest
}

struct SwClient {
    inner: MockMcClient,
    handle: Arc<dyn ServerHandle>,
    version: ProtocolVersion,
    uuid: Uuid,
    entity_id: Option<EntityId>,
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
    flying: bool,
    allow_flying: bool,
    gamemode: GameMode,
    health: f32,
    food: i32,
    saturation: f32,
    xp_bar: f32,
    xp_level: i32,
    total_xp: i32,
    held_slot: i16,
    needs_tp_echo: bool,
    cursor_item: Option<ItemStack>,
    slots: HashMap<i16, Option<ItemStack>>,
    window_items: HashMap<u8, Vec<Option<ItemStack>>>,
    window_properties: Vec<(u8, i16, i16)>,
    open_windows: Vec<(u8, String)>,
    effects: HashMap<i8, (i8, i32)>,
    player_names: HashMap<Uuid, String>,
    player_properties: HashMap<Uuid, Vec<ProfileProperty>>,
    spawned_players: HashMap<EntityId, (Uuid, f64, f64, f64)>,
    spawned_objects: Vec<(EntityId, i8, f64, f64, f64)>,
    hologram_texts: Vec<String>,
    scoreboard_titles: Vec<String>,
    scoreboard_lines: Vec<String>,
    tablist_headers: Vec<String>,
    tablist_footers: Vec<String>,
    titles: Vec<String>,
    chat_messages: Vec<String>,
    action_bars: Vec<String>,
    visible_texts: Vec<String>,
    history: Vec<DecodedClientbound>,
}

impl SwClient {
    async fn connect(
        addr: SocketAddr,
        handle: Arc<dyn ServerHandle>,
        version: ProtocolVersion,
        username: &str,
    ) -> anyhow::Result<Self> {
        let mut inner = MockMcClient::connect_and_login_version(addr, version, username).await?;
        let uuid = inner.uuid().context("missing login uuid")?;
        let mut initial = Vec::new();
        let (hf_pkt, before_hf) = inner
            .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                matches!(d.packet, PlayClientbound::PlayerListHeaderAndFooter { .. })
                    .then(|| d.clone())
            })
            .await?;
        initial.extend(before_hf);
        initial.push(hf_pkt);
        let extra = inner
            .collect_for_with_meta(Duration::from_millis(350), true)
            .await?;
        initial.extend(extra);

        let mut client = Self {
            inner,
            handle,
            version,
            uuid,
            entity_id: None,
            x: 0.5,
            y: 65.0,
            z: 0.5,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            yaw: 180.0,
            pitch: 0.0,
            on_ground: true,
            flying: false,
            allow_flying: false,
            gamemode: GameMode::Adventure,
            health: 20.0,
            food: 20,
            saturation: 5.0,
            xp_bar: 0.0,
            xp_level: 0,
            total_xp: 0,
            held_slot: 0,
            needs_tp_echo: false,
            cursor_item: None,
            slots: HashMap::new(),
            window_items: HashMap::new(),
            window_properties: Vec::new(),
            open_windows: Vec::new(),
            effects: HashMap::new(),
            player_names: HashMap::new(),
            player_properties: HashMap::new(),
            spawned_players: HashMap::new(),
            spawned_objects: Vec::new(),
            hologram_texts: Vec::new(),
            scoreboard_titles: Vec::new(),
            scoreboard_lines: Vec::new(),
            tablist_headers: Vec::new(),
            tablist_footers: Vec::new(),
            titles: Vec::new(),
            chat_messages: Vec::new(),
            action_bars: Vec::new(),
            visible_texts: Vec::new(),
            history: Vec::new(),
        };
        client.ingest(&initial);
        if client.needs_tp_echo {
            client.echo_teleport().await?;
        }
        Ok(client)
    }

    fn zero_eps(&self) -> f64 {
        if self.version.protocol >= 477 {
            0.003
        } else {
            0.005
        }
    }

    fn clear_history(&mut self) {
        self.history.clear();
        self.open_windows.clear();
        self.window_properties.clear();
        self.spawned_objects.clear();
    }

    fn clear_chat(&mut self) {
        self.chat_messages.clear();
        self.action_bars.clear();
        self.titles.clear();
    }

    fn ingest(&mut self, pkts: &[DecodedClientbound]) {
        for d in pkts {
            match &d.packet {
                PlayClientbound::ChatMessage { message, position } => {
                    let plain = message.to_plain_text();
                    self.visible_texts.push(plain.clone());
                    if *position == ChatPosition::ActionBar {
                        self.action_bars.push(plain);
                    } else {
                        self.chat_messages.push(plain);
                    }
                }
                PlayClientbound::Title(TitleAction::SetTitle(c) | TitleAction::SetSubtitle(c)) => {
                    let plain = c.to_plain_text();
                    self.titles.push(plain.clone());
                    self.visible_texts.push(plain);
                }
                PlayClientbound::PlayerListHeaderAndFooter { header, footer } => {
                    let h = header.to_plain_text();
                    let f = footer.to_plain_text();
                    self.tablist_headers.push(h.clone());
                    self.tablist_footers.push(f.clone());
                    self.visible_texts.push(h);
                    self.visible_texts.push(f);
                }
                PlayClientbound::OpenWindow {
                    window_id,
                    window_title,
                    ..
                } => {
                    let plain = window_title.to_plain_text();
                    self.open_windows.push((*window_id, plain.clone()));
                    self.visible_texts.push(plain);
                }
                PlayClientbound::ScoreboardObjective {
                    value: Some(val), ..
                } => {
                    self.scoreboard_titles.push(val.clone());
                    self.visible_texts.push(val.clone());
                }
                PlayClientbound::UpdateScore { score_name, .. } => {
                    self.scoreboard_lines.push(score_name.clone());
                    self.visible_texts.push(score_name.clone());
                }
                PlayClientbound::Teams {
                    mode:
                        TeamMode::Create {
                            display_name,
                            prefix,
                            suffix,
                            ..
                        }
                        | TeamMode::UpdateInfo {
                            display_name,
                            prefix,
                            suffix,
                            ..
                        },
                    ..
                } => {
                    let combined = format!("{prefix}{suffix}");
                    self.scoreboard_lines.push(combined.clone());
                    self.visible_texts.push(display_name.clone());
                    self.visible_texts.push(combined);
                }
                PlayClientbound::SpawnMob {
                    mob_type: 30,
                    metadata,
                    ..
                } => {
                    for val in metadata.entries().values() {
                        if let MetadataValue::String(text) = val {
                            if !text.is_empty() {
                                self.hologram_texts.push(text.clone());
                                self.visible_texts.push(text.clone());
                            }
                        }
                    }
                }
                PlayClientbound::EntityMetadata { metadata, .. } => {
                    for val in metadata.entries().values() {
                        if let MetadataValue::String(text) = val {
                            if !text.is_empty() {
                                self.hologram_texts.push(text.clone());
                                self.visible_texts.push(text.clone());
                            }
                        }
                    }
                }
                _ => {}
            }

            match &d.packet {
                PlayClientbound::JoinGame {
                    entity_id,
                    gamemode,
                    ..
                } => {
                    self.entity_id = Some(*entity_id);
                    self.gamemode = *gamemode;
                }
                PlayClientbound::Respawn { gamemode, .. } => {
                    self.gamemode = *gamemode;
                    self.spawned_players.clear();
                }
                PlayClientbound::ChangeGameState { reason: 3, value } => {
                    self.gamemode = match *value as u8 {
                        0 => GameMode::Survival,
                        1 => GameMode::Creative,
                        2 => GameMode::Adventure,
                        3 => GameMode::Spectator,
                        _ => self.gamemode,
                    };
                }
                PlayClientbound::PlayerAbilities(abilities) => {
                    self.allow_flying = abilities.allow_flying;
                    self.flying = abilities.flying;
                    if self.flying {
                        self.on_ground = false;
                        self.vy = 0.0;
                    }
                }
                PlayClientbound::PlayerPositionAndLook {
                    x,
                    y,
                    z,
                    yaw,
                    pitch,
                    flags,
                } => {
                    self.x = if (flags & 0x01) != 0 { self.x + *x } else { *x };
                    self.y = if (flags & 0x02) != 0 { self.y + *y } else { *y };
                    self.z = if (flags & 0x04) != 0 { self.z + *z } else { *z };
                    self.yaw = if (flags & 0x08) != 0 {
                        self.yaw + *yaw
                    } else {
                        *yaw
                    };
                    self.pitch = if (flags & 0x10) != 0 {
                        self.pitch + *pitch
                    } else {
                        *pitch
                    };
                    self.vx = 0.0;
                    self.vy = 0.0;
                    self.vz = 0.0;
                    let support_y =
                        compute_support_y(self.handle.as_ref(), self.uuid, self.x, self.y, self.z);
                    self.on_ground = !self.flying && (self.y - support_y).abs() < 0.05;
                    self.needs_tp_echo = true;
                }
                PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_x,
                    velocity_y,
                    velocity_z,
                } if Some(*entity_id) == self.entity_id => {
                    self.vx = f64::from(*velocity_x) / 8000.0;
                    self.vy = f64::from(*velocity_y) / 8000.0;
                    self.vz = f64::from(*velocity_z) / 8000.0;
                }
                PlayClientbound::UpdateHealth {
                    health,
                    food,
                    food_saturation,
                } => {
                    self.health = *health;
                    self.food = *food;
                    self.saturation = *food_saturation;
                }
                PlayClientbound::SetExperience {
                    experience_bar,
                    level,
                    total_experience,
                } => {
                    self.xp_bar = *experience_bar;
                    self.xp_level = *level;
                    self.total_xp = *total_experience;
                }
                PlayClientbound::WindowProperty {
                    window_id,
                    property,
                    value,
                } => {
                    self.window_properties.push((*window_id, *property, *value));
                }
                PlayClientbound::HeldItemChange { slot } => {
                    self.held_slot = i16::from(*slot);
                }
                PlayClientbound::EntityEffect {
                    entity_id,
                    effect_id,
                    amplifier,
                    duration,
                    ..
                } if Some(*entity_id) == self.entity_id => {
                    self.effects.insert(*effect_id, (*amplifier, *duration));
                }
                PlayClientbound::RemoveEntityEffect {
                    entity_id,
                    effect_id,
                } if Some(*entity_id) == self.entity_id => {
                    self.effects.remove(effect_id);
                }
                PlayClientbound::SetSlot {
                    window_id,
                    slot,
                    item,
                } => {
                    if let Some(it) = item {
                        if let Some(name) = it.display_name() {
                            self.visible_texts.push(name);
                        }
                        self.visible_texts.extend(it.lore());
                    }
                    if *window_id == -1 && *slot == -1 {
                        self.cursor_item = item.clone();
                    } else if *window_id == 0 || *window_id == -2 {
                        self.slots.insert(*slot, item.clone());
                    } else if *window_id > 0 && *slot >= 0 {
                        let wid = *window_id as u8;
                        let entry = self.window_items.entry(wid).or_default();
                        let idx = *slot as usize;
                        if idx >= entry.len() {
                            entry.resize(idx + 1, None);
                        }
                        entry[idx] = item.clone();
                    }
                }
                PlayClientbound::WindowItems { window_id, slots } => {
                    for it in slots.iter().flatten() {
                        if let Some(name) = it.display_name() {
                            self.visible_texts.push(name);
                        }
                        self.visible_texts.extend(it.lore());
                    }
                    if *window_id == 0 {
                        self.slots.clear();
                        for (idx, item) in slots.iter().enumerate() {
                            self.slots.insert(idx as i16, item.clone());
                        }
                    } else {
                        self.window_items.insert(*window_id, slots.clone());
                    }
                }
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                    for e in entries {
                        self.player_names
                            .insert(e.profile.uuid, e.profile.name.clone());
                        if !e.profile.properties.is_empty() {
                            self.player_properties
                                .insert(e.profile.uuid, e.profile.properties.clone());
                        }
                    }
                }
                PlayClientbound::SpawnPlayer {
                    entity_id,
                    player_uuid,
                    x,
                    y,
                    z,
                    ..
                } => {
                    let (fx, fy, fz) = d.entity_wire_pos.unwrap_or((
                        f64::from(*x) / 32.0,
                        f64::from(*y) / 32.0,
                        f64::from(*z) / 32.0,
                    ));
                    self.spawned_players
                        .insert(*entity_id, (*player_uuid, fx, fy, fz));
                }
                PlayClientbound::SpawnObject {
                    entity_id,
                    kind,
                    x,
                    y,
                    z,
                    ..
                } => {
                    let (fx, fy, fz) = d.entity_wire_pos.unwrap_or((
                        f64::from(*x) / 32.0,
                        f64::from(*y) / 32.0,
                        f64::from(*z) / 32.0,
                    ));
                    self.spawned_objects.push((*entity_id, *kind, fx, fy, fz));
                }
                PlayClientbound::DestroyEntities { entity_ids } => {
                    for eid in entity_ids {
                        self.spawned_players.remove(eid);
                    }
                }
                _ => {}
            }
        }
        self.history.extend_from_slice(pkts);
    }

    async fn drain(&mut self, window: Duration) -> anyhow::Result<Vec<DecodedClientbound>> {
        let pkts = self.inner.collect_for_with_meta(window, true).await?;
        self.ingest(&pkts);
        Ok(pkts)
    }

    /// Drains all currently queued server packets (including large cross-world chunk bursts on
    /// `1.8.9`–`26.4.1`) until the socket is quiet for `idle_slice` or `max_total` elapses.
    async fn drain_buffered(
        &mut self,
        idle_slice: Duration,
        max_total: Duration,
    ) -> anyhow::Result<Vec<DecodedClientbound>> {
        let deadline = Instant::now() + max_total;
        let mut all = Vec::new();
        loop {
            let chunk = self.inner.collect_for_with_meta(idle_slice, true).await?;
            if chunk.is_empty() {
                break;
            }
            self.ingest(&chunk);
            all.extend(chunk);
            if Instant::now() >= deadline {
                break;
            }
        }
        Ok(all)
    }

    async fn echo_teleport(&mut self) -> anyhow::Result<()> {
        self.needs_tp_echo = false;
        self.inner
            .send_position_and_look(
                self.x,
                self.y,
                self.z,
                self.yaw,
                self.pitch,
                self.on_ground,
            )
            .await?;
        if self.version.protocol >= 768 {
            self.inner.send_client_tick_end().await?;
        }
        Ok(())
    }

    /// Advances 1 Vanilla physics tick (50ms paced), dynamically reading real world floor support,
    /// applying server knockback (`EntityVelocity`), flight hover, gravity, and teleport echoes
    /// so `AnticheatConfig::default()` stays at 0 VL across `1.8.9`, `1.21.4`, and `26.4.1`.
    async fn step_tick(
        &mut self,
        walk_forward: bool,
        target_yaw: Option<f32>,
        target_pitch: Option<f32>,
    ) -> anyhow::Result<Vec<DecodedClientbound>> {
        if self.needs_tp_echo {
            self.echo_teleport().await?;
            return self.drain(Duration::from_millis(52)).await;
        }

        if let Some(y) = target_yaw {
            self.yaw = y;
        }
        if let Some(p) = target_pitch {
            self.pitch = p;
        }

        if self.flying {
            self.vx = 0.0;
            self.vy = 0.0;
            self.vz = 0.0;
            self.on_ground = false;
            self.inner
                .send_position_and_look(self.x, self.y, self.z, self.yaw, self.pitch, false)
                .await?;
            if self.version.protocol >= 768 {
                self.inner.send_client_tick_end().await?;
            }
            return self.drain(Duration::from_millis(52)).await;
        }

        let support_here =
            compute_support_y(self.handle.as_ref(), self.uuid, self.x, self.y, self.z);
        if self.on_ground && self.y > support_here + 0.05 {
            self.on_ground = false;
        }

        let eps = self.zero_eps();
        if self.vx.abs() < eps {
            self.vx = 0.0;
        }
        if self.vz.abs() < eps {
            self.vz = 0.0;
        }
        if !self.on_ground && self.vy.abs() < eps {
            self.vy = 0.0;
        }

        let forward = if walk_forward { MC_INPUT_SCALE } else { 0.0 };

        if self.on_ground {
            if forward > 0.0 {
                let fric = MC_BASE_MOVE_SPEED
                    * (MC_GROUND_FRICTION_NUM
                        / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
                let yaw_rad = f64::from(self.yaw).to_radians();
                self.vx += -yaw_rad.sin() * fric;
                self.vz += yaw_rad.cos() * fric;
            }
            if self.vy > 0.0 {
                self.on_ground = false;
                self.y += self.vy;
            }
            self.x += self.vx;
            self.z += self.vz;

            let next_support =
                compute_support_y(self.handle.as_ref(), self.uuid, self.x, self.y, self.z);
            if self.on_ground && self.y > next_support + 0.05 {
                self.on_ground = false;
            }

            self.inner
                .send_position_and_look(
                    self.x,
                    self.y,
                    self.z,
                    self.yaw,
                    self.pitch,
                    self.on_ground,
                )
                .await?;
            if self.version.protocol >= 768 {
                self.inner.send_client_tick_end().await?;
            }

            self.vx *= MC_STONE_SLIP;
            self.vz *= MC_STONE_SLIP;
            if !self.on_ground {
                self.vy = (self.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            } else {
                self.vy = 0.0;
            }
        } else {
            if forward > 0.0 {
                let yaw_rad = f64::from(self.yaw).to_radians();
                self.vx += -yaw_rad.sin() * MC_AIR_FRICTION;
                self.vz += yaw_rad.cos() * MC_AIR_FRICTION;
            }
            self.x += self.vx;
            self.z += self.vz;

            let next_support =
                compute_support_y(self.handle.as_ref(), self.uuid, self.x, self.y, self.z);
            let next_y = self.y + self.vy;
            if next_y <= next_support && self.vy <= 0.0 {
                self.y = next_support;
                self.on_ground = true;
                self.vy = 0.0;
            } else {
                self.y = next_y;
                self.vy = (self.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }

            self.inner
                .send_position_and_look(
                    self.x,
                    self.y,
                    self.z,
                    self.yaw,
                    self.pitch,
                    self.on_ground,
                )
                .await?;
            if self.version.protocol >= 768 {
                self.inner.send_client_tick_end().await?;
            }

            self.vx *= MC_AIR_SLIP;
            self.vz *= MC_AIR_SLIP;
        }

        self.drain(Duration::from_millis(52)).await
    }

    async fn select_hotbar(&mut self, slot: i16) -> anyhow::Result<()> {
        self.held_slot = slot;
        self.inner.send_held_item_change(slot).await?;
        Ok(())
    }

    async fn use_held_item(&mut self, item: Option<ItemStack>) -> anyhow::Result<()> {
        self.inner
            .send_use_item_with_look(item, self.yaw, self.pitch)
            .await
    }

    fn slot_item_id(&self, window_slot: usize) -> Option<i16> {
        self.slots
            .get(&(window_slot as i16))
            .and_then(|s| s.as_ref())
            .map(|i| i.item_id)
    }

    fn find_npc_near(&self, tx: f64, ty: f64, tz: f64, max_dist: f64) -> Option<(EntityId, Uuid)> {
        self.spawned_players
            .iter()
            .find_map(|(&eid, &(uuid, x, y, z))| {
                let d2 = (x - tx).powi(2) + (y - ty).powi(2) + (z - tz).powi(2);
                (d2 <= max_dist * max_dist).then_some((eid, uuid))
            })
    }

    fn assert_no_forbidden_strings(&self, context: &str) {
        assert!(
            !self.visible_texts.is_empty(),
            "[{context}] expected captured player-visible text packets"
        );
        for text in &self.visible_texts {
            if let Some(hit) = check_forbidden_strings(text) {
                panic!("[{context}] player-visible wire text contained forbidden string '{hit}': {text:?}");
            }
        }
    }

    fn assert_zero_cjk(&self, context: &str) {
        assert!(
            !self.visible_texts.is_empty(),
            "[{context}] expected captured player-visible text packets"
        );
        for text in &self.visible_texts {
            assert!(
                !has_cjk(text),
                "[{context}] English-mode player-visible wire text contained CJK: {text:?}"
            );
        }
    }

    fn disconnect(self) -> impl std::future::Future<Output = anyhow::Result<()>> {
        self.inner.disconnect()
    }
}

fn yaw_pitch_to(from: (f64, f64, f64), to: (f64, f64, f64)) -> (f32, f32) {
    let dx = to.0 - from.0;
    let dy = (to.1 + 1.1) - (from.1 + 1.62);
    let dz = to.2 - from.2;
    let horiz = (dx * dx + dz * dz).sqrt().max(1e-6);
    let yaw = (-dx).atan2(dz).to_degrees() as f32;
    let pitch = (-dy).atan2(horiz).to_degrees().clamp(-89.0, 89.0) as f32;
    (yaw, pitch)
}

async fn step_all(clients: &mut [&mut SwClient]) -> anyhow::Result<()> {
    // Pace all clients together in a single ~52ms tick slice so multi-client suites stay fast!
    let start = Instant::now();
    for c in clients.iter_mut() {
        if c.needs_tp_echo {
            c.echo_teleport().await?;
            continue;
        }
        if c.flying {
            c.vx = 0.0;
            c.vy = 0.0;
            c.vz = 0.0;
            c.on_ground = false;
            c.inner
                .send_position_and_look(c.x, c.y, c.z, c.yaw, c.pitch, false)
                .await?;
            if c.version.protocol >= 768 {
                c.inner.send_client_tick_end().await?;
            }
            continue;
        }
        let support_here = compute_support_y(c.handle.as_ref(), c.uuid, c.x, c.y, c.z);
        if c.on_ground && c.y > support_here + 0.05 {
            c.on_ground = false;
        }
        let eps = c.zero_eps();
        if c.vx.abs() < eps {
            c.vx = 0.0;
        }
        if c.vz.abs() < eps {
            c.vz = 0.0;
        }
        if !c.on_ground && c.vy.abs() < eps {
            c.vy = 0.0;
        }
        if c.on_ground {
            if c.vy > 0.0 {
                c.on_ground = false;
                c.y += c.vy;
            }
            c.x += c.vx;
            c.z += c.vz;
            let next_support = compute_support_y(c.handle.as_ref(), c.uuid, c.x, c.y, c.z);
            if c.on_ground && c.y > next_support + 0.05 {
                c.on_ground = false;
            }
            c.inner
                .send_position_and_look(c.x, c.y, c.z, c.yaw, c.pitch, c.on_ground)
                .await?;
            if c.version.protocol >= 768 {
                c.inner.send_client_tick_end().await?;
            }
            c.vx *= MC_STONE_SLIP;
            c.vz *= MC_STONE_SLIP;
            if !c.on_ground {
                c.vy = (c.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            } else {
                c.vy = 0.0;
            }
        } else {
            c.x += c.vx;
            c.z += c.vz;
            let next_support = compute_support_y(c.handle.as_ref(), c.uuid, c.x, c.y, c.z);
            let next_y = c.y + c.vy;
            if next_y <= next_support && c.vy <= 0.0 {
                c.y = next_support;
                c.on_ground = true;
                c.vy = 0.0;
            } else {
                c.y = next_y;
                c.vy = (c.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }
            c.inner
                .send_position_and_look(c.x, c.y, c.z, c.yaw, c.pitch, c.on_ground)
                .await?;
            if c.version.protocol >= 768 {
                c.inner.send_client_tick_end().await?;
            }
            c.vx *= MC_AIR_SLIP;
            c.vz *= MC_AIR_SLIP;
        }
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    for c in clients.iter_mut() {
        let _ = c
            .drain_buffered(Duration::from_millis(4), Duration::from_millis(200))
            .await?;
    }
    let elapsed = start.elapsed();
    if elapsed < Duration::from_millis(50) {
        tokio::time::sleep(Duration::from_millis(50) - elapsed).await;
    }
    Ok(())
}

async fn walk_client_to(
    mover: &mut SwClient,
    others: &mut [&mut SwClient],
    target_x: f64,
    target_z: f64,
    tolerance: f64,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        let dx = target_x - mover.x;
        let dz = target_z - mover.z;
        if (dx * dx + dz * dz).sqrt() <= tolerance {
            // Settle horizontal velocity cleanly
            for _ in 0..3 {
                mover.step_tick(false, None, None).await?;
                for o in others.iter_mut() {
                    let _ = o.drain(Duration::from_millis(4)).await?;
                }
            }
            return Ok(());
        }
        let yaw = (-dx).atan2(dz).to_degrees() as f32;
        mover.step_tick(true, Some(yaw), Some(0.0)).await?;
        for o in others.iter_mut() {
            // Keep idle peers ticking cleanly too
            if o.needs_tp_echo {
                o.echo_teleport().await?;
            } else {
                o.inner
                    .send_position_and_look(o.x, o.y, o.z, o.yaw, o.pitch, o.on_ground)
                    .await?;
                if o.version.protocol >= 768 {
                    o.inner.send_client_tick_end().await?;
                }
            }
            let _ = o.drain(Duration::from_millis(4)).await?;
        }
    }
    bail!(
        "walk_client_to timed out at ({:.2}, {:.2}, {:.2}) -> target ({target_x:.2}, {target_z:.2})",
        mover.x,
        mover.y,
        mover.z
    )
}

async fn wait_for_world(
    handle: &Arc<dyn ServerHandle>,
    clients: &mut [&mut SwClient],
    target_idx: usize,
    predicate: impl Fn(Option<&str>) -> bool,
    max_ticks: usize,
) -> anyhow::Result<String> {
    let target_uuid = clients[target_idx].uuid;
    for _ in 0..max_ticks {
        step_all(clients).await?;
        if let Some(w) = handle.player_world(target_uuid) {
            if predicate(Some(w.as_str())) {
                // Drain & echo the cross-world spawn teleport cleanly so `has_pending_teleport`
                // is cleared on the server before the caller sends interactions or commands.
                for _ in 0..8 {
                    step_all(clients).await?;
                    let synced = !clients[target_idx].needs_tp_echo
                        && handle.get_player(target_uuid).is_some_and(|p| {
                            (p.location.x - clients[target_idx].x).abs() < 0.5
                                && (p.location.y - clients[target_idx].y).abs() < 0.5
                                && (p.location.z - clients[target_idx].z).abs() < 0.5
                        });
                    if synced {
                        break;
                    }
                }
                step_all(clients).await?;
                return Ok(w);
            }
        }
    }
    bail!(
        "timed out waiting for player world; current={:?}",
        handle.player_world(target_uuid)
    )
}

/// Breaks a Survival block cleanly over real TCP respecting `expected_break_time_ms` (0 FastBreak FP!).
async fn dig_block_survival(
    digger: &mut SwClient,
    others: &mut [&mut SwClient],
    pos: BlockPos,
    block_id: u16,
    held_item_id: Option<i16>,
    efficiency_level: u8,
) -> anyhow::Result<()> {
    let min_ms = expected_break_time_ms(block_id, held_item_id, efficiency_level, 0, 0);
    // Add generous 300ms margin above vanilla min break time so FastBreak stays at 0 VL
    let wait_ticks = ((min_ms + 300).div_ceil(50) as usize).max(4);
    let (yaw, pitch) = yaw_pitch_to(
        (digger.x, digger.y, digger.z),
        (
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) - 0.6,
            f64::from(pos.z) + 0.5,
        ),
    );
    digger.yaw = yaw;
    digger.pitch = pitch;
    digger.inner.send_animation().await?;
    digger.inner.send_digging(DIG_START, pos, 1).await?;
    for _ in 0..wait_ticks {
        digger.inner.send_animation().await?;
        let mut all: Vec<&mut SwClient> = Vec::with_capacity(others.len() + 1);
        all.push(digger);
        for o in others.iter_mut() {
            all.push(*o);
        }
        step_all(&mut all).await?;
    }
    digger.inner.send_digging(DIG_FINISH, pos, 1).await?;
    for _ in 0..3 {
        let mut all: Vec<&mut SwClient> = Vec::with_capacity(others.len() + 1);
        all.push(digger);
        for o in others.iter_mut() {
            all.push(*o);
        }
        step_all(&mut all).await?;
    }
    Ok(())
}

// ============================================================================
// TEST 1: 4-Tier Lobby Navigation, NPCs, Switcher GUI, Commands & SkyWars GUIs
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_four_tier_lobby_navigation_npcs_switcher_gui_and_commands() -> anyhow::Result<()> {
    let env = prepare_skywars_env(ServerLanguage::Zh, 2, 1, 1, 1)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();
    let sw_plugin = SkywarsPlugin::with_paths(env.skywars_toml.clone(), env.skywars_data.clone());
    let sw_rt = sw_plugin.runtime();
    let replay_plugin = ReplayPlugin::with_paths(env.replay_toml.clone(), env.replay_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .with_plugin(Box::new(replay_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut c18 = SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwNav18")
        .await?;
    let mut c121 =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_21_4, "SwNav121").await?;
    let mut c26 =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwNav26").await?;

    for _ in 0..3 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }

    // 1. All 3 join Main Hub (`bw_lobby`); verify all 3 V-formation gateway NPCs (`goto_bedwars`,
    //    `goto_duels`, `goto_skywars`) and `goto_skywars` skin & hologram!
    for c in [&c18, &c121, &c26] {
        assert_eq!(handle.player_world(c.uuid).as_deref(), Some("bw_lobby"));
        assert!(
            c.find_npc_near(-5.5, 66.0, -12.5, 0.8).is_some(),
            "goto_bedwars NPC must spawn at (-5.5, 66.0, -12.5) in bw_lobby"
        );
        assert!(
            c.find_npc_near(6.5, 66.0, -12.5, 0.8).is_some(),
            "goto_duels NPC must spawn at (6.5, 66.0, -12.5) in bw_lobby"
        );
        let (_npc_eid, npc_uuid) = c
            .find_npc_near(0.5, 65.0, -5.5, 0.8)
            .expect("goto_skywars NPC must spawn at (0.5, 65.0, -5.5) in bw_lobby");
        let props = c
            .player_properties
            .get(&npc_uuid)
            .expect("goto_skywars NPC must carry Mojang-signed textures skin property");
        assert!(
            props
                .iter()
                .any(|p| p.name == "textures" && !p.value.is_empty() && p.signature.is_some()),
            "goto_skywars NPC skin property missing textures/signature: {props:?}"
        );
        assert!(
            c.hologram_texts.iter().any(|h| h.contains("空岛战争")),
            "goto_skywars hologram must mention 空岛战争: {:?}",
            c.hologram_texts
        );
    }

    // Verify total 4-tier NPC count registered in LobbyRuntime (3 Main + 8 BW + 10 Duels + 6 SW = 27)
    let sw_npcs: Vec<_> = lobby_rt
        .active_npcs()
        .into_iter()
        .filter(|n| n.world == "skywars_lobby")
        .collect();
    assert_eq!(
        sw_npcs.len(),
        6,
        "skywars_lobby must spawn all 6 NPCs: {:?}",
        sw_npcs.iter().map(|n| &n.id).collect::<Vec<_>>()
    );
    let sw_npc_ids: HashSet<&str> = sw_npcs.iter().map(|n| n.id.as_str()).collect();
    for expected_id in [
        "sw_normal",
        "sw_insane",
        "sw_kits",
        "sw_perks",
        "sw_replays",
        "goto_main",
    ] {
        assert!(
            sw_npc_ids.contains(expected_id),
            "missing SkyWars lobby NPC '{expected_id}'"
        );
    }

    // 2. Navigate to `skywars_lobby` via ALL 3 methods across 3 MC versions:
    //    - 1.8.9 (`c18`): Lobby Switcher GUI (`window_id = 41`, click slot `16`)
    //    - 1.21.4 (`c121`): walk up to `goto_skywars` NPC & right-click
    //    - 26.4.1 (`c26`): `/swlobby` command
    c18.clear_history();
    c18.select_hotbar((SLOT_MAIN_SWITCHER - 36) as i16).await?;
    step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    c18.use_held_item(Some(ItemStack::new(LOBBY_ITEM_COMPASS, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert!(
        c18.open_windows
            .iter()
            .any(|(wid, _)| *wid == LOBBY_SWITCHER_WINDOW_ID),
        "Main Hub compass must open Lobby Switcher GUI (window_id=41): {:?}",
        c18.open_windows
    );
    let switcher_slots = c18
        .window_items
        .get(&LOBBY_SWITCHER_WINDOW_ID)
        .expect("Lobby Switcher WindowItems(41) received");
    assert_eq!(
        switcher_slots.get(16).and_then(|s| s.as_ref()).map(|i| i.item_id),
        Some(LOBBY_ITEM_FEATHER),
        "Lobby Switcher slot 16 must be SkyWars Feather (288)"
    );
    c18.inner
        .send_click_window(
            LOBBY_SWITCHER_WINDOW_ID,
            16,
            0,
            1,
            0,
            Some(ItemStack::new(LOBBY_ITEM_FEATHER, 1, 0)),
        )
        .await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        0,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    // c121 walks within reach of `goto_skywars` at (0.5, 65.0, -5.5) and right-clicks it
    walk_client_to(&mut c121, &mut [&mut c18, &mut c26], 0.5, -3.0, 0.8, 60).await?;
    let (goto_sw_eid, _) = c121
        .find_npc_near(0.5, 65.0, -5.5, 0.8)
        .expect("goto_skywars NPC tracked on 1.21.4");
    c121.inner
        .send_use_entity(goto_sw_eid, UseEntityAction::Interact)
        .await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    // c26 uses `/swlobby`
    c26.inner.send_command("swlobby").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        2,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    // Allow incremental deferred chunks around skywars_lobby spawn `(0, 0)` (e.g. `(-1, -1)`
    // holding `sw_normal`) to finish streaming across all 3 protocol versions (`1.8.9`, `1.21.4`, `26.4.1`).
    let expected_sw_npcs = [
        ("sw_normal", -5.5, 66.0, -9.5),
        ("sw_insane", 6.5, 66.0, -9.5),
        ("sw_kits", -11.5, 66.0, -4.5),
        ("sw_perks", 12.5, 66.0, -4.5),
        ("sw_replays", -11.5, 66.0, 4.5),
        ("goto_main", 0.5, 65.0, 20.5),
    ];
    for _ in 0..25 {
        let all_visible = [&c18, &c121, &c26].iter().all(|c| {
            expected_sw_npcs
                .iter()
                .all(|&(_, nx, ny, nz)| c.find_npc_near(nx, ny, nz, 1.0).is_some())
        });
        if all_visible {
            break;
        }
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }

    // 3. Verify `skywars_lobby` spawn `(0.5, 65.0, 12.5)`, hotbar (`36, 37, 38, 40, 44`),
    //    SkyWars scoreboard, and all 6 SkyWars NPCs visible on the wire!
    for c in [&c18, &c121, &c26] {
        assert_eq!(
            handle.player_world(c.uuid).as_deref(),
            Some("skywars_lobby")
        );
        assert!(
            (c.x - 0.5).abs() < 0.2 && (c.y - 65.0).abs() < 0.2 && (c.z - 12.5).abs() < 0.2,
            "expected skywars_lobby spawn (0.5, 65.0, 12.5), got ({:.2}, {:.2}, {:.2})",
            c.x,
            c.y,
            c.z
        );
        assert_eq!(
            c.slot_item_id(SLOT_SKYWARS_SELECTOR),
            Some(LOBBY_ITEM_FEATHER),
            "slot 36 must be Feather"
        );
        assert_eq!(
            c.slot_item_id(SLOT_SKYWARS_KITS),
            Some(LOBBY_ITEM_BOW),
            "slot 37 must be Bow"
        );
        assert_eq!(
            c.slot_item_id(SLOT_LOBBY_SWITCHER),
            Some(LOBBY_ITEM_EYE_OF_ENDER),
            "slot 38 must be Eye of Ender"
        );
        assert_eq!(
            c.slot_item_id(SLOT_REPLAYS),
            Some(LOBBY_ITEM_CLOCK),
            "slot 40 must be Clock"
        );
        assert_eq!(
            c.slot_item_id(SLOT_VISIBILITY),
            Some(LOBBY_ITEM_DYE),
            "slot 44 must be Dye"
        );
        assert!(
            c.scoreboard_titles.iter().any(|t| t.contains("空岛战争")),
            "SkyWars Lobby scoreboard title missing on {:?}: {:?}",
            c.version,
            c.scoreboard_titles
        );
        for (id, nx, ny, nz) in expected_sw_npcs {
            assert!(
                c.find_npc_near(nx, ny, nz, 1.0).is_some(),
                "SkyWars Lobby NPC '{id}' at ({nx},{ny},{nz}) not spawned for {:?}",
                c.version
            );
        }
    }

    // 4. Test `/hub` -> `bw_lobby`, `/swlobby` -> `skywars_lobby`, `/hub` -> `bw_lobby`, `/lobby sw` -> `skywars_lobby`
    c18.inner.send_command("hub").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        0,
        |w| w == Some("bw_lobby"),
        40,
    )
    .await?;

    c18.inner.send_command("swlobby").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        0,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    c18.inner.send_command("hub").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        0,
        |w| w == Some("bw_lobby"),
        40,
    )
    .await?;

    c18.inner.send_command("lobby sw").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        0,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    // 5. Open Mode Selector (`90`), Kit Selector (`91`), and Perk Manager (`92`) via hotbar/commands/NPCs,
    //    select a kit & toggle a perk, and verify persistence in storage & on disk!
    // 5A. Hotbar slot 36 Feather -> Mode Selector (`window_id = 90`) -> click slot 20 -> Kit Selector (`91`)
    c18.clear_history();
    c18.select_hotbar((SLOT_SKYWARS_SELECTOR - 36) as i16).await?;
    step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    c18.use_held_item(Some(ItemStack::new(LOBBY_ITEM_FEATHER, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert!(
        c18.open_windows
            .iter()
            .any(|(wid, _)| *wid == SKYWARS_SELECTOR_WINDOW_ID),
        "Feather right-click must open Mode Selector GUI (90): windows={:?}, world={:?}, slot36={:?}, held={:?}, tp_echo={}, chat={:?}",
        c18.open_windows,
        handle.player_world(c18.uuid),
        handle.get_player_slot(c18.uuid, SLOT_SKYWARS_SELECTOR),
        handle.get_player(c18.uuid).map(|p| (p.held_slot, p.gamemode, p.location)),
        c18.needs_tp_echo,
        c18.chat_messages
    );

    // Click slot 20 (Open Kits) inside GUI 90 -> opens Kit Selector (`window_id = 91`)
    c18.clear_history();
    c18.inner
        .send_click_window(
            SKYWARS_SELECTOR_WINDOW_ID,
            SLOT_OPEN_KITS as i16,
            0,
            2,
            0,
            Some(ItemStack::new(ITEM_BOW, 1, 0)),
        )
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert!(
        c18.open_windows
            .iter()
            .any(|(wid, _)| *wid == SKYWARS_KIT_WINDOW_ID),
        "Clicking Open Kits in GUI 90 must open Kit Selector GUI (91): {:?}",
        c18.open_windows
    );

    // Click Knight (`slot 12`) in GUI 91 -> verify kit persisted!
    c18.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, KIT_SLOT_KNIGHT, 0, 3, 0, None)
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert_eq!(
        sw_rt.storage.selected_kit(c18.uuid),
        SkywarsKit::Knight,
        "Clicking Knight in GUI 91 must persist SkywarsKit::Knight"
    );
    // Close Kit Selector via Close Barrier (`slot 31`)
    c18.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, SLOT_KIT_CLOSE as i16, 0, 4, 0, None)
        .await?;
    step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;

    // 5B. Hotbar slot 37 Bow on 26.4.1 -> opens Kit Selector (`91`) -> select Scout (`slot 16`)
    c26.clear_history();
    c26.select_hotbar((SLOT_SKYWARS_KITS - 36) as i16).await?;
    step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    c26.use_held_item(Some(ItemStack::new(LOBBY_ITEM_BOW, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert!(
        c26.open_windows
            .iter()
            .any(|(wid, _)| *wid == SKYWARS_KIT_WINDOW_ID),
        "26.4.1 Bow right-click must open Kit Selector GUI (91)"
    );
    c26.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, KIT_SLOT_SCOUT, 0, 1, 0, None)
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert_eq!(sw_rt.storage.selected_kit(c26.uuid), SkywarsKit::Scout);
    c26.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, SLOT_KIT_CLOSE as i16, 0, 2, 0, None)
        .await?;

    // 5C. `/sw perks` at 0 games played -> opens Perk Manager (`window_id = 92`), verify Gray Dye
    //     (`351:8`) locked perks on slots `10, 11, 12, 14, 15, 16`, click locked slot `16`
    //     (`Bulldozer`) -> verify locked-progress chat arrives & Bulldozer stays disabled (NOT persisted!).
    let default_unlock_cfg = PerkUnlockGamesConfig::default();
    assert_eq!(
        env.skywars_cfg.perk_unlock_games, default_unlock_cfg,
        "config/skywars.toml must load default 3/5/10/20/30/50 perk unlock thresholds"
    );
    assert_eq!(sw_rt.storage.games_played(c18.uuid), 0);
    assert!(
        sw_rt.storage.enabled_perks(c18.uuid).is_empty(),
        "New players must start with 0 enabled perks by default"
    );
    assert!(
        sw_rt
            .storage
            .effective_enabled_perks(c18.uuid, &default_unlock_cfg)
            .is_empty(),
        "New players must have 0 effective enabled perks at 0 games played"
    );

    c18.clear_history();
    c18.clear_chat();
    c18.window_items.remove(&SKYWARS_PERK_WINDOW_ID);
    c18.inner.send_command("sw perks").await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert!(
        c18.open_windows
            .iter()
            .any(|(wid, title)| *wid == SKYWARS_PERK_WINDOW_ID && title.contains("(0/6)")),
        "/sw perks must open Perk Manager GUI (92) showing (0/6) unlocked: {:?}",
        c18.open_windows
    );
    let perk_slots = c18
        .window_items
        .get(&SKYWARS_PERK_WINDOW_ID)
        .expect("Perk Manager WindowItems(92) received")
        .clone();
    let info_item = perk_slots
        .get(SLOT_PERK_INFO)
        .and_then(|s| s.as_ref())
        .expect("Perk Manager slot 4 must contain Progression Book");
    assert_eq!(info_item.item_id, ITEM_BOOK);
    assert!(
        info_item.lore().iter().any(|l| l.contains("0/6")),
        "Perk Manager progression book lore must show 0/6 unlocked: {:?}",
        info_item.lore()
    );
    assert_eq!(
        PERK_GUI_SLOTS.map(|(s, _)| s),
        [10, 11, 12, 14, 15, 16],
        "PERK_GUI_SLOTS must map to [10, 11, 12, 14, 15, 16]"
    );
    for &(slot, perk) in &PERK_GUI_SLOTS {
        let item = perk_slots
            .get(slot)
            .and_then(|s| s.as_ref())
            .unwrap_or_else(|| panic!("Perk Manager slot {slot} ({perk:?}) must be populated"));
        assert_eq!(
            (item.item_id, item.damage),
            (ITEM_DYE, DYE_GRAY),
            "Locked perk {perk:?} in slot {slot} must render as Gray Dye (351:8), got ({}, {})",
            item.item_id,
            item.damage
        );
        assert!(
            item.display_name().is_some_and(|n| n.contains("未解锁")),
            "Locked perk {perk:?} display name must indicate 未解锁: {:?}",
            item.display_name()
        );
    }

    // Click locked slot 16 (`Bulldozer`) -> must send locked-progress chat and keep Bulldozer disabled!
    c18.clear_chat();
    c18.inner
        .send_click_window(SKYWARS_PERK_WINDOW_ID, PERK_SLOT_BULLDOZER, 0, 5, 0, None)
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }
    assert!(
        c18.chat_messages.iter().any(|m| {
            m.contains("尚未解锁")
                && m.contains("0/50")
                && (m.contains("推土机") || m.contains("Bulldozer"))
        }),
        "Clicking locked Bulldozer (slot 16) must send locked progress chat (0/50): {:?}",
        c18.chat_messages
    );
    assert!(
        !sw_rt
            .storage
            .enabled_perks(c18.uuid)
            .contains(&SkywarsPerk::Bulldozer),
        "Clicking locked Bulldozer in GUI 92 must NOT enable it"
    );
    assert!(
        sw_rt
            .storage
            .effective_enabled_perks(c18.uuid, &default_unlock_cfg)
            .is_empty(),
        "Effective enabled perks must stay empty after clicking locked perk"
    );
    // Close GUI 92 cleanly
    c18.inner
        .send_click_window(
            SKYWARS_PERK_WINDOW_ID,
            SLOT_PERK_CLOSE as i16,
            0,
            6,
            0,
            None,
        )
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut c18, &mut c121, &mut c26]).await?;
    }

    // Verify JSON persisted on disk cleanly: kits persisted, Bulldozer NOT persisted as enabled!
    sw_rt.storage.flush_sync()?;
    let persisted_raw = std::fs::read_to_string(&env.skywars_data)?;
    assert!(
        persisted_raw.contains("knight") && persisted_raw.contains("scout"),
        "skywars.json must persist selected kits on disk: {persisted_raw}"
    );
    assert!(
        !persisted_raw.contains("bulldozer"),
        "Locked Bulldozer must NOT be persisted as enabled in skywars.json: {persisted_raw}"
    );

    // 5D. Walk `c121` to `goto_main` NPC at `(0.5, 65.0, 20.5)` and click -> returns to `bw_lobby`!
    walk_client_to(&mut c121, &mut [&mut c18, &mut c26], 0.5, 18.0, 0.8, 60).await?;
    let (goto_main_eid, _) = c121
        .find_npc_near(0.5, 65.0, 20.5, 0.8)
        .expect("goto_main NPC in skywars_lobby");
    c121.inner
        .send_use_entity(goto_main_eid, UseEntityAction::Interact)
        .await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c121, &mut c26],
        1,
        |w| w == Some("bw_lobby"),
        40,
    )
    .await?;

    for c in [&c18, &c121, &c26] {
        c.assert_no_forbidden_strings("test1-lobby-navigation");
    }
    ac.assert_zero_fp("skywars_four_tier_lobby_navigation_npcs_switcher_gui_and_commands");

    c18.disconnect().await?;
    c121.disconnect().await?;
    c26.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 2: Solo Normal Full Match — Cages, Chests, Break Spill, Ore Auto-Smelt,
//         Snowball/Egg Void Kill, Perks, Soft Spectator, Victory & Rollback
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_solo_normal_full_match_cages_chests_snowball_void_kill_perks_spectator_and_rollback(
) -> anyhow::Result<()> {
    let mut env = prepare_skywars_env(ServerLanguage::Zh, 10, 1, 1, 1)?;
    assert_eq!(
        env.skywars_cfg.perk_unlock_games,
        PerkUnlockGamesConfig::default(),
        "config/skywars.toml must load default 3/5/10/20/30/50 thresholds"
    );
    // Configure 1-match unlock thresholds so Match 0 proves locked perks do NOT trigger AND
    // finishing 1 real match unlocks perks in chat (still OFF by default until manually enabled!).
    let test_unlock_cfg = PerkUnlockGamesConfig {
        nourishment: 1,
        arrow_recovery: 1,
        juggernaut: 1,
        blazing_arrows: 1,
        ender_mastery: 1,
        bulldozer: 1,
    };
    env.skywars_cfg.perk_unlock_games = test_unlock_cfg.clone();

    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let sw_plugin =
        SkywarsPlugin::with_config(env.skywars_cfg.clone(), env.skywars_data.clone());
    let sw_rt = sw_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut pa = SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwNormA")
        .await?;
    let mut pb =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_21_4, "SwNormB").await?;
    let mut pc =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwNormC").await?;
    server.add_op_and_persist(pa.uuid, Some("SwNormA".to_string()));

    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    // 0A. Waiting-cage leave anti-farm: leaving during Waiting/Countdown MUST NOT increment games_played!
    pa.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pa.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    assert_eq!(
        sw_rt.storage.games_played(pa.uuid),
        0,
        "Leaving during Waiting cages must NOT increment games_played"
    );

    // 0B. Match 0 (0 games played -> all 6 perks LOCKED & OFF):
    //     Verify locked/disabled perks do NOT trigger on kill, AND finishing 1 real match sends the
    //     unlock chat broadcast (`恭喜解锁新天赋` / `Bulldozer`) while keeping all perks OFF by default!
    pa.inner.send_command("sw join normal").await?;
    let match0_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        1,
        |w| w == Some(match0_world.as_str()),
        40,
    )
    .await?;
    pa.inner.send_command("sw forcestart").await?;
    for _ in 0..30 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if handle.get_player(pa.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && pa.on_ground
            && pb.on_ground
        {
            break;
        }
    }
    assert!(
        sw_rt
            .storage
            .effective_enabled_perks(pa.uuid, &test_unlock_cfg)
            .is_empty(),
        "Attacker must have 0 effective enabled perks during Match 0 before unlocking"
    );

    // Position `pa` & `pb` on Island 0's West rim; lower `pa`'s hunger so Nourishment non-trigger is observable.
    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.anticheat_exempt_ticks(pb.uuid, 20);
    handle.teleport_player(pa.uuid, Location::new(32.8, 66.0, 0.5, 90.0, 0.0, true))?;
    handle.teleport_player(pb.uuid, Location::new(31.25, 66.0, 0.5, -90.0, 0.0, true))?;
    handle.set_health(pa.uuid, 18.0, 10);
    handle.set_food_saturation(pa.uuid, 0.0);
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    let (m0_yaw, m0_pitch) = yaw_pitch_to((pa.x, pa.y, pa.z), (pb.x, pb.y, pb.z));
    pa.yaw = m0_yaw;
    pa.pitch = m0_pitch;
    pa.select_hotbar(0).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    pa.clear_history();
    pa.clear_chat();
    pa.effects.clear();
    let pb_eid_m0 = handle.get_player(pb.uuid).expect("pb online").entity_id;
    pa.inner.send_animation().await?;
    pa.inner
        .send_use_entity(pb_eid_m0, UseEntityAction::Attack)
        .await?;

    let mut m0_pb_elim = false;
    for _ in 0..65 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if sw_rt.is_skywars_spectator(pb.uuid) {
            m0_pb_elim = true;
            // Let kill/victory/unlock packets flush while still inside 1s Ending phase
            for _ in 0..3 {
                step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
            }
            break;
        }
    }
    assert!(
        m0_pb_elim,
        "Match 0 knockback void kill must eliminate SwNormB (pb.y={:.2})",
        pb.y
    );

    // Assert locked/disabled perks did NOT trigger on kill!
    assert!(
        !pa.effects.contains_key(&EFFECT_STRENGTH),
        "Locked/disabled Bulldozer must NOT grant Strength I before manual enable: {:?}",
        pa.effects
    );
    assert!(
        !pa.effects.contains_key(&EFFECT_REGENERATION),
        "Locked/disabled Juggernaut must NOT grant Regeneration I before manual enable: {:?}",
        pa.effects
    );
    assert_eq!(
        pa.food, 10,
        "Locked/disabled Nourishment must NOT restore hunger before manual enable (food={})",
        pa.food
    );

    // Assert real perk unlock chat broadcast arrived upon completing Match 0!
    for expected_perk in ["饱食", "主宰", "推土机", "Bulldozer"] {
        assert!(
            pa.chat_messages
                .iter()
                .any(|m| m.contains("恭喜解锁新天赋") && m.contains(expected_perk)),
            "Finishing Match 0 must broadcast unlock chat naming '{expected_perk}': {:?}",
            pa.chat_messages
        );
    }

    // Wait for Match 0 to finish returning `pa` and `pb` to `skywars_lobby`
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        1,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    // Verify all 6 perks unlocked at `games_played == 1` yet remain OFF by default!
    assert_eq!(sw_rt.storage.games_played(pa.uuid), 1);
    assert_eq!(
        sw_rt
            .storage
            .unlocked_perks(pa.uuid, &test_unlock_cfg)
            .len(),
        6,
        "All 6 perks must be unlocked after completing Match 0 (threshold=1)"
    );
    assert!(
        sw_rt.storage.enabled_perks(pa.uuid).is_empty(),
        "Newly unlocked perks must remain OFF by default until manually enabled"
    );
    assert!(
        sw_rt
            .storage
            .effective_enabled_perks(pa.uuid, &test_unlock_cfg)
            .is_empty(),
        "Newly unlocked perks must NOT be effectively enabled until manually toggled ON"
    );
    ac.assert_zero_fp("match 0 locked perk non-trigger and perk unlock progression");

    // 1. Join Solo Normal: `pa` via Mode Selector GUI (`90` slot `11`), `pb` & `pc` via `/sw join normal`
    pa.clear_history();
    pa.inner.send_command("sw").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(pa
        .open_windows
        .iter()
        .any(|(wid, _)| *wid == SKYWARS_SELECTOR_WINDOW_ID));
    pa.inner
        .send_click_window(
            SKYWARS_SELECTOR_WINDOW_ID,
            SLOT_MODE_NORMAL as i16,
            0,
            1,
            0,
            None,
        )
        .await?;
    let arena_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;

    pb.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        1,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;

    pc.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        2,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;

    // 2. Verify distinct glass cages (`y = 76.0`, glass floor at `y = 75` + walls + roof) & waiting hotbar!
    let mut spawn_xz = HashSet::new();
    for c in [&pa, &pb, &pc] {
        assert!(
            (c.y - 76.0).abs() < 0.2,
            "waiting player must be inside glass cage at y=76.0, got y={:.2}",
            c.y
        );
        let bx = c.x.floor() as i32;
        let bz = c.z.floor() as i32;
        assert!(
            spawn_xz.insert((bx, bz)),
            "players must spawn on distinct islands, duplicate ({bx}, {bz})"
        );
        assert_eq!(
            handle
                .get_block_in(&arena_world, BlockPos::new(bx, 75, bz))
                .block_id(),
            BLOCK_GLASS,
            "glass cage floor at ({bx}, 75, {bz}) must be GLASS (20)"
        );
        assert_eq!(
            handle
                .get_block_in(&arena_world, BlockPos::new(bx + 1, 76, bz))
                .block_id(),
            BLOCK_GLASS,
            "glass cage wall must be GLASS (20)"
        );
        assert_eq!(
            handle
                .get_block_in(&arena_world, BlockPos::new(bx, 78, bz))
                .block_id(),
            BLOCK_GLASS,
            "glass cage roof must be GLASS (20)"
        );
        assert_eq!(
            c.slot_item_id(WAITING_SLOT_KIT_BOW),
            Some(ITEM_BOW),
            "waiting slot 36 must be Kit Bow"
        );
        assert_eq!(
            c.slot_item_id(WAITING_SLOT_PERK_BLAZE),
            Some(ITEM_BLAZE_POWDER),
            "waiting slot 37 must be Perk Blaze Powder"
        );
        assert_eq!(
            c.slot_item_id(WAITING_SLOT_LEAVE_BED),
            Some(ITEM_BED),
            "waiting slot 44 must be Leave Red Bed"
        );
    }

    // 3. Select kits (`Farmer`, `Knight`, `Scout`) and manually enable unlocked perks
    //    (`Nourishment`, `Juggernaut`, `Bulldozer`) in GUI 92 via waiting Perk Blaze Powder!
    //    `pa` uses waiting Kit Bow (`slot 36`) -> GUI 91 -> clicks Farmer (`slot 25`)
    pa.clear_history();
    pa.select_hotbar(0).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pa.use_held_item(Some(ItemStack::new(ITEM_BOW, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(pa
        .open_windows
        .iter()
        .any(|(wid, _)| *wid == SKYWARS_KIT_WINDOW_ID));
    pa.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, KIT_SLOT_FARMER, 0, 2, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pa.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, SLOT_KIT_CLOSE as i16, 0, 3, 0, None)
        .await?;

    // Open Perk Manager GUI (`92`) via waiting Perk Blaze Powder (`slot 37`):
    // verify unlocked-OFF items (NOT Gray Dye, `[已关闭]`), then manually click slots 10, 12, 16!
    pa.clear_history();
    pa.clear_chat();
    pa.window_items.remove(&SKYWARS_PERK_WINDOW_ID);
    pa.select_hotbar(1).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pa.use_held_item(Some(ItemStack::new(ITEM_BLAZE_POWDER, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pa.open_windows
            .iter()
            .any(|(wid, title)| *wid == SKYWARS_PERK_WINDOW_ID && title.contains("(6/6)")),
        "Waiting Perk Blaze Powder must open Perk Manager GUI (92) showing (6/6) unlocked: {:?}",
        pa.open_windows
    );
    let m1_perk_slots = pa
        .window_items
        .get(&SKYWARS_PERK_WINDOW_ID)
        .expect("Waiting Perk Manager WindowItems(92) received")
        .clone();
    for slot in [
        PERK_SLOT_NOURISHMENT as usize,
        PERK_SLOT_JUGGERNAUT as usize,
        PERK_SLOT_BULLDOZER as usize,
    ] {
        let it = m1_perk_slots
            .get(slot)
            .and_then(|s| s.as_ref())
            .unwrap_or_else(|| panic!("Unlocked perk slot {slot} must be populated"));
        assert_ne!(
            (it.item_id, it.damage),
            (ITEM_DYE, DYE_GRAY),
            "Unlocked perk in slot {slot} must render its real icon instead of Gray Dye"
        );
        assert!(
            it.display_name().is_some_and(|n| n.contains("[已关闭]")),
            "Unlocked-but-OFF perk in slot {slot} must show [已关闭] before manual enable: {:?}",
            it.display_name()
        );
    }

    // Manually enable Nourishment (slot 10), Juggernaut (slot 12), and Bulldozer (slot 16)!
    pa.inner
        .send_click_window(SKYWARS_PERK_WINDOW_ID, PERK_SLOT_NOURISHMENT, 0, 4, 0, None)
        .await?;
    pa.inner
        .send_click_window(SKYWARS_PERK_WINDOW_ID, PERK_SLOT_JUGGERNAUT, 0, 5, 0, None)
        .await?;
    pa.inner
        .send_click_window(SKYWARS_PERK_WINDOW_ID, PERK_SLOT_BULLDOZER, 0, 6, 0, None)
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pa.inner
        .send_click_window(
            SKYWARS_PERK_WINDOW_ID,
            SLOT_PERK_CLOSE as i16,
            0,
            7,
            0,
            None,
        )
        .await?;

    pb.inner.send_command("sw kit knight").await?;
    pc.inner.send_command("sw kit scout").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(sw_rt.storage.selected_kit(pa.uuid), SkywarsKit::Farmer);
    assert_eq!(sw_rt.storage.selected_kit(pb.uuid), SkywarsKit::Knight);
    assert_eq!(sw_rt.storage.selected_kit(pc.uuid), SkywarsKit::Scout);
    let pa_eff = sw_rt
        .storage
        .effective_enabled_perks(pa.uuid, &test_unlock_cfg);
    assert_eq!(
        pa_eff.len(),
        3,
        "Only the 3 manually enabled perks must be active: {pa_eff:?}"
    );
    assert!(pa_eff.contains(&SkywarsPerk::Nourishment));
    assert!(pa_eff.contains(&SkywarsPerk::Juggernaut));
    assert!(pa_eff.contains(&SkywarsPerk::Bulldozer));
    for expected_label in ["饱食", "主宰", "推土机"] {
        assert!(
            pa.chat_messages
                .iter()
                .any(|m| m.contains("已启用天赋") && m.contains(expected_label)),
            "Manually enabling '{expected_label}' in GUI 92 must confirm in chat: {:?}",
            pa.chat_messages
        );
    }
    // Verify manually enabled perks persisted cleanly in skywars.json!
    sw_rt.storage.flush_sync()?;
    let m1_persisted = std::fs::read_to_string(&env.skywars_data)?;
    assert!(
        m1_persisted.contains("\"nourishment\"")
            && m1_persisted.contains("\"juggernaut\"")
            && m1_persisted.contains("\"bulldozer\""),
        "skywars.json must persist manually enabled perks: {m1_persisted}"
    );

    // 4. `/sw forcestart` -> cages shatter cleanly -> players drop onto island pads (`y=76 -> 66`)
    //    with 0 fall damage and 0 AC Fly/NoFall/Phase violations!
    pa.clear_history();
    pb.clear_history();
    pc.clear_history();
    pa.inner.send_command("sw forcestart").await?;

    for _ in 0..30 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && (pc.y - 66.0).abs() < 0.05
            && pa.on_ground
            && pb.on_ground
            && pc.on_ground
        {
            break;
        }
    }

    // Verify glass cages shattered to AIR and all 3 landed safely with full 20.0 HP + kit items!
    assert_eq!(
        handle
            .get_block_in(&arena_world, BlockPos::new(36, 75, 0))
            .block_id(),
        0,
        "Island 0 glass cage floor must shatter to AIR on GO!"
    );
    for c in [&pa, &pb, &pc] {
        assert!(
            (c.y - 66.0).abs() < 0.05 && c.on_ground,
            "player {:?} must land cleanly on y=65 island deck (feet y=66.0), got y={:.2} og={}",
            c.version,
            c.y,
            c.on_ground
        );
        assert!(
            (c.health - 20.0).abs() < 1e-3,
            "cage drop must deal 0 fall damage, got hp={}",
            c.health
        );
        assert_eq!(
            handle.get_player(c.uuid).map(|p| p.gamemode),
            Some(GameMode::Survival)
        );
    }
    // Verify kits equipped on all 3 players
    assert_eq!(pa.slot_item_id(HOTBAR_START), Some(ITEM_EGG));
    assert_eq!(pa.slot_item_id(HOTBAR_START + 1), Some(ITEM_GOLDEN_APPLE));
    assert_eq!(pa.slot_item_id(SLOT_LEGGINGS), Some(ITEM_IRON_LEGGINGS));
    assert_eq!(pb.slot_item_id(HOTBAR_START), Some(ITEM_GOLD_SWORD));
    assert_eq!(pb.slot_item_id(SLOT_HELMET), Some(ITEM_GOLD_HELMET));
    assert_eq!(pc.slot_item_id(HOTBAR_START), Some(ITEM_STONE_SWORD));
    assert_eq!(pc.slot_item_id(HOTBAR_START + 1), Some(ITEM_POTION));
    ac.assert_zero_fp("cage shatter and y=76->66 island drop");

    // 5. Island Chest Open/Loot (`window_id = 50`), Chest Break Item Spill, and Ore Auto-Smelt!
    //    `pa` is on Island 0: spawn `(36.5, 66.0, 0.5)`, chests at `(35, 66, 3)` and `(35, 66, -3)`
    let chest_loot_pos = BlockPos::new(35, 66, 3);
    let chest_break_pos = BlockPos::new(35, 66, -3);
    assert_eq!(
        handle.get_block_in(&arena_world, chest_loot_pos).block_id(),
        BLOCK_CHEST
    );
    assert_eq!(
        handle.get_block_in(&arena_world, chest_break_pos).block_id(),
        BLOCK_CHEST
    );

    // 5A. Right-click Chest 0 `(35, 66, 3)` -> receive `OpenWindow(50)` + `WindowItems(50)` -> verify tiered loot!
    pa.clear_history();
    pa.window_items.remove(&WINDOW_ID_CHEST);
    pa.select_hotbar(4).await?; // empty hand
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pa.inner
        .send_block_placement(chest_loot_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..5 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pa.window_items.contains_key(&WINDOW_ID_CHEST) {
            break;
        }
    }
    assert!(
        pa.open_windows
            .iter()
            .any(|(wid, _)| *wid == WINDOW_ID_CHEST),
        "Right-clicking island chest must send OpenWindow(50): {:?}",
        pa.open_windows
    );
    let chest_slots = pa
        .window_items
        .get(&WINDOW_ID_CHEST)
        .expect("chest WindowItems(50) must arrive")
        .clone();
    let loot_items: Vec<(usize, ItemStack)> = chest_slots
        .iter()
        .take(27)
        .enumerate()
        .filter_map(|(i, s)| s.clone().map(|it| (i, it)))
        .collect();
    assert!(
        !loot_items.is_empty(),
        "Island chest 0 must contain populated Normal SkyWars loot items!"
    );
    // Shift-click first item out of chest into player inventory and close chest window
    let (first_slot, first_item) = loot_items[0].clone();
    pa.inner
        .send_click_window(
            WINDOW_ID_CHEST,
            first_slot as i16,
            0,
            10,
            1, // shift-click quick move
            Some(first_item),
        )
        .await?;
    pa.inner.send_close_window(WINDOW_ID_CHEST).await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    // 5B. Inspect Island Chest 1 `(35, 66, -3)` over real TCP, close it, then break it
    //     -> verify block becomes AIR & chest items spill as dropped items!
    pa.window_items.remove(&WINDOW_ID_CHEST);
    pa.inner
        .send_block_placement(chest_break_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..6 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pa.window_items.contains_key(&WINDOW_ID_CHEST) {
            break;
        }
    }
    let break_chest_items = pa
        .window_items
        .get(&WINDOW_ID_CHEST)
        .expect("chest 1 WindowItems(50) must arrive before breaking")
        .clone();
    pa.inner.send_close_window(WINDOW_ID_CHEST).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    let expected_spill_ids: Vec<i16> = break_chest_items
        .iter()
        .take(27)
        .flatten()
        .map(|it| it.item_id)
        .collect();
    assert!(
        !expected_spill_ids.is_empty(),
        "Island chest 1 must have items to spill before breaking"
    );
    pa.clear_history();
    dig_block_survival(
        &mut pa,
        &mut [&mut pb, &mut pc],
        chest_break_pos,
        BLOCK_CHEST,
        Some(0),
        0,
    )
    .await?;
    assert_eq!(
        handle
            .get_block_in(&arena_world, chest_break_pos)
            .block_id(),
        0,
        "Broken island chest must become AIR"
    );
    let saw_spilled_obj = pa
        .spawned_objects
        .iter()
        .any(|(_, kind, _, _, _)| *kind == OBJECT_TYPE_DROPPED_ITEM);
    let chest_loc = Location::new(35.5, 66.5, -2.5, 0.0, 0.0, false);
    let spilled_on_ground: u32 = expected_spill_ids
        .iter()
        .map(|&id| handle.count_dropped_items_near(&arena_world, chest_loc, 3.0, id))
        .sum();
    assert!(
        saw_spilled_obj || spilled_on_ground > 0,
        "Breaking chest must spill items as dropped entities (saw_obj={saw_spilled_obj}, on_ground={spilled_on_ground})"
    );
    ac.assert_zero_fp("island chest open/loot and chest break item spill");

    // 5C. Mine Island 0 Ore (`56` Diamond Ore at `(34, 63, 0)` & `15` Iron Ore at `(34, 62, 1)`)
    //     -> verify auto-smelt drops `264` Diamond & `265` Iron Ingot!
    let diamond_ore_pos = BlockPos::new(34, 63, 0);
    let iron_ore_pos = BlockPos::new(34, 62, 1);
    assert_eq!(
        handle.get_block_in(&arena_world, diamond_ore_pos).block_id(),
        BLOCK_DIAMOND_ORE,
        "Island 0 cave must have Diamond Ore (56) at (34, 63, 0)"
    );
    assert_eq!(
        handle.get_block_in(&arena_world, iron_ore_pos).block_id(),
        BLOCK_IRON_ORE,
        "Island 0 cave must have Iron Ore (15) at (34, 62, 1)"
    );

    // Move `pa` into Island 0's underground mine cave `(35.5, 62.0, 0.5)` with an Iron Pickaxe (`257`)
    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.teleport_player(pa.uuid, Location::new(35.5, 62.0, 0.5, 90.0, 0.0, true))?;
    handle.set_player_slot(pa.uuid, HOTBAR_START + 5, Some(ItemStack::new(ITEM_IRON_PICKAXE, 1, 0)));
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pa.select_hotbar(5).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    dig_block_survival(
        &mut pa,
        &mut [&mut pb, &mut pc],
        diamond_ore_pos,
        BLOCK_DIAMOND_ORE,
        Some(ITEM_IRON_PICKAXE),
        0,
    )
    .await?;
    dig_block_survival(
        &mut pa,
        &mut [&mut pb, &mut pc],
        iron_ore_pos,
        BLOCK_IRON_ORE,
        Some(ITEM_IRON_PICKAXE),
        0,
    )
    .await?;

    assert_eq!(
        handle.get_block_in(&arena_world, diamond_ore_pos).block_id(),
        0,
        "Mined Diamond Ore must become AIR"
    );
    assert_eq!(
        handle.get_block_in(&arena_world, iron_ore_pos).block_id(),
        0,
        "Mined Iron Ore must become AIR"
    );
    // Player is standing ~1.5 blocks from both ores so auto-smelt drops either sit right there or were picked up!
    let cave_loc = Location::new(34.5, 62.5, 0.5, 0.0, 0.0, false);
    let has_diamond = handle.count_dropped_items_near(&arena_world, cave_loc, 4.0, ITEM_DIAMOND) > 0
        || pa.slots.values().flatten().any(|i| i.item_id == ITEM_DIAMOND);
    let has_iron_ingot =
        handle.count_dropped_items_near(&arena_world, cave_loc, 4.0, ITEM_IRON_INGOT) > 0
            || pa.slots.values().flatten().any(|i| i.item_id == ITEM_IRON_INGOT);
    assert!(
        has_diamond,
        "Mining Diamond Ore (56) must auto-smelt drop Diamond (264)"
    );
    assert!(
        has_iron_ingot,
        "Mining Iron Ore (15) must auto-smelt drop Iron Ingot (265)"
    );
    ac.assert_zero_fp("ore auto-smelt mining");

    // 6. Native Snowball/Egg (`SpawnObject` 61/62) knockback + Void Kill + Kill Attribution +
    //    `Bulldozer` (Strength I) + `Juggernaut` (Regen I) + `Nourishment` (full hunger/sat)!
    //    Place `pa` at `(35.5, 66.0, 0.5)` and `pb` at Island 0's West rim `(31.25, 66.0, 0.5)`
    //    (where `x <= 30.7` is pure open void!).
    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.anticheat_exempt_ticks(pb.uuid, 20);
    handle.teleport_player(pa.uuid, Location::new(35.5, 66.0, 0.5, 90.0, 0.0, true))?;
    handle.teleport_player(pb.uuid, Location::new(31.25, 66.0, 0.5, -90.0, 0.0, true))?;
    // Lower `pa`'s hunger/saturation so `Nourishment` restoration to 20 / 20.0 is directly observable
    handle.set_health(pa.uuid, 18.0, 10);
    handle.set_food_saturation(pa.uuid, 0.0);
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    let (aim_yaw, aim_pitch) = yaw_pitch_to((pa.x, pa.y, pa.z), (pb.x, pb.y, pb.z));
    pa.yaw = aim_yaw;
    pa.pitch = aim_pitch;
    pa.select_hotbar(0).await?; // Farmer kit Eggs (344)
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    pa.clear_history();
    pa.clear_chat();
    pb.clear_history();
    pb.clear_chat();
    pc.clear_chat();
    pa.effects.clear();

    // Throw Egg at `pb` -> verify native `SpawnObject(62)` (or 61) + real knockback + void fall!
    let proj_item = pa
        .slots
        .get(&(HOTBAR_START as i16))
        .and_then(|s| s.clone())
        .unwrap_or_else(|| ItemStack::new(ITEM_EGG, 16, 0));
    pa.use_held_item(Some(proj_item)).await?;

    let mut saw_throwable_spawn = false;
    let mut saw_kb = false;
    let mut pb_eliminated = false;

    for _ in 0..70 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pa
            .spawned_objects
            .iter()
            .any(|(_, k, _, _, _)| *k == OBJECT_TYPE_SNOWBALL || *k == OBJECT_TYPE_EGG)
        {
            saw_throwable_spawn = true;
        }
        if pb.vx.abs() > 0.05 || pb.vy > 0.05 {
            saw_kb = true;
        }
        if sw_rt.is_skywars_spectator(pb.uuid) {
            pb_eliminated = true;
            // Let spectator packets & killer perk packets flush cleanly
            for _ in 0..3 {
                step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
            }
            break;
        }
    }

    assert!(
        saw_throwable_spawn,
        "Throwing Egg/Snowball must broadcast native SpawnObject(61/62): {:?}",
        pa.spawned_objects
    );
    assert!(
        saw_kb,
        "Egg/Snowball hit must deliver knockback EntityVelocity to victim"
    );
    assert!(
        pb_eliminated,
        "Victim knocked off island must fall below void_y and enter soft spectator mode (pb.y={:.2})",
        pb.y
    );

    // Verify Void-Kill Attribution to `SwNormA`!
    assert!(
        pa.chat_messages
            .iter()
            .any(|m| m.contains("SwNormB") && m.contains("SwNormA")),
        "Void kill feed must attribute SwNormB's death to SwNormA: {:?}",
        pa.chat_messages
    );
    // Verify `Bulldozer` (Strength I = effect 5), `Juggernaut` (Regen I = effect 10), `Nourishment` (food=20, sat=20.0)!
    assert!(
        pa.effects.contains_key(&EFFECT_STRENGTH),
        "Bulldozer perk must grant Strength I (effect 5) on kill: {:?}",
        pa.effects
    );
    assert!(
        pa.effects.contains_key(&EFFECT_REGENERATION),
        "Juggernaut perk must grant Regeneration I (effect 10) on kill: {:?}",
        pa.effects
    );
    assert_eq!(
        pa.food, 20,
        "Nourishment perk must restore full hunger (20) on kill"
    );
    assert!(
        pa.saturation >= 19.5,
        "Nourishment perk must restore full saturation (20.0) on kill, got {}",
        pa.saturation
    );
    ac.assert_zero_fp("snowball/egg knockback void kill and killer perks");

    // 7. Verify eliminated `pb` entered SOFT SPECTATOR mode!
    //    - Adventure + allow_flying + flying + invisible + hidden from alive players
    //    - Hotbar: `36` Compass (opens `93`), `43` Play Again Paper, `44` Leave Red Bed
    //    - Spectator chat isolated (does NOT leak to alive `pa` or `pc`)
    //    - Leave Red Bed returns `pb` cleanly to `skywars_lobby` (`allow_flying = false`, visible!)
    let pb_snap = handle.get_player(pb.uuid).expect("pb online");
    assert_eq!(pb_snap.gamemode, GameMode::Adventure);
    assert!(pb_snap.invisible, "eliminated spectator must be invisible");
    assert!(
        pb.allow_flying && pb.flying,
        "eliminated spectator must have flight enabled (allow={}, flying={})",
        pb.allow_flying,
        pb.flying
    );
    assert!(
        !pa.spawned_players.contains_key(&pb_snap.entity_id),
        "eliminated spectator must be hidden from alive fighter SwNormA"
    );
    assert_eq!(
        pb.slot_item_id(SPECTATOR_TOOL_COMPASS_SLOT),
        Some(ITEM_COMPASS)
    );
    assert_eq!(
        pb.slot_item_id(SPECTATOR_TOOL_PLAY_AGAIN_SLOT),
        Some(ITEM_PAPER)
    );
    assert_eq!(
        pb.slot_item_id(SPECTATOR_TOOL_LEAVE_BED_SLOT),
        Some(ITEM_BED)
    );

    // Spectator Compass (`slot 36`) -> opens `window_id = 93` Teleporter GUI -> click slot 0 -> teleports to alive player!
    pb.clear_history();
    pb.select_hotbar(0).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pb.use_held_item(Some(ItemStack::new(ITEM_COMPASS, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pb.open_windows
            .iter()
            .any(|(wid, _)| *wid == SKYWARS_SPECTATOR_TP_WINDOW_ID),
        "Spectator Compass must open Teleporter GUI (93): {:?}",
        pb.open_windows
    );
    pb.inner
        .send_click_window(SKYWARS_SPECTATOR_TP_WINDOW_ID, 0, 0, 1, 0, None)
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    // Isolated spectator chat MUST NOT leak to alive players `pa` or `pc`!
    pa.clear_chat();
    pb.clear_chat();
    pc.clear_chat();
    pb.inner.send_chat("spectator secret ghost chatter").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pb.chat_messages
            .iter()
            .any(|m| m.contains("spectator secret ghost chatter") && m.contains("观战")),
        "Spectator must see own isolated [观战] chat: {:?}",
        pb.chat_messages
    );
    assert!(
        !pa.chat_messages
            .iter()
            .any(|m| m.contains("spectator secret ghost chatter")),
        "Spectator chat leaked to alive player SwNormA: {:?}",
        pa.chat_messages
    );
    assert!(
        !pc.chat_messages
            .iter()
            .any(|m| m.contains("spectator secret ghost chatter")),
        "Spectator chat leaked to alive player SwNormC: {:?}",
        pc.chat_messages
    );

    // Click Leave Red Bed (`slot 44` = hotbar 8) -> cleanly returns `pb` to `skywars_lobby` (`allow_flying = false`, visible!)
    pb.select_hotbar(8).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pb.use_held_item(Some(ItemStack::new(ITEM_BED, 1, 0)))
        .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    let pb_lobby_snap = handle.get_player(pb.uuid).expect("pb online in lobby");
    assert!(
        !pb.allow_flying && !pb.flying,
        "Leaving spectator mode must disable flight (allow={}, flying={})",
        pb.allow_flying,
        pb.flying
    );
    assert!(
        !pb_lobby_snap.invisible,
        "Leaving spectator mode must restore visibility"
    );

    // 8. `pc` leaves -> `pa` wins! Verify Victory broadcast, stats persisted (`wins >= 1`, `kills >= 1`),
    //    arena cleanly rolls back broken chest & mined ores, and all return to `skywars_lobby`!
    pa.clear_chat();
    pc.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        2,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    // Wait for 1s ending phase -> `pa` returns to `skywars_lobby` and arena rolls back!
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    assert!(
        pa.titles
            .iter()
            .any(|t| t.contains("大获全胜") || t.contains("VICTORY")),
        "Winner must receive Victory title: {:?}",
        pa.titles
    );
    assert!(
        pa.chat_messages
            .iter()
            .any(|m| m.contains("SwNormA") && (m.contains("胜者") || m.contains("Winner"))),
        "Winner must receive post-match summary naming SwNormA: {:?}",
        pa.chat_messages
    );

    // Stats persisted in runtime storage AND skywars.json!
    let (pa_wins, pa_kills) = sw_rt.storage.wins_and_kills(pa.uuid);
    assert!(
        pa_wins >= 2 && pa_kills >= 2,
        "Winner stats across Match 0 + Match 1 must persist wins >= 2 && kills >= 2, got ({pa_wins}, {pa_kills})"
    );
    assert_eq!(
        sw_rt.storage.games_played(pa.uuid),
        2,
        "Winner games_played must equal 2 after Match 0 + Match 1"
    );
    let pb_stats = sw_rt.storage.get_or_default(pb.uuid, "SwNormB");
    assert!(pb_stats.deaths >= 2 && pb_stats.losses >= 2 && pb_stats.games_played == 2);

    // Arena block rollback verification!
    assert_eq!(
        handle
            .get_block_in(&arena_world, chest_break_pos)
            .block_id(),
        BLOCK_CHEST,
        "Arena rollback must restore broken chest at {chest_break_pos:?}"
    );
    assert_eq!(
        handle.get_block_in(&arena_world, diamond_ore_pos).block_id(),
        BLOCK_DIAMOND_ORE,
        "Arena rollback must restore mined Diamond Ore at {diamond_ore_pos:?}"
    );
    assert_eq!(
        handle.get_block_in(&arena_world, iron_ore_pos).block_id(),
        BLOCK_IRON_ORE,
        "Arena rollback must restore mined Iron Ore at {iron_ore_pos:?}"
    );
    assert!(
        !sw_rt.is_pool_world_in_use(&arena_world),
        "Finalized arena '{arena_world}' must be released back to ArenaPool"
    );

    ac.assert_zero_fp(
        "skywars_solo_normal_full_match_cages_chests_snowball_void_kill_perks_spectator_and_rollback",
    );

    pa.disconnect().await?;
    pb.disconnect().await?;
    pc.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 3: Solo Insane — Live Refill 1 & 2, Ender Pearl + EnderMastery, Play Again
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_solo_insane_refill_ender_pearl_mastery_and_play_again() -> anyhow::Result<()> {
    let mut env = prepare_skywars_env(ServerLanguage::Zh, 1, 1, 2, 1)?;
    // Configure short live Refill 1 & Refill 2 timings via in-memory SkywarsConfig!
    // 4s / 7s leaves deterministic margin to inspect & break chests before Refill 1 fires.
    // Unlock `EnderMastery` at 0 games (keeping other 5 perks at default 3/5/10/20/50) so we can
    // verify BOTH unlocked-but-OFF pearl damage (`5.0`) AND manually enabled 0-damage pearl landing!
    env.skywars_cfg.refill_1_seconds = 4;
    env.skywars_cfg.refill_2_seconds = 7;
    env.skywars_cfg.doom_seconds = 60;
    env.skywars_cfg.max_match_seconds = 120;
    env.skywars_cfg.perk_unlock_games.ender_mastery = 0;
    let insane_unlock_cfg = env.skywars_cfg.perk_unlock_games.clone();

    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let sw_plugin =
        SkywarsPlugin::with_config(env.skywars_cfg.clone(), env.skywars_data.clone());
    let sw_rt = sw_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut pa = SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwInsA")
        .await?;
    let mut pb =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwInsB").await?;
    let mut pc =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_21_4, "SwInsC").await?;

    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    // 0. Verify `EnderMastery` is unlocked at 0 games yet stays OFF by default in GUI `92`
    //    (slot 15 = Ender Pearl `[已关闭]`, while locked slot 16 `Bulldozer` = Gray Dye `351:8`)!
    assert!(
        sw_rt
            .storage
            .is_perk_unlocked(pa.uuid, SkywarsPerk::EnderMastery, &insane_unlock_cfg),
        "EnderMastery must be unlocked with perk_unlock_games.ender_mastery = 0"
    );
    assert!(
        !sw_rt
            .storage
            .effective_enabled_perks(pa.uuid, &insane_unlock_cfg)
            .contains(&SkywarsPerk::EnderMastery),
        "Unlocked EnderMastery must stay OFF by default until manually enabled"
    );
    pa.clear_history();
    pa.window_items.remove(&SKYWARS_PERK_WINDOW_ID);
    pa.inner.send_command("sw perks").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pa.open_windows
            .iter()
            .any(|(wid, title)| *wid == SKYWARS_PERK_WINDOW_ID && title.contains("(1/6)")),
        "Perk Manager GUI (92) must show (1/6) unlocked: {:?}",
        pa.open_windows
    );
    let ins_perk_slots = pa
        .window_items
        .get(&SKYWARS_PERK_WINDOW_ID)
        .expect("Insane Perk Manager WindowItems(92)")
        .clone();
    let em_item = ins_perk_slots
        .get(PERK_SLOT_ENDER_MASTERY as usize)
        .and_then(|s| s.as_ref())
        .expect("slot 15 (EnderMastery) populated");
    assert_eq!(
        em_item.item_id, ITEM_ENDER_PEARL,
        "Unlocked-but-OFF EnderMastery in slot 15 must show Ender Pearl (368)"
    );
    assert!(
        em_item.display_name().is_some_and(|n| n.contains("[已关闭]")),
        "Unlocked-but-OFF EnderMastery in slot 15 must display [已关闭]: {:?}",
        em_item.display_name()
    );
    let locked_bd_item = ins_perk_slots
        .get(PERK_SLOT_BULLDOZER as usize)
        .and_then(|s| s.as_ref())
        .expect("slot 16 (Bulldozer) populated");
    assert_eq!(
        (locked_bd_item.item_id, locked_bd_item.damage),
        (ITEM_DYE, DYE_GRAY),
        "Still-locked Bulldozer in slot 16 must display Gray Dye (351:8)"
    );
    // Close GUI 92 WITHOUT enabling EnderMastery yet so Throw #1 verifies OFF = 5.0 damage!
    pa.inner
        .send_click_window(
            SKYWARS_PERK_WINDOW_ID,
            SLOT_PERK_CLOSE as i16,
            0,
            1,
            0,
            None,
        )
        .await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    // 1. All 3 join Solo Insane -> fast 1s countdown -> cages shatter -> drop onto island pads!
    pa.inner.send_command("sw join insane").await?;
    let first_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join insane").await?;
    pc.inner.send_command("sw join insane").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        1,
        |w| w == Some(first_world.as_str()),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        2,
        |w| w == Some(first_world.as_str()),
        40,
    )
    .await?;

    // Wait for 1s countdown + cage drop to y=66.0!
    for _ in 0..55 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if handle.get_player(pa.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && (pc.y - 66.0).abs() < 0.05
            && pa.on_ground
            && pb.on_ground
            && pc.on_ground
        {
            break;
        }
    }
    assert_eq!(
        handle.get_player(pa.uuid).map(|p| p.gamemode),
        Some(GameMode::Survival),
        "Insane match must start automatically after 1s countdown"
    );

    // 2. Verify Insane loot tier in island & mid chests over real TCP `WindowItems(50)`!
    let intact_chest_pos = BlockPos::new(35, 66, 3);
    let broken_chest_pos = BlockPos::new(35, 66, -3);
    let mid_chest_pos = BlockPos::new(8, 66, 8);

    let mut all_island0_items = Vec::new();
    for pos in [
        BlockPos::new(35, 66, 3),
        BlockPos::new(35, 66, -3),
        BlockPos::new(35, 62, 0),
    ] {
        pa.window_items.remove(&WINDOW_ID_CHEST);
        assert!(
            handle.open_world_chest(pa.uuid, &first_world, pos),
            "island chest {pos:?} must open"
        );
        for _ in 0..4 {
            step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
            if pa.window_items.contains_key(&WINDOW_ID_CHEST) {
                break;
            }
        }
        if let Some(slots) = pa.window_items.get(&WINDOW_ID_CHEST) {
            all_island0_items.extend(slots.iter().take(27).flatten().cloned());
        }
        pa.inner.send_close_window(WINDOW_ID_CHEST).await?;
    }
    assert!(
        all_island0_items.iter().any(|it| !it.enchants().is_empty()),
        "Insane island chests must contain enchanted Insane-tier gear: {all_island0_items:?}"
    );
    pb.window_items.remove(&WINDOW_ID_CHEST);
    assert!(
        handle.open_world_chest(pb.uuid, &first_world, mid_chest_pos),
        "mid chest {mid_chest_pos:?} must open"
    );
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pb.window_items.contains_key(&WINDOW_ID_CHEST) {
            break;
        }
    }
    let mid_items: Vec<ItemStack> = pb
        .window_items
        .get(&WINDOW_ID_CHEST)
        .expect("mid chest WindowItems(50) must arrive")
        .iter()
        .take(27)
        .flatten()
        .cloned()
        .collect();
    pb.inner.send_close_window(WINDOW_ID_CHEST).await?;
    assert!(
        mid_items.iter().any(|it| it.item_id == ITEM_ENDER_PEARL),
        "Insane Mid chest must contain Ender Pearls (368): {mid_items:?}"
    );

    // Clear intact chest `(35, 66, 3)` and break `(35, 66, -3)` BEFORE Refill 1 fires!
    handle.set_world_chest_contents(&first_world, intact_chest_pos, vec![None; 27]);
    // Use `Default` kit's Stone Axe (slot 2 -> 0.75s = 15 ticks!) to break chest `(35, 66, -3)` fast before Refill 1!
    pa.select_hotbar(2).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    dig_block_survival(
        &mut pa,
        &mut [&mut pb, &mut pc],
        broken_chest_pos,
        BLOCK_CHEST,
        Some(275), // Stone Axe
        0,
    )
    .await?;
    assert_eq!(
        handle.get_block_in(&first_world, broken_chest_pos).block_id(),
        0,
        "Chest (35, 66, -3) must be broken before Refill 1"
    );

    // 3. Wait live for Refill 1 (`4s`) AND Refill 2 (`7s`) broadcasts & chest refills!
    let mut saw_refill_1 = false;
    let mut saw_refill_2 = false;
    for _ in 0..170 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if !saw_refill_1
            && pa
                .chat_messages
                .iter()
                .any(|m| m.contains("第一次宝箱刷新") || m.contains("Refill #1"))
        {
            saw_refill_1 = true;
            // Open intact chest over real TCP to verify Refill 1 populated it AND broken chest was NOT restored!
            pa.window_items.remove(&WINDOW_ID_CHEST);
            pa.select_hotbar(4).await?;
            pa.inner
                .send_block_placement(intact_chest_pos, 1, None, 8, 16, 8)
                .await?;
            for _ in 0..6 {
                step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
                if pa.window_items.contains_key(&WINDOW_ID_CHEST) {
                    break;
                }
            }
            let r1_items: Vec<ItemStack> = pa
                .window_items
                .get(&WINDOW_ID_CHEST)
                .expect("Refill 1 intact chest WindowItems(50) must arrive")
                .iter()
                .take(27)
                .flatten()
                .cloned()
                .collect();
            pa.inner.send_close_window(WINDOW_ID_CHEST).await?;
            assert!(
                !r1_items.is_empty(),
                "Refill 1 must refill intact empty chest at {intact_chest_pos:?}"
            );
            assert_eq!(
                handle.get_block_in(&first_world, broken_chest_pos).block_id(),
                0,
                "Refill 1 must NOT restore broken chest at {broken_chest_pos:?}"
            );
        }
        if saw_refill_1
            && pa
                .chat_messages
                .iter()
                .any(|m| m.contains("第二次宝箱刷新") || m.contains("Refill #2"))
        {
            saw_refill_2 = true;
            break;
        }
    }
    assert!(
        saw_refill_1 && saw_refill_2,
        "Expected both Refill 1 ({saw_refill_1}) and Refill 2 ({saw_refill_2}) live broadcasts: {:?}",
        pa.chat_messages
    );
    assert_eq!(
        handle.get_block_in(&first_world, broken_chest_pos).block_id(),
        0,
        "Refill 2 must NOT restore broken chest at {broken_chest_pos:?}"
    );

    // Open refilled intact chest `(35, 66, 3)` over real TCP -> Refill 2 upgrades it to Insane Mid loot
    // (guaranteed to contain Ender Pearls 368!).
    pa.clear_history();
    pa.window_items.remove(&WINDOW_ID_CHEST);
    pa.select_hotbar(4).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pa.inner
        .send_block_placement(intact_chest_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..5 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pa.window_items.contains_key(&WINDOW_ID_CHEST) {
            break;
        }
    }
    let r2_slots = pa
        .window_items
        .get(&WINDOW_ID_CHEST)
        .expect("Refill 2 chest WindowItems(50)")
        .clone();
    let pearl_slot = r2_slots
        .iter()
        .take(27)
        .position(|s| s.as_ref().is_some_and(|it| it.item_id == ITEM_ENDER_PEARL))
        .expect("Refill 2 Insane chest must contain Ender Pearls (368)!");
    let pearl_stack = r2_slots[pearl_slot].clone().unwrap();
    // Shift-click the Ender Pearls from chest into player inventory and close chest
    pa.inner
        .send_click_window(WINDOW_ID_CHEST, pearl_slot as i16, 0, 1, 1, Some(pearl_stack))
        .await?;
    pa.inner.send_close_window(WINDOW_ID_CHEST).await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    // 4. Ender Pearl (`368`) verification:
    //    4A. Throw #1 with `EnderMastery` unlocked-but-OFF -> deals exact `5.0` self-damage!
    //    4B. Manually enable `EnderMastery` via `/sw perks ender_mastery` -> persist ->
    //        Throw #2 deals `0.0` damage with 0 AC Fly/Phase FP!
    assert!(
        !sw_rt
            .storage
            .effective_enabled_perks(pa.uuid, &insane_unlock_cfg)
            .contains(&SkywarsPerk::EnderMastery),
        "EnderMastery must still be OFF before Throw #1"
    );
    // Locate the looted Ender Pearl in hotbar and guarantee >= 2 pearls for Throw #1 (OFF) + Throw #2 (ON)
    let pearl_hotbar_idx = (0..9)
        .find(|&h| pa.slot_item_id(HOTBAR_START + h) == Some(ITEM_ENDER_PEARL))
        .unwrap_or(6);
    let current_pearl_count = handle
        .get_player_slot(pa.uuid, HOTBAR_START + pearl_hotbar_idx)
        .filter(|it| it.item_id == ITEM_ENDER_PEARL)
        .map_or(0, |it| it.count);
    if current_pearl_count < 2 {
        handle.set_player_slot(
            pa.uuid,
            HOTBAR_START + pearl_hotbar_idx,
            Some(ItemStack::new(ITEM_ENDER_PEARL, 2, 0)),
        );
    }
    // Set health to 20.0 with food = 17 (no natural regen interference between Throw #1 & Throw #2)
    handle.set_health(pa.uuid, 20.0, 17);
    // Walk `pa` to `(38.5, 66.0, 0.5)` and throw Pearl #1 West (`yaw = 90.0, pitch = 24.0`) onto the island deck!
    walk_client_to(&mut pa, &mut [&mut pb, &mut pc], 38.5, 0.5, 0.4, 40).await?;
    pa.select_hotbar(pearl_hotbar_idx as i16).await?;
    pa.yaw = 90.0;
    pa.pitch = 24.0;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    // 4A. Throw #1 (EnderMastery OFF) -> must deal 5.0 damage!
    let pos_before_off = (pa.x, pa.z);
    let hp_before_off = handle.get_player(pa.uuid).unwrap().health;
    pa.clear_history();
    pa.use_held_item(Some(ItemStack::new(ITEM_ENDER_PEARL, 2, 0)))
        .await?;

    let mut saw_pearl_obj_off = false;
    let mut saw_pearl_tp_off = false;
    for _ in 0..35 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pa
            .spawned_objects
            .iter()
            .any(|(_, k, _, _, _)| *k == OBJECT_TYPE_ENDER_PEARL)
        {
            saw_pearl_obj_off = true;
        }
        if pa.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::PlayerPositionAndLook { x, z, .. }
                    if ((x - pos_before_off.0).powi(2) + (z - pos_before_off.1).powi(2)) > 1.0
            )
        }) {
            saw_pearl_tp_off = true;
            for _ in 0..3 {
                step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
            }
            break;
        }
    }
    assert!(saw_pearl_obj_off, "Ender Pearl #1 (OFF) must spawn SpawnObject(65)");
    assert!(
        saw_pearl_tp_off,
        "Ender Pearl #1 (OFF) landing must teleport player safely onto the island"
    );
    let hp_after_off = handle.get_player(pa.uuid).unwrap().health;
    assert!(
        ((hp_before_off - hp_after_off) - DEFAULT_PEARL_LANDING_DAMAGE).abs() < 1e-3,
        "Throwing Ender Pearl while EnderMastery is OFF must deal {DEFAULT_PEARL_LANDING_DAMAGE} damage (before={hp_before_off}, after={hp_after_off})"
    );

    // 4B. Manually enable `EnderMastery` via `/sw perks ender_mastery`, verify persistence,
    //     then throw Pearl #2 -> safe landing, 0 damage, 0 AC Fly/Phase FP!
    pa.clear_chat();
    pa.inner.send_command("sw perks ender_mastery").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pa.chat_messages
            .iter()
            .any(|m| m.contains("已启用天赋") && m.contains("末影精通")),
        "Manually enabling EnderMastery via /sw perks ender_mastery must confirm in chat: {:?}",
        pa.chat_messages
    );
    assert!(
        sw_rt
            .storage
            .effective_enabled_perks(pa.uuid, &insane_unlock_cfg)
            .contains(&SkywarsPerk::EnderMastery),
        "EnderMastery must be effectively enabled after manual /sw perks ender_mastery"
    );
    sw_rt.storage.flush_sync()?;
    let ins_persisted = std::fs::read_to_string(&env.skywars_data)?;
    assert!(
        ins_persisted.contains("\"ender_mastery\""),
        "skywars.json must persist manually enabled ender_mastery: {ins_persisted}"
    );

    // Walk back to `(38.5, 66.0, 0.5)` and throw Pearl #2 West (`yaw = 90.0, pitch = 24.0`)!
    walk_client_to(&mut pa, &mut [&mut pb, &mut pc], 38.5, 0.5, 0.4, 50).await?;
    pa.select_hotbar(pearl_hotbar_idx as i16).await?;
    pa.yaw = 90.0;
    pa.pitch = 24.0;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    let pos_before = (pa.x, pa.z);
    let hp_before = handle.get_player(pa.uuid).unwrap().health;
    pa.clear_history();
    pa.use_held_item(Some(ItemStack::new(ITEM_ENDER_PEARL, 1, 0)))
        .await?;

    let mut saw_pearl_obj = false;
    let mut saw_pearl_tp = false;
    for _ in 0..35 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pa
            .spawned_objects
            .iter()
            .any(|(_, k, _, _, _)| *k == OBJECT_TYPE_ENDER_PEARL)
        {
            saw_pearl_obj = true;
        }
        if pa.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::PlayerPositionAndLook { x, z, .. }
                    if ((x - pos_before.0).powi(2) + (z - pos_before.1).powi(2)) > 1.0
            )
        }) {
            saw_pearl_tp = true;
            // Settle 3 ticks after landing to verify 0 AC Fly/Phase/NoFall FP!
            for _ in 0..3 {
                step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
            }
            break;
        }
    }
    assert!(saw_pearl_obj, "Ender Pearl #2 (ON) must spawn SpawnObject(65)");
    assert!(
        saw_pearl_tp,
        "Ender Pearl #2 (ON) landing must teleport player safely onto the island"
    );
    let hp_after = handle.get_player(pa.uuid).unwrap().health;
    assert!(
        (hp_after - hp_before).abs() < 1e-3,
        "Manually enabled EnderMastery perk must grant 0 pearl landing damage (before={hp_before}, after={hp_after})"
    );
    ac.assert_zero_fp("insane refill 1/2 and ender pearl OFF vs manually enabled EnderMastery");

    // 5. Eliminated spectator `pb` (`26.4.1`) clicks `Play Again` Paper (`slot 43`) ->
    //    cleanly exits spectator mode (no stale flight/invis) and enters a FRESH SkyWars match!
    //    Walk `pb` off their island rim to fall cleanly into void -> eliminated -> soft spectator!
    //    `pb` is on Island 1 `(31.5, 66.0, 18.5)` -> walking inward toward Mid `(25.0, 18.5)` steps off into void!
    let target_off_x = pb.x - 6.5;
    let target_off_z = pb.z;
    for _ in 0..80 {
        if sw_rt.is_skywars_spectator(pb.uuid) {
            break;
        }
        let dx = target_off_x - pb.x;
        let dz = target_off_z - pb.z;
        let yaw = (-dx).atan2(dz).to_degrees() as f32;
        if pb.on_ground {
            pb.step_tick(true, Some(yaw), Some(0.0)).await?;
            let _ = pa.step_tick(false, None, None).await?;
            let _ = pc.step_tick(false, None, None).await?;
        } else {
            step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        }
    }
    assert!(
        sw_rt.is_skywars_spectator(pb.uuid),
        "pb must enter soft spectator mode after void elimination (y={:.2})",
        pb.y
    );
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(pb.allow_flying && pb.flying);
    assert_eq!(
        pb.slot_item_id(SPECTATOR_TOOL_PLAY_AGAIN_SLOT),
        Some(ITEM_PAPER)
    );

    // Click `Play Again` Paper (`slot 43` = hotbar 7)!
    pb.select_hotbar(7).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pb.use_held_item(Some(ItemStack::new(ITEM_PAPER, 1, 0)))
        .await?;

    let fresh_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        1,
        |w| w.is_some_and(|n| n.starts_with("skywars_") && n != first_world),
        50,
    )
    .await?;
    assert_ne!(
        fresh_world, first_world,
        "Play Again must transfer eliminated spectator into a fresh SkyWars arena"
    );
    let pb_fresh_snap = handle.get_player(pb.uuid).expect("pb online in fresh arena");
    assert!(
        !pb.allow_flying && !pb.flying,
        "Play Again must clear spectator flight (allow={}, flying={})",
        pb.allow_flying,
        pb.flying
    );
    assert!(
        !pb_fresh_snap.invisible,
        "Play Again must clear spectator invisibility"
    );
    assert!(
        (pb.y - 76.0).abs() < 0.2,
        "Play Again must place player inside waiting glass cage at y=76.0, got y={:.2}",
        pb.y
    );
    assert_eq!(
        pb.slot_item_id(WAITING_SLOT_KIT_BOW),
        Some(ITEM_BOW),
        "Play Again fresh arena must equip waiting hotbar"
    );

    // Cleanly leave all players
    pb.inner.send_command("sw leave").await?;
    pc.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    ac.assert_zero_fp("skywars_solo_insane_refill_ender_pearl_mastery_and_play_again");

    pa.disconnect().await?;
    pb.disconnect().await?;
    pc.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 4: Full 8-Plugin Stack — Replay Recording & Playback, `/report` Lock,
//         Auth Lockdown/Eviction, and Cross-Plugin Mutual Exclusion
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_replay_recording_playback_report_auth_and_cross_plugin_mutual_exclusion(
) -> anyhow::Result<()> {
    let env = prepare_skywars_env(ServerLanguage::Zh, 10, 1, 1, 1)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);

    let auth_cfg = AuthConfig {
        pbkdf2_iterations: 10_000,
        auth_timeout_seconds: 60,
        reminder_interval_seconds: 5,
        max_accounts_per_ip: 10,
        ..AuthConfig::default()
    }
    .normalized();
    let auth_plugin = AuthPlugin::with_config(auth_cfg, &env.auth_data);
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let sw_plugin = SkywarsPlugin::with_paths(env.skywars_toml.clone(), env.skywars_data.clone());
    let sw_rt = sw_plugin.runtime();
    let replay_plugin = ReplayPlugin::with_paths(env.replay_toml.clone(), env.replay_data.clone());
    let replay_rt = replay_plugin.runtime();
    let mod_plugin =
        ModerationPlugin::with_config(ModerationConfig::default(), env.moderation_data.clone());
    let mod_rt = mod_plugin.runtime();
    let social_plugin = SocialPlugin::with_config(SocialConfig::default(), env.social_data.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(auth_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .with_plugin(Box::new(replay_plugin))
        .with_plugin(Box::new(mod_plugin))
        .with_plugin(Box::new(social_plugin))
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(duels_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();
    let auth_api = server
        .services()
        .get::<Arc<dyn AuthApi>>()
        .expect("AuthApi registered");
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let mut pa = SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwMxA")
        .await?;
    let mut pb = SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwMxB")
        .await?;
    let mut pevict =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_21_4, "SwMxEvict").await?;
    let mut plead =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwMxLead").await?;

    server.add_op_and_persist(plead.uuid, Some("SwMxLead".to_string()));

    // 1. Register & authenticate all 4 players via AuthPlugin
    for c in [&mut pa, &mut pb, &mut pevict, &mut plead] {
        assert!(auth_api.is_locked(c.uuid));
        c.inner.send_command("register Pass1234 Pass1234").await?;
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline
        && (auth_api.is_locked(pa.uuid)
            || auth_api.is_locked(pb.uuid)
            || auth_api.is_locked(pevict.uuid)
            || auth_api.is_locked(plead.uuid))
    {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    for c in [&pa, &pb, &pevict, &plead] {
        assert!(!auth_api.is_locked(c.uuid), "player must be unlocked after /register");
    }

    // 2. `pa`, `pb`, and `pevict` join Solo Normal SkyWars -> `/sw forcestart` launches active match!
    pa.inner.send_command("sw join normal").await?;
    let arena_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join normal").await?;
    pevict.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        1,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        2,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;

    plead.inner.send_command("sw forcestart").await?;
    for _ in 0..30 {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
        if handle.get_player(pa.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && (pevict.y - 66.0).abs() < 0.05
        {
            break;
        }
    }
    assert!(sw_rt.is_in_active_skywars(pa.uuid));
    assert!(sw_rt.is_in_active_skywars(pb.uuid));
    assert!(sw_rt.is_in_active_skywars(pevict.uuid));

    // Verify active SkyWars Replay recording (`S-...`) started!
    let active_replay_id = replay_rt
        .recorder
        .active_replay_for_player(pa.uuid)
        .expect("active SkyWars match must start an S-... replay recording");
    assert!(
        active_replay_id.starts_with("S-"),
        "SkyWars replay ID must start with 'S-', got '{active_replay_id}'"
    );

    // 3. Verify active SkyWars player `pa` is BLOCKED from:
    //    - Auth `/logout` & `/unregister`
    //    - BedWars `/bw join` & `quick_join`
    //    - Duels `/duel` queue & challenge
    //    - Replay `/replay watch`
    //    - Social Party Warp (`/p warp`)
    pa.clear_chat();
    pa.inner.send_command("logout").await?;
    pa.inner.send_command("unregister Pass1234").await?;
    pa.inner.send_command("bw join sunspire").await?;
    pa.inner.send_command("duel queue classic 1v1").await?;
    pa.inner.send_command("duel SwMxLead classic").await?;
    pa.inner
        .send_command(&format!("replay watch {active_replay_id}"))
        .await?;
    for _ in 0..8 {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    assert!(
        !auth_api.is_locked(pa.uuid),
        "Active SkyWars player must be blocked from /logout and /unregister"
    );
    assert_eq!(
        bw_api.player_arena(pa.uuid),
        None,
        "Active SkyWars player must be blocked from /bw join"
    );
    assert!(
        bw_api.quick_join(pa.uuid).is_err(),
        "Active SkyWars player must be blocked from BedWars quick_join"
    );
    assert_eq!(
        duels_rt.player_queue(pa.uuid),
        None,
        "Active SkyWars player must be blocked from Duels queue"
    );
    assert!(
        !replay_rt.playback.is_watching(pa.uuid),
        "Active SkyWars player must be blocked from /replay watch"
    );
    assert_eq!(
        handle.player_world(pa.uuid).as_deref(),
        Some(arena_world.as_str()),
        "Active SkyWars player must remain inside SkyWars arena after all blocked commands"
    );

    // Party Warp (`/p warp`) must NOT pull active SkyWars player out of their match!
    plead.inner.send_command("swlobby").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        3,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    plead.inner.send_command("p invite SwMxA").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    pa.inner.send_command("p accept SwMxLead").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    plead.inner.send_command("p warp").await?;
    for _ in 0..6 {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    assert_eq!(
        handle.player_world(pa.uuid).as_deref(),
        Some(arena_world.as_str()),
        "/p warp must NOT pull an active SkyWars player out of their arena"
    );

    // 4. Admin `/auth changepassword SwMxEvict NewPass5678` cleanly evicts active SkyWars player
    //    to `bw_lobby` BEFORE lockdown!
    plead
        .inner
        .send_command("auth changepassword SwMxEvict NewPass5678")
        .await?;
    let evict_deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < evict_deadline
        && (!auth_api.is_locked(pevict.uuid)
            || handle.player_world(pevict.uuid).as_deref() != Some("bw_lobby"))
    {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    assert_eq!(
        handle.player_world(pevict.uuid).as_deref(),
        Some("bw_lobby"),
        "Admin /auth changepassword must cleanly evict active SkyWars player to bw_lobby"
    );
    assert!(
        !sw_rt.is_in_skywars(pevict.uuid),
        "Evicted player must no longer be tracked in SkyWars"
    );
    assert!(
        auth_api.is_locked(pevict.uuid),
        "Evicted player must enter Auth lockdown after /auth changepassword"
    );

    // 5. Record a few movement/swing frames, `/report SwMxA Combat Cheat` -> locks the `S-...` replay!
    for _ in 0..10 {
        pa.inner.send_animation().await?;
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    pb.inner.send_command("report SwMxA Combat Cheat").await?;
    for _ in 0..5 {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    let report = mod_rt
        .storage
        .list_reports(false)
        .into_iter()
        .find(|r| r.target_name.eq_ignore_ascii_case("SwMxA"))
        .expect("Report for SwMxA must be created");
    assert_eq!(
        report.replay_id.as_deref(),
        Some(active_replay_id.as_str()),
        "Report during active SkyWars match must attach S-... replay_id"
    );

    // 6. Finish SkyWars match (`pb` leaves -> `pa` wins!) -> verify `S-...` replay saved AND `locked == true`!
    pb.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    let saved_entry = replay_rt
        .storage
        .get_entry(&active_replay_id)
        .expect("Finished SkyWars match must persist S-... replay to ReplayStorage");
    assert_eq!(
        saved_entry.kind,
        ReplayMatchKind::SkyWars,
        "Saved replay kind must be ReplayMatchKind::SkyWars"
    );
    assert!(
        saved_entry.locked,
        "Reported SkyWars replay '{active_replay_id}' must be locked (locked == true)"
    );

    // 7. Watch the `S-...` SkyWars replay from `skywars_lobby` -> spawns recorded NPC playback in
    //    a clean `replay_*` world -> Exit Red Bed returns cleanly to `skywars_lobby`!
    pa.clear_history();
    pa.spawned_players.clear();
    pa.inner
        .send_command(&format!("replay watch {active_replay_id}"))
        .await?;
    let replay_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        0,
        |w| w.is_some_and(|n| n.starts_with("replay_")),
        45,
    )
    .await?;
    assert!(
        pa.flying && pa.allow_flying,
        "Replay viewer must have flight enabled inside replay world"
    );
    // Let live playback advance ~10 ticks and assert recorded participant NPCs spawned!
    for _ in 0..10 {
        step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    }
    assert!(
        pa.spawned_players.len() >= 2,
        "Watching SkyWars replay '{active_replay_id}' must spawn >= 2 recorded participant NPCs, got {}",
        pa.spawned_players.len()
    );

    // Exit playback via Red Bed (`HOTBAR_SLOT_EXIT = 44`, hotbar 8) -> returns cleanly to `skywars_lobby`!
    pa.select_hotbar((REPLAY_HOTBAR_SLOT_EXIT - 36) as i16)
        .await?;
    step_all(&mut [&mut pa, &mut pb, &mut pevict, &mut plead]).await?;
    pa.use_held_item(Some(ItemStack::new(REPLAY_ITEM_BED, 1, 0)))
        .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pevict, &mut plead],
        0,
        |w| w == Some("skywars_lobby"),
        45,
    )
    .await?;
    assert!(
        !pa.flying && !pa.allow_flying,
        "Exiting SkyWars replay must disable flight"
    );
    assert!(
        !server.world_manager().world_names().contains(&replay_world),
        "Exiting replay must cleanly unload '{replay_world}'"
    );

    ac.assert_zero_fp(
        "skywars_replay_recording_playback_report_auth_and_cross_plugin_mutual_exclusion",
    );

    pa.disconnect().await?;
    pb.disconnect().await?;
    pevict.disconnect().await?;
    plead.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 5: Full English Bilingual Mode — Zero CJK & Zero Forbidden Strings
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_english_bilingual_zero_cjk_and_no_forbidden_strings() -> anyhow::Result<()> {
    let mut env = prepare_skywars_env(ServerLanguage::En, 1, 1, 1, 1)?;
    assert_eq!(
        env.skywars_cfg.perk_unlock_games,
        PerkUnlockGamesConfig::default(),
        "config/skywars.en.toml must load default 3/5/10/20/30/50 perk unlock thresholds"
    );
    // Keep Bulldozer locked (50) while unlocking Nourishment at 1 completed game so we audit
    // ALL English perk-progression surfaces: locked GUI 92 + locked click + `/sw perks bulldozer` +
    // real English unlock broadcast + unlocked-OFF & enabled GUI 92 + toggle ON/OFF chat!
    env.skywars_cfg.perk_unlock_games.nourishment = 1;

    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::En);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();
    let sw_plugin =
        SkywarsPlugin::with_config(env.skywars_cfg.clone(), env.skywars_data.clone());
    let replay_plugin = ReplayPlugin::with_paths(env.replay_toml.clone(), env.replay_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .with_plugin(Box::new(replay_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();
    assert_eq!(handle.language(), ServerLanguage::En);

    // 1. Audit ALL 27 lobby NPCs & holograms across all 4 English lobby tiers!
    let all_npcs = lobby_rt.active_npcs();
    assert_eq!(all_npcs.len(), 27, "expected 27 NPCs across 4 English lobbies");
    for npc in &all_npcs {
        assert!(
            !has_cjk(&npc.name),
            "English lobby NPC '{}' name contained CJK: {:?}",
            npc.id,
            npc.name
        );
        assert!(
            check_forbidden_strings(&npc.name).is_none(),
            "English lobby NPC '{}' name contained forbidden string: {:?}",
            npc.id,
            npc.name
        );
        for line in &npc.last_rendered_lines {
            assert!(
                !has_cjk(line),
                "English lobby NPC '{}' hologram contained CJK: {:?}",
                npc.id,
                line
            );
            assert!(
                check_forbidden_strings(line).is_none(),
                "English lobby NPC '{}' hologram contained forbidden string: {:?}",
                npc.id,
                line
            );
        }
    }

    let mut c18 =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "EnSkyA").await?;
    let mut c26 =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "EnSkyB").await?;
    for _ in 0..3 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }

    // 2. Open Lobby Switcher GUI (`41`) and click slot `16` -> enter English `skywars_lobby`!
    c18.select_hotbar((SLOT_MAIN_SWITCHER - 36) as i16).await?;
    step_all(&mut [&mut c18, &mut c26]).await?;
    c18.use_held_item(Some(ItemStack::new(LOBBY_ITEM_COMPASS, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    assert!(c18
        .open_windows
        .iter()
        .any(|(wid, _)| *wid == LOBBY_SWITCHER_WINDOW_ID));
    c18.inner
        .send_click_window(LOBBY_SWITCHER_WINDOW_ID, 16, 0, 1, 0, None)
        .await?;
    c26.inner.send_command("swlobby").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c26],
        0,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c26],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    // 3. Open GUIs `90` (Mode Selector), `91` (Kit Selector), `92` (Perk Manager locked state) & run commands!
    c18.window_items.remove(&SKYWARS_SELECTOR_WINDOW_ID);
    c18.inner.send_command("sw").await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    assert!(c18
        .open_windows
        .iter()
        .any(|(wid, _)| *wid == SKYWARS_SELECTOR_WINDOW_ID));
    assert!(
        c18.window_items.contains_key(&SKYWARS_SELECTOR_WINDOW_ID),
        "English Mode Selector GUI (90) WindowItems must arrive"
    );
    c18.inner
        .send_close_window(SKYWARS_SELECTOR_WINDOW_ID)
        .await?;

    c18.inner.send_command("sw kit").await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    assert!(c18
        .open_windows
        .iter()
        .any(|(wid, _)| *wid == SKYWARS_KIT_WINDOW_ID));
    c18.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, KIT_SLOT_KNIGHT, 0, 2, 0, None)
        .await?;
    c18.inner
        .send_click_window(SKYWARS_KIT_WINDOW_ID, SLOT_KIT_CLOSE as i16, 0, 3, 0, None)
        .await?;

    // Open English Perk Manager GUI (`92`) at 0 games played -> verify locked Gray Dye items + locked click!
    c18.window_items.remove(&SKYWARS_PERK_WINDOW_ID);
    c18.inner.send_command("sw perks").await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    assert!(
        c18.open_windows
            .iter()
            .any(|(wid, title)| *wid == SKYWARS_PERK_WINDOW_ID && title.contains("Perks (0/6)")),
        "English Perk Manager GUI (92) must show Perks (0/6): {:?}",
        c18.open_windows
    );
    let en_locked_slots = c18
        .window_items
        .get(&SKYWARS_PERK_WINDOW_ID)
        .expect("English locked Perk Manager WindowItems(92)")
        .clone();
    for &(slot, perk) in &PERK_GUI_SLOTS {
        let it = en_locked_slots
            .get(slot)
            .and_then(|s| s.as_ref())
            .unwrap_or_else(|| panic!("English locked perk slot {slot} ({perk:?}) missing"));
        assert_eq!((it.item_id, it.damage), (ITEM_DYE, DYE_GRAY));
        assert!(
            it.display_name().is_some_and(|n| n.contains("[Locked]")),
            "English locked perk {perk:?} must show [Locked]: {:?}",
            it.display_name()
        );
    }
    // Click locked Bulldozer (`slot 16`) inside English GUI 92, then close GUI 92
    c18.inner
        .send_click_window(SKYWARS_PERK_WINDOW_ID, PERK_SLOT_BULLDOZER, 0, 4, 0, None)
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    c18.inner
        .send_click_window(
            SKYWARS_PERK_WINDOW_ID,
            SLOT_PERK_CLOSE as i16,
            0,
            5,
            0,
            None,
        )
        .await?;

    // Run `/sw perks bulldozer` (locked chat), `/sw help`, `/sw stats`, `/sw top`!
    c18.inner.send_command("sw perks bulldozer").await?;
    c18.inner.send_command("sw help").await?;
    c18.inner.send_command("sw stats").await?;
    c18.inner.send_command("sw top").await?;
    for _ in 0..5 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    assert!(
        c18.chat_messages
            .iter()
            .any(|m| m.contains("Bulldozer") && m.contains("locked") && m.contains("0/50")),
        "English /sw perks bulldozer locked progress message expected: {:?}",
        c18.chat_messages
    );
    assert!(
        c18.chat_messages
            .iter()
            .any(|m| m.contains("Games Played: 0") && m.contains("Perks Unlocked: 0/6")),
        "English /sw stats must report Games Played: 0 & Perks Unlocked: 0/6: {:?}",
        c18.chat_messages
    );

    // 4. Join & complete a full Solo Normal match in English!
    c18.inner.send_command("sw join normal").await?;
    let arena_world = wait_for_world(
        &handle,
        &mut [&mut c18, &mut c26],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    c26.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c26],
        1,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;

    for _ in 0..55 {
        step_all(&mut [&mut c18, &mut c26]).await?;
        if handle.get_player(c18.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (c18.y - 66.0).abs() < 0.05
            && (c26.y - 66.0).abs() < 0.05
            && c18.on_ground
            && c26.on_ground
        {
            break;
        }
    }
    assert_eq!(
        handle.get_player(c18.uuid).map(|p| p.gamemode),
        Some(GameMode::Survival)
    );

    // Open an island chest in English (window title "Chest"!)
    c18.select_hotbar(4).await?;
    step_all(&mut [&mut c18, &mut c26]).await?;
    c18.inner
        .send_block_placement(BlockPos::new(35, 66, 3), 1, None, 8, 16, 8)
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    c18.inner.send_close_window(WINDOW_ID_CHEST).await?;

    // Conclude match cleanly (`c26` leaves -> `c18` wins -> returns to `skywars_lobby`)
    c26.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c26],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut c18, &mut c26],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    // Verify English perk unlock announcement arrived upon winning the match (`Nourishment` at 1 game),
    // then inspect English unlocked-OFF + enabled + disabled GUI 92 & toggle chat!
    assert!(
        c18.chat_messages.iter().any(|m| {
            m.contains("Perk Unlocked:")
                && m.contains("Nourishment")
                && m.contains("Disabled by default")
        }),
        "English perk unlock announcement for Nourishment expected: {:?}",
        c18.chat_messages
    );
    c18.window_items.remove(&SKYWARS_PERK_WINDOW_ID);
    c18.inner.send_command("sw perks").await?;
    for _ in 0..4 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    assert!(
        c18.open_windows
            .iter()
            .any(|(wid, title)| *wid == SKYWARS_PERK_WINDOW_ID && title.contains("Perks (1/6)")),
        "Post-match English Perk Manager GUI (92) must show Perks (1/6): {:?}",
        c18.open_windows
    );
    let en_post_slots = c18
        .window_items
        .get(&SKYWARS_PERK_WINDOW_ID)
        .expect("Post-match English Perk Manager WindowItems(92)")
        .clone();
    let en_nourish_off = en_post_slots
        .get(PERK_SLOT_NOURISHMENT as usize)
        .and_then(|s| s.as_ref())
        .expect("Unlocked Nourishment slot 10 populated");
    assert_ne!((en_nourish_off.item_id, en_nourish_off.damage), (ITEM_DYE, DYE_GRAY));
    assert!(
        en_nourish_off.display_name().is_some_and(|n| n.contains("[OFF]")),
        "Unlocked Nourishment must start [OFF] in English GUI 92: {:?}",
        en_nourish_off.display_name()
    );
    // Toggle Nourishment ON then OFF inside English GUI 92 to capture both enabled/disabled UI + chat!
    c18.inner
        .send_click_window(SKYWARS_PERK_WINDOW_ID, PERK_SLOT_NOURISHMENT, 0, 6, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    c18.inner
        .send_click_window(SKYWARS_PERK_WINDOW_ID, PERK_SLOT_NOURISHMENT, 0, 7, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    c18.inner
        .send_click_window(
            SKYWARS_PERK_WINDOW_ID,
            SLOT_PERK_CLOSE as i16,
            0,
            8,
            0,
            None,
        )
        .await?;

    // Run `/sw stats` and `/sw top` again now that non-empty match stats exist!
    c18.inner.send_command("sw stats").await?;
    c18.inner.send_command("sw top wins").await?;
    c18.inner.send_command("sw top kills").await?;
    for _ in 0..5 {
        step_all(&mut [&mut c18, &mut c26]).await?;
    }
    assert!(
        c18.chat_messages
            .iter()
            .any(|m| m.contains("Enabled perk: Nourishment")),
        "English perk enable chat expected: {:?}",
        c18.chat_messages
    );
    assert!(
        c18.chat_messages
            .iter()
            .any(|m| m.contains("Disabled perk: Nourishment")),
        "English perk disable chat expected: {:?}",
        c18.chat_messages
    );
    assert!(
        c18.chat_messages
            .iter()
            .any(|m| m.contains("Games Played: 1") && m.contains("Perks Unlocked: 1/6")),
        "Post-match English /sw stats must report Games Played: 1 & Perks Unlocked: 1/6: {:?}",
        c18.chat_messages
    );

    // 5. Assert ZERO CJK characters and ZERO forbidden strings across ALL captured packets!
    c18.assert_zero_cjk("en-1.8.9-full-skywars-flow");
    c26.assert_zero_cjk("en-26.4.1-full-skywars-flow");
    c18.assert_no_forbidden_strings("en-1.8.9-full-skywars-flow");
    c26.assert_no_forbidden_strings("en-26.4.1-full-skywars-flow");

    // Sanity-check that English SkyWars text actually arrived (guarding against empty assertions!)
    assert!(
        c18.titles.iter().any(|t| t.contains("VICTORY")),
        "English Victory title expected: {:?}",
        c18.titles
    );
    assert!(
        c18.tablist_headers
            .iter()
            .any(|h| h.contains("SkyWars Lobby")),
        "English SkyWars Lobby tablist header expected: {:?}",
        c18.tablist_headers
    );
    assert!(
        c18.chat_messages
            .iter()
            .any(|m| m.contains("SkyWars Commands") && m.contains("/sw join")),
        "English /sw help output expected: {:?}",
        c18.chat_messages
    );

    ac.assert_zero_fp("skywars_english_bilingual_zero_cjk_and_no_forbidden_strings");

    c18.disconnect().await?;
    c26.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 6: 2×2 & 3×3 Crafting, Hotbar Armor Equip/Swap, Mid-Air Water Bucket
//         AirPlace Rejection, Soft Spectator Open-Chest Block & Ore Pickaxe Tier
// ============================================================================

fn count_player_item(handle: &Arc<dyn ServerHandle>, uuid: Uuid, item_id: i16) -> i32 {
    (9..45)
        .filter_map(|slot| handle.get_player_slot(uuid, slot))
        .filter(|it| it.item_id == item_id)
        .map(|it| i32::from(it.count))
        .sum()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_crafting_hotbar_armor_equip_bucket_airplace_and_soft_spec_chest_protection(
) -> anyhow::Result<()> {
    let env = prepare_skywars_env(ServerLanguage::Zh, 10, 1, 1, 1)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let sw_plugin = SkywarsPlugin::with_paths(env.skywars_toml.clone(), env.skywars_data.clone());
    let sw_rt = sw_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut pa = SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwCraft18")
        .await?;
    let mut pb =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwCraft26").await?;
    // Third player keeps the match active after `pb` is eliminated into soft spectator mode.
    let mut pc =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_21_4, "SwCraft121")
            .await?;
    server.add_op_and_persist(pa.uuid, Some("SwCraft18".to_string()));

    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    // 1. Join Solo Normal (`Ecologist` on 1.8.9, `Knight` on 26.4.1), `/sw forcestart` -> shatter cages!
    pa.inner.send_command("sw join normal").await?;
    let arena_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        1,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;
    pc.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        2,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;

    pa.inner.send_command("sw kit ecologist").await?;
    pb.inner.send_command("sw kit knight").await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(sw_rt.storage.selected_kit(pa.uuid), SkywarsKit::Ecologist);
    assert_eq!(sw_rt.storage.selected_kit(pb.uuid), SkywarsKit::Knight);

    pa.inner.send_command("sw forcestart").await?;
    for _ in 0..35 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if handle.get_player(pa.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && (pc.y - 66.0).abs() < 0.05
            && pa.on_ground
            && pb.on_ground
            && pc.on_ground
        {
            break;
        }
    }
    assert_eq!(pa.slot_item_id(HOTBAR_START + 1), Some(ITEM_OAK_LOG));
    assert_eq!(pb.slot_item_id(HOTBAR_START), Some(ITEM_GOLD_SWORD));
    assert_eq!(pb.slot_item_id(SLOT_HELMET), Some(ITEM_GOLD_HELMET));

    // 2. 2×2 Inventory Crafting on `1.8.9` (`pa`):
    //    Put Ecologist's Oak Logs (17) into 2×2 slot 1 -> take 4x Oak Planks (5) from slot 0 ->
    //    craft 4x Sticks (280) in 2×2 grid (slots 1 & 3)!
    pa.clear_history();
    // Pick up 16 Oak Logs from hotbar slot 37 (HOTBAR_START + 1)
    pa.inner
        .send_click_window(
            0,
            (HOTBAR_START + 1) as i16,
            0,
            1,
            0,
            Some(ItemStack::new(ITEM_OAK_LOG, 16, 0)),
        )
        .await?;
    // Right-click 1 Oak Log into 2×2 grid slot 1
    pa.inner.send_click_window(0, 1, 1, 2, 0, None).await?;
    // Place remaining 15 Oak Logs back into slot 37 (clearing cursor)
    pa.inner
        .send_click_window(0, (HOTBAR_START + 1) as i16, 0, 3, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pa.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 0,
                item: Some(it),
            } if it.item_id == ITEM_OAK_PLANKS && it.count == 4
        )),
        "1.8.9 2×2 crafting slot 1 Oak Log must preview 4x Oak Planks (5) in slot 0"
    );

    // Take 4x Oak Planks (5) from output slot 0 onto cursor
    pa.inner
        .send_click_window(
            0,
            0,
            0,
            4,
            0,
            Some(ItemStack::new(ITEM_OAK_PLANKS, 4, 0)),
        )
        .await?;
    // Right-click 1 plank into 2×2 slot 1 and 1 plank into 2×2 slot 3
    pa.inner.send_click_window(0, 1, 1, 5, 0, None).await?;
    pa.inner.send_click_window(0, 3, 1, 6, 0, None).await?;
    // Deposit remaining 2 planks into hotbar slot 38 (HOTBAR_START + 2)
    pa.inner
        .send_click_window(0, (HOTBAR_START + 2) as i16, 0, 7, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pa.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 0,
                item: Some(it),
            } if it.item_id == ITEM_STICK && it.count == 4
        )),
        "1.8.9 2×2 vertical planks must preview 4x Sticks (280) in slot 0"
    );
    // Shift-click output slot 0 to craft 4x Sticks directly into inventory, then close window 0
    pa.inner
        .send_click_window(0, 0, 0, 8, 1, Some(ItemStack::new(ITEM_STICK, 4, 0)))
        .await?;
    pa.inner.send_close_window(0).await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(
        count_player_item(&handle, pa.uuid, ITEM_STICK),
        4,
        "1.8.9 player must have 4 crafted Sticks (280)"
    );
    assert_eq!(
        count_player_item(&handle, pa.uuid, ITEM_OAK_PLANKS),
        2,
        "1.8.9 player must have 2 remaining Oak Planks (5)"
    );
    assert_eq!(
        count_player_item(&handle, pa.uuid, ITEM_OAK_LOG),
        15,
        "1.8.9 player must have 15 remaining Oak Logs (17)"
    );

    // 3. 3×3 Island `CRAFTING_TABLE (58)` Crafting on `26.4.1` (`pb`):
    //    Right-click island Crafting Table -> receives OpenWindow(52, "minecraft:crafting_table")
    //    + WindowItems(52) -> place 2x Diamond (264) + 1x Stick (280) in slots 2, 5, 8 ->
    //    craft Diamond Sword (276) from slot 0 -> leave 3x Iron Ingot (265) in grid & close
    //    window -> verify leftover grid items return cleanly to player inventory!
    handle.set_player_slot(pb.uuid, 9, Some(ItemStack::new(ITEM_DIAMOND, 2, 0)));
    handle.set_player_slot(pb.uuid, 10, Some(ItemStack::new(ITEM_STICK, 1, 0)));
    handle.set_player_slot(pb.uuid, 11, Some(ItemStack::new(ITEM_IRON_INGOT, 3, 0)));
    for _ in 0..2 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pb.select_hotbar(4).await?; // empty hand
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    let pb_bx = pb.x.floor() as i32;
    let pb_bz = pb.z.floor() as i32;
    let craft_pos = (-4..=4_i32)
        .flat_map(|dx| (-4..=4_i32).map(move |dz| BlockPos::new(pb_bx + dx, 66, pb_bz + dz)))
        .find(|&pos| handle.get_block_in(&arena_world, pos).block_id() == BLOCK_CRAFTING_TABLE)
        .unwrap_or_else(|| {
            panic!("pb's island around ({pb_bx}, 66, {pb_bz}) must contain CRAFTING_TABLE (58)")
        });

    pb.clear_history();
    pb.window_items.remove(&WINDOW_ID_CRAFTING_TABLE);
    pb.inner
        .send_block_placement(craft_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..6 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pb.window_items.contains_key(&WINDOW_ID_CRAFTING_TABLE) {
            break;
        }
    }
    assert!(
        pb.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::OpenWindow {
                window_id: WINDOW_ID_CRAFTING_TABLE,
                window_type,
                ..
            } if window_type == "minecraft:crafting_table"
        )),
        "26.4.1 right-clicking island crafting table must send OpenWindow(52, \"minecraft:crafting_table\"): {:?}",
        pb.open_windows
    );
    let craft_slots = pb
        .window_items
        .get(&WINDOW_ID_CRAFTING_TABLE)
        .expect("26.4.1 must receive WindowItems(52) for crafting table");
    assert_eq!(
        craft_slots.len(),
        46,
        "Crafting table WindowItems(52) must contain 46 slots (10 top + 36 player inv)"
    );

    // Pick up 2x Diamond (inv slot 9 = window slot 10) -> place 1 in slot 2, 1 in slot 5
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 10, 0, 1, 0, None)
        .await?;
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 2, 1, 2, 0, None)
        .await?;
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 5, 1, 3, 0, None)
        .await?;
    // Pick up 1x Stick (inv slot 10 = window slot 11) -> place in slot 8
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 11, 0, 4, 0, None)
        .await?;
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 8, 0, 5, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert!(
        pb.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SetSlot {
                window_id,
                slot: 0,
                item: Some(it),
            } if *window_id == WINDOW_ID_CRAFTING_TABLE as i8 && it.item_id == ITEM_DIAMOND_SWORD
        )),
        "26.4.1 3×3 crafting slots 2/5/8 must preview Diamond Sword (276) in slot 0"
    );

    // Shift-click output slot 0 to craft Diamond Sword (276)
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 0, 0, 6, 1, None)
        .await?;
    // Put 3x Iron Ingot (inv slot 11 = window slot 12) into grid slot 1 as leftover items
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 12, 0, 7, 0, None)
        .await?;
    pb.inner
        .send_click_window(WINDOW_ID_CRAFTING_TABLE, 1, 0, 8, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(
        handle.get_player_slot(pb.uuid, 11),
        None,
        "Iron Ingots must be inside the crafting table grid before CloseWindow(52)"
    );
    pb.inner.send_close_window(WINDOW_ID_CRAFTING_TABLE).await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(
        count_player_item(&handle, pb.uuid, ITEM_DIAMOND_SWORD),
        1,
        "26.4.1 player must receive crafted Diamond Sword (276)"
    );
    assert_eq!(
        count_player_item(&handle, pb.uuid, ITEM_DIAMOND),
        0,
        "26.4.1 Diamonds must be consumed by crafting"
    );
    assert_eq!(
        count_player_item(&handle, pb.uuid, ITEM_IRON_INGOT),
        3,
        "Closing CraftingTable(52) must cleanly return leftover 3x Iron Ingot to inventory"
    );

    // 4. Hotbar Right-Click Armor Equip (`1.8.9`) & Armor Swap (`26.4.1`) with opponent EntityEquipment!
    //    Place `pa` and `pb` on Island 0 within direct entity tracking range.
    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.anticheat_exempt_ticks(pb.uuid, 20);
    handle.teleport_player(pa.uuid, Location::new(35.5, 66.0, 0.5, 0.0, 0.0, true))?;
    handle.teleport_player(pb.uuid, Location::new(37.5, 66.0, 0.5, 90.0, 0.0, true))?;
    handle.set_player_slot(pa.uuid, SLOT_HELMET, None);
    handle.set_player_slot(
        pa.uuid,
        HOTBAR_START + 5,
        Some(ItemStack::new(ITEM_IRON_HELMET, 1, 0)),
    );
    handle.set_player_slot(pb.uuid, SLOT_HELMET, None);
    handle.set_player_slot(
        pb.uuid,
        HOTBAR_START + 5,
        Some(ItemStack::new(ITEM_IRON_HELMET, 1, 0)),
    );
    handle.set_player_slot(
        pb.uuid,
        HOTBAR_START + 6,
        Some(ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0)),
    );
    for _ in 0..5 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    let pa_eid = handle.get_player(pa.uuid).unwrap().entity_id;
    let pb_eid = handle.get_player(pb.uuid).unwrap().entity_id;

    // 4A. 1.8.9 (`pa`): hold Iron Helmet (306) and right-click air -> equips into slot 5 + opponent sees EntityEquipment(slot=4, 306)!
    pa.select_hotbar(5).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pa.clear_history();
    pb.clear_history();
    pa.use_held_item(Some(ItemStack::new(ITEM_IRON_HELMET, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(
        pa.slot_item_id(SLOT_HELMET),
        Some(ITEM_IRON_HELMET),
        "1.8.9 hotbar right-click must equip Iron Helmet (306) into armor slot 5"
    );
    assert_eq!(
        pa.slot_item_id(HOTBAR_START + 5),
        None,
        "1.8.9 equipped helmet hotbar slot must become empty"
    );
    assert!(
        pa.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 5,
                item: Some(it),
            } if it.item_id == ITEM_IRON_HELMET
        )),
        "1.8.9 must receive SetSlot(0, 5, Iron Helmet)"
    );
    assert!(
        pb.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::EntityEquipment {
                entity_id,
                slot: 4,
                item: Some(it),
            } if *entity_id == pa_eid && it.item_id == ITEM_IRON_HELMET
        )),
        "26.4.1 opponent must observe EntityEquipment(slot=4, Iron Helmet) for 1.8.9 player"
    );

    // 4B. 26.4.1 (`pb`): equip Iron Helmet (306), then right-click air with Diamond Helmet (310) -> swaps cleanly!
    pb.select_hotbar(5).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pb.use_held_item(Some(ItemStack::new(ITEM_IRON_HELMET, 1, 0)))
        .await?;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(
        pb.slot_item_id(SLOT_HELMET),
        Some(ITEM_IRON_HELMET),
        "26.4.1 must equip Iron Helmet (306) into empty slot 5"
    );

    pb.select_hotbar(6).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pa.clear_history();
    pb.clear_history();
    pb.use_held_item(Some(ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0)))
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(
        pb.slot_item_id(SLOT_HELMET),
        Some(ITEM_DIAMOND_HELMET),
        "26.4.1 hotbar right-click swap must place Diamond Helmet (310) in slot 5"
    );
    assert_eq!(
        pb.slot_item_id(HOTBAR_START + 6),
        Some(ITEM_IRON_HELMET),
        "26.4.1 hotbar right-click swap must return Iron Helmet (306) into hotbar"
    );
    assert!(
        pa.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::EntityEquipment {
                entity_id,
                slot: 4,
                item: Some(it),
            } if *entity_id == pb_eid && it.item_id == ITEM_DIAMOND_HELMET
        )),
        "1.8.9 opponent must observe swapped EntityEquipment(slot=4, Diamond Helmet) for 26.4.1 player"
    );

    // 5. Mid-Air Water Bucket AirPlace Rejection (`1.8.9` `pa`):
    //    Walk to Island 0 West edge `(32.0, 66.0, 0.5)` and target AIR block `(29, 65, 0)` over the void!
    walk_client_to(&mut pa, &mut [&mut pb, &mut pc], 32.0, 0.5, 0.4, 40).await?;
    handle.set_player_slot(
        pa.uuid,
        HOTBAR_START + 7,
        Some(ItemStack::new(ITEM_WATER_BUCKET, 1, 0)),
    );
    for _ in 0..2 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pa.select_hotbar(7).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;

    let air_void_pos = BlockPos::new(29, 65, 0);
    let above_air_void = BlockPos::new(29, 66, 0);
    assert_eq!(handle.get_block_in(&arena_world, air_void_pos).block_id(), 0);
    assert_eq!(
        handle.get_block_in(&arena_world, above_air_void).block_id(),
        0
    );

    pa.inner
        .send_block_placement(
            air_void_pos,
            1,
            Some(ItemStack::new(ITEM_WATER_BUCKET, 1, 0)),
            8,
            16,
            8,
        )
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    assert_eq!(
        handle.get_block_in(&arena_world, air_void_pos).block_id(),
        0,
        "Mid-air Water Bucket AirPlace must keep targeted AIR block as AIR"
    );
    assert_eq!(
        handle.get_block_in(&arena_world, above_air_void).block_id(),
        0,
        "Mid-air Water Bucket AirPlace must NOT place water above AIR"
    );
    assert_eq!(
        handle
            .get_player_slot(pa.uuid, HOTBAR_START + 7)
            .map(|i| i.item_id),
        Some(ITEM_WATER_BUCKET),
        "Rejected Water Bucket AirPlace must leave Water Bucket (326) intact"
    );
    assert_eq!(
        pa.slot_item_id(HOTBAR_START + 7),
        Some(ITEM_WATER_BUCKET),
        "Client must receive Water Bucket (326) intact after rejected AirPlace"
    );

    // 6. Soft Spectator Open-Chest Block:
    //    `pb` opens Island 0 Chest 0 `(35, 66, 3)` -> `pa` eliminates `pb` while chest is open ->
    //    verify `CloseWindow(50)` is sent AND soft spectator `ClickWindow(50)` steals 0 loot!
    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.anticheat_exempt_ticks(pb.uuid, 20);
    handle.teleport_player(pa.uuid, Location::new(35.5, 66.0, 0.5, 0.0, 0.0, true))?;
    handle.teleport_player(pb.uuid, Location::new(35.5, 66.0, 2.0, 0.0, 0.0, true))?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    let chest_pos = BlockPos::new(35, 66, 3);
    assert_eq!(
        handle.get_block_in(&arena_world, chest_pos).block_id(),
        BLOCK_CHEST
    );
    pb.select_hotbar(4).await?; // empty hand
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pb.window_items.remove(&WINDOW_ID_CHEST);
    pb.inner
        .send_block_placement(chest_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..6 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pb.window_items.contains_key(&WINDOW_ID_CHEST) {
            break;
        }
    }
    let chest_before = pb
        .window_items
        .get(&WINDOW_ID_CHEST)
        .expect("pb must receive WindowItems(50) from island chest")
        .clone();
    let (loot_slot, loot_item) = chest_before
        .iter()
        .take(27)
        .enumerate()
        .find_map(|(i, s)| s.clone().map(|it| (i, it)))
        .expect("Island 0 Chest 0 must have loot items");

    // Eliminate `pb` with a clean melee hit from `pa` WHILE `pb` still has Chest 50 open!
    let (aim_yaw, aim_pitch) = yaw_pitch_to((pa.x, pa.y, pa.z), (pb.x, pb.y, pb.z));
    pa.yaw = aim_yaw;
    pa.pitch = aim_pitch;
    pa.select_hotbar(0).await?; // Ecologist Iron Axe
    handle.set_health(pb.uuid, 1.0, 20);
    for _ in 0..2 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pb.clear_history();
    pa.inner.send_animation().await?;
    pa.inner
        .send_use_entity(pb_eid, UseEntityAction::Attack)
        .await?;
    for _ in 0..12 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if sw_rt.is_skywars_spectator(pb.uuid) {
            break;
        }
    }
    assert!(
        sw_rt.is_skywars_spectator(pb.uuid),
        "Killed player must enter soft spectator mode"
    );
    assert!(
        pb.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::CloseWindow {
                window_id: WINDOW_ID_CHEST
            }
        )),
        "Eliminating a player with an open world chest must send CloseWindow(50)"
    );

    // Attempt stale `ClickWindow(50)` (both shift-click and normal click) as a soft spectator!
    pb.inner
        .send_click_window(
            WINDOW_ID_CHEST,
            loot_slot as i16,
            0,
            77,
            1,
            Some(loot_item.clone()),
        )
        .await?;
    pb.inner
        .send_click_window(
            WINDOW_ID_CHEST,
            loot_slot as i16,
            0,
            78,
            0,
            Some(loot_item.clone()),
        )
        .await?;
    for _ in 0..4 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }

    // Verify 0 loot stolen: soft spectator's main inventory (9..36) stays 100% empty AND chest slot intact!
    for inv_idx in 9..36 {
        assert_eq!(
            handle.get_player_slot(pb.uuid, inv_idx),
            None,
            "Soft spectator must steal 0 loot into inventory slot {inv_idx}"
        );
    }
    pa.select_hotbar(4).await?;
    pa.window_items.remove(&WINDOW_ID_CHEST);
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    pa.inner
        .send_block_placement(chest_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..6 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
        if pa.window_items.contains_key(&WINDOW_ID_CHEST) {
            break;
        }
    }
    let chest_after = pa
        .window_items
        .get(&WINDOW_ID_CHEST)
        .expect("pa must observe intact chest after soft spectator click attempt")
        .clone();
    pa.inner.send_close_window(WINDOW_ID_CHEST).await?;
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    assert_eq!(
        chest_after.get(loot_slot).and_then(|s| s.as_ref()),
        Some(&loot_item),
        "Soft spectator ClickWindow(50) must leave chest loot slot completely untouched"
    );

    // 7. Ore Auto-Smelt Pickaxe Tier:
    //    Breaking Diamond Ore (56) with bare hand drops 0 Diamonds;
    //    breaking Diamond Ore (56) with Iron Pickaxe (257) drops Diamond (264)!
    assert_eq!(
        count_player_item(&handle, pa.uuid, ITEM_DIAMOND),
        0,
        "pa must start pickaxe tier test with 0 Diamonds"
    );
    let ore_bare_pos = BlockPos::new(34, 63, 0);
    let ore_iron_pos = BlockPos::new(29, 63, 18);
    assert_eq!(
        handle.get_block_in(&arena_world, ore_bare_pos).block_id(),
        BLOCK_DIAMOND_ORE
    );
    assert_eq!(
        handle.get_block_in(&arena_world, ore_iron_pos).block_id(),
        BLOCK_DIAMOND_ORE
    );

    // 7A. Bare hand on Island 0 Diamond Ore -> 0 diamonds!
    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.teleport_player(pa.uuid, Location::new(35.5, 62.0, 0.5, 90.0, 0.0, true))?;
    handle.set_player_slot(pa.uuid, HOTBAR_START + 4, None);
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pa.select_hotbar(4).await?; // bare hand
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    dig_block_survival(
        &mut pa,
        &mut [&mut pb, &mut pc],
        ore_bare_pos,
        BLOCK_DIAMOND_ORE,
        Some(0),
        0,
    )
    .await?;
    assert_eq!(
        handle.get_block_in(&arena_world, ore_bare_pos).block_id(),
        0,
        "Diamond Ore broken with bare hand must become AIR"
    );
    let bare_cave_loc = Location::new(34.5, 62.5, 0.5, 0.0, 0.0, false);
    assert_eq!(
        handle.count_dropped_items_near(&arena_world, bare_cave_loc, 4.0, ITEM_DIAMOND),
        0,
        "Breaking Diamond Ore (56) with bare hand must drop 0 Diamonds on ground"
    );
    assert_eq!(
        count_player_item(&handle, pa.uuid, ITEM_DIAMOND),
        0,
        "Breaking Diamond Ore (56) with bare hand must grant 0 Diamonds to inventory"
    );

    // 7B. Iron Pickaxe (257) on Island 1 Diamond Ore -> drops Diamond (264)!
    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.teleport_player(pa.uuid, Location::new(30.5, 62.0, 18.5, 90.0, 0.0, true))?;
    handle.set_player_slot(
        pa.uuid,
        HOTBAR_START + 5,
        Some(ItemStack::new(ITEM_IRON_PICKAXE, 1, 0)),
    );
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    }
    pa.select_hotbar(5).await?; // Iron Pickaxe (257)
    step_all(&mut [&mut pa, &mut pb, &mut pc]).await?;
    dig_block_survival(
        &mut pa,
        &mut [&mut pb, &mut pc],
        ore_iron_pos,
        BLOCK_DIAMOND_ORE,
        Some(ITEM_IRON_PICKAXE),
        0,
    )
    .await?;
    assert_eq!(
        handle.get_block_in(&arena_world, ore_iron_pos).block_id(),
        0,
        "Diamond Ore broken with Iron Pickaxe must become AIR"
    );
    let iron_cave_loc = Location::new(29.5, 62.5, 18.5, 0.0, 0.0, false);
    let got_diamond = handle.count_dropped_items_near(&arena_world, iron_cave_loc, 4.0, ITEM_DIAMOND)
        > 0
        || count_player_item(&handle, pa.uuid, ITEM_DIAMOND) > 0;
    assert!(
        got_diamond,
        "Breaking Diamond Ore (56) with Iron Pickaxe (257) must drop Diamond (264)"
    );

    // Cleanly conclude match
    pc.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb, &mut pc],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    ac.assert_zero_fp(
        "skywars_crafting_hotbar_armor_equip_bucket_airplace_and_soft_spec_chest_protection",
    );

    pa.disconnect().await?;
    pb.disconnect().await?;
    pc.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 7: `skywars_lobby` `void_y = 60.5` Rescue Above Decorative Clouds &
//         Rapid Warm-Reused Single-Arena Isolation (Cages + Projectile Purge)
// ============================================================================

/// Finds a `(x + 0.5, z + 0.5)` column in `skywars_lobby` directly above a decorative cloud
/// (`y = 51..=59`) whose `3×3` footprint across `y = 60..=66` is 100% open AIR.
fn find_skywars_lobby_cloud_drop_column(handle: &Arc<dyn ServerHandle>) -> (f64, f64) {
    let mut fallback: Option<(f64, f64)> = None;
    for r in 26i32..=48 {
        for &(x, z) in &[(r, 0), (-r, 0), (0, r), (0, -r), (r, r), (-r, r), (r, -r), (-r, -r)] {
            let mut clear_above = true;
            'check_air: for dx in -1..=1 {
                for dz in -1..=1 {
                    for y in 60..=66 {
                        if handle
                            .get_block_in("skywars_lobby", BlockPos::new(x + dx, y, z + dz))
                            .block_id()
                            != 0
                        {
                            clear_above = false;
                            break 'check_air;
                        }
                    }
                }
            }
            if !clear_above {
                continue;
            }
            let has_cloud_below = (51..=59).any(|y| {
                handle
                    .get_block_in("skywars_lobby", BlockPos::new(x, y, z))
                    .block_id()
                    != 0
            });
            if has_cloud_below {
                return (f64::from(x) + 0.5, f64::from(z) + 0.5);
            }
            if fallback.is_none() {
                fallback = Some((f64::from(x) + 0.5, f64::from(z) + 0.5));
            }
        }
    }
    fallback.unwrap_or((42.5, 42.5))
}

fn assert_waiting_cage_intact(handle: &Arc<dyn ServerHandle>, world: &str, client: &SwClient) {
    let bx = client.x.floor() as i32;
    let bz = client.z.floor() as i32;
    assert_eq!(
        handle
            .get_block_in(world, BlockPos::new(bx, 75, bz))
            .block_id(),
        BLOCK_GLASS,
        "Waiting cage floor at ({bx}, 75, {bz}) must remain GLASS (20)"
    );
    for (wx, wz) in [(bx + 1, bz), (bx - 1, bz), (bx, bz + 1), (bx, bz - 1)] {
        for wy in [76, 77] {
            assert_eq!(
                handle
                    .get_block_in(world, BlockPos::new(wx, wy, wz))
                    .block_id(),
                BLOCK_GLASS,
                "Waiting cage wall at ({wx}, {wy}, {wz}) must remain GLASS (20)"
            );
        }
    }
    assert_eq!(
        handle
            .get_block_in(world, BlockPos::new(bx, 78, bz))
            .block_id(),
        BLOCK_GLASS,
        "Waiting cage roof at ({bx}, 78, {bz}) must remain GLASS (20)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_void_y_lobby_rescue_and_rapid_warm_arena_reuse_isolation() -> anyhow::Result<()> {
    let mut env = prepare_skywars_env(ServerLanguage::Zh, 10, 1, 1, 1)?;
    // Enforce a strict single-arena pool (`1` arena template, `max_instances_per_map = 1`)
    // so Match 2 is guaranteed to immediately acquire Match 1's warm-reused arena world!
    env.skywars_cfg.warm_instances_per_map = 1;
    env.skywars_cfg.max_instances_per_map = 1;
    env.skywars_cfg.arenas.truncate(1);

    // Verify lobby config carries updated `skywars_lobby.void_y = 60.5` and `sw_replays.yaw = -70.0`!
    let lobby_cfg_check: LobbyConfig = toml::from_str(&std::fs::read_to_string(&env.lobby_toml)?)?;
    let sw_lobby_cfg = lobby_cfg_check
        .skywars_lobby
        .as_ref()
        .expect("skywars_lobby configured");
    assert!(
        (sw_lobby_cfg.void_y - 60.5).abs() < 1e-6,
        "skywars_lobby.void_y must be 60.5, got {}",
        sw_lobby_cfg.void_y
    );
    let sw_replays_cfg = sw_lobby_cfg
        .npcs
        .iter()
        .find(|n| n.id == "sw_replays")
        .expect("sw_replays NPC configured");
    assert!(
        (sw_replays_cfg.yaw - (-70.0)).abs() < 1e-4,
        "sw_replays NPC yaw must be -70.0, got {}",
        sw_replays_cfg.yaw
    );

    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let sw_plugin =
        SkywarsPlugin::with_config(env.skywars_cfg.clone(), env.skywars_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut pa = SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwReu18")
        .await?;
    let mut pb =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwReu26").await?;
    server.add_op_and_persist(pa.uuid, Some("SwReu18".to_string()));

    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb]).await?;
    }

    // 1. Enter `skywars_lobby` on BOTH `1.8.9` and `26.4.1` and verify `void_y = 60.5` rescues
    //    a player falling past `60.5` (e.g. `y ≈ 60.0..60.4`, strictly above `y = 51..59` clouds!)
    //    back to `(0.5, 65.0, 12.5)` with 0 AC violations!
    pa.inner.send_command("swlobby").await?;
    pb.inner.send_command("swlobby").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    let (drop_x, drop_z) = find_skywars_lobby_cloud_drop_column(&handle);
    for target_idx in [0usize, 1usize] {
        let target_uuid = if target_idx == 0 { pa.uuid } else { pb.uuid };
        handle.teleport_player(
            target_uuid,
            Location::new(drop_x, 62.5, drop_z, 0.0, 0.0, false),
        )?;

        // Wait for and echo the initial drop-column teleport
        let mut positioned = false;
        for _ in 0..10 {
            step_all(&mut [&mut pa, &mut pb]).await?;
            let c = if target_idx == 0 { &pa } else { &pb };
            if !c.needs_tp_echo && (c.x - drop_x).abs() < 0.5 && (c.y - 62.5).abs() < 0.5 {
                positioned = true;
                break;
            }
        }
        assert!(
            positioned,
            "Failed to position client[{target_idx}] at skywars_lobby drop column ({drop_x}, 62.5, {drop_z})"
        );

        let mut min_y_before_rescue = 62.5_f64;
        let mut rescued = false;
        for _ in 0..25 {
            {
                let c = if target_idx == 0 { &pa } else { &pb };
                if c.y < min_y_before_rescue && (c.x - drop_x).abs() < 1.0 {
                    min_y_before_rescue = c.y;
                }
            }
            step_all(&mut [&mut pa, &mut pb]).await?;
            let c = if target_idx == 0 { &pa } else { &pb };
            if (c.x - 0.5).abs() < 0.25 && (c.y - 65.0).abs() < 0.25 && (c.z - 12.5).abs() < 0.25 {
                rescued = true;
                break;
            }
        }
        assert!(
            rescued,
            "skywars_lobby void_y=60.5 must rescue client[{target_idx}] back to (0.5, 65.0, 12.5)"
        );
        assert!(
            min_y_before_rescue > 59.0,
            "client[{target_idx}] must be rescued ABOVE y=51..59 decorative clouds (lowest y={min_y_before_rescue:.2})"
        );
        // Settle 3 ticks on spawn deck
        for _ in 0..3 {
            step_all(&mut [&mut pa, &mut pb]).await?;
        }
    }
    ac.assert_zero_fp("skywars_lobby void_y=60.5 cloud-safe rescue");

    // 2. Play Match 1 on the single-arena pool (`max_instances_per_map = 1`), throw BOTH a Snowball
    //    (332, SpawnObject 61) AND a Splash Potion (373:16418/16421, SpawnObject 73) right before
    //    Match 1 finalizes -> immediately join Match 2 on the SAME warm-reused arena world!
    pa.inner.send_command("sw join normal").await?;
    let match1_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some(match1_world.as_str()),
        40,
    )
    .await?;

    pa.inner.send_command("sw forcestart").await?;
    for _ in 0..35 {
        step_all(&mut [&mut pa, &mut pb]).await?;
        if handle.get_player(pa.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && pa.on_ground
            && pb.on_ground
        {
            break;
        }
    }

    // Equip Snowballs (332) & Splash Potions (373:16418 & 373:16421) on `pa` and walk to Island 0 edge
    handle.set_player_slot(
        pa.uuid,
        HOTBAR_START + 5,
        Some(ItemStack::new(ITEM_SNOWBALL, 16, 0)),
    );
    handle.set_player_slot(
        pa.uuid,
        HOTBAR_START + 6,
        Some(ItemStack::new(ITEM_POTION, 4, POTION_SPLASH_SWIFT_II)),
    );
    handle.set_player_slot(
        pa.uuid,
        HOTBAR_START + 7,
        Some(ItemStack::new(ITEM_POTION, 4, POTION_SPLASH_HEAL_II)),
    );
    walk_client_to(&mut pa, &mut [&mut pb], 32.0, 0.5, 0.4, 40).await?;

    // Aim high out over the open West void so both Snowball & Splash Potion stay mid-air!
    pa.yaw = 90.0;
    pa.pitch = -65.0;
    pa.clear_history();
    pa.select_hotbar(5).await?;
    step_all(&mut [&mut pa, &mut pb]).await?;
    pa.use_held_item(Some(ItemStack::new(ITEM_SNOWBALL, 16, 0)))
        .await?;
    pa.select_hotbar(6).await?;
    step_all(&mut [&mut pa, &mut pb]).await?;
    pa.use_held_item(Some(ItemStack::new(ITEM_POTION, 4, POTION_SPLASH_SWIFT_II)))
        .await?;
    for _ in 0..2 {
        step_all(&mut [&mut pa, &mut pb]).await?;
    }
    assert!(
        pa.spawned_objects
            .iter()
            .any(|(_, k, _, _, _)| *k == OBJECT_TYPE_SNOWBALL),
        "Match 1 must spawn live Snowball (SpawnObject 61): {:?}",
        pa.spawned_objects
    );
    assert!(
        pa.spawned_objects
            .iter()
            .any(|(_, k, _, _, _)| *k == OBJECT_TYPE_SPLASH_POTION),
        "Match 1 must spawn live Splash Potion (SpawnObject 73): {:?}",
        pa.spawned_objects
    );

    // End Match 1 (`pb` leaves -> 1s ending timer); throw a fresh Snowball + Splash Potion
    // mid-Ending right before `finalize_match` executes so BOTH are live when the arena resets!
    pb.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    // Throw another Snowball + Splash Potion right before Match 1 finalizes (while still in arena)
    if handle.player_world(pa.uuid).as_deref() == Some(match1_world.as_str()) {
        pa.select_hotbar(5).await?;
        pa.use_held_item(Some(ItemStack::new(ITEM_SNOWBALL, 15, 0)))
            .await?;
        pa.select_hotbar(7).await?;
        pa.use_held_item(Some(ItemStack::new(ITEM_POTION, 4, POTION_SPLASH_HEAL_II)))
            .await?;
    }

    // Wait for `finalize_match` to return `pa` to `skywars_lobby`
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    // 3. IMMEDIATELY join Match 2 on the SAME warm-reused arena world!
    pa.clear_history();
    pb.clear_history();
    pa.effects.clear();
    pb.effects.clear();
    pa.inner.send_command("sw join normal").await?;
    let match2_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some(match2_world.as_str()),
        40,
    )
    .await?;

    assert_eq!(
        match2_world, match1_world,
        "Single-arena pool (max_instances_per_map=1) must warm-reuse the exact same arena world!"
    );

    // Verify Match 2 Waiting glass cages are 100% intact immediately AND remain intact across ticks
    // (zero stale `finalize_match` rollback shatter!) and zero Match 1 projectiles/potions survive!
    assert_waiting_cage_intact(&handle, &match2_world, &pa);
    assert_waiting_cage_intact(&handle, &match2_world, &pb);
    for _ in 0..12 {
        step_all(&mut [&mut pa, &mut pb]).await?;
    }
    assert_waiting_cage_intact(&handle, &match2_world, &pa);
    assert_waiting_cage_intact(&handle, &match2_world, &pb);
    for c in [&pa, &pb] {
        assert!(
            (c.y - 76.0).abs() < 0.2,
            "Match 2 waiting player {:?} must remain supported inside intact cage at y=76.0, got y={:.2}",
            c.version,
            c.y
        );
    }
    assert!(
        !pa.spawned_objects.iter().any(|(_, k, _, _, _)| matches!(
            *k,
            OBJECT_TYPE_SNOWBALL | OBJECT_TYPE_EGG | OBJECT_TYPE_SPLASH_POTION
        )),
        "Zero stale Match 1 Snowball/Egg/SplashPotion entities may survive into Match 2 on 1.8.9: {:?}",
        pa.spawned_objects
    );
    assert!(
        pb.spawned_objects.is_empty(),
        "Zero stale Match 1 projectile entities may survive into Match 2 on 26.4.1: {:?}",
        pb.spawned_objects
    );
    assert!(
        !pa.history.iter().chain(pb.history.iter()).any(|d| matches!(
            d.packet,
            PlayClientbound::Effect { effect_id: 2002, .. }
        )),
        "Zero stale Match 1 splash potion bursts (Effect 2002) may fire in Match 2"
    );
    assert!(
        pa.effects.is_empty() && pb.effects.is_empty(),
        "Zero stale Match 1 splash potion status effects may leak into Match 2: pa={:?}, pb={:?}",
        pa.effects,
        pb.effects
    );

    // Cleanly leave Match 2 and verify 0 AC false positives across the entire test!
    pa.inner.send_command("sw leave").await?;
    pb.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;

    ac.assert_zero_fp("skywars_void_y_lobby_rescue_and_rapid_warm_arena_reuse_isolation");

    pa.disconnect().await?;
    pb.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 8: Multi-Version (`1.8.9` + `26.4.1`) Solo Normal Island Chest Supplies,
//         Thrown EXP Bottles (`384`), & Mid Enchanting Table (`116`, Window 53)
// ============================================================================

fn find_mid_enchanting_table(handle: &Arc<dyn ServerHandle>, world: &str) -> BlockPos {
    for y in 60..=80 {
        for x in -12..=12 {
            for z in -12..=12 {
                let pos = BlockPos::new(x, y, z);
                if handle.get_block_in(world, pos).block_id() == BLOCK_ENCHANTING_TABLE {
                    return pos;
                }
            }
        }
    }
    panic!("Mid ENCHANTING_TABLE (116) not found in world '{world}' within (-12..=12, 60..=80, -12..=12)");
}

fn island_chests_for_player(meta_chests: &[BlockPos], px: f64, pz: f64) -> Vec<BlockPos> {
    let mut best_group: Option<(f64, Vec<BlockPos>)> = None;
    for group in meta_chests.as_chunks::<3>().0 {
        let min_d2 = group
            .iter()
            .map(|p| {
                let dx = f64::from(p.x) + 0.5 - px;
                let dz = f64::from(p.z) + 0.5 - pz;
                dx * dx + dz * dz
            })
            .fold(f64::INFINITY, f64::min);
        if best_group.as_ref().is_none_or(|(d, _)| min_d2 < *d) {
            best_group = Some((min_d2, group.to_vec()));
        }
    }
    best_group
        .expect("island chest group must exist")
        .1
}

/// Opens all 3 chests on `actor`'s spawn island over real TCP and verifies the island bundle
/// contains both `Bottle o' Enchanting (384)` and `Lapis Lazuli (351:4)`.
async fn verify_island_chest_enchanting_supplies(
    handle: &Arc<dyn ServerHandle>,
    arena_world: &str,
    island_chests: &[BlockPos],
    actor: &mut SwClient,
    peer: &mut SwClient,
) -> anyhow::Result<()> {
    actor.select_hotbar(4).await?; // empty hand
    step_all(&mut [actor, peer]).await?;

    let mut exp_bottles_found = 0i32;
    let mut lapis_found = 0i32;
    for &chest_pos in island_chests {
        assert_eq!(
            handle.get_block_in(arena_world, chest_pos).block_id(),
            BLOCK_CHEST,
            "Expected island chest at {chest_pos:?}"
        );
        actor.window_items.remove(&WINDOW_ID_CHEST);
        actor
            .inner
            .send_block_placement(chest_pos, 1, None, 8, 16, 8)
            .await?;
        for _ in 0..8 {
            step_all(&mut [actor, peer]).await?;
            if actor.window_items.contains_key(&WINDOW_ID_CHEST) {
                break;
            }
        }
        let slots = actor
            .window_items
            .get(&WINDOW_ID_CHEST)
            .unwrap_or_else(|| {
                panic!(
                    "{:?} failed to receive WindowItems(50) for island chest {chest_pos:?}",
                    actor.version
                )
            })
            .clone();
        for item in slots.iter().take(27).flatten() {
            if item.item_id == ITEM_EXP_BOTTLE {
                exp_bottles_found += i32::from(item.count);
            } else if item.item_id == ITEM_DYE && item.damage == DYE_LAPIS {
                lapis_found += i32::from(item.count);
            }
        }
        actor.inner.send_close_window(WINDOW_ID_CHEST).await?;
        step_all(&mut [actor, peer]).await?;
    }

    assert!(
        exp_bottles_found >= 6,
        "{:?} island chests ({island_chests:?}) must contain Bottle o' Enchanting (384), found {exp_bottles_found}",
        actor.version
    );
    assert!(
        lapis_found >= 6,
        "{:?} island chests ({island_chests:?}) must contain Lapis Lazuli (351:4), found {lapis_found}",
        actor.version
    );
    Ok(())
}

/// Runs the full real-TCP Mid `ENCHANTING_TABLE (116)` (`WINDOW_ID = 53`) workflow for `actor`:
/// open (`OpenWindow` + 38-slot `WindowItems`), slot 1 non-lapis rejection, sword + lapis placement,
/// `WindowProperty` costs/clues (including `26.4.1` split `7..=9`), `EnchantItem(53, 0)`,
/// `SetSlot` + `SetExperience` (-1 level), and zero-dupe `CloseWindow(53)`.
async fn verify_mid_enchanting_table_flow(
    handle: &Arc<dyn ServerHandle>,
    table_pos: BlockPos,
    actor: &mut SwClient,
    peer: &mut SwClient,
) -> anyhow::Result<()> {
    let ver = actor.version;

    // 1. Clean inventory slots `9..45` and grant exact test items + sufficient XP levels.
    for slot in 9..45 {
        handle.set_player_slot(actor.uuid, slot, None);
    }
    handle.set_player_slot(actor.uuid, 9, Some(ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)));
    handle.set_player_slot(
        actor.uuid,
        10,
        Some(ItemStack::new(ITEM_DYE, 5, DYE_LAPIS)),
    );
    handle.set_player_slot(actor.uuid, 11, Some(ItemStack::new(ITEM_OAK_PLANKS, 4, 0)));
    handle.add_experience(actor.uuid, 1500);
    for _ in 0..4 {
        step_all(&mut [actor, peer]).await?;
    }
    actor.select_hotbar(4).await?; // empty hand
    step_all(&mut [actor, peer]).await?;

    let level_before = actor.xp_level;
    assert!(
        level_before >= 30,
        "{ver} must have >= 30 XP levels before enchanting, got {level_before}"
    );

    // 2. Right-click Mid ENCHANTING_TABLE (116) -> OpenWindow(53, "minecraft:enchanting_table") + 38-slot WindowItems(53)
    let (aim_yaw, aim_pitch) = yaw_pitch_to(
        (actor.x, actor.y, actor.z),
        (
            f64::from(table_pos.x) + 0.5,
            f64::from(table_pos.y) - 0.6,
            f64::from(table_pos.z) + 0.5,
        ),
    );
    actor.yaw = aim_yaw;
    actor.pitch = aim_pitch;
    step_all(&mut [actor, peer]).await?;

    actor.clear_history();
    actor.window_items.remove(&WINDOW_ID_ENCHANTING_TABLE);
    actor
        .inner
        .send_block_placement(table_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..8 {
        step_all(&mut [actor, peer]).await?;
        if actor.window_items.contains_key(&WINDOW_ID_ENCHANTING_TABLE) {
            break;
        }
    }

    assert!(
        actor.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::OpenWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                window_type,
                ..
            } if window_type == "minecraft:enchanting_table"
        )),
        "{ver} right-clicking Mid ENCHANTING_TABLE must send OpenWindow(53, \"minecraft:enchanting_table\"): {:?}",
        actor.open_windows
    );
    let initial_slots = actor
        .window_items
        .get(&WINDOW_ID_ENCHANTING_TABLE)
        .unwrap_or_else(|| panic!("{ver} must receive WindowItems(53) for enchanting table"));
    assert_eq!(
        initial_slots.len(),
        38,
        "{ver} enchanting table WindowItems(53) must have 38 slots (2 top + 36 player inv)"
    );

    // 3. Attempt to place non-lapis (`4x Oak Planks` at inv 11 = window slot 4) into `slot 1` -> MUST reject!
    actor.clear_history();
    actor
        .inner
        .send_click_window(WINDOW_ID_ENCHANTING_TABLE, 4, 0, 1, 0, None)
        .await?;
    actor
        .inner
        .send_click_window(WINDOW_ID_ENCHANTING_TABLE, 1, 0, 2, 0, None)
        .await?;
    for _ in 0..4 {
        step_all(&mut [actor, peer]).await?;
    }
    if ver.protocol < 755 {
        assert!(
            actor.history.iter().any(|d| matches!(
                d.packet,
                PlayClientbound::ConfirmTransaction {
                    window_id,
                    action_number: 2,
                    accepted: false,
                } if window_id == WINDOW_ID_ENCHANTING_TABLE as i8
            )),
            "{ver} placing Oak Planks into lapis slot 1 must emit ConfirmTransaction(53, 2, accepted=false)"
        );
    }
    let slots_after_reject = actor
        .window_items
        .get(&WINDOW_ID_ENCHANTING_TABLE)
        .expect("WindowItems(53) present after rejection");
    assert_eq!(
        slots_after_reject.get(1).and_then(|s| s.as_ref()),
        None,
        "{ver} lapis slot 1 must remain empty after non-lapis click rejection"
    );
    assert!(
        actor
            .cursor_item
            .as_ref()
            .is_some_and(|it| it.item_id == ITEM_OAK_PLANKS && it.count == 4),
        "{ver} rejected Oak Planks must stay on cursor: {:?}",
        actor.cursor_item
    );
    // Return Oak Planks to window slot 4 so cursor is empty
    actor
        .inner
        .send_click_window(WINDOW_ID_ENCHANTING_TABLE, 4, 0, 3, 0, None)
        .await?;
    for _ in 0..3 {
        step_all(&mut [actor, peer]).await?;
    }
    assert_eq!(
        actor.cursor_item, None,
        "{ver} cursor must be empty after returning Oak Planks to slot 4"
    );

    // 4. Place Diamond Sword (inv 9 = window slot 2) -> `slot 0` and 5x Lapis (inv 10 = window slot 3) -> `slot 1`
    actor.clear_history();
    actor
        .inner
        .send_click_window(WINDOW_ID_ENCHANTING_TABLE, 2, 0, 4, 0, None)
        .await?;
    actor
        .inner
        .send_click_window(WINDOW_ID_ENCHANTING_TABLE, 0, 0, 5, 0, None)
        .await?;
    actor
        .inner
        .send_click_window(WINDOW_ID_ENCHANTING_TABLE, 3, 0, 6, 0, None)
        .await?;
    actor
        .inner
        .send_click_window(WINDOW_ID_ENCHANTING_TABLE, 1, 0, 7, 0, None)
        .await?;
    for _ in 0..5 {
        step_all(&mut [actor, peer]).await?;
    }

    let mut latest_props: HashMap<i16, i16> = HashMap::new();
    for &(wid, prop, val) in &actor.window_properties {
        if wid == WINDOW_ID_ENCHANTING_TABLE {
            latest_props.insert(prop, val);
        }
    }
    for prop in 0..=2_i16 {
        let cost = latest_props.get(&prop).copied().unwrap_or_else(|| {
            panic!(
                "{ver} missing WindowProperty(53, {prop}) cost; got {:?}",
                actor.window_properties
            )
        });
        assert!(
            cost > 0,
            "{ver} enchanting offer {prop} must have positive level cost, got {cost}"
        );
    }
    for prop in 4..=6_i16 {
        let clue = latest_props.get(&prop).copied().unwrap_or_else(|| {
            panic!(
                "{ver} missing WindowProperty(53, {prop}) clue; got {:?}",
                actor.window_properties
            )
        });
        assert!(
            clue >= 0,
            "{ver} enchanting clue property {prop} must be >= 0, got {clue}"
        );
        if ver == ProtocolVersion::V1_8_9 {
            assert!(
                (clue >> 8) >= 1,
                "1.8.9 bit-packed clue property {prop} must encode clue level >= 1, got {clue}"
            );
        }
    }
    if ver.protocol >= 107 {
        for prop in 7..=9_i16 {
            let clue_lvl = latest_props.get(&prop).copied().unwrap_or_else(|| {
                panic!(
                    "{ver} missing split WindowProperty(53, {prop}) clue level; got {:?}",
                    actor.window_properties
                )
            });
            assert!(
                clue_lvl >= 1,
                "{ver} split clue level property {prop} must be >= 1, got {clue_lvl}"
            );
        }
    }

    // 5. Send EnchantItem { window_id: 53, enchantment: 0 } -> SetSlot(53, 0) enchanted sword,
    //    SetSlot(53, 1) 4x lapis, and SetExperience deducted 1 XP level!
    actor.clear_history();
    actor
        .inner
        .send_enchant_item(WINDOW_ID_ENCHANTING_TABLE, 0)
        .await?;
    for _ in 0..5 {
        step_all(&mut [actor, peer]).await?;
    }

    assert!(
        actor.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SetSlot {
                window_id,
                slot: 0,
                item: Some(it),
            } if *window_id == WINDOW_ID_ENCHANTING_TABLE as i8
                && it.item_id == ITEM_DIAMOND_SWORD
                && !it.enchants().is_empty()
        )),
        "{ver} EnchantItem(53, 0) must emit SetSlot(53, 0) with enchanted Diamond Sword"
    );
    assert!(
        actor.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SetSlot {
                window_id,
                slot: 1,
                item: Some(lp),
            } if *window_id == WINDOW_ID_ENCHANTING_TABLE as i8
                && lp.item_id == ITEM_DYE
                && lp.damage == DYE_LAPIS
                && lp.count == 4
        )),
        "{ver} EnchantItem(53, 0) must emit SetSlot(53, 1) with 4x Lapis Lazuli"
    );
    assert!(
        actor.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::SetExperience { level, .. } if level == level_before - 1
        )),
        "{ver} EnchantItem(53, 0) must emit SetExperience deducting 1 XP level ({level_before} -> {}); current={}",
        level_before - 1,
        actor.xp_level
    );
    assert_eq!(
        actor.xp_level,
        level_before - 1,
        "{ver} tracked XP level must be {}",
        level_before - 1
    );

    // 6. Send CloseWindow(53) -> enchanted Diamond Sword + 4x Lapis returned cleanly with ZERO dupes!
    actor.clear_history();
    actor
        .inner
        .send_close_window(WINDOW_ID_ENCHANTING_TABLE)
        .await?;
    for _ in 0..4 {
        step_all(&mut [actor, peer]).await?;
    }

    assert_eq!(
        count_player_item(handle, actor.uuid, ITEM_DIAMOND_SWORD),
        1,
        "{ver} must have exactly 1 Diamond Sword after CloseWindow(53) (zero dupes)"
    );
    let returned_sword = (9..45)
        .filter_map(|s| handle.get_player_slot(actor.uuid, s))
        .find(|it| it.item_id == ITEM_DIAMOND_SWORD)
        .expect("returned Diamond Sword in server inventory");
    assert!(
        !returned_sword.enchants().is_empty(),
        "{ver} returned Diamond Sword in server inventory must retain its enchantments"
    );
    let returned_lapis: i32 = (9..45)
        .filter_map(|s| handle.get_player_slot(actor.uuid, s))
        .filter(|it| it.item_id == ITEM_DYE && it.damage == DYE_LAPIS)
        .map(|it| i32::from(it.count))
        .sum();
    assert_eq!(
        returned_lapis, 4,
        "{ver} must have exactly 4x Lapis Lazuli (351:4) after CloseWindow(53) (zero dupes)"
    );
    assert_eq!(
        count_player_item(handle, actor.uuid, ITEM_OAK_PLANKS),
        4,
        "{ver} Oak Planks must remain intact (count=4) after CloseWindow(53)"
    );
    // Also verify client-side synced inventory reflects the returned enchanted sword & 4x lapis!
    let client_swords: Vec<&ItemStack> = (9..45)
        .filter_map(|s| actor.slots.get(&(s as i16)).and_then(|o| o.as_ref()))
        .filter(|it| it.item_id == ITEM_DIAMOND_SWORD)
        .collect();
    assert_eq!(
        client_swords.len(),
        1,
        "{ver} client WindowItems(0) must have exactly 1 Diamond Sword"
    );
    assert!(
        !client_swords[0].enchants().is_empty(),
        "{ver} client WindowItems(0) Diamond Sword must carry enchantments over the wire"
    );
    let client_lapis: i32 = (9..45)
        .filter_map(|s| actor.slots.get(&(s as i16)).and_then(|o| o.as_ref()))
        .filter(|it| it.item_id == ITEM_DYE && it.damage == DYE_LAPIS)
        .map(|it| i32::from(it.count))
        .sum();
    assert_eq!(
        client_lapis, 4,
        "{ver} client WindowItems(0) must have exactly 4x Lapis Lazuli"
    );
    assert_eq!(
        actor.cursor_item, None,
        "{ver} cursor must remain empty after CloseWindow(53)"
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_enchanting_table_and_exp_bottles_multiversion() -> anyhow::Result<()> {
    let env = prepare_skywars_env(ServerLanguage::Zh, 10, 1, 1, 1)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let sw_plugin = SkywarsPlugin::with_paths(env.skywars_toml.clone(), env.skywars_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut pa =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwEnch18").await?;
    let mut pb =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwEnch26").await?;
    server.add_op_and_persist(pa.uuid, Some("SwEnch18".to_string()));

    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb]).await?;
    }

    // 1. Join Solo Normal (`1.8.9` + `26.4.1`), `/sw forcestart` -> shatter cages cleanly!
    pa.inner.send_command("sw join normal").await?;
    let arena_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;

    pa.inner.send_command("sw forcestart").await?;
    for _ in 0..35 {
        step_all(&mut [&mut pa, &mut pb]).await?;
        if handle.get_player(pa.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && pa.on_ground
            && pb.on_ground
        {
            break;
        }
    }
    assert!(
        (pa.y - 66.0).abs() < 0.05 && pa.on_ground && (pb.y - 66.0).abs() < 0.05 && pb.on_ground,
        "Both players must land on y=66.0 island decks after cage shatter"
    );
    ac.assert_zero_fp("enchanting test cage shatter and island drop");

    // 2. Verify island chests contain `Bottle o' Enchanting (384)` and `Lapis Lazuli (351:4)` on BOTH islands!
    let map_id = env.skywars_cfg.arenas[0].slug.as_str();
    let meta = skywars_map_metadata(map_id).expect("skywars_map_metadata for configured arena");
    let pa_chests = island_chests_for_player(&meta.island_chests, pa.x, pa.z);
    let pb_chests = island_chests_for_player(&meta.island_chests, pb.x, pb.z);
    verify_island_chest_enchanting_supplies(&handle, &arena_world, &pa_chests, &mut pa, &mut pb)
        .await?;
    verify_island_chest_enchanting_supplies(&handle, &arena_world, &pb_chests, &mut pb, &mut pa)
        .await?;

    // 3. EXP Bottles (`384`): BOTH `1.8.9` and `26.4.1` throw Bottle o' Enchanting downward onto
    //    island blocks -> verify SpawnObject(75) + Effect(2002) + SetExperience increase + 0 AC FP!
    handle.set_player_slot(
        pa.uuid,
        HOTBAR_START + 5,
        Some(ItemStack::new(ITEM_EXP_BOTTLE, 6, 0)),
    );
    handle.set_player_slot(
        pb.uuid,
        HOTBAR_START + 5,
        Some(ItemStack::new(ITEM_EXP_BOTTLE, 6, 0)),
    );
    pa.pitch = 80.0;
    pb.pitch = 80.0;
    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb]).await?;
    }
    pa.select_hotbar(5).await?;
    pb.select_hotbar(5).await?;
    step_all(&mut [&mut pa, &mut pb]).await?;

    assert_eq!(pa.xp_level, 0);
    assert_eq!(pa.total_xp, 0);
    assert_eq!(pb.xp_level, 0);
    assert_eq!(pb.total_xp, 0);

    pa.clear_history();
    pb.clear_history();
    for remaining in [6i8, 5, 4] {
        pa.use_held_item(Some(ItemStack::new(ITEM_EXP_BOTTLE, remaining, 0)))
            .await?;
        pb.use_held_item(Some(ItemStack::new(ITEM_EXP_BOTTLE, remaining, 0)))
            .await?;
        step_all(&mut [&mut pa, &mut pb]).await?;
    }
    for _ in 0..20 {
        step_all(&mut [&mut pa, &mut pb]).await?;
        if pa.xp_level >= 1 && pa.total_xp >= 18 && pb.xp_level >= 1 && pb.total_xp >= 18 {
            break;
        }
    }

    // 1.8.9 checks: canonical SpawnObject(kind=75), Effect(2002), SetExperience increase, 3 bottles consumed
    assert!(
        pa.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::SpawnObject {
                kind: OBJECT_TYPE_EXP_BOTTLE,
                ..
            }
        )),
        "1.8.9 must receive SpawnObject(75) for thrown Bottle o' Enchanting"
    );
    assert!(
        pa.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::Effect {
                effect_id: 2002,
                ..
            }
        )),
        "1.8.9 must receive Effect(2002) when Bottle o' Enchanting shatters"
    );
    assert!(
        pa.xp_level >= 1 && pa.total_xp >= 18,
        "1.8.9 SetExperience must increase after 3 EXP bottles (level={}, total_xp={})",
        pa.xp_level,
        pa.total_xp
    );
    assert_eq!(
        handle
            .get_player_slot(pa.uuid, HOTBAR_START + 5)
            .map(|i| (i.item_id, i.count)),
        Some((ITEM_EXP_BOTTLE, 3)),
        "1.8.9 throwing 3 EXP bottles must consume exactly 3 (6 -> 3)"
    );

    // 26.4.1 checks: SpawnObject mapped to experience_bottle wire entity type, Effect(2002), SetExperience increase
    let expected_v26_exp_bottle_type =
        generated::object_type_to_wire(ProtocolVersion::V26_4_1.protocol, OBJECT_TYPE_EXP_BOTTLE);
    assert!(
        pb.history.iter().any(|d| {
            matches!(d.packet, PlayClientbound::SpawnObject { .. })
                && d.spawned_player_entity_type == Some(expected_v26_exp_bottle_type)
        }),
        "26.4.1 must receive SpawnObject mapped to experience_bottle ({expected_v26_exp_bottle_type})"
    );
    assert!(
        pb.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::Effect {
                effect_id: 2002,
                ..
            }
        )),
        "26.4.1 must receive Effect(2002) when Bottle o' Enchanting shatters"
    );
    assert!(
        pb.xp_level >= 1 && pb.total_xp >= 18,
        "26.4.1 SetExperience must increase after 3 EXP bottles (level={}, total_xp={})",
        pb.xp_level,
        pb.total_xp
    );
    assert_eq!(
        handle
            .get_player_slot(pb.uuid, HOTBAR_START + 5)
            .map(|i| (i.item_id, i.count)),
        Some((ITEM_EXP_BOTTLE, 3)),
        "26.4.1 throwing 3 EXP bottles must consume exactly 3 (6 -> 3)"
    );
    ac.assert_zero_fp("EXP bottle throw and impact on 1.8.9 and 26.4.1");

    // 4. Mid Enchanting Table (`116`, `WINDOW_ID = 53`) on BOTH `1.8.9` and `26.4.1`:
    //    Locate Mid ENCHANTING_TABLE (116), position players in Mid sanctum and walk into reach!
    let table_pos = find_mid_enchanting_table(&handle, &arena_world);
    assert_eq!(
        handle.get_block_in(&arena_world, table_pos).block_id(),
        BLOCK_ENCHANTING_TABLE,
        "Mid ENCHANTING_TABLE (116) must exist at {table_pos:?}"
    );
    // Find two open walkable stand positions on opposite sides of the Mid enchanting table.
    let floor_y = f64::from(table_pos.y);
    let pa_start_x = f64::from(table_pos.x) + 3.5;
    let pa_reach_x = f64::from(table_pos.x) + 1.5;
    let pb_start_x = f64::from(table_pos.x) - 3.5;
    let pb_reach_x = f64::from(table_pos.x) - 1.5;
    let stand_z = f64::from(table_pos.z) + 0.5;

    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.anticheat_exempt_ticks(pb.uuid, 20);
    handle.teleport_player(
        pa.uuid,
        Location::new(pa_start_x, floor_y, stand_z, 90.0, 0.0, true),
    )?;
    handle.teleport_player(
        pb.uuid,
        Location::new(pb_start_x, floor_y, stand_z, -90.0, 0.0, true),
    )?;
    for _ in 0..8 {
        step_all(&mut [&mut pa, &mut pb]).await?;
        if !pa.needs_tp_echo
            && !pb.needs_tp_echo
            && (pa.x - pa_start_x).abs() < 0.25
            && (pb.x - pb_start_x).abs() < 0.25
        {
            break;
        }
    }
    walk_client_to(&mut pa, &mut [&mut pb], pa_reach_x, stand_z, 0.35, 40).await?;
    walk_client_to(&mut pb, &mut [&mut pa], pb_reach_x, stand_z, 0.35, 40).await?;

    // 4A. Run full Mid Enchanting Table flow on `1.8.9` (`pa`)
    verify_mid_enchanting_table_flow(&handle, table_pos, &mut pa, &mut pb).await?;
    // 4B. Run full Mid Enchanting Table flow on `26.4.1` (`pb`)
    verify_mid_enchanting_table_flow(&handle, table_pos, &mut pb, &mut pa).await?;

    // 5. Cleanly conclude match and verify 0 AC false positives across the entire test!
    pb.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    ac.assert_zero_fp("skywars_enchanting_table_and_exp_bottles_multiversion");

    pa.disconnect().await?;
    pb.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 9: Multi-Version (`1.8.9` + `26.4.1`) Mid Anvil (`145`, Window 54):
//         Combine + Sanitized Rename + Partial Material Repair + Lossless Close
// ============================================================================

fn find_mid_anvil(handle: &Arc<dyn ServerHandle>, world: &str) -> BlockPos {
    for y in 60..=85 {
        for x in -12..=12 {
            for z in -12..=12 {
                let pos = BlockPos::new(x, y, z);
                if handle.get_block_in(world, pos).block_id() == BLOCK_ANVIL {
                    return pos;
                }
            }
        }
    }
    panic!("Mid ANVIL (145) not found in world '{world}' within (-12..=12, 60..=85, -12..=12)");
}

fn expected_anvil_use_sound(ver: ProtocolVersion) -> &'static str {
    if ver == ProtocolVersion::V1_8_9 {
        "random.anvil_use"
    } else {
        "minecraft:block.anvil.use"
    }
}

/// Runs the complete real-TCP Mid `ANVIL (145)` (`WINDOW_ID = 54`) workflow for `actor`:
/// 1. Open (`OpenWindow(54, "minecraft:anvil")` + 39-slot `WindowItems(54)` + `WindowProperty(54, 0, 0)`).
/// 2. Combine two `Sharpness I` Diamond Swords (`slot 0` & `slot 1`) -> `Sharpness II` preview + cost > 0,
///    send `RenameItem("§cSky Blade")` -> cost increments by `+1` and `§` is stripped (`"cSky Blade"`),
///    take `slot 2` -> inputs consumed, XP deducted via `SetExperience`, anvil use sound received, cost cleared.
/// 3. Material repair: damaged Diamond Sword (`damage = 500`) in `slot 0` + `5x Diamond (264)` in `slot 1` ->
///    `damage == 0` preview, shift-click (`mode = 1`) take -> consumes only `2` Diamonds (leaving `3x Diamond`
///    in `slot 1`), `CloseWindow(54)` returns `3x Diamond` cleanly with zero dupes.
async fn verify_mid_anvil_flow(
    handle: &Arc<dyn ServerHandle>,
    arena_world: &str,
    anvil_pos: BlockPos,
    actor: &mut SwClient,
    peer: &mut SwClient,
) -> anyhow::Result<()> {
    let ver = actor.version;
    let anvil_sound = expected_anvil_use_sound(ver);

    // 0. Clean player inventory slots `9..45` and grant test items + sufficient XP levels.
    for slot in 9..45 {
        handle.set_player_slot(actor.uuid, slot, None);
    }
    let sharp1 = || ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0).with_enchants(&[(ENCH_SHARPNESS, 1)]);
    handle.set_player_slot(actor.uuid, 9, Some(sharp1())); // window slot 3
    handle.set_player_slot(actor.uuid, 10, Some(sharp1())); // window slot 4
    handle.set_player_slot(
        actor.uuid,
        11,
        Some(ItemStack::new(ITEM_DIAMOND_SWORD, 1, 500)), // window slot 5
    );
    handle.set_player_slot(
        actor.uuid,
        12,
        Some(ItemStack::new(ITEM_DIAMOND, 5, 0)), // window slot 6
    );
    handle.add_experience(actor.uuid, 1500);
    for _ in 0..4 {
        step_all(&mut [actor, peer]).await?;
    }
    actor.select_hotbar(4).await?; // empty hand
    step_all(&mut [actor, peer]).await?;

    let initial_xp_level = actor.xp_level;
    assert!(
        initial_xp_level >= 30,
        "{ver} must have >= 30 XP levels before using anvil, got {initial_xp_level}"
    );

    // Aim cleanly at the Mid ANVIL (145)
    let (aim_yaw, aim_pitch) = yaw_pitch_to(
        (actor.x, actor.y, actor.z),
        (
            f64::from(anvil_pos.x) + 0.5,
            f64::from(anvil_pos.y) - 0.6,
            f64::from(anvil_pos.z) + 0.5,
        ),
    );
    actor.yaw = aim_yaw;
    actor.pitch = aim_pitch;
    step_all(&mut [actor, peer]).await?;

    // 1. Right-click Mid ANVIL (145) -> OpenWindow(54, "minecraft:anvil") + 39-slot WindowItems(54)
    //    + WindowProperty(54, 0, 0)
    actor.clear_history();
    actor.window_items.remove(&WINDOW_ID_ANVIL);
    actor
        .inner
        .send_block_placement(anvil_pos, 1, None, 8, 16, 8)
        .await?;
    for _ in 0..8 {
        step_all(&mut [actor, peer]).await?;
        if actor.window_items.contains_key(&WINDOW_ID_ANVIL) {
            break;
        }
    }

    assert!(
        actor.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::OpenWindow {
                window_id: WINDOW_ID_ANVIL,
                window_type,
                ..
            } if window_type == "minecraft:anvil"
        )),
        "{ver} right-clicking Mid ANVIL (145) must send OpenWindow(54, \"minecraft:anvil\"): {:?}",
        actor.open_windows
    );
    let initial_slots = actor
        .window_items
        .get(&WINDOW_ID_ANVIL)
        .unwrap_or_else(|| panic!("{ver} must receive WindowItems(54) for anvil"));
    assert_eq!(
        initial_slots.len(),
        39,
        "{ver} anvil WindowItems(54) must have 39 slots (3 top + 36 player inv)"
    );
    assert_eq!(
        initial_slots
            .get(5)
            .and_then(|s| s.as_ref())
            .map(|it| (it.item_id, it.damage)),
        Some((ITEM_DIAMOND_SWORD, 500)),
        "{ver} damaged Diamond Sword (damage=500) must round-trip in WindowItems(54) slot 5"
    );
    assert!(
        actor
            .window_properties
            .contains(&(WINDOW_ID_ANVIL, 0, 0)),
        "{ver} opening anvil must send WindowProperty(54, 0, 0), got {:?}",
        actor.window_properties
    );

    // 2A. Combine: place two Sharpness I Diamond Swords (window slots 3 & 4) into slot 0 & slot 1.
    let mut action_no: i16 = 1;
    actor.clear_history();
    for (src_slot, dst_slot) in [(3i16, 0i16), (4i16, 1i16)] {
        actor
            .inner
            .send_click_window(WINDOW_ID_ANVIL, src_slot, 0, action_no, 0, None)
            .await?;
        action_no += 1;
        actor
            .inner
            .send_click_window(WINDOW_ID_ANVIL, dst_slot, 0, action_no, 0, None)
            .await?;
        action_no += 1;
    }
    for _ in 0..6 {
        step_all(&mut [actor, peer]).await?;
    }

    let combine_preview = actor
        .history
        .iter()
        .rev()
        .find_map(|d| match &d.packet {
            PlayClientbound::SetSlot {
                window_id,
                slot: 2,
                item: Some(it),
            } if *window_id == WINDOW_ID_ANVIL as i8 => Some(it.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("{ver} placing two Sharpness I swords into slot 0 & slot 1 must preview SetSlot(54, 2)")
        });
    assert_eq!(
        combine_preview.item_id, ITEM_DIAMOND_SWORD,
        "{ver} combine preview must be a Diamond Sword"
    );
    assert!(
        combine_preview.enchants().contains(&(ENCH_SHARPNESS, 2)),
        "{ver} combine preview must contain Sharpness II (16, 2), got {:?}",
        combine_preview.enchants()
    );
    let combine_cost = actor
        .window_properties
        .iter()
        .rev()
        .find_map(|&(wid, prop, val)| (wid == WINDOW_ID_ANVIL && prop == 0).then_some(val))
        .unwrap_or_else(|| {
            panic!(
                "{ver} missing WindowProperty(54, 0, cost) after placing two Sharpness I swords: {:?}",
                actor.window_properties
            )
        });
    assert!(
        combine_cost > 0,
        "{ver} combine WindowProperty(54, 0) cost must be > 0, got {combine_cost}"
    );

    // 2B. Rename: send PlayServerbound::RenameItem { name: "§cSky Blade" } ->
    //     WindowProperty(54, 0) increments by +1 and SetSlot(54, 2) carries sanitized name (with `§` stripped!).
    actor.clear_history();
    actor.inner.send_rename_item("§cSky Blade").await?;
    for _ in 0..5 {
        step_all(&mut [actor, peer]).await?;
    }

    let renamed_cost = actor
        .window_properties
        .iter()
        .rev()
        .find_map(|&(wid, prop, val)| (wid == WINDOW_ID_ANVIL && prop == 0).then_some(val))
        .unwrap_or_else(|| {
            panic!(
                "{ver} missing WindowProperty(54, 0) after RenameItem: {:?}",
                actor.window_properties
            )
        });
    assert_eq!(
        renamed_cost,
        combine_cost + 1,
        "{ver} RenameItem must increment WindowProperty(54, 0) by +1 ({combine_cost} -> {}), got {renamed_cost}",
        combine_cost + 1
    );
    let renamed_preview = actor
        .history
        .iter()
        .rev()
        .find_map(|d| match &d.packet {
            PlayClientbound::SetSlot {
                window_id,
                slot: 2,
                item: Some(it),
            } if *window_id == WINDOW_ID_ANVIL as i8 => Some(it.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{ver} RenameItem must emit updated SetSlot(54, 2) preview"));
    assert_eq!(renamed_preview.item_id, ITEM_DIAMOND_SWORD);
    assert!(
        renamed_preview.enchants().contains(&(ENCH_SHARPNESS, 2)),
        "{ver} renamed preview must retain Sharpness II, got {:?}",
        renamed_preview.enchants()
    );
    let expected_wire_name = if ver.uses_data_components() {
        // 1.20.5+ custom_name component sets explicit default white (`color: "white"`)
        // via `from_legacy_item_str(..., true)`, which `decode_slot` reverses as `§f`.
        "§fcSky Blade"
    } else {
        "cSky Blade"
    };
    let preview_name = renamed_preview
        .display_name()
        .unwrap_or_else(|| panic!("{ver} renamed SetSlot(54, 2) preview must carry display_name"));
    assert!(
        !preview_name.contains("§c"),
        "{ver} sanitized anvil preview name must strip injected '§c' formatting, got {preview_name:?}"
    );
    assert_eq!(
        preview_name, expected_wire_name,
        "{ver} sanitized anvil preview name mismatch (expected {expected_wire_name:?}, got {preview_name:?})"
    );

    // 2C. Click slot 2 (`mode = 0`) to take result -> verify Sharpness II renamed sword received,
    //     both slot 0 & slot 1 consumed, XP deducted via SetExperience, anvil use sound received,
    //     and WindowProperty(54, 0, 0) cleared!
    let xp_before_combine = actor.xp_level;
    actor.clear_history();
    actor
        .inner
        .send_click_window(WINDOW_ID_ANVIL, 2, 0, action_no, 0, None)
        .await?;
    action_no += 1;
    for _ in 0..5 {
        step_all(&mut [actor, peer]).await?;
    }

    let taken_sword = actor
        .cursor_item
        .clone()
        .unwrap_or_else(|| panic!("{ver} clicking anvil slot 2 must place result sword onto cursor"));
    assert_eq!(taken_sword.item_id, ITEM_DIAMOND_SWORD);
    assert!(
        taken_sword.enchants().contains(&(ENCH_SHARPNESS, 2)),
        "{ver} taken sword must have Sharpness II, got {:?}",
        taken_sword.enchants()
    );
    let taken_name = taken_sword
        .display_name()
        .unwrap_or_else(|| panic!("{ver} taken sword must preserve sanitized display_name"));
    assert!(
        !taken_name.contains("§c") && taken_name == expected_wire_name,
        "{ver} taken sword display_name mismatch: expected {expected_wire_name:?}, got {taken_name:?}"
    );
    assert!(
        actor.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::SetSlot {
                window_id,
                slot: 0,
                item: None,
            } if window_id == WINDOW_ID_ANVIL as i8
        )),
        "{ver} taking slot 2 must emit SetSlot(54, 0, None)"
    );
    assert!(
        actor.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::SetSlot {
                window_id,
                slot: 1,
                item: None,
            } if window_id == WINDOW_ID_ANVIL as i8
        )),
        "{ver} taking slot 2 must emit SetSlot(54, 1, None)"
    );
    let slots_after_combine = actor
        .window_items
        .get(&WINDOW_ID_ANVIL)
        .expect("WindowItems(54) present after combine");
    assert_eq!(slots_after_combine[0], None, "{ver} slot 0 must be consumed");
    assert_eq!(slots_after_combine[1], None, "{ver} slot 1 must be consumed");
    assert_eq!(slots_after_combine[2], None, "{ver} slot 2 must be cleared");

    let expected_xp_after_combine = xp_before_combine - i32::from(renamed_cost);
    assert!(
        actor.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::SetExperience { level, .. } if level == expected_xp_after_combine
        )),
        "{ver} taking anvil result must emit SetExperience({xp_before_combine} -> {expected_xp_after_combine}); current={}",
        actor.xp_level
    );
    assert_eq!(
        actor.xp_level, expected_xp_after_combine,
        "{ver} tracked XP level must reflect anvil cost deduction"
    );
    assert!(
        actor.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name == anvil_sound
        )),
        "{ver} taking anvil result must emit SoundEffect({anvil_sound:?})"
    );
    assert!(
        actor.window_properties.contains(&(WINDOW_ID_ANVIL, 0, 0)),
        "{ver} taking anvil result must clear WindowProperty(54, 0, 0), got {:?}",
        actor.window_properties
    );
    assert_eq!(
        handle.get_block_in(arena_world, anvil_pos).block_id(),
        BLOCK_ANVIL,
        "{ver} Mid ANVIL (145) block must remain intact after use"
    );

    // Deposit the taken Sharpness II sword from cursor into window slot 3 (`inv 9`) so cursor is empty.
    actor
        .inner
        .send_click_window(WINDOW_ID_ANVIL, 3, 0, action_no, 0, None)
        .await?;
    action_no += 1;
    for _ in 0..4 {
        step_all(&mut [actor, peer]).await?;
    }
    assert_eq!(
        actor.cursor_item, None,
        "{ver} cursor must be empty after placing combined sword into slot 3"
    );

    // 3. Material Repair + Lossless Return:
    //    Put damaged Diamond Sword (`damage = 500`, window slot 5) in slot 0 and
    //    `5x Diamond (264)` (window slot 6) in slot 1 -> verify repaired `damage == 0` preview,
    //    shift-click (`mode = 1`) slot 2 -> confirm only 2 Diamonds consumed (leaving 3x Diamond in slot 1)
    //    -> send CloseWindow(54) -> confirm 3x Diamond returned cleanly with ZERO dupes!
    actor.clear_history();
    for (src_slot, dst_slot) in [(5i16, 0i16), (6i16, 1i16)] {
        actor
            .inner
            .send_click_window(WINDOW_ID_ANVIL, src_slot, 0, action_no, 0, None)
            .await?;
        action_no += 1;
        actor
            .inner
            .send_click_window(WINDOW_ID_ANVIL, dst_slot, 0, action_no, 0, None)
            .await?;
        action_no += 1;
    }
    for _ in 0..6 {
        step_all(&mut [actor, peer]).await?;
    }

    let repair_preview = actor
        .history
        .iter()
        .rev()
        .find_map(|d| match &d.packet {
            PlayClientbound::SetSlot {
                window_id,
                slot: 2,
                item: Some(it),
            } if *window_id == WINDOW_ID_ANVIL as i8 => Some(it.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("{ver} placing damaged sword + 5x Diamond must preview repaired SetSlot(54, 2)")
        });
    assert_eq!(repair_preview.item_id, ITEM_DIAMOND_SWORD);
    assert_eq!(
        repair_preview.damage, 0,
        "{ver} material repair preview for damage=500 + 5x Diamond must be fully repaired (damage == 0)"
    );
    let repair_cost = actor
        .window_properties
        .iter()
        .rev()
        .find_map(|&(wid, prop, val)| (wid == WINDOW_ID_ANVIL && prop == 0).then_some(val))
        .expect("WindowProperty(54, 0) for material repair");
    assert_eq!(
        repair_cost, 2,
        "{ver} repairing damage=500 Diamond Sword (390/diamond) must cost 2 XP levels"
    );

    // Take repaired sword via shift-click (`mode = 1`) on slot 2!
    let xp_before_repair = actor.xp_level;
    actor.clear_history();
    actor
        .inner
        .send_click_window(WINDOW_ID_ANVIL, 2, 0, action_no, 1, None)
        .await?;
    for _ in 0..5 {
        step_all(&mut [actor, peer]).await?;
    }

    assert!(
        actor.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SetSlot {
                window_id,
                slot: 1,
                item: Some(rem),
            } if *window_id == WINDOW_ID_ANVIL as i8
                && rem.item_id == ITEM_DIAMOND
                && rem.count == 3
        )),
        "{ver} shift-click repair must consume only 2 Diamonds and emit SetSlot(54, 1, 3x Diamond)"
    );
    let slots_after_repair = actor
        .window_items
        .get(&WINDOW_ID_ANVIL)
        .expect("WindowItems(54) present after repair");
    assert_eq!(
        slots_after_repair[0], None,
        "{ver} damaged sword in slot 0 must be consumed on repair"
    );
    assert_eq!(
        slots_after_repair[1]
            .as_ref()
            .map(|it| (it.item_id, it.count)),
        Some((ITEM_DIAMOND, 3)),
        "{ver} anvil slot 1 must hold exactly 3x Diamond remaining after 2-diamond repair"
    );
    assert_eq!(
        slots_after_repair[2], None,
        "{ver} anvil output slot 2 must be cleared after shift-click repair"
    );
    assert_eq!(
        actor.xp_level,
        xp_before_repair - 2,
        "{ver} shift-click repair must deduct 2 XP levels"
    );
    assert!(
        actor.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name == anvil_sound
        )),
        "{ver} shift-click repair must emit SoundEffect({anvil_sound:?})"
    );
    assert!(
        actor.window_properties.contains(&(WINDOW_ID_ANVIL, 0, 0)),
        "{ver} shift-click repair must clear WindowProperty(54, 0, 0)"
    );

    // CloseWindow(54) -> remaining 3x Diamonds returned cleanly to player inventory with ZERO dupes!
    actor.clear_history();
    actor.inner.send_close_window(WINDOW_ID_ANVIL).await?;
    for _ in 0..4 {
        step_all(&mut [actor, peer]).await?;
    }

    assert_eq!(
        count_player_item(handle, actor.uuid, ITEM_DIAMOND),
        3,
        "{ver} server inventory must contain exactly 3x Diamond after CloseWindow(54) (zero dupes)"
    );
    let client_diamonds: i32 = (9..45)
        .filter_map(|s| actor.slots.get(&(s as i16)).and_then(|o| o.as_ref()))
        .filter(|it| it.item_id == ITEM_DIAMOND)
        .map(|it| i32::from(it.count))
        .sum();
    assert_eq!(
        client_diamonds, 3,
        "{ver} client WindowItems(0) must contain exactly 3x Diamond after CloseWindow(54)"
    );

    assert_eq!(
        count_player_item(handle, actor.uuid, ITEM_DIAMOND_SWORD),
        2,
        "{ver} server inventory must contain exactly 2 Diamond Swords (1 combined + 1 repaired, zero dupes)"
    );
    let server_swords: Vec<ItemStack> = (9..45)
        .filter_map(|s| handle.get_player_slot(actor.uuid, s))
        .filter(|it| it.item_id == ITEM_DIAMOND_SWORD)
        .collect();
    assert!(
        server_swords.iter().any(|s| {
            s.enchants().contains(&(ENCH_SHARPNESS, 2))
                && s.display_name().as_deref() == Some("cSky Blade")
        }),
        "{ver} server inventory must contain the Sharpness II 'cSky Blade' sword (zero '§'): {server_swords:?}"
    );
    assert!(
        server_swords
            .iter()
            .any(|s| s.damage == 0 && s.enchants().is_empty() && s.display_name().is_none()),
        "{ver} server inventory must contain the repaired damage=0 Diamond Sword: {server_swords:?}"
    );

    let client_swords: Vec<&ItemStack> = (9..45)
        .filter_map(|s| actor.slots.get(&(s as i16)).and_then(|o| o.as_ref()))
        .filter(|it| it.item_id == ITEM_DIAMOND_SWORD)
        .collect();
    assert_eq!(
        client_swords.len(),
        2,
        "{ver} client WindowItems(0) must contain exactly 2 Diamond Swords"
    );
    assert!(
        client_swords.iter().any(|s| {
            s.enchants().contains(&(ENCH_SHARPNESS, 2))
                && s.display_name().as_deref() == Some(expected_wire_name)
        }),
        "{ver} client WindowItems(0) must carry Sharpness II {expected_wire_name:?} sword over the wire"
    );
    assert!(
        client_swords
            .iter()
            .any(|s| s.damage == 0 && s.enchants().is_empty()),
        "{ver} client WindowItems(0) must carry repaired damage=0 Diamond Sword over the wire"
    );
    assert_eq!(
        actor.cursor_item, None,
        "{ver} cursor must remain empty after CloseWindow(54)"
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skywars_anvil_combine_repair_and_rename_multiversion() -> anyhow::Result<()> {
    let env = prepare_skywars_env(ServerLanguage::Zh, 10, 1, 1, 1)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir, ServerLanguage::Zh);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let sw_plugin = SkywarsPlugin::with_paths(env.skywars_toml.clone(), env.skywars_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(sw_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut pa =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V1_8_9, "SwAnv18").await?;
    let mut pb =
        SwClient::connect(addr, Arc::clone(&handle), ProtocolVersion::V26_4_1, "SwAnv26").await?;
    server.add_op_and_persist(pa.uuid, Some("SwAnv18".to_string()));

    for _ in 0..3 {
        step_all(&mut [&mut pa, &mut pb]).await?;
    }

    // 1. Join Solo Normal (`1.8.9` + `26.4.1`), `/sw forcestart` -> shatter cages cleanly!
    pa.inner.send_command("sw join normal").await?;
    let arena_world = wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w.is_some_and(|n| n.starts_with("skywars_")),
        40,
    )
    .await?;
    pb.inner.send_command("sw join normal").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some(arena_world.as_str()),
        40,
    )
    .await?;

    pa.inner.send_command("sw forcestart").await?;
    for _ in 0..35 {
        step_all(&mut [&mut pa, &mut pb]).await?;
        if handle.get_player(pa.uuid).map(|p| p.gamemode) == Some(GameMode::Survival)
            && (pa.y - 66.0).abs() < 0.05
            && (pb.y - 66.0).abs() < 0.05
            && pa.on_ground
            && pb.on_ground
        {
            break;
        }
    }
    assert!(
        (pa.y - 66.0).abs() < 0.05 && pa.on_ground && (pb.y - 66.0).abs() < 0.05 && pb.on_ground,
        "Both players must land on y=66.0 island decks after cage shatter"
    );
    ac.assert_zero_fp("anvil test cage shatter and island drop");

    // 2. Locate Mid ANVIL (145) on the active arena world & position both players on open walkable
    //    terrace positions North & South of the anvil (clear of East/West Mid chests at x=±3).
    let anvil_pos = find_mid_anvil(&handle, &arena_world);
    assert_eq!(
        handle.get_block_in(&arena_world, anvil_pos).block_id(),
        BLOCK_ANVIL,
        "Mid ANVIL (145) must exist at {anvil_pos:?}"
    );
    let floor_y = f64::from(anvil_pos.y);
    let stand_x = f64::from(anvil_pos.x) + 0.5;
    let pa_start_z = f64::from(anvil_pos.z) + 3.5;
    let pa_reach_z = f64::from(anvil_pos.z) + 1.5;
    let pb_start_z = f64::from(anvil_pos.z) - 3.5;
    let pb_reach_z = f64::from(anvil_pos.z) - 1.5;

    handle.anticheat_exempt_ticks(pa.uuid, 20);
    handle.anticheat_exempt_ticks(pb.uuid, 20);
    handle.teleport_player(
        pa.uuid,
        Location::new(stand_x, floor_y, pa_start_z, 180.0, 0.0, true),
    )?;
    handle.teleport_player(
        pb.uuid,
        Location::new(stand_x, floor_y, pb_start_z, 0.0, 0.0, true),
    )?;
    for _ in 0..8 {
        step_all(&mut [&mut pa, &mut pb]).await?;
        if !pa.needs_tp_echo
            && !pb.needs_tp_echo
            && (pa.z - pa_start_z).abs() < 0.25
            && (pb.z - pb_start_z).abs() < 0.25
        {
            break;
        }
    }
    walk_client_to(&mut pa, &mut [&mut pb], stand_x, pa_reach_z, 0.35, 40).await?;
    walk_client_to(&mut pb, &mut [&mut pa], stand_x, pb_reach_z, 0.35, 40).await?;

    // 3A. Run complete Mid Anvil workflow on `1.8.9` (`pa`)
    verify_mid_anvil_flow(&handle, &arena_world, anvil_pos, &mut pa, &mut pb).await?;
    // 3B. Run complete Mid Anvil workflow on `26.4.1` (`pb`)
    verify_mid_anvil_flow(&handle, &arena_world, anvil_pos, &mut pb, &mut pa).await?;

    // 4. Cleanly conclude match and verify 0 AC false positives across the entire test!
    pb.inner.send_command("sw leave").await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        1,
        |w| w == Some("skywars_lobby"),
        40,
    )
    .await?;
    wait_for_world(
        &handle,
        &mut [&mut pa, &mut pb],
        0,
        |w| w == Some("skywars_lobby"),
        60,
    )
    .await?;

    ac.assert_zero_fp("skywars_anvil_combine_repair_and_rename_multiversion");

    pa.disconnect().await?;
    pb.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
