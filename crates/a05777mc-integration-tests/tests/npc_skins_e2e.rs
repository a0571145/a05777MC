//! Multi-version (1.8.9, 1.20.4, 1.21.4, 26.4.1) live-TCP E2E tests verifying that
//! all Lobby NPCs and all BedWars in-game Item Shop / Team Upgrades NPCs deliver exact
//! Mojang-signed `textures` properties (`value` + `signature`) without cluttering the
//! modern (`>= 1.19.3`) Tab list, while keeping Shop and Team Upgrades NPC interactions intact.

use anyhow::{bail, Context};
use a05777mc_bedwars::shop::{SHOP_WINDOW_ID, UPGRADES_WINDOW_ID};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, ArenaState, BedwarsApi, LocConfig};
use a05777mc_integration_tests::{DecodedClientbound, MockMcClient};
use a05777mc_lobby::LobbyPlugin;
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{PlayClientbound, PlayerListAction, PlayerListAddEntry, UseEntityAction};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{offline_uuid, EntityId, Location, ProfileProperty, ServerConfig, Slot};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

struct ExpectedSkin {
    owner: &'static str,
    value: &'static str,
    signature: &'static str,
}

const SKIN_A05777: ExpectedSkin = ExpectedSkin {
    owner: "a05777",
    value: "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMjI5NiwKICAicHJvZmlsZUlkIiA6ICI0YTI0MjJhNGQ0YjY0ZWUxYmU0NTU0ZDBkMjRiYWM5OSIsCiAgInByb2ZpbGVOYW1lIiA6ICJhMDU3NzciLAogICJzaWduYXR1cmVSZXF1aXJlZCIgOiB0cnVlLAogICJ0ZXh0dXJlcyIgOiB7CiAgICAiU0tJTiIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvZDUzZjhhYWQ3MjRkN2I1OTI1NTJmZTliNzNkNWIwN2UwY2IxNWEwODg3MmU4Njg4MWIxOTEwMDA5ZGY0ZTgxIiwKICAgICAgIm1ldGFkYXRhIiA6IHsKICAgICAgICAibW9kZWwiIDogInNsaW0iCiAgICAgIH0KICAgIH0sCiAgICAiQ0FQRSIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvN2M0MThkZmJkMzc0MTJhNTVlOWYxNDI1Yzk4MDdhNTkxYWQxMGNmNzFiMWVkYjU3NmE1ODdiZTkxMTRjMjc3ZiIKICAgIH0KICB9Cn0=",
    signature: "GM2FdhEg/fY0+nU3S5Ud+Dt18uQUb/ZrVTn5d6v0nYXey2pB6j9hhoK7+LksfR2GGlpp8EAbA3yAxGoiL3wXVNlAha3BAN3An/VbIxBxDG+oGv3OSnyyhKpkBrTuch8YIMiBailvjqEDFtnO10W1QHvADfSqkPo/nWtK/eQ/By5JNX8s9HwPaK6/XI5LXiCzw+x9T5fxO9t/E3nqtAx+efQcgj4PZGQwyEmOA4HM7vovNMQK9ve0fmZF6UmIB3so+x/YzaF4gC3fEozU2FaBqVehay9aPQ4Zgm3caB/VRX6CaHc82equhWodRYJO/gpTfhiXjttXfcfV62BZThkXnp8go7xDXQdlacF9ruO43W3UFwYE3R3hwR5GiPqHwIF5AqSYT/aM+DUs8dDopE3hT7wDknkAFagqIsqW2S0zlkq70yQydoTmtIg8W6FBkjzbZWRLE55KMRudXMEW5X4HC4Uim4Go9ArXjzJsDmRoxP3/PfLrTEEIrfayPgG8NvJtqYIjyEmtLyzAF156/61ulvd+7uLelU6wOzDm727YpKb8gxE5/i5wGGFi868dRo+GPM/lTupSDDsdtbH9eV61Jnh5O35oTcQ94srXdDoRIyHZnCzFlIuUheJA2c6mbdB0HsVOb6qcCq07cdLtqc4faZ8aHorp7KqRiGVQ7zbac+E=",
};

const SKIN_A057: ExpectedSkin = ExpectedSkin {
    owner: "a057",
    value: "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMjY4MSwKICAicHJvZmlsZUlkIiA6ICIxY2UwYThlMmI5NGE0YTM3YjY2MTU2OWMzOGUxM2FhOSIsCiAgInByb2ZpbGVOYW1lIiA6ICJhMDU3IiwKICAic2lnbmF0dXJlUmVxdWlyZWQiIDogdHJ1ZSwKICAidGV4dHVyZXMiIDogewogICAgIlNLSU4iIDogewogICAgICAidXJsIiA6ICJodHRwOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlLzlhMWQ4ZTVmYTViMTZlN2QyMDY4NWM4YWNjODVhMWIwZjUxZjRmN2I4MDc0ODQ5MzdkMGEwMTdlZjhlOTA0ZTQiLAogICAgICAibWV0YWRhdGEiIDogewogICAgICAgICJtb2RlbCIgOiAic2xpbSIKICAgICAgfQogICAgfSwKICAgICJDQVBFIiA6IHsKICAgICAgInVybCIgOiAiaHR0cDovL3RleHR1cmVzLm1pbmVjcmFmdC5uZXQvdGV4dHVyZS8yMzQwYzBlMDNkZDI0YTExYjE1YThiMzNjMmE3ZTllMzJhYmIyMDUxYjI0ODFkMGJhN2RlZmQ2MzVjYTdhOTMzIgogICAgfQogIH0KfQ==",
    signature: "cCo33CNWRfbGji/Tp9TVcSnq5V7MgsnOrBUARjJPGni6JkhLDwdCyvKe1vhNRWrYaFYJkU9CaPyH8/hGYdoXCw+DavpqynBCYQzRvjaBNDHbPqxRgUoRybjRDRql3nHwsDQMcVNneDHby6Iur7f2LUr8SGZjBpu/L0SxwN0Sks/JSqKW+uEAyutIBfSYRuifTUUdmavk+koBwdUjyMopSj2d149IFDLOqyMIlmwIbRTS3xlRoNS0/OEpsNhjxzG+q3mAE4hs41Yjk/LnnxrBB6uRlDq5C7j5FJQPkL3e+X+Pxy6kqWWfpYy7szfiaIafNKkUtxvtEE21ie2WVxsiJuTCVg8wwQHOlVt6F0ZdUaMIgaywdIuwWYnsvIQ9LdjYrVb2Q8stg8fVJu1Iney959Q/h64ZsUQVcOm/hVrqJDliGX10tpMQgrhZjjYEr+CiZJfIe5avpFJTxNy8+IiyW5nSNKTeteQXEf8BkqH8ZYOTli5eAcaWQpkoOolWbHt65/AYKeYUi10CuVeABuFPJUZAh0O9kg/DmrMyY94kqHfCFpvVKtLG99/IPRu11uDJjczAnaoyeCSfd6CQr7QayAu8fDcTJnbLuk9rEhyFb7P9SodKeJSnMkHvwN8jW/5RC9z/NfG/6AKKHs5O72qoj/4a4c0Q2J7RICNyDzF8cqo=",
};

const SKIN_IKEV2: ExpectedSkin = ExpectedSkin {
    owner: "IKEv2",
    value: "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMzEwOSwKICAicHJvZmlsZUlkIiA6ICI0ZTUxOGY0Nzk2Zjg0ZWJkYmQxZjQ4NjMwNDAwNTVmYyIsCiAgInByb2ZpbGVOYW1lIiA6ICJJS0V2MiIsCiAgInNpZ25hdHVyZVJlcXVpcmVkIiA6IHRydWUsCiAgInRleHR1cmVzIiA6IHsKICAgICJTS0lOIiA6IHsKICAgICAgInVybCIgOiAiaHR0cDovL3RleHR1cmVzLm1pbmVjcmFmdC5uZXQvdGV4dHVyZS80MTM2MjU5NDIxZDMyMzc2Nzk1MGMyYTk1YzA5ODQ5MGQ0OTFmMTg3ZTQ1YzNiOGJmNTdhOTRlNzRmYjlhMmYyIiwKICAgICAgIm1ldGFkYXRhIiA6IHsKICAgICAgICAibW9kZWwiIDogInNsaW0iCiAgICAgIH0KICAgIH0sCiAgICAiQ0FQRSIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvMjhkZTRhODE2ODhhZDE4YjQ5ZTczNWEyNzNlMDg2YzE4ZjFlMzk2Njk1NjEyM2NjYjU3NDAzNGMwNmY1ZDMzNiIKICAgIH0KICB9Cn0=",
    signature: "pwXhA8SWT67rE0MYgn4GXptf3l10UswvDZ9FIs5LwHQNMfa1TQ7/PAIX4AaiGFw9DaLOX0ElQflr8EYjPqxNwQ0UfBMfJhZdKSiXmxye7XnOa4RM06sBcGQrIlNtBKMzAaZTjTmnqUILaToIEZUuW91gaJBiIERSwvRsRFhtcp0UsnyhQDmG8+MBvrJ/CKvispZB4921jGhgkoNQMffcnqiDOg6N66+pRaf7OMoZ733gflmRXE3q4gAPgNLEP1KHg6pLLYNQfI6srsfZOFvmyGFunKbgyBgsf7A2UvvJ6H6sbUpUNph5DI9QXsrw2/vVSZSBRxhZa++xLONsyjSJcOSlkidqfx9siZWR+kP/o7Bp1lR6DFDEKgfSt+Lf1jwccu6huWq/gHY6Qv5wLVzMoeL/Vh/RvesWJQwtmmN7I4xt1j3BAWUgnYsPEH6dIHMQeY3vIaPl9AUGI5eGypNDcxC9xyAcL8iPqRfO9sVyZ82Ndp2/6bo0iXhLskFdD+qP5XZQdi1FeTwZusV8CEp9cBFd1h1LrKsPMP+2Ss+sCTNBkMuq8fF1Y7fdJTe+wvZlBqE3mUUCKc1lm1vJ2t/TlSwLs2Fg70VITIoEY7P4yV95b4pqIyV5NzEBxFW4ARjzajyaG9jYcNFakNapdM7ft2gtXX0WhvMt48xpPEt/CaE=",
};

const SKIN_KULOMI: ExpectedSkin = ExpectedSkin {
    owner: "Kulomi_",
    value: "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMzUxMCwKICAicHJvZmlsZUlkIiA6ICIzZDA0ZDI5M2I2MDI0ZWE0OGM5ZGY1YzFhYjlmODgwYiIsCiAgInByb2ZpbGVOYW1lIiA6ICJLdWxvbWlfIiwKICAic2lnbmF0dXJlUmVxdWlyZWQiIDogdHJ1ZSwKICAidGV4dHVyZXMiIDogewogICAgIlNLSU4iIDogewogICAgICAidXJsIiA6ICJodHRwOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlLzU3Y2M1MWEzMDE3YmZhNmJmYjViYjYwNDRkNGU4M2QyMjNmYjgwODkyM2EwYjk0NGRmZmFlNjAyZjgxMDQzMGIiLAogICAgICAibWV0YWRhdGEiIDogewogICAgICAgICJtb2RlbCIgOiAic2xpbSIKICAgICAgfQogICAgfSwKICAgICJDQVBFIiA6IHsKICAgICAgInVybCIgOiAiaHR0cDovL3RleHR1cmVzLm1pbmVjcmFmdC5uZXQvdGV4dHVyZS8yOGRlNGE4MTY4OGFkMThiNDllNzM1YTI3M2UwODZjMThmMWUzOTY2OTU2MTIzY2NiNTc0MDM0YzA2ZjVkMzM2IgogICAgfQogIH0KfQ==",
    signature: "db+V5Npi/IAn6jMIus3b+SINKRDsuIaI7YppdzrvXLHYBm2Ycwt3HoSzSqeFM00zyxIXhbp9qJyMMFOWeU/sFb0FzI8tbGNxpGyJ0710uLqJYEuIC14EN3vOSdjcm1O+K3yLkAnJ3SwvCa68WkHWh+YUbTcfIixPWlMQzOFbLuQgw2DbnV8+D7zhWSfYLsN8XPP/n5W1PuEdXftsnPB0qhm5ZrXRZTsDpHnv/DJP1mJpUsd/by4gJJn6Vqchm7qqWtffTs3YYhVeuvkHj0RuHakm0FvnlahGYCAjho1KECHoMehNnJ9iwqYtfroU+RyxzFCM3WRyDfeRSxGNyjPTF9r4Rq9J8UWu3MyAt/JP1pAbJun6PCw7ZNYi2XUBpJoTkBvgPuie0XuWQMeGuyhj2WpwtziWb9GwC6T78WOgD1QPFoGbIKQqLY4DuSo5teuFSa131qGgc0aeOTJbmDHE2i6LkQg92p+/3dTuPrq0osmh+oMxvGek05syBWD2CWZCu35+qbfdC++8lfGlQlNAOaQzIu0JwEM88vmTodxsSt1pBb9m3HLrXmZGcqd1MHcXdWnxJmX0ps0yP0rL1EB0EgRyX4LXfyjAMHWeZRJ/9lzyyN9hp/0+KoeD6cibCplp2JBWGP2ufrH7BVXuiR2RDhKLC4g9OMzW/PspGm2u11I=",
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct NpcSkinTestEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_test_env(include_bedwars: bool) -> anyhow::Result<NpcSkinTestEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let plugins_dir = root.join("plugins");
    std::fs::create_dir_all(&plugins_dir)?;

    // Preserve the exact real `config/lobby.toml`, rewriting only `world_dir` to the absolute map path.
    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let abs_lobby_world = repo.join("maps/bw_lobby").display().to_string();
    let rewritten_lobby = lobby_raw.replace(
        "world_dir = \"maps/bw_lobby\"",
        &format!("world_dir = \"{abs_lobby_world}\""),
    );
    if !rewritten_lobby.contains(&abs_lobby_world) {
        bail!("failed to rewrite world_dir in config/lobby.toml");
    }
    let lobby_toml = root.join("lobby.toml");
    std::fs::write(&lobby_toml, rewritten_lobby)?;

    if include_bedwars {
        let bw_dir = root.join("config/bedwars");
        let arenas_dir = bw_dir.join("arenas");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&arenas_dir)?;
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

        let sunspire_raw =
            std::fs::read_to_string(repo.join("config/bedwars/arenas/sunspire.toml"))?;
        let abs_sunspire = repo.join("maps/arenas/sunspire").display().to_string();
        let rewritten_sunspire = sunspire_raw.replace(
            "world_dir = \"maps/arenas/sunspire\"",
            &format!("world_dir = \"{abs_sunspire}\""),
        );
        std::fs::write(arenas_dir.join("sunspire.toml"), rewritten_sunspire)?;
    }

    Ok(NpcSkinTestEnv {
        _temp: temp,
        root,
        lobby_toml,
        plugins_dir,
    })
}

fn base_server_config(plugins_dir: &Path, view_distance: u8) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = view_distance;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat.enabled = false;
    cfg
}

#[derive(Clone, Debug)]
struct ObservedAddPlayer {
    entry: PlayerListAddEntry,
    listed: Option<bool>,
}

#[derive(Clone, Debug)]
struct ObservedSpawnPlayer {
    entity_id: EntityId,
    uuid: Uuid,
    x: f64,
    y: f64,
    z: f64,
}

fn collect_add_players(pkts: &[DecodedClientbound]) -> HashMap<Uuid, ObservedAddPlayer> {
    let mut by_uuid: HashMap<Uuid, ObservedAddPlayer> = HashMap::new();
    for d in pkts {
        if let PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) = &d.packet {
            for entry in entries {
                let listed = d.player_list_listed.as_ref().and_then(|pairs| {
                    pairs
                        .iter()
                        .find(|(u, _)| *u == entry.profile.uuid)
                        .map(|(_, l)| *l)
                });
                if !entry.profile.name.is_empty() {
                    by_uuid.insert(
                        entry.profile.uuid,
                        ObservedAddPlayer {
                            entry: entry.clone(),
                            listed,
                        },
                    );
                } else if let Some(l) = listed {
                    if let Some(existing) = by_uuid.get_mut(&entry.profile.uuid) {
                        existing.listed = Some(l);
                    }
                }
            }
        }
    }
    by_uuid
}

fn collect_spawn_players(pkts: &[DecodedClientbound]) -> Vec<ObservedSpawnPlayer> {
    let mut out = Vec::new();
    for d in pkts {
        if let PlayClientbound::SpawnPlayer {
            entity_id,
            player_uuid,
            x,
            y,
            z,
            ..
        } = &d.packet
        {
            out.push(ObservedSpawnPlayer {
                entity_id: *entity_id,
                uuid: *player_uuid,
                x: f64::from(*x) / 32.0,
                y: f64::from(*y) / 32.0,
                z: f64::from(*z) / 32.0,
            });
        }
    }
    out
}

fn matches_loc(spawn: &ObservedSpawnPlayer, loc: &LocConfig) -> bool {
    (spawn.x - loc.x).abs() < 0.2 && (spawn.y - loc.y).abs() < 0.2 && (spawn.z - loc.z).abs() < 0.2
}

fn look_angles_toward(from: &LocConfig, to: &LocConfig) -> (f32, f32) {
    let dx = to.x - from.x;
    let dy = (to.y + 1.4) - (from.y + 1.62);
    let dz = to.z - from.z;
    let horiz = (dx * dx + dz * dz).sqrt();
    let yaw = (-dx).atan2(dz).to_degrees() as f32;
    let pitch = (-dy).atan2(horiz).to_degrees() as f32;
    (yaw, pitch)
}

fn collect_removed_uuids(pkts: &[DecodedClientbound]) -> HashSet<Uuid> {
    let mut removed = HashSet::new();
    for d in pkts {
        if let PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids)) = &d.packet {
            removed.extend(uuids.iter().copied());
        }
    }
    removed
}

fn collect_destroyed_eids(pkts: &[DecodedClientbound]) -> HashSet<EntityId> {
    let mut destroyed = HashSet::new();
    for d in pkts {
        if let PlayClientbound::DestroyEntities { entity_ids } = &d.packet {
            destroyed.extend(entity_ids.iter().copied());
        }
    }
    destroyed
}

fn assert_npc_signed_skin(
    ctx: &str,
    ver: ProtocolVersion,
    eid: EntityId,
    expected_uuid: Uuid,
    observed: &ObservedAddPlayer,
    expected: &ExpectedSkin,
) {
    assert_eq!(
        observed.entry.profile.uuid, expected_uuid,
        "{ctx} ({ver}): AddPlayer UUID mismatch"
    );
    let expected_profile_name = format!("NPC_{}", eid.0);
    assert_eq!(
        observed.entry.profile.name, expected_profile_name,
        "{ctx} ({ver}): expected profile name '{expected_profile_name}'"
    );
    if ver.uses_player_info_update() {
        assert_eq!(
            observed.listed,
            Some(false),
            "{ctx} ({ver}): expected listed == false in PlayerInfoUpdate for {expected_profile_name}"
        );
    }

    let texture_props: Vec<&ProfileProperty> = observed
        .entry
        .profile
        .properties
        .iter()
        .filter(|p| p.name == "textures")
        .collect();
    assert_eq!(
        texture_props.len(),
        1,
        "{ctx} ({ver}): expected exactly 1 'textures' property for skin '{}' on {expected_profile_name}, got {:?}",
        expected.owner,
        observed.entry.profile.properties
    );
    let prop = texture_props[0];
    assert_eq!(
        prop.value, expected.value,
        "{ctx} ({ver}): 'textures' value mismatch for skin '{}' on {expected_profile_name}",
        expected.owner
    );
    assert_eq!(
        prop.signature.as_deref(),
        Some(expected.signature),
        "{ctx} ({ver}): 'textures' Mojang signature mismatch for skin '{}' on {expected_profile_name}",
        expected.owner
    );
}

fn collect_entity_properties(
    pkts: &[DecodedClientbound],
    target_eid: EntityId,
) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for d in pkts {
        if let PlayClientbound::EntityProperties {
            entity_id,
            properties,
        } = &d.packet
        {
            if *entity_id == target_eid {
                for prop in properties {
                    out.push((prop.key.clone(), prop.value));
                }
            }
        }
    }
    out
}

async fn login_wait_lobby_npcs(
    addr: SocketAddr,
    ver: ProtocolVersion,
    name: &str,
    expected_npc_eids: &HashSet<EntityId>,
) -> anyhow::Result<(MockMcClient, Vec<DecodedClientbound>)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let mut saw_header = false;
    let mut saw_statue_chunk = false;
    let mut seen_npcs: HashSet<EntityId> = HashSet::new();

    let (trigger, mut all) = client
        .recv_until_with_meta(Duration::from_secs(6), true, |d| {
            match &d.packet {
                PlayClientbound::PlayerListHeaderAndFooter { .. } => {
                    saw_header = true;
                }
                PlayClientbound::ChunkData {
                    chunk_x: 0,
                    chunk_z: 4,
                    ..
                } => {
                    saw_statue_chunk = true;
                }
                PlayClientbound::SpawnPlayer { entity_id, .. }
                    if expected_npc_eids.contains(entity_id) =>
                {
                    seen_npcs.insert(*entity_id);
                }
                _ => {}
            }
            (saw_header && saw_statue_chunk && seen_npcs.len() == expected_npc_eids.len())
                .then(|| d.clone())
        })
        .await
        .with_context(|| {
            format!(
                "{name} ({ver}): timed out waiting for lobby join + {} NPCs (header={saw_header}, statue_chunk={saw_statue_chunk}, saw {}/{})",
                expected_npc_eids.len(),
                seen_npcs.len(),
                expected_npc_eids.len()
            )
        })?;
    all.push(trigger);
    all.extend(
        client
            .collect_for_with_meta(Duration::from_millis(180), true)
            .await?,
    );
    Ok((client, all))
}

async fn login_and_drain_lobby(
    addr: SocketAddr,
    ver: ProtocolVersion,
    name: &str,
) -> anyhow::Result<MockMcClient> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let _ = client
        .recv_until_with_meta(Duration::from_secs(5), true, |d| {
            matches!(d.packet, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await
        .with_context(|| format!("{name} ({ver}): waiting for bw_lobby join"))?;
    let _ = client
        .collect_for_with_meta(Duration::from_millis(200), true)
        .await?;
    Ok(client)
}

async fn join_arena_waiting_lobby(
    client: &mut MockMcClient,
    ver: ProtocolVersion,
    name: &str,
    arena_cfg: &ArenaConfig,
) -> anyhow::Result<Vec<DecodedClientbound>> {
    let waiting_y = arena_cfg.waiting_lobby.y;

    client
        .send_command(&format!("bw join {}", arena_cfg.id))
        .await?;

    let (trigger, mut all) = client
        .recv_until_with_meta(Duration::from_secs(6), true, |d| {
            matches!(
                &d.packet,
                PlayClientbound::PlayerPositionAndLook { y, .. }
                    if (*y - waiting_y).abs() < 1.5
            )
            .then(|| d.clone())
        })
        .await
        .with_context(|| {
            format!(
                "{name} ({ver}): waiting for arena '{}' waiting_lobby teleport (y={waiting_y})",
                arena_cfg.id
            )
        })?;
    all.push(trigger);
    all.extend(
        client
            .collect_for_with_meta(Duration::from_millis(200), true)
            .await?,
    );
    Ok(all)
}

async fn collect_team_npcs_for_spawn(
    client: &mut MockMcClient,
    ver: ProtocolVersion,
    name: &str,
    team_cfg: &a05777mc_bedwars_api::TeamArenaConfig,
    existing_pkts: &[DecodedClientbound],
) -> anyhow::Result<Vec<DecodedClientbound>> {
    let mut saw_shop = collect_spawn_players(existing_pkts)
        .iter()
        .any(|s| matches_loc(s, &team_cfg.shop_npc));
    let mut saw_upg = collect_spawn_players(existing_pkts)
        .iter()
        .any(|s| matches_loc(s, &team_cfg.upgrade_npc));
    if saw_shop && saw_upg {
        return Ok(Vec::new());
    }

    let (trigger, mut seen) = client
        .recv_until_with_meta(Duration::from_secs(5), true, |d| {
            if let PlayClientbound::SpawnPlayer {
                entity_id,
                player_uuid,
                x,
                y,
                z,
                ..
            } = &d.packet
            {
                let obs = ObservedSpawnPlayer {
                    entity_id: *entity_id,
                    uuid: *player_uuid,
                    x: f64::from(*x) / 32.0,
                    y: f64::from(*y) / 32.0,
                    z: f64::from(*z) / 32.0,
                };
                if matches_loc(&obs, &team_cfg.shop_npc) {
                    saw_shop = true;
                }
                if matches_loc(&obs, &team_cfg.upgrade_npc) {
                    saw_upg = true;
                }
            }
            (saw_shop && saw_upg).then(|| d.clone())
        })
        .await
        .with_context(|| {
            format!(
                "{name} ({ver}): waiting for {:?} Shop+Upgrade NPCs (shop={saw_shop}, upg={saw_upg})",
                team_cfg.color
            )
        })?;
    seen.push(trigger);
    seen.extend(
        client
            .collect_for_with_meta(Duration::from_millis(80), true)
            .await?,
    );
    Ok(seen)
}

fn verify_team_npcs(
    name: &str,
    ver: ProtocolVersion,
    team_cfg: &a05777mc_bedwars_api::TeamArenaConfig,
    pkts: &[DecodedClientbound],
) -> (ObservedSpawnPlayer, ObservedSpawnPlayer) {
    let team_label = format!("{:?}", team_cfg.color);
    let add_players = collect_add_players(pkts);
    let spawns = collect_spawn_players(pkts);

    let shop_spawn = spawns
        .iter()
        .rev()
        .find(|s| matches_loc(s, &team_cfg.shop_npc))
        .unwrap_or_else(|| {
            panic!(
                "{name} ({ver}): missing SpawnPlayer for {team_label} Item Shop NPC at ({}, {}, {})",
                team_cfg.shop_npc.x, team_cfg.shop_npc.y, team_cfg.shop_npc.z
            )
        })
        .clone();
    let shop_add = add_players.get(&shop_spawn.uuid).unwrap_or_else(|| {
        panic!(
            "{name} ({ver}): missing AddPlayer for {team_label} Item Shop NPC (eid={}, uuid={})",
            shop_spawn.entity_id.0, shop_spawn.uuid
        )
    });
    assert_npc_signed_skin(
        &format!("BedWars {team_label} Item Shop NPC"),
        ver,
        shop_spawn.entity_id,
        shop_spawn.uuid,
        shop_add,
        &SKIN_A05777,
    );
    let shop_disp = shop_add
        .entry
        .display_name
        .as_ref()
        .map(|c| c.to_plain_text())
        .unwrap_or_default();
    assert!(
        shop_disp.contains("物品商店"),
        "{name} ({ver}): expected Item Shop display_name containing '物品商店', got {shop_disp:?}"
    );

    let upg_spawn = spawns
        .iter()
        .rev()
        .find(|s| matches_loc(s, &team_cfg.upgrade_npc))
        .unwrap_or_else(|| {
            panic!(
                "{name} ({ver}): missing SpawnPlayer for {team_label} Team Upgrades NPC at ({}, {}, {})",
                team_cfg.upgrade_npc.x, team_cfg.upgrade_npc.y, team_cfg.upgrade_npc.z
            )
        })
        .clone();
    let upg_add = add_players.get(&upg_spawn.uuid).unwrap_or_else(|| {
        panic!(
            "{name} ({ver}): missing AddPlayer for {team_label} Team Upgrades NPC (eid={}, uuid={})",
            upg_spawn.entity_id.0, upg_spawn.uuid
        )
    });
    assert_npc_signed_skin(
        &format!("BedWars {team_label} Team Upgrades NPC"),
        ver,
        upg_spawn.entity_id,
        upg_spawn.uuid,
        upg_add,
        &SKIN_A057,
    );
    let upg_disp = upg_add
        .entry
        .display_name
        .as_ref()
        .map(|c| c.to_plain_text())
        .unwrap_or_default();
    assert!(
        upg_disp.contains("团队升级"),
        "{name} ({ver}): expected Team Upgrades display_name containing '团队升级', got {upg_disp:?}"
    );

    (shop_spawn, upg_spawn)
}

async fn click_npc_and_verify_window(
    client: &mut MockMcClient,
    ver: ProtocolVersion,
    name: &str,
    npc_eid: EntityId,
    expected_window_id: u8,
    expected_title_substr: &str,
    label: &str,
) -> anyhow::Result<()> {
    client
        .send_use_entity(npc_eid, UseEntityAction::Interact)
        .await?;

    let mut open_title: Option<String> = None;
    let mut window_slots: Option<Vec<Slot>> = None;
    client
        .recv_until(Duration::from_secs(4), true, |pkt| {
            match pkt {
                PlayClientbound::OpenWindow {
                    window_id,
                    window_title,
                    ..
                } if *window_id == expected_window_id => {
                    open_title = Some(window_title.to_plain_text());
                }
                PlayClientbound::WindowItems { window_id, slots }
                    if *window_id == expected_window_id =>
                {
                    window_slots = Some(slots.clone());
                }
                _ => {}
            }
            (open_title.is_some() && window_slots.is_some()).then_some(())
        })
        .await
        .with_context(|| {
            format!(
                "{name} ({ver}): clicking {label} NPC (eid={}) failed to open window {expected_window_id}",
                npc_eid.0
            )
        })?;

    let title = open_title.expect("open window title");
    assert!(
        title.contains(expected_title_substr) && !title.contains('§'),
        "{name} ({ver}): {label} window title expected substring '{expected_title_substr}', got {title:?}"
    );
    let slots = window_slots.expect("window items");
    assert_eq!(
        slots.len(),
        54,
        "{name} ({ver}): {label} GUI expected 54 slots, got {}",
        slots.len()
    );
    assert!(
        slots.iter().any(Option::is_some),
        "{name} ({ver}): {label} GUI had all empty slots"
    );

    client.send_close_window(expected_window_id).await?;
    Ok(())
}

// ===========================================================================
// Test 1: All 8 Lobby NPCs (including 8x a05777 founder statue) deliver signed
// Mojang skins, version-gated `minecraft:scale`, and distance scoping across 1.8.9 ..= 26.4.1
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lobby_npcs_deliver_signed_mojang_skins_across_1_8_9_to_26_4_1() -> anyhow::Result<()> {
    let env = prepare_test_env(false)?;
    // view_distance = 5 loads chunk (0, 4) (bw_founder_statue at z=66.5) right from Spawn (0, 0)
    // so >= 766 clients receive it immediately (66 <= 96) while < 766 prove strict 48-block scoping.
    let srv_cfg = base_server_config(&env.plugins_dir, 5);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let active_npcs = lobby_rt.active_npcs();
    assert_eq!(active_npcs.len(), 8, "expected 8 Lobby NPCs from config/lobby.toml");

    const EXPECTED_LOBBY_SKINS: [(&str, &ExpectedSkin); 8] = [
        ("bw_rush", &SKIN_A05777),
        ("bw_solo", &SKIN_IKEV2),
        ("bw_doubles", &SKIN_KULOMI),
        ("bw_quads", &SKIN_A057),
        ("bw_quick_join", &SKIN_IKEV2),
        ("bw_stats", &SKIN_KULOMI),
        ("bw_shop", &SKIN_A057),
        ("bw_founder_statue", &SKIN_A05777),
    ];

    let npc_eid_by_id: HashMap<String, EntityId> = active_npcs
        .iter()
        .map(|n| (n.id.clone(), n.entity_id))
        .collect();
    for (npc_id, _) in EXPECTED_LOBBY_SKINS {
        assert!(
            npc_eid_by_id.contains_key(npc_id),
            "missing expected Lobby NPC '{npc_id}' in active_npcs: {:?}",
            npc_eid_by_id.keys().collect::<Vec<_>>()
        );
    }
    let statue_eid = npc_eid_by_id["bw_founder_statue"];
    let statue_profile_name = format!("NPC_{}", statue_eid.0);
    let all_eids: HashSet<EntityId> = npc_eid_by_id.values().copied().collect();
    let northern_eids: HashSet<EntityId> = npc_eid_by_id
        .iter()
        .filter(|(id, _)| id.as_str() != "bw_founder_statue")
        .map(|(_, &eid)| eid)
        .collect();
    assert_eq!(northern_eids.len(), 7);

    let test_versions = [
        (ProtocolVersion::V1_8_9, 47, "NpcLob189"),
        (ProtocolVersion::V1_20_4, 765, "NpcLob1204"),
        (ProtocolVersion::V1_21_4, 769, "NpcLob1214"),
        (ProtocolVersion::V26_4_1, 779, "NpcLob2641"),
    ];

    for (ver, expected_proto, name) in test_versions {
        assert_eq!(
            ver.protocol, expected_proto,
            "unexpected protocol constant for {ver}"
        );
        let initial_expected_eids = if ver.protocol >= 766 {
            &all_eids
        } else {
            &northern_eids
        };
        let (mut client, pkts) =
            login_wait_lobby_npcs(addr, ver, name, initial_expected_eids).await?;
        let uuid = client.uuid().expect("client uuid");
        assert_eq!(
            handle.player_world(uuid).as_deref(),
            Some("bw_lobby"),
            "{name} ({ver}) did not enter bw_lobby"
        );

        let add_players = collect_add_players(&pkts);
        let spawns_by_eid: HashMap<EntityId, ObservedSpawnPlayer> = collect_spawn_players(&pkts)
            .into_iter()
            .map(|s| (s.entity_id, s))
            .collect();

        // Sanity check: on >= 1.19.3, real player itself is listed == true while NPCs are listed == false.
        if ver.uses_player_info_update() {
            let self_entry = add_players.get(&uuid).unwrap_or_else(|| {
                panic!("{name} ({ver}): missing AddPlayer entry for real player {name}")
            });
            assert_eq!(
                self_entry.listed,
                Some(true),
                "{name} ({ver}): expected real player {name} to have listed == true"
            );
        }

        if ver.protocol >= 766 {
            // 1.21.4 (769) & 26.4.1 (779): from Spawn (66 blocks away), ALL 8 Lobby NPCs including
            // `bw_founder_statue` arrive with signed Mojang skins, `listed == false`, and exact
            // `minecraft:scale == 8.0` EntityProperties for the statue only.
            for (npc_id, expected_skin) in EXPECTED_LOBBY_SKINS {
                let eid = npc_eid_by_id[npc_id];
                let spawn = spawns_by_eid.get(&eid).unwrap_or_else(|| {
                    panic!(
                        "{name} ({ver}): missing SpawnPlayer for Lobby NPC '{npc_id}' (eid={})",
                        eid.0
                    )
                });
                let observed = add_players.get(&spawn.uuid).unwrap_or_else(|| {
                    panic!(
                        "{name} ({ver}): missing AddPlayer for Lobby NPC '{npc_id}' (eid={}, uuid={})",
                        eid.0, spawn.uuid
                    )
                });
                assert_npc_signed_skin(
                    &format!("Lobby NPC '{npc_id}'"),
                    ver,
                    eid,
                    spawn.uuid,
                    observed,
                    expected_skin,
                );

                let props = collect_entity_properties(&pkts, eid);
                if npc_id == "bw_founder_statue" {
                    assert!(
                        props.iter().any(|(k, v)| k == "minecraft:scale" && (*v - 8.0).abs() < 1e-6),
                        "{name} ({ver}): expected EntityProperties minecraft:scale == 8.0 for bw_founder_statue (eid={}), got {props:?}",
                        eid.0
                    );
                } else {
                    assert!(
                        !props.iter().any(|(k, _)| k.contains("scale")),
                        "{name} ({ver}): normal scale=1.0 Lobby NPC '{npc_id}' must not emit scale EntityProperties: {props:?}"
                    );
                }
            }
        } else {
            // 1.8.9 (47) & 1.20.4 (765): at Spawn (66 blocks > 48), `bw_founder_statue` is NOT
            // tracked prematurely even though chunk (0, 4) is already loaded!
            assert!(
                !spawns_by_eid.contains_key(&statue_eid),
                "{name} ({ver}): bw_founder_statue (eid={}) must NOT spawn prematurely at Spawn (66 > 48 blocks)",
                statue_eid.0
            );
            assert!(
                !add_players
                    .values()
                    .any(|p| p.entry.profile.name == statue_profile_name),
                "{name} ({ver}): bw_founder_statue ({statue_profile_name}) must NOT send AddPlayer at Spawn"
            );

            for (npc_id, expected_skin) in EXPECTED_LOBBY_SKINS
                .iter()
                .filter(|(id, _)| *id != "bw_founder_statue")
            {
                let eid = npc_eid_by_id[*npc_id];
                let spawn = spawns_by_eid.get(&eid).unwrap_or_else(|| {
                    panic!(
                        "{name} ({ver}): missing SpawnPlayer for Lobby NPC '{npc_id}' (eid={})",
                        eid.0
                    )
                });
                let observed = add_players.get(&spawn.uuid).unwrap_or_else(|| {
                    panic!(
                        "{name} ({ver}): missing AddPlayer for Lobby NPC '{npc_id}' (eid={}, uuid={})",
                        eid.0, spawn.uuid
                    )
                });
                assert_npc_signed_skin(
                    &format!("Lobby NPC '{npc_id}'"),
                    ver,
                    eid,
                    spawn.uuid,
                    observed,
                    expected_skin,
                );
            }

            // Move onto the South Bridge at (0.5, 65.0, 50.0) (16.5 blocks from bw_founder_statue):
            // client receives exact a05777 signed AddPlayer + SpawnPlayer with ZERO scale EntityProperties!
            let south_bridge = Location::new(0.5, 65.0, 50.0, 0.0, 0.0, true);
            handle.teleport_player(uuid, south_bridge)?;
            let (trigger, mut bridge_pkts) = client
                .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                    matches!(
                        &d.packet,
                        PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id == statue_eid
                    )
                    .then(|| d.clone())
                })
                .await
                .with_context(|| {
                    format!(
                        "{name} ({ver}): timed out waiting for bw_founder_statue SpawnPlayer on South Bridge"
                    )
                })?;
            bridge_pkts.push(trigger);
            bridge_pkts.extend(
                client
                    .collect_for_with_meta(Duration::from_millis(180), true)
                    .await?,
            );

            let bridge_adds = collect_add_players(&bridge_pkts);
            let statue_spawn = collect_spawn_players(&bridge_pkts)
                .into_iter()
                .find(|s| s.entity_id == statue_eid)
                .unwrap_or_else(|| {
                    panic!("{name} ({ver}): missing SpawnPlayer for bw_founder_statue on South Bridge")
                });
            let statue_add = bridge_adds.get(&statue_spawn.uuid).unwrap_or_else(|| {
                panic!(
                    "{name} ({ver}): missing AddPlayer for bw_founder_statue (eid={}, uuid={}) on South Bridge",
                    statue_eid.0, statue_spawn.uuid
                )
            });
            assert_npc_signed_skin(
                "Lobby NPC 'bw_founder_statue'",
                ver,
                statue_eid,
                statue_spawn.uuid,
                statue_add,
                &SKIN_A05777,
            );

            let spawn_props = collect_entity_properties(&pkts, statue_eid);
            let bridge_props = collect_entity_properties(&bridge_pkts, statue_eid);
            assert!(
                spawn_props.is_empty() && bridge_props.is_empty(),
                "{name} ({ver}): < 1.20.5 client must receive ZERO EntityProperties for bw_founder_statue (spawn={spawn_props:?}, bridge={bridge_props:?})"
            );

            // Step onto the statue pedestal (3.0 blocks away, within server 6.5-block reach) and
            // right-click `bw_founder_statue` -> returns friendly welcome chat message!
            let near_statue = Location::new(0.5, 68.0, 63.5, 0.0, 0.0, true);
            handle.teleport_player(uuid, near_statue)?;
            client
                .recv_until(Duration::from_secs(3), true, |pkt| {
                    matches!(
                        pkt,
                        PlayClientbound::PlayerPositionAndLook { z, .. }
                            if (*z - near_statue.z).abs() < 1.0
                    )
                    .then_some(())
                })
                .await
                .with_context(|| {
                    format!("{name} ({ver}): waiting for statue pedestal teleport confirmation")
                })?;

            client
                .send_use_entity(statue_eid, UseEntityAction::Interact)
                .await?;
            let (welcome_text, _) = client
                .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                    PlayClientbound::ChatMessage { message, .. } => {
                        let text = message.to_plain_text();
                        text.contains("a05777").then_some(text)
                    }
                    _ => None,
                })
                .await
                .with_context(|| {
                    format!(
                        "{name} ({ver}): right-clicking bw_founder_statue did not return welcome chat message"
                    )
                })?;
            assert!(
                welcome_text.contains("欢迎来到 a05777MC 起床战争大厅"),
                "{name} ({ver}): unexpected bw_founder_statue welcome message: {welcome_text:?}"
            );
        }

        client.disconnect().await?;
    }

    server.shutdown();
    Ok(())
}

// ===========================================================================
// Test 2: All BedWars Item Shop (a05777) & Team Upgrades (a057) NPCs on 1.8.9 & 26.4.1
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedwars_shop_and_upgrade_npcs_deliver_a05777_and_a057_signed_skins() -> anyhow::Result<()> {
    let env = prepare_test_env(true)?;
    // view_distance = 6 covers chunks [-6..=6, -6..=6] around waiting_lobby (0, 0),
    // which includes all 8 teams' island chunks in `sunspire` (chunks [-5..=4, -5..=4]),
    // while 3D NPC tracking (48-block enter / 56-block keep) scopes spawns to the player's
    // active island so waiting_lobby never spawns distant arena NPCs prematurely.
    let srv_cfg = base_server_config(&env.plugins_dir, 6);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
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
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let legacy_name = "BwSkin189";
    let modern_name = "BwSkin2641";
    let legacy_uuid = offline_uuid(legacy_name);
    server.permission_manager().add_op(legacy_uuid);
    server
        .permission_manager()
        .grant_permission(legacy_uuid, "a05777mc.bedwars.admin");

    let arena_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    assert_eq!(arena_cfg.teams.len(), 8, "expected 8 teams in sunspire.toml");
    let waiting_y = arena_cfg.waiting_lobby.y;
    let spawn_ys: Vec<f64> = arena_cfg.teams.iter().map(|t| t.spawn.y).collect();
    let all_arena_npc_locs: Vec<LocConfig> = arena_cfg
        .teams
        .iter()
        .flat_map(|t| [t.shop_npc, t.upgrade_npc])
        .collect();

    assert_eq!(ProtocolVersion::V1_8_9.protocol, 47);
    assert_eq!(ProtocolVersion::V26_4_1.protocol, 779);

    let mut p_legacy = login_and_drain_lobby(addr, ProtocolVersion::V1_8_9, legacy_name).await?;
    let mut p_modern = login_and_drain_lobby(addr, ProtocolVersion::V26_4_1, modern_name).await?;
    let modern_uuid = p_modern.uuid().expect("modern player uuid");
    assert_eq!(p_legacy.uuid(), Some(legacy_uuid));

    // Join `sunspire` waiting_lobby (y=116, ~88.6 blocks from every island NPC):
    // 3D 48-block NPC tracking must keep all 16 arena NPCs untracked during waiting_lobby!
    let legacy_wait_pkts =
        join_arena_waiting_lobby(&mut p_legacy, ProtocolVersion::V1_8_9, legacy_name, &arena_cfg)
            .await?;
    let modern_wait_pkts = join_arena_waiting_lobby(
        &mut p_modern,
        ProtocolVersion::V26_4_1,
        modern_name,
        &arena_cfg,
    )
    .await?;
    for (ver, name, wait_pkts) in [
        (ProtocolVersion::V1_8_9, legacy_name, &legacy_wait_pkts),
        (ProtocolVersion::V26_4_1, modern_name, &modern_wait_pkts),
    ] {
        let premature_spawns: Vec<ObservedSpawnPlayer> = collect_spawn_players(wait_pkts)
            .into_iter()
            .filter(|s| all_arena_npc_locs.iter().any(|loc| matches_loc(s, loc)))
            .collect();
        assert!(
            premature_spawns.is_empty(),
            "{name} ({ver}): expected ZERO arena NPCs spawned in waiting_lobby (y={waiting_y}), got {premature_spawns:?}"
        );
    }

    // Start the match via `/bw forcestart sunspire` so both players teleport to their team bases.
    p_legacy.send_command("bw forcestart sunspire").await?;
    let mut legacy_start_pkts = Vec::new();
    let mut modern_start_pkts = Vec::new();
    for (ver, name, client, start_pkts) in [
        (
            ProtocolVersion::V1_8_9,
            legacy_name,
            &mut p_legacy,
            &mut legacy_start_pkts,
        ),
        (
            ProtocolVersion::V26_4_1,
            modern_name,
            &mut p_modern,
            &mut modern_start_pkts,
        ),
    ] {
        let mut saw_chat = false;
        let mut saw_tp = false;
        let (trigger, mut seen) = client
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
                (saw_chat && saw_tp).then(|| d.clone())
            })
            .await
            .with_context(|| format!("{name} ({ver}): waiting for BedWars match start"))?;
        seen.push(trigger);
        seen.extend(
            client
                .collect_for_with_meta(Duration::from_millis(150), true)
                .await?,
        );
        start_pkts.extend(seen);
    }

    assert_eq!(
        bw_api.get_arena("sunspire").expect("sunspire arena").state,
        ArenaState::Playing
    );
    let legacy_team = bw_api
        .player_team(legacy_uuid)
        .expect("legacy player assigned team");
    let modern_team = bw_api
        .player_team(modern_uuid)
        .expect("modern player assigned team");
    assert_ne!(legacy_team, modern_team, "players must be on distinct teams");

    // 1. Each player at their own `team.spawn` immediately gets their own team's `a05777` Item Shop
    //    and `a057` Team Upgrades NPCs, and clicking them opens the real Shop/Upgrades GUIs.
    // 2. Moving to every other island cleanly despawns out-of-range (> 56 blocks) NPCs and tracks
    //    that island's `a05777` Item Shop + `a057` Team Upgrades NPCs across all 8 teams (16 NPCs).
    for (ver, name, player_uuid, player_team, client, start_pkts) in [
        (
            ProtocolVersion::V1_8_9,
            legacy_name,
            legacy_uuid,
            legacy_team,
            &mut p_legacy,
            &mut legacy_start_pkts,
        ),
        (
            ProtocolVersion::V26_4_1,
            modern_name,
            modern_uuid,
            modern_team,
            &mut p_modern,
            &mut modern_start_pkts,
        ),
    ] {
        let own_team_cfg = arena_cfg
            .teams
            .iter()
            .find(|t| t.color == player_team)
            .expect("own team config");
        start_pkts.extend(
            collect_team_npcs_for_spawn(client, ver, name, own_team_cfg, start_pkts).await?,
        );
        let (own_shop, own_upg) = verify_team_npcs(name, ver, own_team_cfg, start_pkts);

        click_npc_and_verify_window(
            client,
            ver,
            name,
            own_shop.entity_id,
            SHOP_WINDOW_ID,
            "物品商店",
            "Item Shop",
        )
        .await?;

        click_npc_and_verify_window(
            client,
            ver,
            name,
            own_upg.entity_id,
            UPGRADES_WINDOW_ID,
            "团队升级与陷阱",
            "Team Upgrades",
        )
        .await?;

        let mut verified_eids: HashSet<EntityId> = HashSet::new();
        assert!(verified_eids.insert(own_shop.entity_id));
        assert!(verified_eids.insert(own_upg.entity_id));
        let mut destroyed_across_visits: HashSet<EntityId> = HashSet::new();

        for other_team in arena_cfg.teams.iter().filter(|t| t.color != player_team) {
            handle.teleport_player(player_uuid, other_team.spawn.to_location())?;
            let island_pkts =
                collect_team_npcs_for_spawn(client, ver, name, other_team, &[]).await?;
            destroyed_across_visits.extend(collect_destroyed_eids(&island_pkts));
            let (shop_spawn, upg_spawn) = verify_team_npcs(name, ver, other_team, &island_pkts);
            assert!(
                verified_eids.insert(shop_spawn.entity_id),
                "{name} ({ver}): duplicate entity ID {} for {:?} Item Shop NPC",
                shop_spawn.entity_id.0,
                other_team.color
            );
            assert!(
                verified_eids.insert(upg_spawn.entity_id),
                "{name} ({ver}): duplicate entity ID {} for {:?} Team Upgrades NPC",
                upg_spawn.entity_id.0,
                other_team.color
            );
        }

        assert!(
            destroyed_across_visits.contains(&own_shop.entity_id)
                && destroyed_across_visits.contains(&own_upg.entity_id),
            "{name} ({ver}): expected moving to distant islands (> 56 blocks) to despawn previous island NPCs"
        );
        assert_eq!(
            verified_eids.len(),
            arena_cfg.teams.len() * 2,
            "{name} ({ver}): expected {} unique BedWars NPCs across all 8 islands",
            arena_cfg.teams.len() * 2
        );
    }

    p_legacy.disconnect().await?;
    p_modern.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ===========================================================================
// Test 3: Production view_distance=10 1.8.9 Waiting Lobby & Behind-Camera Skin Fix
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedwars_1_8_9_waiting_lobby_and_behind_camera_npc_skins_preserved_until_seen(
) -> anyhow::Result<()> {
    let env = prepare_test_env(true)?;
    // Real production view_distance = 10: every island chunk in `sunspire` is already loaded
    // while players wait in `waiting_lobby` (y = 116), which previously caused premature NPC
    // spawns and premature RemovePlayer (> 64-block cutoff -> permanent Steve/Alex on 1.8.9).
    let srv_cfg = base_server_config(&env.plugins_dir, 10);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let legacy_name = "Bw189Sight";
    let peer_name = "Bw189Peer";
    let legacy_uuid = offline_uuid(legacy_name);
    server.permission_manager().add_op(legacy_uuid);
    server
        .permission_manager()
        .grant_permission(legacy_uuid, "a05777mc.bedwars.admin");

    let arena_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let waiting_y = arena_cfg.waiting_lobby.y;
    let spawn_ys: Vec<f64> = arena_cfg.teams.iter().map(|t| t.spawn.y).collect();
    let all_arena_npc_locs: Vec<LocConfig> = arena_cfg
        .teams
        .iter()
        .flat_map(|t| [t.shop_npc, t.upgrade_npc])
        .collect();

    let mut p_legacy = login_and_drain_lobby(addr, ProtocolVersion::V1_8_9, legacy_name).await?;
    let mut p_peer = login_and_drain_lobby(addr, ProtocolVersion::V1_8_9, peer_name).await?;
    assert_eq!(p_legacy.uuid(), Some(legacy_uuid));

    // Both players join `sunspire` waiting_lobby (y = 116).
    let legacy_join_pkts =
        join_arena_waiting_lobby(&mut p_legacy, ProtocolVersion::V1_8_9, legacy_name, &arena_cfg)
            .await?;
    let _peer_join_pkts =
        join_arena_waiting_lobby(&mut p_peer, ProtocolVersion::V1_8_9, peer_name, &arena_cfg)
            .await?;

    // 1. Hold in `waiting_lobby` (y = 116) for 1.5s (> 20-tick legacy tab cleanup window):
    //    assert ZERO arena NPCs spawned prematurely and ZERO premature RemovePlayer!
    let waiting_hold_pkts = p_legacy
        .collect_for_with_meta(Duration::from_millis(1500), true)
        .await?;
    let mut all_waiting_pkts = legacy_join_pkts;
    all_waiting_pkts.extend(waiting_hold_pkts.iter().cloned());

    let premature_spawns: Vec<ObservedSpawnPlayer> = collect_spawn_players(&all_waiting_pkts)
        .into_iter()
        .filter(|s| all_arena_npc_locs.iter().any(|loc| matches_loc(s, loc)))
        .collect();
    assert!(
        premature_spawns.is_empty(),
        "1.8.9 waiting_lobby (vd=10) must spawn ZERO arena NPCs prematurely, got {premature_spawns:?}"
    );
    let premature_npc_adds: Vec<String> = collect_add_players(&all_waiting_pkts)
        .values()
        .filter(|obs| obs.entry.profile.name.starts_with("NPC_"))
        .map(|obs| obs.entry.profile.name.clone())
        .collect();
    assert!(
        premature_npc_adds.is_empty(),
        "1.8.9 waiting_lobby (vd=10) must send ZERO arena NPC AddPlayer packets, got {premature_npc_adds:?}"
    );
    let waiting_removed = collect_removed_uuids(&waiting_hold_pkts);
    assert!(
        waiting_removed.is_empty(),
        "1.8.9 waiting_lobby hold must fire ZERO premature RemovePlayer packets, got {waiting_removed:?}"
    );

    // 2. Start match via `/bw forcestart sunspire`: teleports `p_legacy` to `team.spawn` where
    //    both `shop_npc` and `upgrade_npc` sit 101.3 deg BEHIND spawn yaw!
    p_legacy.send_command("bw forcestart sunspire").await?;
    let mut saw_chat = false;
    let mut saw_tp = false;
    let (trigger, mut start_pkts) = p_legacy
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
            (saw_chat && saw_tp).then(|| d.clone())
        })
        .await
        .context("1.8.9 waiting for BedWars match start")?;
    start_pkts.push(trigger);
    start_pkts.extend(
        p_legacy
            .collect_for_with_meta(Duration::from_millis(150), true)
            .await?,
    );

    assert_eq!(
        bw_api.get_arena("sunspire").expect("sunspire arena").state,
        ArenaState::Playing
    );
    let legacy_team = bw_api
        .player_team(legacy_uuid)
        .expect("1.8.9 player assigned team");
    let own_team_cfg = arena_cfg
        .teams
        .iter()
        .find(|t| t.color == legacy_team)
        .expect("own team config");

    start_pkts.extend(
        collect_team_npcs_for_spawn(
            &mut p_legacy,
            ProtocolVersion::V1_8_9,
            legacy_name,
            own_team_cfg,
            &start_pkts,
        )
        .await?,
    );
    let (shop_spawn, upg_spawn) =
        verify_team_npcs(legacy_name, ProtocolVersion::V1_8_9, own_team_cfg, &start_pkts);
    let shop_uuid = shop_spawn.uuid;
    let upg_uuid = upg_spawn.uuid;

    let start_removed = collect_removed_uuids(&start_pkts);
    assert!(
        !start_removed.contains(&shop_uuid) && !start_removed.contains(&upg_uuid),
        "own-team NPCs must NOT be removed from Tablist immediately on match start"
    );

    // 3. Wait 1.5s WITHOUT turning around -> assert ZERO RemovePlayer fired while NPCs are
    //    still 101.3 deg behind the 1.8.9 player's camera!
    let behind_hold_pkts = p_legacy
        .collect_for_with_meta(Duration::from_millis(1500), true)
        .await?;
    let behind_removed = collect_removed_uuids(&behind_hold_pkts);
    assert!(
        !behind_removed.contains(&shop_uuid) && !behind_removed.contains(&upg_uuid),
        "1.8.9 RemovePlayer fired prematurely while Shop/Upgrade NPCs were behind camera: {behind_removed:?}"
    );

    // 4. Turn toward the Item Shop NPC via PlayerLook -> RemovePlayer fires ~1.0s AFTER sighting
    //    Item Shop ONLY, while Team Upgrades remains protected in Tablist!
    let (shop_yaw, shop_pitch) = look_angles_toward(&own_team_cfg.spawn, &own_team_cfg.shop_npc);
    let shop_look_at = Instant::now();
    p_legacy.send_look(shop_yaw, shop_pitch, true).await?;

    let (shop_rm_trigger, mut shop_wait_pkts) = p_legacy
        .recv_until_with_meta(Duration::from_secs(3), true, |d| {
            matches!(
                &d.packet,
                PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids))
                    if uuids.contains(&shop_uuid)
            )
            .then(|| d.clone())
        })
        .await
        .context("1.8.9 waiting for delayed RemovePlayer after sighting Item Shop NPC")?;
    let shop_elapsed = shop_look_at.elapsed();
    shop_wait_pkts.push(shop_rm_trigger);
    assert!(
        shop_elapsed >= Duration::from_millis(800) && shop_elapsed <= Duration::from_millis(2200),
        "expected Item Shop RemovePlayer ~1.0s (20 ticks) after sighting, got {shop_elapsed:?}"
    );

    // Extra 300ms hold still looking at Item Shop: Team Upgrades is behind us (~157 deg) so it
    // must STILL NOT be removed yet!
    shop_wait_pkts.extend(
        p_legacy
            .collect_for_with_meta(Duration::from_millis(300), true)
            .await?,
    );
    let removed_after_shop = collect_removed_uuids(&shop_wait_pkts);
    assert!(
        !removed_after_shop.contains(&upg_uuid),
        "Team Upgrades NPC must remain in Tablist until the 1.8.9 player actually looks at it"
    );

    // 5. Turn toward the Team Upgrades NPC via PlayerLook -> RemovePlayer fires ~1.0s AFTER sighting!
    let (upg_yaw, upg_pitch) = look_angles_toward(&own_team_cfg.spawn, &own_team_cfg.upgrade_npc);
    let upg_look_at = Instant::now();
    p_legacy.send_look(upg_yaw, upg_pitch, true).await?;

    let _ = p_legacy
        .recv_until_with_meta(Duration::from_secs(3), true, |d| {
            matches!(
                &d.packet,
                PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids))
                    if uuids.contains(&upg_uuid)
            )
            .then_some(())
        })
        .await
        .context("1.8.9 waiting for delayed RemovePlayer after sighting Team Upgrades NPC")?;
    let upg_elapsed = upg_look_at.elapsed();
    assert!(
        upg_elapsed >= Duration::from_millis(800) && upg_elapsed <= Duration::from_millis(2200),
        "expected Team Upgrades RemovePlayer ~1.0s (20 ticks) after sighting, got {upg_elapsed:?}"
    );

    p_legacy.disconnect().await?;
    p_peer.disconnect().await?;
    server.shutdown();
    Ok(())
}
