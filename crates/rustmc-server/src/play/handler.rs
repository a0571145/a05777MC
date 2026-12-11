//! Play state serverbound packet dispatcher with multi-world scoping, core anticheat hooks,
//! and commercial gameplay events.

use crate::anticheat_bridge::{
    process_violations, process_violations_with_movement, SingleWorldBlockLookup,
};
use crate::combat::{self, HurtFrameDecision, MeleeAttackInput};
use crate::entities::ArrowEntry;
use crate::server::{
    chunks_in_radius, deposit_into_container_slots, ActiveItemUse, ActiveItemUseKind,
    ConnectedPlayer, OpenContainer, ServerInner, CONTAINER_CHEST_SLOTS,
};
use rand::Rng;
use rustmc_plugin::{
    BlockBreakEvent, BlockPlaceEvent, Cancellable, CommandDispatchResult, CommandSender,
    DamageCause, EntityDismountEvent, InventoryClickEvent, InventoryCloseEvent, PermissionProvider,
    PlayerChatEvent, PlayerCommandPreprocessEvent, PlayerDamageEvent, PlayerDropItemEvent,
    PlayerInteractEntityEvent, PlayerInteractEvent, PlayerMoveEvent, PlayerRespawnEvent,
    PlayerShootBowEvent, PluginMessageEvent, ServerHandle,
};
use rustmc_protocol::{
    decode_mc_brand, steer_flags, ClientStatusAction, EntityActionKind, PlayClientbound,
    PlayServerbound, ProtocolVersion, UseEntityAction, MC_BRAND_CHANNEL,
};
use rustmc_types::{
    BlockPos, BlockState, ChatComponent, ChunkPos, Direction, GameMode, ItemStack, Location, Slot,
};
use rustmc_world::block;
use rustmc_world::entity::HOTBAR_START;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Dispatches an incoming `PlayServerbound` packet for a connected player.
pub fn handle_play_packet(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    packet: PlayServerbound,
) {
    match packet {
        PlayServerbound::KeepAlive { keep_alive_id } => {
            handle_keep_alive(server, player, keep_alive_id);
        }
        PlayServerbound::ChatMessage { message } => {
            handle_chat_or_command(server, player, message);
        }
        PlayServerbound::UseEntity {
            target_entity_id,
            action,
        } => {
            player.is_digging.store(false, Ordering::Relaxed);
            player.last_action_packet_ms.store(
                server.anticheat.elapsed_ms().saturating_add(1),
                Ordering::Relaxed,
            );
            handle_use_entity(server, player, target_entity_id, action);
        }
        PlayServerbound::Player { on_ground } => {
            let mut to = player.state.read().location;
            to.on_ground = on_ground;
            handle_movement(server, player, to, true, false);
        }
        PlayServerbound::PlayerPosition {
            x,
            feet_y,
            z,
            on_ground,
        } => {
            let prev = player.state.read().location;
            let to = Location::new(x, feet_y, z, prev.yaw, prev.pitch, on_ground);
            handle_movement(server, player, to, true, true);
        }
        PlayServerbound::PlayerLook {
            yaw,
            pitch,
            on_ground,
        } => {
            let prev = player.state.read().location;
            let to = Location::new(prev.x, prev.y, prev.z, yaw, pitch, on_ground);
            handle_movement(server, player, to, true, false);
        }
        PlayServerbound::PlayerPositionAndLook {
            x,
            feet_y,
            z,
            yaw,
            pitch,
            on_ground,
        } => {
            let to = Location::new(x, feet_y, z, yaw, pitch, on_ground);
            handle_movement(server, player, to, true, true);
        }
        PlayServerbound::PlayerDigging {
            status,
            location,
            face,
        } => {
            player.last_action_packet_ms.store(
                server.anticheat.elapsed_ms().saturating_add(1),
                Ordering::Relaxed,
            );
            handle_digging(server, player, status, location, face);
        }
        PlayServerbound::PlayerBlockPlacement {
            location,
            face,
            held_item,
            cursor_y,
            ..
        } => {
            player.is_digging.store(false, Ordering::Relaxed);
            player.last_action_packet_ms.store(
                server.anticheat.elapsed_ms().saturating_add(1),
                Ordering::Relaxed,
            );
            handle_block_placement(server, player, location, face, held_item, cursor_y);
        }
        PlayServerbound::HeldItemChange { slot } => {
            let violations = server.anticheat.check_held_slot(player.profile.uuid, slot);
            let outcome = process_violations(server, player, violations);
            if outcome.cancelled || outcome.kicked {
                if !outcome.kicked {
                    let current_slot = player.state.read().inventory.held_slot();
                    player.send(PlayClientbound::HeldItemChange {
                        slot: current_slot as i8,
                    });
                }
                return;
            }
            if (0..=8).contains(&slot) {
                player.is_digging.store(false, Ordering::Relaxed);
                let _ = server.clear_active_item_use(player);
                let item = {
                    let mut st = player.state.write();
                    st.inventory.set_held_slot(slot as u8);
                    st.inventory.held_item().clone()
                };
                let world_name = player.world.read().clone();
                server.broadcast_world_except(
                    &world_name,
                    player.profile.uuid,
                    PlayClientbound::EntityEquipment {
                        entity_id: player.entity_id,
                        slot: 0,
                        item,
                    },
                );
            }
        }
        PlayServerbound::Animation => {
            if player.is_dead.load(Ordering::Acquire) {
                return;
            }
            let (gamemode, held_item) = {
                let st = player.state.read();
                (st.gamemode, st.inventory.held_item().clone())
            };
            if gamemode == GameMode::Spectator {
                return;
            }
            let prev_action_ms = player.last_action_packet_ms.load(Ordering::Relaxed);
            let now_ms = server.anticheat.elapsed_ms().saturating_add(1);
            let mut active_digging = player.is_digging.load(Ordering::Relaxed);
            if active_digging {
                let last_dig_ms = player.last_dig_swing_ms.load(Ordering::Relaxed);
                if last_dig_ms != 0 && now_ms.saturating_sub(last_dig_ms) > 500 {
                    player.is_digging.store(false, Ordering::Relaxed);
                    active_digging = false;
                } else {
                    player.last_dig_swing_ms.store(now_ms, Ordering::Relaxed);
                }
            }
            if !active_digging
                && (prev_action_ms == 0 || now_ms.saturating_sub(prev_action_ms) > 60)
            {
                let mut interact_ev = PlayerInteractEvent {
                    uuid: player.profile.uuid,
                    item: held_item,
                    clicked_block: None,
                    face: None,
                    is_right_click: false,
                    cancelled: false,
                };
                server.events.fire(&mut interact_ev);
            }

            let world_name = player.world.read().clone();
            server.broadcast_world_except(
                &world_name,
                player.profile.uuid,
                PlayClientbound::Animation {
                    entity_id: player.entity_id,
                    animation: 0,
                },
            );
        }
        PlayServerbound::EntityAction { action, .. } => {
            let has_blindness = player
                .effect_amplifier(15, server.current_tick())
                .is_some();
            let (sneaking, sprinting) = {
                let mut st = player.state.write();
                match action {
                    EntityActionKind::StartSneaking => {
                        st.sneaking = true;
                        st.sprinting = false;
                    }
                    EntityActionKind::StopSneaking => st.sneaking = false,
                    EntityActionKind::StartSprinting => {
                        let food_ok = st.food > 6
                            || !matches!(st.gamemode, GameMode::Survival | GameMode::Adventure);
                        st.sprinting = !st.sneaking && food_ok && !has_blindness;
                    }
                    EntityActionKind::StopSprinting => st.sprinting = false,
                    _ => {}
                }
                (st.sneaking, st.sprinting)
            };
            let metadata = player.current_metadata();
            server
                .anticheat
                .set_player_sneaking(player.profile.uuid, sneaking);
            server
                .anticheat
                .set_player_sprinting(player.profile.uuid, sprinting);

            let world_name = player.world.read().clone();
            server.broadcast_world_except(
                &world_name,
                player.profile.uuid,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata,
                },
            );
        }
        PlayServerbound::CloseWindow { window_id } => {
            let cur = player.open_window_id.load(Ordering::Acquire);
            if window_id == 0 || cur == window_id {
                player.open_window_id.store(0, Ordering::Release);
                server.set_player_open_container(player, None);
                *player.gui_window_slots.lock() = None;
                player.gui_seq.fetch_add(1, Ordering::Release);
                server.return_cursor_item(player);
                let mut ev = InventoryCloseEvent {
                    uuid: player.profile.uuid,
                    window_id,
                };
                server.events.fire(&mut ev);
            }
        }
        PlayServerbound::ClickWindow {
            window_id,
            slot,
            button,
            action_number,
            mode,
            clicked_item,
        } => {
            player.is_digging.store(false, Ordering::Relaxed);
            let gui_seq_before = player.gui_seq.load(Ordering::Acquire);
            let mut ev = InventoryClickEvent {
                uuid: player.profile.uuid,
                window_id,
                slot,
                button,
                mode,
                clicked_item,
                cancelled: false,
            };
            server.events.fire(&mut ev);
            if ev.cancelled {
                if player.protocol_version < 755 {
                    player.send(PlayClientbound::ConfirmTransaction {
                        window_id: window_id as i8,
                        action_number,
                        accepted: false,
                    });
                }
                if player.gui_seq.load(Ordering::Acquire) != gui_seq_before {
                    // On 1.17.1+ (>= 755), also resync player inventory & offhand if swapped before cursor.
                    if player.protocol_version >= 755 {
                        let inv_slots = player.state.read().inventory.slots().to_vec();
                        player.send(PlayClientbound::WindowItems {
                            window_id: 0,
                            slots: inv_slots,
                        });
                        if mode == 2 && button == 40 {
                            player.send(PlayClientbound::SetSlot {
                                window_id: 0,
                                slot: 45,
                                item: None,
                            });
                        }
                    }
                    // On 1.8.9–1.16.5 clients, clicking a slot locally picks up the item onto the
                    // cursor even when the plugin immediately opens/closes a GUI; always sync the
                    // authoritative cursor item so no ghost item lingers on the mouse cursor.
                    let cursor_now = player.cursor_item.lock().clone();
                    player.send(PlayClientbound::SetSlot {
                        window_id: -1,
                        slot: -1,
                        item: cursor_now,
                    });
                    return;
                }
                let inv_slots = player.state.read().inventory.slots().to_vec();
                player.send(PlayClientbound::WindowItems {
                    window_id: 0,
                    slots: inv_slots,
                });
                if window_id != 0 {
                    let open_opt = player.open_container.lock().clone();
                    if let Some(open) = open_opt {
                        let resolved = match open {
                            OpenContainer::WorldChest {
                                window_id: wid,
                                world,
                                pos,
                            } => server
                                .world_chests
                                .get(&(world, pos))
                                .map(|r| (wid, Arc::clone(r.value()))),
                            OpenContainer::EnderChest {
                                window_id: wid,
                                owner,
                                ..
                            } => Some((wid, server.ender_chest_arc(owner))),
                        };
                        if let Some((expected_wid, container_arc)) = resolved {
                            if expected_wid == window_id {
                                let cslots = container_arc.lock().to_vec();
                                player.send(PlayClientbound::WindowItems {
                                    window_id,
                                    slots: cslots,
                                });
                            }
                        }
                    } else {
                        let gui_slots = player.gui_window_slots.lock().clone();
                        if let Some((wid, cached_slots)) = gui_slots {
                            if wid == window_id {
                                player.send(PlayClientbound::WindowItems {
                                    window_id,
                                    slots: cached_slots,
                                });
                            }
                        }
                    }
                }
                if mode == 2 && button == 40 && player.protocol_version >= 107 {
                    player.send(PlayClientbound::SetSlot {
                        window_id: 0,
                        slot: 45,
                        item: None,
                    });
                }
                // Send cursor SetSlot(-1, -1) AFTER all WindowItems packets so 1.17.1+
                // carried_item in WindowItems does not wipe the player's cursor item.
                let cursor_now = player.cursor_item.lock().clone();
                player.send(PlayClientbound::SetSlot {
                    window_id: -1,
                    slot: -1,
                    item: cursor_now,
                });
            } else {
                // Drop `open_container` guard BEFORE calling `handle_container_click` (Rust 2021
                // `if let` temporaries otherwise live through the branch and deadlock `close_window`!).
                let open_opt = player.open_container.lock().clone();
                if let Some(open) = open_opt {
                    handle_container_click(
                        server,
                        player,
                        &open,
                        window_id,
                        slot,
                        button,
                        action_number,
                        mode,
                    );
                } else if window_id == 0 {
                    handle_player_inventory_click(
                        server,
                        player,
                        slot,
                        button,
                        action_number,
                        mode,
                    );
                } else if player.protocol_version < 755 {
                    player.send(PlayClientbound::ConfirmTransaction {
                        window_id: window_id as i8,
                        action_number,
                        accepted: false,
                    });
                } else {
                    let inv_slots = player.state.read().inventory.slots().to_vec();
                    player.send(PlayClientbound::WindowItems {
                        window_id: 0,
                        slots: inv_slots,
                    });
                    let gui_slots = player.gui_window_slots.lock().clone();
                    if let Some((wid, cached_slots)) = gui_slots {
                        if wid == window_id {
                            player.send(PlayClientbound::WindowItems {
                                window_id,
                                slots: cached_slots,
                            });
                        }
                    }
                    let cursor_now = player.cursor_item.lock().clone();
                    player.send(PlayClientbound::SetSlot {
                        window_id: -1,
                        slot: -1,
                        item: cursor_now,
                    });
                }
            }
        }
        PlayServerbound::CreativeInventoryAction { slot, clicked_item } => {
            if player.is_dead.load(Ordering::Acquire) {
                return;
            }
            let sanitized_item: Slot = clicked_item.and_then(|mut s| {
                if s.item_id <= 0 || s.count <= 0 {
                    None
                } else {
                    s.count = s.count.clamp(1, 64);
                    Some(s)
                }
            });

            if slot == -1 {
                if player.state.read().gamemode == GameMode::Creative {
                    if let Some(item) = sanitized_item {
                        let mut drop_ev = PlayerDropItemEvent {
                            uuid: player.profile.uuid,
                            slot: 0,
                            item,
                            cancelled: false,
                        };
                        server.events.fire(&mut drop_ev);
                        if !drop_ev.cancelled && !drop_ev.item.is_empty() {
                            let world_name = player.world.read().clone();
                            drop_item_from_player(server, player, &world_name, drop_ev.item);
                        }
                    }
                }
                return;
            }

            let mut armor_rejected: Option<(usize, Slot)> = None;
            let eq_slot = {
                let mut st = player.state.write();
                if st.gamemode == GameMode::Creative && (5..45).contains(&slot) {
                    let idx = slot as usize;
                    let armor_ok = sanitized_item
                        .as_ref()
                        .is_none_or(|s| is_valid_armor_for_slot(idx, s.item_id));
                    if !armor_ok {
                        armor_rejected = Some((idx, st.inventory.get_slot(idx).clone()));
                        None
                    } else {
                        st.inventory.set_slot(idx, sanitized_item.clone());
                        let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                        match idx {
                            8 => Some(1i16),
                            7 => Some(2i16),
                            6 => Some(3i16),
                            5 => Some(4i16),
                            _ if idx == held_idx => Some(0i16),
                            _ => None,
                        }
                    }
                } else {
                    None
                }
            };
            if let Some((idx, existing)) = armor_rejected {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: idx as i16,
                    item: existing,
                });
                return;
            }
            if let Some(eq) = eq_slot {
                if eq == 0 || !player.invisible.load(Ordering::Relaxed) {
                    let world_name = player.world.read().clone();
                    server.broadcast_world_except(
                        &world_name,
                        player.profile.uuid,
                        PlayClientbound::EntityEquipment {
                            entity_id: player.entity_id,
                            slot: eq,
                            item: sanitized_item,
                        },
                    );
                }
            }
        }
        PlayServerbound::PlayerAbilities(abilities) => {
            let (allow_flying, now_flying, spoofed_flight, server_abilities) = {
                let mut st = player.state.write();
                if st.abilities.allow_flying {
                    st.abilities.flying = abilities.flying;
                    (true, st.abilities.flying, false, st.abilities)
                } else {
                    (false, false, abilities.flying, st.abilities)
                }
            };
            server
                .anticheat
                .set_player_flight(player.profile.uuid, allow_flying, now_flying);
            if spoofed_flight {
                let violations = server
                    .anticheat
                    .check_flight_ability(player.profile.uuid, true);
                let outcome = process_violations(server, player, violations);
                if !outcome.kicked {
                    player.send(PlayClientbound::PlayerAbilities(server_abilities));
                }
            }
        }
        PlayServerbound::TabComplete { text, .. } => {
            handle_tab_complete(server, player, &text);
        }
        PlayServerbound::ClientSettings {
            view_distance,
            displayed_skin_parts,
            ..
        } => {
            let server_cap = server.config.world.view_distance.clamp(2, 16);
            let (old_vd, new_vd) = {
                let mut st = player.state.write();
                let old = st.view_distance;
                let vd = (view_distance.max(2) as u8).clamp(2, server_cap);
                st.view_distance = vd;
                st.skin_parts = displayed_skin_parts;
                (old, vd)
            };
            let metadata = player.current_metadata();
            let world_name = player.world.read().clone();
            server.broadcast_world_except(
                &world_name,
                player.profile.uuid,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata,
                },
            );
            if new_vd != old_vd {
                let now = Instant::now();
                let cooldown = Duration::from_millis(500);
                let should_stream_now = {
                    let mut last = player.last_client_settings_stream.lock();
                    if last.is_none_or(|ts| now.duration_since(ts) >= cooldown) {
                        *last = Some(now);
                        if player.chunk_resync_due.lock().take().is_some() {
                            let _ = server.pending_chunk_resync_count.try_update(
                                Ordering::AcqRel,
                                Ordering::Acquire,
                                |cur| Some(cur.saturating_sub(1)),
                            );
                        }
                        true
                    } else {
                        // Coalesce throttled view-distance updates so the 20 TPS tick loop
                        // ALWAYS streams the missing chunks once the 500ms cooldown elapses.
                        if let Some(prev_ts) = *last {
                            let mut due = player.chunk_resync_due.lock();
                            let was_none = due.is_none();
                            *due = Some(prev_ts + cooldown);
                            if was_none {
                                server
                                    .pending_chunk_resync_count
                                    .fetch_add(1, Ordering::Release);
                            }
                        }
                        false
                    }
                };
                if should_stream_now {
                    sync_chunks_around_current_state(server, player);
                }
            }
        }
        PlayServerbound::ClientStatus { action } => {
            if action == ClientStatusAction::PerformRespawn {
                if !player.awaiting_client_respawn.swap(false, Ordering::AcqRel) {
                    return;
                }
                // Keep `is_dead` and `death_in_progress` true throughout `PlayerRespawnEvent`
                // and health/location restore so nested hits or `set_health` during respawn
                // callbacks cannot prematurely clear `is_dead` or trigger death at 0 HP.
                player.is_dead.store(true, Ordering::Release);
                player.death_in_progress.store(true, Ordering::Release);
                struct ClearDeathGuard<'a>(&'a std::sync::atomic::AtomicBool);
                impl Drop for ClearDeathGuard<'_> {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _death_guard = ClearDeathGuard(&player.death_in_progress);
                player.is_digging.store(false, Ordering::Relaxed);
                player.reset_fall();
                *player.absorption.lock() = 0.0;
                *player.last_vy.lock() = 0.0;
                *player.regen_ticks.lock() = 0;
                let _ = player.active_item_use.lock().take();
                server.detach_all_links(player.profile.uuid);
                let prev_wid = player.open_window_id.swap(0, Ordering::AcqRel);
                if prev_wid != 0 {
                    player.send(PlayClientbound::CloseWindow {
                        window_id: prev_wid,
                    });
                }
                server.set_player_open_container(player, None);
                *player.gui_window_slots.lock() = None;
                player.gui_seq.fetch_add(1, Ordering::Release);
                *player.cursor_item.lock() = None;
                player.send(PlayClientbound::SetSlot {
                    window_id: -1,
                    slot: -1,
                    item: None,
                });

                // Apply default respawn vital/effect/invisibility resets BEFORE firing
                // `PlayerRespawnEvent` so plugin-applied health, effects, or invisibility
                // during respawn callbacks are preserved.
                {
                    let mut st = player.state.write();
                    st.health = 20.0;
                    st.food = 20;
                    st.food_saturation = 5.0;
                    st.sneaking = false;
                    st.sprinting = false;
                }
                if player.invisible.load(Ordering::Relaxed) {
                    server.set_invisible(player.profile.uuid, false);
                }
                server.clear_potion_effects(player.profile.uuid);
                server.anticheat.on_player_respawn(player.profile.uuid);

                let cur_world = player.world.read().clone();
                let default_loc = server
                    .worlds
                    .get_world(&cur_world)
                    .map(|w| w.spawn_location())
                    .unwrap_or_else(|| server.default_world().spawn_location());
                let mut respawn_ev = PlayerRespawnEvent {
                    uuid: player.profile.uuid,
                    respawn_world: cur_world,
                    respawn_location: default_loc,
                };
                server.events.fire(&mut respawn_ev);

                let cur_world = player.world.read().clone();

                // Cross-world respawn: delegate to `transfer_player_world_internal(..., force_respawn=true)`
                // so `Respawn`, `ChangeGameState(13)`, `SetCenterChunk`, chunk batch, and inventory are sent ONCE.
                if respawn_ev.respawn_world != cur_world {
                    if server.transfer_player_world_internal(
                        player.profile.uuid,
                        &respawn_ev.respawn_world,
                        respawn_ev.respawn_location,
                        true,
                    ) {
                        player.reset_hurt_frames();
                        player.is_dead.store(false, Ordering::Release);
                        return;
                    }
                    if player.disconnect_flag.load(Ordering::Acquire) {
                        return;
                    }
                }

                // Same-world respawn (or fallback if respawn_world was not loaded):
                // Serialize under `player.chunk_stream_lock`, explicitly unload old chunks on
                // `< 1.16` (1.8.9 `handleRespawn` does NOT recreate `WorldClient` when dimension
                // is unchanged), stream respawn chunks, and force `DestroyEntities` + fresh
                // `SpawnPlayer` on other viewers so dead `EntityOtherPlayerMP`s do not stay invisible.
                let target_w = server
                    .worlds
                    .get_world(&cur_world)
                    .unwrap_or_else(|| server.default_world());
                let dest_loc = respawn_ev.respawn_location;
                let dest_chunk = dest_loc.chunk_pos();
                let view_distance = player.state.read().view_distance;
                let radius = (view_distance as i32).clamp(2, 16);
                let respawn_chunks = chunks_in_radius(dest_chunk, radius);
                let player_ver = ProtocolVersion {
                    protocol: player.protocol_version,
                };
                let mut prepared = Vec::with_capacity(respawn_chunks.len());
                for cpos in &respawn_chunks {
                    if let Some(frames) = server.get_or_encode_chunk_wire_frames(
                        &target_w,
                        *cpos,
                        player_ver,
                        player.compression_threshold,
                    ) {
                        prepared.push((*cpos, frames));
                    }
                }

                let concurrent_world_move = {
                    let _stream_guard = player.chunk_stream_lock.lock();
                    if player.disconnect_flag.load(Ordering::Acquire) {
                        return;
                    }
                    let live_world = player.world.read().clone();
                    if live_world != cur_world {
                        Some((live_world, player.state.read().location))
                    } else {
                        if player.chunk_resync_due.lock().take().is_some() {
                            let _ = server.pending_chunk_resync_count.try_update(
                                Ordering::AcqRel,
                                Ordering::Acquire,
                                |cur| Some(cur.saturating_sub(1)),
                            );
                        }
                        let client_clears_world = player.protocol_version >= 735;
                        server.clear_viewer_tracking(player, &cur_world, !client_clears_world);

                        let (
                            old_chunks,
                            gamemode,
                            abilities,
                            health,
                            food,
                            sat,
                            held_slot,
                            inv_slots,
                        ) = {
                            let mut st = player.state.write();
                            let old: Vec<ChunkPos> = st.loaded_chunks.drain().collect();
                            st.location = dest_loc;
                            player.teleport_seq.fetch_add(1, Ordering::Release);
                            (
                                old,
                                st.gamemode,
                                st.abilities,
                                st.health,
                                st.food,
                                st.food_saturation,
                                st.inventory.held_slot(),
                                st.inventory.slots().to_vec(),
                            )
                        };
                        server
                            .anticheat
                            .on_player_teleport(player.profile.uuid, &cur_world, dest_loc);
                        player.mark_movement_synced(&cur_world, dest_loc);
                        player.reset_hurt_frames();
                        player.is_dead.store(false, Ordering::Release);

                        player.send(PlayClientbound::Respawn {
                            dimension: target_w.dimension(),
                            difficulty: target_w.difficulty(),
                            gamemode,
                            level_type: target_w.level_type().to_string(),
                        });
                        if player.protocol_version >= 765 {
                            player.send(PlayClientbound::ChangeGameState {
                                reason: 13,
                                value: 0.0,
                            });
                        }
                        player.send(PlayClientbound::ServerDifficulty {
                            difficulty: target_w.difficulty(),
                        });
                        player.send(PlayClientbound::SpawnPosition {
                            location: target_w.spawn_location().block_pos(),
                        });
                        player.send(PlayClientbound::PlayerAbilities(abilities));
                        player.send(PlayClientbound::UpdateHealth {
                            health,
                            food,
                            food_saturation: sat,
                        });
                        player.send(PlayClientbound::HeldItemChange {
                            slot: held_slot as i8,
                        });
                        player.send(PlayClientbound::TimeUpdate {
                            world_age: target_w.world_age(),
                            time_of_day: target_w.time_of_day(),
                        });
                        player.send(PlayClientbound::WindowItems {
                            window_id: 0,
                            slots: inv_slots,
                        });

                        if !client_clears_world {
                            for cpos in old_chunks {
                                if let Err(true) = player.try_send(PlayClientbound::ChunkData {
                                    chunk_x: cpos.x,
                                    chunk_z: cpos.z,
                                    ground_up_continuous: true,
                                    primary_bit_mask: 0,
                                    data: Vec::new(),
                                }) {
                                    player.kick(ChatComponent::from_legacy_str(
                                        server.config.language.tr(
                                            "§c网络连接拥塞，区块同步超时。",
                                            "§cNetwork congested: chunk sync timed out.",
                                        ),
                                    ));
                                    return;
                                }
                            }
                        }

                        let sent_chunks = player.send_preframed_chunk_batch(Some(dest_chunk), prepared);
                        if !sent_chunks.is_empty() {
                            let mut st = player.state.write();
                            for cpos in sent_chunks {
                                st.loaded_chunks.insert(cpos);
                            }
                        }

                        player.send(PlayClientbound::PlayerPositionAndLook {
                            x: dest_loc.x,
                            y: dest_loc.y,
                            z: dest_loc.z,
                            yaw: dest_loc.yaw,
                            pitch: dest_loc.pitch,
                            flags: 0,
                        });
                        player.mark_movement_synced(&cur_world, dest_loc);

                        // Re-sync world players, NPCs, holograms, dropped items, mobs, and passenger links
                        // into the freshly loaded respawn chunks.
                        server.sync_viewer_tracking(player);
                        server.send_world_passenger_links_to(player, &cur_world);
                        None
                    }
                };
                if let Some((live_world, live_loc)) = concurrent_world_move {
                    if server.transfer_player_world_internal(
                        player.profile.uuid,
                        &live_world,
                        live_loc,
                        true,
                    ) {
                        player.reset_hurt_frames();
                        player.is_dead.store(false, Ordering::Release);
                        server.force_respawn_player_to_trackers(player);
                        server.broadcast_world(
                            &live_world,
                            PlayClientbound::EntityMetadata {
                                entity_id: player.entity_id,
                                metadata: player.current_metadata(),
                            },
                        );
                    }
                    return;
                }

                // Force DestroyEntities + fresh SpawnPlayer on other viewers in `cur_world` so
                // 1.8.9 clients never keep a deleted/tilted `EntityOtherPlayerMP` after death.
                server.force_respawn_player_to_trackers(player);
                server.broadcast_world(
                    &cur_world,
                    PlayClientbound::EntityMetadata {
                        entity_id: player.entity_id,
                        metadata: player.current_metadata(),
                    },
                );
            }
        }
        PlayServerbound::PluginMessage { channel, data } => {
            if channel.eq_ignore_ascii_case("BungeeCord")
                || channel.eq_ignore_ascii_case("bungeecord:main")
            {
                let allowed = server.config.bungeecord.enabled
                    && player.state.read().bungee_forwarded;
                if !allowed {
                    tracing::debug!(
                        player = %player.profile.name,
                        channel = %channel,
                        "dropped forged BungeeCord plugin message from non-forwarded client"
                    );
                    return;
                }
            }
            if channel == MC_BRAND_CHANNEL {
                if let Ok(brand) = decode_mc_brand(&data) {
                    player.state.write().client_brand = Some(brand);
                }
            }
            let mut ev = PluginMessageEvent {
                uuid: player.profile.uuid,
                channel,
                data,
                cancelled: false,
            };
            server.events.fire(&mut ev);
        }
        PlayServerbound::SteerVehicle { flags, .. } => {
            if (flags & steer_flags::UNMOUNT) != 0 {
                if let Some(vehicle_uuid) = server.get_vehicle(player.profile.uuid) {
                    let mut ev = EntityDismountEvent {
                        passenger_uuid: player.profile.uuid,
                        vehicle_uuid,
                        cancelled: false,
                    };
                    server.events.fire(&mut ev);
                    if !ev.is_cancelled() {
                        let _ = server.eject_passenger(vehicle_uuid);
                    } else if let Some(vehicle) = server.player(vehicle_uuid) {
                        let world_name = player.world.read().clone();
                        server.broadcast_attach_to_world(
                            &world_name,
                            player.entity_id,
                            vehicle.entity_id.0,
                        );
                    }
                }
            }
        }
        PlayServerbound::Spectate { .. } | PlayServerbound::ResourcePackStatus { .. } => {}
    }
}

fn handle_keep_alive(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    keep_alive_id: i32,
) {
    let rtt_ms = {
        let mut pending = player.pending_keep_alives.write();
        if let Some(pos) = pending.iter().position(|&(id, _)| id == keep_alive_id) {
            let (_, sent_at) = pending[pos];
            pending.drain(..=pos);
            *player.last_keep_alive_ack.write() = Instant::now();
            Some(sent_at.elapsed().as_millis().min(i32::MAX as u128) as i32)
        } else {
            None
        }
    };
    if let Some(ping) = rtt_ms {
        player.state.write().ping = ping;
        let clamped_sample = (ping.max(0) as u32).min(1000);
        let ac_ping = {
            let mut smoothed = player.smoothed_ac_ping_ms.lock();
            let next = match *smoothed {
                Some(prev) => (prev.saturating_mul(3).saturating_add(clamped_sample)) / 4,
                None => clamped_sample,
            }
            .min(1000);
            *smoothed = Some(next);
            next
        };
        server.anticheat.on_player_ping(player.profile.uuid, ac_ping);
        let prev_sent = player.last_broadcast_ping.load(Ordering::Relaxed);
        if prev_sent == i32::MIN || (ping - prev_sent).abs() >= 3 {
            server.ping_dirty_players.insert(player.profile.uuid);
        }
    }
}

fn handle_chat_or_command(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    message: String,
) {
    let lang = server.config.language;
    if message.encode_utf16().count() > 256 {
        player.kick(ChatComponent::from_legacy_str(lang.tr(
            "§c聊天或指令消息过长（最多 256 个字符）。",
            "§cChat or command message is too long (max 256 characters).",
        )));
        return;
    }
    if message.chars().any(|c| c == '§' || c < ' ' || c == '\x7f') {
        player.kick(ChatComponent::from_legacy_str(lang.tr(
            "§c聊天消息包含非法字符。",
            "§cIllegal characters in chat.",
        )));
        return;
    }

    let uuid = player.profile.uuid;
    let username = player.profile.name.clone();

    if message.starts_with('/') {
        let mut ev = PlayerCommandPreprocessEvent {
            uuid,
            username: username.clone(),
            command_line: message,
            cancelled: false,
        };
        server.events.fire(&mut ev);
        if ev.cancelled {
            return;
        }

        let sender = CommandSender::Player {
            uuid,
            name: username,
        };
        let handle: Arc<dyn ServerHandle> = Arc::clone(server) as Arc<dyn ServerHandle>;
        let perms: Arc<dyn PermissionProvider> =
            Arc::clone(&server.permissions) as Arc<dyn PermissionProvider>;
        let bungee = server.bungee_api();

        match server.commands.dispatch_with_services(
            sender,
            &ev.command_line,
            handle,
            perms,
            bungee,
            Arc::clone(&server.services),
        ) {
            CommandDispatchResult::Executed => {}
            CommandDispatchResult::UnknownCommand(cmd) => {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cUnknown command \"{cmd}\". Type /help for help.")
                    } else {
                        format!("§c未知指令 \"{cmd}\"，请输入 /help 查看可用指令。")
                    }),
                );
            }
            CommandDispatchResult::NoPermission(perm) => {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cYou don't have permission to run this command (requires: {perm}).")
                    } else {
                        format!("§c你没有权限执行此指令（需要权限：{perm}）。")
                    }),
                );
            }
            CommandDispatchResult::Error(err) => {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cCommand failed: {err}")
                    } else {
                        format!("§c指令执行出错：{err}")
                    }),
                );
            }
        }
    } else {
        if message.trim().is_empty() {
            return;
        }
        let mut ev = PlayerChatEvent {
            uuid,
            username,
            message,
            formatted: None,
            cancelled: false,
        };
        server.events.fire(&mut ev);
        if ev.cancelled {
            return;
        }
        let formatted = ev
            .formatted
            .unwrap_or_else(|| ChatComponent::text(format!("<{}> {}", ev.username, ev.message)));
        server.broadcast(formatted);
    }
}

fn player_eye_pos(player: &ConnectedPlayer, loc: Location, sneaking: bool) -> (f64, f64, f64) {
    let eye_h = if sneaking {
        if player.protocol_version >= 477 {
            1.27
        } else {
            1.54
        }
    } else {
        1.62
    };
    (loc.x, loc.y + eye_h, loc.z)
}

fn block_center_dist_sq(eye: (f64, f64, f64), pos: BlockPos) -> f64 {
    let dx = eye.0 - (pos.x as f64 + 0.5);
    let dy = eye.1 - (pos.y as f64 + 0.5);
    let dz = eye.2 - (pos.z as f64 + 0.5);
    dx * dx + dy * dy + dz * dz
}

fn eye_to_aabb_dist_sq(eye: (f64, f64, f64), aabb: &rustmc_anticheat::Aabb) -> f64 {
    let cx = eye.0.clamp(aabb.min_x, aabb.max_x);
    let cy = eye.1.clamp(aabb.min_y, aabb.max_y);
    let cz = eye.2.clamp(aabb.min_z, aabb.max_z);
    let dx = eye.0 - cx;
    let dy = eye.1 - cy;
    let dz = eye.2 - cz;
    dx * dx + dy * dy + dz * dz
}

fn mob_aabb_for(mob_type: u8, loc: Location) -> rustmc_anticheat::Aabb {
    let (half_w, height) = match mob_type {
        99 => (0.7, 2.9),  // Iron Golem
        60 => (0.2, 0.3),  // Silverfish
        63 => (8.0, 4.0),  // Ender Dragon
        55 | 62 => (1.0, 2.0), // Slime / Magma Cube
        _ => (0.45, 1.8),
    };
    rustmc_anticheat::Aabb::new(
        loc.x - half_w,
        loc.y,
        loc.z - half_w,
        loc.x + half_w,
        loc.y + height,
        loc.z + half_w,
    )
}

fn object_aabb_for(kind: i8, loc: Location) -> rustmc_anticheat::Aabb {
    let (half_w, height) = match kind {
        63 | 64 => (0.5, 1.0), // Fireball / SmallFireball
        50 => (0.49, 0.98),    // PrimedTNT
        _ => (0.35, 0.7),
    };
    rustmc_anticheat::Aabb::new(
        loc.x - half_w,
        loc.y,
        loc.z - half_w,
        loc.x + half_w,
        loc.y + height,
        loc.z + half_w,
    )
}

/// Checks server-authoritative ground support beneath `loc`'s `±0.3` footprint using a single
/// [`rustmc_world::World::sample_block_box`] call (at most 1 chunk read lock per touched chunk)
/// and protocol-aware collision shelf heights.
pub(crate) fn is_server_supported_on_ground(
    world: &rustmc_world::World,
    loc: Location,
    protocol_version: i32,
) -> bool {
    let min_bx = (loc.x - 0.3).floor() as i32;
    let max_bx = ((loc.x + 0.3 - 1e-6).floor() as i32).max(min_bx);
    let min_bz = (loc.z - 0.3).floor() as i32;
    let max_bz = ((loc.z + 0.3 - 1e-6).floor() as i32).max(min_bz);
    let min_by = (loc.y - 1.65).floor() as i32;
    let max_by = loc.y.floor() as i32;

    let dx = (max_bx - min_bx + 1) as usize;
    let dy = (max_by - min_by + 1) as usize;
    let dz = (max_bz - min_bz + 1) as usize;
    let total = dx * dy * dz;

    let mut stack_buf = [BlockState::AIR; 32];
    let mut heap_buf = Vec::new();
    let samples: &mut [BlockState] = if total <= stack_buf.len() {
        &mut stack_buf[..total]
    } else {
        heap_buf.resize(total, BlockState::AIR);
        &mut heap_buf[..]
    };
    world.sample_block_box(min_bx, min_by, min_bz, dx, dy, dz, samples);

    for iy in 0..dy {
        let by = min_by + iy as i32;
        if !(0..256).contains(&by) {
            continue;
        }
        let y_off = iy * dz;
        for iz in 0..dz {
            let row = (y_off + iz) * dx;
            for ix in 0..dx {
                let state = samples[row + ix];
                if state.is_air() {
                    continue;
                }
                if state.block_id() == block::LADDER
                    && (loc.y - (by as f64 + 1.0)).abs() <= 0.125
                {
                    return true;
                }
                for rel_h in rustmc_anticheat::block_collision_heights_for_protocol(
                    state,
                    protocol_version,
                )
                .into_iter()
                .flatten()
                {
                    let surface_y = by as f64 + rel_h;
                    if (loc.y - surface_y).abs() <= 0.125 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn handle_use_entity(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    target_entity_id: rustmc_types::EntityId,
    action: UseEntityAction,
) {
    let is_attack = matches!(action, UseEntityAction::Attack);

    // Always evaluate self-attack BadPackets even in non-PvP worlds or Spectator/Creative/Dead.
    if target_entity_id == player.entity_id {
        if is_attack {
            let world_name = player.world.read().clone();
            let lookup = SingleWorldBlockLookup::new(&server.worlds, &world_name);
            let victim_loc = player.state.read().location;
            let violations = server.anticheat.check_attack(
                player.profile.uuid,
                Some(player.profile.uuid),
                target_entity_id,
                victim_loc,
                &lookup,
                server.anticheat.elapsed_ms(),
                server.current_tick(),
            );
            let _ = process_violations(server, player, violations);
        }
        return;
    }

    if player.is_dead.load(Ordering::Acquire) {
        return;
    }
    let (attacker_gm, attacker_loc, attacker_sneaking) = {
        let st = player.state.read();
        (st.gamemode, st.location, st.sneaking)
    };
    if attacker_gm == GameMode::Spectator {
        return;
    }
    if is_attack && server.anticheat.has_pending_teleport(player.profile.uuid) {
        return;
    }

    let attacker_world = player.world.read().clone();
    let eye = player_eye_pos(player, attacker_loc, attacker_sneaking);
    let hard_reach = if !is_attack {
        6.5_f64
    } else if attacker_gm == GameMode::Creative {
        7.0_f64
    } else {
        6.0_f64
    };
    let hard_reach_sq = hard_reach * hard_reach;

    // Resolve target strictly within `attacker_world`: Player (O(1) index), NPC, Mob, or Object.
    let target_player = server
        .player_by_entity_id(target_entity_id)
        .filter(|p| *p.world.read() == attacker_world);

    let npc_target = server.npcs.get(&target_entity_id).and_then(|entry| {
        if entry.spec.world == attacker_world {
            Some((entry.spec.id.clone(), entry.spec.location))
        } else {
            None
        }
    });

    let mob_target = server.mobs.get(&target_entity_id).and_then(|entry| {
        if entry.world == attacker_world {
            Some((entry.mob_type, entry.location))
        } else {
            None
        }
    });

    let obj_target = server.objects.get(&target_entity_id).and_then(|entry| {
        if entry.world == attacker_world {
            Some((entry.kind, entry.location))
        } else {
            None
        }
    });

    let (target_aabb, npc_id, non_player_attack_target): (
        rustmc_anticheat::Aabb,
        Option<String>,
        Option<(Location, rustmc_anticheat::Aabb)>,
    ) = if let Some(ref victim) = target_player {
        if victim.is_dead.load(Ordering::Acquire) {
            return;
        }
        if is_attack
            && server
                .hidden_players
                .contains(&(player.profile.uuid, victim.profile.uuid))
        {
            return;
        }
        let vloc = victim.state.read().location;
        (rustmc_anticheat::Aabb::from_player_location(&vloc), None, None)
    } else if let Some((id, nloc)) = npc_target {
        (
            rustmc_anticheat::Aabb::from_player_location(&nloc),
            Some(id),
            None,
        )
    } else if let Some((mob_type, mloc)) = mob_target {
        let aabb = mob_aabb_for(mob_type, mloc);
        (aabb, None, Some((mloc, aabb)))
    } else if let Some((kind, oloc)) = obj_target {
        let aabb = object_aabb_for(kind, oloc);
        (aabb, None, Some((oloc, aabb)))
    } else {
        // Target entity does not exist in attacker's world.
        return;
    };

    if eye_to_aabb_dist_sq(eye, &target_aabb) > hard_reach_sq {
        // Out of hard server reach: never fire PlayerInteractEntityEvent or deal damage.
        // Still record Reach violation for attacks against live same-world players/mobs/objects.
        if is_attack {
            let lookup = SingleWorldBlockLookup::new(&server.worlds, &attacker_world);
            if let Some(ref victim) = target_player {
                let (vloc, vgm, vinvuln) = {
                    let st = victim.state.read();
                    (st.location, st.gamemode, st.abilities.invulnerable)
                };
                if server.runtime_config.read().world.pvp
                    && vgm != GameMode::Spectator
                    && !vinvuln
                {
                    let violations = server.anticheat.check_attack(
                        player.profile.uuid,
                        Some(victim.profile.uuid),
                        target_entity_id,
                        vloc,
                        &lookup,
                        server.anticheat.elapsed_ms(),
                        server.current_tick(),
                    );
                    let _ = process_violations(server, player, violations);
                }
            } else if let Some((tloc, taabb)) = non_player_attack_target {
                let violations = server.anticheat.check_attack_with_aabb(
                    player.profile.uuid,
                    None,
                    target_entity_id,
                    tloc,
                    Some(taabb),
                    &lookup,
                    server.anticheat.elapsed_ms(),
                    server.current_tick(),
                );
                let _ = process_violations(server, player, violations);
            }
        }
        return;
    }

    // Run anticheat combat checks for attackable non-player mobs/objects BEFORE firing plugin events.
    if is_attack {
        if let Some((tloc, taabb)) = non_player_attack_target {
            let lookup = SingleWorldBlockLookup::new(&server.worlds, &attacker_world);
            let violations = server.anticheat.check_attack_with_aabb(
                player.profile.uuid,
                None,
                target_entity_id,
                tloc,
                Some(taabb),
                &lookup,
                server.anticheat.elapsed_ms(),
                server.current_tick(),
            );
            let outcome = process_violations(server, player, violations);
            if outcome.cancelled || outcome.kicked {
                return;
            }
        }
    }

    let mut ev = PlayerInteractEntityEvent {
        uuid: player.profile.uuid,
        target_entity_id,
        is_attack,
        npc_id,
        cancelled: false,
    };
    server.events.fire(&mut ev);
    if ev.cancelled || !is_attack {
        return;
    }

    let Some(victim) = target_player else {
        return;
    };
    if victim.is_dead.load(Ordering::Acquire)
        || server
            .hidden_players
            .contains(&(player.profile.uuid, victim.profile.uuid))
    {
        return;
    }

    if !server.runtime_config.read().world.pvp {
        return;
    }
    let (victim_loc, victim_gm, victim_invuln) = {
        let st = victim.state.read();
        (st.location, st.gamemode, st.abilities.invulnerable)
    };
    if victim_gm == GameMode::Spectator || victim_invuln {
        return;
    }

    let lookup = SingleWorldBlockLookup::new(&server.worlds, &attacker_world);
    let violations = server.anticheat.check_attack(
        player.profile.uuid,
        Some(victim.profile.uuid),
        target_entity_id,
        victim_loc,
        &lookup,
        server.anticheat.elapsed_ms(),
        server.current_tick(),
    );
    let outcome = process_violations(server, player, violations);
    if outcome.cancelled || outcome.kicked {
        return;
    }

    let current_tick = server.current_tick();
    let (held_item, attacker_loc, attacker_sprinting) = {
        let st = player.state.read();
        (st.inventory.held_item().clone(), st.location, st.sprinting)
    };
    let (attacker_in_water, attacker_on_climbable, server_supported_on_ground) = server
        .worlds
        .get_world(&attacker_world)
        .map(|w| {
            let feet = attacker_loc.block_pos();
            let head = feet.offset(Direction::Up);
            let f_id = w
                .get_block_if_loaded(feet)
                .unwrap_or(BlockState::AIR)
                .block_id();
            let h_id = w
                .get_block_if_loaded(head)
                .unwrap_or(BlockState::AIR)
                .block_id();
            let grounded = is_server_supported_on_ground(&w, attacker_loc, player.protocol_version);
            (
                block::is_liquid(f_id) || block::is_liquid(h_id),
                block::is_climbable(f_id) || block::is_climbable(h_id),
                grounded,
            )
        })
        .unwrap_or((false, false, false));
    let attacker_last_vy = *player.last_vy.lock();
    let attacker_has_blindness = player.effect_amplifier(15, current_tick).is_some();
    let attacker_riding = server.get_vehicle(player.profile.uuid).is_some();
    let strength_amp = player.effect_amplifier(5, current_tick);
    let weakness_amp = player.effect_amplifier(18, current_tick);

    let attack = combat::compute_melee_attack(&MeleeAttackInput {
        held_item: held_item.as_ref(),
        attacker_on_ground: attacker_loc.on_ground || server_supported_on_ground,
        attacker_last_vy,
        attacker_sprinting,
        attacker_in_water,
        attacker_on_climbable,
        attacker_has_blindness,
        attacker_riding,
        strength_amp,
        weakness_amp,
    });

    let victim_armor = {
        let vst = victim.state.read();
        [
            vst.inventory.get_slot(5).clone(),
            vst.inventory.get_slot(6).clone(),
            vst.inventory.get_slot(7).clone(),
            vst.inventory.get_slot(8).clone(),
        ]
    };
    let victim_resistance_amp = victim.effect_amplifier(11, current_tick);
    let reduced_damage = combat::apply_defense_reductions(
        attack.raw_damage,
        DamageCause::Melee,
        victim.is_sword_blocking(),
        &victim_armor,
        victim_resistance_amp,
    );
    if !reduced_damage.is_finite() || reduced_damage <= 0.0 {
        return;
    }

    // Read-only i-frame peek before firing PlayerDamageEvent so rejected hits during the 10-tick
    // hurt invulnerability window do not trigger knockback, sprint reset, or plugin side-effects,
    // and Differential hits report their actual effective HP delta (avoiding false-lethal kills).
    let (event_damage, prior_window_damage) = match combat::peek_hurt_frames(
        &victim.hurt_state.lock(),
        reduced_damage,
        DamageCause::Melee,
    ) {
        HurtFrameDecision::Rejected => return,
        HurtFrameDecision::Full { applied_damage } => (applied_damage, 0.0),
        HurtFrameDecision::Differential { applied_damage } => {
            (applied_damage, (reduced_damage - applied_damage).max(0.0))
        }
    };

    // Fire PlayerDamageEvent once and apply knockback + post-event damage if not cancelled.
    let vel_before = victim.velocity_seq.load(Ordering::Acquire);
    let tp_before = victim.teleport_seq.load(Ordering::Acquire);
    let mut dmg_ev = PlayerDamageEvent {
        uuid: victim.profile.uuid,
        attacker: Some(player.profile.uuid),
        damage: event_damage,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    server.events.fire(&mut dmg_ev);
    if dmg_ev.cancelled
        || !dmg_ev.damage.is_finite()
        || dmg_ev.damage <= 0.0
        || victim.is_dead.load(Ordering::Acquire)
        || player.is_dead.load(Ordering::Acquire)
        || *player.world.read() != attacker_world
        || *victim.world.read() != attacker_world
    {
        return;
    }
    {
        let vst = victim.state.read();
        if matches!(vst.gamemode, GameMode::Creative | GameMode::Spectator)
            || vst.abilities.invulnerable
        {
            return;
        }
    }

    let decision = {
        let mut hurt = victim.hurt_state.lock();
        let eval_amount = if hurt.hurt_resistant_ticks > 10 {
            dmg_ev.damage + prior_window_damage
        } else {
            dmg_ev.damage
        };
        combat::evaluate_hurt_frames(&mut hurt, eval_amount, DamageCause::Melee)
    };
    match decision {
        HurtFrameDecision::Rejected => return,
        HurtFrameDecision::Differential { .. } => {
            // Higher hit inside i-frame window: apply differential damage only (no KB / hurt FX).
            server.apply_post_event_damage_with_decision(
                &victim,
                decision,
                Some(player.profile.uuid),
                DamageCause::Melee,
            );
            return;
        }
        HurtFrameDecision::Full { .. } => {}
    }

    if attack.is_crit {
        server.broadcast_world(
            &attacker_world,
            PlayClientbound::Animation {
                entity_id: victim.entity_id,
                animation: 4,
            },
        );
    }
    if attack.sharpness_level > 0 {
        server.broadcast_world(
            &attacker_world,
            PlayClientbound::Animation {
                entity_id: victim.entity_id,
                animation: 5,
            },
        );
    }

    // Apply authentic 1.8.9 two-stage melee knockback only if no plugin applied custom velocity
    // inside PlayerDamageEvent (e.g. custom Knockback Stick listener), and the victim is still
    // alive and was not teleported during PlayerDamageEvent.
    if !victim.is_dead.load(Ordering::Acquire)
        && victim.teleport_seq.load(Ordering::Acquire) == tp_before
        && victim.velocity_seq.load(Ordering::Acquire) == vel_before
    {
        let (kx, ky, kz) = combat::compute_melee_knockback(
            attacker_loc,
            victim_loc,
            attack.knockback_level,
            attacker_sprinting,
        );
        server.apply_velocity(victim.profile.uuid, kx, ky, kz);
    }

    // Authentic 1.8.9 W-tap / S-tap sprint reset on sprint hit.
    if attacker_sprinting {
        player.state.write().sprinting = false;
        server
            .anticheat
            .set_player_sprinting(player.profile.uuid, false);
        server.broadcast_world(
            &attacker_world,
            PlayClientbound::EntityMetadata {
                entity_id: player.entity_id,
                metadata: player.current_metadata(),
            },
        );
    }

    server.apply_post_event_damage_with_decision(
        &victim,
        decision,
        Some(player.profile.uuid),
        DamageCause::Melee,
    );
}

fn rollback_player_movement(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    from: Location,
) {
    let from_supported_ground = from.on_ground
        && server
            .worlds
            .get_world(world_name)
            .is_some_and(|w| is_server_supported_on_ground(&w, from, player.protocol_version));
    if from_supported_ground {
        player.reset_fall();
    }
    *player.last_vy.lock() = 0.0;
    player.teleport_seq.fetch_add(1, Ordering::Release);
    server
        .anticheat
        .on_player_teleport(player.profile.uuid, world_name, from);
    player.send(PlayClientbound::PlayerPositionAndLook {
        x: from.x,
        y: from.y,
        z: from.z,
        yaw: from.yaw,
        pitch: from.pitch,
        flags: 0,
    });
    player.mark_movement_synced(world_name, from);
    let (fx, fy, fz) = from.fixed_point_xyz();
    let yaw_b = from.yaw_byte();
    let pitch_b = from.pitch_byte();
    server.broadcast_world_except(
        world_name,
        player.profile.uuid,
        PlayClientbound::EntityTeleport {
            entity_id: player.entity_id,
            x: fx,
            y: fy,
            z: fz,
            yaw: yaw_b,
            pitch: pitch_b,
            on_ground: from.on_ground,
        },
    );
    server.broadcast_world_except(
        world_name,
        player.profile.uuid,
        PlayClientbound::EntityHeadLook {
            entity_id: player.entity_id,
            head_yaw: yaw_b,
        },
    );
    server.sync_carried_passenger(player.profile.uuid, world_name, from);
}

fn handle_movement(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    to: Location,
    check_anticheat_always: bool,
    has_position: bool,
) {
    if player.is_dead.load(Ordering::Acquire) {
        return;
    }
    let tp_seq_before = player.teleport_seq.load(Ordering::Acquire);
    let from = player.state.read().location;
    let world_name = player.world.read().clone();

    let non_finite_or_oob = !to.x.is_finite()
        || !to.y.is_finite()
        || !to.z.is_finite()
        || !to.yaw.is_finite()
        || !to.pitch.is_finite()
        || to.pitch.abs() > 90.001
        || to.yaw.abs() > 10_000_000.0
        || to.x.abs() > 30_000_000.0
        || to.z.abs() > 30_000_000.0
        || to.y.abs() > 10_000.0;

    let pos_changed = (from.x - to.x).abs() > f64::EPSILON
        || (from.y - to.y).abs() > f64::EPSILON
        || (from.z - to.z).abs() > f64::EPSILON;
    let rot_changed =
        (from.yaw - to.yaw).abs() > f32::EPSILON || (from.pitch - to.pitch).abs() > f32::EPSILON;
    let rot_quantized_changed =
        from.yaw_byte() != to.yaw_byte() || from.pitch_byte() != to.pitch_byte();

    // While riding another player/vehicle, skip movement anticheat & fall accumulation,
    // validate pitch/yaw bounds (flagging BadPackets if invalid), sync look to anticheat,
    // and preserve vehicle-synced coordinates.
    if server.get_vehicle(player.profile.uuid).is_some() {
        player.reset_fall();
        *player.last_vy.lock() = 0.0;
        if !to.yaw.is_finite()
            || !to.pitch.is_finite()
            || to.pitch.abs() > 90.001
            || to.yaw.abs() > 10_000_000.0
        {
            let lookup = SingleWorldBlockLookup::new(&server.worlds, &world_name);
            let res = server.anticheat.check_movement_detailed(
                player.profile.uuid,
                &world_name,
                to,
                &lookup,
                server.anticheat.elapsed_ms(),
                server.current_tick(),
                false,
            );
            let _ = process_violations(server, player, res.violations);
            return;
        }
        if rot_changed {
            {
                let mut st = player.state.write();
                st.location.yaw = to.yaw;
                st.location.pitch = to.pitch;
            }
            server
                .anticheat
                .update_player_look(player.profile.uuid, to.yaw, to.pitch);
            if rot_quantized_changed
                && player.teleport_seq.load(Ordering::Acquire) == tp_seq_before
            {
                player.movement_dirty.store(true, Ordering::Release);
            }
        }
        return;
    }

    let mut ac_pending_teleport: Option<bool> = None;
    if check_anticheat_always || non_finite_or_oob || pos_changed || rot_changed {
        if player.teleport_seq.load(Ordering::Acquire) != tp_seq_before {
            return;
        }
        let lookup = SingleWorldBlockLookup::new(&server.worlds, &world_name);
        let res = server.anticheat.check_movement_detailed(
            player.profile.uuid,
            &world_name,
            to,
            &lookup,
            server.anticheat.elapsed_ms(),
            server.current_tick(),
            has_position,
        );
        ac_pending_teleport = Some(res.pending_teleport);
        let outcome = process_violations_with_movement(
            server,
            player,
            res.violations,
            (!non_finite_or_oob).then_some(to),
        );
        if outcome.kicked {
            return;
        }
        if outcome.cancelled {
            if outcome.setback_to.is_none() {
                rollback_player_movement(server, player, &world_name, from);
            }
            return;
        }
    }

    if non_finite_or_oob {
        rollback_player_movement(server, player, &world_name, from);
        return;
    }

    if player.teleport_seq.load(Ordering::Acquire) != tp_seq_before {
        return;
    }
    let has_pending_tp = ac_pending_teleport
        .unwrap_or_else(|| server.anticheat.has_pending_teleport(player.profile.uuid));
    if has_pending_tp {
        return;
    }

    if !pos_changed && !rot_changed {
        if !has_position || to.on_ground {
            *player.last_vy.lock() = 0.0;
        }
        if from.on_ground != to.on_ground {
            player.state.write().location.on_ground = to.on_ground;
            update_fall_damage(server, player, &world_name, from, to);
        }
        return;
    }

    let mut ev = PlayerMoveEvent {
        uuid: player.profile.uuid,
        from,
        to,
        cancelled: false,
    };
    server.events.fire(&mut ev);
    if player.teleport_seq.load(Ordering::Acquire) != tp_seq_before {
        // Listener teleported or transferred the player during PlayerMoveEvent; preserve destination.
        return;
    }
    if ev.cancelled {
        rollback_player_movement(server, player, &world_name, from);
        return;
    }
    if !ev.to.x.is_finite()
        || !ev.to.y.is_finite()
        || !ev.to.z.is_finite()
        || !ev.to.yaw.is_finite()
        || !ev.to.pitch.is_finite()
        || ev.to.pitch.abs() > 90.001
        || ev.to.yaw.abs() > 10_000_000.0
        || ev.to.x.abs() > 30_000_000.0
        || ev.to.z.abs() > 30_000_000.0
        || ev.to.y.abs() > 10_000.0
    {
        return;
    }

    {
        // Acquire `player.world` BEFORE `player.state` (canonical lock order) to prevent ABBA
        // deadlocks against `world` -> `state` callers, while closing the TOCTOU race where a
        // concurrent `teleport_player` or `transfer_player_world_internal` ran after line 1652.
        let world_guard = player.world.read();
        let mut st = player.state.write();
        if *world_guard != world_name
            || player.teleport_seq.load(Ordering::Acquire) != tp_seq_before
        {
            return;
        }
        st.location = ev.to;
    }
    if !has_position || ev.to.on_ground {
        *player.last_vy.lock() = 0.0;
    } else {
        *player.last_vy.lock() = ev.to.y - from.y;
    }

    update_fall_damage(server, player, &world_name, from, ev.to);

    server.sync_carried_passenger(player.profile.uuid, &world_name, ev.to);

    let crossed_chunk = from.chunk_pos() != ev.to.chunk_pos();
    if crossed_chunk {
        sync_chunks_around_current_state(server, player);
        server.sync_player_visibility_for_target(player);
        player.mark_force_teleport_sync();
    }

    // Quantized wire-delta check: only enqueue a 20 Hz coalesced broadcast when fixed-point
    // position `(x*32, y*32, z*32)` or quantized `(yaw_byte, pitch_byte)` actually changed
    // and no concurrent teleport / setback / world switch intervened.
    let wire_pos_changed = from.fixed_point_xyz() != ev.to.fixed_point_xyz();
    let wire_rot_changed =
        from.yaw_byte() != ev.to.yaw_byte() || from.pitch_byte() != ev.to.pitch_byte();
    if (wire_pos_changed || wire_rot_changed || crossed_chunk)
        && player.teleport_seq.load(Ordering::Acquire) == tp_seq_before
    {
        player.movement_dirty.store(true, Ordering::Release);
    }
}

/// Serializes chunk loading, chunk unloading, `loaded_chunks` updates, and chunk-scoped
/// entity/player visibility synchronization for `player` against `player`'s CURRENT live
/// `(world, location.chunk_pos(), view_distance)`.
///
/// Holding `player.chunk_stream_lock` throughout the read -> load -> despawn -> unload ->
/// track-sync cycle guarantees that concurrent `handle_movement`, `ClientSettings`,
/// `teleport_player`, `PerformRespawn`, and `transfer_player_world_internal` calls can never
/// interleave stale `ChunkData(mask=0)` unloads on top of newly loaded chunks or desync
/// `st.loaded_chunks`.
pub(crate) fn sync_chunks_around_current_state(
    server: &ServerInner,
    player: &Arc<ConnectedPlayer>,
) {
    let _stream_guard = player.chunk_stream_lock.lock();
    let world_name = player.world.read().clone();
    let Some(world) = server.worlds.get_world(&world_name) else {
        return;
    };
    let (center, view_distance, loaded_snapshot) = {
        let st = player.state.read();
        (
            st.location.chunk_pos(),
            st.view_distance,
            st.loaded_chunks.clone(),
        )
    };
    let radius = (view_distance as i32).clamp(2, 16);
    let desired_vec = chunks_in_radius(center, radius);
    let desired_set: HashSet<ChunkPos> = desired_vec.iter().copied().collect();

    let to_unload: Vec<ChunkPos> = loaded_snapshot
        .iter()
        .filter(|c| !desired_set.contains(c))
        .copied()
        .collect();
    let to_load: Vec<ChunkPos> = desired_vec
        .into_iter()
        .filter(|c| !loaded_snapshot.contains(c))
        .collect();

    // Pre-encode new chunks via shared ChunkWireCache BEFORE sending unloads so the client
    // receives unloads and replacements in one tight burst without per-viewer re-compression.
    let prepared = if !to_load.is_empty() {
        let player_ver = ProtocolVersion {
            protocol: player.protocol_version,
        };
        let mut buf = Vec::with_capacity(to_load.len());
        for cpos in &to_load {
            if let Some(frames) = server.get_or_encode_chunk_wire_frames(
                &world,
                *cpos,
                player_ver,
                player.compression_threshold,
            ) {
                buf.push((*cpos, frames));
            }
        }
        buf
    } else {
        Vec::new()
    };

    // 1. Despawn tracked entities/players inside out-of-range unloading chunks and emit
    //    `ChunkData(mask=0)` unloads BEFORE updating `SetCenterChunk` so 1.14+ clients
    //    (`ClientChunkCache.drop`) still see the unloading coordinates in range and legacy
    //    1.8.9 clients free `chunkListing` slots before receiving new chunks.
    if !to_unload.is_empty() {
        let unload_set: HashSet<ChunkPos> = to_unload.iter().copied().collect();
        server.despawn_entities_in_unloading_chunks(player, &world_name, &unload_set);

        let mut unloaded_ok = Vec::with_capacity(to_unload.len());
        let mut stalled = false;
        for cpos in &to_unload {
            match player.try_send(PlayClientbound::ChunkData {
                chunk_x: cpos.x,
                chunk_z: cpos.z,
                ground_up_continuous: true,
                primary_bit_mask: 0,
                data: Vec::new(),
            }) {
                Ok(()) => unloaded_ok.push(*cpos),
                Err(true) => {
                    stalled = true;
                    break;
                }
                Err(false) => break,
            }
        }
        if !unloaded_ok.is_empty() {
            let mut st = player.state.write();
            for cpos in unloaded_ok {
                st.loaded_chunks.remove(&cpos);
            }
        }
        if stalled {
            player.kick(ChatComponent::from_legacy_str(
                server.config.language.tr(
                    "§c网络连接拥塞，区块同步超时。",
                    "§cNetwork congested: chunk sync timed out.",
                ),
            ));
            return;
        }
    }

    // 2. Load new chunks (updating `SetCenterChunk` for 1.14+ clients) and record only chunks
    //    whose packets actually enqueued.
    if !prepared.is_empty() {
        let sent_chunks = player.send_preframed_chunk_batch(Some(center), prepared);
        if !sent_chunks.is_empty() {
            let mut st = player.state.write();
            for cpos in sent_chunks {
                st.loaded_chunks.insert(cpos);
            }
        }
        if player.disconnect_flag.load(Ordering::Acquire) {
            return;
        }
    } else if !to_unload.is_empty() && player.protocol_version >= 477 {
        let _ = player.try_send(PlayClientbound::SetCenterChunk {
            chunk_x: center.x,
            chunk_z: center.z,
        });
    }

    // 3. Spawn players and world entities located in newly loaded chunks.
    server.sync_viewer_tracking(player);
}

#[allow(dead_code)]
pub(crate) fn stream_chunks_around(
    server: &ServerInner,
    player: &Arc<ConnectedPlayer>,
    _world_name: &str,
    _center: ChunkPos,
    _view_distance: u8,
) {
    sync_chunks_around_current_state(server, player);
}

fn drop_item_from_player(
    server: &ServerInner,
    player: &ConnectedPlayer,
    world_name: &str,
    item: ItemStack,
) {
    if item.is_empty() {
        return;
    }
    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let eye_h = if sneaking {
        if player.protocol_version >= 477 {
            1.27
        } else {
            1.54
        }
    } else {
        1.62
    };
    let drop_loc = Location::new(loc.x, loc.y + eye_h - 0.3, loc.z, 0.0, 0.0, false);
    let yaw_rad = (loc.yaw as f64).to_radians();
    let pitch_rad = (loc.pitch as f64).to_radians();
    let throw_vel = (
        -yaw_rad.sin() * pitch_rad.cos() * 0.3,
        -pitch_rad.sin() * 0.3 + 0.1,
        yaw_rad.cos() * pitch_rad.cos() * 0.3,
    );
    server.spawn_dropped_item_with_delay(world_name, drop_loc, item, 20, throw_vel);
}

fn player_has_arrow(player: &ConnectedPlayer) -> bool {
    let st = player.state.read();
    (HOTBAR_START..45)
        .chain(9..HOTBAR_START)
        .any(|idx| {
            st.inventory
                .get_slot(idx)
                .as_ref()
                .is_some_and(|s| !s.is_empty() && s.item_id == 262)
        })
}

fn consume_one_arrow(server: &ServerInner, player: &ConnectedPlayer, world_name: &str) -> bool {
    let consumed = {
        let mut st = player.state.write();
        let found = (HOTBAR_START..45)
            .chain(9..HOTBAR_START)
            .find(|&idx| {
                st.inventory
                    .get_slot(idx)
                    .as_ref()
                    .is_some_and(|s| !s.is_empty() && s.item_id == 262)
            });
        if let Some(idx) = found {
            if let Some(mut stack) = st.inventory.get_slot(idx).clone() {
                stack.count -= 1;
                let next = if stack.count > 0 { Some(stack) } else { None };
                st.inventory.set_slot(idx, next.clone());
                let is_held = idx == HOTBAR_START + (st.inventory.held_slot() as usize);
                Some((idx, next, is_held))
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some((idx, next, is_held)) = consumed {
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: idx as i16,
            item: next.clone(),
        });
        if is_held {
            server.broadcast_world_except(
                world_name,
                player.profile.uuid,
                PlayClientbound::EntityEquipment {
                    entity_id: player.entity_id,
                    slot: 0,
                    item: next,
                },
            );
        }
        true
    } else {
        false
    }
}

fn try_start_active_item_use(
    server: &ServerInner,
    player: &ConnectedPlayer,
    item: Option<&ItemStack>,
    gamemode: GameMode,
) {
    let Some(stack) = item.filter(|s| !s.is_empty()) else {
        return;
    };
    let (active_slot, food) = {
        let st = player.state.read();
        (HOTBAR_START + (st.inventory.held_slot() as usize), st.food)
    };
    let kind = if stack.item_id == 261 {
        let can_shoot = gamemode == GameMode::Creative
            || combat::enchant_level(Some(stack), 51) > 0
            || player_has_arrow(player);
        if can_shoot {
            Some(ActiveItemUseKind::Bow)
        } else {
            None
        }
    } else if combat::is_consumable_item(stack) {
        // Golden Apple (322), Milk Bucket (335), and Potion (373) are always consumable;
        // normal food items require `food < 20`.
        if food < 20 || matches!(stack.item_id, 322 | 335 | 373) {
            Some(ActiveItemUseKind::Consume { duration_ticks: 32 })
        } else {
            None
        }
    } else if combat::is_sword_item(stack.item_id) {
        Some(ActiveItemUseKind::SwordBlock)
    } else {
        None
    };

    if let Some(kind) = kind {
        server.start_active_item_use(
            player,
            ActiveItemUse {
                kind,
                slot: active_slot,
                item: stack.clone(),
                started_tick: server.current_tick(),
            },
        );
    }
}

fn is_survival_unbreakable_block(block_id: u16) -> bool {
    rustmc_anticheat::blocks::block_hardness(block_id) < 0.0
        || block::is_liquid(block_id)
        || matches!(block_id, block::PORTAL | block::PISTON_EXTENSION)
}

/// Returns the partner block position for 2-block structures (beds, doors, tall plants)
/// in Minecraft 1.8.9 metadata encoding so breaking one half clears the other half atomically.
fn double_block_partner_pos(pos: BlockPos, state: BlockState) -> Option<BlockPos> {
    let block_id = state.block_id();
    let meta = state.metadata();
    if block_id == block::BED {
        let facing = match meta & 0x03 {
            0 => Direction::South,
            1 => Direction::West,
            2 => Direction::North,
            _ => Direction::East,
        };
        let is_head = (meta & 0x08) != 0;
        Some(if is_head {
            pos.offset(facing.opposite())
        } else {
            pos.offset(facing)
        })
    } else if matches!(
        block_id,
        block::WOODEN_DOOR
            | block::IRON_DOOR
            | block::SPRUCE_DOOR
            | block::BIRCH_DOOR
            | block::JUNGLE_DOOR
            | block::ACACIA_DOOR
            | block::DARK_OAK_DOOR
            | block::DOUBLE_PLANT
    ) {
        let is_upper = (meta & 0x08) != 0;
        Some(if is_upper {
            pos.offset(Direction::Down)
        } else {
            pos.offset(Direction::Up)
        })
    } else {
        None
    }
}

fn handle_digging(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    status: u8,
    location: rustmc_types::BlockPos,
    face: u8,
) {
    let world_name = player.world.read().clone();
    let Some(world) = server.worlds.get_world(&world_name) else {
        return;
    };

    // 1.9+ SwapItemWithOffhand (key F): immediately resync held hotbar slot and clear offhand slot 45
    // on >= 1.9 clients (protocol >= 107) so modern clients never display a ghost offhand item.
    if status == 6 {
        let (active_idx, held_item) = {
            let st = player.state.read();
            let idx = HOTBAR_START + (st.inventory.held_slot() as usize);
            (idx, st.inventory.get_slot(idx).clone())
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: held_item,
        });
        if player.protocol_version >= 107 {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: 45,
                item: None,
            });
        }
        return;
    }

    // Release Use Item (status == 5): shoot drawn bow, stop eating/drinking, or release sword block.
    if status == 5 {
        let active = server.clear_active_item_use(player);
        if player.is_dead.load(Ordering::Acquire) {
            return;
        }
        if let Some(active) = active {
            if active.kind == ActiveItemUseKind::Bow {
                let (gamemode, loc, sneaking, held_idx, current_held) = {
                    let st = player.state.read();
                    let idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                    (
                        st.gamemode,
                        st.location,
                        st.sneaking,
                        idx,
                        st.inventory.get_slot(idx).clone(),
                    )
                };
                if gamemode == GameMode::Spectator {
                    return;
                }
                // Verify the bow is still present in the active held slot before firing.
                let Some(bow_item) = current_held
                    .filter(|s| held_idx == active.slot && !s.is_empty() && s.item_id == 261)
                else {
                    return;
                };
                let elapsed = server.current_tick().saturating_sub(active.started_tick);
                let t = (elapsed as f32 / 20.0).min(1.0);
                let force = ((t * t + 2.0 * t) / 3.0).min(1.0);
                if force >= 0.1 {
                    let mut shoot_ev = PlayerShootBowEvent {
                        uuid: player.profile.uuid,
                        bow: bow_item,
                        force,
                        cancelled: false,
                    };
                    server.events.fire(&mut shoot_ev);
                    if !shoot_ev.cancelled
                        && shoot_ev.force.is_finite()
                        && shoot_ev.force > 0.0
                    {
                        let (power_level, punch_level, has_infinity) =
                            combat::bow_enchants(Some(&shoot_ev.bow));
                        let infinite = gamemode == GameMode::Creative || has_infinity;
                        if infinite || consume_one_arrow(server, player, &world_name) {
                            let eye_h = if sneaking {
                                if player.protocol_version >= 477 {
                                    1.27
                                } else {
                                    1.54
                                }
                            } else {
                                1.62
                            };
                            let yaw_rad = (loc.yaw as f64).to_radians();
                            let pitch_rad = (loc.pitch as f64).to_radians();
                            let dx = -yaw_rad.sin() * pitch_rad.cos();
                            let dy = -pitch_rad.sin();
                            let dz = yaw_rad.cos() * pitch_rad.cos();
                            let speed = f64::from(shoot_ev.force) * 3.0;
                            let spawn_loc = Location::new(
                                loc.x + dx * 0.15,
                                loc.y + eye_h - 0.1,
                                loc.z + dz * 0.15,
                                loc.yaw,
                                loc.pitch,
                                false,
                            );
                            let arrow_eid = server.allocate_entity_id();
                            let entry = ArrowEntry {
                                entity_id: arrow_eid,
                                world: world_name.clone(),
                                shooter_uuid: player.profile.uuid,
                                shooter_entity_id: player.entity_id,
                                location: spawn_loc,
                                vx: dx * speed,
                                vy: dy * speed,
                                vz: dz * speed,
                                is_crit: shoot_ev.force >= 0.99,
                                power_level,
                                punch_level,
                                in_ground: false,
                                in_ground_block: None,
                                age_ticks: 0,
                                in_ground_ticks: 0,
                            };
                            let pkts = entry.spawn_packets();
                            let arrow_chunk = spawn_loc.chunk_pos();
                            server.arrows.insert(arrow_eid, entry);
                            server.broadcast_spawn_world_entity(
                                &world_name,
                                arrow_eid,
                                arrow_chunk,
                                &pkts,
                            );
                            let bow_pitch = 1.0
                                / (rand::thread_rng().gen_range(0.0_f32..=1.0_f32) * 0.4 + 1.2)
                                + shoot_ev.force * 0.5;
                            server.play_sound_world(&world_name, "random.bow", loc, 1.0, bow_pitch);
                        }
                    }
                }
            }
        }
        return;
    }

    if matches!(status, 3 | 4) {
        let _ = server.clear_active_item_use(player);
        if player.is_dead.load(Ordering::Acquire) {
            return;
        }
        let gamemode = player.state.read().gamemode;
        if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
            if gamemode == GameMode::Adventure {
                let st = player.state.read();
                let active_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: active_idx as i16,
                    item: st.inventory.get_slot(active_idx).clone(),
                });
            }
            return;
        }
        let peeked = {
            let st = player.state.read();
            let active_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
            if let Some(stack) = st.inventory.get_slot(active_idx).clone() {
                if stack.is_empty() {
                    None
                } else {
                    let drop_count = if status == 3 || stack.count <= 1 {
                        stack.count
                    } else {
                        1
                    };
                    let mut dropped = stack.clone();
                    dropped.count = drop_count;
                    Some((active_idx, stack, dropped))
                }
            } else {
                None
            }
        };
        if let Some((active_idx, orig_stack, dropped_stack)) = peeked {
            let mut drop_ev = PlayerDropItemEvent {
                uuid: player.profile.uuid,
                slot: active_idx,
                item: dropped_stack,
                cancelled: false,
            };
            server.events.fire(&mut drop_ev);
            if drop_ev.cancelled {
                let current_slot = player.state.read().inventory.get_slot(active_idx).clone();
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: active_idx as i16,
                    item: current_slot,
                });
                return;
            }
            let drop_applied = {
                let mut st = player.state.write();
                if let Some(mut stack) = st.inventory.get_slot(active_idx).clone() {
                    if stack.item_id == orig_stack.item_id && stack.damage == orig_stack.damage {
                        let take = drop_ev.item.count.clamp(0, stack.count);
                        if take > 0 {
                            let mut actual_drop = drop_ev.item.clone();
                            actual_drop.count = take;
                            stack.count -= take;
                            let remaining = if stack.count > 0 { Some(stack) } else { None };
                            st.inventory.set_slot(active_idx, remaining.clone());
                            Some((remaining, actual_drop))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((remaining, actual_drop)) = drop_applied {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: active_idx as i16,
                    item: remaining.clone(),
                });
                server.broadcast_world_except(
                    &world_name,
                    player.profile.uuid,
                    PlayClientbound::EntityEquipment {
                        entity_id: player.entity_id,
                        slot: 0,
                        item: remaining,
                    },
                );
                drop_item_from_player(server, player, &world_name, actual_drop);
            }
        }
        return;
    }

    // Forward unknown/extended statuses (e.g. 26.1+ STAB status=7 or invalid status) solely to
    // anticheat BadPackets validation without touching world chunks.
    if status > 2 {
        let lookup = SingleWorldBlockLookup::from_world(
            &server.worlds,
            &world_name,
            Arc::clone(&world),
        );
        let violations = server.anticheat.check_dig_with_tool(
            player.profile.uuid,
            &world_name,
            location,
            status,
            face,
            None,
            0,
            &lookup,
            server.anticheat.elapsed_ms(),
            server.current_tick(),
        );
        let _ = process_violations(server, player, violations);
        return;
    }

    // Clear digging state on CancelDigging/FinishDigging and before validating StartDigging
    // so any rejected/cancelled/instant-broken StartDigging never leaves `is_digging` stuck true.
    player.is_digging.store(false, Ordering::Relaxed);

    if !(0..256).contains(&location.y) {
        return;
    }
    if player.is_dead.load(Ordering::Acquire)
        || server.anticheat.has_pending_teleport(player.profile.uuid)
    {
        if let Some(existing) = world.get_block_if_loaded(location) {
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: existing,
            });
        }
        return;
    }

    let (gamemode, held_item, loc, sneaking) = {
        let st = player.state.read();
        (
            st.gamemode,
            st.inventory.held_item().clone(),
            st.location,
            st.sneaking,
        )
    };
    if gamemode == GameMode::Spectator {
        return;
    }
    let (held_item_id, efficiency_level) = match held_item.as_ref() {
        Some(stack) if !stack.is_empty() => {
            let eff = stack
                .enchants()
                .into_iter()
                .filter(|&(id, _)| id == 32)
                .map(|(_, lvl)| lvl.clamp(0, 255) as u8)
                .max()
                .unwrap_or(0);
            (stack.item_id, eff)
        }
        _ => (0i16, 0u8),
    };

    // Enforce hard eye-to-block reach BEFORE world interaction or plugin events; never load
    // remote chunks from untrusted coordinates.
    let max_reach = if gamemode == GameMode::Creative {
        7.5_f64
    } else {
        6.5_f64
    };
    let eye = player_eye_pos(player, loc, sneaking);
    if block_center_dist_sq(eye, location) > max_reach * max_reach {
        if let Some(existing) = world.get_block_if_loaded(location) {
            if gamemode == GameMode::Survival && !existing.is_air() {
                let lookup = SingleWorldBlockLookup::from_world(
                    &server.worlds,
                    &world_name,
                    Arc::clone(&world),
                );
                let violations = server.anticheat.check_dig_with_tool(
                    player.profile.uuid,
                    &world_name,
                    location,
                    status,
                    face,
                    Some(held_item_id),
                    efficiency_level,
                    &lookup,
                    server.anticheat.elapsed_ms(),
                    server.current_tick(),
                );
                let _ = process_violations(server, player, violations);
            }
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: existing,
            });
        }
        return;
    }

    let Some(initial_state) = world.get_block_if_loaded(location) else {
        return;
    };

    if status == 0 {
        let mut interact_ev = PlayerInteractEvent {
            uuid: player.profile.uuid,
            item: held_item,
            clicked_block: Some(location),
            face: Direction::from_u8(face),
            is_right_click: false,
            cancelled: false,
        };
        server.events.fire(&mut interact_ev);
        if interact_ev.is_cancelled() {
            let existing = world.get_block_if_loaded(location).unwrap_or(initial_state);
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: existing,
            });
            return;
        }
    }

    // Ignore follow-up FINISH (status == 2) for a block just instant-broken on Survival START
    // (status == 0) so FastBreak never false-flags and BlockBreakEvent does not fire twice.
    if status == 2
        && face <= 5
        && world
            .get_block_if_loaded(location)
            .is_some_and(BlockState::is_air)
    {
        let mut last = player.last_instant_break.lock();
        if last.is_some_and(|(pos, ts)| pos == location && ts.elapsed().as_millis() <= 1500) {
            *last = None;
            return;
        }
    }

    let skip_ac_dig = gamemode == GameMode::Adventure;
    if !skip_ac_dig {
        let lookup = SingleWorldBlockLookup::from_world(
            &server.worlds,
            &world_name,
            Arc::clone(&world),
        );
        let violations = server.anticheat.check_dig_with_tool(
            player.profile.uuid,
            &world_name,
            location,
            status,
            face,
            Some(held_item_id),
            efficiency_level,
            &lookup,
            server.anticheat.elapsed_ms(),
            server.current_tick(),
        );
        let outcome = process_violations(server, player, violations);
        if outcome.kicked {
            return;
        }
        if outcome.cancelled {
            let existing = world.get_block_if_loaded(location).unwrap_or(initial_state);
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: existing,
            });
            return;
        }
    }

    let Some(previous_state) = world.get_block_if_loaded(location) else {
        return;
    };
    let mut survival_instant_break = false;
    let mut survival_unbreakable = false;
    let should_break = !previous_state.is_air()
        && match gamemode {
            GameMode::Creative => status == 0,
            GameMode::Survival => {
                if status == 2 {
                    if is_survival_unbreakable_block(previous_state.block_id()) {
                        // Still fire BlockBreakEvent so protection plugins can warn/log, then force
                        // cancellation so Bedrock/Barrier/Liquids/Portal/PistonExtension NEVER break.
                        survival_unbreakable = true;
                    }
                    true
                } else if status == 0 {
                    let block_id = previous_state.block_id();
                    if is_survival_unbreakable_block(block_id) {
                        false
                    } else {
                        let (haste_amp, fatigue_amp) =
                            player.raw_mining_effect_amplifiers(server.current_tick());
                        let ploc = player.state.read().location;
                        let head_pos = ploc.block_pos().offset(Direction::Up);
                        let in_water = world.get_block_if_loaded(head_pos).is_some_and(|s| {
                            matches!(s.block_id(), block::WATER | block::FLOWING_WATER)
                        });
                        let instant = rustmc_anticheat::is_vanilla_instant_break(
                            block_id,
                            held_item_id,
                            efficiency_level,
                            haste_amp,
                            fatigue_amp,
                            ploc.on_ground,
                            in_water,
                        );
                        survival_instant_break = instant;
                        instant
                    }
                } else {
                    false
                }
            }
            GameMode::Adventure | GameMode::Spectator => {
                if matches!(status, 0 | 2) {
                    player.send(PlayClientbound::BlockChange {
                        location,
                        block_state: previous_state,
                    });
                }
                false
            }
        };
    if status == 0
        && gamemode == GameMode::Survival
        && !previous_state.is_air()
        && !survival_instant_break
        && !should_break
    {
        player.last_dig_swing_ms.store(
            server.anticheat.elapsed_ms().saturating_add(1),
            Ordering::Relaxed,
        );
        player.is_digging.store(true, Ordering::Relaxed);
    }
    if !should_break {
        return;
    }

    let mut ev = BlockBreakEvent {
        uuid: player.profile.uuid,
        pos: location,
        previous_state,
        cancelled: false,
    };
    server.events.fire(&mut ev);

    if ev.cancelled || survival_unbreakable || *player.world.read() != world_name {
        if *player.world.read() == world_name {
            let current_state = world.get_block_if_loaded(location).unwrap_or(previous_state);
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: current_state,
            });
        }
    } else {
        if survival_instant_break {
            *player.last_instant_break.lock() = Some((location, Instant::now()));
        }
        world.set_block(location, BlockState::AIR);
        let mut broken_for_ac = vec![(location, previous_state)];
        if matches!(
            previous_state.block_id(),
            block::CHEST | block::TRAPPED_CHEST
        ) {
            server.close_viewers_of_world_chest(&world_name, location);
            server.world_chests.remove(&(world_name.clone(), location));
        } else if previous_state.block_id() == block::ENDER_CHEST {
            server.close_viewers_of_world_chest(&world_name, location);
        }
        server.broadcast_world(
            &world_name,
            PlayClientbound::BlockChange {
                location,
                block_state: BlockState::AIR,
            },
        );
        if let Some(partner_pos) = double_block_partner_pos(location, previous_state) {
            if (0..256).contains(&partner_pos.y) {
                if let Some(partner_state) = world.get_block_if_loaded(partner_pos).filter(|s| {
                    s.block_id() == previous_state.block_id()
                        && (s.metadata() & 0x08) != (previous_state.metadata() & 0x08)
                }) {
                    world.set_block(partner_pos, BlockState::AIR);
                    broken_for_ac.push((partner_pos, partner_state));
                    server.broadcast_world(
                        &world_name,
                        PlayClientbound::BlockChange {
                            location: partner_pos,
                            block_state: BlockState::AIR,
                        },
                    );
                }
            }
        }
        server.anticheat.record_recent_block_breaks_by(
            &world_name,
            &broken_for_ac,
            Some(player.profile.uuid),
        );
    }
}

/// Blocks that may be replaced IN PLACE when directly clicked with a block item
/// (deliberately excludes `AIR` and liquids so clicking air/water cannot bypass air-place checks).
fn is_replaceable_clicked_block(block_id: u16) -> bool {
    matches!(
        block_id,
        block::SAPLING
            | block::TALLGRASS
            | block::DEADBUSH
            | block::YELLOW_FLOWER
            | block::RED_FLOWER
            | block::BROWN_MUSHROOM
            | block::RED_MUSHROOM
            | block::FIRE
            | block::SNOW_LAYER
            | block::VINE
            | block::DOUBLE_PLANT
    )
}

/// Blocks that may be overwritten at `target_pos` when placing a new block (includes `AIR` and liquids).
fn is_replaceable_target(block_id: u16) -> bool {
    block_id == block::AIR || block::is_liquid(block_id) || is_replaceable_clicked_block(block_id)
}

/// Returns `true` for interactable blocks whose collision state vanilla clients locally toggle on
/// right-click (wooden doors, wooden trapdoors, and fence gates).
fn is_client_toggleable_interactable(block_id: u16) -> bool {
    matches!(
        block_id,
        block::WOODEN_DOOR
            | 193..=197 // spruce..dark_oak doors
            | block::TRAPDOOR
            | block::FENCE_GATE
            | 183..=187 // variant fence gates
    )
}

/// Returns `true` for MC 1.8.9 non-block item IDs (`>= 256`) that vanilla clients locally predict
/// as block/fluid placement on block right-click (buckets, doors, beds, cake, redstone, etc.).
fn is_client_predicted_placeable_item(item_id: i16) -> bool {
    matches!(
        item_id,
        287 // string (tripwire)
            | 295 // wheat seeds
            | 323 // sign
            | 324 // oak door
            | 325..=327 // bucket, water bucket, lava bucket
            | 330 // iron door
            | 331 // redstone dust
            | 338 // sugar cane
            | 354 // cake
            | 355 // bed
            | 356 // repeater
            | 361 | 362 // pumpkin & melon seeds
            | 372 // nether wart
            | 379 // brewing stand
            | 380 // cauldron
            | 390 // flower pot
            | 391 | 392 // carrot & potato
            | 397 // skull/head
            | 404 // comparator
            | 416 // armor stand
            | 425 // banner
            | 427..=431 // spruce..dark_oak doors
    )
}

/// Detects vanilla slab doubling (clicking the inner face of a matching single slab `44`/`126`/`182`
/// to produce the corresponding full-height double slab `43`/`125`/`181` at `location`).
fn slab_doubling_state(
    clicked_state: BlockState,
    item: &rustmc_types::ItemStack,
    dir: Direction,
) -> Option<BlockState> {
    if item.is_empty() || item.item_id <= 0 || item.item_id >= 256 {
        return None;
    }
    let cid = clicked_state.block_id();
    let double_id = match cid {
        block::STONE_SLAB => block::DOUBLE_STONE_SLAB,
        block::WOODEN_SLAB => block::DOUBLE_WOODEN_SLAB,
        block::STONE_SLAB2 => block::DOUBLE_STONE_SLAB2,
        _ => return None,
    };
    if item.item_id as u16 != cid {
        return None;
    }
    let meta = clicked_state.metadata();
    let clicked_variant = meta & 0x07;
    let item_variant = (item.damage as u8) & 0x07;
    if clicked_variant != item_variant {
        return None;
    }
    let is_top_slab = (meta & 0x08) != 0;
    let inner_face_match = (!is_top_slab && dir == Direction::Up)
        || (is_top_slab && dir == Direction::Down);
    if inner_face_match {
        Some(BlockState::new(double_id, clicked_variant))
    } else {
        None
    }
}

fn resync_held_slot(player: &ConnectedPlayer, gamemode: GameMode) {
    if gamemode == GameMode::Survival {
        let st = player.state.read();
        let active_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: st.inventory.get_slot(active_idx).clone(),
        });
    }
}

/// Maps a horizontal [`Direction`] to the standard 1.8.9 facing metadata (`North=2, South=3, West=4, East=5`).
const fn horizontal_facing_meta_2_to_5(dir: Direction) -> u8 {
    match dir {
        Direction::North => 2,
        Direction::South => 3,
        Direction::West => 4,
        Direction::East => 5,
        Direction::Up | Direction::Down => 2,
    }
}

/// Computes the canonical Minecraft 1.8.9 directional / half / axis [`BlockState`] for placing
/// `(item_id, item_damage)` against face `dir` with cursor height `cursor_y` (`0..=16`) and player look.
pub(crate) fn compute_placed_block_state(
    item_id: u16,
    item_damage: i16,
    dir: Direction,
    cursor_y: u8,
    player_yaw: f32,
    player_pitch: f32,
) -> BlockState {
    let yaw = if player_yaw.is_finite() {
        player_yaw
    } else {
        0.0
    };
    let pitch = if player_pitch.is_finite() {
        player_pitch
    } else {
        0.0
    };
    let quadrant = ((yaw.rem_euclid(360.0) + 45.0) / 90.0).floor() as u8 % 4;
    let facing_away = match quadrant {
        0 => Direction::South,
        1 => Direction::West,
        2 => Direction::North,
        _ => Direction::East,
    };
    let facing_toward = facing_away.opposite();
    let upper_half = dir == Direction::Down || (dir != Direction::Up && cursor_y >= 8);

    let meta: u8 = match item_id {
        // Ladders: wall face North=2, South=3, West=4, East=5 (never 0!)
        block::LADDER => match dir {
            Direction::North => 2,
            Direction::South => 3,
            Direction::West => 4,
            Direction::East => 5,
            Direction::Up | Direction::Down => horizontal_facing_meta_2_to_5(facing_toward),
        },
        // Torches / Redstone Torches: East=1, West=2, South=3, North=4, Up=5 (Down -> 5)
        block::TORCH | block::UNLIT_REDSTONE_TORCH | block::REDSTONE_TORCH => match dir {
            Direction::East => 1,
            Direction::West => 2,
            Direction::South => 3,
            Direction::North => 4,
            Direction::Up | Direction::Down => 5,
        },
        // Chests / Trapped Chests / Ender Chests / Furnaces: face toward player (2..=5)
        block::CHEST
        | block::TRAPPED_CHEST
        | block::ENDER_CHEST
        | block::FURNACE
        | block::LIT_FURNACE => horizontal_facing_meta_2_to_5(facing_toward),
        // Dispensers / Droppers / Pistons: face toward player including up/down
        block::DISPENSER | block::DROPPER | block::STICKY_PISTON | block::PISTON => {
            if pitch > 45.0 {
                1
            } else if pitch < -45.0 {
                0
            } else {
                horizontal_facing_meta_2_to_5(facing_toward)
            }
        }
        // Stairs: facing away from player (0=East, 1=West, 2=South, 3=North) + top bit 0x04
        block::OAK_STAIRS
        | block::STONE_STAIRS
        | block::BRICK_STAIRS
        | block::STONE_BRICK_STAIRS
        | block::NETHER_BRICK_STAIRS
        | block::SANDSTONE_STAIRS
        | block::SPRUCE_STAIRS
        | block::BIRCH_STAIRS
        | block::JUNGLE_STAIRS
        | block::QUARTZ_STAIRS
        | block::ACACIA_STAIRS
        | block::DARK_OAK_STAIRS
        | block::RED_SANDSTONE_STAIRS => {
            let facing_bits = match facing_away {
                Direction::East => 0,
                Direction::West => 1,
                Direction::South => 2,
                Direction::North => 3,
                _ => 0,
            };
            facing_bits | if upper_half { 0x04 } else { 0 }
        }
        // Slabs: variant in low 3 bits + top bit 0x08
        block::STONE_SLAB | block::WOODEN_SLAB | block::STONE_SLAB2 => {
            ((item_damage & 0x07) as u8) | if upper_half { 0x08 } else { 0 }
        }
        // Logs: wood type in low 2 bits + axis bits (Y=0x00, X=0x04, Z=0x08)
        block::LOG | block::LOG2 => {
            let axis = match dir {
                Direction::East | Direction::West => 0x04,
                Direction::North | Direction::South => 0x08,
                Direction::Up | Direction::Down => 0x00,
            };
            ((item_damage & 0x03) as u8) | axis
        }
        // Hay Bale: axis metadata (Y=0, X=4, Z=8)
        block::HAY_BLOCK => match dir {
            Direction::East | Direction::West => 4,
            Direction::North | Direction::South => 8,
            Direction::Up | Direction::Down => 0,
        },
        // Quartz Pillar (155:2): 2=Y, 3=X, 4=Z; other quartz variants preserve damage
        block::QUARTZ_BLOCK => {
            if (item_damage & 0x0F) == 2 {
                match dir {
                    Direction::East | Direction::West => 3,
                    Direction::North | Direction::South => 4,
                    Direction::Up | Direction::Down => 2,
                }
            } else {
                (item_damage & 0x0F) as u8
            }
        }
        // Fence Gates: facing away from player (0=South, 1=West, 2=North, 3=East)
        block::FENCE_GATE
        | block::SPRUCE_FENCE_GATE
        | block::BIRCH_FENCE_GATE
        | block::JUNGLE_FENCE_GATE
        | block::DARK_OAK_FENCE_GATE
        | block::ACACIA_FENCE_GATE => quadrant,
        // Trapdoors: wall face North=0, South=1, West=2, East=3 + top bit 0x08
        block::TRAPDOOR | block::IRON_TRAPDOOR => {
            let side_dir = match dir {
                Direction::North | Direction::South | Direction::West | Direction::East => dir,
                Direction::Up | Direction::Down => facing_toward,
            };
            let facing_bits = match side_dir {
                Direction::North => 0,
                Direction::South => 1,
                Direction::West => 2,
                Direction::East => 3,
                _ => 0,
            };
            facing_bits | if upper_half { 0x08 } else { 0 }
        }
        // Buttons: Down=0, East=1, West=2, South=3, North=4, Up=5
        block::STONE_BUTTON | block::WOODEN_BUTTON => match dir {
            Direction::Down => 0,
            Direction::East => 1,
            Direction::West => 2,
            Direction::South => 3,
            Direction::North => 4,
            Direction::Up => 5,
        },
        // Pumpkins / Jack o'Lantern: facing toward player (0=South, 1=West, 2=North, 3=East)
        block::PUMPKIN | block::LIT_PUMPKIN => match facing_toward {
            Direction::South => 0,
            Direction::West => 1,
            Direction::North => 2,
            Direction::East => 3,
            _ => 0,
        },
        _ => (item_damage & 0x0F) as u8,
    };

    BlockState::new(item_id, meta)
}

fn handle_block_placement(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    location: rustmc_types::BlockPos,
    face: i8,
    held_item: rustmc_types::Slot,
    cursor_y: u8,
) {
    let _ = held_item;
    if player.is_dead.load(Ordering::Acquire) {
        return;
    }
    server.anticheat.record_right_click(player.profile.uuid);
    let world_name = player.world.read().clone();
    let (effective_item, gamemode, is_sneaking, loc) = {
        let st = player.state.read();
        (
            st.inventory.held_item().clone(),
            st.gamemode,
            st.sneaking,
            st.location,
        )
    };
    if gamemode == GameMode::Spectator {
        return;
    }

    let clicked_block = if face >= 0 { Some(location) } else { None };
    let face_dir = u8::try_from(face).ok().and_then(Direction::from_u8);
    if face != -1 && face_dir.is_none() {
        let lookup = SingleWorldBlockLookup::new(&server.worlds, &world_name);
        let violations = server.anticheat.check_block_place(
            player.profile.uuid,
            &world_name,
            location,
            face as u8,
            &lookup,
            server.anticheat.elapsed_ms(),
        );
        let _ = process_violations(server, player, violations);
        return;
    }
    let holds_placeable = effective_item.as_ref().is_some_and(|i| {
        !i.is_empty()
            && i.item_id > 0
            && (i.item_id < 256 || is_client_predicted_placeable_item(i.item_id))
    });

    // Block placements / block interactions during an unconfirmed teleport are rejected before
    // firing plugin events or mutating world blocks.
    if server.anticheat.has_pending_teleport(player.profile.uuid) {
        if face >= 0 {
            let now_ms = server.anticheat.elapsed_ms();
            if let Some(w) = server.worlds.get_world(&world_name) {
                let mut clicked_valid_support = false;
                if (0..256).contains(&location.y) {
                    if let Some(existing) = w.get_block_if_loaded(location) {
                        clicked_valid_support = is_replaceable_clicked_block(existing.block_id())
                            || (!existing.is_air() && !block::is_liquid(existing.block_id()));
                        player.send(PlayClientbound::BlockChange {
                            location,
                            block_state: existing,
                        });
                    }
                    if holds_placeable && clicked_valid_support {
                        server
                            .anticheat
                            .on_cancelled_block_place(player.profile.uuid, location, now_ms);
                    }
                }
                if let Some(dir) = face_dir {
                    let adj = location.offset(dir);
                    if (0..256).contains(&adj.y) {
                        if let Some(existing) = w.get_block_if_loaded(adj) {
                            player.send(PlayClientbound::BlockChange {
                                location: adj,
                                block_state: existing,
                            });
                        }
                        if holds_placeable && clicked_valid_support {
                            server
                                .anticheat
                                .on_cancelled_block_place(player.profile.uuid, adj, now_ms);
                        }
                    }
                }
            }
            resync_held_slot(player, gamemode);
        }
        return;
    }

    // For block-targeted clicks (face 0..=5), enforce Y bounds, hard eye-to-block reach, and
    // loaded-chunk checks BEFORE firing PlayerInteractEvent or mutating world state.
    if let Some(dir) = face_dir {
        let max_reach = if gamemode == GameMode::Creative {
            7.5_f64
        } else {
            6.5_f64
        };
        let eye = player_eye_pos(player, loc, is_sneaking);
        if !(0..256).contains(&location.y)
            || block_center_dist_sq(eye, location) > max_reach * max_reach
        {
            if (0..256).contains(&location.y) {
                if let Some(w) = server.worlds.get_world(&world_name) {
                    if let Some(clicked_state) = w.get_block_if_loaded(location) {
                        let replacing = is_replaceable_clicked_block(clicked_state.block_id());
                        let valid_support = replacing
                            || (!clicked_state.is_air()
                                && !block::is_liquid(clicked_state.block_id()));
                        let target_pos = if replacing {
                            location
                        } else {
                            location.offset(dir)
                        };
                        let now_ms = server.anticheat.elapsed_ms();
                        if gamemode == GameMode::Survival
                            && (0..256).contains(&target_pos.y)
                            && effective_item
                                .as_ref()
                                .is_some_and(|i| !i.is_empty() && i.item_id > 0 && i.item_id < 256)
                        {
                            let lookup = SingleWorldBlockLookup::from_world(
                                &server.worlds,
                                &world_name,
                                Arc::clone(&w),
                            );
                            let violations = server.anticheat.check_block_place_ext(
                                player.profile.uuid,
                                &world_name,
                                target_pos,
                                face as u8,
                                replacing,
                                &lookup,
                                now_ms,
                            );
                            let _ = process_violations(server, player, violations);
                        }
                        if (0..256).contains(&target_pos.y) {
                            if let Some(existing) = w.get_block_if_loaded(target_pos) {
                                player.send(PlayClientbound::BlockChange {
                                    location: target_pos,
                                    block_state: existing,
                                });
                            }
                            if holds_placeable && valid_support {
                                server.anticheat.on_cancelled_block_place(
                                    player.profile.uuid,
                                    target_pos,
                                    now_ms,
                                );
                            }
                        }
                    }
                }
            }
            resync_held_slot(player, gamemode);
            return;
        }
        if server
            .worlds
            .get_world(&world_name)
            .and_then(|w| w.get_block_if_loaded(location))
            .is_none()
        {
            resync_held_slot(player, gamemode);
            return;
        }
    }

    let mut interact_ev = PlayerInteractEvent {
        uuid: player.profile.uuid,
        item: effective_item.clone(),
        clicked_block,
        face: face_dir,
        is_right_click: true,
        cancelled: false,
    };
    server.events.fire(&mut interact_ev);
    if interact_ev.cancelled {
        if let Some(dir) = face_dir {
            if let Some(w) = server.worlds.get_world(&world_name) {
                let now_ms = server.anticheat.elapsed_ms();
                let clicked_opt = w.get_block_if_loaded(location);
                if let Some(clicked_state) = clicked_opt {
                    if is_client_toggleable_interactable(clicked_state.block_id()) {
                        player.send(PlayClientbound::BlockChange {
                            location,
                            block_state: clicked_state,
                        });
                        if let Some(partner_pos) = double_block_partner_pos(location, clicked_state)
                        {
                            if (0..256).contains(&partner_pos.y) {
                                if let Some(partner_state) = w.get_block_if_loaded(partner_pos) {
                                    player.send(PlayClientbound::BlockChange {
                                        location: partner_pos,
                                        block_state: partner_state,
                                    });
                                }
                            }
                        }
                    }
                }
                let is_slab_double = clicked_opt.is_some_and(|cs| {
                    effective_item
                        .as_ref()
                        .and_then(|it| slab_doubling_state(cs, it, dir))
                        .is_some()
                });
                let replacing = is_slab_double
                    || clicked_opt
                        .is_some_and(|s| is_replaceable_clicked_block(s.block_id()));
                let valid_support = replacing
                    || clicked_opt.is_some_and(|s| !s.is_air() && !block::is_liquid(s.block_id()));
                let target_pos = if replacing {
                    location
                } else {
                    location.offset(dir)
                };
                let existing = if (0..256).contains(&target_pos.y) {
                    w.get_block_if_loaded(target_pos).unwrap_or(BlockState::AIR)
                } else {
                    BlockState::AIR
                };
                player.send(PlayClientbound::BlockChange {
                    location: target_pos,
                    block_state: existing,
                });
                if holds_placeable && valid_support {
                    server.anticheat.on_cancelled_block_place(
                        player.profile.uuid,
                        target_pos,
                        now_ms,
                    );
                }
            }
        }
        resync_held_slot(player, gamemode);
        return;
    }

    // Re-read authoritative held item & gamemode after `PlayerInteractEvent` so listeners that
    // consumed/swapped the held slot or transferred the player cannot cause stale placement.
    if player.is_dead.load(Ordering::Acquire) || *player.world.read() != world_name {
        return;
    }
    let (effective_item, gamemode) = {
        let st = player.state.read();
        (st.inventory.held_item().clone(), st.gamemode)
    };
    if gamemode == GameMode::Spectator {
        return;
    }
    let holds_placeable = effective_item.as_ref().is_some_and(|i| {
        !i.is_empty()
            && i.item_id > 0
            && (i.item_id < 256 || is_client_predicted_placeable_item(i.item_id))
    });

    let Some(dir) = face_dir else {
        // Right-clicking air (face = -1): start Bow / Consume / SwordBlock use if applicable.
        try_start_active_item_use(server, player, effective_item.as_ref(), gamemode);
        return;
    };

    let Some(world) = server.worlds.get_world(&world_name) else {
        return;
    };
    let Some(clicked_state) = world.get_block_if_loaded(location) else {
        resync_held_slot(player, gamemode);
        return;
    };

    let empty_hand = effective_item.as_ref().is_none_or(|i| i.is_empty());
    if !is_sneaking || empty_hand {
        let block_id = clicked_state.block_id();
        if matches!(
            block_id,
            block::CHEST | block::TRAPPED_CHEST | block::ENDER_CHEST
        ) {
            let eye = player_eye_pos(player, loc, is_sneaking);
            if block_center_dist_sq(eye, location) <= 6.5 * 6.5 {
                match block_id {
                    block::CHEST | block::TRAPPED_CHEST => {
                        let _ =
                            server.open_world_chest(player.profile.uuid, &world_name, location);
                    }
                    block::ENDER_CHEST => {
                        let _ = server.open_ender_chest_at(
                            player.profile.uuid,
                            Some((world_name.clone(), location)),
                        );
                    }
                    _ => {}
                }
            }
            // Also guard against 1-tick sneak-place packet skew when holding a placeable block.
            if !empty_hand {
                let adj = location.offset(dir);
                if (0..256).contains(&adj.y) {
                    if let Some(existing_adj) = world.get_block_if_loaded(adj) {
                        player.send(PlayClientbound::BlockChange {
                            location: adj,
                            block_state: existing_adj,
                        });
                    }
                    if holds_placeable {
                        server.anticheat.on_cancelled_block_place(
                            player.profile.uuid,
                            adj,
                            server.anticheat.elapsed_ms(),
                        );
                    }
                }
                resync_held_slot(player, gamemode);
            }
            return;
        }
        if block::is_interactable(block_id) {
            // Vanilla clients locally toggle wooden doors, wooden trapdoors, and fence gates on
            // right-click: revert `location` (plus door partner half) so client and server collision
            // states stay synchronized and cannot trigger permanent Fly/NoFall/Phase desyncs!
            if is_client_toggleable_interactable(block_id) {
                player.send(PlayClientbound::BlockChange {
                    location,
                    block_state: clicked_state,
                });
                if let Some(partner_pos) = double_block_partner_pos(location, clicked_state) {
                    if (0..256).contains(&partner_pos.y) {
                        if let Some(partner_state) = world.get_block_if_loaded(partner_pos) {
                            player.send(PlayClientbound::BlockChange {
                                location: partner_pos,
                                block_state: partner_state,
                            });
                        }
                    }
                }
            }
            // Guard against 1-tick sneak-place packet skew (e.g. placing wool against a Bed/Workbench
            // when PlayerBlockPlacement arrives before StartSneaking).
            if !empty_hand {
                let adj = location.offset(dir);
                if (0..256).contains(&adj.y) {
                    if let Some(existing_adj) = world.get_block_if_loaded(adj) {
                        player.send(PlayClientbound::BlockChange {
                            location: adj,
                            block_state: existing_adj,
                        });
                    }
                    if holds_placeable {
                        server.anticheat.on_cancelled_block_place(
                            player.profile.uuid,
                            adj,
                            server.anticheat.elapsed_ms(),
                        );
                    }
                }
                resync_held_slot(player, gamemode);
            }
            return;
        }
    }

    let slab_double_state = effective_item
        .as_ref()
        .and_then(|it| slab_doubling_state(clicked_state, it, dir));
    let replacing_in_place =
        slab_double_state.is_some() || is_replaceable_clicked_block(clicked_state.block_id());
    let valid_clicked_support = replacing_in_place
        || (!clicked_state.is_air() && !block::is_liquid(clicked_state.block_id()));
    let target_pos = if replacing_in_place {
        location
    } else {
        location.offset(dir)
    };
    if !(0..256).contains(&target_pos.y) {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: BlockState::AIR,
        });
        resync_held_slot(player, gamemode);
        if holds_placeable && valid_clicked_support {
            server.anticheat.on_cancelled_block_place(
                player.profile.uuid,
                target_pos,
                server.anticheat.elapsed_ms(),
            );
        }
        return;
    }

    let Some(existing_target) = world.get_block_if_loaded(target_pos) else {
        resync_held_slot(player, gamemode);
        return;
    };

    if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing_target,
        });
        resync_held_slot(player, gamemode);
        if holds_placeable && valid_clicked_support {
            server.anticheat.on_cancelled_block_place(
                player.profile.uuid,
                target_pos,
                server.anticheat.elapsed_ms(),
            );
        }
        return;
    }

    let Some(item) = effective_item else {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing_target,
        });
        resync_held_slot(player, gamemode);
        return;
    };
    // Only block IDs (< 256 in 1.8.9) are placed by core block logic; non-block items (>= 256)
    // that clients locally predict as block/liquid placements (buckets, doors, beds, cake,
    // repeaters, cauldrons, etc.) must revert `BlockChange` + record cancelled-place grace so
    // the client never retains a permanent ghost block or ghost water causing a Fly setback loop!
    if item.is_empty() || item.item_id <= 0 || item.item_id >= 256 {
        if is_client_predicted_placeable_item(item.item_id) {
            let now_ms = server.anticheat.elapsed_ms();
            player.send(PlayClientbound::BlockChange {
                location: target_pos,
                block_state: existing_target,
            });
            if valid_clicked_support {
                server
                    .anticheat
                    .on_cancelled_block_place(player.profile.uuid, target_pos, now_ms);
            }
            // Revert upper block for doors (item IDs 324, 330, 427..=431) and second block for beds (355)
            if matches!(item.item_id, 324 | 330 | 427..=431) {
                let upper = target_pos.offset(Direction::Up);
                if (0..256).contains(&upper.y) {
                    if let Some(ex_up) = world.get_block_if_loaded(upper) {
                        player.send(PlayClientbound::BlockChange {
                            location: upper,
                            block_state: ex_up,
                        });
                    }
                    if valid_clicked_support {
                        server
                            .anticheat
                            .on_cancelled_block_place(player.profile.uuid, upper, now_ms);
                    }
                }
            } else if item.item_id == 355 {
                let yaw_norm = loc.yaw.rem_euclid(360.0);
                let bed_dir = match ((yaw_norm / 90.0).round() as i32) & 3 {
                    0 => Direction::South,
                    1 => Direction::West,
                    2 => Direction::North,
                    _ => Direction::East,
                };
                let head = target_pos.offset(bed_dir);
                if (0..256).contains(&head.y) {
                    if let Some(ex_head) = world.get_block_if_loaded(head) {
                        player.send(PlayClientbound::BlockChange {
                            location: head,
                            block_state: ex_head,
                        });
                    }
                    if valid_clicked_support {
                        server
                            .anticheat
                            .on_cancelled_block_place(player.profile.uuid, head, now_ms);
                    }
                }
            }
            resync_held_slot(player, gamemode);
        }
        try_start_active_item_use(server, player, Some(&item), gamemode);
        return;
    }

    if slab_double_state.is_none() && !is_replaceable_target(existing_target.block_id()) {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing_target,
        });
        resync_held_slot(player, gamemode);
        return;
    }

    if rustmc_world::block::is_solid(item.item_id as u16) {
        let bx0 = target_pos.x as f64;
        let by0 = target_pos.y as f64;
        let bz0 = target_pos.z as f64;
        // Core torso/head box for self so 1-tick stale `loc` during jump-pillaring (dy=0.42) or
        // edge-bridging never falsely cancels legitimate placements.
        let overlaps_self = (bx0 + 1.0) > (loc.x - 0.15)
            && bx0 < (loc.x + 0.15)
            && (by0 + 1.0) > (loc.y + 0.45)
            && by0 < (loc.y + 1.55)
            && (bz0 + 1.0) > (loc.z - 0.15)
            && bz0 < (loc.z + 0.15);
        // Full 0.6 x 1.8 AABB overlap check against all OTHER alive non-spectator players in the world.
        let overlaps_other = !overlaps_self
            && server.players_in_world(&world_name).into_iter().any(|other| {
                if other.profile.uuid == player.profile.uuid
                    || other.is_dead.load(Ordering::Acquire)
                {
                    return false;
                }
                let ost = other.state.read();
                if ost.gamemode == GameMode::Spectator {
                    return false;
                }
                let oloc = ost.location;
                (bx0 + 1.0) > (oloc.x - 0.3)
                    && bx0 < (oloc.x + 0.3)
                    && (by0 + 1.0) > oloc.y
                    && by0 < (oloc.y + 1.8)
                    && (bz0 + 1.0) > (oloc.z - 0.3)
                    && bz0 < (oloc.z + 0.3)
            });
        if overlaps_self || overlaps_other {
            player.send(PlayClientbound::BlockChange {
                location: target_pos,
                block_state: existing_target,
            });
            resync_held_slot(player, gamemode);
            return;
        }
    }

    let lookup = SingleWorldBlockLookup::from_world(
        &server.worlds,
        &world_name,
        Arc::clone(&world),
    );
    let violations = server.anticheat.check_block_place_ext(
        player.profile.uuid,
        &world_name,
        target_pos,
        face as u8,
        replacing_in_place,
        &lookup,
        server.anticheat.elapsed_ms(),
    );
    let outcome = process_violations(server, player, violations);
    if outcome.kicked {
        return;
    }
    // Unconditionally refuse air/liquid-backed placements even if anticheat is disabled or below
    // setback_vl, while still letting anticheat record Scaffold violations above.
    let invalid_air_or_liquid_support =
        !replacing_in_place && (clicked_state.is_air() || block::is_liquid(clicked_state.block_id()));
    if outcome.cancelled || invalid_air_or_liquid_support {
        let existing = world
            .get_block_if_loaded(target_pos)
            .unwrap_or(existing_target);
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing,
        });
        resync_held_slot(player, gamemode);
        return;
    }

    let new_state = slab_double_state.unwrap_or_else(|| {
        compute_placed_block_state(
            item.item_id as u16,
            item.damage,
            dir,
            cursor_y,
            loc.yaw,
            loc.pitch,
        )
    });
    let mut ev = BlockPlaceEvent {
        uuid: player.profile.uuid,
        pos: target_pos,
        placed_against: location,
        new_state,
        cancelled: false,
    };
    server.events.fire(&mut ev);

    if *player.world.read() != world_name {
        return;
    }
    if ev.cancelled {
        let existing = world
            .get_block_if_loaded(target_pos)
            .unwrap_or(existing_target);
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing,
        });
        resync_held_slot(player, gamemode);
        server.anticheat.on_cancelled_block_place(
            player.profile.uuid,
            target_pos,
            server.anticheat.elapsed_ms(),
        );
    } else {
        let survival_consumed = if gamemode == GameMode::Survival {
            let consumed = {
                let mut st = player.state.write();
                let active_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                if let Some(mut stack) = st.inventory.get_slot(active_idx).clone() {
                    if !stack.is_empty()
                        && stack.item_id == item.item_id
                        && stack.damage == item.damage
                        && stack.nbt_bytes == item.nbt_bytes
                    {
                        stack.count -= 1;
                        let next = if stack.count > 0 { Some(stack) } else { None };
                        st.inventory.set_slot(active_idx, next.clone());
                        Some((active_idx, next))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if consumed.is_none() {
                let existing = world
                    .get_block_if_loaded(target_pos)
                    .unwrap_or(existing_target);
                player.send(PlayClientbound::BlockChange {
                    location: target_pos,
                    block_state: existing,
                });
                resync_held_slot(player, gamemode);
                server.anticheat.on_cancelled_block_place(
                    player.profile.uuid,
                    target_pos,
                    server.anticheat.elapsed_ms(),
                );
                return;
            }
            consumed
        } else {
            None
        };

        world.set_block(target_pos, ev.new_state);
        let target_chunk = target_pos.chunk_pos();
        let pkt = PlayClientbound::BlockChange {
            location: target_pos,
            block_state: ev.new_state,
        };
        for viewer in server.players_in_world(&world_name) {
            let should_send = if viewer.profile.uuid == player.profile.uuid {
                true
            } else {
                let vst = viewer.state.read();
                vst.loaded_chunks.contains(&target_chunk)
                    || vst.location.chunk_pos().chebyshev_distance(target_chunk)
                        <= i32::from(vst.view_distance.clamp(2, 16))
            };
            if should_send {
                viewer.send(pkt.clone());
            }
        }
        if let Some((active_idx, next_item)) = survival_consumed {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: active_idx as i16,
                item: next_item.clone(),
            });
            server.broadcast_world_except(
                &world_name,
                player.profile.uuid,
                PlayClientbound::EntityEquipment {
                    entity_id: player.entity_id,
                    slot: 0,
                    item: next_item,
                },
            );
        }
    }
}

fn handle_tab_complete(server: &Arc<ServerInner>, player: &Arc<ConnectedPlayer>, text: &str) {
    let sender = CommandSender::Player {
        uuid: player.profile.uuid,
        name: player.profile.name.clone(),
    };
    let handle: Arc<dyn ServerHandle> = Arc::clone(server) as Arc<dyn ServerHandle>;
    let perms: Arc<dyn PermissionProvider> =
        Arc::clone(&server.permissions) as Arc<dyn PermissionProvider>;
    let bungee = server.bungee_api();

    let matches = if text.starts_with('/') {
        let mut results = server.commands.tab_complete_with_services(
            sender,
            text,
            handle,
            perms,
            bungee,
            Arc::clone(&server.services),
        );
        if !text.contains(' ') {
            results = results.into_iter().map(|s| format!("/{s}")).collect();
        }
        results
    } else {
        let last_word = if text.ends_with(char::is_whitespace) {
            ""
        } else {
            text.split_whitespace().last().unwrap_or("")
        };
        let prefix = last_word.to_ascii_lowercase();
        server
            .all_players()
            .into_iter()
            .map(|p| p.profile.name.clone())
            .filter(|name| name.to_ascii_lowercase().starts_with(&prefix))
            .collect()
    };

    player.send(PlayClientbound::TabComplete { matches });
}

/// Updates monotonic server-side fall accumulation across movement steps and triggers
/// `DamageCause::Fall` using server-authoritative ground support (`is_server_supported_on_ground`)
/// instead of untrusted client `on_ground`, with Jump Boost reduction, Slow Falling / flying
/// exemptions, water/web/climbable resets (NOT lava), and full `±0.3` AABB footprint checks.
pub(crate) fn update_fall_damage(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    from: Location,
    to: Location,
) {
    if player.is_dead.load(Ordering::Acquire) {
        player.reset_fall();
        return;
    }
    let uuid = player.profile.uuid;
    let current_tick = server.current_tick();
    let (gamemode, invulnerable, flying, is_sneaking) = {
        let st = player.state.read();
        (
            st.gamemode,
            st.abilities.invulnerable,
            st.abilities.flying,
            st.sneaking,
        )
    };
    let slow_falling = player.effect_amplifier(28, current_tick).is_some();
    if server.get_vehicle(uuid).is_some()
        || !matches!(gamemode, GameMode::Survival | GameMode::Adventure)
        || invulnerable
        || flying
        || slow_falling
    {
        player.reset_fall();
        return;
    }

    let Some(world) = server.worlds.get_world(world_name) else {
        return;
    };

    // Sample the entire ±0.3 footprint vertical box `[min_by..=head_y]` in ONE single
    // `World::sample_block_box` call (locking each touched chunk at most once instead of ~24×).
    let min_bx = (to.x - 0.3).floor() as i32;
    let max_bx = (to.x + 0.3).floor() as i32;
    let ground_max_bx = ((to.x + 0.3 - 1e-6).floor() as i32).max(min_bx);
    let min_bz = (to.z - 0.3).floor() as i32;
    let max_bz = (to.z + 0.3).floor() as i32;
    let ground_max_bz = ((to.z + 0.3 - 1e-6).floor() as i32).max(min_bz);
    let min_ground_by = (to.y - 1.65).floor() as i32;
    let max_ground_by = to.y.floor() as i32;
    let feet_y = to.y.floor() as i32;
    let head_y = (to.y + 1.0).floor() as i32;
    let below_y = (to.y - 0.2).floor() as i32;

    let min_by = min_ground_by.min(below_y).min(feet_y);
    let max_by = max_ground_by.max(head_y);
    let dx = (max_bx - min_bx + 1) as usize;
    let dy = (max_by - min_by + 1) as usize;
    let dz = (max_bz - min_bz + 1) as usize;
    let total = dx * dy * dz;

    let mut stack_buf = [BlockState::AIR; 48];
    let mut heap_buf = Vec::new();
    let samples: &mut [BlockState] = if total <= stack_buf.len() {
        &mut stack_buf[..total]
    } else {
        heap_buf.resize(total, BlockState::AIR);
        &mut heap_buf[..]
    };
    world.sample_block_box(min_bx, min_by, min_bz, dx, dy, dz, samples);

    let sample_at = |bx: i32, by: i32, bz: i32| -> BlockState {
        let ix = (bx - min_bx) as usize;
        let iy = (by - min_by) as usize;
        let iz = (bz - min_bz) as usize;
        samples[(iy * dz + iz) * dx + ix]
    };

    let mut server_on_ground = false;
    'ground: for by in min_ground_by..=max_ground_by {
        if !(0..256).contains(&by) {
            continue;
        }
        for bz in min_bz..=ground_max_bz {
            for bx in min_bx..=ground_max_bx {
                let state = sample_at(bx, by, bz);
                if state.is_air() {
                    continue;
                }
                if state.block_id() == block::LADDER
                    && (to.y - (by as f64 + 1.0)).abs() <= 0.125
                {
                    server_on_ground = true;
                    break 'ground;
                }
                for rel_h in rustmc_anticheat::block_collision_heights_for_protocol(
                    state,
                    player.protocol_version,
                )
                .into_iter()
                .flatten()
                {
                    let surface_y = by as f64 + rel_h;
                    if (to.y - surface_y).abs() <= 0.125 {
                        server_on_ground = true;
                        break 'ground;
                    }
                }
            }
        }
    }

    let mut landing_on_slime = false;
    let mut landing_on_hay = false;
    let mut landing_on_bed = false;

    for bx in min_bx..=max_bx {
        for bz in min_bz..=max_bz {
            let feet_id = if (0..256).contains(&feet_y) {
                sample_at(bx, feet_y, bz).block_id()
            } else {
                0
            };
            let head_id = if (0..256).contains(&head_y) {
                sample_at(bx, head_y, bz).block_id()
            } else {
                0
            };
            let resets_fall = |id: u16| {
                block::is_climbable(id)
                    || matches!(id, block::WATER | block::FLOWING_WATER)
                    || id == block::WEB
            };
            if resets_fall(feet_id) || resets_fall(head_id) {
                player.reset_fall();
                return;
            }
            if server_on_ground {
                let below_id = if (0..256).contains(&below_y) {
                    sample_at(bx, below_y, bz).block_id()
                } else {
                    0
                };
                if !is_sneaking && below_id == block::SLIME {
                    landing_on_slime = true;
                }
                if below_id == block::HAY_BLOCK {
                    landing_on_hay = true;
                }
                if below_id == block::BED || feet_id == block::BED {
                    landing_on_bed = true;
                }
            }
        }
    }

    // Accumulate downward displacement monotonically; mid-air upward bumps or spoofed
    // `on_ground = true` while unsupported NEVER reset accumulated fall distance.
    let dy_down = (from.y - to.y).max(0.0);
    if dy_down > 0.0 {
        *player.fall_distance.lock() += dy_down;
        let mut start = player.fall_start_y.lock();
        *start = Some(start.map_or(from.y, |s| s.max(from.y)));
    }

    if server_on_ground {
        let fall_dist = {
            let mut dist = player.fall_distance.lock();
            let d = *dist;
            *dist = 0.0;
            *player.fall_start_y.lock() = None;
            d
        };
        if fall_dist > 0.0 {
            let jump_amp = player.effect_amplifier(8, current_tick);
            let dmg = combat::compute_fall_damage(
                fall_dist,
                jump_amp,
                slow_falling,
                landing_on_slime,
                landing_on_hay,
                landing_on_bed,
            );
            if dmg > 0.0 {
                server.damage_player(uuid, dmg, None, DamageCause::Fall);
            }
        }
    }
}

fn gather_double_click_into_cursor(cursor: &mut Slot, slots: &mut [Slot]) {
    let Some(ref cur_item) = cursor else {
        return;
    };
    if cur_item.is_empty() {
        return;
    }
    let max_stack = cur_item.max_stack_size();
    if cur_item.count >= max_stack {
        return;
    }

    // Pass 1: gather from partial stacks; Pass 2: gather from full stacks.
    for full_pass in [false, true] {
        for slot in slots.iter_mut() {
            let Some(ref mut cur) = cursor else {
                return;
            };
            if cur.count >= max_stack {
                return;
            }
            if let Some(existing) = slot.as_mut() {
                if !existing.can_stack_with(cur) {
                    continue;
                }
                let is_full = existing.count >= max_stack;
                if is_full != full_pass {
                    continue;
                }
                let need = max_stack - cur.count;
                let take = need.min(existing.count);
                cur.count += take;
                existing.count -= take;
                if existing.count <= 0 {
                    *slot = None;
                }
            }
        }
    }
}

fn normalize_slot(slot: Slot) -> Slot {
    slot.filter(|s| !s.is_empty())
}

#[allow(clippy::too_many_arguments)]
fn handle_container_click(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    open: &OpenContainer,
    clicked_window_id: u8,
    slot: i16,
    button: i8,
    action_number: i16,
    mode: i8,
) {
    let expected_wid = match open {
        OpenContainer::WorldChest { window_id, .. }
        | OpenContainer::EnderChest { window_id, .. } => *window_id,
    };

    let gamemode = player.state.read().gamemode;
    if player.is_dead.load(Ordering::Acquire) || gamemode == GameMode::Spectator {
        server.close_window(player.profile.uuid, expected_wid);
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: clicked_window_id as i8,
                action_number,
                accepted: false,
            });
        }
        let inv_slots = player.state.read().inventory.slots().to_vec();
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        return;
    }

    let (world_chest_loc, container_arc) = match open {
        OpenContainer::WorldChest {
            window_id,
            world,
            pos,
        } => {
            let Some(w) = server.worlds.get_world(world) else {
                server.close_window(player.profile.uuid, *window_id);
                return;
            };
            let (loc, sneaking) = {
                let st = player.state.read();
                (st.location, st.sneaking)
            };
            let eye = player_eye_pos(player, loc, sneaking);
            let still_chest = w
                .get_block_if_loaded(*pos)
                .is_some_and(|s| matches!(s.block_id(), block::CHEST | block::TRAPPED_CHEST));
            if !still_chest
                || *player.world.read() != *world
                || block_center_dist_sq(eye, *pos) > 6.5 * 6.5
            {
                server.close_window(player.profile.uuid, *window_id);
                return;
            }
            let Some(chest_arc) = server
                .world_chests
                .get(&(world.clone(), *pos))
                .map(|r| Arc::clone(r.value()))
            else {
                server.close_window(player.profile.uuid, *window_id);
                return;
            };
            (Some((world.clone(), *pos)), chest_arc)
        }
        OpenContainer::EnderChest {
            window_id,
            owner,
            block_pos,
        } => {
            if let Some((world, pos)) = block_pos {
                let Some(w) = server.worlds.get_world(world) else {
                    server.close_window(player.profile.uuid, *window_id);
                    return;
                };
                let (loc, sneaking) = {
                    let st = player.state.read();
                    (st.location, st.sneaking)
                };
                let eye = player_eye_pos(player, loc, sneaking);
                let still_echest = w
                    .get_block_if_loaded(*pos)
                    .is_some_and(|s| s.block_id() == block::ENDER_CHEST);
                if !still_echest
                    || *player.world.read() != *world
                    || block_center_dist_sq(eye, *pos) > 6.5 * 6.5
                {
                    server.close_window(player.profile.uuid, *window_id);
                    return;
                }
            }
            (None, server.ender_chest_arc(*owner))
        }
    };
    if clicked_window_id != expected_wid {
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: clicked_window_id as i8,
                action_number,
                accepted: false,
            });
        }
        return;
    }

    let world_name = player.world.read().clone();
    let total_window_slots = CONTAINER_CHEST_SLOTS + 36;
    let valid_slot = usize::try_from(slot)
        .ok()
        .filter(|&s| s < total_window_slots);

    // Reject unsupported click modes (e.g. mode 3 middle-click clone, mode 5 drag paint) and
    // 1.16+ offhand hotbar swap (mode=2, button=40) with full resync.
    let unsupported_mode = !matches!(mode, 0 | 1 | 2 | 4 | 6) || (mode == 2 && button == 40);
    if unsupported_mode {
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted: false,
            });
        }
        let cslots = container_arc.lock().to_vec();
        let inv_slots = player.state.read().inventory.slots().to_vec();
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::WindowItems {
            window_id: expected_wid,
            slots: cslots,
        });
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if mode == 2 && button == 40 && player.protocol_version >= 107 {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: 45,
                item: None,
            });
        }
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        return;
    }

    // Handle outside-window cursor drop (slot == -999, mode 0, button 0=all / 1=one).
    if mode == 0 && slot == -999 && (button == 0 || button == 1) {
        if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
            if player.protocol_version < 755 {
                player.send(PlayClientbound::ConfirmTransaction {
                    window_id: expected_wid as i8,
                    action_number,
                    accepted: false,
                });
            }
            let cursor_now = player.cursor_item.lock().clone();
            player.send(PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: cursor_now,
            });
            return;
        }
        let peek_drop = player.cursor_item.lock().clone().and_then(|stack| {
            if stack.is_empty() {
                None
            } else {
                let mut drop_stack = stack.clone();
                if button == 1 && stack.count > 1 {
                    drop_stack.count = 1;
                }
                Some((stack, drop_stack))
            }
        });
        let mut accepted = true;
        if let Some((orig, drop_stack)) = peek_drop {
            let mut drop_ev = PlayerDropItemEvent {
                uuid: player.profile.uuid,
                slot: 0,
                item: drop_stack,
                cancelled: false,
            };
            server.events.fire(&mut drop_ev);
            if drop_ev.cancelled {
                accepted = false;
            } else {
                let actual_drop = {
                    let mut cursor = player.cursor_item.lock();
                    if let Some(mut cur) = cursor.clone() {
                        if cur.item_id == orig.item_id && cur.damage == orig.damage {
                            let take = drop_ev.item.count.clamp(0, cur.count);
                            if take > 0 {
                                let mut d = drop_ev.item.clone();
                                d.count = take;
                                cur.count -= take;
                                *cursor = if cur.count > 0 { Some(cur) } else { None };
                                Some(d)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(d) = actual_drop {
                    drop_item_from_player(server, player, &world_name, d);
                }
            }
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted,
            });
        }
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        return;
    }

    // Handle Mode 4 (Q / Ctrl-Q drop from hovered slot in container/player window).
    if mode == 4 && (button == 0 || button == 1) {
        if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
            if player.protocol_version < 755 {
                player.send(PlayClientbound::ConfirmTransaction {
                    window_id: expected_wid as i8,
                    action_number,
                    accepted: false,
                });
            }
            let cslots = container_arc.lock().to_vec();
            let inv_slots = player.state.read().inventory.slots().to_vec();
            let cursor_now = player.cursor_item.lock().clone();
            player.send(PlayClientbound::WindowItems {
                window_id: expected_wid,
                slots: cslots,
            });
            player.send(PlayClientbound::WindowItems {
                window_id: 0,
                slots: inv_slots,
            });
            player.send(PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: cursor_now,
            });
            return;
        }
        let mut accepted = true;
        if let Some(slot_idx) = valid_slot {
            let peek = {
                let container = container_arc.lock();
                let st = player.state.read();
                let cursor_empty = player.cursor_item.lock().is_none();
                if !cursor_empty {
                    None
                } else {
                    let (ev_slot, maybe_stack) = if slot_idx < CONTAINER_CHEST_SLOTS {
                        (slot_idx, container[slot_idx].clone())
                    } else {
                        let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                        (inv_idx, st.inventory.get_slot(inv_idx).clone())
                    };
                    maybe_stack.and_then(|stack| {
                        if stack.is_empty() {
                            None
                        } else {
                            let mut dropped = stack.clone();
                            if button == 0 && stack.count > 1 {
                                dropped.count = 1;
                            }
                            Some((ev_slot, stack, dropped))
                        }
                    })
                }
            };
            if let Some((ev_slot, orig, dropped)) = peek {
                let mut drop_ev = PlayerDropItemEvent {
                    uuid: player.profile.uuid,
                    slot: ev_slot,
                    item: dropped,
                    cancelled: false,
                };
                server.events.fire(&mut drop_ev);
                if drop_ev.cancelled {
                    accepted = false;
                } else {
                    let actual_drop = {
                        let mut container = container_arc.lock();
                        let mut st = player.state.write();
                        let current = if slot_idx < CONTAINER_CHEST_SLOTS {
                            container[slot_idx].clone()
                        } else {
                            let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                            st.inventory.get_slot(inv_idx).clone()
                        };
                        if let Some(mut stack) = current {
                            if stack.item_id == orig.item_id && stack.damage == orig.damage {
                                let take = drop_ev.item.count.clamp(0, stack.count);
                                if take > 0 {
                                    let mut d = drop_ev.item.clone();
                                    d.count = take;
                                    stack.count -= take;
                                    let rem = if stack.count > 0 { Some(stack) } else { None };
                                    if slot_idx < CONTAINER_CHEST_SLOTS {
                                        container[slot_idx] = rem;
                                    } else {
                                        let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                                        st.inventory.set_slot(inv_idx, rem);
                                    }
                                    Some(d)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(d) = actual_drop {
                        drop_item_from_player(server, player, &world_name, d);
                    }
                }
            }
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted,
            });
        }
        let (container_raw, container_slots, inv_slots, cursor_now, held_item) = {
            let container = container_arc.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            (
                container.clone(),
                container.to_vec(),
                st.inventory.slots().to_vec(),
                cursor.clone(),
                st.inventory.held_item().clone(),
            )
        };
        player.send(PlayClientbound::WindowItems {
            window_id: expected_wid,
            slots: container_slots,
        });
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        if let Some((chest_world, chest_pos)) = world_chest_loc {
            server.broadcast_chest_viewers(
                &chest_world,
                chest_pos,
                &container_raw,
                Some(player.profile.uuid),
            );
        }
        server.broadcast_world_except(
            &world_name,
            player.profile.uuid,
            PlayClientbound::EntityEquipment {
                entity_id: player.entity_id,
                slot: 0,
                item: held_item,
            },
        );
        return;
    }

    let Some((container_raw, container_slots, inv_slots, cursor_now, held_item)) = ({
        let mut container = container_arc.lock();
        let still_open = *player.open_container.lock() == Some(open.clone());
        let still_backed = match &world_chest_loc {
            Some((w, p)) => {
                server
                    .worlds
                    .get_world(w)
                    .and_then(|world| world.get_block_if_loaded(*p))
                    .is_some_and(|s| matches!(s.block_id(), block::CHEST | block::TRAPPED_CHEST))
                    && server
                        .world_chests
                        .get(&(w.clone(), *p))
                        .is_some_and(|e| Arc::ptr_eq(e.value(), &container_arc))
            }
            None => true,
        };
        if !still_open || !still_backed {
            None
        } else {
            let mut st = player.state.write();
            let mut cursor = player.cursor_item.lock();
            *cursor = normalize_slot(cursor.take());

            if mode == 6 && button == 0 {
                // Double-click stack gather across container + player inventory (9..45).
                if cursor.is_some() {
                    let mut combined: Vec<Slot> = Vec::with_capacity(CONTAINER_CHEST_SLOTS + 36);
                    combined.extend(container.iter().cloned().map(normalize_slot));
                    for inv_idx in 9..45 {
                        combined.push(normalize_slot(st.inventory.get_slot(inv_idx).clone()));
                    }
                    gather_double_click_into_cursor(&mut cursor, &mut combined);
                    for (idx, val) in combined.iter().take(CONTAINER_CHEST_SLOTS).enumerate() {
                        container[idx] = normalize_slot(val.clone());
                    }
                    for (offset, val) in combined.iter().skip(CONTAINER_CHEST_SLOTS).enumerate() {
                        st.inventory.set_slot(9 + offset, normalize_slot(val.clone()));
                    }
                }
            } else if let Some(slot_idx) = valid_slot {
            if mode == 0 && (button == 0 || button == 1) {
                let mut target_slot = normalize_slot(if slot_idx < CONTAINER_CHEST_SLOTS {
                    container[slot_idx].clone()
                } else {
                    let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                    st.inventory.get_slot(inv_idx).clone()
                });

                if button == 0 {
                    match (&mut target_slot, &mut *cursor) {
                        (Some(dst), Some(src))
                            if dst.can_stack_with(src) && dst.count < dst.max_stack_size() =>
                        {
                            let add = src.count.min(dst.max_stack_size() - dst.count);
                            dst.count += add;
                            src.count -= add;
                            if src.count <= 0 {
                                *cursor = None;
                            }
                        }
                        _ => std::mem::swap(&mut target_slot, &mut *cursor),
                    }
                } else {
                    match (&mut target_slot, &mut *cursor) {
                        (Some(dst), None) => {
                            let take = (dst.count / 2) + (dst.count % 2);
                            let mut picked = dst.clone();
                            picked.count = take;
                            *cursor = normalize_slot(Some(picked));
                            dst.count -= take;
                            if dst.count <= 0 {
                                target_slot = None;
                            }
                        }
                        (None, Some(src)) => {
                            let mut one = src.clone();
                            one.count = 1;
                            target_slot = normalize_slot(Some(one));
                            src.count -= 1;
                            if src.count <= 0 {
                                *cursor = None;
                            }
                        }
                        (Some(dst), Some(src))
                            if dst.can_stack_with(src) && dst.count < dst.max_stack_size() =>
                        {
                            dst.count += 1;
                            src.count -= 1;
                            if src.count <= 0 {
                                *cursor = None;
                            }
                        }
                        _ => {}
                    }
                }

                target_slot = normalize_slot(target_slot);
                *cursor = normalize_slot(cursor.take());
                if slot_idx < CONTAINER_CHEST_SLOTS {
                    container[slot_idx] = target_slot;
                } else {
                    let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                    st.inventory.set_slot(inv_idx, target_slot);
                }
            } else if mode == 1 {
                if slot_idx < CONTAINER_CHEST_SLOTS {
                    if let Some(item) = normalize_slot(container[slot_idx].take()) {
                        let mut inv_slice: Vec<Slot> = (HOTBAR_START..45)
                            .chain(9..HOTBAR_START)
                            .map(|i| normalize_slot(st.inventory.get_slot(i).clone()))
                            .collect();
                        let rem = deposit_into_container_slots(&mut inv_slice, item);
                        for (offset, inv_idx) in
                            (HOTBAR_START..45).chain(9..HOTBAR_START).enumerate()
                        {
                            st.inventory
                                .set_slot(inv_idx, normalize_slot(inv_slice[offset].clone()));
                        }
                        if let Err(leftover) = rem {
                            container[slot_idx] = normalize_slot(Some(leftover));
                        }
                    }
                } else {
                    let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                    if let Some(item) = normalize_slot(st.inventory.get_slot(inv_idx).clone()) {
                        st.inventory.set_slot(inv_idx, None);
                        if let Err(leftover) = deposit_into_container_slots(&mut *container, item) {
                            st.inventory.set_slot(inv_idx, normalize_slot(Some(leftover)));
                        }
                    }
                }
            } else if mode == 2 && (0..=8).contains(&button) && cursor.is_none() {
                // Hotbar swap across FULL chest + player inventory window (only when cursor is empty).
                let hotbar_idx = HOTBAR_START + button as usize;
                let hb_item = normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                if slot_idx < CONTAINER_CHEST_SLOTS {
                    let chest_item = normalize_slot(container[slot_idx].take());
                    container[slot_idx] = hb_item;
                    st.inventory.set_slot(hotbar_idx, chest_item);
                } else {
                    let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                    if inv_idx != hotbar_idx {
                        let inv_item = normalize_slot(st.inventory.get_slot(inv_idx).clone());
                        st.inventory.set_slot(inv_idx, hb_item);
                        st.inventory.set_slot(hotbar_idx, inv_item);
                    }
                }
            }
        }

            Some((
                container.clone(),
                container.to_vec(),
                st.inventory.slots().to_vec(),
                cursor.clone(),
                st.inventory.held_item().clone(),
            ))
        }
    }) else {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    };

    if player.protocol_version < 755 {
        player.send(PlayClientbound::ConfirmTransaction {
            window_id: expected_wid as i8,
            action_number,
            accepted: true,
        });
    }
    player.send(PlayClientbound::WindowItems {
        window_id: expected_wid,
        slots: container_slots,
    });
    player.send(PlayClientbound::WindowItems {
        window_id: 0,
        slots: inv_slots,
    });
    player.send(PlayClientbound::SetSlot {
        window_id: -1,
        slot: -1,
        item: cursor_now,
    });
    if let Some((chest_world, chest_pos)) = world_chest_loc {
        server.broadcast_chest_viewers(
            &chest_world,
            chest_pos,
            &container_raw,
            Some(player.profile.uuid),
        );
    }
    server.broadcast_world_except(
        &world_name,
        player.profile.uuid,
        PlayClientbound::EntityEquipment {
            entity_id: player.entity_id,
            slot: 0,
            item: held_item,
        },
    );
}

fn is_valid_armor_for_slot(slot_idx: usize, item_id: i16) -> bool {
    match slot_idx {
        // Helmet slot (5): helmets + pumpkin + skull
        5 => matches!(item_id, 86 | 298 | 302 | 306 | 310 | 314 | 397),
        // Chestplate slot (6)
        6 => matches!(item_id, 299 | 303 | 307 | 311 | 315),
        // Leggings slot (7)
        7 => matches!(item_id, 300 | 304 | 308 | 312 | 316),
        // Boots slot (8)
        8 => matches!(item_id, 301 | 305 | 309 | 313 | 317),
        _ => true,
    }
}

/// Returns the player armor slot (`5..=8`) for wearable armor items (used for Mode 1 shift-click).
const fn armor_slot_for_item(item_id: i16) -> Option<usize> {
    match item_id {
        298 | 302 | 306 | 310 | 314 => Some(5),
        299 | 303 | 307 | 311 | 315 => Some(6),
        300 | 304 | 308 | 312 | 316 => Some(7),
        301 | 305 | 309 | 313 | 317 => Some(8),
        _ => None,
    }
}

fn handle_player_inventory_click(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    slot: i16,
    button: i8,
    action_number: i16,
    mode: i8,
) {
    let gamemode = player.state.read().gamemode;
    if player.is_dead.load(Ordering::Acquire) || gamemode == GameMode::Spectator {
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: 0,
                action_number,
                accepted: false,
            });
        }
        let inv_slots = player.state.read().inventory.slots().to_vec();
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        return;
    }

    let world_name = player.world.read().clone();
    let valid_slot = usize::try_from(slot).ok().filter(|&s| (5..45).contains(&s));

    // Reject unsupported click modes (e.g. mode 3 middle-click clone, mode 5 drag paint) and
    // 1.16+ offhand hotbar swap (mode=2, button=40) with full resync.
    let unsupported_mode = !matches!(mode, 0 | 1 | 2 | 4 | 6) || (mode == 2 && button == 40);
    if unsupported_mode {
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: 0,
                action_number,
                accepted: false,
            });
        }
        let inv_slots = player.state.read().inventory.slots().to_vec();
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if mode == 2 && button == 40 && player.protocol_version >= 107 {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: 45,
                item: None,
            });
        }
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        return;
    }

    // Outside-window cursor drop (slot == -999, mode 0, button 0=all / 1=one).
    if mode == 0 && slot == -999 && (button == 0 || button == 1) {
        if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
            if player.protocol_version < 755 {
                player.send(PlayClientbound::ConfirmTransaction {
                    window_id: 0,
                    action_number,
                    accepted: false,
                });
            }
            let cursor_now = player.cursor_item.lock().clone();
            player.send(PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: cursor_now,
            });
            return;
        }
        let peek_drop = player.cursor_item.lock().clone().and_then(|stack| {
            if stack.is_empty() {
                None
            } else {
                let mut drop_stack = stack.clone();
                if button == 1 && stack.count > 1 {
                    drop_stack.count = 1;
                }
                Some((stack, drop_stack))
            }
        });
        let mut accepted = true;
        if let Some((orig, drop_stack)) = peek_drop {
            let mut drop_ev = PlayerDropItemEvent {
                uuid: player.profile.uuid,
                slot: 0,
                item: drop_stack,
                cancelled: false,
            };
            server.events.fire(&mut drop_ev);
            if drop_ev.cancelled {
                accepted = false;
            } else {
                let actual_drop = {
                    let mut cursor = player.cursor_item.lock();
                    if let Some(mut cur) = cursor.clone() {
                        if cur.item_id == orig.item_id && cur.damage == orig.damage {
                            let take = drop_ev.item.count.clamp(0, cur.count);
                            if take > 0 {
                                let mut d = drop_ev.item.clone();
                                d.count = take;
                                cur.count -= take;
                                *cursor = if cur.count > 0 { Some(cur) } else { None };
                                Some(d)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(d) = actual_drop {
                    drop_item_from_player(server, player, &world_name, d);
                }
            }
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: 0,
                action_number,
                accepted,
            });
        }
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        return;
    }

    // Mode 4 (Q / Ctrl-Q drop from hovered slot 5..45 in player inventory).
    if mode == 4 && (button == 0 || button == 1) {
        if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
            if player.protocol_version < 755 {
                player.send(PlayClientbound::ConfirmTransaction {
                    window_id: 0,
                    action_number,
                    accepted: false,
                });
            }
            let inv_slots = player.state.read().inventory.slots().to_vec();
            let cursor_now = player.cursor_item.lock().clone();
            player.send(PlayClientbound::WindowItems {
                window_id: 0,
                slots: inv_slots,
            });
            player.send(PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: cursor_now,
            });
            return;
        }
        let mut accepted = true;
        let mut equip_updates: Vec<(i16, Slot)> = Vec::new();
        if let Some(slot_idx) = valid_slot {
            let peek = {
                let st = player.state.read();
                let cursor_empty = player.cursor_item.lock().is_none();
                if !cursor_empty {
                    None
                } else {
                    st.inventory.get_slot(slot_idx).clone().and_then(|stack| {
                        if stack.is_empty() {
                            None
                        } else {
                            let mut dropped = stack.clone();
                            if button == 0 && stack.count > 1 {
                                dropped.count = 1;
                            }
                            Some((stack, dropped))
                        }
                    })
                }
            };
            if let Some((orig, dropped)) = peek {
                let mut drop_ev = PlayerDropItemEvent {
                    uuid: player.profile.uuid,
                    slot: slot_idx,
                    item: dropped,
                    cancelled: false,
                };
                server.events.fire(&mut drop_ev);
                if drop_ev.cancelled {
                    accepted = false;
                } else {
                    let actual_drop = {
                        let mut st = player.state.write();
                        let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                        let prev_equip = [
                            (0i16, st.inventory.get_slot(held_idx).clone()),
                            (1i16, st.inventory.get_slot(8).clone()),
                            (2i16, st.inventory.get_slot(7).clone()),
                            (3i16, st.inventory.get_slot(6).clone()),
                            (4i16, st.inventory.get_slot(5).clone()),
                        ];
                        let dropped_res = if let Some(mut stack) =
                            st.inventory.get_slot(slot_idx).clone()
                        {
                            if stack.item_id == orig.item_id && stack.damage == orig.damage {
                                let take = drop_ev.item.count.clamp(0, stack.count);
                                if take > 0 {
                                    let mut d = drop_ev.item.clone();
                                    d.count = take;
                                    stack.count -= take;
                                    let rem = if stack.count > 0 { Some(stack) } else { None };
                                    st.inventory.set_slot(slot_idx, rem);
                                    Some(d)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        let new_equip = [
                            (0i16, st.inventory.get_slot(held_idx).clone()),
                            (1i16, st.inventory.get_slot(8).clone()),
                            (2i16, st.inventory.get_slot(7).clone()),
                            (3i16, st.inventory.get_slot(6).clone()),
                            (4i16, st.inventory.get_slot(5).clone()),
                        ];
                        equip_updates = new_equip
                            .into_iter()
                            .zip(prev_equip)
                            .filter_map(|((slot_id, now), (_, prev))| {
                                (now != prev).then_some((slot_id, now))
                            })
                            .collect();
                        dropped_res
                    };
                    if let Some(d) = actual_drop {
                        drop_item_from_player(server, player, &world_name, d);
                    }
                }
            }
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: 0,
                action_number,
                accepted,
            });
        }
        let inv_slots = player.state.read().inventory.slots().to_vec();
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        if !equip_updates.is_empty() {
            let is_invisible = player.invisible.load(Ordering::Relaxed);
            for (eq_slot, item) in equip_updates {
                if eq_slot != 0 && is_invisible {
                    continue;
                }
                server.broadcast_world_except(
                    &world_name,
                    player.profile.uuid,
                    PlayClientbound::EntityEquipment {
                        entity_id: player.entity_id,
                        slot: eq_slot,
                        item,
                    },
                );
            }
        }
        return;
    }

    let (inv_slots, cursor_now, equip_updates) = {
        let mut st = player.state.write();
        let mut cursor = player.cursor_item.lock();
        *cursor = normalize_slot(cursor.take());
        let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
        let prev_equip = [
            (0i16, st.inventory.get_slot(held_idx).clone()),
            (1i16, st.inventory.get_slot(8).clone()),
            (2i16, st.inventory.get_slot(7).clone()),
            (3i16, st.inventory.get_slot(6).clone()),
            (4i16, st.inventory.get_slot(5).clone()),
        ];

        if mode == 6 && button == 0 {
            // Double-click stack gather across main inventory + hotbar (9..45).
            if cursor.is_some() {
                let mut inv_copy: Vec<Slot> = (9..45)
                    .map(|i| normalize_slot(st.inventory.get_slot(i).clone()))
                    .collect();
                gather_double_click_into_cursor(&mut cursor, &mut inv_copy);
                for (offset, val) in inv_copy.into_iter().enumerate() {
                    st.inventory.set_slot(9 + offset, normalize_slot(val));
                }
            }
        } else if let Some(slot_idx) = valid_slot {
            if mode == 0 && (button == 0 || button == 1) {
                let is_armor_slot = (5..=8).contains(&slot_idx);
                let mut target_slot = normalize_slot(st.inventory.get_slot(slot_idx).clone());
                let armor_ok = cursor
                    .as_ref()
                    .is_none_or(|src| is_valid_armor_for_slot(slot_idx, src.item_id));
                if !armor_ok {
                    // Reject placing non-armor items into armor slots 5..=8.
                } else if button == 0 {
                    match (&mut target_slot, &mut *cursor) {
                        (None, Some(src)) if is_armor_slot && src.count > 1 => {
                            let mut one = src.clone();
                            one.count = 1;
                            target_slot = normalize_slot(Some(one));
                            src.count -= 1;
                            if src.count <= 0 {
                                *cursor = None;
                            }
                        }
                        (Some(_), Some(src)) if is_armor_slot && src.count > 1 => {
                            // Armor slots hold at most 1 item; reject swapping a stacked cursor in.
                        }
                        (Some(dst), Some(src))
                            if !is_armor_slot
                                && dst.can_stack_with(src)
                                && dst.count < dst.max_stack_size() =>
                        {
                            let add = src.count.min(dst.max_stack_size() - dst.count);
                            dst.count += add;
                            src.count -= add;
                            if src.count <= 0 {
                                *cursor = None;
                            }
                        }
                        _ => std::mem::swap(&mut target_slot, &mut *cursor),
                    }
                } else {
                    match (&mut target_slot, &mut *cursor) {
                        (Some(dst), None) => {
                            let take = (dst.count / 2) + (dst.count % 2);
                            let mut picked = dst.clone();
                            picked.count = take;
                            *cursor = normalize_slot(Some(picked));
                            dst.count -= take;
                            if dst.count <= 0 {
                                target_slot = None;
                            }
                        }
                        (None, Some(src)) => {
                            let mut one = src.clone();
                            one.count = 1;
                            target_slot = normalize_slot(Some(one));
                            src.count -= 1;
                            if src.count <= 0 {
                                *cursor = None;
                            }
                        }
                        (Some(dst), Some(src))
                            if !is_armor_slot
                                && dst.can_stack_with(src)
                                && dst.count < dst.max_stack_size() =>
                        {
                            dst.count += 1;
                            src.count -= 1;
                            if src.count <= 0 {
                                *cursor = None;
                            }
                        }
                        _ => {}
                    }
                }
                *cursor = normalize_slot(cursor.take());
                st.inventory.set_slot(slot_idx, normalize_slot(target_slot));
            } else if mode == 1 {
                if let Some(mut item) = normalize_slot(st.inventory.get_slot(slot_idx).clone()) {
                    // Auto-equip armor when shift-clicking wearable armor from main inv / hotbar (9..45).
                    let equipped_armor = if (9..45).contains(&slot_idx) {
                        if let Some(armor_idx) = armor_slot_for_item(item.item_id) {
                            if st.inventory.get_slot(armor_idx).is_none() {
                                let mut equipped = item.clone();
                                equipped.count = 1;
                                st.inventory.set_slot(armor_idx, normalize_slot(Some(equipped)));
                                item.count -= 1;
                                let rem = if item.count > 0 { Some(item.clone()) } else { None };
                                st.inventory.set_slot(slot_idx, normalize_slot(rem));
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };

                    if !equipped_armor {
                        let target_indices: Vec<usize> = if (5..=8).contains(&slot_idx) {
                            // Armor slots try main inventory (9..36) first, then spill into hotbar (36..45).
                            (9..HOTBAR_START).chain(HOTBAR_START..45).collect()
                        } else if (HOTBAR_START..45).contains(&slot_idx) {
                            (9..HOTBAR_START).collect()
                        } else {
                            (HOTBAR_START..45).collect()
                        };
                        let mut slice: Vec<Slot> = target_indices
                            .iter()
                            .map(|&i| normalize_slot(st.inventory.get_slot(i).clone()))
                            .collect();
                        st.inventory.set_slot(slot_idx, None);
                        let rem = deposit_into_container_slots(&mut slice, item);
                        for (offset, inv_idx) in target_indices.iter().enumerate() {
                            st.inventory
                                .set_slot(*inv_idx, normalize_slot(slice[offset].clone()));
                        }
                        if let Err(leftover) = rem {
                            st.inventory
                                .set_slot(slot_idx, normalize_slot(Some(leftover)));
                        }
                    }
                }
            } else if mode == 2 && (0..=8).contains(&button) && cursor.is_none() {
                let is_armor_slot = (5..=8).contains(&slot_idx);
                let hotbar_idx = HOTBAR_START + button as usize;
                let hb_item = normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                let armor_ok = hb_item.as_ref().is_none_or(|src| {
                    is_valid_armor_for_slot(slot_idx, src.item_id)
                        && (!is_armor_slot || src.count <= 1)
                });
                if armor_ok {
                    let target_item = normalize_slot(st.inventory.get_slot(slot_idx).clone());
                    st.inventory.set_slot(slot_idx, hb_item);
                    st.inventory.set_slot(hotbar_idx, target_item);
                }
            }
        }

        let new_equip = [
            (0i16, st.inventory.get_slot(held_idx).clone()),
            (1i16, st.inventory.get_slot(8).clone()),
            (2i16, st.inventory.get_slot(7).clone()),
            (3i16, st.inventory.get_slot(6).clone()),
            (4i16, st.inventory.get_slot(5).clone()),
        ];
        let updates: Vec<(i16, Slot)> = new_equip
            .into_iter()
            .zip(prev_equip)
            .filter_map(|((slot_id, now), (_, prev))| (now != prev).then_some((slot_id, now)))
            .collect();
        (st.inventory.slots().to_vec(), cursor.clone(), updates)
    };

    if player.protocol_version < 755 {
        player.send(PlayClientbound::ConfirmTransaction {
            window_id: 0,
            action_number,
            accepted: true,
        });
    }
    player.send(PlayClientbound::WindowItems {
        window_id: 0,
        slots: inv_slots,
    });
    player.send(PlayClientbound::SetSlot {
        window_id: -1,
        slot: -1,
        item: cursor_now,
    });
    if !equip_updates.is_empty() {
        let is_invisible = player.invisible.load(Ordering::Relaxed);
        for (eq_slot, item) in equip_updates {
            if eq_slot != 0 && is_invisible {
                continue;
            }
            server.broadcast_world_except(
                &world_name,
                player.profile.uuid,
                PlayClientbound::EntityEquipment {
                    entity_id: player.entity_id,
                    slot: eq_slot,
                    item,
                },
            );
        }
    }
}
