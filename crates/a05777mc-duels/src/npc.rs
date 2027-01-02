//! Lobby NPC owned by `DuelsPlugin`: spawns `duels_npc`, maintains live 3-line hologram,
//! turns head toward nearby players every 5 ticks, and opens the Selector GUI on click.

use crate::i18n;
use crate::npc_skins::resolve_duels_npc_skin;
use crate::runtime::{DuelsRuntime, SpawnedDuelsNpc};
use a05777mc_plugin::{PlayerInteractEntityEvent, ServerHandle, ServiceRegistry};
use a05777mc_types::{HologramSpec, Location, NpcSpec, ServerLanguage};
use std::time::{Duration, Instant};

const DUELS_NPC_MAX_REACH_SQ: f64 = 6.5 * 6.5;
const DUELS_NPC_LOOK_RADIUS_SQ: f64 = 10.0 * 10.0;
const DUELS_NPC_CLICK_COOLDOWN: Duration = Duration::from_millis(300);

impl DuelsRuntime {
    /// Spawns the configured Duels Lobby NPC and its 3-line live hologram.
    pub fn spawn_lobby_npc(&self, server: &dyn ServerHandle) {
        let _guard = self.npc_lifecycle_lock.lock();
        self.despawn_lobby_npc_locked(server);

        let npc_cfg = self.config.read().lobby_npc.clone();
        if !npc_cfg.enabled {
            return;
        }
        if let Some(lobby) = self.lobby_api() {
            if lobby.duels_lobby_world().is_some() && npc_cfg.world == lobby.main_lobby_world() {
                return;
            }
        }
        let lang = server.language();
        let (playing, queued) = self.live_counts();
        let lines = render_duels_npc_hologram(&npc_cfg.hologram_title, &npc_cfg.hologram_subtitle, playing, queued, lang);
        let loc = npc_cfg.to_location();
        let (skin_value, skin_signature) = resolve_duels_npc_skin(
            &npc_cfg.skin_username,
            npc_cfg.skin_value.as_deref(),
            npc_cfg.skin_signature.as_deref(),
        );

        let spec = NpcSpec {
            id: npc_cfg.id.clone(),
            name: npc_cfg.name.clone(),
            world: npc_cfg.world.clone(),
            location: loc,
            skin_value,
            skin_signature,
            hologram_lines: lines.clone(),
            look_at_players: npc_cfg.look_at_players,
        };
        let entity_id = server.spawn_npc(spec);

        let holo_loc = Location::new(loc.x, loc.y + 2.2, loc.z, 0.0, 0.0, false);
        let hologram_entity_ids = server.spawn_hologram(HologramSpec::new(
            format!("duels_holo_{}", npc_cfg.id),
            &npc_cfg.world,
            holo_loc,
            lines.clone(),
        ));

        *self.lobby_npc.write() = Some(SpawnedDuelsNpc {
            id: npc_cfg.id,
            world: npc_cfg.world,
            entity_id,
            location: loc,
            look_at_players: npc_cfg.look_at_players,
            hologram_entity_ids,
            last_rendered_lines: lines,
            last_yaw_byte: angle_to_byte(loc.yaw),
            last_pitch_byte: angle_to_byte(loc.pitch),
        });
    }

    /// Despawns the Duels Lobby NPC and its hologram cleanly.
    pub fn despawn_lobby_npc(&self, server: &dyn ServerHandle) {
        let _guard = self.npc_lifecycle_lock.lock();
        self.despawn_lobby_npc_locked(server);
    }

    fn despawn_lobby_npc_locked(&self, server: &dyn ServerHandle) {
        if let Some(npc) = self.lobby_npc.write().take() {
            server.despawn_npc(npc.entity_id);
            if !npc.hologram_entity_ids.is_empty() {
                server.despawn_hologram(&npc.hologram_entity_ids);
            }
        }
    }

    /// Refreshes the 3-line hologram above `duels_npc` when live counts or language change.
    pub fn refresh_npc_hologram(&self, server: &dyn ServerHandle) {
        let (title, subtitle) = {
            let cfg = self.config.read();
            (
                cfg.lobby_npc.hologram_title.clone(),
                cfg.lobby_npc.hologram_subtitle.clone(),
            )
        };
        let lang = server.language();
        let (playing, queued) = self.live_counts();
        let new_lines = render_duels_npc_hologram(&title, &subtitle, playing, queued, lang);

        let mut guard = self.lobby_npc.write();
        if let Some(npc) = guard.as_mut() {
            if !npc.hologram_entity_ids.is_empty() && new_lines != npc.last_rendered_lines {
                server.update_hologram(&npc.hologram_entity_ids, &new_lines);
                npc.last_rendered_lines = new_lines;
            }
        }
    }

    /// Turns `duels_npc` head toward the nearest player in `bw_lobby` within 10 blocks.
    pub fn update_npc_look(&self, server: &dyn ServerHandle) {
        let world_and_flag = {
            let guard = self.lobby_npc.read();
            guard
                .as_ref()
                .filter(|n| n.look_at_players)
                .map(|n| (n.world.clone(), n.location))
        };
        let Some((world, npc_loc)) = world_and_flag else {
            return;
        };
        let lobby_players = server.online_players_in_world(&world);
        if lobby_players.is_empty() {
            return;
        }
        let mut best: Option<(f64, Location)> = None;
        for p in &lobby_players {
            let dist_sq = npc_loc.distance_squared(&p.location);
            if dist_sq <= DUELS_NPC_LOOK_RADIUS_SQ
                && best.as_ref().is_none_or(|(b, _)| dist_sq < *b)
            {
                best = Some((dist_sq, p.location));
            }
        }
        let Some((_, target)) = best else {
            return;
        };
        let (yaw, pitch) = look_angles(npc_loc, target);
        let yaw_byte = angle_to_byte(yaw);
        let pitch_byte = angle_to_byte(pitch);

        let mut guard = self.lobby_npc.write();
        if let Some(npc) = guard.as_mut() {
            if yaw_byte != npc.last_yaw_byte || pitch_byte != npc.last_pitch_byte {
                npc.last_yaw_byte = yaw_byte;
                npc.last_pitch_byte = pitch_byte;
                server.update_npc_look(npc.entity_id, yaw, pitch);
            }
        }
    }

    /// Handles clicks on `duels_npc`, enforcing reach, Auth lock, BedWars guard, and opening GUI `60`.
    pub fn on_npc_interact(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut PlayerInteractEntityEvent,
    ) {
        if ev.cancelled {
            return;
        }
        let matched = {
            let guard = self.lobby_npc.read();
            guard.as_ref().and_then(|npc| {
                let id_match = ev.target_entity_id == npc.entity_id
                    || ev.npc_id.as_deref() == Some(npc.id.as_str());
                id_match.then(|| (npc.world.clone(), npc.location))
            })
        };
        let Some((npc_world, npc_loc)) = matched else {
            return;
        };
        let Some(player) = server.get_player(ev.uuid) else {
            return;
        };
        if player.world != npc_world {
            return;
        }
        ev.cancelled = true;

        let dist_sq = player.location.distance_squared(&npc_loc);
        if !dist_sq.is_finite() || dist_sq > DUELS_NPC_MAX_REACH_SQ {
            return;
        }

        // Suppress duplicate click spam within 300ms.
        {
            let now = Instant::now();
            let mut cds = self.npc_click_cooldowns.lock();
            if let Some(last) = cds.get(&ev.uuid) {
                if now.duration_since(*last) < DUELS_NPC_CLICK_COOLDOWN {
                    return;
                }
            }
            cds.insert(ev.uuid, now);
        }

        let lang = server.language();
        if Self::is_auth_locked(services, ev.uuid) {
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(lang));
            return;
        }
        if Self::is_in_bedwars(services, ev.uuid) {
            let _ = server.send_message(ev.uuid, i18n::err_in_bedwars(lang));
            return;
        }
        if Self::is_in_skywars(services, ev.uuid) {
            let _ = server.send_message(ev.uuid, i18n::err_in_skywars(lang));
            return;
        }
        if Self::is_watching_replay(services, ev.uuid) {
            let _ = server.send_message(ev.uuid, i18n::err_watching_replay(lang));
            return;
        }

        self.open_selector_gui(server, ev.uuid);
    }
}

fn render_duels_npc_hologram(
    title: &str,
    subtitle: &str,
    playing: usize,
    queued: usize,
    lang: ServerLanguage,
) -> Vec<String> {
    let resolved_title = if lang.is_en() && title == "§6§l决斗竞技场" {
        "§6§lDUELS"
    } else {
        title
    };
    let live_line = if lang.is_en() {
        format!("§a{playing} Playing §8| §e{queued} Queued")
    } else {
        format!("§a{playing} 人对战中 §8| §e{queued} 人排队")
    };
    vec![
        resolved_title.to_string(),
        subtitle.to_string(),
        live_line,
    ]
}

fn look_angles(from: Location, to: Location) -> (f32, f32) {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let dz = to.z - from.z;
    let horiz = (dx * dx + dz * dz).sqrt().max(1e-6);
    let yaw = ((-dx).atan2(dz).to_degrees()) as f32;
    let pitch = (-(dy.atan2(horiz)).to_degrees()) as f32;
    (yaw, pitch)
}

fn angle_to_byte(deg: f32) -> i8 {
    (deg.rem_euclid(360.0) * (256.0 / 360.0)).floor() as u8 as i8
}
