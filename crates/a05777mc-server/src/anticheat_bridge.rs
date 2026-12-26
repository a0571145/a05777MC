//! Core-layer bridge between `a05777mc-server` and `a05777mc-anticheat`.

use crate::server::{ConnectedPlayer, OutboundTeleportGuard, ServerInner};
use a05777mc_anticheat::{
    generic_ban_message, generic_ban_reason, generic_kick_message, BlockLookup, CheckViolation,
    ViolationAction,
};
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, PermissionProvider, ServerHandle,
};
use a05777mc_protocol::PlayClientbound;
use a05777mc_types::{BlockPos, BlockState, ChatComponent, Location};
use a05777mc_world::{World, WorldManager};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

/// [`BlockLookup`] adapter backed by a multi-world [`WorldManager`].
pub struct WorldManagerBlockLookup(pub Arc<WorldManager>);

impl BlockLookup for WorldManagerBlockLookup {
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        self.0
            .get_world(world)
            .and_then(|w| World::get_block_if_loaded(&w, pos))
            .unwrap_or(BlockState::AIR)
    }

    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.0
            .get_world(world)
            .is_some_and(|w| World::is_chunk_loaded_or_empty(&w, pos.chunk_pos()))
    }

    fn sample_box(
        &self,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        if let Some(w) = self.0.get_world(world) {
            w.sample_block_box(min_x, min_y, min_z, dx, dy, dz, out);
        } else if let Some(total) = dx.checked_mul(dy).and_then(|v| v.checked_mul(dz)) {
            if total <= out.len() {
                out[..total].fill(BlockState::AIR);
            }
        }
    }
}

/// Fast-path [`BlockLookup`] pinned to a single pre-resolved `Arc<World>`, avoiding repeated
/// `WorldManager` `DashMap` probes on every movement/combat/digging check.
pub struct SingleWorldBlockLookup<'a> {
    world_name: &'a str,
    world: Option<Arc<World>>,
    worlds: &'a WorldManager,
    player: Option<&'a ConnectedPlayer>,
}

impl<'a> SingleWorldBlockLookup<'a> {
    /// Creates a [`SingleWorldBlockLookup`] pre-resolved for `world_name`.
    #[inline]
    pub fn new(worlds: &'a WorldManager, world_name: &'a str) -> Self {
        let world = worlds.get_world(world_name);
        Self {
            world_name,
            world,
            worlds,
            player: None,
        }
    }

    /// Creates a [`SingleWorldBlockLookup`] from an already-fetched `Arc<World>`.
    #[inline]
    pub fn from_world(worlds: &'a WorldManager, world_name: &'a str, world: Arc<World>) -> Self {
        Self {
            world_name,
            world: Some(world),
            worlds,
            player: None,
        }
    }

    /// Creates a [`SingleWorldBlockLookup`] from an already-fetched `Arc<World>`, requiring
    /// queried chunks in `world_name` to also be present in `player`'s client-sent
    /// `loaded_chunks` set (caller must not hold `player.state`).
    #[inline]
    pub fn from_world_for_player(
        worlds: &'a WorldManager,
        world_name: &'a str,
        world: Arc<World>,
        player: &'a ConnectedPlayer,
    ) -> Self {
        Self {
            world_name,
            world: Some(world),
            worlds,
            player: Some(player),
        }
    }

    #[inline]
    fn resolve(&self, world: &str) -> Option<Arc<World>> {
        if world == self.world_name {
            self.world.clone()
        } else {
            self.worlds.get_world(world)
        }
    }
}

impl BlockLookup for SingleWorldBlockLookup<'_> {
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        if world == self.world_name {
            self.world
                .as_deref()
                .and_then(|w| w.get_block_if_loaded(pos))
                .unwrap_or(BlockState::AIR)
        } else {
            self.worlds
                .get_world(world)
                .and_then(|w| w.get_block_if_loaded(pos))
                .unwrap_or(BlockState::AIR)
        }
    }

    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        let cpos = pos.chunk_pos();
        let server_loaded = if world == self.world_name {
            self.world
                .as_deref()
                .is_some_and(|w| World::is_chunk_loaded_or_empty(w, cpos))
        } else {
            self.worlds
                .get_world(world)
                .is_some_and(|w| World::is_chunk_loaded_or_empty(&w, cpos))
        };
        if !server_loaded {
            return false;
        }
        if let Some(p) = self.player {
            return world == self.world_name && p.state.read().loaded_chunks.contains(&cpos);
        }
        true
    }

    fn sample_box(
        &self,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        if world == self.world_name {
            if let Some(w) = self.world.as_deref() {
                w.sample_block_box(min_x, min_y, min_z, dx, dy, dz, out);
                return;
            }
        } else if let Some(w) = self.resolve(world) {
            w.sample_block_box(min_x, min_y, min_z, dx, dy, dz, out);
            return;
        }
        if let Some(total) = dx.checked_mul(dy).and_then(|v| v.checked_mul(dz)) {
            if total <= out.len() {
                out[..total].fill(BlockState::AIR);
            }
        }
    }
}

/// Aggregated result of processing one or more anticheat violations.
#[derive(Copy, Clone, Debug, Default)]
pub struct ViolationOutcome {
    pub cancelled: bool,
    pub setback_to: Option<Location>,
    pub kicked: bool,
}

/// Synchronizes a player's anticheat exemption & default alert status from permissions.
pub fn sync_player_anticheat_perms(server: &Arc<ServerInner>, uuid: Uuid) {
    let ac_cfg = server.runtime_config.read().anticheat.clone();
    let bypass = server
        .permissions
        .player_has_permission(uuid, &ac_cfg.bypass_permission);
    server
        .anticheat
        .set_player_exempt(uuid, bypass || server.manual_exempt.contains(&uuid));

    let has_alert = server
        .permissions
        .player_has_permission(uuid, &ac_cfg.alert_permission);
    if has_alert && !server.alerts_muted.contains(&uuid) {
        server.anticheat.set_alerts(uuid, true);
    } else if !has_alert {
        server.anticheat.set_alerts(uuid, false);
    }
}

/// Processes [`CheckViolation`]s emitted by [`a05777mc_anticheat::AnticheatEngine`]:
/// fires plugin events, dispatches staff alerts, applies setbacks, and executes kicks.
pub fn process_violations(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    violations: Vec<CheckViolation>,
) -> ViolationOutcome {
    process_violations_with_movement(server, player, violations, None)
}

/// Processes [`CheckViolation`]s emitted by [`a05777mc_anticheat::AnticheatEngine`], optionally
/// reverting `AnticheatEngine`'s internal setback position to `attempted_to` if every setback
/// violation was cancelled by `AnticheatViolationEvent` listeners.
pub fn process_violations_with_movement(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    violations: Vec<CheckViolation>,
    attempted_to: Option<Location>,
) -> ViolationOutcome {
    let mut outcome = ViolationOutcome::default();
    if violations.is_empty() {
        return outcome;
    }

    let had_setback_violation = violations
        .iter()
        .any(|v| v.setback_to.is_some() || matches!(v.action, ViolationAction::Setback(_)));
    let should_resync_blocks_on_setback = violations.iter().any(|v| {
        matches!(
            v.check,
            a05777mc_anticheat::CheckType::Fly
                | a05777mc_anticheat::CheckType::NoFall
                | a05777mc_anticheat::CheckType::Phase
                | a05777mc_anticheat::CheckType::Step
        )
    });

    let tp_seq_before = player.teleport_seq.load(Ordering::Acquire);
    let origin_world = player.world.read().clone();
    let alert_perm = server.runtime_config.read().anticheat.alert_permission.clone();
    let lang = server.config.language;
    let subscribers = server.anticheat.alert_subscribers();

    for v in violations {
        let mut ev = AnticheatViolationEvent {
            uuid: v.player_uuid,
            username: v.player_name.clone(),
            check_name: v.check.localized_name(lang).to_string(),
            vl: v.vl,
            max_vl: v.max_vl,
            detail: v.detail.clone(),
            cancelled: false,
        };
        server.events.fire(&mut ev);
        if ev.cancelled {
            server
                .anticheat
                .refund_violation_vl(player.profile.uuid, v.check, v.added_vl);
            continue;
        }

        if v.added_vl > 0.0 {
            tracing::warn!(
                player = %v.player_name,
                check = %v.check.localized_name(lang),
                vl = v.vl,
                max_vl = v.max_vl,
                detail = %v.detail,
                "{}",
                lang.tr("触发反作弊检测", "Anticheat violation triggered")
            );

            if !subscribers.is_empty() {
                let alert_msg =
                    ChatComponent::from_legacy_str(&v.format_staff_alert_localized(lang));
                for &suuid in &subscribers {
                    if server.alerts_muted.contains(&suuid) {
                        continue;
                    }
                    if !server.permissions.player_has_permission(suuid, &alert_perm) {
                        server.anticheat.set_alerts(suuid, false);
                        continue;
                    }
                    let _ = server.send_message(suuid, alert_msg.clone());
                }
            }
        }

        if v.cancelled {
            outcome.cancelled = true;
        }

        match v.action {
            ViolationAction::None | ViolationAction::Alert => {}
            ViolationAction::Cancel => {
                outcome.cancelled = true;
            }
            ViolationAction::Setback(safe_loc) => {
                outcome.cancelled = true;
                outcome.setback_to = Some(safe_loc);
            }
            ViolationAction::Kick(_) | ViolationAction::Ban(_) => {
                let is_ban = matches!(v.action, ViolationAction::Ban(_));
                let action_label = if is_ban { "ban" } else { "kick" };
                let mut punish_ev = AnticheatPunishEvent {
                    uuid: v.player_uuid,
                    username: v.player_name.clone(),
                    check_name: v.check.localized_name(lang).to_string(),
                    vl: v.vl,
                    action: action_label.to_string(),
                    cancelled: false,
                };
                server.events.fire(&mut punish_ev);
                if !punish_ev.cancelled {
                    outcome.cancelled = true;
                    outcome.kicked = true;
                    tracing::warn!(
                        player = %v.player_name,
                        uuid = %v.player_uuid,
                        check = %v.check.localized_name(lang),
                        vl = v.vl,
                        max_vl = v.max_vl,
                        action = action_label,
                        detail = %v.detail,
                        "{}",
                        if is_ban {
                            lang.tr("反作弊自动封禁玩家", "Anticheat auto-banned player")
                        } else {
                            lang.tr("反作弊自动踢出玩家", "Anticheat auto-kicked player")
                        }
                    );
                    let disconnect_msg = if is_ban {
                        server.ban_player(
                            Some(v.player_uuid),
                            Some(v.player_name.as_str()),
                            generic_ban_reason(lang),
                            "AntiCheat",
                        );
                        generic_ban_message(lang)
                    } else {
                        generic_kick_message(lang)
                    };
                    player.kick(ChatComponent::from_legacy_str(disconnect_msg));
                    break;
                } else if let Some(safe_loc) = v.setback_to {
                    outcome.cancelled = true;
                    outcome.setback_to = Some(safe_loc);
                }
            }
        }
    }

    if !outcome.kicked {
        let teleported_by_listener = player.teleport_seq.load(Ordering::Acquire) != tp_seq_before;
        if let Some(safe_loc) = outcome.setback_to {
            // Canonical lock order: `player.world` -> `anticheat_player_mutex` -> `player.state`.
            // Re-verify the player is still in `origin_world` and was not concurrently teleported,
            // commit `st.location` + `teleport_seq` under `player.state.write()`, then release
            // `player.state` BEFORE calling `anticheat.on_player_setback` so it can never AB-BA
            // deadlock with `SingleWorldBlockLookup::is_chunk_loaded` reading `player.state` while
            // holding the per-player `AnticheatEngine` mutex.
            let mut tp_guard = None;
            let applied = {
                let world_guard = player.world.read();
                let committed = {
                    let mut st = player.state.write();
                    if *world_guard != origin_world
                        || player.teleport_seq.load(Ordering::Acquire) != tp_seq_before
                    {
                        None
                    } else {
                        let old_chunk = st.location.chunk_pos();
                        let world_name = world_guard.clone();
                        // Only reset fall distance when setting back onto server-verified solid ground;
                        // mid-air setbacks must NEVER erase accumulated fall distance!
                        let landed_on_ground = safe_loc.on_ground
                            && server.worlds.get_world(&world_name).is_some_and(|w| {
                                crate::play::handler::is_server_supported_on_ground(
                                    &w,
                                    safe_loc,
                                    player.protocol_version,
                                )
                            });
                        if landed_on_ground {
                            player.reset_fall();
                        }
                        *player.last_vy.lock() = 0.0;
                        // Keep `pending_outbound_teleports >= 1` across location update and chunk
                        // sync until `PlayerPositionAndLook` is enqueued (or this guard drops).
                        tp_guard = Some(OutboundTeleportGuard::new(player));
                        st.location = safe_loc;
                        player.update_last_fixed_pos(safe_loc);
                        let setback_seq = player
                            .teleport_seq
                            .fetch_add(1, Ordering::AcqRel)
                            .wrapping_add(1);
                        Some((world_name, old_chunk, setback_seq))
                    }
                };
                if let Some((ref world_name, _, setback_seq)) = committed {
                    if player.teleport_seq.load(Ordering::Acquire) == setback_seq {
                        server.anticheat.on_player_setback(
                            player.profile.uuid,
                            world_name.as_str(),
                            safe_loc,
                        );
                    }
                }
                committed
            };
            if let Some((world_name, old_chunk, setback_seq)) = applied {
                if player.teleport_seq.load(Ordering::Acquire) != setback_seq {
                    return outcome;
                }
                player.mark_movement_synced(&world_name, safe_loc);
                if old_chunk != safe_loc.chunk_pos() {
                    crate::play::handler::sync_chunks_around_current_state_ext(
                        server, player, true, true,
                    );
                    server.sync_player_visibility_for_target(player);
                }
                // Self-heal any client ghost block / door / slab desync around the violation site
                // so a stale client-predicted block cannot trigger a Fly/Phase setback loop.
                if should_resync_blocks_on_setback {
                    if let Some(w) = server.worlds.get_world(&world_name) {
                        let center = attempted_to.unwrap_or(safe_loc);
                        let cx = center.x.floor() as i32;
                        let cy = center.y.floor() as i32;
                        let cz = center.z.floor() as i32;
                        for dx in -1..=1 {
                            for dy in -1..=1 {
                                let by = cy + dy;
                                if !(0..256).contains(&by) {
                                    continue;
                                }
                                for dz in -1..=1 {
                                    let bpos = BlockPos::new(cx + dx, by, cz + dz);
                                    if let Some(bstate) = w.get_block_if_loaded_or_empty(bpos) {
                                        player.send(PlayClientbound::BlockChange {
                                            location: bpos,
                                            block_state: bstate,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                if player.teleport_seq.load(Ordering::Acquire) != setback_seq {
                    return outcome;
                }
                // Refresh setback grace right before sending `PlayerPositionAndLook` so chunk-sync
                // time does not eat into the setback grace ticks.
                server
                    .anticheat
                    .on_player_setback(player.profile.uuid, &world_name, safe_loc);
                player.send(PlayClientbound::PlayerPositionAndLook {
                    x: safe_loc.x,
                    y: safe_loc.y,
                    z: safe_loc.z,
                    yaw: safe_loc.yaw,
                    pitch: safe_loc.pitch,
                    flags: 0,
                });
                drop(tp_guard);
                player.mark_movement_synced(&world_name, safe_loc);
                let (fx, fy, fz) = safe_loc.fixed_point_xyz();
                let yaw_b = safe_loc.yaw_byte();
                let pitch_b = safe_loc.pitch_byte();
                server.broadcast_world_except(
                    &world_name,
                    player.profile.uuid,
                    PlayClientbound::EntityTeleport {
                        entity_id: player.entity_id,
                        x: fx,
                        y: fy,
                        z: fz,
                        yaw: yaw_b,
                        pitch: pitch_b,
                        on_ground: safe_loc.on_ground,
                    },
                );
                server.broadcast_world_except(
                    &world_name,
                    player.profile.uuid,
                    PlayClientbound::EntityHeadLook {
                        entity_id: player.entity_id,
                        head_yaw: yaw_b,
                    },
                );
                if server.is_anticheat_enabled() {
                    server.emit_nearby_entity_teleport_tx(player, fx, fy, fz);
                }
                server.sync_carried_passenger(player.profile.uuid, &world_name, safe_loc);
            }
        } else if had_setback_violation && !outcome.cancelled && !teleported_by_listener {
            if let Some(original_to) = attempted_to {
                server
                    .anticheat
                    .revert_cancelled_setback(player.profile.uuid, original_to);
            }
        }
    }

    outcome
}
