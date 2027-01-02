//! Play state serverbound packet dispatcher with multi-world scoping, core anticheat hooks,
//! and commercial gameplay events.

use crate::anticheat_bridge::{
    process_violations, process_violations_with_movement, SingleWorldBlockLookup,
};
use crate::combat::{self, HurtFrameDecision, MeleeAttackInput};
use crate::entities::{
    ActiveExpBottle, ActiveFishingBobber, ActiveSplashPotion, ActiveThrowable, ArrowEntry,
    ThrowableKind, ITEM_EXP_BOTTLE,
};
use crate::server::{
    chunks_in_radius, deposit_into_container_slots, send_enchanting_window_properties,
    ActiveItemUse, ActiveItemUseKind, ConnectedPlayer, OpenContainer, ServerInner,
    CONTAINER_CHEST_SLOTS, WINDOW_ID_ANVIL, WINDOW_ID_ENCHANTING_TABLE,
};
use rand::Rng;
use a05777mc_nbt::{read_named_tag_with_budget, NbtBudget, NbtCompound, NbtTag};
use a05777mc_plugin::{
    BlockBreakEvent, BlockPlaceEvent, Cancellable, CommandDispatchResult, CommandSender,
    DamageCause, EntityDismountEvent, InventoryClickEvent, InventoryCloseEvent, PermissionProvider,
    PlayerChatEvent, PlayerCommandPreprocessEvent, PlayerDamageEvent, PlayerDropItemEvent,
    PlayerInteractEntityEvent, PlayerInteractEvent, PlayerMoveEvent, PlayerRespawnEvent,
    PlayerShootBowEvent, PluginMessageEvent, ServerHandle,
};
use a05777mc_protocol::{
    decode_mc_brand, steer_flags, ChatPosition, ClientStatusAction, EntityActionKind, PacketWriter,
    PlayClientbound, PlayServerbound, ProtocolVersion, UseEntityAction, MC_BRAND_CHANNEL,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, ChunkPos, Direction, GameMode, ItemStack, Location, Slot,
};
use a05777mc_world::block;
use a05777mc_world::entity::HOTBAR_START;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_CREATIVE_ITEM_NBT_BYTES: usize = 16 * 1024;
const MAX_CREATIVE_NBT_NODES: usize = 1_024;
const MAX_CREATIVE_DISPLAY_NAME_LEN: usize = 128;
const MAX_CREATIVE_LORE_LINES: usize = 16;
const MAX_CREATIVE_LORE_LINE_LEN: usize = 128;
const MAX_CREATIVE_BOOK_PAGES: usize = 50;
const MAX_CREATIVE_BOOK_PAGES_TOTAL_BYTES: usize = 8 * 1024;
/// Hard ceiling on a single Creative item's encoded `< 1.17` (`1.15.2` / `578` and `1.16.4/1.16.5`
/// / `754`) wire slot size so even a 45-slot player inventory (`<= 1.44 MiB < 2 MiB`) or 27-slot
/// chest (`<= 864 KiB << 2 MiB`) `WindowItems` packet can never exceed the `< 755` 2 MiB cap.
const MAX_CREATIVE_ENCODED_SLOT_BYTES: usize = 32 * 1024;
const _: () = assert!(27 * MAX_CREATIVE_ENCODED_SLOT_BYTES < 2 * 1024 * 1024);
const _: () = assert!(45 * MAX_CREATIVE_ENCODED_SLOT_BYTES < 2 * 1024 * 1024);

#[derive(Debug, Eq, PartialEq)]
enum CreativeNbtValidation {
    Invalid,
    ValidAsIs,
    Canonicalized(Vec<u8>),
}

/// Validates untrusted `CreativeInventoryAction` item NBT bytes against strict size, node,
/// display text, and book-page caps to prevent `< 1.17.1` Book-Ban / JSON-expansion disconnects.
///
/// - Whenever the input contained any duplicate compound keys at any depth or a non-empty root
///   name (`!root_name.is_empty() || canonical.len() != raw_nbt.len()`), returns
///   [`CreativeNbtValidation::Canonicalized`] with the [`a05777mc_nbt::to_bytes`] (`BTreeMap`
///   deduplicated, `""` root name) representation, permanently eliminating parser differentials
///   between `a05777mc_nbt` and `items.rs::parse_named_root_compound`.
/// - When `root_name.is_empty()` and `canonical.len() == raw_nbt.len()`, every tag in `raw_nbt`
///   is an exact byte-length bijection with zero trailing bytes and zero duplicate keys anywhere
///   in the tree, so returns [`CreativeNbtValidation::ValidAsIs`] preserving original byte order.
fn validate_and_canonicalize_creative_item_nbt(raw_nbt: &[u8]) -> CreativeNbtValidation {
    if raw_nbt.is_empty() || raw_nbt.len() > MAX_CREATIVE_ITEM_NBT_BYTES {
        return CreativeNbtValidation::Invalid;
    }
    let mut cursor = std::io::Cursor::new(raw_nbt);
    let mut budget = NbtBudget::new(MAX_CREATIVE_ITEM_NBT_BYTES, MAX_CREATIVE_NBT_NODES);
    let Ok((root_name, root)) = read_named_tag_with_budget(&mut cursor, &mut budget) else {
        return CreativeNbtValidation::Invalid;
    };
    if cursor.position() as usize != raw_nbt.len() {
        return CreativeNbtValidation::Invalid;
    }

    let mut total_book_pages = 0usize;
    let mut total_book_page_bytes = 0usize;
    let mut compounds: Vec<&NbtCompound> = vec![&root];
    let mut tags: Vec<&NbtTag> = Vec::new();
    while let Some(compound) = compounds.pop() {
        if let Some(display_tag) = compound.get("display") {
            let Some(display) = display_tag.as_compound() else {
                return CreativeNbtValidation::Invalid;
            };
            if let Some(name_tag) = display.get("Name") {
                let Some(name) = name_tag.as_str() else {
                    return CreativeNbtValidation::Invalid;
                };
                if name.len() > MAX_CREATIVE_DISPLAY_NAME_LEN
                    || name.as_bytes().iter().any(u8::is_ascii_control)
                {
                    return CreativeNbtValidation::Invalid;
                }
            }
            if let Some(lore_tag) = display.get("Lore") {
                let Some(lore) = lore_tag.as_list() else {
                    return CreativeNbtValidation::Invalid;
                };
                if lore.len() > MAX_CREATIVE_LORE_LINES {
                    return CreativeNbtValidation::Invalid;
                }
                for line_tag in lore {
                    let Some(line) = line_tag.as_str() else {
                        return CreativeNbtValidation::Invalid;
                    };
                    if line.len() > MAX_CREATIVE_LORE_LINE_LEN
                        || line.as_bytes().iter().any(u8::is_ascii_control)
                    {
                        return CreativeNbtValidation::Invalid;
                    }
                }
            }
        }
        if let Some(pages_tag) = compound.get("pages") {
            let Some(pages) = pages_tag.as_list() else {
                return CreativeNbtValidation::Invalid;
            };
            total_book_pages = total_book_pages.saturating_add(pages.len());
            if total_book_pages > MAX_CREATIVE_BOOK_PAGES {
                return CreativeNbtValidation::Invalid;
            }
            for page_tag in pages {
                let Some(page) = page_tag.as_str() else {
                    return CreativeNbtValidation::Invalid;
                };
                total_book_page_bytes = total_book_page_bytes.saturating_add(page.len());
                if total_book_page_bytes > MAX_CREATIVE_BOOK_PAGES_TOTAL_BYTES {
                    return CreativeNbtValidation::Invalid;
                }
            }
        }
        tags.extend(compound.values());
        while let Some(tag) = tags.pop() {
            match tag {
                NbtTag::Compound(child) => compounds.push(child),
                NbtTag::List(items) => {
                    for elem in items {
                        match elem {
                            NbtTag::Compound(child) => compounds.push(child),
                            NbtTag::List(_) => tags.push(elem),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let Ok(canonical) = a05777mc_nbt::to_bytes("", &root) else {
        return CreativeNbtValidation::Invalid;
    };
    if canonical.len() > MAX_CREATIVE_ITEM_NBT_BYTES {
        return CreativeNbtValidation::Invalid;
    }
    if !root_name.is_empty() || canonical.len() != raw_nbt.len() {
        CreativeNbtValidation::Canonicalized(canonical)
    } else {
        CreativeNbtValidation::ValidAsIs
    }
}

/// Checks whether encoding `item` for `< 1.17` (`1.15.2` / `578` and `1.16.4/1.16.5` / `754`)
/// exceeds [`MAX_CREATIVE_ENCODED_SLOT_BYTES`].
fn encoded_creative_slot_exceeds_cap(item: &ItemStack) -> bool {
    for version in [ProtocolVersion::V1_15_2, ProtocolVersion::V1_16_4] {
        let mut w = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(&mut w, &Some(item.clone()), version);
        if w.as_slice().len() > MAX_CREATIVE_ENCODED_SLOT_BYTES {
            return true;
        }
    }
    false
}

/// Sanitizes an untrusted [`ItemStack`] received via `PlayServerbound::CreativeInventoryAction`.
///
/// Returns `(sanitized_slot, was_modified)` so callers can immediately resync `SetSlot` back to
/// the creative sender whenever the item was cleared, count-clamped, canonicalized, or had
/// offending NBT stripped.
fn sanitize_creative_item(item: Option<ItemStack>) -> (Slot, bool) {
    let Some(mut s) = item else {
        return (None, false);
    };
    if s.item_id <= 0 || s.count <= 0 {
        return (None, true);
    }
    let mut was_modified = false;
    let clamped_count = s.count.clamp(1, 64);
    if clamped_count != s.count {
        s.count = clamped_count;
        was_modified = true;
    }
    if let Some((orig_len, validation)) = s
        .nbt_bytes
        .as_deref()
        .map(|raw| (raw.len(), validate_and_canonicalize_creative_item_nbt(raw)))
    {
        match validation {
            CreativeNbtValidation::Invalid => {
                tracing::debug!(
                    item_id = s.item_id,
                    nbt_len = orig_len,
                    "stripped oversized or invalid CreativeInventoryAction item NBT"
                );
                s.nbt_bytes = None;
                was_modified = true;
            }
            CreativeNbtValidation::ValidAsIs => {
                if encoded_creative_slot_exceeds_cap(&s) {
                    tracing::debug!(
                        item_id = s.item_id,
                        nbt_len = orig_len,
                        "stripped oversized CreativeInventoryAction item NBT exceeding wire cap"
                    );
                    s.nbt_bytes = None;
                    was_modified = true;
                }
            }
            CreativeNbtValidation::Canonicalized(canon_nbt) => {
                s.nbt_bytes = Some(canon_nbt);
                was_modified = true;
                if encoded_creative_slot_exceeds_cap(&s) {
                    let nbt_len = s.nbt_bytes.as_ref().map_or(0, Vec::len);
                    tracing::debug!(
                        item_id = s.item_id,
                        nbt_len,
                        "stripped oversized CreativeInventoryAction item NBT exceeding wire cap"
                    );
                    s.nbt_bytes = None;
                }
            }
        }
    }
    (Some(s), was_modified)
}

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
            player.last_dig_swing_ms.store(0, Ordering::Relaxed);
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
            cursor_x,
            cursor_y,
            cursor_z,
        } => {
            player.is_digging.store(false, Ordering::Relaxed);
            player.last_action_packet_ms.store(
                server.anticheat.elapsed_ms().saturating_add(1),
                Ordering::Relaxed,
            );
            handle_block_placement(
                server, player, location, face, held_item, cursor_x, cursor_y, cursor_z,
            );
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
                let new_slot = slot as u8;
                player.is_digging.store(false, Ordering::Relaxed);
                let use_vs = server.anticheat.set_using_item_ext(
                    player.profile.uuid,
                    false,
                    a05777mc_anticheat::ItemUseKind::None,
                    server.anticheat.elapsed_ms(),
                );
                let _ = server.clear_active_item_use(player);
                if process_violations(server, player, use_vs).kicked {
                    return;
                }
                let (new_item_if_changed, holds_rod) = {
                    let mut st = player.state.write();
                    let old_slot = st.inventory.held_slot();
                    let changed = if old_slot == new_slot {
                        None
                    } else {
                        let old_item = st.inventory.held_item().clone();
                        st.inventory.set_held_slot(new_slot);
                        let new_item = st.inventory.held_item().clone();
                        (old_item != new_item).then_some(new_item)
                    };
                    let rod = st
                        .inventory
                        .held_item()
                        .as_ref()
                        .is_some_and(|s| !s.is_empty() && s.item_id == 346);
                    (changed, rod)
                };
                if !holds_rod {
                    server.despawn_player_fishing_bobber(player.profile.uuid);
                }
                if let Some(new_item) = new_item_if_changed {
                    let world_name = player.world.read().clone();
                    server.record_player_equipment_change(player, &world_name, 0, new_item);
                }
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
            let ac_now_ms = server.anticheat.elapsed_ms();
            let now_ms = ac_now_ms.saturating_add(1);
            let last_dig_ms = player.last_dig_swing_ms.load(Ordering::Relaxed);
            let mut active_digging = player.is_digging.load(Ordering::Relaxed);
            if active_digging {
                if last_dig_ms != 0 && now_ms.saturating_sub(last_dig_ms) > 500 {
                    player.is_digging.store(false, Ordering::Relaxed);
                    active_digging = false;
                } else {
                    player.last_dig_swing_ms.store(now_ms, Ordering::Relaxed);
                }
            }
            // Only forward non-mining arm swings to anticheat (`NoSwing`, `PostPacket`,
            // `AutoClicker`); 1.8.9 clients emit `Animation` every tick while mining blocks.
            if !active_digging && (last_dig_ms == 0 || now_ms.saturating_sub(last_dig_ms) > 150) {
                let ac_violations = server
                    .anticheat
                    .on_arm_swing(player.profile.uuid, ac_now_ms);
                let ac_outcome = process_violations(server, player, ac_violations);
                if ac_outcome.kicked {
                    return;
                }
            } else {
                // Still notify `NoSwing` when skipping `AutoClicker` for a mining swing so
                // attacking immediately after breaking a block never false-flags.
                server
                    .anticheat
                    .on_arm_swing_digging(player.profile.uuid, ac_now_ms);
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
            server.record_player_swing(player, &world_name);
        }
        PlayServerbound::EntityAction { action, .. } => {
            let has_blindness = player
                .effect_amplifier(15, server.current_tick())
                .is_some();
            let (sneaking, sprinting, changed) = {
                let mut st = player.state.write();
                let old_sneaking = st.sneaking;
                let old_sprinting = st.sprinting;
                match action {
                    EntityActionKind::StartSneaking => {
                        st.sneaking = true;
                        st.sprinting = false;
                    }
                    EntityActionKind::StopSneaking => st.sneaking = false,
                    EntityActionKind::StartSprinting => {
                        let food_ok = st.food > 6
                            || !matches!(st.gamemode, GameMode::Survival | GameMode::Adventure);
                        // On 1.21.6+ (`>= 771`), `StartSneaking`/`StopSneaking` are synthesized
                        // from `PlayerInput` independently of `PlayerCommand(StartSprinting)`.
                        // Never drop `StartSprinting` due to a 1-tick stale `st.sneaking`.
                        st.sprinting = (player.protocol_version >= 771 || !st.sneaking)
                            && food_ok
                            && !has_blindness;
                    }
                    EntityActionKind::StopSprinting => st.sprinting = false,
                    _ => {}
                }
                let changed = (st.sneaking != old_sneaking) || (st.sprinting != old_sprinting);
                (st.sneaking, st.sprinting, changed)
            };
            if matches!(
                action,
                EntityActionKind::StartSneaking
                    | EntityActionKind::StopSneaking
                    | EntityActionKind::StartSprinting
                    | EntityActionKind::StopSprinting
            ) {
                let is_start_sprinting = matches!(action, EntityActionKind::StartSprinting);
                let post_vs = server
                    .anticheat
                    .on_entity_action_post(player.profile.uuid, is_start_sprinting);
                if process_violations(server, player, post_vs).kicked {
                    return;
                }
            }
            let sneak_vs = if matches!(
                action,
                EntityActionKind::StartSneaking | EntityActionKind::StopSneaking
            ) {
                server
                    .anticheat
                    .set_player_sneaking_checked(player.profile.uuid, sneaking)
            } else {
                server
                    .anticheat
                    .set_player_sneaking(player.profile.uuid, sneaking);
                Vec::new()
            };
            server
                .anticheat
                .set_player_sprinting(player.profile.uuid, sprinting);
            if !sneak_vs.is_empty() && process_violations(server, player, sneak_vs).kicked {
                return;
            }

            if changed {
                let world_name = player.world.read().clone();
                server.record_player_metadata_change(player, &world_name);
            }
        }
        PlayServerbound::CloseWindow { window_id } => {
            server.anticheat.on_window_close(player.profile.uuid);
            let _ = server.clear_active_item_use(player);
            let cur = player.open_window_id.load(Ordering::Acquire);
            if window_id == 0 || cur == window_id {
                player.open_window_id.store(0, Ordering::Release);
                server.set_player_open_container(player, None);
                *player.gui_window_slots.lock() = None;
                player.gui_seq.fetch_add(1, Ordering::Release);
                server.return_cursor_item(player);
                server.return_player_crafting_grid(player);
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
            let ac_violations = server.anticheat.check_window_click(
                player.profile.uuid,
                window_id,
                slot,
                button,
                mode,
                server.anticheat.elapsed_ms(),
            );
            let ac_outcome = process_violations(server, player, ac_violations);
            if ac_outcome.kicked {
                return;
            }
            if ac_outcome.cancelled {
                resync_cancelled_window_click(
                    server,
                    player,
                    window_id,
                    button,
                    action_number,
                    mode,
                    false,
                );
                return;
            }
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
                let gui_seq_changed = player.gui_seq.load(Ordering::Acquire) != gui_seq_before;
                resync_cancelled_window_click(
                    server,
                    player,
                    window_id,
                    button,
                    action_number,
                    mode,
                    gui_seq_changed,
                );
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
        PlayServerbound::TransactionPong { id, accepted } => {
            let now_ms = server.anticheat.elapsed_ms();
            let violations = server.anticheat.on_transaction_response_checked(
                player.profile.uuid,
                id,
                accepted,
                now_ms,
            );
            let _ = process_violations(server, player, violations);
        }
        PlayServerbound::CreativeInventoryAction { slot, clicked_item } => {
            if player.is_dead.load(Ordering::Acquire) {
                return;
            }
            if player.state.read().gamemode != GameMode::Creative {
                return;
            }
            let (sanitized_item, was_modified) = sanitize_creative_item(clicked_item);

            if slot == -1 {
                if player.state.read().gamemode == GameMode::Creative {
                    if let Some(item) = sanitized_item {
                        let world_name = player.world.read().clone();
                        if !server.can_player_drop_item(player, &world_name) {
                            return;
                        }
                        let mut drop_ev = PlayerDropItemEvent {
                            uuid: player.profile.uuid,
                            slot: 0,
                            item,
                            cancelled: false,
                        };
                        server.events.fire(&mut drop_ev);
                        if !drop_ev.cancelled && !drop_ev.item.is_empty() {
                            drop_item_from_player(server, player, &world_name, drop_ev.item);
                        }
                    }
                }
                return;
            }

            let mut armor_rejected: Option<(usize, Slot)> = None;
            let mut applied_creative_slot = false;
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
                        applied_creative_slot = true;
                        let prev_item = st.inventory.get_slot(idx).clone();
                        st.inventory.set_slot(idx, sanitized_item.clone());
                        if prev_item == sanitized_item {
                            None
                        } else {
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
            if applied_creative_slot && was_modified {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot,
                    item: sanitized_item.clone(),
                });
            }
            if let Some(eq) = eq_slot {
                if eq == 0 {
                    let _ = server.clear_active_item_use(player);
                }
                if eq == 0 || !player.invisible.load(Ordering::Relaxed) {
                    let world_name = player.world.read().clone();
                    server.record_player_equipment_change(player, &world_name, eq, sanitized_item);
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
            let (old_vd, new_vd, skin_changed) = {
                let mut st = player.state.write();
                let old = st.view_distance;
                let old_skin_parts = st.skin_parts;
                let vd = (view_distance.max(2) as u8).clamp(2, server_cap);
                st.view_distance = vd;
                st.skin_parts = displayed_skin_parts;
                (old, vd, old_skin_parts != displayed_skin_parts)
            };
            if skin_changed {
                let world_name = player.world.read().clone();
                server.record_player_metadata_change(player, &world_name);
            }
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
                    if player.protocol_version >= 477 {
                        player.send(PlayClientbound::UpdateViewDistance {
                            view_distance: i32::from(new_vd.clamp(2, 16)),
                        });
                    }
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
                player.hunger_drain_enabled.store(false, Ordering::Relaxed);
                player.max_no_damage_ticks.store(20, Ordering::Relaxed);
                player.zero_damage_melee.store(false, Ordering::Relaxed);
                player.armor_durability_damage.store(false, Ordering::Relaxed);
                *player.food_exhaustion.lock() = 0.0;
                server.set_fire_ticks(player.profile.uuid, 0);
                let _ = player.active_item_use.lock().take();
                server.detach_all_links(player.profile.uuid);
                server.despawn_player_fishing_bobber(player.profile.uuid);
                let prev_wid = player.open_window_id.swap(0, Ordering::AcqRel);
                if prev_wid != 0 {
                    player.send(PlayClientbound::CloseWindow {
                        window_id: prev_wid,
                    });
                }
                server.set_player_open_container(player, None);
                server.return_player_crafting_grid(player);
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
                let budget = server.effective_max_chunks_per_tick().max(1);
                let mut prepared = Vec::with_capacity(respawn_chunks.len().min(budget));
                let mut deferred_respawn_chunks = Vec::new();
                for (idx, &cpos) in respawn_chunks.iter().enumerate() {
                    let ready_frames = if idx == 0 {
                        // Always encode/send the spawn chunk synchronously so the player lands
                        // on solid ground immediately and 1.20.2+ receives a non-empty batch.
                        server.get_or_encode_chunk_wire_frames(
                            &target_w,
                            cpos,
                            player_ver,
                            player.compression_threshold,
                        )
                    } else if prepared.len() < budget {
                        server.try_get_cached_chunk_wire_frames(
                            target_w.name(),
                            &target_w,
                            cpos,
                            player_ver,
                            player.compression_threshold,
                        )
                    } else {
                        None
                    };
                    if let Some(frames) = ready_frames {
                        prepared.push((cpos, frames));
                    } else {
                        deferred_respawn_chunks.push(cpos);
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
                        let tp_guard = crate::server::OutboundTeleportGuard::new(player);
                        let cleared_resync_due = player.chunk_resync_due.lock().take().is_some();
                        if cleared_resync_due {
                            let _ = server.pending_chunk_resync_count.try_update(
                                Ordering::AcqRel,
                                Ordering::Acquire,
                                |cur| Some(cur.saturating_sub(1)),
                            );
                        }
                        server.clear_player_chunk_stream(player);
                        let client_clears_world = player.protocol_version >= 735;
                        server.clear_viewer_tracking(player, &cur_world, !client_clears_world);

                        // Arm anticheat teleport BEFORE mutating `st.location` so concurrent
                        // movement/look packets cannot feed `old_loc -> dest_loc` into physics checks.
                        server
                            .anticheat
                            .on_player_teleport(player.profile.uuid, &cur_world, dest_loc);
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
                            player.update_last_fixed_pos(dest_loc);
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
                        for &cpos in &old_chunks {
                            target_w.touch_chunk(cpos);
                        }
                        player.clear_loaded_chunks_sent();
                        player.mark_movement_synced(&cur_world, dest_loc);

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

                        // Resync active non-expired potion effects after Respawn so effects
                        // applied during `PlayerRespawnEvent` are not wiped client-side.
                        let now_tick = server.current_tick();
                        let active_effects: Vec<(i8, i8, i32)> = {
                            let states = player.effect_states.lock();
                            states
                                .iter()
                                .filter(|&(_, &(_, expires_at))| now_tick < expires_at)
                                .map(|(&eff_id, &(amp, expires_at))| {
                                    let rem = (expires_at - now_tick).min(i32::MAX as u64) as i32;
                                    (eff_id, amp.max(0), rem)
                                })
                                .collect()
                        };
                        for (eff_id, amp, rem) in active_effects {
                            player.send(PlayClientbound::EntityEffect {
                                entity_id: player.entity_id,
                                effect_id: eff_id,
                                amplifier: amp,
                                duration: rem,
                                hide_particles: false,
                            });
                        }
                        player.send(PlayClientbound::EntityMetadata {
                            entity_id: player.entity_id,
                            metadata: player.current_metadata(),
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

                        if cleared_resync_due && player.protocol_version >= 477 {
                            player.send(PlayClientbound::UpdateViewDistance {
                                view_distance: i32::from(view_distance.clamp(2, 16)),
                            });
                        }

                        let sent_chunks = player.send_preframed_chunk_batch(Some(dest_chunk), prepared);
                        if !sent_chunks.is_empty() {
                            {
                                let mut st = player.state.write();
                                for &cpos in &sent_chunks {
                                    st.loaded_chunks.insert(cpos);
                                }
                            }
                            player.record_loaded_chunks_sent(
                                &sent_chunks,
                                server.anticheat.elapsed_ms(),
                            );
                        }
                        if player.disconnect_flag.load(Ordering::Acquire) {
                            return;
                        }
                        if !deferred_respawn_chunks.is_empty() {
                            server.queue_player_chunk_stream(
                                player,
                                &cur_world,
                                &target_w,
                                deferred_respawn_chunks,
                                true,
                            );
                        }

                        // Only re-arm if the teleport armed above was prematurely consumed or
                        // expired; calling `on_player_teleport` unconditionally here sees
                        // `dist_sq == 0` and would clobber the long-distance `max(20)` grace floor.
                        if !server
                            .anticheat
                            .has_pending_teleport(player.profile.uuid)
                        {
                            server.anticheat.on_player_teleport(
                                player.profile.uuid,
                                &cur_world,
                                dest_loc,
                            );
                        }
                        player.send(PlayClientbound::PlayerPositionAndLook {
                            x: dest_loc.x,
                            y: dest_loc.y,
                            z: dest_loc.z,
                            yaw: dest_loc.yaw,
                            pitch: dest_loc.pitch,
                            flags: 0,
                        });
                        drop(tp_guard);
                        player.mark_movement_synced(&cur_world, dest_loc);
                        player.reset_hurt_frames();
                        player.is_dead.store(false, Ordering::Release);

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
        PlayServerbound::ClientTickEnd => {
            let now_ms = server.anticheat.elapsed_ms();
            server
                .anticheat
                .on_client_tick_end_at(player.profile.uuid, now_ms);
        }
        PlayServerbound::EnchantItem {
            window_id,
            enchantment,
        } => {
            handle_enchant_item(server, player, window_id, enchantment);
        }
        PlayServerbound::RenameItem { name } => {
            handle_rename_item(server, player, &name);
        }
        PlayServerbound::Spectate { .. } | PlayServerbound::ResourcePackStatus { .. } => {}
    }
}

fn resync_cancelled_window_click(
    server: &ServerInner,
    player: &ConnectedPlayer,
    window_id: u8,
    button: i8,
    action_number: i16,
    mode: i8,
    gui_seq_changed: bool,
) {
    if player.protocol_version < 755 {
        player.send(PlayClientbound::ConfirmTransaction {
            window_id: window_id as i8,
            action_number,
            accepted: false,
        });
    }
    if gui_seq_changed {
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
            match open {
                OpenContainer::WorldChest {
                    window_id: wid,
                    world,
                    pos,
                } => {
                    if wid == window_id {
                        if let Some(container_arc) = server
                            .world_chests
                            .get(&(world, pos))
                            .map(|r| Arc::clone(r.value()))
                        {
                            let cslots = container_arc.lock().to_vec();
                            player.send(PlayClientbound::WindowItems {
                                window_id,
                                slots: cslots,
                            });
                        }
                    }
                }
                OpenContainer::EnderChest {
                    window_id: wid,
                    owner,
                    ..
                } => {
                    if wid == window_id {
                        let container_arc = server.ender_chest_arc(owner);
                        let cslots = container_arc.lock().to_vec();
                        player.send(PlayClientbound::WindowItems {
                            window_id,
                            slots: cslots,
                        });
                    }
                }
                OpenContainer::CraftingTable {
                    window_id: wid,
                    grid,
                    ..
                } => {
                    if wid == window_id {
                        let mut cslots = Vec::with_capacity(46);
                        cslots.push(crate::crafting::match_3x3(&grid));
                        cslots.extend(grid.iter().cloned());
                        let st = player.state.read();
                        for inv_idx in 9..45 {
                            cslots.push(st.inventory.get_slot(inv_idx).clone());
                        }
                        drop(st);
                        player.send(PlayClientbound::WindowItems {
                            window_id,
                            slots: cslots,
                        });
                    }
                }
                OpenContainer::EnchantingTable {
                    window_id: wid,
                    item,
                    lapis,
                    offers,
                    ..
                } => {
                    if wid == window_id {
                        let mut cslots = Vec::with_capacity(38);
                        cslots.push(item);
                        cslots.push(lapis);
                        let st = player.state.read();
                        for inv_idx in 9..45 {
                            cslots.push(st.inventory.get_slot(inv_idx).clone());
                        }
                        drop(st);
                        player.send(PlayClientbound::WindowItems {
                            window_id,
                            slots: cslots,
                        });
                        let xp_seed = player.xp_seed.load(Ordering::Relaxed);
                        send_enchanting_window_properties(player, window_id, xp_seed, &offers);
                    }
                }
                OpenContainer::Anvil {
                    window_id: wid,
                    left,
                    right,
                    output,
                    xp_cost,
                    ..
                } => {
                    if wid == window_id {
                        let mut cslots = Vec::with_capacity(39);
                        let st = player.state.read();
                        let wire_out = anvil_wire_output(&output, xp_cost, st.gamemode);
                        cslots.push(left);
                        cslots.push(right);
                        cslots.push(wire_out);
                        for inv_idx in 9..45 {
                            cslots.push(st.inventory.get_slot(inv_idx).clone());
                        }
                        drop(st);
                        player.send(PlayClientbound::WindowItems {
                            window_id,
                            slots: cslots,
                        });
                        player.send(PlayClientbound::WindowProperty {
                            window_id,
                            property: 0,
                            value: xp_cost,
                        });
                    }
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
}

fn handle_keep_alive(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    keep_alive_id: i32,
) {
    let matched_sent_at = {
        let mut pending = player.pending_keep_alives.write();
        if let Some(pos) = pending.iter().position(|&(id, _)| id == keep_alive_id) {
            let (_, sent_at) = pending[pos];
            pending.drain(..=pos);
            *player.last_keep_alive_ack.write() = Instant::now();
            Some(sent_at)
        } else {
            None
        }
    };
    if let Some(fallback_sent_at) = matched_sent_at {
        // Prefer the actual socket-write timestamp recorded alongside the paired `TransactionPing`
        // (avoiding outbound chunk/entity queue skew), falling back to channel-enqueue time.
        let written_at = player
            .take_keepalive_written(keep_alive_id)
            .unwrap_or(fallback_sent_at);
        let ping = written_at.elapsed().as_millis().min(i32::MAX as u128) as i32;
        player.state.write().ping = ping;
        let raw_rtt_ms = ping.max(0) as u32;
        let clamped_sample = raw_rtt_ms.min(1000);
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
        let ping_spoof_violations = server.anticheat.on_raw_keepalive_rtt(
            player.profile.uuid,
            raw_rtt_ms,
            server.anticheat.elapsed_ms(),
        );
        let ac_outcome = process_violations(server, player, ping_spoof_violations);
        if ac_outcome.kicked {
            return;
        }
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

    let exempt_from_chat_limit =
        message.starts_with('/') && server.permissions.is_op(player.profile.uuid);
    let chat_allowed =
        exempt_from_chat_limit || player.chat_bucket.lock().try_consume(Instant::now());
    if !chat_allowed {
        player.send(PlayClientbound::ChatMessage {
            message: ChatComponent::from_legacy_str(lang.tr(
                "§c发送消息或指令过于频繁，请稍后再试。",
                "§cYou are sending messages or commands too fast. Please slow down.",
            )),
            position: ChatPosition::Chat,
        });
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
                let redacted = crate::commands::redact_sensitive_command(&cmd);
                let _ = server.send_message(
                    uuid,
                    ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cUnknown command \"{redacted}\". Type /help for help.")
                    } else {
                        format!("§c未知指令 \"{redacted}\"，请输入 /help 查看可用指令。")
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

fn eye_to_aabb_dist_sq(eye: (f64, f64, f64), aabb: &a05777mc_anticheat::Aabb) -> f64 {
    let cx = eye.0.clamp(aabb.min_x, aabb.max_x);
    let cy = eye.1.clamp(aabb.min_y, aabb.max_y);
    let cz = eye.2.clamp(aabb.min_z, aabb.max_z);
    let dx = eye.0 - cx;
    let dy = eye.1 - cy;
    let dz = eye.2 - cz;
    dx * dx + dy * dy + dz * dz
}

fn mob_aabb_for(mob_type: u8, loc: Location) -> a05777mc_anticheat::Aabb {
    let (half_w, height) = match mob_type {
        99 => (0.7, 2.9),      // Iron Golem
        60 => (0.2, 0.3),      // Silverfish
        63 => (8.0, 8.0),      // Ender Dragon
        55 | 62 => (1.0, 2.0), // Slime / Magma Cube
        _ => (0.45, 1.8),
    };
    a05777mc_anticheat::Aabb::new(
        loc.x - half_w,
        loc.y,
        loc.z - half_w,
        loc.x + half_w,
        loc.y + height,
        loc.z + half_w,
    )
}

fn object_aabb_for(kind: i8, loc: Location) -> a05777mc_anticheat::Aabb {
    let (half_w, y_min_off, y_max_off) = match kind {
        // Fireball / SmallFireball: with the +0.1 collision border this matches vanilla's
        // 3.0 x 3.0 x 3.0 (1.0F pick-radius) deflection hitbox.
        63 | 64 => (1.4, -0.9, 1.9),
        50 => (0.49, 0.0, 0.98), // PrimedTNT
        _ => (0.35, 0.0, 0.7),
    };
    a05777mc_anticheat::Aabb::new(
        loc.x - half_w,
        loc.y + y_min_off,
        loc.z - half_w,
        loc.x + half_w,
        loc.y + y_max_off,
        loc.z + half_w,
    )
}

/// Checks server-authoritative ground support beneath `loc`'s `±0.3` footprint using a single
/// [`a05777mc_world::World::sample_block_box`] call (at most 1 chunk read lock per touched chunk)
/// and protocol-aware collision shelf heights.
pub(crate) fn is_server_supported_on_ground(
    world: &a05777mc_world::World,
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
                for rel_h in a05777mc_anticheat::block_collision_heights_for_protocol(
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
    target_entity_id: a05777mc_types::EntityId,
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

    let (target_aabb, npc_id, non_player_attack_target, is_fireball_target): (
        a05777mc_anticheat::Aabb,
        Option<String>,
        Option<(Location, a05777mc_anticheat::Aabb)>,
        bool,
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
        (
            a05777mc_anticheat::Aabb::from_player_location(&vloc),
            None,
            None,
            false,
        )
    } else if let Some((id, nloc)) = npc_target {
        (
            a05777mc_anticheat::Aabb::from_player_location(&nloc),
            Some(id),
            None,
            false,
        )
    } else if let Some((mob_type, mloc)) = mob_target {
        let aabb = mob_aabb_for(mob_type, mloc);
        // Non-player living mobs do not have per-tick rewind history in `AnticheatEngine`;
        // union with the mob's recent previous tick AABB (when moving) and expand horizontally
        // by 0.25 and vertically by 0.15 so moving mobs under 50-150ms latency do not false-flag.
        let mut ac_aabb = aabb;
        if let Some((prev_loc, prev_tick)) = server.mob_prev_location(target_entity_id) {
            if server.current_tick().saturating_sub(prev_tick) <= 5 {
                let dx = mloc.x - prev_loc.x;
                let dy = (mloc.y - prev_loc.y).abs();
                let dz = mloc.z - prev_loc.z;
                if dx * dx + dz * dz <= 1.5 * 1.5 && dy <= 1.5 {
                    let prev_aabb = mob_aabb_for(mob_type, prev_loc);
                    ac_aabb = a05777mc_anticheat::Aabb::new(
                        ac_aabb.min_x.min(prev_aabb.min_x),
                        ac_aabb.min_y.min(prev_aabb.min_y),
                        ac_aabb.min_z.min(prev_aabb.min_z),
                        ac_aabb.max_x.max(prev_aabb.max_x),
                        ac_aabb.max_y.max(prev_aabb.max_y),
                        ac_aabb.max_z.max(prev_aabb.max_z),
                    );
                }
            }
        }
        let ac_aabb = ac_aabb.expanded(0.25, 0.15, 0.25);
        (aabb, None, Some((mloc, ac_aabb)), false)
    } else if let Some((kind, oloc)) = obj_target {
        let aabb = object_aabb_for(kind, oloc);
        let is_fireball = matches!(kind, 63 | 64);
        // Fast-moving BedWars fireballs are not lag-compensated in `AnticheatEngine`; exempt
        // fireball attacks from tight `check_attack_with_aabb` while still enforcing `hard_reach = 8.5`.
        let ac_target = (!is_fireball).then_some((oloc, aabb));
        (aabb, None, ac_target, is_fireball)
    } else {
        // Target entity does not exist in attacker's world.
        return;
    };

    let effective_hard_reach_sq = if is_attack && is_fireball_target {
        8.5_f64 * 8.5_f64
    } else {
        hard_reach_sq
    };

    if eye_to_aabb_dist_sq(eye, &target_aabb) > effective_hard_reach_sq {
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

    // Run anticheat combat checks for attackable non-player mobs/objects BEFORE firing plugin events,
    // and evaluate non-attack `Interact` / `InteractAt` packets for `PostPacket` ordering.
    // Note: `set_attack_kb_enchant` is strictly for player melee attacks (not non-player mobs).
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
    } else {
        let vs = server.anticheat.on_entity_interact(player.profile.uuid);
        let outcome = process_violations(server, player, vs);
        if outcome.cancelled || outcome.kicked {
            return;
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

    let kb_level = {
        let st = player.state.read();
        crate::combat::melee_weapon_enchants(st.inventory.held_item().as_ref()).1
    };
    server
        .anticheat
        .set_attack_kb_enchant(player.profile.uuid, kb_level);

    let lookup = SingleWorldBlockLookup::new(&server.worlds, &attacker_world);
    let ac_now_ms = server.anticheat.elapsed_ms();
    let violations = server.anticheat.check_attack(
        player.profile.uuid,
        Some(victim.profile.uuid),
        target_entity_id,
        victim_loc,
        &lookup,
        ac_now_ms,
        server.current_tick(),
    );
    let outcome = process_violations(server, player, violations);
    if outcome.cancelled
        || outcome.kicked
        || server
            .anticheat
            .is_attack_suppressed(player.profile.uuid, ac_now_ms)
    {
        return;
    }

    // On 1.9+ (`>= 107`) with `legacy_pvp_1_8 = false`, vanilla clients gate `0.6x` sprint-hit
    // slowdown behind attack recharge (`> 0.9` cooldown); clear strict `must_attack_slow` so
    // non-fully-charged 1.9+ hits never false-flag `KeepSprint`.
    if !server.config.multiversion.legacy_pvp_1_8 && player.protocol_version >= 107 {
        server.anticheat.clear_must_attack_slow(player.profile.uuid);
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
                .get_block_if_loaded_or_empty(feet)
                .unwrap_or(BlockState::AIR)
                .block_id();
            let h_id = w
                .get_block_if_loaded_or_empty(head)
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

    // Opt-in Boxing zero-damage melee mode: full i-frames, cancellable PlayerDamageEvent(0.0),
    // EntityStatus(2) + hurt sound + crit/sharpness FX, full 1.8.9 knockback, and attacker sprint
    // slowdown — WITHOUT subtracting victim HP!
    if victim.zero_damage_melee.load(Ordering::Relaxed) {
        // Atomically claim the hurt invulnerability frame BEFORE firing `PlayerDamageEvent` so a
        // concurrent second attacker (e.g. 2v2 Boxing) is rejected immediately while the first
        // hit's event is in-flight. Restores `(prev_hrt, prev_last_damage)` cleanly on cancel/abort.
        struct ZeroDamageHurtClaim<'a> {
            victim: &'a ConnectedPlayer,
            claimed_ticks: u8,
            prev_hrt: u8,
            prev_last_damage: f32,
            committed: bool,
        }
        impl Drop for ZeroDamageHurtClaim<'_> {
            fn drop(&mut self) {
                if !self.committed {
                    let mut hurt = self.victim.hurt_state.lock();
                    if hurt.last_damage == 0.0
                        && (hurt.hurt_resistant_ticks == self.claimed_ticks
                            || hurt.hurt_resistant_ticks > self.prev_hrt)
                    {
                        hurt.hurt_resistant_ticks = self.prev_hrt;
                        hurt.last_damage = self.prev_last_damage;
                    }
                }
            }
        }

        let max_ticks = victim.max_no_damage_ticks() as u8;
        let half = max_ticks / 2;
        let claimed = {
            let mut hurt = victim.hurt_state.lock();
            if hurt.hurt_resistant_ticks > half {
                None
            } else {
                let prev = (hurt.hurt_resistant_ticks, hurt.last_damage);
                hurt.hurt_resistant_ticks = max_ticks;
                hurt.last_damage = 0.0;
                Some(prev)
            }
        };
        let Some((prev_hrt, prev_last_damage)) = claimed else {
            if player.is_cooperative_teammate(&victim.profile.name) {
                server.anticheat.clear_must_attack_slow(player.profile.uuid);
            }
            return;
        };
        let mut hurt_claim = ZeroDamageHurtClaim {
            victim: &victim,
            claimed_ticks: max_ticks,
            prev_hrt,
            prev_last_damage,
            committed: false,
        };

        let vel_before = victim.velocity_seq.load(Ordering::Acquire);
        let tp_before = victim.teleport_seq.load(Ordering::Acquire);
        let mut dmg_ev = PlayerDamageEvent {
            uuid: victim.profile.uuid,
            attacker: Some(player.profile.uuid),
            damage: 0.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        server.events.fire(&mut dmg_ev);
        if dmg_ev.cancelled
            || victim.is_dead.load(Ordering::Acquire)
            || player.is_dead.load(Ordering::Acquire)
            || *player.world.read() != attacker_world
            || *victim.world.read() != attacker_world
        {
            server.anticheat.clear_must_attack_slow(player.profile.uuid);
            return;
        }
        let victim_immune = {
            let vst = victim.state.read();
            matches!(vst.gamemode, GameMode::Creative | GameMode::Spectator)
                || vst.abilities.invulnerable
        };
        if victim_immune {
            server.anticheat.clear_must_attack_slow(player.profile.uuid);
            return;
        }
        hurt_claim.committed = true;
        drop(hurt_claim);
        let post_max = victim.max_no_damage_ticks() as u8;
        if post_max != max_ticks {
            let mut hurt = victim.hurt_state.lock();
            if hurt.hurt_resistant_ticks == max_ticks && hurt.last_damage == 0.0 {
                hurt.hurt_resistant_ticks = post_max;
            }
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
        server.broadcast_world(
            &attacker_world,
            PlayClientbound::EntityStatus {
                entity_id: victim.entity_id,
                status: 2,
            },
        );
        let hurt_pitch = rand::thread_rng().gen_range(0.85_f32..=1.15_f32);
        server.play_sound_world(
            &attacker_world,
            "game.player.hurt",
            victim_loc,
            1.0,
            hurt_pitch,
        );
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
        if attacker_sprinting {
            player.state.write().sprinting = false;
            server.broadcast_world(
                &attacker_world,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata: player.current_metadata(),
                },
            );
        }
        return;
    }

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
        server.anticheat.clear_must_attack_slow(player.profile.uuid);
        return;
    }

    // Read-only i-frame peek before firing PlayerDamageEvent so rejected hits during the
    // hurt invulnerability window do not trigger knockback, sprint reset, or plugin side-effects,
    // and Differential hits report their actual effective HP delta (avoiding false-lethal kills).
    let max_no_dmg = victim.max_no_damage_ticks();
    let (event_damage, prior_window_damage) = match combat::peek_hurt_frames_with_max(
        &victim.hurt_state.lock(),
        reduced_damage,
        DamageCause::Melee,
        max_no_dmg,
    ) {
        HurtFrameDecision::Rejected => {
            // On vanilla clients (`EntityOtherPlayerMP.attackEntityFrom` / `RemotePlayer.hurt`),
            // hitting an active Survival enemy during server i-frames STILL applies `0.6x` sprint-hit
            // slowdown — so keep `must_attack_slow` active for enemy PvP (preventing KeepSprint
            // bypasses via high-CPS i-frame hits), and only clear for cooperative teammates whose
            // client skips friendly-fire attacks.
            if player.is_cooperative_teammate(&victim.profile.name) {
                server.anticheat.clear_must_attack_slow(player.profile.uuid);
            }
            return;
        }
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
        server.anticheat.clear_must_attack_slow(player.profile.uuid);
        return;
    }
    {
        let vst = victim.state.read();
        if matches!(vst.gamemode, GameMode::Creative | GameMode::Spectator)
            || vst.abilities.invulnerable
        {
            server.anticheat.clear_must_attack_slow(player.profile.uuid);
            return;
        }
    }

    let decision = {
        let max_ticks = victim.max_no_damage_ticks();
        let half = (max_ticks / 2) as u8;
        let mut hurt = victim.hurt_state.lock();
        let eval_amount = if hurt.hurt_resistant_ticks > half {
            dmg_ev.damage + prior_window_damage
        } else {
            dmg_ev.damage
        };
        combat::evaluate_hurt_frames_with_max(&mut hurt, eval_amount, DamageCause::Melee, max_ticks)
    };
    match decision {
        HurtFrameDecision::Rejected => {
            if player.is_cooperative_teammate(&victim.profile.name) {
                server.anticheat.clear_must_attack_slow(player.profile.uuid);
            }
            return;
        }
        HurtFrameDecision::Differential { .. } => {
            // Higher hit inside i-frame window: apply differential damage only (no KB / hurt FX).
            let died = server.apply_post_event_damage_with_decision_ex(
                &victim,
                decision,
                Some(player.profile.uuid),
                DamageCause::Melee,
                Some(attack.raw_damage),
            );
            server.add_food_exhaustion(player, 0.3);
            if attack.fire_aspect_level > 0
                && !died
                && !victim.is_dead.load(Ordering::Acquire)
                && victim.teleport_seq.load(Ordering::Acquire) == tp_before
                && *victim.world.read() == attacker_world
            {
                let burn_ticks = i32::from(attack.fire_aspect_level).saturating_mul(80);
                if burn_ticks > server.get_fire_ticks(victim.profile.uuid) {
                    server.set_fire_ticks(victim.profile.uuid, burn_ticks);
                }
            }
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
    // Do NOT force-clear `anticheat.set_player_sprinting(uuid, false)` here: vanilla Ctrl /
    // ToggleSprint clears and immediately re-enables sprinting in the same client tick without
    // resending `StartSprinting`, so `EntityAction` must remain the anticheat source of truth.
    if attacker_sprinting {
        player.state.write().sprinting = false;
        server.broadcast_world(
            &attacker_world,
            PlayClientbound::EntityMetadata {
                entity_id: player.entity_id,
                metadata: player.current_metadata(),
            },
        );
    }

    let died = server.apply_post_event_damage_with_decision_ex(
        &victim,
        decision,
        Some(player.profile.uuid),
        DamageCause::Melee,
        Some(attack.raw_damage),
    );
    server.add_food_exhaustion(player, 0.3);
    if attack.fire_aspect_level > 0
        && !died
        && !victim.is_dead.load(Ordering::Acquire)
        && victim.teleport_seq.load(Ordering::Acquire) == tp_before
        && *victim.world.read() == attacker_world
    {
        let burn_ticks = i32::from(attack.fire_aspect_level).saturating_mul(80);
        if burn_ticks > server.get_fire_ticks(victim.profile.uuid) {
            server.set_fire_ticks(victim.profile.uuid, burn_ticks);
        }
    }
}

fn rollback_player_movement(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    from: Location,
    expected_tp_seq: u64,
) {
    if player.teleport_seq.load(Ordering::Acquire) != expected_tp_seq {
        return;
    }
    let from_supported_ground = from.on_ground
        && server
            .worlds
            .get_world(world_name)
            .is_some_and(|w| is_server_supported_on_ground(&w, from, player.protocol_version));
    let (tp_guard, setback_seq) = {
        // Canonical lock order (`player.world` -> `anticheat_player_mutex` -> `player.state`):
        // re-verify the player is still in `world_name` and no newer teleport intervened, commit
        // `st.location` + `teleport_seq` under `player.state.write()`, then release `player.state`
        // BEFORE calling `anticheat.on_player_setback` to avoid AB-BA deadlock with
        // `SingleWorldBlockLookup::is_chunk_loaded`.
        let world_guard = player.world.read();
        let (guard, setback_seq) = {
            let mut st = player.state.write();
            if *world_guard != world_name
                || player.teleport_seq.load(Ordering::Acquire) != expected_tp_seq
            {
                return;
            }
            if from_supported_ground {
                player.reset_fall();
            }
            *player.last_vy.lock() = 0.0;
            let guard = crate::server::OutboundTeleportGuard::new(player);
            st.location = from;
            player.update_last_fixed_pos(from);
            let setback_seq = player
                .teleport_seq
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
            (guard, setback_seq)
        };
        if player.teleport_seq.load(Ordering::Acquire) != setback_seq {
            return;
        }
        server
            .anticheat
            .on_player_setback(player.profile.uuid, world_name, from);
        (guard, setback_seq)
    };
    if player.teleport_seq.load(Ordering::Acquire) != setback_seq {
        return;
    }
    player.send(PlayClientbound::PlayerPositionAndLook {
        x: from.x,
        y: from.y,
        z: from.z,
        yaw: from.yaw,
        pitch: from.pitch,
        flags: 0,
    });
    drop(tp_guard);
    // Coalesce observer `EntityTeleport` + `EntityHeadLook` onto the 20 Hz movement flush loop
    // instead of spraying unthrottled world broadcasts on every invalid/cancelled movement packet.
    player.mark_force_teleport_sync();
    player.movement_dirty.store(true, Ordering::Release);
    server.sync_carried_passenger(player.profile.uuid, world_name, from);
}

/// [`a05777mc_anticheat::BlockLookup`] wrapper for movement checks that treats chunks queued
/// outbound fewer than `grace_ms` milliseconds ago (`max(effective_rtt_ms + 200, 250)`) as not
/// yet guaranteed loaded on the client, preventing fast chunk streaming / fireball jumps from
/// false-flagging `Fly`.
struct ChunkGraceBlockLookup<'a> {
    inner: SingleWorldBlockLookup<'a>,
    world_name: &'a str,
    player: &'a ConnectedPlayer,
    now_ms: u64,
    grace_ms: u64,
}

impl a05777mc_anticheat::BlockLookup for ChunkGraceBlockLookup<'_> {
    #[inline]
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        self.inner.get_block(world, pos)
    }

    #[inline]
    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        if !self.inner.is_chunk_loaded(world, pos) {
            return false;
        }
        if world != self.world_name {
            return false;
        }
        let cpos = pos.chunk_pos();
        let sent_ms_opt = self.player.loaded_chunk_sent_ms.read().get(&cpos).copied();
        match sent_ms_opt {
            Some(sent_ms) => self.now_ms.saturating_sub(sent_ms) >= self.grace_ms,
            None => true,
        }
    }

    #[inline]
    fn is_chunk_server_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.inner.is_chunk_loaded(world, pos)
    }

    #[inline]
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
        self.inner
            .sample_box(world, min_x, min_y, min_z, dx, dy, dz, out);
    }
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
        if player.protocol_version >= 107
            && !non_finite_or_oob
            && (has_position || pos_changed)
            && server.has_nearby_push_entity(&world_name, player.profile.uuid, to)
        {
            server
                .anticheat
                .note_entity_push_nearby(player.profile.uuid);
        }
        let ac_now_ms = server.anticheat.elapsed_ms();
        let effective_rtt_ms = player.smoothed_ac_ping_ms.lock().unwrap_or(100).min(600);
        let chunk_grace_ms = u64::from(effective_rtt_ms).saturating_add(200).max(250);
        let base_lookup = match server.worlds.get_world(&world_name) {
            Some(world) => SingleWorldBlockLookup::from_world_for_player(
                &server.worlds,
                &world_name,
                world,
                player,
            ),
            None => SingleWorldBlockLookup::new(&server.worlds, &world_name),
        };
        let lookup = ChunkGraceBlockLookup {
            inner: base_lookup,
            world_name: &world_name,
            player,
            now_ms: ac_now_ms,
            grace_ms: chunk_grace_ms,
        };
        let res = server.anticheat.check_movement_detailed(
            player.profile.uuid,
            &world_name,
            to,
            &lookup,
            ac_now_ms,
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
                rollback_player_movement(server, player, &world_name, from, tp_seq_before);
            }
            return;
        }
    }

    if non_finite_or_oob {
        rollback_player_movement(server, player, &world_name, from, tp_seq_before);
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
        rollback_player_movement(server, player, &world_name, from, tp_seq_before);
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

    let is_sprinting = {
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
        player.update_last_fixed_pos(ev.to);
        st.sprinting
    };
    if !has_position || ev.to.on_ground {
        *player.last_vy.lock() = 0.0;
    } else {
        *player.last_vy.lock() = ev.to.y - from.y;
    }

    if has_position {
        let mut exhaustion = 0.0_f32;
        if is_sprinting {
            let h_dx = ev.to.x - from.x;
            let h_dz = ev.to.z - from.z;
            let h_dist = (h_dx * h_dx + h_dz * h_dz).sqrt();
            if h_dist > 1e-4 && h_dist < 10.0 {
                exhaustion += 0.1 * (h_dist as f32);
            }
        }
        let dy = ev.to.y - from.y;
        if from.on_ground && !ev.to.on_ground && dy > 0.15 && dy < 1.5 {
            exhaustion += if is_sprinting { 0.8 } else { 0.2 };
        }
        if exhaustion > 0.0 {
            server.add_food_exhaustion(player, exhaustion);
        }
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
    sync_chunks_around_current_state_ext(server, player, false, false);
}

pub(crate) fn sync_chunks_around_current_state_ext(
    server: &ServerInner,
    player: &Arc<ConnectedPlayer>,
    sync_center: bool,
    reset_queue: bool,
) {
    let _stream_guard = player.chunk_stream_lock.lock();
    if player.disconnect_flag.load(Ordering::Acquire) {
        return;
    }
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

    server.prune_player_chunk_stream(player, &desired_set);

    let to_unload: Vec<ChunkPos> = loaded_snapshot
        .iter()
        .filter(|c| !desired_set.contains(c))
        .copied()
        .collect();
    let to_load: Vec<ChunkPos> = desired_vec
        .into_iter()
        .filter(|c| !loaded_snapshot.contains(c))
        .collect();

    // 1. Despawn tracked entities/players inside out-of-range unloading chunks, refresh their
    //    30s idle chunk GC grace timer via `touch_chunk`, and emit `ChunkData(mask=0)` unloads
    //    BEFORE updating `SetCenterChunk` so 1.14+ clients (`ClientChunkCache.drop`) still see
    //    the unloading coordinates in range and legacy 1.8.9 clients free `chunkListing` slots
    //    before receiving new chunks.
    if !to_unload.is_empty() {
        for cpos in &to_unload {
            world.touch_chunk(*cpos);
        }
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
            {
                let mut st = player.state.write();
                for &cpos in &unloaded_ok {
                    st.loaded_chunks.remove(&cpos);
                }
            }
            player.remove_loaded_chunks_sent(&unloaded_ok);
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
        if player.disconnect_flag.load(Ordering::Acquire) {
            return;
        }
    }

    // 2. Non-blocking `max_chunks_per_tick` load: stream up to `budget` chunks that are already
    //    cached or ready from `ChunkLoadPool` immediately, and enqueue cold/remaining chunks so
    //    the Tokio worker never blocks on disk I/O or chunk generation.
    if !to_load.is_empty() {
        let budget = server.effective_max_chunks_per_tick();
        let player_ver = ProtocolVersion {
            protocol: player.protocol_version,
        };
        let mut immediate_prepared = Vec::with_capacity(to_load.len().min(budget));
        let mut deferred_to_load = Vec::new();
        for cpos in to_load {
            let ready_frames = if sync_center && cpos == center {
                server.get_or_encode_chunk_wire_frames(
                    &world,
                    cpos,
                    player_ver,
                    player.compression_threshold,
                )
            } else if immediate_prepared.len() < budget {
                server.take_ready_or_cached_chunk(
                    player,
                    &world_name,
                    &world,
                    cpos,
                    player_ver,
                    player.compression_threshold,
                )
            } else {
                None
            };
            if let Some(frames) = ready_frames {
                immediate_prepared.push((cpos, frames));
            } else {
                deferred_to_load.push(cpos);
            }
        }

        if !immediate_prepared.is_empty() {
            let sent_chunks = player.send_preframed_chunk_batch(Some(center), immediate_prepared);
            if !sent_chunks.is_empty() {
                {
                    let mut st = player.state.write();
                    for &cpos in &sent_chunks {
                        st.loaded_chunks.insert(cpos);
                    }
                }
                player.record_loaded_chunks_sent(&sent_chunks, server.anticheat.elapsed_ms());
            }
            if player.disconnect_flag.load(Ordering::Acquire) {
                return;
            }
        } else if player.protocol_version >= 477 {
            let _ = player.send_preframed_chunk_batch(Some(center), Vec::new());
            if player.disconnect_flag.load(Ordering::Acquire) {
                return;
            }
        }

        if !deferred_to_load.is_empty() {
            server.queue_player_chunk_stream(
                player,
                &world_name,
                &world,
                deferred_to_load,
                reset_queue,
            );
        } else if reset_queue {
            server.clear_player_chunk_stream(player);
        }
    } else if !to_unload.is_empty() && player.protocol_version >= 477 {
        let _ = player.send_preframed_chunk_batch(Some(center), Vec::new());
        if player.disconnect_flag.load(Ordering::Acquire) {
            return;
        }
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
            server.record_player_equipment_change(player, world_name, 0, next);
        }
        true
    } else {
        false
    }
}

/// Classifies the held item into [`a05777mc_anticheat::ItemUseKind`] for 1.8.9 `AutoBlock`
/// vs `Consumable` vs `Bow` / `Shield` distinction.
#[inline]
fn classify_item_use_kind(
    item: Option<&ItemStack>,
    using: bool,
) -> a05777mc_anticheat::ItemUseKind {
    use a05777mc_anticheat::ItemUseKind;
    if !using {
        return ItemUseKind::None;
    }
    match item.map(|s| s.item_id) {
        Some(267 | 268 | 272 | 276 | 283) => ItemUseKind::SwordBlock,
        Some(261) => ItemUseKind::Bow,
        Some(442) => ItemUseKind::Shield,
        _ => ItemUseKind::Consumable,
    }
}

fn try_start_active_item_use(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    item: Option<&ItemStack>,
    gamemode: GameMode,
) {
    let Some(stack) = item.filter(|s| !s.is_empty()) else {
        return;
    };
    let (active_slot, food, invulnerable) = {
        let st = player.state.read();
        (
            HOTBAR_START + (st.inventory.held_slot() as usize),
            st.food,
            st.abilities.invulnerable,
        )
    };
    let has_arrow = stack.item_id == 261 && player_has_arrow(player);
    let kind = if stack.item_id == 261 {
        // On 1.8.9 (`protocol < 107`), vanilla `ItemBow.onItemRightClick` requires at least 1
        // arrow in inventory even with Infinity (unless Creative).
        let can_shoot = gamemode == GameMode::Creative
            || has_arrow
            || (player.protocol_version >= 107 && combat::enchant_level(Some(stack), 51) > 0);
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
    } else if stack.item_id == 442 {
        Some(ActiveItemUseKind::Shield)
    } else {
        None
    };

    // Continuous-use items that slow the vanilla client and emit `RELEASE_USE_ITEM` (or finish
    // consumption): Bow (only when an arrow is actually present for non-Creative), Consume,
    // 1.8.9 SwordBlock (`< 107`), and 1.9+ Shield (`442`).
    let ac_continuous_use = matches!(
        kind,
        Some(ActiveItemUseKind::Consume { .. } | ActiveItemUseKind::Shield)
    ) || (matches!(kind, Some(ActiveItemUseKind::Bow)) && has_arrow)
        || (matches!(kind, Some(ActiveItemUseKind::SwordBlock))
            && player.protocol_version < 107);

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

    // Exempt Creative / Spectator / invulnerable players from arming anticheat `using_item`
    // (vanilla `EntityPlayer.canEat` returns false when `disableDamage`/`invulnerable` is set,
    // so lobby/creative right-clicks never slow the client or send `RELEASE_USE_ITEM`).
    let ac_exempt_item_use =
        matches!(gamemode, GameMode::Creative | GameMode::Spectator) || invulnerable;
    if ac_continuous_use && !ac_exempt_item_use {
        let ac_kind = classify_item_use_kind(Some(stack), true);
        let violations = server.anticheat.set_using_item_ext(
            player.profile.uuid,
            true,
            ac_kind,
            server.anticheat.elapsed_ms(),
        );
        let _ = process_violations(server, player, violations);
    }
}

fn is_survival_unbreakable_block(block_id: u16) -> bool {
    a05777mc_anticheat::blocks::block_hardness(block_id) < 0.0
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
    location: a05777mc_types::BlockPos,
    face: u8,
) {
    let world_name = player.world.read().clone();
    let Some(world) = server.worlds.get_world(&world_name) else {
        return;
    };

    // 1.9+ SwapItemWithOffhand (key F): immediately resync held hotbar slot and clear offhand slot 45
    // on >= 1.9 clients (protocol >= 107) so modern clients never display a ghost offhand item.
    if status == 6 {
        let use_vs = server.anticheat.set_using_item_ext(
            player.profile.uuid,
            false,
            a05777mc_anticheat::ItemUseKind::None,
            server.anticheat.elapsed_ms(),
        );
        let _ = server.clear_active_item_use(player);
        if process_violations(server, player, use_vs).kicked {
            return;
        }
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
        let use_vs = server
            .anticheat
            .on_release_use_item(player.profile.uuid, server.anticheat.elapsed_ms());
        let active = server.clear_active_item_use(player);
        if process_violations(server, player, use_vs).kicked {
            return;
        }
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
                        let (power_level, punch_level, flame, has_infinity) =
                            combat::bow_enchants_full(Some(&shoot_ev.bow));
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
                                flame,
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
        let use_vs = server.anticheat.set_using_item_ext(
            player.profile.uuid,
            false,
            a05777mc_anticheat::ItemUseKind::None,
            server.anticheat.elapsed_ms(),
        );
        let _ = server.clear_active_item_use(player);
        if process_violations(server, player, use_vs).kicked {
            return;
        }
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
            if !server.can_player_drop_item(player, &world_name) {
                let current_slot = player.state.read().inventory.get_slot(active_idx).clone();
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: active_idx as i16,
                    item: current_slot,
                });
                return;
            }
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
                server.record_player_equipment_change(player, &world_name, 0, remaining);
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

    // Clear digging state immediately on ABORT_DIGGING (1) and FINISH_DIGGING (2).
    if matches!(status, 1 | 2) {
        player.is_digging.store(false, Ordering::Relaxed);
    }

    if !(0..256).contains(&location.y) {
        player.is_digging.store(false, Ordering::Relaxed);
        return;
    }
    let is_dead = player.is_dead.load(Ordering::Acquire);
    let (gamemode, held_item, has_aqua_affinity, loc, sneaking) = {
        let st = player.state.read();
        (
            st.gamemode,
            st.inventory.held_item().clone(),
            combat::enchant_level(st.inventory.get_slot(5).as_ref(), 6) > 0,
            st.location,
            st.sneaking,
        )
    };
    if is_dead || gamemode == GameMode::Spectator {
        player.is_digging.store(false, Ordering::Relaxed);
        if is_dead {
            if let Some(existing) = world.get_block_if_loaded_or_empty(location) {
                player.send(PlayClientbound::BlockChange {
                    location,
                    block_state: existing,
                });
            }
        }
        return;
    }

    // As soon as START_DIGGING (status == 0) arrives for a live non-Spectator player, ALWAYS
    // mark `is_digging = true` and `last_dig_swing_ms = now_ms` BEFORE any gamemode, teleport,
    // reach, protected-region (`PlayerInteractEvent`), anticheat, or instant-break early return
    // so holding LMB on protected/Adventure/Creative/instant-break blocks never feeds exact 50ms
    // client dig animations into `AutoClicker`.
    if status == 0 {
        player.last_dig_swing_ms.store(
            server.anticheat.elapsed_ms().saturating_add(1),
            Ordering::Relaxed,
        );
        player.is_digging.store(true, Ordering::Relaxed);
    }

    if server.anticheat.has_pending_teleport(player.profile.uuid) {
        if status == 0 {
            server.anticheat.on_ignored_dig_start(
                player.profile.uuid,
                location,
                server.anticheat.elapsed_ms(),
            );
        }
        if let Some(existing) = world.get_block_if_loaded_or_empty(location) {
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: existing,
            });
        }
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
        5.5_f64
    };
    let eye = player_eye_pos(player, loc, sneaking);
    if block_center_dist_sq(eye, location) > max_reach * max_reach {
        if let Some(existing) = world.get_block_if_loaded_or_empty(location) {
            if gamemode == GameMode::Survival && !existing.is_air() {
                let lookup = SingleWorldBlockLookup::from_world(
                    &server.worlds,
                    &world_name,
                    Arc::clone(&world),
                );
                let violations = server.anticheat.check_dig_with_tool_ext(
                    player.profile.uuid,
                    &world_name,
                    location,
                    status,
                    face,
                    Some(held_item_id),
                    efficiency_level,
                    has_aqua_affinity,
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

    let Some(initial_state) = world.get_block_if_loaded_or_empty(location) else {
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
            server.anticheat.on_ignored_dig_start(
                player.profile.uuid,
                location,
                server.anticheat.elapsed_ms(),
            );
            let existing = world
                .get_block_if_loaded_or_empty(location)
                .unwrap_or(initial_state);
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: existing,
            });
            let (haste_amp, fatigue_amp) =
                player.raw_mining_effect_amplifiers(server.current_tick());
            let client_may_instant_break = gamemode == GameMode::Creative
                || (gamemode == GameMode::Survival
                    && !existing.is_air()
                    && !is_survival_unbreakable_block(existing.block_id())
                    && a05777mc_anticheat::is_vanilla_instant_break(
                        existing.block_id(),
                        held_item_id,
                        efficiency_level,
                        haste_amp,
                        fatigue_amp,
                        true,
                        false,
                    ));
            if client_may_instant_break {
                server
                    .anticheat
                    .on_cancelled_block_break(player.profile.uuid, location);
                if server.is_anticheat_enabled() {
                    player.try_send_tx_boundary(a05777mc_anticheat::TxEvent::BlockChange {
                        pos: location,
                        prev: existing,
                        next: existing,
                    });
                }
            }
            if let Some(dir) = Direction::from_u8(face) {
                let adjacent = location.offset(dir);
                if (0..256).contains(&adjacent.y) {
                    if let Some(fire_state) = world
                        .get_block_if_loaded_or_empty(adjacent)
                        .filter(|s| s.block_id() == block::FIRE)
                    {
                        player.send(PlayClientbound::BlockChange {
                            location: adjacent,
                            block_state: fire_state,
                        });
                    }
                }
            }
            return;
        }
    }

    // Ignore follow-up FINISH (status == 2) for a block just instant-broken on Survival START
    // (status == 0) so FastBreak never false-flags and BlockBreakEvent does not fire twice.
    if status == 2
        && face <= 5
        && world
            .get_block_if_loaded_or_empty(location)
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
        let violations = server.anticheat.check_dig_with_tool_ext(
            player.profile.uuid,
            &world_name,
            location,
            status,
            face,
            Some(held_item_id),
            efficiency_level,
            has_aqua_affinity,
            &lookup,
            server.anticheat.elapsed_ms(),
            server.current_tick(),
        );
        let outcome = process_violations(server, player, violations);
        if outcome.kicked {
            return;
        }
        if outcome.cancelled {
            let existing = world
                .get_block_if_loaded_or_empty(location)
                .unwrap_or(initial_state);
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: existing,
            });
            if status == 0 {
                if let Some(dir) = Direction::from_u8(face) {
                    let adjacent = location.offset(dir);
                    if (0..256).contains(&adjacent.y) {
                        if let Some(fire_state) = world
                            .get_block_if_loaded_or_empty(adjacent)
                            .filter(|s| s.block_id() == block::FIRE)
                        {
                            player.send(PlayClientbound::BlockChange {
                                location: adjacent,
                                block_state: fire_state,
                            });
                        }
                    }
                }
            }
            return;
        }
    }

    // Vanilla 1.8.9 `World.extinguishFire`: punching a support block face adjacent to
    // `block::FIRE (51)` extinguishes the fire via cancellable `BlockBreakEvent` without
    // damaging/breaking the solid support block beneath.
    if status == 0 && matches!(gamemode, GameMode::Survival | GameMode::Adventure) {
        if let Some(dir) = Direction::from_u8(face) {
            let adjacent = location.offset(dir);
            if (0..256).contains(&adjacent.y) {
                if let Some(fire_state) = world
                    .get_block_if_loaded_or_empty(adjacent)
                    .filter(|s| s.block_id() == block::FIRE)
                {
                    let mut fire_ev = BlockBreakEvent {
                        uuid: player.profile.uuid,
                        pos: adjacent,
                        previous_state: fire_state,
                        cancelled: false,
                    };
                    server.events.fire(&mut fire_ev);
                    if *player.world.read() != world_name {
                        return;
                    }
                    if fire_ev.cancelled {
                        let current_fire = world
                            .get_block_if_loaded_or_empty(adjacent)
                            .unwrap_or(fire_state);
                        player.send(PlayClientbound::BlockChange {
                            location: adjacent,
                            block_state: current_fire,
                        });
                    } else {
                        world.set_block(adjacent, BlockState::AIR);
                        server.broadcast_world(
                            &world_name,
                            PlayClientbound::BlockChange {
                                location: adjacent,
                                block_state: BlockState::AIR,
                            },
                        );
                        server.refresh_connectable_neighbors_for_modern_viewers(
                            &world_name,
                            &world,
                            &[adjacent],
                        );
                        let fizz_loc = Location::new(
                            adjacent.x as f64 + 0.5,
                            adjacent.y as f64 + 0.5,
                            adjacent.z as f64 + 0.5,
                            0.0,
                            0.0,
                            false,
                        );
                        server.play_sound_world(&world_name, "random.fizz", fizz_loc, 0.5, 2.6);
                        server.anticheat.record_recent_block_breaks_by(
                            &world_name,
                            &[(adjacent, fire_state)],
                            Some(player.profile.uuid),
                        );
                    }
                    if gamemode == GameMode::Adventure {
                        if let Some(existing) = world.get_block_if_loaded_or_empty(location) {
                            player.send(PlayClientbound::BlockChange {
                                location,
                                block_state: existing,
                            });
                        }
                    }
                    return;
                }
            }
        }
    }

    let Some(previous_state) = world.get_block_if_loaded_or_empty(location) else {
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
                        let in_water =
                            world.get_block_if_loaded_or_empty(head_pos).is_some_and(|s| {
                                matches!(s.block_id(), block::WATER | block::FLOWING_WATER)
                            });
                        let instant = a05777mc_anticheat::is_vanilla_instant_break(
                            block_id,
                            held_item_id,
                            efficiency_level,
                            haste_amp,
                            fatigue_amp,
                            ploc.on_ground,
                            in_water,
                        );
                        // If `status == 0` missed vanilla instant-break solely because server-side
                        // `on_ground` or `eye_in_water` lagged 1 tick behind the client (or due to
                        // Aqua Affinity), revert `location` immediately and grant 1-RTT Phase grace
                        // so the client never retains a permanent ghost `AIR` hole.
                        if !instant
                            && (!ploc.on_ground || in_water)
                            && a05777mc_anticheat::is_vanilla_instant_break(
                                block_id,
                                held_item_id,
                                efficiency_level,
                                haste_amp,
                                fatigue_amp,
                                true,
                                false,
                            )
                        {
                            player.send(PlayClientbound::BlockChange {
                                location,
                                block_state: previous_state,
                            });
                            server
                                .anticheat
                                .on_cancelled_block_break(player.profile.uuid, location);
                            if server.is_anticheat_enabled() {
                                player.try_send_tx_boundary(
                                    a05777mc_anticheat::TxEvent::BlockChange {
                                        pos: location,
                                        prev: previous_state,
                                        next: previous_state,
                                    },
                                );
                            }
                        }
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
            let current_state = world
                .get_block_if_loaded_or_empty(location)
                .unwrap_or(previous_state);
            player.send(PlayClientbound::BlockChange {
                location,
                block_state: current_state,
            });
            server
                .anticheat
                .on_cancelled_block_break(player.profile.uuid, location);
            if server.is_anticheat_enabled() {
                player.try_send_tx_boundary(a05777mc_anticheat::TxEvent::BlockChange {
                    pos: location,
                    prev: current_state,
                    next: current_state,
                });
            }
            if let Some(partner_pos) = double_block_partner_pos(location, previous_state) {
                if (0..256).contains(&partner_pos.y) {
                    if let Some(partner_state) = world
                        .get_block_if_loaded_or_empty(partner_pos)
                        .filter(|s| s.block_id() == previous_state.block_id())
                    {
                        player.send(PlayClientbound::BlockChange {
                            location: partner_pos,
                            block_state: partner_state,
                        });
                        server
                            .anticheat
                            .on_cancelled_block_break(player.profile.uuid, partner_pos);
                        if server.is_anticheat_enabled() {
                            player.try_send_tx_boundary(a05777mc_anticheat::TxEvent::BlockChange {
                                pos: partner_pos,
                                prev: partner_state,
                                next: partner_state,
                            });
                        }
                    }
                }
            }
        }
    } else {
        if survival_instant_break {
            *player.last_instant_break.lock() = Some((location, Instant::now()));
        }
        world.set_block(location, BlockState::AIR);
        let mut broken_for_ac = vec![(location, previous_state)];
        let mut broken_positions = vec![location];
        if matches!(
            previous_state.block_id(),
            block::CHEST | block::TRAPPED_CHEST
        ) {
            server.close_viewers_of_world_chest(&world_name, location);
            server.world_chests.remove(&(world_name.clone(), location));
        } else if previous_state.block_id() == block::ENDER_CHEST {
            server.close_viewers_of_world_chest(&world_name, location);
        } else if previous_state.block_id() == block::CRAFTING_TABLE {
            server.close_viewers_of_crafting_table(&world_name, location);
        } else if previous_state.block_id() == block::ENCHANTING_TABLE {
            server.close_viewers_of_enchanting_table(&world_name, location);
        } else if previous_state.block_id() == block::ANVIL {
            server.close_viewers_of_anvil(&world_name, location);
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
                if let Some(partner_state) =
                    world.get_block_if_loaded_or_empty(partner_pos).filter(|s| {
                    s.block_id() == previous_state.block_id()
                        && (s.metadata() & 0x08) != (previous_state.metadata() & 0x08)
                }) {
                    world.set_block(partner_pos, BlockState::AIR);
                    broken_for_ac.push((partner_pos, partner_state));
                    broken_positions.push(partner_pos);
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
        server.refresh_connectable_neighbors_for_modern_viewers(
            &world_name,
            &world,
            &broken_positions,
        );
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

/// Returns `true` for blocks that intercept vanilla right-click activation when not sneaking
/// (or empty-handed), preventing client-side item use (`onItemRightClick`) from starting.
fn is_right_click_interactable_block(block_id: u16) -> bool {
    block::is_interactable(block_id)
        || matches!(
            block_id,
            block::CAKE
                | block::FLOWER_POT
                | block::CAULDRON
                | block::DRAGON_EGG
                | block::STANDING_SIGN
                | block::WALL_SIGN
        )
}

/// Records a cancelled client-predicted block placement in anticheat and anchors a trailing
/// `TxEvent::BlockChange` boundary right after the revert `BlockChange` packet so
/// `recent_cancelled_place` clears on exact client RTT.
#[inline]
fn record_cancelled_place_with_tx(
    server: &ServerInner,
    player: &ConnectedPlayer,
    pos: BlockPos,
    reverted_state: BlockState,
    now_ms: u64,
) {
    server
        .anticheat
        .on_cancelled_block_place(player.profile.uuid, pos, now_ms);
    if server.is_anticheat_enabled() {
        player.try_send_tx_boundary(a05777mc_anticheat::TxEvent::BlockChange {
            pos,
            prev: reverted_state,
            next: reverted_state,
        });
    }
}

/// Reverts a client-predicted door, trapdoor, or fence-gate toggle (including the partner half of
/// a 2-block door) and notifies anticheat via `on_cancelled_block_toggle` + `on_cancelled_block_place`
/// so the 1-RTT local open/close toggle does not trigger `Phase` or `Fly`.
fn revert_client_toggleable_block(
    server: &ServerInner,
    player: &ConnectedPlayer,
    world: &a05777mc_world::World,
    location: BlockPos,
    clicked_state: BlockState,
    now_ms: u64,
) {
    player.send(PlayClientbound::BlockChange {
        location,
        block_state: clicked_state,
    });
    server
        .anticheat
        .on_cancelled_block_toggle(player.profile.uuid, location);
    record_cancelled_place_with_tx(server, player, location, clicked_state, now_ms);
    if let Some(partner_pos) = double_block_partner_pos(location, clicked_state) {
        if (0..256).contains(&partner_pos.y) {
            if let Some(partner_state) = world.get_block_if_loaded_or_empty(partner_pos) {
                player.send(PlayClientbound::BlockChange {
                    location: partner_pos,
                    block_state: partner_state,
                });
                server
                    .anticheat
                    .on_cancelled_block_toggle(player.profile.uuid, partner_pos);
                record_cancelled_place_with_tx(server, player, partner_pos, partner_state, now_ms);
            }
        }
    }
}

/// Returns `true` for MC 1.8.9 non-block item IDs (`>= 256`) that vanilla clients locally predict
/// as block/fluid placement on block right-click (buckets, doors, beds, cake, redstone, etc.).
fn is_client_predicted_placeable_item(item_id: i16) -> bool {
    matches!(
        item_id,
        259 // flint and steel
            | 287 // string (tripwire)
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
    item: &a05777mc_types::ItemStack,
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
    if matches!(gamemode, GameMode::Survival | GameMode::Adventure) {
        let st = player.state.read();
        let active_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: st.inventory.get_slot(active_idx).clone(),
        });
    }
}

/// Casts or reels in a player's Fishing Rod (`346`) bobber without arming `using_item`
/// (preserving 0 anticheat NoSlow false positives across `1.8.9–26.4.1+`).
fn handle_fishing_rod_use(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
) {
    let owner_uuid = player.profile.uuid;
    if server.despawn_player_fishing_bobber(owner_uuid) {
        return;
    }
    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let (_, eye_y, _) = player_eye_pos(player, loc, sneaking);
    let yaw_rad = f64::from(loc.yaw).to_radians();
    let pitch_rad = f64::from(loc.pitch).to_radians();
    let dx = -yaw_rad.sin() * pitch_rad.cos();
    let dy = -pitch_rad.sin();
    let dz = yaw_rad.cos() * pitch_rad.cos();
    let speed = 1.5_f64;

    let entity_id = server.allocate_entity_id();
    let bobber = ActiveFishingBobber {
        entity_id,
        owner_uuid,
        owner_eid: player.entity_id,
        world_name: world_name.to_string(),
        x: loc.x,
        y: eye_y - 0.10,
        z: loc.z,
        vx: dx * speed,
        vy: dy * speed,
        vz: dz * speed,
        ticks_lived: 0,
        stuck_in_ground: false,
    };
    let spawn_chunk = bobber.location().chunk_pos();
    let pkts = bobber.spawn_packets();
    server.fishing_bobber_owners.insert(entity_id, owner_uuid);
    if let Some(prev) = server.fishing_bobbers.insert(owner_uuid, bobber) {
        server.fishing_bobber_owners.remove(&prev.entity_id);
        server.broadcast_despawn_world_entities(&prev.world_name, &[prev.entity_id]);
    }
    server.broadcast_spawn_world_entity(world_name, entity_id, spawn_chunk, &pkts);
    server.play_sound_world(world_name, "random.bow", loc, 0.5, 0.5);
}

/// Throws a 1.8.9 Splash Potion (`373` with `damage & 0x4000 != 0`) without arming `using_item`,
/// consuming 1 bottle in Survival/Adventure and spawning `SPLASH_POTION (73)`.
fn handle_splash_potion_throw(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    item: &ItemStack,
    gamemode: GameMode,
) {
    if matches!(gamemode, GameMode::Survival | GameMode::Adventure) {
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
        let Some((active_idx, next_item)) = consumed else {
            resync_held_slot(player, gamemode);
            return;
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: next_item.clone(),
        });
        server.broadcast_world_except(
            world_name,
            player.profile.uuid,
            PlayClientbound::EntityEquipment {
                entity_id: player.entity_id,
                slot: 0,
                item: next_item,
            },
        );
    }

    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let (_, eye_y, _) = player_eye_pos(player, loc, sneaking);
    let yaw_rad = f64::from(loc.yaw).to_radians();
    let pitch_rad = f64::from(loc.pitch).to_radians();
    let pitch_off_rad = f64::from(loc.pitch - 20.0).to_radians();
    let dx = -yaw_rad.sin() * pitch_rad.cos();
    let dy = -pitch_off_rad.sin();
    let dz = yaw_rad.cos() * pitch_rad.cos();
    let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
    let speed = 0.5_f64;

    let entity_id = server.allocate_entity_id();
    let custom_effects = combat::custom_potion_effects_from_item(item).unwrap_or_default();
    let pot = ActiveSplashPotion {
        entity_id,
        thrower_uuid: player.profile.uuid,
        world_name: world_name.to_string(),
        potion_damage: item.damage,
        custom_effects,
        x: loc.x,
        y: eye_y - 0.1,
        z: loc.z,
        vx: (dx / len) * speed,
        vy: (dy / len) * speed,
        vz: (dz / len) * speed,
        ticks_lived: 0,
    };
    let spawn_chunk = pot.location().chunk_pos();
    let pkts = pot.spawn_packets();
    server.splash_potions.insert(entity_id, pot);
    server.broadcast_spawn_world_entity(world_name, entity_id, spawn_chunk, &pkts);
    server.play_sound_world(world_name, "random.bow", loc, 0.5, 0.5);
}

/// Throws a native Snowball (`332`, `SpawnObject kind=61`) or Egg (`344`, `SpawnObject kind=62`)
/// without arming `using_item`, consuming 1 item in Survival and leaving count intact in Creative.
fn handle_throwable_use(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    item: &ItemStack,
    kind: ThrowableKind,
    gamemode: GameMode,
) {
    if gamemode == GameMode::Survival {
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
        let Some((active_idx, next_item)) = consumed else {
            resync_held_slot(player, gamemode);
            return;
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: next_item.clone(),
        });
        server.broadcast_world_except(
            world_name,
            player.profile.uuid,
            PlayClientbound::EntityEquipment {
                entity_id: player.entity_id,
                slot: 0,
                item: next_item,
            },
        );
    }

    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let (eye_x, eye_y, eye_z) = player_eye_pos(player, loc, sneaking);
    let yaw_rad = f64::from(loc.yaw).to_radians();
    let pitch_rad = f64::from(loc.pitch).to_radians();
    let spawn_x = eye_x - yaw_rad.cos() * 0.16;
    let spawn_y = eye_y - 0.10;
    let spawn_z = eye_z - yaw_rad.sin() * 0.16;
    let dx = -yaw_rad.sin() * pitch_rad.cos();
    let dy = -pitch_rad.sin();
    let dz = yaw_rad.cos() * pitch_rad.cos();
    let speed = 1.5_f64;

    let entity_id = server.allocate_entity_id();
    let throwable = ActiveThrowable {
        entity_id,
        kind,
        shooter_uuid: player.profile.uuid,
        world_name: world_name.to_string(),
        x: spawn_x,
        y: spawn_y,
        z: spawn_z,
        vx: dx * speed,
        vy: dy * speed,
        vz: dz * speed,
        ticks_lived: 0,
    };
    let spawn_chunk = throwable.location().chunk_pos();
    let pkts = throwable.spawn_packets();
    server.throwables.insert(entity_id, throwable);
    server.broadcast_spawn_world_entity(world_name, entity_id, spawn_chunk, &pkts);
    let pitch = 0.4_f32 / (rand::thread_rng().gen_range(0.0_f32..1.0_f32) * 0.4_f32 + 0.8_f32);
    server.play_sound_world(world_name, "random.bow", loc, 0.5, pitch);
}

/// Throws a native Bottle o' Enchanting (`ITEM_EXP_BOTTLE = 384`, `SpawnObject kind=75`),
/// consuming 1 bottle in Survival and leaving count intact in Creative.
fn handle_exp_bottle_throw(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    item: &ItemStack,
    gamemode: GameMode,
) {
    if gamemode == GameMode::Survival {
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
        let Some((active_idx, next_item)) = consumed else {
            resync_held_slot(player, gamemode);
            return;
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: next_item.clone(),
        });
        server.broadcast_world_except(
            world_name,
            player.profile.uuid,
            PlayClientbound::EntityEquipment {
                entity_id: player.entity_id,
                slot: 0,
                item: next_item,
            },
        );
    }

    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let (eye_x, eye_y, eye_z) = player_eye_pos(player, loc, sneaking);
    let yaw_rad = f64::from(loc.yaw).to_radians();
    let pitch_rad = f64::from(loc.pitch).to_radians();
    let spawn_x = eye_x - yaw_rad.cos() * 0.16;
    let spawn_y = eye_y - 0.10;
    let spawn_z = eye_z - yaw_rad.sin() * 0.16;
    let dx = -yaw_rad.sin() * pitch_rad.cos();
    let dy = -pitch_rad.sin();
    let dz = yaw_rad.cos() * pitch_rad.cos();
    let speed = 0.7_f64;

    let entity_id = server.allocate_entity_id();
    let bottle = ActiveExpBottle {
        entity_id,
        owner_uuid: player.profile.uuid,
        world_name: world_name.to_string(),
        x: spawn_x,
        y: spawn_y,
        z: spawn_z,
        vx: dx * speed,
        vy: dy * speed + 0.1,
        vz: dz * speed,
        ticks_lived: 0,
    };
    let spawn_chunk = bottle.location().chunk_pos();
    let pkts = bottle.spawn_packets();
    server.exp_bottles.insert(entity_id, bottle);
    server.broadcast_spawn_world_entity(world_name, entity_id, spawn_chunk, &pkts);
    let pitch = 0.4_f32 / (rand::thread_rng().gen_range(0.0_f32..1.0_f32) * 0.4_f32 + 0.8_f32);
    server.play_sound_world(world_name, "random.bow", loc, 0.5, pitch);
}

/// Ignites `block::FIRE (51)` in the adjacent `AIR` cell when right-clicking a block face with
/// Flint and Steel (`259`), firing cancellable `BlockPlaceEvent` and applying durability +
/// Unbreaking (`34`) in Survival/Adventure.
#[allow(clippy::too_many_arguments)]
fn handle_flint_and_steel_use(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    world: &Arc<a05777mc_world::World>,
    clicked_pos: BlockPos,
    clicked_state: BlockState,
    dir: Direction,
    item: &ItemStack,
    gamemode: GameMode,
    loc: Location,
) {
    let valid_clicked_support =
        !clicked_state.is_air() && !block::is_liquid(clicked_state.block_id());
    let target_pos = clicked_pos.offset(dir);
    if !(0..256).contains(&target_pos.y) {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: BlockState::AIR,
        });
        if valid_clicked_support {
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                BlockState::AIR,
                server.anticheat.elapsed_ms(),
            );
        }
        resync_held_slot(player, gamemode);
        return;
    }

    let Some(existing_target) = world.get_block_if_loaded_or_empty(target_pos) else {
        resync_held_slot(player, gamemode);
        return;
    };

    if !valid_clicked_support || !existing_target.is_air() {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing_target,
        });
        if valid_clicked_support {
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                existing_target,
                server.anticheat.elapsed_ms(),
            );
        }
        resync_held_slot(player, gamemode);
        return;
    }

    let mut ev = BlockPlaceEvent {
        uuid: player.profile.uuid,
        pos: target_pos,
        placed_against: clicked_pos,
        new_state: BlockState::new(block::FIRE, 0),
        cancelled: false,
    };
    server.events.fire(&mut ev);

    if *player.world.read() != world_name {
        return;
    }
    if ev.cancelled {
        let existing = world
            .get_block_if_loaded_or_empty(target_pos)
            .unwrap_or(BlockState::AIR);
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing,
        });
        resync_held_slot(player, gamemode);
        record_cancelled_place_with_tx(
            server,
            player,
            target_pos,
            existing,
            server.anticheat.elapsed_ms(),
        );
        return;
    }

    let mut broke_item = false;
    if matches!(gamemode, GameMode::Survival | GameMode::Adventure) {
        let unbreaking_lvl = combat::enchant_level(Some(item), 34);
        let should_damage = if unbreaking_lvl == 0 {
            true
        } else {
            rand::thread_rng().gen_range(0..=u32::from(unbreaking_lvl)) == 0
        };
        let updated = {
            let mut st = player.state.write();
            let active_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
            if let Some(mut stack) = st.inventory.get_slot(active_idx).clone() {
                if !stack.is_empty()
                    && stack.item_id == 259
                    && stack.damage == item.damage
                    && stack.nbt_bytes == item.nbt_bytes
                {
                    let next = if should_damage {
                        stack.damage = stack.damage.saturating_add(1);
                        if stack.damage >= 64 {
                            broke_item = true;
                            None
                        } else {
                            Some(stack)
                        }
                    } else {
                        Some(stack)
                    };
                    st.inventory.set_slot(active_idx, next.clone());
                    Some((active_idx, next))
                } else {
                    None
                }
            } else {
                None
            }
        };
        let Some((active_idx, next_item)) = updated else {
            let existing = world
                .get_block_if_loaded_or_empty(target_pos)
                .unwrap_or(BlockState::AIR);
            player.send(PlayClientbound::BlockChange {
                location: target_pos,
                block_state: existing,
            });
            resync_held_slot(player, gamemode);
            return;
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: next_item.clone(),
        });
        server.broadcast_world_except(
            world_name,
            player.profile.uuid,
            PlayClientbound::EntityEquipment {
                entity_id: player.entity_id,
                slot: 0,
                item: next_item,
            },
        );
    }

    let _ = server.set_block_in(world_name, target_pos, ev.new_state);
    let fire_loc = Location::new(
        target_pos.x as f64 + 0.5,
        target_pos.y as f64 + 0.5,
        target_pos.z as f64 + 0.5,
        0.0,
        0.0,
        false,
    );
    server.play_sound_world(world_name, "fire.ignite", fire_loc, 1.0, 1.0);
    if broke_item {
        server.play_sound_world(world_name, "random.break", loc, 0.8, 1.0);
    }
}

/// Returns `Some(326)` for a water source block (`WATER (9)` or `FLOWING_WATER (8)` with `meta == 0`),
/// `Some(327)` for a lava source block (`LAVA (11)` or `FLOWING_LAVA (10)` with `meta == 0`), or `None`.
const fn liquid_source_bucket_item(state: BlockState) -> Option<i16> {
    if state.metadata() != 0 {
        return None;
    }
    match state.block_id() {
        block::WATER | block::FLOWING_WATER => Some(326),
        block::LAVA | block::FLOWING_LAVA => Some(327),
        _ => None,
    }
}

/// Returns `true` if `state` is a non-source flowing liquid cell matching `is_water`.
const fn is_matching_flowing_liquid(state: BlockState, is_water: bool) -> bool {
    if state.metadata() == 0 {
        return false;
    }
    if is_water {
        state.block_id() == block::FLOWING_WATER
    } else {
        state.block_id() == block::FLOWING_LAVA
    }
}

/// Returns `true` if `pos` has another matching liquid source adjacent to it (excluding `excluded_source`).
fn has_other_adjacent_liquid_source(
    world: &a05777mc_world::World,
    pos: BlockPos,
    excluded_source: BlockPos,
    is_water: bool,
) -> bool {
    let expected_bucket = if is_water { 326 } else { 327 };
    for dir in [
        Direction::North,
        Direction::South,
        Direction::East,
        Direction::West,
        Direction::Up,
    ] {
        let nb = pos.offset(dir);
        if nb == excluded_source || !(0..256).contains(&nb.y) {
            continue;
        }
        if world
            .get_block_if_loaded_or_empty(nb)
            .and_then(liquid_source_bucket_item)
            == Some(expected_bucket)
        {
            return true;
        }
    }
    false
}

/// Fires a cancellable `BlockPlaceEvent` for a secondary liquid/reaction cell and applies it if allowed.
/// Returns `true` if a `0.6 × 1.8` player AABB at `loc` overlaps the unit block cube at `pos`.
#[inline]
fn block_overlaps_player_aabb(pos: BlockPos, loc: Location) -> bool {
    let bx0 = pos.x as f64;
    let by0 = pos.y as f64;
    let bz0 = pos.z as f64;
    (bx0 + 1.0) > (loc.x - 0.3)
        && bx0 < (loc.x + 0.3)
        && (by0 + 1.0) > loc.y
        && by0 < (loc.y + 1.8)
        && (bz0 + 1.0) > (loc.z - 0.3)
        && bz0 < (loc.z + 0.3)
}

/// Returns `true` if any live non-spectator player in `world_name` overlaps `pos`.
fn any_live_player_overlaps_block(
    server: &Arc<ServerInner>,
    world_name: &str,
    pos: BlockPos,
) -> bool {
    server.players_in_world(world_name).into_iter().any(|p| {
        if p.is_dead.load(Ordering::Acquire) {
            return false;
        }
        let invisible = p.invisible.load(Ordering::Relaxed);
        let st = p.state.read();
        if crate::server::is_soft_spectator(st.gamemode, st.abilities, invisible) {
            return false;
        }
        block_overlaps_player_aabb(pos, st.location)
    })
}

fn fire_and_apply_liquid_place(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    pos: BlockPos,
    placed_against: BlockPos,
    new_state: BlockState,
) -> bool {
    if matches!(new_state.block_id(), block::OBSIDIAN | block::COBBLESTONE)
        && any_live_player_overlaps_block(server, world_name, pos)
    {
        return false;
    }
    let mut ev = BlockPlaceEvent {
        uuid: player.profile.uuid,
        pos,
        placed_against,
        new_state,
        cancelled: false,
    };
    server.events.fire(&mut ev);
    if ev.cancelled || *player.world.read() != world_name {
        return false;
    }
    server.set_block_in(world_name, pos, ev.new_state)
}

/// Checks all 6 neighbors around `water_pos` for lava: converts adjacent lava sources (`11` / `10:0`)
/// to `OBSIDIAN (49)` and flowing lava (`10:meta>0`) to `COBBLESTONE (4)`, firing `BlockPlaceEvent`.
fn react_water_adjacent_lava(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    world: &Arc<a05777mc_world::World>,
    water_pos: BlockPos,
) {
    for dir in [
        Direction::North,
        Direction::South,
        Direction::East,
        Direction::West,
        Direction::Up,
        Direction::Down,
    ] {
        let adj = water_pos.offset(dir);
        if !(0..256).contains(&adj.y) {
            continue;
        }
        let Some(adj_state) = world.get_block_if_loaded_or_empty(adj) else {
            continue;
        };
        let converted = if adj_state.block_id() == block::LAVA
            || (adj_state.block_id() == block::FLOWING_LAVA && adj_state.metadata() == 0)
        {
            Some(BlockState::new(block::OBSIDIAN, 0))
        } else if adj_state.block_id() == block::FLOWING_LAVA {
            Some(BlockState::new(block::COBBLESTONE, 0))
        } else {
            None
        };
        if let Some(new_state) = converted {
            if fire_and_apply_liquid_place(server, player, world_name, adj, water_pos, new_state) {
                let fizz_loc = Location::new(
                    adj.x as f64 + 0.5,
                    adj.y as f64 + 0.5,
                    adj.z as f64 + 0.5,
                    0.0,
                    0.0,
                    false,
                );
                server.play_sound_world(world_name, "random.fizz", fizz_loc, 0.5, 2.0);
            }
        }
    }
}

/// Checks neighbors of a newly placed lava source at `lava_pos` for water:
/// - Adjacent water on North/South/East/West/Up converts `lava_pos` to `OBSIDIAN (49)` and returns `true`.
/// - Adjacent water directly below (`Down`) converts the water cell below to `COBBLESTONE (4)`.
fn react_lava_adjacent_water(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    world: &Arc<a05777mc_world::World>,
    lava_pos: BlockPos,
) -> bool {
    let touches_side_or_top_water = [
        Direction::North,
        Direction::South,
        Direction::East,
        Direction::West,
        Direction::Up,
    ]
    .into_iter()
    .any(|dir| {
        let adj = lava_pos.offset(dir);
        (0..256).contains(&adj.y)
            && world.get_block_if_loaded_or_empty(adj).is_some_and(|s| {
                matches!(s.block_id(), block::WATER | block::FLOWING_WATER)
            })
    });
    if touches_side_or_top_water
        && fire_and_apply_liquid_place(
            server,
            player,
            world_name,
            lava_pos,
            lava_pos,
            BlockState::new(block::OBSIDIAN, 0),
        )
    {
        let fizz_loc = Location::new(
            lava_pos.x as f64 + 0.5,
            lava_pos.y as f64 + 0.5,
            lava_pos.z as f64 + 0.5,
            0.0,
            0.0,
            false,
        );
        server.play_sound_world(world_name, "random.fizz", fizz_loc, 0.5, 2.0);
        return true;
    }
    let below = lava_pos.offset(Direction::Down);
    if (0..256).contains(&below.y)
        && world.get_block_if_loaded_or_empty(below).is_some_and(|s| {
            matches!(s.block_id(), block::WATER | block::FLOWING_WATER)
        })
        && fire_and_apply_liquid_place(
            server,
            player,
            world_name,
            below,
            lava_pos,
            BlockState::new(block::COBBLESTONE, 0),
        )
    {
        let fizz_loc = Location::new(
            below.x as f64 + 0.5,
            below.y as f64 + 0.5,
            below.z as f64 + 0.5,
            0.0,
            0.0,
            false,
        );
        server.play_sound_world(world_name, "random.fizz", fizz_loc, 0.5, 2.0);
    }
    false
}

/// Handles Water Bucket (`326`) and Lava Bucket (`327`) placement with cancellable `BlockPlaceEvent`,
/// bounded Cobblestone/Obsidian reactions, and bounded 1-step/downward liquid flow.
#[allow(clippy::too_many_arguments)]
fn handle_filled_bucket_use(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    world: &Arc<a05777mc_world::World>,
    clicked_pos: BlockPos,
    clicked_state: BlockState,
    dir: Direction,
    item: &ItemStack,
    gamemode: GameMode,
) {
    let is_water = item.item_id == 326;
    let replacing_in_place = is_replaceable_clicked_block(clicked_state.block_id());
    let valid_clicked_support = replacing_in_place
        || (!clicked_state.is_air() && !block::is_liquid(clicked_state.block_id()));
    let target_pos = if replacing_in_place {
        clicked_pos
    } else {
        clicked_pos.offset(dir)
    };
    if !(0..256).contains(&target_pos.y) {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: BlockState::AIR,
        });
        if valid_clicked_support {
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                BlockState::AIR,
                server.anticheat.elapsed_ms(),
            );
        }
        resync_held_slot(player, gamemode);
        return;
    }

    let Some(existing_target) = world.get_block_if_loaded_or_empty(target_pos) else {
        resync_held_slot(player, gamemode);
        return;
    };

    if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing_target,
        });
        if valid_clicked_support {
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                existing_target,
                server.anticheat.elapsed_ms(),
            );
        }
        resync_held_slot(player, gamemode);
        return;
    }

    if !valid_clicked_support || !is_replaceable_target(existing_target.block_id()) {
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing_target,
        });
        if valid_clicked_support {
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                existing_target,
                server.anticheat.elapsed_ms(),
            );
        }
        resync_held_slot(player, gamemode);
        return;
    }

    let placed_state = if is_water {
        BlockState::new(block::WATER, 0)
    } else {
        BlockState::new(block::LAVA, 0)
    };
    let mut ev = BlockPlaceEvent {
        uuid: player.profile.uuid,
        pos: target_pos,
        placed_against: clicked_pos,
        new_state: placed_state,
        cancelled: false,
    };
    server.events.fire(&mut ev);
    if *player.world.read() != world_name {
        return;
    }
    if ev.cancelled {
        let existing = world
            .get_block_if_loaded_or_empty(target_pos)
            .unwrap_or(existing_target);
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing,
        });
        resync_held_slot(player, gamemode);
        record_cancelled_place_with_tx(
            server,
            player,
            target_pos,
            existing,
            server.anticheat.elapsed_ms(),
        );
        return;
    }

    if gamemode == GameMode::Survival {
        let active_idx = HOTBAR_START + (player.state.read().inventory.held_slot() as usize);
        if !server.convert_one_item_in_slot(
            player.profile.uuid,
            active_idx,
            item.item_id,
            ItemStack::new(325, 1, 0),
        ) {
            let existing = world
                .get_block_if_loaded_or_empty(target_pos)
                .unwrap_or(existing_target);
            player.send(PlayClientbound::BlockChange {
                location: target_pos,
                block_state: existing,
            });
            resync_held_slot(player, gamemode);
            return;
        }
    }

    let _ = server.set_block_in(world_name, target_pos, ev.new_state);
    let sound_loc = Location::new(
        target_pos.x as f64 + 0.5,
        target_pos.y as f64 + 0.5,
        target_pos.z as f64 + 0.5,
        0.0,
        0.0,
        false,
    );
    let sound = if is_water {
        "game.neutral.swim.splash"
    } else {
        "liquid.lavapop"
    };
    server.play_sound_world(world_name, sound, sound_loc, 1.0, 1.0);

    // Bounded Cobble/Obsidian reactions.
    let solidified = if is_water {
        react_water_adjacent_lava(server, player, world_name, world, target_pos);
        false
    } else {
        react_lava_adjacent_water(server, player, world_name, world, target_pos)
    };
    if solidified || *player.world.read() != world_name {
        return;
    }

    // Bounded liquid flow:
    // - If cell directly below (`y - 1`) is `AIR`, cascade falling liquid (`meta=8`) down up to 6 blocks.
    // - If cell directly below is solid and placing Water, spread 1 cardinal ring of `FLOWING_WATER (8, meta=1)`.
    let below_pos = target_pos.offset(Direction::Down);
    let below_state = (below_pos.y >= 0)
        .then(|| world.get_block_if_loaded_or_empty(below_pos))
        .flatten();
    if below_state.is_some_and(|s| s.is_air()) {
        let falling_state = if is_water {
            BlockState::new(block::FLOWING_WATER, 8)
        } else {
            BlockState::new(block::FLOWING_LAVA, 8)
        };
        for depth in 1..=6 {
            let p = BlockPos::new(target_pos.x, target_pos.y - depth, target_pos.z);
            if p.y < 0 {
                break;
            }
            let Some(cur) = world.get_block_if_loaded_or_empty(p) else {
                break;
            };
            if is_water {
                if cur.block_id() == block::LAVA
                    || (cur.block_id() == block::FLOWING_LAVA && cur.metadata() == 0)
                {
                    let _ = fire_and_apply_liquid_place(
                        server,
                        player,
                        world_name,
                        p,
                        BlockPos::new(p.x, p.y + 1, p.z),
                        BlockState::new(block::OBSIDIAN, 0),
                    );
                    break;
                }
                if cur.block_id() == block::FLOWING_LAVA {
                    let _ = fire_and_apply_liquid_place(
                        server,
                        player,
                        world_name,
                        p,
                        BlockPos::new(p.x, p.y + 1, p.z),
                        BlockState::new(block::COBBLESTONE, 0),
                    );
                    break;
                }
            } else if matches!(cur.block_id(), block::WATER | block::FLOWING_WATER) {
                let _ = fire_and_apply_liquid_place(
                    server,
                    player,
                    world_name,
                    p,
                    BlockPos::new(p.x, p.y + 1, p.z),
                    BlockState::new(block::COBBLESTONE, 0),
                );
                break;
            }
            if !cur.is_air() {
                break;
            }
            if !fire_and_apply_liquid_place(
                server,
                player,
                world_name,
                p,
                BlockPos::new(p.x, p.y + 1, p.z),
                falling_state,
            ) {
                break;
            }
            if is_water {
                react_water_adjacent_lava(server, player, world_name, world, p);
            }
        }
    } else if is_water && below_state.is_some_and(|s| block::is_solid(s.block_id())) {
        let spread_state = BlockState::new(block::FLOWING_WATER, 1);
        for card in [
            Direction::North,
            Direction::South,
            Direction::East,
            Direction::West,
        ] {
            let sp = target_pos.offset(card);
            let Some(cur) = world.get_block_if_loaded_or_empty(sp) else {
                continue;
            };
            if !cur.is_air() && !is_replaceable_clicked_block(cur.block_id()) {
                continue;
            }
            if fire_and_apply_liquid_place(server, player, world_name, sp, target_pos, spread_state)
            {
                react_water_adjacent_lava(server, player, world_name, world, sp);
            }
            if *player.world.read() != world_name {
                break;
            }
        }
    }
}

/// Raycasts up to `5.0` blocks along the player's look vector for a scoopable liquid source block.
fn raycast_liquid_source(
    player: &ConnectedPlayer,
    world: &a05777mc_world::World,
    loc: Location,
    is_sneaking: bool,
) -> Option<(BlockPos, BlockState, i16)> {
    let eye = player_eye_pos(player, loc, is_sneaking);
    let yaw_rad = f64::from(loc.yaw).to_radians();
    let pitch_rad = f64::from(loc.pitch).to_radians();
    let dx = -yaw_rad.sin() * pitch_rad.cos();
    let dy = -pitch_rad.sin();
    let dz = yaw_rad.cos() * pitch_rad.cos();
    let mut prev_pos: Option<BlockPos> = None;
    for step in 1..=50 {
        let dist = f64::from(step) * 0.1;
        let pos = BlockPos::new(
            (eye.0 + dx * dist).floor() as i32,
            (eye.1 + dy * dist).floor() as i32,
            (eye.2 + dz * dist).floor() as i32,
        );
        if prev_pos == Some(pos) {
            continue;
        }
        prev_pos = Some(pos);
        if !(0..256).contains(&pos.y) {
            continue;
        }
        let Some(state) = world.get_block_if_loaded_or_empty(pos) else {
            continue;
        };
        if let Some(filled_id) = liquid_source_bucket_item(state) {
            return Some((pos, state, filled_id));
        }
        if block::is_solid(state.block_id()) {
            break;
        }
    }
    None
}

/// Attempts to scoop a confirmed liquid source block at `source_pos` using an Empty Bucket (`325`),
/// firing `BlockBreakEvent`, clearing adjacent flowing child cells, and converting `325` -> `326`/`327`.
#[allow(clippy::too_many_arguments)]
fn try_scoop_liquid_source(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    world: &Arc<a05777mc_world::World>,
    source_pos: BlockPos,
    source_state: BlockState,
    filled_id: i16,
    gamemode: GameMode,
) {
    if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
        player.send(PlayClientbound::BlockChange {
            location: source_pos,
            block_state: source_state,
        });
        resync_held_slot(player, gamemode);
        return;
    }

    let mut ev = BlockBreakEvent {
        uuid: player.profile.uuid,
        pos: source_pos,
        previous_state: source_state,
        cancelled: false,
    };
    server.events.fire(&mut ev);
    if *player.world.read() != world_name {
        return;
    }
    if ev.cancelled {
        player.send(PlayClientbound::BlockChange {
            location: source_pos,
            block_state: source_state,
        });
        resync_held_slot(player, gamemode);
        return;
    }

    if gamemode == GameMode::Survival {
        let active_idx = HOTBAR_START + (player.state.read().inventory.held_slot() as usize);
        if !server.convert_one_item_in_slot(
            player.profile.uuid,
            active_idx,
            325,
            ItemStack::new(filled_id, 1, 0),
        ) {
            player.send(PlayClientbound::BlockChange {
                location: source_pos,
                block_state: source_state,
            });
            resync_held_slot(player, gamemode);
            return;
        }
    }

    let is_water = filled_id == 326;
    let _ = server.set_block_in(world_name, source_pos, BlockState::AIR);
    let sound_loc = Location::new(
        source_pos.x as f64 + 0.5,
        source_pos.y as f64 + 0.5,
        source_pos.z as f64 + 0.5,
        0.0,
        0.0,
        false,
    );
    let sound = if is_water {
        "game.neutral.swim.splash"
    } else {
        "liquid.lavapop"
    };
    server.play_sound_world(world_name, sound, sound_loc, 1.0, 1.0);

    // Clear immediately adjacent flowing child cells (cardinal ring + falling column below).
    for card in [
        Direction::North,
        Direction::South,
        Direction::East,
        Direction::West,
    ] {
        let adj = source_pos.offset(card);
        let Some(st) = world.get_block_if_loaded_or_empty(adj) else {
            continue;
        };
        if !is_matching_flowing_liquid(st, is_water)
            || has_other_adjacent_liquid_source(world, adj, source_pos, is_water)
        {
            continue;
        }
        let mut child_ev = BlockBreakEvent {
            uuid: player.profile.uuid,
            pos: adj,
            previous_state: st,
            cancelled: false,
        };
        server.events.fire(&mut child_ev);
        if *player.world.read() != world_name {
            return;
        }
        if !child_ev.cancelled {
            let _ = server.set_block_in(world_name, adj, BlockState::AIR);
        }
    }
    for depth in 1..=6 {
        let p = BlockPos::new(source_pos.x, source_pos.y - depth, source_pos.z);
        if p.y < 0 {
            break;
        }
        let Some(st) = world.get_block_if_loaded_or_empty(p) else {
            break;
        };
        if !is_matching_flowing_liquid(st, is_water) {
            break;
        }
        let mut child_ev = BlockBreakEvent {
            uuid: player.profile.uuid,
            pos: p,
            previous_state: st,
            cancelled: false,
        };
        server.events.fire(&mut child_ev);
        if *player.world.read() != world_name {
            return;
        }
        if child_ev.cancelled {
            break;
        }
        let _ = server.set_block_in(world_name, p, BlockState::AIR);
    }
}

/// Handles Empty Bucket (`325`) scooping on air right-click (`face == -1`) via 5-block liquid raycast.
fn handle_empty_bucket_air_scoop(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    gamemode: GameMode,
    loc: Location,
    is_sneaking: bool,
) {
    let Some(world) = server.worlds.get_world(world_name) else {
        return;
    };
    if let Some((pos, state, filled_id)) = raycast_liquid_source(player, &world, loc, is_sneaking) {
        try_scoop_liquid_source(
            server, player, world_name, &world, pos, state, filled_id, gamemode,
        );
    } else {
        resync_held_slot(player, gamemode);
    }
}

/// Handles Empty Bucket (`325`) scooping on block-face right-click (`face in 0..=5`):
/// checks `location.offset(dir)` first, then `location`, then falls back to 5-block liquid raycast.
#[allow(clippy::too_many_arguments)]
fn handle_empty_bucket_block_scoop(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    world: &Arc<a05777mc_world::World>,
    clicked_pos: BlockPos,
    clicked_state: BlockState,
    dir: Direction,
    gamemode: GameMode,
    loc: Location,
    is_sneaking: bool,
) {
    let adj = clicked_pos.offset(dir);
    if (0..256).contains(&adj.y) {
        if let Some(adj_state) = world.get_block_if_loaded_or_empty(adj) {
            if let Some(filled_id) = liquid_source_bucket_item(adj_state) {
                try_scoop_liquid_source(
                    server, player, world_name, world, adj, adj_state, filled_id, gamemode,
                );
                return;
            }
        }
    }
    if let Some(filled_id) = liquid_source_bucket_item(clicked_state) {
        try_scoop_liquid_source(
            server,
            player,
            world_name,
            world,
            clicked_pos,
            clicked_state,
            filled_id,
            gamemode,
        );
        return;
    }
    if let Some((pos, state, filled_id)) = raycast_liquid_source(player, world, loc, is_sneaking) {
        try_scoop_liquid_source(
            server, player, world_name, world, pos, state, filled_id, gamemode,
        );
        return;
    }
    resync_held_slot(player, gamemode);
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

#[allow(clippy::too_many_arguments)]
fn handle_block_placement(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    location: a05777mc_types::BlockPos,
    face: i8,
    held_item: a05777mc_types::Slot,
    cursor_x: u8,
    cursor_y: u8,
    cursor_z: u8,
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
        if !server.anticheat.has_pending_teleport(player.profile.uuid)
            && effective_item.as_ref().is_some_and(|i| !i.is_empty())
        {
            let mut interact_ev = PlayerInteractEvent {
                uuid: player.profile.uuid,
                item: effective_item,
                clicked_block: None,
                face: None,
                is_right_click: true,
                cancelled: false,
            };
            server.events.fire(&mut interact_ev);
        }
        return;
    }

    let clicked_block = if face >= 0 { Some(location) } else { None };
    let face_dir = u8::try_from(face).ok().and_then(Direction::from_u8);
    // Normalize `0..=16` wire cursor coordinates to `0.0..=1.0` for `check_block_place_with_cursor_no_record`:
    // - On 1.8.9–1.10.2 (`< 315`), `PlayServerbound::PlayerBlockPlacement` preserves exact `0..=16`
    //   wire bytes (any byte `> 16` triggers `BadPackets`).
    // - On 1.11+ (`>= 315`), `VersionTranslator` quantizes valid `0.0..=1.0` floats onto `0..=16`
    //   (`1.0 -> 16`) and encodes out-of-range/non-finite floats as `255`, so both `BadPackets`
    //   and `checks_world.rs` face-plane validation run on ALL protocols.
    let ac_cursor = face_dir.map(|_| {
        (
            f32::from(cursor_x) / 16.0,
            f32::from(cursor_y) / 16.0,
            f32::from(cursor_z) / 16.0,
        )
    });
    if face != -1 && face_dir.is_none() {
        let lookup = SingleWorldBlockLookup::new(&server.worlds, &world_name);
        let violations = server.anticheat.check_block_place_with_cursor_no_record(
            player.profile.uuid,
            &world_name,
            location,
            face as u8,
            false,
            None,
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
                    if let Some(existing) = w.get_block_if_loaded_or_empty(location) {
                        clicked_valid_support = is_replaceable_clicked_block(existing.block_id())
                            || (!existing.is_air() && !block::is_liquid(existing.block_id()));
                        if is_client_toggleable_interactable(existing.block_id()) {
                            revert_client_toggleable_block(
                                server, player, &w, location, existing, now_ms,
                            );
                        } else {
                            player.send(PlayClientbound::BlockChange {
                                location,
                                block_state: existing,
                            });
                            if holds_placeable && clicked_valid_support {
                                record_cancelled_place_with_tx(
                                    server, player, location, existing, now_ms,
                                );
                            }
                        }
                    }
                }
                if let Some(dir) = face_dir {
                    let adj = location.offset(dir);
                    if (0..256).contains(&adj.y) {
                        if let Some(existing) = w.get_block_if_loaded_or_empty(adj) {
                            player.send(PlayClientbound::BlockChange {
                                location: adj,
                                block_state: existing,
                            });
                            if holds_placeable && clicked_valid_support {
                                record_cancelled_place_with_tx(
                                    server, player, adj, existing, now_ms,
                                );
                            }
                        } else if holds_placeable && clicked_valid_support {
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
                    if let Some(clicked_state) = w.get_block_if_loaded_or_empty(location) {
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
                            && !clicked_state.is_air()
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
                            let violations =
                                server.anticheat.check_block_place_with_cursor_no_record(
                                    player.profile.uuid,
                                    &world_name,
                                    target_pos,
                                    face as u8,
                                    replacing,
                                    ac_cursor,
                                    &lookup,
                                    now_ms,
                                );
                            let _ = process_violations(server, player, violations);
                        }
                        if (0..256).contains(&target_pos.y) {
                            if let Some(existing) = w.get_block_if_loaded_or_empty(target_pos) {
                                player.send(PlayClientbound::BlockChange {
                                    location: target_pos,
                                    block_state: existing,
                                });
                                if holds_placeable && valid_support {
                                    record_cancelled_place_with_tx(
                                        server, player, target_pos, existing, now_ms,
                                    );
                                }
                            } else if holds_placeable && valid_support {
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
            .and_then(|w| w.get_block_if_loaded_or_empty(location))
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
        if player.is_dead.load(Ordering::Acquire) || *player.world.read() != world_name {
            return;
        }
        if let Some(dir) = face_dir {
            if let Some(w) = server.worlds.get_world(&world_name) {
                let now_ms = server.anticheat.elapsed_ms();
                let clicked_opt = w.get_block_if_loaded_or_empty(location);
                if let Some(clicked_state) = clicked_opt {
                    if is_client_toggleable_interactable(clicked_state.block_id()) {
                        revert_client_toggleable_block(
                            server,
                            player,
                            &w,
                            location,
                            clicked_state,
                            now_ms,
                        );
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
                    w.get_block_if_loaded_or_empty(target_pos)
                        .unwrap_or(BlockState::AIR)
                } else {
                    BlockState::AIR
                };
                player.send(PlayClientbound::BlockChange {
                    location: target_pos,
                    block_state: existing,
                });
                if holds_placeable && valid_support {
                    record_cancelled_place_with_tx(server, player, target_pos, existing, now_ms);
                }
            }
        }
        resync_held_slot(player, gamemode);
        if let Some(armor_idx) = effective_item
            .as_ref()
            .filter(|s| !s.is_empty())
            .and_then(|s| armor_slot_for_item(s.item_id))
        {
            let (active_idx, active_slot, armor_slot) = {
                let st = player.state.read();
                let a_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                (
                    a_idx,
                    st.inventory.get_slot(a_idx).clone(),
                    st.inventory.get_slot(armor_idx).clone(),
                )
            };
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: active_idx as i16,
                item: active_slot,
            });
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: armor_idx as i16,
                item: armor_slot,
            });
        }
        return;
    }

    // Re-read authoritative held item & gamemode after `PlayerInteractEvent` so listeners that
    // consumed/swapped the held slot or transferred the player cannot cause stale placement.
    if player.is_dead.load(Ordering::Acquire) || *player.world.read() != world_name {
        return;
    }
    let (effective_item, gamemode, abilities) = {
        let st = player.state.read();
        (st.inventory.held_item().clone(), st.gamemode, st.abilities)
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
        // Right-clicking air (face = -1): Fishing Rod, Splash Potion, Snowball/Egg, Empty Bucket
        // liquid raycast, Hotbar Armor equip/swap, or Bow / Consume / SwordBlock.
        if let Some(ref stack) = effective_item {
            if !stack.is_empty() && stack.item_id == 346 {
                handle_fishing_rod_use(server, player, &world_name);
                return;
            }
            if combat::is_splash_potion(stack) {
                handle_splash_potion_throw(server, player, &world_name, stack, gamemode);
                return;
            }
            if let Some(kind) = (!stack.is_empty())
                .then_some(stack.item_id)
                .and_then(ThrowableKind::from_item_id)
            {
                if matches!(gamemode, GameMode::Survival | GameMode::Creative) {
                    handle_throwable_use(server, player, &world_name, stack, kind, gamemode);
                } else {
                    resync_held_slot(player, gamemode);
                }
                return;
            }
            if !stack.is_empty() && stack.item_id == ITEM_EXP_BOTTLE {
                if matches!(gamemode, GameMode::Survival | GameMode::Creative)
                    && !is_non_creative_soft_spectator(
                        gamemode,
                        abilities,
                        player.invisible.load(Ordering::Relaxed),
                    )
                {
                    handle_exp_bottle_throw(server, player, &world_name, stack, gamemode);
                } else {
                    resync_held_slot(player, gamemode);
                }
                return;
            }
            if !stack.is_empty() && stack.item_id == 325 {
                handle_empty_bucket_air_scoop(
                    server,
                    player,
                    &world_name,
                    gamemode,
                    loc,
                    is_sneaking,
                );
                return;
            }
            if let Some(armor_idx) = (!stack.is_empty())
                .then_some(stack.item_id)
                .and_then(armor_slot_for_item)
            {
                handle_hotbar_armor_equip(
                    server,
                    player,
                    &world_name,
                    gamemode,
                    abilities,
                    armor_idx,
                );
                return;
            }
        }
        try_start_active_item_use(server, player, effective_item.as_ref(), gamemode);
        return;
    };

    let Some(world) = server.worlds.get_world(&world_name) else {
        return;
    };
    let Some(clicked_state) = world.get_block_if_loaded_or_empty(location) else {
        if holds_placeable {
            let adj = location.offset(dir);
            if (0..256).contains(&adj.y)
                && block_center_dist_sq(player_eye_pos(player, loc, is_sneaking), adj) <= 8.0 * 8.0
                && player.state.read().loaded_chunks.contains(&adj.chunk_pos())
            {
                let adj_state = world
                    .get_block_if_loaded_or_empty(adj)
                    .unwrap_or(BlockState::AIR);
                player.send(PlayClientbound::BlockChange {
                    location: adj,
                    block_state: adj_state,
                });
            }
        }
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
                    if let Some(existing_adj) = world.get_block_if_loaded_or_empty(adj) {
                        player.send(PlayClientbound::BlockChange {
                            location: adj,
                            block_state: existing_adj,
                        });
                        if holds_placeable {
                            record_cancelled_place_with_tx(
                                server,
                                player,
                                adj,
                                existing_adj,
                                server.anticheat.elapsed_ms(),
                            );
                        }
                    } else if holds_placeable {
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
        if block_id == block::CRAFTING_TABLE {
            if !is_sneaking
                && matches!(gamemode, GameMode::Survival | GameMode::Creative)
                && !is_non_creative_soft_spectator(
                    gamemode,
                    abilities,
                    player.invisible.load(Ordering::Relaxed),
                )
            {
                let eye = player_eye_pos(player, loc, is_sneaking);
                if block_center_dist_sq(eye, location) <= 8.0 * 8.0 {
                    let _ = server.open_crafting_table(player.profile.uuid, &world_name, location);
                }
            }
            // Also guard against 1-tick sneak-place packet skew when holding a placeable block.
            if !empty_hand {
                let adj = location.offset(dir);
                if (0..256).contains(&adj.y) {
                    if let Some(existing_adj) = world.get_block_if_loaded_or_empty(adj) {
                        player.send(PlayClientbound::BlockChange {
                            location: adj,
                            block_state: existing_adj,
                        });
                        if holds_placeable {
                            record_cancelled_place_with_tx(
                                server,
                                player,
                                adj,
                                existing_adj,
                                server.anticheat.elapsed_ms(),
                            );
                        }
                    } else if holds_placeable {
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
        if block_id == block::ENCHANTING_TABLE {
            if !is_sneaking
                && matches!(gamemode, GameMode::Survival | GameMode::Creative)
                && !is_non_creative_soft_spectator(
                    gamemode,
                    abilities,
                    player.invisible.load(Ordering::Relaxed),
                )
            {
                let eye = player_eye_pos(player, loc, is_sneaking);
                if block_center_dist_sq(eye, location) <= 8.0 * 8.0 {
                    let _ =
                        server.open_enchanting_table(player.profile.uuid, &world_name, location);
                }
            }
            // Also guard against 1-tick sneak-place packet skew when holding a placeable block.
            if !empty_hand {
                let adj = location.offset(dir);
                if (0..256).contains(&adj.y) {
                    if let Some(existing_adj) = world.get_block_if_loaded_or_empty(adj) {
                        player.send(PlayClientbound::BlockChange {
                            location: adj,
                            block_state: existing_adj,
                        });
                        if holds_placeable {
                            record_cancelled_place_with_tx(
                                server,
                                player,
                                adj,
                                existing_adj,
                                server.anticheat.elapsed_ms(),
                            );
                        }
                    } else if holds_placeable {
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
        if block_id == block::ANVIL {
            if !is_sneaking
                && matches!(gamemode, GameMode::Survival | GameMode::Creative)
                && !is_non_creative_soft_spectator(
                    gamemode,
                    abilities,
                    player.invisible.load(Ordering::Relaxed),
                )
            {
                let eye = player_eye_pos(player, loc, is_sneaking);
                if block_center_dist_sq(eye, location) <= 8.0 * 8.0 {
                    let _ = server.open_anvil(player.profile.uuid, &world_name, location);
                }
            }
            // Also guard against 1-tick sneak-place packet skew when holding a placeable block.
            if !empty_hand {
                let adj = location.offset(dir);
                if (0..256).contains(&adj.y) {
                    if let Some(existing_adj) = world.get_block_if_loaded_or_empty(adj) {
                        player.send(PlayClientbound::BlockChange {
                            location: adj,
                            block_state: existing_adj,
                        });
                        if holds_placeable {
                            record_cancelled_place_with_tx(
                                server,
                                player,
                                adj,
                                existing_adj,
                                server.anticheat.elapsed_ms(),
                            );
                        }
                    } else if holds_placeable {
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
        if is_right_click_interactable_block(block_id) {
            // Vanilla clients locally toggle wooden doors, wooden trapdoors, and fence gates on
            // right-click: revert `location` (plus door partner half) and record cancelled-place
            // grace so the 1-RTT client collision toggle never triggers Fly/NoFall/Phase desyncs!
            if is_client_toggleable_interactable(block_id) {
                revert_client_toggleable_block(
                    server,
                    player,
                    &world,
                    location,
                    clicked_state,
                    server.anticheat.elapsed_ms(),
                );
            }
            // Guard against 1-tick sneak-place packet skew (e.g. placing wool against a Bed/Workbench
            // when PlayerBlockPlacement arrives before StartSneaking).
            if !empty_hand {
                let adj = location.offset(dir);
                if (0..256).contains(&adj.y) {
                    if let Some(existing_adj) = world.get_block_if_loaded_or_empty(adj) {
                        player.send(PlayClientbound::BlockChange {
                            location: adj,
                            block_state: existing_adj,
                        });
                        if holds_placeable {
                            record_cancelled_place_with_tx(
                                server,
                                player,
                                adj,
                                existing_adj,
                                server.anticheat.elapsed_ms(),
                            );
                        }
                    } else if holds_placeable {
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

    // Handle Fishing Rod (346), Splash Potion (373 with 0x4000), Snowball (332), Egg (344),
    // and Flint and Steel (259) on non-interactable block clicks.
    if let Some(ref stack) = effective_item {
        if !stack.is_empty() && stack.item_id == 346 {
            handle_fishing_rod_use(server, player, &world_name);
            return;
        }
        if combat::is_splash_potion(stack) {
            handle_splash_potion_throw(server, player, &world_name, stack, gamemode);
            return;
        }
        if let Some(kind) = (!stack.is_empty())
            .then_some(stack.item_id)
            .and_then(ThrowableKind::from_item_id)
        {
            if matches!(gamemode, GameMode::Survival | GameMode::Creative) {
                handle_throwable_use(server, player, &world_name, stack, kind, gamemode);
            } else {
                resync_held_slot(player, gamemode);
            }
            return;
        }
        if !stack.is_empty() && stack.item_id == ITEM_EXP_BOTTLE {
            if matches!(gamemode, GameMode::Survival | GameMode::Creative)
                && !is_non_creative_soft_spectator(
                    gamemode,
                    abilities,
                    player.invisible.load(Ordering::Relaxed),
                )
            {
                handle_exp_bottle_throw(server, player, &world_name, stack, gamemode);
            } else {
                resync_held_slot(player, gamemode);
            }
            return;
        }
        if !stack.is_empty() && stack.item_id == 259 {
            handle_flint_and_steel_use(
                server,
                player,
                &world_name,
                &world,
                location,
                clicked_state,
                dir,
                stack,
                gamemode,
                loc,
            );
            return;
        }
        if !stack.is_empty() && matches!(stack.item_id, 326 | 327) {
            handle_filled_bucket_use(
                server,
                player,
                &world_name,
                &world,
                location,
                clicked_state,
                dir,
                stack,
                gamemode,
            );
            return;
        }
        if !stack.is_empty() && stack.item_id == 325 {
            handle_empty_bucket_block_scoop(
                server,
                player,
                &world_name,
                &world,
                location,
                clicked_state,
                dir,
                gamemode,
                loc,
                is_sneaking,
            );
            return;
        }
        if let Some(armor_idx) = (!stack.is_empty())
            .then_some(stack.item_id)
            .and_then(armor_slot_for_item)
        {
            handle_hotbar_armor_equip(
                server,
                player,
                &world_name,
                gamemode,
                abilities,
                armor_idx,
            );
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
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                BlockState::AIR,
                server.anticheat.elapsed_ms(),
            );
        }
        return;
    }

    let Some(existing_target) = world.get_block_if_loaded_or_empty(target_pos) else {
        let in_player_range =
            block_center_dist_sq(player_eye_pos(player, loc, is_sneaking), target_pos)
                <= 8.0 * 8.0
                || player
                    .state
                    .read()
                    .loaded_chunks
                    .contains(&target_pos.chunk_pos());
        if in_player_range {
            player.send(PlayClientbound::BlockChange {
                location: target_pos,
                block_state: BlockState::AIR,
            });
            if holds_placeable && valid_clicked_support {
                record_cancelled_place_with_tx(
                    server,
                    player,
                    target_pos,
                    BlockState::AIR,
                    server.anticheat.elapsed_ms(),
                );
            }
        }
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
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                existing_target,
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
                record_cancelled_place_with_tx(
                    server,
                    player,
                    target_pos,
                    existing_target,
                    now_ms,
                );
            }
            // Revert upper block for doors (item IDs 324, 330, 427..=431) and second block for beds (355)
            if matches!(item.item_id, 324 | 330 | 427..=431) {
                let upper = target_pos.offset(Direction::Up);
                if (0..256).contains(&upper.y) {
                    if let Some(ex_up) = world.get_block_if_loaded_or_empty(upper) {
                        player.send(PlayClientbound::BlockChange {
                            location: upper,
                            block_state: ex_up,
                        });
                        if valid_clicked_support {
                            record_cancelled_place_with_tx(server, player, upper, ex_up, now_ms);
                        }
                    } else if valid_clicked_support {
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
                    if let Some(ex_head) = world.get_block_if_loaded_or_empty(head) {
                        player.send(PlayClientbound::BlockChange {
                            location: head,
                            block_state: ex_head,
                        });
                        if valid_clicked_support {
                            record_cancelled_place_with_tx(server, player, head, ex_head, now_ms);
                        }
                    } else if valid_clicked_support {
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
        if holds_placeable && valid_clicked_support {
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                existing_target,
                server.anticheat.elapsed_ms(),
            );
        }
        resync_held_slot(player, gamemode);
        return;
    }

    if a05777mc_world::block::is_solid(item.item_id as u16) {
        let bx0 = target_pos.x as f64;
        let by0 = target_pos.y as f64;
        let bz0 = target_pos.z as f64;
        // Inner body box for self: tightened horizontally (`±0.24`, leaving `0.06` margin for
        // 1-tick stepping) and vertically (`[loc.y + 0.45, loc.y + 1.70]`) so rim-clipping
        // self-placements are cleanly rejected while jump-pillaring (`dy=0.42`) and edge-bridging
        // underneath feet continue to work seamlessly.
        let overlaps_self = (bx0 + 1.0) > (loc.x - 0.24)
            && bx0 < (loc.x + 0.24)
            && (by0 + 1.0) > (loc.y + 0.45)
            && by0 < (loc.y + 1.70)
            && (bz0 + 1.0) > (loc.z - 0.24)
            && bz0 < (loc.z + 0.24);
        // Full 0.6 x 1.8 AABB overlap check against all OTHER alive non-spectator players in the world.
        let has_hidden = !server.hidden_players.is_empty();
        let overlaps_other = !overlaps_self
            && server.players_in_world(&world_name).into_iter().any(|other| {
                if other.profile.uuid == player.profile.uuid
                    || other.is_dead.load(Ordering::Acquire)
                {
                    return false;
                }
                if has_hidden
                    && server
                        .hidden_players
                        .contains(&(player.profile.uuid, other.profile.uuid))
                {
                    return false;
                }
                let other_invisible = other.invisible.load(Ordering::Relaxed);
                let ost = other.state.read();
                if crate::server::is_soft_spectator(ost.gamemode, ost.abilities, other_invisible) {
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
            if valid_clicked_support {
                record_cancelled_place_with_tx(
                    server,
                    player,
                    target_pos,
                    existing_target,
                    server.anticheat.elapsed_ms(),
                );
            }
            resync_held_slot(player, gamemode);
            return;
        }
    }

    let lookup = SingleWorldBlockLookup::from_world(
        &server.worlds,
        &world_name,
        Arc::clone(&world),
    );
    let violations = server.anticheat.check_block_place_with_cursor_no_record(
        player.profile.uuid,
        &world_name,
        target_pos,
        face as u8,
        replacing_in_place,
        ac_cursor,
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
            .get_block_if_loaded_or_empty(target_pos)
            .unwrap_or(existing_target);
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing,
        });
        // Guard with `valid_clicked_support` so air/liquid-place hacks cannot farm ghost-block grace.
        if outcome.cancelled && valid_clicked_support {
            record_cancelled_place_with_tx(
                server,
                player,
                target_pos,
                existing,
                server.anticheat.elapsed_ms(),
            );
        }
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
            .get_block_if_loaded_or_empty(target_pos)
            .unwrap_or(existing_target);
        player.send(PlayClientbound::BlockChange {
            location: target_pos,
            block_state: existing,
        });
        resync_held_slot(player, gamemode);
        record_cancelled_place_with_tx(
            server,
            player,
            target_pos,
            existing,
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
                    .get_block_if_loaded_or_empty(target_pos)
                    .unwrap_or(existing_target);
                player.send(PlayClientbound::BlockChange {
                    location: target_pos,
                    block_state: existing,
                });
                resync_held_slot(player, gamemode);
                record_cancelled_place_with_tx(
                    server,
                    player,
                    target_pos,
                    existing,
                    server.anticheat.elapsed_ms(),
                );
                return;
            }
            consumed
        } else {
            None
        };

        server
            .anticheat
            .record_recent_block_places(&world_name, &[target_pos]);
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
        server.refresh_connectable_neighbors_for_modern_viewers(
            &world_name,
            &world,
            &[target_pos],
        );
        if let Some((active_idx, next_item)) = survival_consumed {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: active_idx as i16,
                item: next_item.clone(),
            });
            server.record_player_equipment_change(player, &world_name, 0, next_item);
        }
    }
}

fn handle_tab_complete(server: &Arc<ServerInner>, player: &Arc<ConnectedPlayer>, text: &str) {
    if let Some(auth) = server.services.get::<Arc<dyn a05777mc_plugin::AuthApi>>() {
        if auth.is_locked(player.profile.uuid) {
            player.send(PlayClientbound::TabComplete {
                matches: Vec::new(),
            });
            return;
        }
    }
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
    let (gamemode, invulnerable, flying, allow_flying, is_sneaking) = {
        let st = player.state.read();
        (
            st.gamemode,
            st.abilities.invulnerable,
            st.abilities.flying,
            st.abilities.allow_flying,
            st.sneaking,
        )
    };
    let slow_falling = player.effect_amplifier(28, current_tick).is_some();
    if server.get_vehicle(uuid).is_some()
        || !matches!(gamemode, GameMode::Survival | GameMode::Adventure)
        || invulnerable
        || flying
        || allow_flying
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
                for rel_h in a05777mc_anticheat::block_collision_heights_for_protocol(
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

/// Returns `true` for true `Spectator` or non-Creative soft spectators
/// (`Adventure + allow_flying + invisible`, or non-Creative `abilities.invulnerable`)
/// while preserving Creative builders/admins.
#[inline]
fn is_non_creative_soft_spectator(
    gamemode: GameMode,
    abilities: a05777mc_types::PlayerAbilities,
    invisible: bool,
) -> bool {
    gamemode != GameMode::Creative
        && crate::server::is_soft_spectator(gamemode, abilities, invisible)
}

/// Maps player inventory armor slot (`5..=8`) to MC 1.8.9 `EntityEquipment` slot (`4..=1`).
#[inline]
const fn armor_equipment_slot(armor_idx: usize) -> Option<i16> {
    match armor_idx {
        5 => Some(4), // Helmet
        6 => Some(3), // Chestplate
        7 => Some(2), // Leggings
        8 => Some(1), // Boots
        _ => None,
    }
}

/// Handles hotbar right-click armor equip (all versions) and occupied armor swap (`1.19.4+`,
/// protocol `>= 762`, where vanilla clients locally predict swapping occupied armor on right-click).
/// Resyncs both `active_idx` and `armor_idx` when blocked (Adventure / soft spectator) or when an
/// occupied armor slot is right-clicked on legacy `< 762` (e.g. `1.8.9`) so clients never retain
/// ghost armor.
fn handle_hotbar_armor_equip(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    world_name: &str,
    gamemode: GameMode,
    abilities: a05777mc_types::PlayerAbilities,
    armor_idx: usize,
) {
    let blocked = !matches!(gamemode, GameMode::Survival | GameMode::Creative)
        || is_non_creative_soft_spectator(
            gamemode,
            abilities,
            player.invisible.load(Ordering::Relaxed),
        );
    if blocked {
        let (active_idx, active_slot, armor_slot) = {
            let st = player.state.read();
            let a_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
            (
                a_idx,
                st.inventory.get_slot(a_idx).clone(),
                st.inventory.get_slot(armor_idx).clone(),
            )
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: active_idx as i16,
            item: active_slot,
        });
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: armor_idx as i16,
            item: armor_slot,
        });
        return;
    }

    let (active_idx, final_active, final_armor, changed) = {
        let mut st = player.state.write();
        let active_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
        let held = normalize_slot(st.inventory.get_slot(active_idx).clone());
        let cur_armor = normalize_slot(st.inventory.get_slot(armor_idx).clone());
        let still_matches = held
            .as_ref()
            .and_then(|h| armor_slot_for_item(h.item_id))
            == Some(armor_idx);
        let mut changed = false;
        if still_matches {
            if let Some(mut held_stack) = held {
                if cur_armor.is_none() {
                    let mut equipped = held_stack.clone();
                    equipped.count = 1;
                    st.inventory
                        .set_slot(armor_idx, normalize_slot(Some(equipped)));
                    held_stack.count -= 1;
                    let rem = if held_stack.count > 0 {
                        Some(held_stack)
                    } else {
                        None
                    };
                    st.inventory.set_slot(active_idx, normalize_slot(rem));
                    changed = true;
                } else if player.protocol_version >= 762 && held_stack.count <= 1 {
                    st.inventory.set_slot(armor_idx, Some(held_stack));
                    st.inventory.set_slot(active_idx, cur_armor);
                    changed = true;
                }
            }
        }
        (
            active_idx,
            st.inventory.get_slot(active_idx).clone(),
            st.inventory.get_slot(armor_idx).clone(),
            changed,
        )
    };

    player.send(PlayClientbound::SetSlot {
        window_id: 0,
        slot: active_idx as i16,
        item: final_active.clone(),
    });
    player.send(PlayClientbound::SetSlot {
        window_id: 0,
        slot: armor_idx as i16,
        item: final_armor.clone(),
    });
    if changed {
        let _ = server.clear_active_item_use(player);
        server.record_player_equipment_change(player, world_name, 0, final_active);
        if let Some(eq_slot) = armor_equipment_slot(armor_idx) {
            server.record_player_equipment_change(player, world_name, eq_slot, final_armor);
        }
    }
}

/// Recomputes player inventory 2×2 crafting output (`slot 0`) from input grid (`slots 1..=4`).
fn recompute_player_crafting_output(inv: &mut a05777mc_world::PlayerInventory) -> Slot {
    let grid: [Slot; 4] = [
        normalize_slot(inv.get_slot(1).clone()),
        normalize_slot(inv.get_slot(2).clone()),
        normalize_slot(inv.get_slot(3).clone()),
        normalize_slot(inv.get_slot(4).clone()),
    ];
    let result = crate::crafting::match_2x2(&grid);
    inv.set_slot(0, result.clone());
    result
}

/// Consumes 1 item from each non-empty slot in the player's 2×2 crafting grid (`slots 1..=4`).
fn consume_player_crafting_grid_once(inv: &mut a05777mc_world::PlayerInventory) {
    let mut grid: [Slot; 4] = [
        normalize_slot(inv.get_slot(1).clone()),
        normalize_slot(inv.get_slot(2).clone()),
        normalize_slot(inv.get_slot(3).clone()),
        normalize_slot(inv.get_slot(4).clone()),
    ];
    crate::crafting::consume_grid_once(&mut grid);
    for (idx, slot) in grid.into_iter().enumerate() {
        inv.set_slot(1 + idx, slot);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_crafting_table_click(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    expected_wid: u8,
    table_pos: BlockPos,
    table_world: &str,
    clicked_window_id: u8,
    slot: i16,
    button: i8,
    action_number: i16,
    mode: i8,
    gamemode: GameMode,
) {
    if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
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

    let Some(w) = server.worlds.get_world(table_world) else {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    };
    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let eye = player_eye_pos(player, loc, sneaking);
    let still_table = w
        .get_block_if_loaded(table_pos)
        .is_some_and(|s| s.block_id() == block::CRAFTING_TABLE);
    if !still_table
        || *player.world.read() != table_world
        || block_center_dist_sq(eye, table_pos) > 8.0 * 8.0
    {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    }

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
    const CRAFTING_WINDOW_SLOTS: usize = 46; // 0=output, 1..=9=grid, 10..=45=inv 9..=44
    let valid_slot = usize::try_from(slot)
        .ok()
        .filter(|&s| s < CRAFTING_WINDOW_SLOTS);

    let snapshot_window_46 = |grid: &[Slot; 9], inv: &a05777mc_world::PlayerInventory| -> (Slot, Vec<Slot>) {
        let output = crate::crafting::match_3x3(grid);
        let mut slots = Vec::with_capacity(CRAFTING_WINDOW_SLOTS);
        slots.push(output.clone());
        slots.extend(grid.iter().cloned());
        for inv_idx in 9..45 {
            slots.push(inv.get_slot(inv_idx).clone());
        }
        (output, slots)
    };

    let unsupported_mode = !matches!(mode, 0 | 1 | 2 | 4 | 6) || (mode == 2 && button == 40);
    if unsupported_mode {
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted: false,
            });
        }
        let (window_slots, inv_slots, cursor_now) = {
            let open_guard = player.open_container.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            let wslots = match &*open_guard {
                Some(OpenContainer::CraftingTable { grid, .. }) => {
                    Some(snapshot_window_46(grid, &st.inventory).1)
                }
                _ => None,
            };
            (wslots, st.inventory.slots().to_vec(), cursor.clone())
        };
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if let Some(cslots) = window_slots {
            player.send(PlayClientbound::WindowItems {
                window_id: expected_wid,
                slots: cslots,
            });
        }
        if mode == 2 && button == 40 {
            let _ = server.clear_active_item_use(player);
            if player.protocol_version >= 107 {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 45,
                    item: None,
                });
            }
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
            if !server.can_player_drop_item(player, &world_name) {
                accepted = false;
            } else {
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

    // Mode 4 (Q / Ctrl-Q drop from hovered slot 1..46; slot 0 virtual output cannot be raw-dropped).
    if mode == 4 && (button == 0 || button == 1) {
        let mut accepted = true;
        let mut held_changed = false;
        if let Some(slot_idx) = valid_slot.filter(|&s| s >= 1) {
            let peek = {
                let open_guard = player.open_container.lock();
                let st = player.state.read();
                let cursor_empty = player.cursor_item.lock().is_none();
                if !cursor_empty {
                    None
                } else if let Some(OpenContainer::CraftingTable {
                    window_id,
                    pos,
                    world,
                    grid,
                }) = &*open_guard
                {
                    if *window_id != expected_wid || *pos != table_pos || world != table_world {
                        None
                    } else {
                        let (ev_slot, maybe_stack) = if (1..=9).contains(&slot_idx) {
                            (slot_idx, grid[slot_idx - 1].clone())
                        } else {
                            let inv_idx = slot_idx - 1;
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
                } else {
                    None
                }
            };
            if let Some((ev_slot, orig, dropped)) = peek {
                if !server.can_player_drop_item(player, &world_name) {
                    accepted = false;
                } else {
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
                            let mut open_guard = player.open_container.lock();
                            let mut st = player.state.write();
                            let old_held = st.inventory.held_item().clone();
                            if let Some(OpenContainer::CraftingTable {
                                window_id,
                                pos,
                                world,
                                grid,
                            }) = &mut *open_guard
                            {
                                if *window_id == expected_wid
                                    && *pos == table_pos
                                    && world == table_world
                                {
                                    let current = if (1..=9).contains(&slot_idx) {
                                        grid[slot_idx - 1].clone()
                                    } else {
                                        st.inventory.get_slot(slot_idx - 1).clone()
                                    };
                                    if let Some(mut stack) = current {
                                        if stack.item_id == orig.item_id
                                            && stack.damage == orig.damage
                                        {
                                            let take = drop_ev.item.count.clamp(0, stack.count);
                                            if take > 0 {
                                                let mut d = drop_ev.item.clone();
                                                d.count = take;
                                                stack.count -= take;
                                                let rem = if stack.count > 0 {
                                                    Some(stack)
                                                } else {
                                                    None
                                                };
                                                if (1..=9).contains(&slot_idx) {
                                                    grid[slot_idx - 1] = rem;
                                                } else {
                                                    st.inventory.set_slot(slot_idx - 1, rem);
                                                    if *st.inventory.held_item() != old_held {
                                                        held_changed = true;
                                                    }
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
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted,
            });
        }
        let (output_and_window, inv_slots, cursor_now, held_update) = {
            let open_guard = player.open_container.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            let out_win = match &*open_guard {
                Some(OpenContainer::CraftingTable { grid, .. }) => {
                    Some(snapshot_window_46(grid, &st.inventory))
                }
                _ => None,
            };
            (
                out_win,
                st.inventory.slots().to_vec(),
                cursor.clone(),
                held_changed.then(|| st.inventory.held_item().clone()),
            )
        };
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if let Some((output_slot, window_slots)) = output_and_window {
            player.send(PlayClientbound::WindowItems {
                window_id: expected_wid,
                slots: window_slots,
            });
            player.send(PlayClientbound::SetSlot {
                window_id: expected_wid as i8,
                slot: 0,
                item: output_slot,
            });
        }
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        if let Some(held_item) = held_update {
            let _ = server.clear_active_item_use(player);
            server.record_player_equipment_change(player, &world_name, 0, held_item);
        }
        return;
    }

    let Some((output_slot, window_slots, inv_slots, cursor_now, held_update)) = ({
        let mut open_guard = player.open_container.lock();
        if let Some(OpenContainer::CraftingTable {
            window_id,
            pos,
            world,
            grid,
        }) = &mut *open_guard
        {
            if *window_id != expected_wid || *pos != table_pos || world != table_world {
                None
            } else {
            let grid: &mut [Slot; 9] = grid.as_mut();
            let mut st = player.state.write();
            let mut cursor = player.cursor_item.lock();
            *cursor = normalize_slot(cursor.take());
            for g in grid.iter_mut() {
                *g = normalize_slot(g.take());
            }
            let old_held = st.inventory.held_item().clone();

            if mode == 6 && button == 0 {
                // Double-click gather across 3×3 grid (1..=9) + player inventory (9..45); never output 0.
                if cursor.is_some() {
                    let mut combined: Vec<Slot> = Vec::with_capacity(9 + 36);
                    combined.extend(grid.iter().cloned().map(normalize_slot));
                    for inv_idx in 9..45 {
                        combined.push(normalize_slot(st.inventory.get_slot(inv_idx).clone()));
                    }
                    gather_double_click_into_cursor(&mut cursor, &mut combined);
                    for (idx, val) in combined.iter().take(9).enumerate() {
                        grid[idx] = normalize_slot(val.clone());
                    }
                    for (offset, val) in combined.iter().skip(9).enumerate() {
                        st.inventory.set_slot(9 + offset, normalize_slot(val.clone()));
                    }
                }
            } else if let Some(slot_idx) = valid_slot {
                if mode == 0 && (button == 0 || button == 1) {
                    if slot_idx == 0 {
                        // Output slot: take craft result onto cursor (never place items into output).
                        if let Some(output) = crate::crafting::match_3x3(grid) {
                            let took = match &mut *cursor {
                                None => {
                                    *cursor = Some(output);
                                    true
                                }
                                Some(cur)
                                    if cur.can_stack_with(&output)
                                        && i16::from(cur.count) + i16::from(output.count)
                                            <= i16::from(cur.max_stack_size()) =>
                                {
                                    cur.count += output.count;
                                    true
                                }
                                _ => false,
                            };
                            if took {
                                crate::crafting::consume_grid_once(grid);
                            }
                        }
                    } else {
                        let mut target_slot = normalize_slot(if (1..=9).contains(&slot_idx) {
                            grid[slot_idx - 1].clone()
                        } else {
                            st.inventory.get_slot(slot_idx - 1).clone()
                        });
                        if button == 0 {
                            match (&mut target_slot, &mut *cursor) {
                                (Some(dst), Some(src))
                                    if dst.can_stack_with(src)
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
                                    if dst.can_stack_with(src)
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
                        target_slot = normalize_slot(target_slot);
                        *cursor = normalize_slot(cursor.take());
                        if (1..=9).contains(&slot_idx) {
                            grid[slot_idx - 1] = target_slot;
                        } else {
                            st.inventory.set_slot(slot_idx - 1, target_slot);
                        }
                    }
                } else if mode == 1 {
                    if slot_idx == 0 {
                        // Shift-click output: craft maximum full batches that fit in inventory (9..45).
                        for _ in 0..64 {
                            let Some(output) = crate::crafting::match_3x3(grid) else {
                                break;
                            };
                            if st.inventory.give_item_all_or_nothing_slots(output).is_none() {
                                break;
                            }
                            crate::crafting::consume_grid_once(grid);
                        }
                    } else if (1..=9).contains(&slot_idx) {
                        // Shift-click out of 3×3 grid into main inventory (9..36) then hotbar (36..45).
                        if let Some(item) = normalize_slot(grid[slot_idx - 1].take()) {
                            let order: Vec<usize> =
                                (9..HOTBAR_START).chain(HOTBAR_START..45).collect();
                            let mut inv_slice: Vec<Slot> = order
                                .iter()
                                .map(|&i| normalize_slot(st.inventory.get_slot(i).clone()))
                                .collect();
                            let rem = deposit_into_container_slots(&mut inv_slice, item);
                            for (offset, inv_idx) in order.iter().enumerate() {
                                st.inventory
                                    .set_slot(*inv_idx, normalize_slot(inv_slice[offset].clone()));
                            }
                            if let Err(leftover) = rem {
                                grid[slot_idx - 1] = normalize_slot(Some(leftover));
                            }
                        }
                    } else {
                        // Shift-click from player inventory (10..=45) into 3×3 grid (1..=9).
                        let inv_idx = slot_idx - 1;
                        if let Some(item) = normalize_slot(st.inventory.get_slot(inv_idx).clone()) {
                            st.inventory.set_slot(inv_idx, None);
                            if let Err(leftover) = deposit_into_container_slots(grid, item) {
                                st.inventory
                                    .set_slot(inv_idx, normalize_slot(Some(leftover)));
                            }
                        }
                    }
                } else if mode == 2 && (0..=8).contains(&button) && cursor.is_none() {
                    let hotbar_idx = HOTBAR_START + button as usize;
                    if slot_idx == 0 {
                        // Output slot: only craft into an empty hotbar slot (never place into output).
                        if normalize_slot(st.inventory.get_slot(hotbar_idx).clone()).is_none() {
                            if let Some(output) = crate::crafting::match_3x3(grid) {
                                st.inventory.set_slot(hotbar_idx, Some(output));
                                crate::crafting::consume_grid_once(grid);
                            }
                        }
                    } else if (1..=9).contains(&slot_idx) {
                        let hb_item = normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                        let grid_item = normalize_slot(grid[slot_idx - 1].take());
                        grid[slot_idx - 1] = hb_item;
                        st.inventory.set_slot(hotbar_idx, grid_item);
                    } else {
                        let inv_idx = slot_idx - 1;
                        if inv_idx != hotbar_idx {
                            let hb_item = normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                            let inv_item = normalize_slot(st.inventory.get_slot(inv_idx).clone());
                            st.inventory.set_slot(inv_idx, hb_item);
                            st.inventory.set_slot(hotbar_idx, inv_item);
                        }
                    }
                }
            }

            let (output_slot, window_slots) = snapshot_window_46(grid, &st.inventory);
            let new_held = st.inventory.held_item().clone();
            let held_update = (new_held != old_held).then_some(new_held);
            Some((
                output_slot,
                window_slots,
                st.inventory.slots().to_vec(),
                cursor.clone(),
                held_update,
            ))
            }
        } else {
            None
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
        window_id: 0,
        slots: inv_slots,
    });
    player.send(PlayClientbound::WindowItems {
        window_id: expected_wid,
        slots: window_slots,
    });
    player.send(PlayClientbound::SetSlot {
        window_id: expected_wid as i8,
        slot: 0,
        item: output_slot,
    });
    player.send(PlayClientbound::SetSlot {
        window_id: -1,
        slot: -1,
        item: cursor_now,
    });
    if let Some(held_item) = held_update {
        let _ = server.clear_active_item_use(player);
        server.record_player_equipment_change(player, &world_name, 0, held_item);
    }
}

#[inline]
fn is_lapis_item(item: &ItemStack) -> bool {
    !item.is_empty()
        && item.item_id == crate::enchanting::ITEM_LAPIS_ID
        && item.damage == crate::enchanting::ITEM_LAPIS_DAMAGE
}

#[allow(clippy::too_many_arguments)]
fn handle_enchanting_table_click(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    expected_wid: u8,
    table_pos: BlockPos,
    table_world: &str,
    clicked_window_id: u8,
    slot: i16,
    button: i8,
    action_number: i16,
    mode: i8,
    gamemode: GameMode,
) {
    if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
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

    let Some(w) = server.worlds.get_world(table_world) else {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    };
    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let eye = player_eye_pos(player, loc, sneaking);
    let still_table = w
        .get_block_if_loaded(table_pos)
        .is_some_and(|s| s.block_id() == block::ENCHANTING_TABLE);
    if !still_table
        || *player.world.read() != table_world
        || block_center_dist_sq(eye, table_pos) > 8.0 * 8.0
    {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    }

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
    const ENCHANT_WINDOW_SLOTS: usize = 38; // 0=item, 1=lapis, 2..=37=inv 9..=44
    let valid_slot = usize::try_from(slot)
        .ok()
        .filter(|&s| s < ENCHANT_WINDOW_SLOTS);

    let snapshot_window_38 =
        |item: &Slot, lapis: &Slot, inv: &a05777mc_world::PlayerInventory| -> Vec<Slot> {
            let mut slots = Vec::with_capacity(ENCHANT_WINDOW_SLOTS);
            slots.push(item.clone());
            slots.push(lapis.clone());
            for inv_idx in 9..45 {
                slots.push(inv.get_slot(inv_idx).clone());
            }
            slots
        };

    let unsupported_mode = !matches!(mode, 0 | 1 | 2 | 4 | 6) || (mode == 2 && button == 40);
    if unsupported_mode {
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted: false,
            });
        }
        let (window_and_offers, inv_slots, cursor_now) = {
            let open_guard = player.open_container.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            let w_info = match &*open_guard {
                Some(OpenContainer::EnchantingTable {
                    item,
                    lapis,
                    offers,
                    ..
                }) => Some((snapshot_window_38(item, lapis, &st.inventory), offers.clone())),
                _ => None,
            };
            (w_info, st.inventory.slots().to_vec(), cursor.clone())
        };
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if let Some((cslots, offers)) = window_and_offers {
            player.send(PlayClientbound::WindowItems {
                window_id: expected_wid,
                slots: cslots,
            });
            let xp_seed = player.xp_seed.load(Ordering::Relaxed);
            send_enchanting_window_properties(player, expected_wid, xp_seed, &offers);
        }
        if mode == 2 && button == 40 {
            let _ = server.clear_active_item_use(player);
            if player.protocol_version >= 107 {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 45,
                    item: None,
                });
            }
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
            if !server.can_player_drop_item(player, &world_name) {
                accepted = false;
            } else {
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

    // Mode 4 (Q / Ctrl-Q drop from hovered slot 0..38).
    if mode == 4 && (button == 0 || button == 1) {
        let mut accepted = true;
        let mut held_changed = false;
        let mut item_slot_changed = false;
        if let Some(slot_idx) = valid_slot {
            let peek = {
                let open_guard = player.open_container.lock();
                let st = player.state.read();
                let cursor_empty = player.cursor_item.lock().is_none();
                if !cursor_empty {
                    None
                } else if let Some(OpenContainer::EnchantingTable {
                    window_id,
                    pos,
                    world,
                    item,
                    lapis,
                    ..
                }) = &*open_guard
                {
                    if *window_id != expected_wid || *pos != table_pos || world != table_world {
                        None
                    } else {
                        let (ev_slot, maybe_stack) = match slot_idx {
                            0 => (0, item.clone()),
                            1 => (1, lapis.clone()),
                            _ => {
                                let inv_idx = slot_idx + 7;
                                (inv_idx, st.inventory.get_slot(inv_idx).clone())
                            }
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
                } else {
                    None
                }
            };
            if let Some((ev_slot, orig, dropped)) = peek {
                if !server.can_player_drop_item(player, &world_name) {
                    accepted = false;
                } else {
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
                        let shelves = crate::enchanting::count_bookshelves(&w, table_pos);
                        let xp_seed = player.xp_seed.load(Ordering::Relaxed);
                        let actual_drop = {
                            let mut open_guard = player.open_container.lock();
                            let mut st = player.state.write();
                            let old_held = st.inventory.held_item().clone();
                            if let Some(OpenContainer::EnchantingTable {
                                window_id,
                                pos,
                                world,
                                item,
                                lapis,
                                offers,
                            }) = &mut *open_guard
                            {
                                if *window_id == expected_wid
                                    && *pos == table_pos
                                    && world == table_world
                                {
                                    let current = match slot_idx {
                                        0 => item.clone(),
                                        1 => lapis.clone(),
                                        _ => st.inventory.get_slot(slot_idx + 7).clone(),
                                    };
                                    if let Some(mut stack) = current {
                                        if stack.item_id == orig.item_id
                                            && stack.damage == orig.damage
                                        {
                                            let take = drop_ev.item.count.clamp(0, stack.count);
                                            if take > 0 {
                                                let mut d = drop_ev.item.clone();
                                                d.count = take;
                                                stack.count -= take;
                                                let rem = if stack.count > 0 {
                                                    Some(stack)
                                                } else {
                                                    None
                                                };
                                                match slot_idx {
                                                    0 => {
                                                        *item = rem;
                                                        *offers =
                                                            crate::enchanting::compute_offers(
                                                                item, shelves, xp_seed,
                                                            );
                                                        item_slot_changed = true;
                                                    }
                                                    1 => {
                                                        *lapis = rem;
                                                    }
                                                    _ => {
                                                        st.inventory.set_slot(slot_idx + 7, rem);
                                                        if *st.inventory.held_item() != old_held {
                                                            held_changed = true;
                                                        }
                                                    }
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
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted,
            });
        }
        let (window_and_offers, inv_slots, cursor_now, held_update) = {
            let open_guard = player.open_container.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            let w_info = match &*open_guard {
                Some(OpenContainer::EnchantingTable {
                    item,
                    lapis,
                    offers,
                    ..
                }) => Some((snapshot_window_38(item, lapis, &st.inventory), offers.clone())),
                _ => None,
            };
            (
                w_info,
                st.inventory.slots().to_vec(),
                cursor.clone(),
                held_changed.then(|| st.inventory.held_item().clone()),
            )
        };
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if let Some((window_slots, offers)) = window_and_offers {
            player.send(PlayClientbound::WindowItems {
                window_id: expected_wid,
                slots: window_slots,
            });
            if item_slot_changed {
                let xp_seed = player.xp_seed.load(Ordering::Relaxed);
                send_enchanting_window_properties(player, expected_wid, xp_seed, &offers);
            }
        }
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        if let Some(held_item) = held_update {
            let _ = server.clear_active_item_use(player);
            server.record_player_equipment_change(player, &world_name, 0, held_item);
        }
        return;
    }

    let shelves = crate::enchanting::count_bookshelves(&w, table_pos);
    let xp_seed = player.xp_seed.load(Ordering::Relaxed);

    struct EnchantClickResult {
        accepted: bool,
        offers_updated: bool,
        offers: [Option<crate::enchanting::EnchantOffer>; 3],
        window_slots: Vec<Slot>,
        inv_slots: Vec<Slot>,
        cursor_now: Slot,
        held_update: Option<Slot>,
    }

    let Some(res) = ({
        let mut open_guard = player.open_container.lock();
        if let Some(OpenContainer::EnchantingTable {
            window_id,
            pos,
            world,
            item,
            lapis,
            offers,
        }) = &mut *open_guard
        {
            if *window_id != expected_wid || *pos != table_pos || world != table_world {
                None
            } else {
                let mut st = player.state.write();
                let mut cursor = player.cursor_item.lock();
                *cursor = normalize_slot(cursor.take());
                *item = normalize_slot(item.take());
                *lapis = normalize_slot(lapis.take());
                let old_held = st.inventory.held_item().clone();
                let item_before = item.clone();
                let mut accepted = true;

                if mode == 6 && button == 0 {
                    // Double-click gather into cursor across slot 0, slot 1, and player inventory.
                    // Respects slot 1 Lapis-only restriction and never increases slot 0/1 counts.
                    if valid_slot == Some(1) && !cursor.as_ref().is_some_and(is_lapis_item) {
                        accepted = false;
                    } else if cursor.is_some() {
                        let mut combined: Vec<Slot> = Vec::with_capacity(ENCHANT_WINDOW_SLOTS);
                        combined.push(item.clone());
                        combined.push(lapis.clone());
                        for inv_idx in 9..45 {
                            combined.push(normalize_slot(st.inventory.get_slot(inv_idx).clone()));
                        }
                        gather_double_click_into_cursor(&mut cursor, &mut combined);
                        *item = normalize_slot(combined[0].clone());
                        *lapis = normalize_slot(combined[1].clone());
                        for (offset, val) in combined.iter().skip(2).enumerate() {
                            st.inventory
                                .set_slot(9 + offset, normalize_slot(val.clone()));
                        }
                    }
                } else if let Some(slot_idx) = valid_slot {
                    if mode == 0 && (button == 0 || button == 1) {
                        match slot_idx {
                            0 => {
                                // Slot 0 (Enchantable item): strict max stack size 1.
                                match (item.take(), cursor.take()) {
                                    (None, None) => {}
                                    (Some(dst), None) => {
                                        *cursor = Some(dst);
                                    }
                                    (None, Some(mut src)) => {
                                        let mut one = src.clone();
                                        one.count = 1;
                                        *item = normalize_slot(Some(one));
                                        src.count -= 1;
                                        *cursor = if src.count > 0 {
                                            normalize_slot(Some(src))
                                        } else {
                                            None
                                        };
                                    }
                                    (Some(dst), Some(src)) => {
                                        if src.count == 1 {
                                            *item = Some(src);
                                            *cursor = Some(dst);
                                        } else {
                                            *item = Some(dst);
                                            *cursor = Some(src);
                                            accepted = false;
                                        }
                                    }
                                }
                            }
                            1 => {
                                // Slot 1 (Lapis Lazuli): ONLY accepts item_id == 351 && damage == 4.
                                if button == 0 {
                                    match (lapis.take(), cursor.take()) {
                                        (None, None) => {}
                                        (Some(dst), None) => {
                                            *cursor = Some(dst);
                                        }
                                        (existing, Some(src)) if !is_lapis_item(&src) => {
                                            *lapis = existing;
                                            *cursor = Some(src);
                                            accepted = false;
                                        }
                                        (None, Some(src)) => {
                                            *lapis = Some(src);
                                        }
                                        (Some(mut dst), Some(mut src)) => {
                                            if dst.can_stack_with(&src)
                                                && dst.count < dst.max_stack_size()
                                            {
                                                let add = src
                                                    .count
                                                    .min(dst.max_stack_size() - dst.count);
                                                dst.count += add;
                                                src.count -= add;
                                                *lapis = Some(dst);
                                                *cursor = if src.count > 0 {
                                                    Some(src)
                                                } else {
                                                    None
                                                };
                                            } else {
                                                *lapis = Some(src);
                                                *cursor = Some(dst);
                                            }
                                        }
                                    }
                                } else {
                                    match (lapis.take(), cursor.take()) {
                                        (None, None) => {}
                                        (Some(mut dst), None) => {
                                            let take = (dst.count / 2) + (dst.count % 2);
                                            let mut picked = dst.clone();
                                            picked.count = take;
                                            *cursor = normalize_slot(Some(picked));
                                            dst.count -= take;
                                            *lapis = if dst.count > 0 {
                                                normalize_slot(Some(dst))
                                            } else {
                                                None
                                            };
                                        }
                                        (existing, Some(src)) if !is_lapis_item(&src) => {
                                            *lapis = existing;
                                            *cursor = Some(src);
                                            accepted = false;
                                        }
                                        (None, Some(mut src)) => {
                                            let mut one = src.clone();
                                            one.count = 1;
                                            *lapis = normalize_slot(Some(one));
                                            src.count -= 1;
                                            *cursor = if src.count > 0 {
                                                normalize_slot(Some(src))
                                            } else {
                                                None
                                            };
                                        }
                                        (Some(mut dst), Some(mut src)) => {
                                            if dst.can_stack_with(&src)
                                                && dst.count < dst.max_stack_size()
                                            {
                                                dst.count += 1;
                                                src.count -= 1;
                                            }
                                            *lapis = normalize_slot(Some(dst));
                                            *cursor = if src.count > 0 {
                                                normalize_slot(Some(src))
                                            } else {
                                                None
                                            };
                                        }
                                    }
                                }
                            }
                            _ => {
                                // Player inventory slots 2..=37 -> inv 9..=44.
                                let inv_idx = slot_idx + 7;
                                let mut target_slot =
                                    normalize_slot(st.inventory.get_slot(inv_idx).clone());
                                if button == 0 {
                                    match (&mut target_slot, &mut *cursor) {
                                        (Some(dst), Some(src))
                                            if dst.can_stack_with(src)
                                                && dst.count < dst.max_stack_size() =>
                                        {
                                            let add =
                                                src.count.min(dst.max_stack_size() - dst.count);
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
                                            if dst.can_stack_with(src)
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
                                target_slot = normalize_slot(target_slot);
                                *cursor = normalize_slot(cursor.take());
                                st.inventory.set_slot(inv_idx, target_slot);
                            }
                        }
                    } else if mode == 1 {
                        match slot_idx {
                            0 => {
                                // Shift-click slot 0 item back into player inventory (9..45).
                                if let Some(moving) = normalize_slot(item.take()) {
                                    let order: Vec<usize> =
                                        (9..HOTBAR_START).chain(HOTBAR_START..45).collect();
                                    let mut inv_slice: Vec<Slot> = order
                                        .iter()
                                        .map(|&i| normalize_slot(st.inventory.get_slot(i).clone()))
                                        .collect();
                                    let rem = deposit_into_container_slots(&mut inv_slice, moving);
                                    for (offset, inv_idx) in order.iter().enumerate() {
                                        st.inventory.set_slot(
                                            *inv_idx,
                                            normalize_slot(inv_slice[offset].clone()),
                                        );
                                    }
                                    if let Err(leftover) = rem {
                                        *item = normalize_slot(Some(leftover));
                                    }
                                }
                            }
                            1 => {
                                // Shift-click slot 1 lapis back into player inventory (9..45).
                                if let Some(moving) = normalize_slot(lapis.take()) {
                                    let order: Vec<usize> =
                                        (9..HOTBAR_START).chain(HOTBAR_START..45).collect();
                                    let mut inv_slice: Vec<Slot> = order
                                        .iter()
                                        .map(|&i| normalize_slot(st.inventory.get_slot(i).clone()))
                                        .collect();
                                    let rem = deposit_into_container_slots(&mut inv_slice, moving);
                                    for (offset, inv_idx) in order.iter().enumerate() {
                                        st.inventory.set_slot(
                                            *inv_idx,
                                            normalize_slot(inv_slice[offset].clone()),
                                        );
                                    }
                                    if let Err(leftover) = rem {
                                        *lapis = normalize_slot(Some(leftover));
                                    }
                                }
                            }
                            _ => {
                                // Shift-click from player inventory 2..=37:
                                // - Lapis Lazuli -> slot 1
                                // - Enchantable item -> slot 0 (max 1) if empty
                                let inv_idx = slot_idx + 7;
                                if let Some(mut moving) =
                                    normalize_slot(st.inventory.get_slot(inv_idx).clone())
                                {
                                    if is_lapis_item(&moving) {
                                        let mut lapis_slice = [lapis.take()];
                                        let rem =
                                            deposit_into_container_slots(&mut lapis_slice, moving);
                                        *lapis = normalize_slot(lapis_slice[0].take());
                                        match rem {
                                            Ok(()) => st.inventory.set_slot(inv_idx, None),
                                            Err(leftover) => st.inventory.set_slot(
                                                inv_idx,
                                                normalize_slot(Some(leftover)),
                                            ),
                                        }
                                    } else if item.is_none() {
                                        let mut single = moving.clone();
                                        single.count = 1;
                                        if crate::enchanting::is_enchantable(&Some(single.clone()))
                                        {
                                            *item = Some(single);
                                            moving.count -= 1;
                                            let rem = if moving.count > 0 {
                                                normalize_slot(Some(moving))
                                            } else {
                                                None
                                            };
                                            st.inventory.set_slot(inv_idx, rem);
                                        }
                                    }
                                }
                            }
                        }
                    } else if mode == 2 && (0..=8).contains(&button) && cursor.is_none() {
                        let hotbar_idx = HOTBAR_START + button as usize;
                        match slot_idx {
                            0 => {
                                let hb_item =
                                    normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                                if hb_item.as_ref().is_none_or(|h| h.count == 1) {
                                    let prev_item = normalize_slot(item.take());
                                    *item = hb_item;
                                    st.inventory.set_slot(hotbar_idx, prev_item);
                                } else {
                                    accepted = false;
                                }
                            }
                            1 => {
                                let hb_item =
                                    normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                                if hb_item.as_ref().is_none_or(is_lapis_item) {
                                    let prev_lapis = normalize_slot(lapis.take());
                                    *lapis = hb_item;
                                    st.inventory.set_slot(hotbar_idx, prev_lapis);
                                } else {
                                    accepted = false;
                                }
                            }
                            _ => {
                                let inv_idx = slot_idx + 7;
                                if inv_idx != hotbar_idx {
                                    let hb_item =
                                        normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                                    let inv_item =
                                        normalize_slot(st.inventory.get_slot(inv_idx).clone());
                                    st.inventory.set_slot(inv_idx, hb_item);
                                    st.inventory.set_slot(hotbar_idx, inv_item);
                                }
                            }
                        }
                    }
                }

                *item = normalize_slot(item.take());
                *lapis = normalize_slot(lapis.take());
                *cursor = normalize_slot(cursor.take());

                let new_offers = crate::enchanting::compute_offers(item, shelves, xp_seed);
                let offers_updated = *item != item_before || new_offers != *offers;
                *offers = new_offers;

                let window_slots = snapshot_window_38(item, lapis, &st.inventory);
                let new_held = st.inventory.held_item().clone();
                let held_update = (new_held != old_held).then_some(new_held);
                Some(EnchantClickResult {
                    accepted,
                    offers_updated,
                    offers: offers.clone(),
                    window_slots,
                    inv_slots: st.inventory.slots().to_vec(),
                    cursor_now: cursor.clone(),
                    held_update,
                })
            }
        } else {
            None
        }
    }) else {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    };

    if player.protocol_version < 755 {
        player.send(PlayClientbound::ConfirmTransaction {
            window_id: expected_wid as i8,
            action_number,
            accepted: res.accepted,
        });
    }
    player.send(PlayClientbound::WindowItems {
        window_id: 0,
        slots: res.inv_slots,
    });
    player.send(PlayClientbound::WindowItems {
        window_id: expected_wid,
        slots: res.window_slots,
    });
    if res.offers_updated {
        send_enchanting_window_properties(player, expected_wid, xp_seed, &res.offers);
    }
    player.send(PlayClientbound::SetSlot {
        window_id: -1,
        slot: -1,
        item: res.cursor_now,
    });
    if let Some(held_item) = res.held_update {
        let _ = server.clear_active_item_use(player);
        server.record_player_equipment_change(player, &world_name, 0, held_item);
    }
}

/// Processes `PlayServerbound::EnchantItem { window_id, enchantment }` for an open
/// `OpenContainer::EnchantingTable` (`WINDOW_ID_ENCHANTING_TABLE = 53`).
fn handle_enchant_item(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    window_id: u8,
    enchantment: i8,
) {
    if window_id != WINDOW_ID_ENCHANTING_TABLE || !(0..=2).contains(&enchantment) {
        return;
    }
    let button = enchantment as usize;

    let (loc, sneaking, gamemode, abilities) = {
        let st = player.state.read();
        (st.location, st.sneaking, st.gamemode, st.abilities)
    };
    if player.is_dead.load(Ordering::Acquire)
        || !matches!(gamemode, GameMode::Survival | GameMode::Creative)
        || is_non_creative_soft_spectator(
            gamemode,
            abilities,
            player.invisible.load(Ordering::Relaxed),
        )
    {
        if player.open_window_id.load(Ordering::Acquire) == WINDOW_ID_ENCHANTING_TABLE {
            server.close_window(player.profile.uuid, WINDOW_ID_ENCHANTING_TABLE);
        }
        return;
    }

    let table_info = {
        let open = player.open_container.lock();
        match &*open {
            Some(OpenContainer::EnchantingTable {
                window_id: wid,
                pos,
                world,
                ..
            }) if *wid == WINDOW_ID_ENCHANTING_TABLE => Some((*pos, world.clone())),
            _ => None,
        }
    };
    let Some((table_pos, table_world)) = table_info else {
        return;
    };

    let eye = player_eye_pos(player, loc, sneaking);
    let still_valid = *player.world.read() == table_world
        && server
            .worlds
            .get_world(&table_world)
            .and_then(|w| w.get_block_if_loaded(table_pos))
            .is_some_and(|s| s.block_id() == block::ENCHANTING_TABLE)
        && block_center_dist_sq(eye, table_pos) <= 8.0 * 8.0;
    if !still_valid {
        server.close_window(player.profile.uuid, WINDOW_ID_ENCHANTING_TABLE);
        return;
    }

    let lapis_cost = (button as i8) + 1;
    let level_cost = (button as i32) + 1;

    let applied = {
        let mut open = player.open_container.lock();
        let st = player.state.read();
        let cur_gm = st.gamemode;
        let cur_xp_level = st.xp_level;
        drop(st);

        if !matches!(cur_gm, GameMode::Survival | GameMode::Creative) {
            None
        } else if let Some(OpenContainer::EnchantingTable {
            window_id: wid,
            pos,
            world,
            item,
            lapis,
            offers,
        }) = &mut *open
        {
            if *wid != WINDOW_ID_ENCHANTING_TABLE || *pos != table_pos || *world != table_world {
                None
            } else {
                let offer_opt = offers[button].clone();
                let item_opt = item.as_ref().cloned();
                match (offer_opt, item_opt) {
                    (Some(offer), Some(cur_item))
                        if offer.cost > 0
                            && !offer.enchants.is_empty()
                            && !cur_item.is_empty()
                            && cur_item.count == 1
                            && cur_item.enchants().is_empty() =>
                    {
                        let is_creative = cur_gm == GameMode::Creative;
                        let has_lapis = is_creative
                            || lapis
                                .as_ref()
                                .is_some_and(|lp| is_lapis_item(lp) && lp.count >= lapis_cost);
                        let has_xp = is_creative || cur_xp_level >= i32::from(offer.cost);
                        if !has_lapis || !has_xp {
                            None
                        } else {
                            let enchanted = cur_item.with_merged_enchants(&offer.enchants);
                            *item = Some(enchanted.clone());
                            if !is_creative {
                                if let Some(ref mut lp) = lapis {
                                    lp.count -= lapis_cost;
                                    if lp.count <= 0 {
                                        *lapis = None;
                                    }
                                }
                            }
                            let rem_lapis = lapis.clone();
                            *offers = [None, None, None];
                            Some((enchanted, rem_lapis, is_creative))
                        }
                    }
                    _ => None,
                }
            }
        } else {
            None
        }
    };

    let Some((enchanted_item, remaining_lapis, is_creative)) = applied else {
        return;
    };

    if !is_creative {
        server.deduct_experience_levels(player.profile.uuid, level_cost);
    }
    let new_seed = player.rotate_xp_seed();

    player.send(PlayClientbound::SetSlot {
        window_id: WINDOW_ID_ENCHANTING_TABLE as i8,
        slot: 0,
        item: Some(enchanted_item),
    });
    player.send(PlayClientbound::SetSlot {
        window_id: WINDOW_ID_ENCHANTING_TABLE as i8,
        slot: 1,
        item: remaining_lapis,
    });
    send_enchanting_window_properties(
        player,
        WINDOW_ID_ENCHANTING_TABLE,
        new_seed,
        &[None, None, None],
    );
    let sound_loc = Location::new(
        table_pos.x as f64 + 0.5,
        table_pos.y as f64 + 0.5,
        table_pos.z as f64 + 0.5,
        0.0,
        0.0,
        false,
    );
    server.play_sound_world(&table_world, "random.levelup", sound_loc, 0.75, 1.0);
}

#[inline]
fn anvil_wire_output(output: &Slot, xp_cost: i16, gamemode: GameMode) -> Slot {
    if gamemode != GameMode::Creative && crate::anvil::is_too_expensive(xp_cost) {
        None
    } else {
        output.clone()
    }
}

/// Processes `PlayServerbound::RenameItem { name }` for an open
/// `OpenContainer::Anvil` (`WINDOW_ID_ANVIL = 54`).
fn handle_rename_item(server: &Arc<ServerInner>, player: &Arc<ConnectedPlayer>, raw_name: &str) {
    let (loc, sneaking, gamemode, abilities) = {
        let st = player.state.read();
        (st.location, st.sneaking, st.gamemode, st.abilities)
    };
    if player.is_dead.load(Ordering::Acquire)
        || !matches!(gamemode, GameMode::Survival | GameMode::Creative)
        || is_non_creative_soft_spectator(
            gamemode,
            abilities,
            player.invisible.load(Ordering::Relaxed),
        )
    {
        if player.open_window_id.load(Ordering::Acquire) == WINDOW_ID_ANVIL {
            server.close_window(player.profile.uuid, WINDOW_ID_ANVIL);
        }
        return;
    }

    let anvil_info = {
        let open = player.open_container.lock();
        match &*open {
            Some(OpenContainer::Anvil {
                window_id: wid,
                pos,
                world,
                ..
            }) if *wid == WINDOW_ID_ANVIL => Some((*pos, world.clone())),
            _ => None,
        }
    };
    let Some((anvil_pos, anvil_world)) = anvil_info else {
        return;
    };

    let eye = player_eye_pos(player, loc, sneaking);
    let still_valid = *player.world.read() == anvil_world
        && server
            .worlds
            .get_world(&anvil_world)
            .and_then(|w| w.get_block_if_loaded(anvil_pos))
            .is_some_and(|s| s.block_id() == block::ANVIL)
        && block_center_dist_sq(eye, anvil_pos) <= 8.0 * 8.0;
    if !still_valid {
        server.close_window(player.profile.uuid, WINDOW_ID_ANVIL);
        return;
    }

    let sanitized = crate::anvil::sanitize_rename(raw_name);
    let updated = {
        let mut open = player.open_container.lock();
        if let Some(OpenContainer::Anvil {
            window_id: wid,
            pos,
            world,
            left,
            right,
            rename_text,
            output,
            xp_cost,
            right_consumed,
        }) = &mut *open
        {
            if *wid != WINDOW_ID_ANVIL || *pos != anvil_pos || *world != anvil_world {
                None
            } else {
                if left.is_none() {
                    rename_text.clear();
                } else {
                    *rename_text = sanitized;
                }
                match crate::anvil::compute_anvil_outcome(left, right, rename_text) {
                    Some(outcome) => {
                        *output = outcome.result;
                        *xp_cost = outcome.xp_cost;
                        *right_consumed = outcome.right_consumed;
                    }
                    None => {
                        *output = None;
                        *xp_cost = 0;
                        *right_consumed = 0;
                    }
                }
                let wire_out = anvil_wire_output(output, *xp_cost, gamemode);
                Some((wire_out, *xp_cost))
            }
        } else {
            None
        }
    };

    if let Some((wire_out, new_cost)) = updated {
        player.send(PlayClientbound::SetSlot {
            window_id: WINDOW_ID_ANVIL as i8,
            slot: 2,
            item: wire_out,
        });
        player.send(PlayClientbound::WindowProperty {
            window_id: WINDOW_ID_ANVIL,
            property: 0,
            value: new_cost,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_anvil_click(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    expected_wid: u8,
    anvil_pos: BlockPos,
    anvil_world: &str,
    clicked_window_id: u8,
    slot: i16,
    button: i8,
    action_number: i16,
    mode: i8,
    gamemode: GameMode,
) {
    if !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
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

    let Some(w) = server.worlds.get_world(anvil_world) else {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    };
    let (loc, sneaking) = {
        let st = player.state.read();
        (st.location, st.sneaking)
    };
    let eye = player_eye_pos(player, loc, sneaking);
    let still_anvil = w
        .get_block_if_loaded(anvil_pos)
        .is_some_and(|s| s.block_id() == block::ANVIL);
    if !still_anvil
        || *player.world.read() != anvil_world
        || block_center_dist_sq(eye, anvil_pos) > 8.0 * 8.0
    {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    }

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
    const ANVIL_WINDOW_SLOTS: usize = 39; // 0=left, 1=right, 2=output, 3..=38=inv 9..=44
    let valid_slot = usize::try_from(slot)
        .ok()
        .filter(|&s| s < ANVIL_WINDOW_SLOTS);

    let snapshot_window_39 = |left: &Slot,
                              right: &Slot,
                              output: &Slot,
                              xp_cost: i16,
                              inv: &a05777mc_world::PlayerInventory|
     -> (Slot, Vec<Slot>) {
        let wire_out = anvil_wire_output(output, xp_cost, gamemode);
        let mut slots = Vec::with_capacity(ANVIL_WINDOW_SLOTS);
        slots.push(left.clone());
        slots.push(right.clone());
        slots.push(wire_out.clone());
        for inv_idx in 9..45 {
            slots.push(inv.get_slot(inv_idx).clone());
        }
        (wire_out, slots)
    };

    let unsupported_mode = !matches!(mode, 0 | 1 | 2 | 4 | 6) || (mode == 2 && button == 40);
    if unsupported_mode {
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted: false,
            });
        }
        let (window_and_cost, inv_slots, cursor_now) = {
            let open_guard = player.open_container.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            let w_info = match &*open_guard {
                Some(OpenContainer::Anvil {
                    left,
                    right,
                    output,
                    xp_cost,
                    ..
                }) => {
                    let (_, cslots) =
                        snapshot_window_39(left, right, output, *xp_cost, &st.inventory);
                    Some((cslots, *xp_cost))
                }
                _ => None,
            };
            (w_info, st.inventory.slots().to_vec(), cursor.clone())
        };
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if let Some((cslots, xp_cost)) = window_and_cost {
            player.send(PlayClientbound::WindowItems {
                window_id: expected_wid,
                slots: cslots,
            });
            player.send(PlayClientbound::WindowProperty {
                window_id: expected_wid,
                property: 0,
                value: xp_cost,
            });
        }
        if mode == 2 && button == 40 {
            let _ = server.clear_active_item_use(player);
            if player.protocol_version >= 107 {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 45,
                    item: None,
                });
            }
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
            if !server.can_player_drop_item(player, &world_name) {
                accepted = false;
            } else {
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

    // Mode 4 (Q / Ctrl-Q drop from hovered slot; slot 2 virtual output is strictly rejected!).
    if mode == 4 && (button == 0 || button == 1) {
        let mut accepted = true;
        let mut held_changed = false;
        let mut inputs_changed = false;
        if valid_slot == Some(2) {
            accepted = false;
        } else if let Some(slot_idx) = valid_slot {
            let peek = {
                let open_guard = player.open_container.lock();
                let st = player.state.read();
                let cursor_empty = player.cursor_item.lock().is_none();
                if !cursor_empty {
                    None
                } else if let Some(OpenContainer::Anvil {
                    window_id,
                    pos,
                    world,
                    left,
                    right,
                    ..
                }) = &*open_guard
                {
                    if *window_id != expected_wid || *pos != anvil_pos || world != anvil_world {
                        None
                    } else {
                        let (ev_slot, maybe_stack) = match slot_idx {
                            0 => (0, left.clone()),
                            1 => (1, right.clone()),
                            _ => {
                                let inv_idx = slot_idx + 6;
                                (inv_idx, st.inventory.get_slot(inv_idx).clone())
                            }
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
                } else {
                    None
                }
            };
            if let Some((ev_slot, orig, dropped)) = peek {
                if !server.can_player_drop_item(player, &world_name) {
                    accepted = false;
                } else {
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
                            let mut open_guard = player.open_container.lock();
                            let mut st = player.state.write();
                            let old_held = st.inventory.held_item().clone();
                            if let Some(OpenContainer::Anvil {
                                window_id,
                                pos,
                                world,
                                left,
                                right,
                                rename_text,
                                output,
                                xp_cost,
                                right_consumed,
                            }) = &mut *open_guard
                            {
                                if *window_id == expected_wid
                                    && *pos == anvil_pos
                                    && world == anvil_world
                                {
                                    let current = match slot_idx {
                                        0 => left.clone(),
                                        1 => right.clone(),
                                        _ => st.inventory.get_slot(slot_idx + 6).clone(),
                                    };
                                    if let Some(mut stack) = current {
                                        if stack.item_id == orig.item_id
                                            && stack.damage == orig.damage
                                        {
                                            let take = drop_ev.item.count.clamp(0, stack.count);
                                            if take > 0 {
                                                let mut d = drop_ev.item.clone();
                                                d.count = take;
                                                stack.count -= take;
                                                let rem = if stack.count > 0 {
                                                    Some(stack)
                                                } else {
                                                    None
                                                };
                                                match slot_idx {
                                                    0 => {
                                                        *left = rem;
                                                        if left.is_none() {
                                                            rename_text.clear();
                                                        }
                                                        inputs_changed = true;
                                                    }
                                                    1 => {
                                                        *right = rem;
                                                        inputs_changed = true;
                                                    }
                                                    _ => {
                                                        st.inventory.set_slot(slot_idx + 6, rem);
                                                        if *st.inventory.held_item() != old_held {
                                                            held_changed = true;
                                                        }
                                                    }
                                                }
                                                if inputs_changed {
                                                    match crate::anvil::compute_anvil_outcome(
                                                        left,
                                                        right,
                                                        rename_text,
                                                    ) {
                                                        Some(outcome) => {
                                                            *output = outcome.result;
                                                            *xp_cost = outcome.xp_cost;
                                                            *right_consumed =
                                                                outcome.right_consumed;
                                                        }
                                                        None => {
                                                            *output = None;
                                                            *xp_cost = 0;
                                                            *right_consumed = 0;
                                                        }
                                                    }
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
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted,
            });
        }
        let (window_info, inv_slots, cursor_now, held_update) = {
            let open_guard = player.open_container.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            let w_info = match &*open_guard {
                Some(OpenContainer::Anvil {
                    left,
                    right,
                    output,
                    xp_cost,
                    ..
                }) => {
                    let (wire_out, cslots) =
                        snapshot_window_39(left, right, output, *xp_cost, &st.inventory);
                    Some((wire_out, cslots, *xp_cost))
                }
                _ => None,
            };
            (
                w_info,
                st.inventory.slots().to_vec(),
                cursor.clone(),
                held_changed.then(|| st.inventory.held_item().clone()),
            )
        };
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if let Some((wire_out, window_slots, xp_cost)) = window_info {
            player.send(PlayClientbound::WindowItems {
                window_id: expected_wid,
                slots: window_slots,
            });
            player.send(PlayClientbound::SetSlot {
                window_id: expected_wid as i8,
                slot: 2,
                item: wire_out,
            });
            if inputs_changed || valid_slot == Some(2) {
                player.send(PlayClientbound::WindowProperty {
                    window_id: expected_wid,
                    property: 0,
                    value: xp_cost,
                });
            }
        }
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        if let Some(held_item) = held_update {
            let _ = server.clear_active_item_use(player);
            server.record_player_equipment_change(player, &world_name, 0, held_item);
        }
        return;
    }

    struct AnvilClickResult {
        accepted: bool,
        anvil_used: Option<i32>,
        outcome_changed: bool,
        left_now: Slot,
        right_now: Slot,
        wire_output: Slot,
        xp_cost: i16,
        window_slots: Vec<Slot>,
        inv_slots: Vec<Slot>,
        cursor_now: Slot,
        held_update: Option<Slot>,
    }

    let Some(res) = ({
        let mut open_guard = player.open_container.lock();
        if let Some(OpenContainer::Anvil {
            window_id,
            pos,
            world,
            left,
            right,
            rename_text,
            output,
            xp_cost,
            right_consumed,
        }) = &mut *open_guard
        {
            if *window_id != expected_wid || *pos != anvil_pos || world != anvil_world {
                None
            } else {
                let mut st = player.state.write();
                let mut cursor = player.cursor_item.lock();
                *cursor = normalize_slot(cursor.take());
                *left = normalize_slot(left.take());
                *right = normalize_slot(right.take());
                let old_held = st.inventory.held_item().clone();
                let left_before = left.clone();
                let output_before = output.clone();
                let cost_before = *xp_cost;
                let mut accepted = true;
                let mut anvil_used: Option<i32> = None;

                let consume_anvil_inputs = |left: &mut Slot,
                                            right: &mut Slot,
                                            rename_text: &mut String,
                                            output: &mut Slot,
                                            xp_cost: &mut i16,
                                            right_consumed: &mut u8| {
                    let consumed = *right_consumed;
                    *left = None;
                    if consumed > 0 {
                        if let Some(ref mut r) = right {
                            let rem = i16::from(r.count) - i16::from(consumed);
                            if rem > 0 {
                                r.count = rem as i8;
                            } else {
                                *right = None;
                            }
                        }
                    }
                    rename_text.clear();
                    *output = None;
                    *xp_cost = 0;
                    *right_consumed = 0;
                };

                if mode == 6 {
                    // Double-click gather across slot 0, slot 1, and player inventory ONLY (never virtual slot 2!).
                    if button != 0 || valid_slot == Some(2) {
                        accepted = false;
                    } else if cursor.is_some() {
                        let mut combined: Vec<Slot> = Vec::with_capacity(2 + 36);
                        combined.push(left.clone());
                        combined.push(right.clone());
                        for inv_idx in 9..45 {
                            combined.push(normalize_slot(st.inventory.get_slot(inv_idx).clone()));
                        }
                        gather_double_click_into_cursor(&mut cursor, &mut combined);
                        *left = normalize_slot(combined[0].clone());
                        *right = normalize_slot(combined[1].clone());
                        for (offset, val) in combined.iter().skip(2).enumerate() {
                            st.inventory
                                .set_slot(9 + offset, normalize_slot(val.clone()));
                        }
                    }
                } else if let Some(slot_idx) = valid_slot {
                    if mode == 0 && (button == 0 || button == 1) {
                        if slot_idx == 2 {
                            // Virtual output slot: take onto EMPTY cursor only if valid & affordable.
                            let is_creative = gamemode == GameMode::Creative;
                            let can_take = cursor.is_none()
                                && output.as_ref().is_some_and(|o| !o.is_empty())
                                && (is_creative
                                    || (*xp_cost > 0
                                        && !crate::anvil::is_too_expensive(*xp_cost)
                                        && st.xp_level >= i32::from(*xp_cost)));
                            if can_take {
                                let taken = output.take().expect("checked non-empty");
                                let paid = if is_creative { 0 } else { i32::from(*xp_cost) };
                                *cursor = Some(taken);
                                consume_anvil_inputs(
                                    left,
                                    right,
                                    rename_text,
                                    output,
                                    xp_cost,
                                    right_consumed,
                                );
                                anvil_used = Some(paid);
                            } else {
                                accepted = false;
                            }
                        } else {
                            let mut target_slot = normalize_slot(match slot_idx {
                                0 => left.clone(),
                                1 => right.clone(),
                                _ => st.inventory.get_slot(slot_idx + 6).clone(),
                            });
                            if button == 0 {
                                match (&mut target_slot, &mut *cursor) {
                                    (Some(dst), Some(src))
                                        if dst.can_stack_with(src)
                                            && dst.count < dst.max_stack_size() =>
                                    {
                                        let add =
                                            src.count.min(dst.max_stack_size() - dst.count);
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
                                        if dst.can_stack_with(src)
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
                            target_slot = normalize_slot(target_slot);
                            *cursor = normalize_slot(cursor.take());
                            match slot_idx {
                                0 => *left = target_slot,
                                1 => *right = target_slot,
                                _ => st.inventory.set_slot(slot_idx + 6, target_slot),
                            }
                        }
                    } else if mode == 1 {
                        match slot_idx {
                            2 => {
                                // Shift-click virtual output into player inventory atomically.
                                let is_creative = gamemode == GameMode::Creative;
                                let can_take = output.as_ref().is_some_and(|o| !o.is_empty())
                                    && (is_creative
                                        || (*xp_cost > 0
                                            && !crate::anvil::is_too_expensive(*xp_cost)
                                            && st.xp_level >= i32::from(*xp_cost)));
                                if can_take {
                                    let out_clone = output.as_ref().expect("checked").clone();
                                    if st
                                        .inventory
                                        .give_item_all_or_nothing_slots(out_clone)
                                        .is_some()
                                    {
                                        let paid =
                                            if is_creative { 0 } else { i32::from(*xp_cost) };
                                        consume_anvil_inputs(
                                            left,
                                            right,
                                            rename_text,
                                            output,
                                            xp_cost,
                                            right_consumed,
                                        );
                                        anvil_used = Some(paid);
                                    } else {
                                        accepted = false;
                                    }
                                } else {
                                    accepted = false;
                                }
                            }
                            0 | 1 => {
                                let src_slot: &mut Slot = if slot_idx == 0 {
                                    &mut *left
                                } else {
                                    &mut *right
                                };
                                if let Some(moving) = normalize_slot(src_slot.take()) {
                                    let order: Vec<usize> =
                                        (9..HOTBAR_START).chain(HOTBAR_START..45).collect();
                                    let mut inv_slice: Vec<Slot> = order
                                        .iter()
                                        .map(|&i| normalize_slot(st.inventory.get_slot(i).clone()))
                                        .collect();
                                    let rem = deposit_into_container_slots(&mut inv_slice, moving);
                                    for (offset, inv_idx) in order.iter().enumerate() {
                                        st.inventory.set_slot(
                                            *inv_idx,
                                            normalize_slot(inv_slice[offset].clone()),
                                        );
                                    }
                                    if let Err(leftover) = rem {
                                        *src_slot = normalize_slot(Some(leftover));
                                    }
                                }
                            }
                            _ => {
                                // Shift-click from player inv 3..=38: fill slot 0 if empty, else slot 1 if empty/stackable.
                                let inv_idx = slot_idx + 6;
                                if let Some(moving) =
                                    normalize_slot(st.inventory.get_slot(inv_idx).clone())
                                {
                                    if left.is_none() {
                                        *left = Some(moving);
                                        st.inventory.set_slot(inv_idx, None);
                                    } else {
                                        let mut right_slice = [right.take()];
                                        let rem =
                                            deposit_into_container_slots(&mut right_slice, moving);
                                        *right = normalize_slot(right_slice[0].take());
                                        match rem {
                                            Ok(()) => st.inventory.set_slot(inv_idx, None),
                                            Err(leftover) => st.inventory.set_slot(
                                                inv_idx,
                                                normalize_slot(Some(leftover)),
                                            ),
                                        }
                                    }
                                }
                            }
                        }
                    } else if mode == 2 && (0..=8).contains(&button) && cursor.is_none() {
                        let hotbar_idx = HOTBAR_START + button as usize;
                        match slot_idx {
                            2 => {
                                // Hotbar swap from virtual output into an EMPTY hotbar slot only.
                                let is_creative = gamemode == GameMode::Creative;
                                let hb_empty = normalize_slot(
                                    st.inventory.get_slot(hotbar_idx).clone(),
                                )
                                .is_none();
                                let can_take = hb_empty
                                    && output.as_ref().is_some_and(|o| !o.is_empty())
                                    && (is_creative
                                        || (*xp_cost > 0
                                            && !crate::anvil::is_too_expensive(*xp_cost)
                                            && st.xp_level >= i32::from(*xp_cost)));
                                if can_take {
                                    let taken = output.take().expect("checked non-empty");
                                    let paid = if is_creative { 0 } else { i32::from(*xp_cost) };
                                    st.inventory.set_slot(hotbar_idx, Some(taken));
                                    consume_anvil_inputs(
                                        left,
                                        right,
                                        rename_text,
                                        output,
                                        xp_cost,
                                        right_consumed,
                                    );
                                    anvil_used = Some(paid);
                                } else {
                                    accepted = false;
                                }
                            }
                            0 => {
                                let hb_item =
                                    normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                                let prev_left = normalize_slot(left.take());
                                *left = hb_item;
                                st.inventory.set_slot(hotbar_idx, prev_left);
                            }
                            1 => {
                                let hb_item =
                                    normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                                let prev_right = normalize_slot(right.take());
                                *right = hb_item;
                                st.inventory.set_slot(hotbar_idx, prev_right);
                            }
                            _ => {
                                let inv_idx = slot_idx + 6;
                                if inv_idx != hotbar_idx {
                                    let hb_item =
                                        normalize_slot(st.inventory.get_slot(hotbar_idx).clone());
                                    let inv_item =
                                        normalize_slot(st.inventory.get_slot(inv_idx).clone());
                                    st.inventory.set_slot(inv_idx, hb_item);
                                    st.inventory.set_slot(hotbar_idx, inv_item);
                                }
                            }
                        }
                    } else {
                        accepted = false;
                    }
                } else {
                    accepted = false;
                }

                *left = normalize_slot(left.take());
                *right = normalize_slot(right.take());
                *cursor = normalize_slot(cursor.take());

                if anvil_used.is_none() {
                    if *left != left_before {
                        rename_text.clear();
                    }
                    match crate::anvil::compute_anvil_outcome(left, right, rename_text) {
                        Some(outcome) => {
                            *output = outcome.result;
                            *xp_cost = outcome.xp_cost;
                            *right_consumed = outcome.right_consumed;
                        }
                        None => {
                            *output = None;
                            *xp_cost = 0;
                            *right_consumed = 0;
                        }
                    }
                }

                let outcome_changed = *output != output_before || *xp_cost != cost_before;
                let (wire_output, window_slots) =
                    snapshot_window_39(left, right, output, *xp_cost, &st.inventory);
                let new_held = st.inventory.held_item().clone();
                let held_update = (new_held != old_held).then_some(new_held);
                Some(AnvilClickResult {
                    accepted,
                    anvil_used,
                    outcome_changed,
                    left_now: left.clone(),
                    right_now: right.clone(),
                    wire_output,
                    xp_cost: *xp_cost,
                    window_slots,
                    inv_slots: st.inventory.slots().to_vec(),
                    cursor_now: cursor.clone(),
                    held_update,
                })
            }
        } else {
            None
        }
    }) else {
        server.close_window(player.profile.uuid, expected_wid);
        return;
    };

    if let Some(deduct_levels) = res.anvil_used {
        if deduct_levels > 0 {
            server.deduct_experience_levels(player.profile.uuid, deduct_levels);
        }
    }

    if player.protocol_version < 755 {
        player.send(PlayClientbound::ConfirmTransaction {
            window_id: expected_wid as i8,
            action_number,
            accepted: res.accepted,
        });
    }
    player.send(PlayClientbound::WindowItems {
        window_id: 0,
        slots: res.inv_slots,
    });
    player.send(PlayClientbound::WindowItems {
        window_id: expected_wid,
        slots: res.window_slots,
    });
    if res.anvil_used.is_some() {
        player.send(PlayClientbound::SetSlot {
            window_id: expected_wid as i8,
            slot: 0,
            item: res.left_now,
        });
        player.send(PlayClientbound::SetSlot {
            window_id: expected_wid as i8,
            slot: 1,
            item: res.right_now,
        });
    }
    player.send(PlayClientbound::SetSlot {
        window_id: expected_wid as i8,
        slot: 2,
        item: res.wire_output,
    });
    if res.anvil_used.is_some() || res.outcome_changed || valid_slot == Some(2) {
        player.send(PlayClientbound::WindowProperty {
            window_id: expected_wid,
            property: 0,
            value: res.xp_cost,
        });
    }
    player.send(PlayClientbound::SetSlot {
        window_id: -1,
        slot: -1,
        item: res.cursor_now,
    });
    if let Some(held_item) = res.held_update {
        let _ = server.clear_active_item_use(player);
        server.record_player_equipment_change(player, &world_name, 0, held_item);
    }
    if res.anvil_used.is_some() {
        let sound_loc = Location::new(
            anvil_pos.x as f64 + 0.5,
            anvil_pos.y as f64 + 0.5,
            anvil_pos.z as f64 + 0.5,
            0.0,
            0.0,
            false,
        );
        server.play_sound_world(anvil_world, "random.anvil_use", sound_loc, 1.0, 1.0);
    }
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
        | OpenContainer::EnderChest { window_id, .. }
        | OpenContainer::CraftingTable { window_id, .. }
        | OpenContainer::EnchantingTable { window_id, .. }
        | OpenContainer::Anvil { window_id, .. } => *window_id,
    };

    let (gamemode, abilities) = {
        let st = player.state.read();
        (st.gamemode, st.abilities)
    };
    if player.is_dead.load(Ordering::Acquire)
        || is_non_creative_soft_spectator(
            gamemode,
            abilities,
            player.invisible.load(Ordering::Relaxed),
        )
    {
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

    if let OpenContainer::CraftingTable {
        window_id,
        pos,
        world,
        ..
    } = open
    {
        handle_crafting_table_click(
            server,
            player,
            *window_id,
            *pos,
            world,
            clicked_window_id,
            slot,
            button,
            action_number,
            mode,
            gamemode,
        );
        return;
    }

    if let OpenContainer::EnchantingTable {
        window_id,
        pos,
        world,
        ..
    } = open
    {
        handle_enchanting_table_click(
            server,
            player,
            *window_id,
            *pos,
            world,
            clicked_window_id,
            slot,
            button,
            action_number,
            mode,
            gamemode,
        );
        return;
    }

    if let OpenContainer::Anvil {
        window_id,
        pos,
        world,
        ..
    } = open
    {
        handle_anvil_click(
            server,
            player,
            *window_id,
            *pos,
            world,
            clicked_window_id,
            slot,
            button,
            action_number,
            mode,
            gamemode,
        );
        return;
    }

    let (world_chest_loc, container_arc) = match open {
        OpenContainer::CraftingTable { .. }
        | OpenContainer::EnchantingTable { .. }
        | OpenContainer::Anvil { .. } => {
            unreachable!()
        }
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
        if mode == 2 && button == 40 {
            let _ = server.clear_active_item_use(player);
            if player.protocol_version >= 107 {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 45,
                    item: None,
                });
            }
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
            if !server.can_player_drop_item(player, &world_name) {
                accepted = false;
            } else {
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
        let mut chest_changed = false;
        let mut held_changed = false;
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
                if !server.can_player_drop_item(player, &world_name) {
                    accepted = false;
                } else {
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
                            let old_held = st.inventory.held_item().clone();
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
                                            chest_changed = true;
                                        } else {
                                            let inv_idx = slot_idx - CONTAINER_CHEST_SLOTS + 9;
                                            st.inventory.set_slot(inv_idx, rem);
                                            if *st.inventory.held_item() != old_held {
                                                held_changed = true;
                                            }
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
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: expected_wid as i8,
                action_number,
                accepted,
            });
        }
        let (container_raw, container_slots, inv_slots, cursor_now, held_update) = {
            let container = container_arc.lock();
            let st = player.state.read();
            let cursor = player.cursor_item.lock();
            (
                chest_changed.then(|| container.clone()),
                container.to_vec(),
                st.inventory.slots().to_vec(),
                cursor.clone(),
                held_changed.then(|| st.inventory.held_item().clone()),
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
        if let (Some((chest_world, chest_pos)), Some(container_raw)) =
            (world_chest_loc, container_raw)
        {
            server.broadcast_chest_viewers(
                &chest_world,
                chest_pos,
                &container_raw,
                Some(player.profile.uuid),
            );
        }
        if let Some(held_item) = held_update {
            let _ = server.clear_active_item_use(player);
            server.record_player_equipment_change(player, &world_name, 0, held_item);
        }
        return;
    }

    let Some((container_raw, container_slots, inv_slots, cursor_now, held_update)) = ({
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
            let old_container = world_chest_loc.is_some().then(|| container.clone());
            let old_held = st.inventory.held_item().clone();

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

            let chest_changed = old_container
                .as_ref()
                .is_some_and(|prev| prev.as_slice() != container.as_slice());
            let new_held = st.inventory.held_item().clone();
            let held_update = (new_held != old_held).then_some(new_held);
            Some((
                chest_changed.then(|| container.clone()),
                container.to_vec(),
                st.inventory.slots().to_vec(),
                cursor.clone(),
                held_update,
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
    if let (Some((chest_world, chest_pos)), Some(container_raw)) = (world_chest_loc, container_raw)
    {
        server.broadcast_chest_viewers(
            &chest_world,
            chest_pos,
            &container_raw,
            Some(player.profile.uuid),
        );
    }
    if let Some(held_item) = held_update {
        let _ = server.clear_active_item_use(player);
        server.record_player_equipment_change(player, &world_name, 0, held_item);
    }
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
    let (gamemode, abilities) = {
        let st = player.state.read();
        (st.gamemode, st.abilities)
    };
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
    if slot == 45 {
        let _ = server.clear_active_item_use(player);
    }
    let can_craft_2x2 = matches!(gamemode, GameMode::Survival | GameMode::Creative)
        && !is_non_creative_soft_spectator(
            gamemode,
            abilities,
            player.invisible.load(Ordering::Relaxed),
        );
    let valid_slot = usize::try_from(slot)
        .ok()
        .filter(|&s| if can_craft_2x2 { s < 45 } else { (5..45).contains(&s) });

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
        if mode == 2 && button == 40 {
            let _ = server.clear_active_item_use(player);
            if player.protocol_version >= 107 {
                player.send(PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 45,
                    item: None,
                });
            }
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
            if !server.can_player_drop_item(player, &world_name) {
                accepted = false;
            } else {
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

    // Mode 4 (Q / Ctrl-Q drop from hovered slot 1..45 in player inventory; slot 0 virtual output
    // cannot be raw-dropped without consuming grid ingredients).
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
        let mut craft_output_updated = false;
        if let Some(slot_idx) = valid_slot.filter(|&s| s >= 1) {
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
                if !server.can_player_drop_item(player, &world_name) {
                    accepted = false;
                } else {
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
                                        if (1..=4).contains(&slot_idx) {
                                            recompute_player_crafting_output(&mut st.inventory);
                                            craft_output_updated = true;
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
        }
        if player.protocol_version < 755 {
            player.send(PlayClientbound::ConfirmTransaction {
                window_id: 0,
                action_number,
                accepted,
            });
        }
        let inv_slots = player.state.read().inventory.slots().to_vec();
        let craft_result = inv_slots[0].clone();
        let cursor_now = player.cursor_item.lock().clone();
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots: inv_slots,
        });
        if craft_output_updated {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: 0,
                item: craft_result,
            });
        }
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: cursor_now,
        });
        if !equip_updates.is_empty() {
            if equip_updates.iter().any(|&(eq_slot, _)| eq_slot == 0) {
                let _ = server.clear_active_item_use(player);
            }
            let is_invisible = player.invisible.load(Ordering::Relaxed);
            for (eq_slot, item) in equip_updates {
                if eq_slot != 0 && is_invisible {
                    continue;
                }
                server.record_player_equipment_change(player, &world_name, eq_slot, item);
            }
        }
        return;
    }

    let (inv_slots, cursor_now, equip_updates, sync_craft_output) = {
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
        let prev_craft_out = st.inventory.get_slot(0).clone();
        let mut crafting_touched = false;

        if mode == 6 && button == 0 {
            // Double-click stack gather across 2×2 crafting grid (1..=4, when allowed) + main inv + hotbar (9..45);
            // never gather from output slot 0 or armor slots 5..=8.
            if cursor.is_some() {
                let gather_indices: Vec<usize> = if can_craft_2x2 {
                    (1..=4).chain(9..45).collect()
                } else {
                    (9..45).collect()
                };
                let mut inv_copy: Vec<Slot> = gather_indices
                    .iter()
                    .map(|&i| normalize_slot(st.inventory.get_slot(i).clone()))
                    .collect();
                gather_double_click_into_cursor(&mut cursor, &mut inv_copy);
                for (offset, inv_idx) in gather_indices.into_iter().enumerate() {
                    st.inventory
                        .set_slot(inv_idx, normalize_slot(inv_copy[offset].clone()));
                }
                if can_craft_2x2 {
                    recompute_player_crafting_output(&mut st.inventory);
                    crafting_touched = true;
                }
            }
        } else if let Some(slot_idx) = valid_slot {
            if mode == 0 && (button == 0 || button == 1) {
                if slot_idx == 0 {
                    // Crafting output slot: take crafted result onto cursor (never place items into slot 0).
                    let output_opt = recompute_player_crafting_output(&mut st.inventory);
                    if let Some(output) = output_opt {
                        let took = match &mut *cursor {
                            None => {
                                *cursor = Some(output);
                                true
                            }
                            Some(cur)
                                if cur.can_stack_with(&output)
                                    && i16::from(cur.count) + i16::from(output.count)
                                        <= i16::from(cur.max_stack_size()) =>
                            {
                                cur.count += output.count;
                                true
                            }
                            _ => false,
                        };
                        if took {
                            consume_player_crafting_grid_once(&mut st.inventory);
                            recompute_player_crafting_output(&mut st.inventory);
                        }
                    }
                    crafting_touched = true;
                } else {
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
                    if (1..=4).contains(&slot_idx) {
                        recompute_player_crafting_output(&mut st.inventory);
                        crafting_touched = true;
                    }
                }
            } else if mode == 1 {
                if slot_idx == 0 {
                    // Shift-click 2×2 crafting output: craft max full batches into inventory (9..45).
                    for _ in 0..64 {
                        let Some(output) = recompute_player_crafting_output(&mut st.inventory)
                        else {
                            break;
                        };
                        if st.inventory.give_item_all_or_nothing_slots(output).is_none() {
                            break;
                        }
                        consume_player_crafting_grid_once(&mut st.inventory);
                    }
                    recompute_player_crafting_output(&mut st.inventory);
                    crafting_touched = true;
                } else if let Some(mut item) =
                    normalize_slot(st.inventory.get_slot(slot_idx).clone())
                {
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
                        let target_indices: Vec<usize> = if (1..=8).contains(&slot_idx) {
                            // Crafting grid (1..=4) and armor (5..=8) try main inv (9..36) first, then hotbar (36..45).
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
                    if (1..=4).contains(&slot_idx) {
                        recompute_player_crafting_output(&mut st.inventory);
                        crafting_touched = true;
                    }
                }
            } else if mode == 2 && (0..=8).contains(&button) && cursor.is_none() {
                let hotbar_idx = HOTBAR_START + button as usize;
                if slot_idx == 0 {
                    // Output slot: only craft into an empty hotbar slot (never place into slot 0).
                    if normalize_slot(st.inventory.get_slot(hotbar_idx).clone()).is_none() {
                        if let Some(output) = recompute_player_crafting_output(&mut st.inventory) {
                            st.inventory.set_slot(hotbar_idx, Some(output));
                            consume_player_crafting_grid_once(&mut st.inventory);
                            recompute_player_crafting_output(&mut st.inventory);
                        }
                    }
                    crafting_touched = true;
                } else {
                    let is_armor_slot = (5..=8).contains(&slot_idx);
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
                    if (1..=4).contains(&slot_idx) {
                        recompute_player_crafting_output(&mut st.inventory);
                        crafting_touched = true;
                    }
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
        let sync_craft_output =
            crafting_touched || (*st.inventory.get_slot(0) != prev_craft_out);
        (
            st.inventory.slots().to_vec(),
            cursor.clone(),
            updates,
            sync_craft_output,
        )
    };

    if player.protocol_version < 755 {
        player.send(PlayClientbound::ConfirmTransaction {
            window_id: 0,
            action_number,
            accepted: true,
        });
    }
    let craft_result = inv_slots[0].clone();
    player.send(PlayClientbound::WindowItems {
        window_id: 0,
        slots: inv_slots,
    });
    if sync_craft_output {
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: 0,
            item: craft_result,
        });
    }
    player.send(PlayClientbound::SetSlot {
        window_id: -1,
        slot: -1,
        item: cursor_now,
    });
    if !equip_updates.is_empty() {
        if equip_updates.iter().any(|&(eq_slot, _)| eq_slot == 0) {
            let _ = server.clear_active_item_use(player);
        }
        let is_invisible = player.invisible.load(Ordering::Relaxed);
        for (eq_slot, item) in equip_updates {
            if eq_slot != 0 && is_invisible {
                continue;
            }
            server.record_player_equipment_change(player, &world_name, eq_slot, item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creative_item_sanitization_preserves_valid_items_and_nbt() {
        assert_eq!(sanitize_creative_item(None), (None, false));

        let plain = ItemStack::new(276, 1, 0);
        assert_eq!(
            sanitize_creative_item(Some(plain.clone())),
            (Some(plain), false)
        );

        let mut display = NbtCompound::new();
        display.insert("Name", "§bExcalibur");
        display.insert(
            "Lore",
            NbtTag::List(vec![
                NbtTag::String("§7Sharpness V".to_string()),
                NbtTag::String("§7Unbreaking III".to_string()),
            ]),
        );
        let mut root = NbtCompound::new();
        root.insert("display", display);
        root.insert(
            "pages",
            NbtTag::List(vec![NbtTag::String("Chapter 1".to_string()); 10]),
        );
        let raw = a05777mc_nbt::to_bytes("", &root).expect("encode valid creative NBT");
        let valid_book = ItemStack::new(387, 1, 0).with_nbt(raw);
        let (sanitized, modified) = sanitize_creative_item(Some(valid_book.clone()));
        assert!(!modified, "valid creative item NBT must not be modified");
        assert_eq!(sanitized, Some(valid_book));
    }

    #[test]
    fn creative_item_sanitization_blocks_oversized_malformed_and_book_ban_payloads() {
        // Invalid item_id / non-positive count -> None + modified
        assert_eq!(
            sanitize_creative_item(Some(ItemStack::new(0, 1, 0))),
            (None, true)
        );
        assert_eq!(
            sanitize_creative_item(Some(ItemStack::new(276, 0, 0))),
            (None, true)
        );
        assert_eq!(
            sanitize_creative_item(Some(ItemStack::new(276, -5, 0))),
            (None, true)
        );

        // Count > 64 -> clamped to 64 + modified
        let (clamped, modified) = sanitize_creative_item(Some(ItemStack::new(1, 127, 0)));
        assert!(modified);
        assert_eq!(clamped.as_ref().map(|s| s.count), Some(64));

        // Raw NBT exceeding 16 KiB -> stripped (item preserved)
        let mut huge = NbtCompound::new();
        huge.insert("blob", vec![0i8; MAX_CREATIVE_ITEM_NBT_BYTES + 64]);
        let huge_bytes = a05777mc_nbt::to_bytes("", &huge).expect("encode huge NBT");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(huge_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

        // Malformed NBT and trailing garbage -> stripped (item preserved)
        for bad in [vec![0xFF, 0x00], vec![0x0A, 0x00, 0x00, 0x00, 0x99]] {
            let (out, modified) =
                sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(bad)));
            assert!(modified);
            assert_eq!(out, Some(ItemStack::new(276, 1, 0)));
        }

        // Node count exceeding MAX_CREATIVE_NBT_NODES -> stripped
        let mut node_bomb = NbtCompound::new();
        node_bomb.insert(
            "many",
            NbtTag::List(vec![NbtTag::Byte(1); MAX_CREATIVE_NBT_NODES + 10]),
        );
        let bomb_bytes = a05777mc_nbt::to_bytes("", &node_bomb).expect("encode node bomb");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(bomb_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

        // Oversized display.Name -> stripped
        let mut disp_name = NbtCompound::new();
        disp_name.insert("Name", "§a".repeat(MAX_CREATIVE_DISPLAY_NAME_LEN));
        let mut root_name = NbtCompound::new();
        root_name.insert("display", disp_name);
        let name_bytes = a05777mc_nbt::to_bytes("", &root_name).expect("encode long name");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(name_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

        // Too many lore lines and overly long lore line -> stripped
        let mut disp_many_lore = NbtCompound::new();
        disp_many_lore.insert(
            "Lore",
            NbtTag::List(vec![
                NbtTag::String("ok".to_string());
                MAX_CREATIVE_LORE_LINES + 1
            ]),
        );
        let mut root_many_lore = NbtCompound::new();
        root_many_lore.insert("display", disp_many_lore);
        let many_lore_bytes =
            a05777mc_nbt::to_bytes("", &root_many_lore).expect("encode many lore lines");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(many_lore_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

        let mut disp_long_lore = NbtCompound::new();
        disp_long_lore.insert(
            "Lore",
            NbtTag::List(vec![NbtTag::String(
                "x".repeat(MAX_CREATIVE_LORE_LINE_LEN + 1),
            )]),
        );
        let mut root_long_lore = NbtCompound::new();
        root_long_lore.insert("display", disp_long_lore);
        let long_lore_bytes =
            a05777mc_nbt::to_bytes("", &root_long_lore).expect("encode long lore line");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(long_lore_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

        // Book-ban payload: > 50 pages -> stripped
        let mut many_pages = NbtCompound::new();
        many_pages.insert(
            "pages",
            NbtTag::List(vec![
                NbtTag::String("p".to_string());
                MAX_CREATIVE_BOOK_PAGES + 1
            ]),
        );
        let many_pages_bytes =
            a05777mc_nbt::to_bytes("", &many_pages).expect("encode too many pages");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(387, 1, 0).with_nbt(many_pages_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(387, 1, 0)));

        // Book-ban payload: total pages bytes > 8 KiB -> stripped
        let mut big_pages = NbtCompound::new();
        big_pages.insert(
            "pages",
            NbtTag::List(vec![NbtTag::String("§a".repeat(600)); 8]),
        );
        let big_pages_bytes =
            a05777mc_nbt::to_bytes("", &big_pages).expect("encode oversized book pages");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(387, 1, 0).with_nbt(big_pages_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(387, 1, 0)));

        // Nested book-ban payload inside BlockEntityTag.Items[*].tag -> stripped
        let mut item_entry = NbtCompound::new();
        item_entry.insert("tag", big_pages);
        let mut bet = NbtCompound::new();
        bet.insert("Items", NbtTag::List(vec![NbtTag::Compound(item_entry)]));
        let mut chest_root = NbtCompound::new();
        chest_root.insert("BlockEntityTag", bet);
        let chest_bytes =
            a05777mc_nbt::to_bytes("", &chest_root).expect("encode nested chest book ban");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(54, 1, 0).with_nbt(chest_bytes)));
        assert!(modified);
        assert_eq!(out, Some(ItemStack::new(54, 1, 0)));
    }

    #[test]
    fn creative_item_sanitization_blocks_1_14_to_1_16_5_book_ban_and_enforces_32k_wire_cap() {
        // 1. Exact V-04.3 [CRITICAL-1] 1.14-1.16.5 WindowItems Book-Ban payload:
        //    32 dense `§0\x01` lore lines + 22 KiB TAG_ByteArray -> stripped.
        let mut attack_display = NbtCompound::new();
        attack_display.insert(
            "Lore",
            NbtTag::List(vec![NbtTag::String("§0\x01".repeat(64)); 32]),
        );
        let mut attack_root = NbtCompound::new();
        attack_root.insert("display", attack_display);
        attack_root.insert("blob", vec![0i8; 22 * 1024]);
        let attack_bytes =
            a05777mc_nbt::to_bytes("", &attack_root).expect("encode 1.14-1.16.5 book-ban payload");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(attack_bytes)));
        assert!(modified, "1.14-1.16.5 book-ban payload must be stripped");
        assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

        // 2. Wire-size cap proof: even with raw NBT <= 16 KiB, <= 16 lore lines of <= 128 B,
        //    and ZERO control chars, dense `§5"` color-code JSON expansion + 10 KiB blob exceeds
        //    32 KiB on 1.16.4/1.16.5 (Protocol 754) and MUST be stripped by the post-encode gate.
        let dense_line = "§5\"".repeat(32);
        assert_eq!(dense_line.len(), MAX_CREATIVE_LORE_LINE_LEN);
        let mut wire_disp = NbtCompound::new();
        wire_disp.insert("Name", dense_line.clone());
        wire_disp.insert(
            "Lore",
            NbtTag::List(vec![NbtTag::String(dense_line); MAX_CREATIVE_LORE_LINES]),
        );
        let mut wire_root = NbtCompound::new();
        wire_root.insert("display", wire_disp);
        wire_root.insert("blob", vec![0i8; 10 * 1024]);
        let wire_bytes = a05777mc_nbt::to_bytes("", &wire_root).expect("encode wire-cap test NBT");
        assert!(
            wire_bytes.len() <= MAX_CREATIVE_ITEM_NBT_BYTES,
            "raw NBT ({}) must fit within 16 KiB to exercise the 32 KiB post-encode gate",
            wire_bytes.len()
        );
        assert_eq!(
            validate_and_canonicalize_creative_item_nbt(&wire_bytes),
            CreativeNbtValidation::ValidAsIs,
            "structural NBT check must pass before the 32 KiB encoded-slot gate triggers"
        );
        let candidate = ItemStack::new(276, 1, 0).with_nbt(wire_bytes);
        let mut raw_writer = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(
            &mut raw_writer,
            &Some(candidate.clone()),
            ProtocolVersion::V1_16_4,
        );
        assert!(
            raw_writer.as_slice().len() > MAX_CREATIVE_ENCODED_SLOT_BYTES,
            "expected encoded 1.16.4/1.16.5 slot ({}) to exceed 32 KiB",
            raw_writer.as_slice().len()
        );
        let (out, modified) = sanitize_creative_item(Some(candidate));
        assert!(
            modified,
            "item whose 1.16.4/1.16.5 wire encoding exceeds 32 KiB must have NBT stripped"
        );
        assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

        // 3. Positive regression + mathematical guarantee: valid Creative item is preserved and
        //    encodes <= 32 KiB on Protocol 754 so even a 45-slot inventory stays < 2 MiB.
        let mut ok_disp = NbtCompound::new();
        ok_disp.insert("Name", "§6§lLegendary Blade");
        ok_disp.insert(
            "Lore",
            NbtTag::List(vec![
                NbtTag::String("§7Forged for §ba05777MC §7Creative".to_string());
                MAX_CREATIVE_LORE_LINES
            ]),
        );
        let mut ok_root = NbtCompound::new();
        ok_root.insert("display", ok_disp);
        let ok_bytes = a05777mc_nbt::to_bytes("", &ok_root).expect("encode valid creative NBT");
        let valid_item = ItemStack::new(276, 1, 0).with_nbt(ok_bytes);
        let (sanitized, modified) = sanitize_creative_item(Some(valid_item.clone()));
        assert!(!modified, "valid creative item within caps must be preserved");
        assert_eq!(sanitized, Some(valid_item));

        let mut ok_writer = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(
            &mut ok_writer,
            &sanitized,
            ProtocolVersion::V1_16_4,
        );
        let encoded_len = ok_writer.as_slice().len();
        assert!(encoded_len <= MAX_CREATIVE_ENCODED_SLOT_BYTES);
        assert!(45 * encoded_len < 2 * 1024 * 1024);
        assert!(27 * encoded_len < 2 * 1024 * 1024);
    }

    #[test]
    fn creative_item_sanitization_closes_duplicate_key_and_1_15_2_vs_1_16_4_book_ban_differentials(
    ) {
        fn write_raw_nbt_str(out: &mut Vec<u8>, s: &str) {
            let bytes = s.as_bytes();
            out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
            out.extend_from_slice(bytes);
        }

        // 1. Duplicate "display" compound key differential:
        //    1st "display" carries oversized/control-char Name + 20 dense Lore lines;
        //    2nd "display" is empty `{}`. `a05777mc_nbt` overwrites with the 2nd key, whereas
        //    `items.rs::parse_named_root_compound` preserves all duplicates if not canonicalized.
        let mut dup_nbt = Vec::with_capacity(8 * 1024);
        dup_nbt.push(0x0A); // root TAG_Compound ""
        write_raw_nbt_str(&mut dup_nbt, "");
        // First (malicious) "display"
        dup_nbt.push(0x0A);
        write_raw_nbt_str(&mut dup_nbt, "display");
        dup_nbt.push(0x08); // TAG_String "Name"
        write_raw_nbt_str(&mut dup_nbt, "Name");
        let malicious_line = "§0\x01".repeat(64);
        write_raw_nbt_str(&mut dup_nbt, &malicious_line);
        dup_nbt.push(0x09); // TAG_List "Lore"
        write_raw_nbt_str(&mut dup_nbt, "Lore");
        dup_nbt.push(0x08); // elem TAG_String
        dup_nbt.extend_from_slice(&20i32.to_be_bytes());
        for _ in 0..20 {
            write_raw_nbt_str(&mut dup_nbt, &malicious_line);
        }
        dup_nbt.push(0x00); // end 1st "display"
        // Second (benign empty) "display"
        dup_nbt.push(0x0A);
        write_raw_nbt_str(&mut dup_nbt, "display");
        dup_nbt.push(0x00); // end 2nd "display"
        dup_nbt.push(0x00); // end root

        assert!(
            dup_nbt.len() <= MAX_CREATIVE_ITEM_NBT_BYTES,
            "duplicate-key test NBT ({}) must fit within 16 KiB",
            dup_nbt.len()
        );
        let raw_dup_item = ItemStack::new(276, 1, 0).with_nbt(dup_nbt);
        let mut unsanitized_w = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(
            &mut unsanitized_w,
            &Some(raw_dup_item.clone()),
            ProtocolVersion::V1_15_2,
        );
        assert!(
            unsanitized_w.as_slice().len() > MAX_CREATIVE_ENCODED_SLOT_BYTES,
            "unsanitized duplicate-key payload should expand > 32 KiB on V1_15_2 (got {})",
            unsanitized_w.as_slice().len()
        );

        let (sanitized_dup, modified) = sanitize_creative_item(Some(raw_dup_item));
        assert!(
            modified,
            "duplicate-key creative NBT must be canonicalized and flagged modified"
        );
        let clean_item = sanitized_dup.expect("canonicalized item must remain present");
        let clean_nbt = clean_item
            .nbt_bytes
            .as_deref()
            .expect("canonicalized benign empty display compound should be preserved");
        assert!(
            clean_nbt.len() < 32,
            "hidden first display compound must be completely stripped (got {} bytes)",
            clean_nbt.len()
        );
        for ver in [ProtocolVersion::V1_15_2, ProtocolVersion::V1_16_4] {
            let mut w = PacketWriter::new();
            a05777mc_protocol::multiversion::items::encode_slot(
                &mut w,
                &Some(clean_item.clone()),
                ver,
            );
            assert!(
                w.as_slice().len() < 64,
                "canonicalized slot must never leak hidden duplicate display into encode_slot for {ver:?} (got {})",
                w.as_slice().len()
            );
        }

        // 2. V1_15_2 (578) vs V1_16_4 (754) `show_item` + `#rrggbb` hex color differential:
        //    Invalid-ID `show_item` hoverEvent is dropped on 754 while preserved on 578, and
        //    `#ff55ff` downgrades to longer `"light_purple"` on 578. Craft a payload whose
        //    754 wire slot is <= 32 KiB while its 578 wire slot exceeds 32 KiB.
        let dense_line = "§5\"".repeat(32);
        let hover_line = r##"{"text":"","color":"#ff55ff","hoverEvent":{"action":"show_item","value":{"id":"BAD!","tag":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}}"##;
        assert!(hover_line.len() <= MAX_CREATIVE_LORE_LINE_LEN);
        assert!(!hover_line.as_bytes().iter().any(u8::is_ascii_control));

        let mut lore_lines = Vec::with_capacity(MAX_CREATIVE_LORE_LINES);
        for _ in 0..13 {
            lore_lines.push(NbtTag::String(dense_line.clone()));
        }
        for _ in 0..3 {
            lore_lines.push(NbtTag::String(hover_line.to_string()));
        }
        let mut diff_disp = NbtCompound::new();
        diff_disp.insert("Name", hover_line);
        diff_disp.insert("Lore", NbtTag::List(lore_lines));
        let mut diff_root = NbtCompound::new();
        diff_root.insert("display", diff_disp);

        let base_bytes = a05777mc_nbt::to_bytes("", &diff_root).expect("encode base diff NBT");
        let base_item = ItemStack::new(276, 1, 0).with_nbt(base_bytes);
        let mut base_754_w = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(
            &mut base_754_w,
            &Some(base_item.clone()),
            ProtocolVersion::V1_16_4,
        );
        let mut base_578_w = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(
            &mut base_578_w,
            &Some(base_item),
            ProtocolVersion::V1_15_2,
        );
        let len_754_base = base_754_w.as_slice().len();
        let len_578_base = base_578_w.as_slice().len();
        assert!(
            len_578_base > len_754_base + 300,
            "expected V1_15_2 ({len_578_base}) to expand >300B larger than V1_16_4 ({len_754_base})"
        );

        let blob_len = MAX_CREATIVE_ENCODED_SLOT_BYTES - len_754_base - 150;
        diff_root.insert("blob", vec![0i8; blob_len]);
        let diff_bytes = a05777mc_nbt::to_bytes("", &diff_root).expect("encode full diff NBT");
        assert!(
            diff_bytes.len() <= MAX_CREATIVE_ITEM_NBT_BYTES,
            "diff payload raw NBT ({}) must fit within 16 KiB",
            diff_bytes.len()
        );
        assert_eq!(
            validate_and_canonicalize_creative_item_nbt(&diff_bytes),
            CreativeNbtValidation::ValidAsIs
        );

        let diff_candidate = ItemStack::new(276, 1, 0).with_nbt(diff_bytes);
        let mut cand_754_w = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(
            &mut cand_754_w,
            &Some(diff_candidate.clone()),
            ProtocolVersion::V1_16_4,
        );
        let mut cand_578_w = PacketWriter::new();
        a05777mc_protocol::multiversion::items::encode_slot(
            &mut cand_578_w,
            &Some(diff_candidate.clone()),
            ProtocolVersion::V1_15_2,
        );
        assert!(
            cand_754_w.as_slice().len() <= MAX_CREATIVE_ENCODED_SLOT_BYTES,
            "candidate must fit <= 32 KiB on V1_16_4 (got {}) to exercise V1_15_2 gate",
            cand_754_w.as_slice().len()
        );
        assert!(
            cand_578_w.as_slice().len() > MAX_CREATIVE_ENCODED_SLOT_BYTES,
            "candidate must exceed 32 KiB on V1_15_2 (got {})",
            cand_578_w.as_slice().len()
        );

        let (sanitized_diff, diff_modified) = sanitize_creative_item(Some(diff_candidate));
        assert!(
            diff_modified,
            "payload exceeding 32 KiB on V1_15_2 must have NBT stripped even when <= 32 KiB on V1_16_4"
        );
        assert_eq!(sanitized_diff, Some(ItemStack::new(276, 1, 0)));
        for ver in [ProtocolVersion::V1_15_2, ProtocolVersion::V1_16_4] {
            let mut w = PacketWriter::new();
            a05777mc_protocol::multiversion::items::encode_slot(&mut w, &sanitized_diff, ver);
            assert!(
                45 * w.as_slice().len() < 2 * 1024 * 1024,
                "45 sanitized slots must stay strictly < 2 MiB on {ver:?}"
            );
        }
    }

    #[test]
    fn creative_item_sanitization_strips_ascii_control_chars_in_display_name_and_lore() {
        for ctrl in ['\x00', '\x01', '\n', '\x1f', '\x7f'] {
            let mut disp_name = NbtCompound::new();
            disp_name.insert("Name", format!("§aSword{ctrl}X"));
            let mut root_name = NbtCompound::new();
            root_name.insert("display", disp_name);
            let bytes = a05777mc_nbt::to_bytes("", &root_name).expect("encode ctrl name");
            let (out, modified) =
                sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(bytes)));
            assert!(modified, "control char {ctrl:?} in display.Name must be stripped");
            assert_eq!(out, Some(ItemStack::new(276, 1, 0)));

            let mut disp_lore = NbtCompound::new();
            disp_lore.insert(
                "Lore",
                NbtTag::List(vec![NbtTag::String(format!("§0{ctrl}lore"))]),
            );
            let mut root_lore = NbtCompound::new();
            root_lore.insert("display", disp_lore);
            let bytes = a05777mc_nbt::to_bytes("", &root_lore).expect("encode ctrl lore");
            let (out, modified) =
                sanitize_creative_item(Some(ItemStack::new(276, 1, 0).with_nbt(bytes)));
            assert!(modified, "control char {ctrl:?} in display.Lore must be stripped");
            assert_eq!(out, Some(ItemStack::new(276, 1, 0)));
        }

        // Nested control char inside BlockEntityTag.Items[*].tag.display.Lore -> stripped.
        let mut nested_disp = NbtCompound::new();
        nested_disp.insert(
            "Lore",
            NbtTag::List(vec![NbtTag::String("§0\x01nested".to_string())]),
        );
        let mut nested_tag = NbtCompound::new();
        nested_tag.insert("display", nested_disp);
        let mut item_entry = NbtCompound::new();
        item_entry.insert("tag", nested_tag);
        let mut bet = NbtCompound::new();
        bet.insert("Items", NbtTag::List(vec![NbtTag::Compound(item_entry)]));
        let mut chest_root = NbtCompound::new();
        chest_root.insert("BlockEntityTag", bet);
        let chest_bytes = a05777mc_nbt::to_bytes("", &chest_root).expect("encode nested ctrl lore");
        let (out, modified) =
            sanitize_creative_item(Some(ItemStack::new(54, 1, 0).with_nbt(chest_bytes)));
        assert!(modified, "nested control char in display.Lore must be stripped");
        assert_eq!(out, Some(ItemStack::new(54, 1, 0)));

        // Positive regression: written book pages MAY contain '\n', and clean UTF-8 display text is kept.
        let mut book_disp = NbtCompound::new();
        book_disp.insert("Name", "§e圣剑 Excalibur");
        book_disp.insert(
            "Lore",
            NbtTag::List(vec![NbtTag::String("§7Clean lore line".to_string())]),
        );
        let mut book_root = NbtCompound::new();
        book_root.insert("display", book_disp);
        book_root.insert(
            "pages",
            NbtTag::List(vec![NbtTag::String("Line 1\nLine 2".to_string())]),
        );
        let book_bytes = a05777mc_nbt::to_bytes("", &book_root).expect("encode clean book");
        let clean_book = ItemStack::new(387, 1, 0).with_nbt(book_bytes);
        let (sanitized, modified) = sanitize_creative_item(Some(clean_book.clone()));
        assert!(!modified, "clean display text and book page newlines must be preserved");
        assert_eq!(sanitized, Some(clean_book));
    }

    fn drain_test_receiver(
        rx: &mut tokio::sync::mpsc::Receiver<crate::server::OutboundPacket>,
    ) -> Vec<PlayClientbound> {
        use crate::server::OutboundPacket;
        use bytes::BytesMut;
        use a05777mc_protocol::{PacketCodec, PacketDecode, PacketReader};

        let mut out = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            match pkt {
                OutboundPacket::Play(play) => out.push(*play),
                OutboundPacket::TxBoundary(_) => {}
                OutboundPacket::PreFramed(frame) | OutboundPacket::PreFramedLowPriority(frame) => {
                    let mut codec = PacketCodec::new();
                    let mut buf = BytesMut::from(&frame[..]);
                    while let Ok(Some((pkt_id, payload))) = codec.try_decode_frame(&mut buf) {
                        let mut reader = PacketReader::new(&payload);
                        if let Ok(decoded) = PlayClientbound::decode(pkt_id, &mut reader) {
                            out.push(decoded);
                        }
                    }
                }
            }
        }
        out
    }

    fn insert_handler_test_player(
        inner: &Arc<ServerInner>,
        name: &str,
        loc: Location,
        gamemode: GameMode,
    ) -> (
        Arc<ConnectedPlayer>,
        tokio::sync::mpsc::Receiver<crate::server::OutboundPacket>,
    ) {
        use a05777mc_types::GameProfile;
        use a05777mc_world::PlayerState;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        let profile = GameProfile::offline(name);
        let eid = inner.entity_ids.allocate();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut state = PlayerState::new(eid, profile.clone(), loc, gamemode, addr);
        for cpos in chunks_in_radius(loc.chunk_pos(), state.view_distance as i32) {
            state.loaded_chunks.insert(cpos);
        }
        let default_world = inner.default_world_name.clone();
        let (player, rx) = ConnectedPlayer::new(
            eid,
            profile.clone(),
            47,
            "1.8.9".to_string(),
            default_world.clone(),
            state,
        );
        player.sent_tab_players.lock().insert(profile.uuid);
        let arc = Arc::new(player);
        let my_chunk = loc.chunk_pos();
        for other in inner.all_players() {
            arc.sent_tab_players.lock().insert(other.profile.uuid);
            other.sent_tab_players.lock().insert(profile.uuid);
            if *other.world.read() == default_world {
                let other_chunk = other.state.read().location.chunk_pos();
                if arc.state.read().loaded_chunks.contains(&other_chunk) {
                    ServerInner::track_player_link(&arc, &other);
                }
                if other.state.read().loaded_chunks.contains(&my_chunk) {
                    ServerInner::track_player_link(&other, &arc);
                }
            }
        }
        inner.register_online_player(Arc::clone(&arc), profile.name.to_ascii_lowercase());
        (arc, rx)
    }

    #[tokio::test]
    async fn held_item_change_ping_pong_between_empty_or_identical_slots_emits_no_equipment_broadcast(
    ) {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();

        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (actor, _actor_rx) =
            insert_handler_test_player(&inner, "SlotSpammer", loc, GameMode::Survival);
        let (_viewer, mut viewer_rx) =
            insert_handler_test_player(&inner, "SlotViewer", loc, GameMode::Survival);
        let _ = drain_test_receiver(&mut viewer_rx);

        // Ping-ponging between two empty hotbar slots (0 <-> 1) must emit ZERO EntityEquipment packets.
        for round in 1i16..=20 {
            let slot = round % 2;
            handle_play_packet(&inner, &actor, PlayServerbound::HeldItemChange { slot });
        }
        assert_eq!(actor.state.read().inventory.held_slot(), 0);
        tokio::time::sleep(Duration::from_millis(75)).await;
        let eq_packets: Vec<PlayClientbound> = drain_test_receiver(&mut viewer_rx)
            .into_iter()
            .filter(|pkt| matches!(pkt, PlayClientbound::EntityEquipment { .. }))
            .collect();
        assert!(
            eq_packets.is_empty(),
            "ping-ponging between empty hotbar slots must emit zero EntityEquipment broadcasts, got {eq_packets:?}"
        );

        // Switching to a slot with a DIFFERENT item MUST emit EntityEquipment(slot=0, Some(sword)).
        let sword = ItemStack::new(276, 1, 0);
        {
            let mut st = actor.state.write();
            st.inventory.set_slot(HOTBAR_START + 2, Some(sword.clone()));
            st.inventory.set_slot(HOTBAR_START + 3, Some(sword.clone()));
        }
        handle_play_packet(&inner, &actor, PlayServerbound::HeldItemChange { slot: 2 });
        let mut saw_sword = false;
        for _ in 0..10 {
            for pkt in drain_test_receiver(&mut viewer_rx) {
                if matches!(
                    pkt,
                    PlayClientbound::EntityEquipment {
                        entity_id,
                        slot: 0,
                        item: Some(ref it),
                    } if entity_id == actor.entity_id && *it == sword
                ) {
                    saw_sword = true;
                }
            }
            if saw_sword {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            saw_sword,
            "switching from empty slot to sword slot must emit EntityEquipment(slot=0)"
        );

        // Switching between two slots holding IDENTICAL items (slot 2 -> slot 3) must emit ZERO EntityEquipment.
        let _ = drain_test_receiver(&mut viewer_rx);
        handle_play_packet(&inner, &actor, PlayServerbound::HeldItemChange { slot: 3 });
        tokio::time::sleep(Duration::from_millis(75)).await;
        let dup_eq_packets: Vec<PlayClientbound> = drain_test_receiver(&mut viewer_rx)
            .into_iter()
            .filter(|pkt| matches!(pkt, PlayClientbound::EntityEquipment { .. }))
            .collect();
        assert!(
            dup_eq_packets.is_empty(),
            "switching between two identical held items must emit zero EntityEquipment broadcasts, got {dup_eq_packets:?}"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn world_chest_noop_click_and_creative_drop_flood_are_throttled() {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (actor, _actor_rx) =
            insert_handler_test_player(&inner, "ChestActor", loc, GameMode::Creative);
        let (viewer, mut viewer_rx) =
            insert_handler_test_player(&inner, "ChestViewer", loc, GameMode::Survival);

        let world_name = inner.default_world_name.clone();
        let chest_pos = BlockPos::new(1, 4, 0);
        inner
            .default_world()
            .set_block(chest_pos, BlockState::new(block::CHEST, 0));
        let _chest_arc = inner.chest_container_arc(&world_name, chest_pos);
        let actor_wid = 2u8;
        let viewer_wid = 3u8;
        inner.set_player_open_container(
            &actor,
            Some(OpenContainer::WorldChest {
                window_id: actor_wid,
                world: world_name.clone(),
                pos: chest_pos,
            }),
        );
        inner.set_player_open_container(
            &viewer,
            Some(OpenContainer::WorldChest {
                window_id: viewer_wid,
                world: world_name,
                pos: chest_pos,
            }),
        );
        let _ = drain_test_receiver(&mut viewer_rx);

        // 1. No-op ClickWindow on an empty WorldChest slot with an empty cursor must emit ZERO
        //    WindowItems broadcasts to co-viewers and ZERO EntityEquipment broadcasts.
        for action_number in 1i16..=10 {
            handle_play_packet(
                &inner,
                &actor,
                PlayServerbound::ClickWindow {
                    window_id: actor_wid,
                    slot: 0,
                    button: 0,
                    action_number,
                    mode: 0,
                    clicked_item: None,
                },
            );
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
        let noop_broadcasts: Vec<PlayClientbound> = drain_test_receiver(&mut viewer_rx)
            .into_iter()
            .filter(|pkt| {
                matches!(
                    pkt,
                    PlayClientbound::WindowItems { window_id, .. } if *window_id == viewer_wid
                ) || matches!(pkt, PlayClientbound::EntityEquipment { .. })
            })
            .collect();
        assert!(
            noop_broadcasts.is_empty(),
            "no-op WorldChest clicks must not broadcast WindowItems or EntityEquipment, got {noop_broadcasts:?}"
        );

        // 2. Positive regression: mutating a chest slot (depositing cursor item) DOES broadcast WindowItems.
        let diamond = ItemStack::new(264, 1, 0);
        *actor.cursor_item.lock() = Some(diamond.clone());
        handle_play_packet(
            &inner,
            &actor,
            PlayServerbound::ClickWindow {
                window_id: actor_wid,
                slot: 0,
                button: 0,
                action_number: 11,
                mode: 0,
                clicked_item: None,
            },
        );
        let saw_chest_update = drain_test_receiver(&mut viewer_rx).into_iter().any(|pkt| {
            matches!(
                pkt,
                PlayClientbound::WindowItems {
                    window_id,
                    ref slots,
                } if window_id == viewer_wid
                    && slots.first().is_some_and(|s| s.as_ref() == Some(&diamond))
            )
        });
        assert!(
            saw_chest_update,
            "mutating a shared WorldChest slot must broadcast WindowItems to co-viewers"
        );

        // 3. CreativeInventoryAction(slot == -1) flood is rate-limited by drop_bucket (capacity 16).
        assert!(inner.dropped_items.is_empty());
        for _ in 0..25 {
            handle_play_packet(
                &inner,
                &actor,
                PlayServerbound::CreativeInventoryAction {
                    slot: -1,
                    clicked_item: Some(ItemStack::new(276, 1, 0)),
                },
            );
        }
        let spawned = inner.dropped_items.len();
        assert!(
            (1..=17).contains(&spawned),
            "Creative slot=-1 drop flood must be throttled (expected 1..=17 drops, got {spawned})"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn v04_wave4_unified_drop_rate_limit_entity_cap_op_chat_and_rollback_coalescing() {
        use crate::server::{ServerBuilder, MAX_DROPPED_ITEMS_PER_WORLD};
        use a05777mc_types::{ServerConfig, ServerLanguage};
        use std::sync::atomic::AtomicUsize;

        let mut cfg = ServerConfig::default_for_language(ServerLanguage::En);
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let world_name = inner.default_world_name.clone();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (dropper, mut dropper_rx) =
            insert_handler_test_player(&inner, "SurvDropper", loc, GameMode::Survival);
        let (observer, mut observer_rx) =
            insert_handler_test_player(&inner, "AuditWatcher", loc, GameMode::Survival);
        let _ = drain_test_receiver(&mut dropper_rx);
        let _ = drain_test_receiver(&mut observer_rx);

        // 1. [Major 2B] Survival PlayerDigging(status=4) drop flood is capped by drop_bucket (16)
        //    and NEVER deletes Survival items when denied (conserves all 64 diamonds + sends SetSlot).
        dropper
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(264, 64, 0)));
        for _ in 0..30 {
            handle_play_packet(
                &inner,
                &dropper,
                PlayServerbound::PlayerDigging {
                    status: 4,
                    location: BlockPos::new(0, 0, 0),
                    face: 0,
                },
            );
        }
        let spawned_entities = inner.dropped_items.len();
        let dropped_diamonds: usize = inner
            .dropped_items
            .iter()
            .filter(|e| e.value().item.item_id == 264)
            .map(|e| e.value().item.count as usize)
            .sum();
        let remaining_diamonds = dropper
            .state
            .read()
            .inventory
            .get_slot(HOTBAR_START)
            .as_ref()
            .map_or(0, |s| s.count as usize);
        assert!(
            (1..=17).contains(&spawned_entities),
            "Survival Q-drop flood must be throttled to <= 17 drops, got {spawned_entities}"
        );
        assert_eq!(
            dropped_diamonds + remaining_diamonds,
            64,
            "rate-limited Survival drops must preserve all 64 diamonds without item loss"
        );
        assert!(
            remaining_diamonds >= 47,
            "expected at least 47 diamonds preserved in slot 36, got {remaining_diamonds}"
        );
        let dropper_resyncs = drain_test_receiver(&mut dropper_rx);
        assert!(
            dropper_resyncs.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot,
                    item: Some(ref it),
                } if *slot == HOTBAR_START as i16 && it.item_id == 264
            )),
            "rate-limited PlayerDigging drop must resync held slot via SetSlot"
        );

        // 2. [Major 2B] With drop_bucket exhausted, ClickWindow mode=4 and slot=-999 are ALSO
        //    denied without deleting Survival inventory or cursor items.
        *dropper.cursor_item.lock() = Some(ItemStack::new(388, 10, 0));
        handle_play_packet(
            &inner,
            &dropper,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: -999,
                button: 0,
                action_number: 101,
                mode: 0,
                clicked_item: None,
            },
        );
        assert_eq!(
            dropper.cursor_item.lock().as_ref().map(|s| (s.item_id, s.count)),
            Some((388, 10)),
            "rate-limited ClickWindow slot=-999 drop must preserve cursor items"
        );
        *dropper.cursor_item.lock() = None;
        handle_play_packet(
            &inner,
            &dropper,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: HOTBAR_START as i16,
                button: 0,
                action_number: 102,
                mode: 4,
                clicked_item: None,
            },
        );
        let after_mode4_diamonds = dropper
            .state
            .read()
            .inventory
            .get_slot(HOTBAR_START)
            .as_ref()
            .map_or(0, |s| s.count as usize);
        assert_eq!(
            after_mode4_diamonds, remaining_diamonds,
            "rate-limited ClickWindow mode=4 drop must preserve inventory slot items"
        );
        let click_pkts = drain_test_receiver(&mut dropper_rx);
        let rejected_101 = click_pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::ConfirmTransaction {
                    action_number: 101,
                    accepted: false,
                    ..
                }
            )
        });
        let rejected_102 = click_pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::ConfirmTransaction {
                    action_number: 102,
                    accepted: false,
                    ..
                }
            )
        });
        assert!(rejected_101, "rate-limited slot=-999 must send ConfirmTransaction(accepted=false)");
        assert!(rejected_102, "rate-limited mode=4 must send ConfirmTransaction(accepted=false)");

        // 3. [Major 2B] Per-world dropped-item entity cap blocks even a fresh player with full
        //    drop_bucket while preserving their Survival item.
        for cap_idx in 0..MAX_DROPPED_ITEMS_PER_WORLD {
            let far_loc = Location::new(200.0 + (cap_idx as f64) * 3.0, 4.0, 200.0, 0.0, 0.0, true);
            inner.spawn_dropped_item_with_delay(
                &world_name,
                far_loc,
                ItemStack::new(1, 1, 0),
                200,
                (0.0, 0.0, 0.0),
            );
        }
        observer
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(266, 5, 0)));
        handle_play_packet(
            &inner,
            &observer,
            PlayServerbound::PlayerDigging {
                status: 4,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        assert_eq!(
            observer
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|s| (s.item_id, s.count)),
            Some((266, 5)),
            "world dropped-item cap must reject PlayerDigging drop and preserve Survival gold"
        );

        // 4. [Minor 2E] OP public chat is still rate-limited by chat_bucket while OP `/commands`
        //    remain exempt (and non-OP `/commands` remain rate-limited).
        let (op_player, mut op_rx) =
            insert_handler_test_player(&inner, "OpChatter", loc, GameMode::Survival);
        inner.permissions.add_op(op_player.profile.uuid);
        let cmd_count = Arc::new(AtomicUsize::new(0));
        let cmd_count_cb = Arc::clone(&cmd_count);
        inner.events.register::<PlayerCommandPreprocessEvent, _>(
            "op_cmd_exempt_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                cmd_count_cb.fetch_add(1, Ordering::SeqCst);
                ev.set_cancelled(true);
            },
        );
        let _ = drain_test_receiver(&mut observer_rx);
        let _ = drain_test_receiver(&mut op_rx);

        for i in 0..15 {
            handle_play_packet(
                &inner,
                &op_player,
                PlayServerbound::ChatMessage {
                    message: format!("op_public_msg_{i:02}"),
                },
            );
        }
        let obs_chat_count = drain_test_receiver(&mut observer_rx)
            .into_iter()
            .filter(|pkt| {
                matches!(
                    pkt,
                    PlayClientbound::ChatMessage { message, .. }
                        if message.to_plain_text().contains("op_public_msg_")
                )
            })
            .count();
        let op_warnings: Vec<String> = drain_test_receiver(&mut op_rx)
            .into_iter()
            .filter_map(|pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. } => {
                    let t = message.to_plain_text();
                    t.contains("too fast").then_some(t)
                }
                _ => None,
            })
            .collect();
        assert!(
            (10..=11).contains(&obs_chat_count),
            "OP public chat must be rate-limited to burst ~10, got {obs_chat_count}"
        );
        assert!(
            op_warnings.len() >= 4,
            "OP exceeding public chat burst must receive rate-limit warnings, got {:?}",
            op_warnings
        );
        for w in &op_warnings {
            assert!(w.is_ascii(), "English rate-limit warning must contain zero CJK: {w}");
        }

        // Immediately with chat_bucket exhausted, OP `/commands` must STILL be exempt!
        for i in 0..15 {
            handle_play_packet(
                &inner,
                &op_player,
                PlayServerbound::ChatMessage {
                    message: format!("/op_admin_cmd_{i}"),
                },
            );
        }
        assert_eq!(
            cmd_count.load(Ordering::SeqCst),
            15,
            "OP /commands must remain exempt from chat_bucket even when public chat bucket is empty"
        );

        // 5. [Minor 2D] rollback_player_movement sends immediate PlayerPositionAndLook to actor
        //    while coalescing observer EntityTeleport + EntityHeadLook at 20 Hz.
        let _ = drain_test_receiver(&mut dropper_rx);
        let _ = drain_test_receiver(&mut observer_rx);
        for _ in 0..20 {
            let tp_seq = dropper.teleport_seq.load(Ordering::Acquire);
            rollback_player_movement(&inner, &dropper, &world_name, loc, tp_seq);
        }
        let self_setbacks = drain_test_receiver(&mut dropper_rx)
            .into_iter()
            .filter(|pkt| matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }))
            .count();
        assert_eq!(
            self_setbacks, 20,
            "rolled-back player must still receive immediate PlayerPositionAndLook setbacks"
        );
        let immediate_obs_tp = drain_test_receiver(&mut observer_rx)
            .into_iter()
            .filter(|pkt| {
                matches!(
                    pkt,
                    PlayClientbound::EntityTeleport { entity_id, .. }
                        if *entity_id == dropper.entity_id
                )
            })
            .count();
        assert!(
            immediate_obs_tp <= 2,
            "20 rapid movement rollbacks must NOT emit 20 unthrottled observer EntityTeleports (got {immediate_obs_tp})"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        let post_tick_obs_tp = drain_test_receiver(&mut observer_rx)
            .into_iter()
            .filter(|pkt| {
                matches!(
                    pkt,
                    PlayClientbound::EntityTeleport { entity_id, .. }
                        if *entity_id == dropper.entity_id
                )
            })
            .count();
        assert!(
            immediate_obs_tp + post_tick_obs_tp >= 1,
            "observers must still receive a coalesced 20 Hz EntityTeleport after rollback"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn place_block_across_border_into_empty_void_chunk_succeeds() {
        use crate::server::ServerBuilder;
        use a05777mc_types::{Difficulty, Dimension, GameProfile, ServerConfig};
        use a05777mc_world::{EmptyGenerator, PlayerState, World};
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();

        let world_name = "void_bridge_border_test";
        let void_world = Arc::new(World::new(
            world_name,
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        ));
        inner
            .worlds
            .register_world(world_name, Arc::clone(&void_world));

        let island_pos = BlockPos::new(15, 64, 0);
        let target_pos = BlockPos::new(16, 64, 0);
        let target_chunk = ChunkPos::new(1, 0);
        void_world.set_block(island_pos, BlockState::new(block::STONE, 0));
        assert!(void_world.is_chunk_loaded(ChunkPos::new(0, 0)));
        assert!(
            !void_world.is_chunk_loaded(target_chunk),
            "empty-void chunk (1, 0) must start unloaded prior to placement"
        );

        let loc = Location::new(16.25, 65.0, 0.5, 90.0, 83.0, true);
        let profile = GameProfile::offline("VoidBridger");
        let eid = inner.entity_ids.allocate();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut state = PlayerState::new(eid, profile.clone(), loc, GameMode::Survival, addr);
        for cpos in chunks_in_radius(loc.chunk_pos(), state.view_distance as i32) {
            state.loaded_chunks.insert(cpos);
        }
        state
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(block::WOOL as i16, 64, 0)));
        let (player_raw, mut rx) = ConnectedPlayer::new(
            eid,
            profile.clone(),
            47,
            "1.8.9".to_string(),
            world_name.to_string(),
            state,
        );
        let player = Arc::new(player_raw);
        inner.register_online_player(Arc::clone(&player), profile.name.to_ascii_lowercase());
        inner.anticheat.on_player_join(
            profile.uuid,
            &profile.name,
            world_name,
            loc,
            GameMode::Survival,
        );

        assert!(!void_world.is_chunk_loaded(target_chunk));
        let _ = drain_test_receiver(&mut rx);

        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: island_pos,
                face: Direction::East.to_u8() as i8,
                held_item: None,
                cursor_x: 15,
                cursor_y: 8,
                cursor_z: 8,
            },
        );

        let expected_wool = BlockState::new(block::WOOL, 0);
        assert!(
            void_world.is_chunk_loaded(target_chunk),
            "placing a block into empty-void chunk (1, 0) must materialize and load the chunk"
        );
        assert_eq!(
            void_world.get_block(target_pos),
            expected_wool,
            "target position (16, 64, 0) must contain the placed wool block"
        );
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|s| (s.item_id, s.count)),
            Some((block::WOOL as i16, 63)),
            "Survival wool stack must decrement by 1 after placement"
        );
        assert!(
            drain_test_receiver(&mut rx).iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == target_pos && *block_state == expected_wool
            )),
            "placer must receive BlockChange for the newly placed wool block"
        );

        // Negative: clicking a far-away empty-void chunk must never allocate/load it.
        let remote_pos = BlockPos::new(100_000, 64, 100_000);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: remote_pos,
                face: Direction::Up.to_u8() as i8,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert!(
            !void_world.is_chunk_loaded(remote_pos.chunk_pos()),
            "out-of-reach empty-void click must never allocate or load remote chunk"
        );

        // Negative: stale `expected_tp_seq` in `rollback_player_movement` must be a no-op.
        let _ = drain_test_receiver(&mut rx);
        let stale_seq = player
            .teleport_seq
            .load(Ordering::Acquire)
            .wrapping_sub(1);
        let stale_from = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        rollback_player_movement(&inner, &player, world_name, stale_from, stale_seq);
        assert!((player.state.read().location.x - loc.x).abs() < 1e-9);
        assert!(
            drain_test_receiver(&mut rx)
                .iter()
                .all(|pkt| !matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. })),
            "rollback with stale teleport_seq must not emit PlayerPositionAndLook"
        );

        // Hitbox bounds for Fireball (63/64) and Ender Dragon (63).
        let origin = Location::new(10.0, 20.0, 30.0, 0.0, 0.0, false);
        let fb = object_aabb_for(63, origin);
        assert!((fb.min_x - 8.6).abs() < 1e-9 && (fb.max_x - 11.4).abs() < 1e-9);
        assert!((fb.min_y - 19.1).abs() < 1e-9 && (fb.max_y - 21.9).abs() < 1e-9);
        assert!((fb.min_z - 28.6).abs() < 1e-9 && (fb.max_z - 31.4).abs() < 1e-9);
        let dragon = mob_aabb_for(63, origin);
        assert!((dragon.max_x - dragon.min_x - 16.0).abs() < 1e-9);
        assert!((dragon.max_y - dragon.min_y - 8.0).abs() < 1e-9);

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn wave4a_transaction_pong_swing_window_item_use_and_cursor_hooks() {
        use crate::server::ServerBuilder;
        use a05777mc_anticheat::{CheckType, TxEvent};
        use a05777mc_plugin::EventPriority;
        use a05777mc_types::{GameProfile, ServerConfig};
        use a05777mc_world::PlayerState;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};
        use std::sync::atomic::AtomicUsize;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        cfg.anticheat.auto_kick_enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 45.0, true);
        let profile = GameProfile::offline("Wave4ATester");
        let eid = inner.entity_ids.allocate();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut state = PlayerState::new(eid, profile.clone(), loc, GameMode::Survival, addr);
        for cpos in chunks_in_radius(loc.chunk_pos(), state.view_distance as i32) {
            state.loaded_chunks.insert(cpos);
        }
        // Slot 0 (36): Wool; Slot 1 (37): Golden Apple; Slot 2 (38): Compass (instant-use);
        // Slot 3 (39): Iron Sword (1.8.9 sword block)
        state
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(block::WOOL as i16, 64, 0)));
        state
            .inventory
            .set_slot(HOTBAR_START + 1, Some(ItemStack::new(322, 4, 0)));
        state
            .inventory
            .set_slot(HOTBAR_START + 2, Some(ItemStack::new(345, 1, 0)));
        state
            .inventory
            .set_slot(HOTBAR_START + 3, Some(ItemStack::new(267, 1, 0)));

        let (player_raw, mut rx) = ConnectedPlayer::new(
            eid,
            profile.clone(),
            47,
            "1.8.9".to_string(),
            world_name.clone(),
            state,
        );
        let player = Arc::new(player_raw);
        inner.register_online_player(Arc::clone(&player), profile.name.to_ascii_lowercase());
        inner.anticheat.on_player_join(
            profile.uuid,
            &profile.name,
            &world_name,
            loc,
            GameMode::Survival,
        );
        inner.anticheat.set_player_protocol(profile.uuid, 47);
        // Clear join exempt ticks so checks run immediately.
        for t in 1..=60 {
            inner.anticheat.tick_decay(t);
        }

        // 1. TransactionPong activates TransactionTracker; unknown ID & accepted=false flag BadPackets.
        let tx_id = inner
            .anticheat
            .next_transaction_id(profile.uuid)
            .expect("tx id");
        inner
            .anticheat
            .record_outbound_transaction(profile.uuid, tx_id, TxEvent::PingMarker);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::TransactionPong {
                id: tx_id,
                accepted: true,
            },
        );
        assert!(inner.anticheat.has_active_transactions(profile.uuid));
        assert!(inner.anticheat.get_violations(profile.uuid).is_empty());

        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::TransactionPong {
                id: -9999,
                accepted: true,
            },
        );
        assert!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::BadPackets)
                .copied()
                .unwrap_or(0.0)
                > 0.0,
            "unknown TransactionPong ID must flag BadPackets"
        );
        inner.anticheat.reset_violations(profile.uuid);

        let tx_unacc = inner
            .anticheat
            .allocate_and_record_outbound_tx(profile.uuid, TxEvent::PingMarker)
            .expect("tx id");
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::TransactionPong {
                id: tx_unacc,
                accepted: false,
            },
        );
        assert!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::BadPackets)
                .copied()
                .unwrap_or(0.0)
                > 0.0,
            "TransactionPong with accepted=false must flag BadPackets"
        );
        inner.anticheat.reset_violations(profile.uuid);

        // 2. Animation: mining swings (is_digging=true) must NOT trigger AutoClicker, while
        //    non-mining rapid swings (>26 CPS) MUST trigger AutoClicker!
        let dig_now = inner.anticheat.elapsed_ms().saturating_add(1);
        player.is_digging.store(true, Ordering::Relaxed);
        player.last_dig_swing_ms.store(dig_now, Ordering::Relaxed);
        for _ in 0..35 {
            handle_play_packet(&inner, &player, PlayServerbound::Animation);
        }
        assert_eq!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::AutoClicker)
                .copied()
                .unwrap_or(0.0),
            0.0,
            "mining arm swings must never trigger AutoClicker"
        );
        player.is_digging.store(false, Ordering::Relaxed);
        player.last_dig_swing_ms.store(0, Ordering::Relaxed);
        for _ in 0..35 {
            handle_play_packet(&inner, &player, PlayServerbound::Animation);
        }
        assert!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::AutoClicker)
                .copied()
                .unwrap_or(0.0)
                > 0.0,
            "rapid non-mining arm swings must trigger AutoClicker"
        );
        inner.anticheat.reset_violations(profile.uuid);

        // 3. ClickWindow bad packets (mode=9, slot=-5) must flag BadPackets, cancel click,
        //    skip InventoryClickEvent, and resync inventory!
        let click_events = Arc::new(AtomicUsize::new(0));
        let click_events_clone = Arc::clone(&click_events);
        inner.events.register::<InventoryClickEvent, _>(
            "wave4a-click-counter",
            EventPriority::Normal,
            move |_| {
                click_events_clone.fetch_add(1, Ordering::Relaxed);
            },
        );
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: -5,
                button: 0,
                action_number: 1,
                mode: 9,
                clicked_item: None,
            },
        );
        assert_eq!(
            click_events.load(Ordering::Relaxed),
            0,
            "anticheat-cancelled ClickWindow must not fire InventoryClickEvent"
        );
        assert!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::BadPackets)
                .copied()
                .unwrap_or(0.0)
                > 0.0,
            "invalid ClickWindow must flag BadPackets"
        );
        let resync = drain_test_receiver(&mut rx);
        assert!(
            resync
                .iter()
                .any(|p| matches!(p, PlayClientbound::WindowItems { window_id: 0, .. })),
            "cancelled ClickWindow must resync player inventory"
        );
        handle_play_packet(&inner, &player, PlayServerbound::CloseWindow { window_id: 0 });
        inner.anticheat.reset_violations(profile.uuid);

        // 4. Item-use tracking: instant-use Compass must NOT trigger NoSlow while sprinting;
        //    continuous-use Golden Apple + sprinting >= 150ms MUST trigger NoSlow-SprintUse,
        //    and RELEASE_USE_ITEM (status=5) / HeldItemChange clear it cleanly!
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::EntityAction {
                entity_id: eid,
                action: EntityActionKind::StartSprinting,
                action_parameter: 0,
            },
        );
        // Switch to Compass (slot 2) and UseItem
        handle_play_packet(&inner, &player, PlayServerbound::HeldItemChange { slot: 2 });
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        tokio::time::sleep(Duration::from_millis(180)).await;
        for _ in 0..4 {
            handle_play_packet(&inner, &player, PlayServerbound::Player { on_ground: true });
            tokio::time::sleep(Duration::from_millis(55)).await;
        }
        assert_eq!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::Speed)
                .copied()
                .unwrap_or(0.0),
            0.0,
            "instant-use Compass must never trigger NoSlow"
        );

        // Switch to Golden Apple (slot 1) and UseItem while sprinting -> triggers NoSlow!
        handle_play_packet(&inner, &player, PlayServerbound::HeldItemChange { slot: 1 });
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        tokio::time::sleep(Duration::from_millis(180)).await;
        for _ in 0..7 {
            handle_play_packet(&inner, &player, PlayServerbound::Player { on_ground: true });
            tokio::time::sleep(Duration::from_millis(55)).await;
        }
        assert!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::Speed)
                .copied()
                .unwrap_or(0.0)
                > 0.0,
            "sprinting while eating Golden Apple must trigger Speed (NoSlow-SprintUse)"
        );

        // RELEASE_USE_ITEM (status=5) clears using_item -> subsequent sprinting has 0 violations!
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerDigging {
                status: 5,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        inner.anticheat.reset_violations(profile.uuid);
        for _ in 0..5 {
            handle_play_packet(&inner, &player, PlayServerbound::Player { on_ground: true });
            tokio::time::sleep(Duration::from_millis(55)).await;
        }
        assert_eq!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::Speed)
                .copied()
                .unwrap_or(0.0),
            0.0,
            "RELEASE_USE_ITEM must clear using_item state"
        );

        // 5. Block placement out-of-range cursor (> 16 on 1.8.9) flags BadPackets and cancels!
        handle_play_packet(&inner, &player, PlayServerbound::HeldItemChange { slot: 0 });
        let support = BlockPos::new(0, 3, 2);
        let placed = BlockPos::new(0, 4, 2);
        world.set_block(support, BlockState::new(block::STONE, 0));
        world.set_block(placed, BlockState::AIR);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: support,
                face: Direction::Up.to_u8() as i8,
                held_item: None,
                cursor_x: 24,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert!(
            world.get_block(placed).is_air(),
            "out-of-range cursor block placement must be cancelled"
        );
        assert!(
            inner
                .anticheat
                .get_violations(profile.uuid)
                .get(&CheckType::BadPackets)
                .copied()
                .unwrap_or(0.0)
                > 0.0,
            "out-of-range 1.8.9 placement cursor must flag BadPackets"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn fp_w3_server_anticheat_false_positive_fixes() {
        use crate::server::ServerBuilder;
        use a05777mc_anticheat::{BlockLookup, CheckType};
        use a05777mc_plugin::{EventPriority, ServerHandle};
        use a05777mc_types::{GameProfile, ServerConfig};
        use a05777mc_world::PlayerState;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        cfg.anticheat.auto_kick_enabled = false;
        cfg.world.pvp = true;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        let make_player = |name: &str, loc: Location| -> (Arc<ConnectedPlayer>, _) {
            let profile = GameProfile::offline(name);
            let eid = inner.entity_ids.allocate();
            let mut st = PlayerState::new(
                eid,
                profile.clone(),
                loc,
                GameMode::Survival,
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
            );
            for cpos in chunks_in_radius(loc.chunk_pos(), 2) {
                st.loaded_chunks.insert(cpos);
            }
            let (raw, rx) = ConnectedPlayer::new(
                eid,
                profile.clone(),
                47,
                "1.8.9".to_string(),
                world_name.clone(),
                st,
            );
            let arc = Arc::new(raw);
            inner.register_online_player(Arc::clone(&arc), profile.name.to_ascii_lowercase());
            inner.anticheat.on_player_join(
                profile.uuid,
                &profile.name,
                &world_name,
                loc,
                GameMode::Survival,
            );
            inner.anticheat.set_player_protocol(profile.uuid, 47);
            (arc, rx)
        };

        let p_loc = Location::new(10.5, 4.0, 10.5, 0.0, 0.0, true);
        let (player, _rx) = make_player("FpW3Tester", p_loc);
        let uuid = player.profile.uuid;
        let (victim, _rx_v) = make_player("FpW3Victim", Location::new(10.5, 4.0, 12.2, 0.0, 0.0, true));

        for t in 1..=70 {
            inner.anticheat.tick_decay(t);
        }

        // 1. Combat C6 + H2: START_DIGGING (status=0) on protected/cancelled, Adventure, Creative,
        //    and Survival instant-break blocks MUST set `is_digging=true` immediately so mining
        //    swings never trigger AutoClicker AND still notify NoSwing via `on_arm_swing_digging`!
        let cancel_interact = Arc::new(AtomicBool::new(true));
        let cancel_interact_cb = Arc::clone(&cancel_interact);
        inner.events.register::<PlayerInteractEvent, _>(
            "fp-w3-cancel-interact",
            EventPriority::Normal,
            move |ev| {
                if ev.uuid == uuid && cancel_interact_cb.load(Ordering::Relaxed) {
                    ev.cancelled = true;
                }
            },
        );
        let block_pos = BlockPos::new(10, 4, 12);
        world.set_block(block_pos, BlockState::new(block::STONE, 0));

        // 1a. Protected / cancelled PlayerInteractEvent block
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerDigging {
                status: 0,
                location: block_pos,
                face: 2,
            },
        );
        assert!(
            player.is_digging.load(Ordering::Relaxed),
            "START_DIGGING on cancelled/protected block must set is_digging=true"
        );
        for _ in 0..30 {
            handle_play_packet(&inner, &player, PlayServerbound::Animation);
        }
        assert_eq!(
            inner
                .anticheat
                .get_violations(uuid)
                .get(&CheckType::AutoClicker)
                .copied()
                .unwrap_or(0.0),
            0.0,
            "holding LMB on protected block must never trigger AutoClicker"
        );
        // Immediate attack after mining swing must NOT trigger NoSwing (on_arm_swing_digging ran!)
        inner.anticheat.reset_violations(uuid);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::UseEntity {
                target_entity_id: victim.entity_id,
                action: UseEntityAction::Attack,
            },
        );
        assert!(
            inner.anticheat.get_violations(uuid).is_empty(),
            "attack immediately after mining swing must satisfy NoSwing via on_arm_swing_digging: {:?}",
            inner.anticheat.get_violations(uuid)
        );

        // 1b. Adventure, Creative, and Survival instant-break (torch) START_DIGGING all set is_digging
        cancel_interact.store(false, Ordering::Relaxed);
        player.state.write().gamemode = GameMode::Adventure;
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerDigging {
                status: 0,
                location: block_pos,
                face: 2,
            },
        );
        assert!(player.is_digging.load(Ordering::Relaxed));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerDigging {
                status: 1,
                location: block_pos,
                face: 2,
            },
        );
        assert!(!player.is_digging.load(Ordering::Relaxed));

        player.state.write().gamemode = GameMode::Creative;
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerDigging {
                status: 0,
                location: block_pos,
                face: 2,
            },
        );
        assert!(player.is_digging.load(Ordering::Relaxed));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerDigging {
                status: 2,
                location: block_pos,
                face: 2,
            },
        );
        assert!(!player.is_digging.load(Ordering::Relaxed));

        player.state.write().gamemode = GameMode::Survival;
        world.set_block(block_pos, BlockState::new(block::TORCH, 5));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerDigging {
                status: 0,
                location: block_pos,
                face: 2,
            },
        );
        assert!(
            player.is_digging.load(Ordering::Relaxed),
            "instant-break START_DIGGING must set is_digging=true"
        );
        player.is_digging.store(false, Ordering::Relaxed);
        player.last_dig_swing_ms.store(0, Ordering::Relaxed);

        // 2. Combat C2: Melee attack resets gameplay `player.state.sprinting` without wiping
        //    anticheat sprint state (EntityAction remains source of truth).
        victim.reset_hurt_frames();
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::EntityAction {
                entity_id: player.entity_id,
                action: EntityActionKind::StartSprinting,
                action_parameter: 0,
            },
        );
        assert!(player.state.read().sprinting);
        handle_play_packet(&inner, &player, PlayServerbound::Animation);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::UseEntity {
                target_entity_id: victim.entity_id,
                action: UseEntityAction::Attack,
            },
        );
        assert!(!player.state.read().sprinting);
        // Moving at sprint speed right after attack without re-sending StartSprinting must NOT flag Speed
        inner.anticheat.reset_violations(uuid);
        let mut x = p_loc.x;
        for step in 0..8 {
            x += 0.28;
            let next_loc = Location::new(x, p_loc.y, p_loc.z, -90.0, 0.0, true);
            handle_play_packet(
                &inner,
                &player,
                PlayServerbound::PlayerPosition {
                    x: next_loc.x,
                    feet_y: next_loc.y,
                    z: next_loc.z,
                    on_ground: true,
                },
            );
            inner.tick_count.fetch_add(1, Ordering::Relaxed);
            if step == 0 {
                // Keep victim away from path
                victim.state.write().location = Location::new(25.5, 4.0, 25.5, 0.0, 0.0, true);
            }
        }
        assert_eq!(
            inner
                .anticheat
                .get_violations(uuid)
                .get(&CheckType::Speed)
                .copied()
                .unwrap_or(0.0),
            0.0,
            "melee attack must not force-clear anticheat sprinting and cause Speed false positives"
        );

        // 3. Combat H8: 1.8.9 Infinity Bow with 0 arrows, interactable blocks (CAKE, SIGN, etc.),
        //    and invulnerable/Creative players must NOT arm `using_item=true`!
        let inf_bow = ItemStack::new(261, 1, 0).with_enchants(&[(51, 1)]);
        player.state.write().inventory.set_held_slot(0);
        player.state.write().inventory.set_slot(HOTBAR_START, Some(inf_bow));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(
            player.active_item_use.lock().is_none(),
            "1.8.9 Infinity bow without arrows must NOT start ActiveItemUse or arm using_item"
        );

        // Right-clicking CAKE / FLOWER_POT / CAULDRON / DRAGON_EGG / STANDING_SIGN / WALL_SIGN
        // while holding a Golden Apple must NOT start eating or arm using_item.
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(322, 2, 0)));
        let cur_loc = player.state.read().location;
        let interact_pos = BlockPos::new(cur_loc.x.floor() as i32, 4, cur_loc.z.floor() as i32 + 2);
        for &bid in &[
            block::CAKE,
            block::FLOWER_POT,
            block::CAULDRON,
            block::DRAGON_EGG,
            block::STANDING_SIGN,
            block::WALL_SIGN,
        ] {
            world.set_block(interact_pos, BlockState::new(bid, 0));
            handle_play_packet(
                &inner,
                &player,
                PlayServerbound::PlayerBlockPlacement {
                    location: interact_pos,
                    face: 2,
                    held_item: None,
                    cursor_x: 8,
                    cursor_y: 8,
                    cursor_z: 8,
                },
            );
            assert!(
                player.active_item_use.lock().is_none(),
                "right-clicking interactable block {bid} must not arm item use"
            );
        }

        // Invulnerable player right-clicking Golden Apple must NOT arm anticheat using_item
        player.state.write().abilities.invulnerable = true;
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        inner.anticheat.reset_violations(uuid);
        for _ in 0..8 {
            handle_play_packet(&inner, &player, PlayServerbound::Player { on_ground: true });
            tokio::time::sleep(Duration::from_millis(55)).await;
        }
        assert_eq!(
            inner
                .anticheat
                .get_violations(uuid)
                .get(&CheckType::Speed)
                .copied()
                .unwrap_or(0.0),
            0.0,
            "invulnerable player must be exempt from arming anticheat using_item"
        );
        let _ = inner.clear_active_item_use(&player);
        player.state.write().abilities.invulnerable = false;

        // 4. Combat C7: Moving mob lag-comp (Silverfish moved recently -> expanded swept AABB)
        let att_loc = player.state.read().location;
        let mob_prev = Location::new(att_loc.x, att_loc.y, att_loc.z + 2.8, 0.0, 0.0, true);
        let mob_cur = Location::new(att_loc.x, att_loc.y, att_loc.z + 3.45, 0.0, 0.0, true);
        let mob_eid = handle.spawn_mob(&world_name, 60, mob_prev, None);
        handle.move_entity(&world_name, mob_eid, mob_cur, None);
        // Face +Z toward the Silverfish
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerLook {
                yaw: 0.0,
                pitch: 20.0,
                on_ground: true,
            },
        );
        inner.anticheat.reset_violations(uuid);
        handle_play_packet(&inner, &player, PlayServerbound::Animation);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::UseEntity {
                target_entity_id: mob_eid,
                action: UseEntityAction::Attack,
            },
        );
        assert_eq!(
            inner
                .anticheat
                .get_violations(uuid)
                .get(&CheckType::Reach)
                .copied()
                .unwrap_or(0.0),
            0.0,
            "moving Silverfish attacked via recent prev_loc + expansion must not false-flag Reach"
        );

        // 5. Mov H7: ChunkGraceBlockLookup returns false while chunk was queued < max(rtt+200, 250)ms,
        //    while `is_chunk_server_loaded` still returns `true` during client grace and `false`
        //    when the server chunk itself is genuinely unloaded.
        let test_cpos = ChunkPos::new(1, 1);
        world.set_block(BlockPos::new(20, 3, 20), BlockState::new(block::STONE, 0));
        player.state.write().loaded_chunks.insert(test_cpos);
        player.record_loaded_chunks_sent(&[test_cpos], 10_000);
        let unloaded_cpos = ChunkPos::new(50, 50);
        assert!(
            !world.is_chunk_loaded_or_empty(unloaded_cpos),
            "test precondition: chunk (50, 50) must be genuinely unloaded on server"
        );
        player.state.write().loaded_chunks.insert(unloaded_cpos);
        let base_lookup = SingleWorldBlockLookup::from_world_for_player(
            &inner.worlds,
            &world_name,
            Arc::clone(&world),
            &player,
        );
        let early_lookup = ChunkGraceBlockLookup {
            inner: base_lookup,
            world_name: &world_name,
            player: &player,
            now_ms: 10_200,
            grace_ms: 250,
        };
        assert!(
            !early_lookup.is_chunk_loaded(&world_name, BlockPos::new(20, 4, 20)),
            "chunk sent 200ms ago (< 250ms grace) must be treated as not yet loaded"
        );
        assert!(
            early_lookup.is_chunk_server_loaded(&world_name, BlockPos::new(20, 4, 20)),
            "server-loaded chunk inside client grace window must report is_chunk_server_loaded == true"
        );
        assert!(
            !early_lookup.is_chunk_loaded(&world_name, BlockPos::new(50 * 16 + 4, 4, 50 * 16 + 4)),
            "genuinely unloaded server chunk must report is_chunk_loaded == false"
        );
        assert!(
            !early_lookup.is_chunk_server_loaded(
                &world_name,
                BlockPos::new(50 * 16 + 4, 4, 50 * 16 + 4),
            ),
            "genuinely unloaded server chunk must report is_chunk_server_loaded == false"
        );
        player.state.write().loaded_chunks.remove(&unloaded_cpos);
        let late_lookup = ChunkGraceBlockLookup {
            inner: SingleWorldBlockLookup::from_world_for_player(
                &inner.worlds,
                &world_name,
                Arc::clone(&world),
                &player,
            ),
            world_name: &world_name,
            player: &player,
            now_ms: 10_260,
            grace_ms: 250,
        };
        assert!(
            late_lookup.is_chunk_loaded(&world_name, BlockPos::new(20, 4, 20)),
            "chunk sent 260ms ago (>= 250ms grace) must be treated as loaded"
        );
        assert!(
            late_lookup.is_chunk_server_loaded(&world_name, BlockPos::new(20, 4, 20)),
            "chunk past grace window must still report is_chunk_server_loaded == true"
        );

        // 6. Proto H1: KeepAlive RTT prefers socket-write timestamp over stale enqueue timestamp
        let stale_enqueue = Instant::now() - Duration::from_secs(2);
        player.pending_keep_alives.write().push_back((7777, stale_enqueue));
        player.record_keepalive_written(7777, Instant::now());
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::KeepAlive { keep_alive_id: 7777 },
        );
        assert!(
            player.state.read().ping < 200,
            "handle_keep_alive must use socket-write timestamp rather than stale enqueue timestamp (got {}ms)",
            player.state.read().ping
        );

        // 7. Mov C8: Cancelled wooden door click sends BlockChange for both halves and does not crash
        let door_lower = BlockPos::new(cur_loc.x.floor() as i32, 4, cur_loc.z.floor() as i32 - 2);
        let door_upper = door_lower.offset(Direction::Up);
        world.set_block(door_lower, BlockState::new(block::WOODEN_DOOR, 0));
        world.set_block(door_upper, BlockState::new(block::WOODEN_DOOR, 8));
        cancel_interact.store(true, Ordering::Relaxed);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: door_lower,
                face: 3,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        cancel_interact.store(false, Ordering::Relaxed);
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: door_lower,
                face: 3,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn same_world_respawn_resends_active_effects_after_respawn_packet() {
        use crate::server::ServerBuilder;
        use a05777mc_plugin::{EventPriority, ServerHandle};
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (actor, mut actor_rx) =
            insert_handler_test_player(&inner, "RespawnEffectUser", loc, GameMode::Survival);
        let actor_uuid = actor.profile.uuid;

        // Simulate a plugin (such as AuthPlugin) applying Blindness (15) inside PlayerRespawnEvent,
        // and also seed an already-expired effect (2) to verify only non-expired effects are resent.
        let inner_cb = Arc::clone(&inner);
        let handle_cb = Arc::clone(&handle);
        let actor_cb = Arc::clone(&actor);
        inner.events.register::<PlayerRespawnEvent, _>(
            "respawn-effect-resync-test",
            EventPriority::Normal,
            move |ev| {
                if ev.uuid == actor_uuid {
                    handle_cb.add_potion_effect(ev.uuid, 15, 0, 600);
                    let now_tick = inner_cb.current_tick();
                    actor_cb.effect_states.lock().insert(2, (1, now_tick));
                }
            },
        );

        let _ = drain_test_receiver(&mut actor_rx);
        actor.is_dead.store(true, Ordering::Release);
        actor.awaiting_client_respawn.store(true, Ordering::Release);

        handle_play_packet(
            &inner,
            &actor,
            PlayServerbound::ClientStatus {
                action: ClientStatusAction::PerformRespawn,
            },
        );

        let packets = drain_test_receiver(&mut actor_rx);
        let respawn_idx = packets
            .iter()
            .position(|pkt| matches!(pkt, PlayClientbound::Respawn { .. }))
            .expect("same-world PerformRespawn must emit PlayClientbound::Respawn");
        let post_respawn = &packets[respawn_idx + 1..];

        assert!(
            post_respawn.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::EntityEffect {
                    entity_id,
                    effect_id: 15,
                    amplifier: 0,
                    duration,
                    hide_particles: false,
                } if *entity_id == actor.entity_id && *duration > 0 && *duration <= 600
            )),
            "expected Blindness (15) EntityEffect after Respawn, post-respawn packets: {post_respawn:?}"
        );
        assert!(
            !post_respawn.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::EntityEffect { effect_id: 2, .. }
            )),
            "expired effect (2) must not be resent after Respawn, post-respawn packets: {post_respawn:?}"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn tab_complete_returns_empty_for_auth_locked_players() {
        use crate::server::ServerBuilder;
        use a05777mc_plugin::AuthApi;
        use a05777mc_types::ServerConfig;

        struct MockAuthApi {
            locked_uuid: uuid::Uuid,
        }

        impl AuthApi for MockAuthApi {
            fn is_authenticated(&self, uuid: uuid::Uuid) -> bool {
                uuid != self.locked_uuid
            }

            fn is_locked(&self, uuid: uuid::Uuid) -> bool {
                uuid == self.locked_uuid
            }

            fn is_registered(&self, _username: &str) -> bool {
                true
            }
        }

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (locked_player, mut locked_rx) =
            insert_handler_test_player(&inner, "LockedSpoofer", loc, GameMode::Survival);
        let (unlocked_player, mut unlocked_rx) =
            insert_handler_test_player(&inner, "AliceOnline", loc, GameMode::Survival);

        // Even if the locked player has OP privileges, tab completion must leak nothing.
        inner
            .permissions
            .grant_permission(locked_player.profile.uuid, "*");
        let auth_svc: Arc<dyn AuthApi> = Arc::new(MockAuthApi {
            locked_uuid: locked_player.profile.uuid,
        });
        inner.services.register(auth_svc);
        let _ = drain_test_receiver(&mut locked_rx);
        let _ = drain_test_receiver(&mut unlocked_rx);

        // 1. Locked player tab-completing a command prefix ("/") -> empty matches.
        handle_play_packet(
            &inner,
            &locked_player,
            PlayServerbound::TabComplete {
                text: "/".to_string(),
                looked_at_block: None,
            },
        );
        let pkts_cmd = drain_test_receiver(&mut locked_rx);
        assert!(
            matches!(
                pkts_cmd.as_slice(),
                [PlayClientbound::TabComplete { matches }] if matches.is_empty()
            ),
            "locked player command tab-complete must return empty matches, got {pkts_cmd:?}"
        );

        // 2. Locked player tab-completing player names ("") -> empty matches.
        handle_play_packet(
            &inner,
            &locked_player,
            PlayServerbound::TabComplete {
                text: "".to_string(),
                looked_at_block: None,
            },
        );
        let pkts_name = drain_test_receiver(&mut locked_rx);
        assert!(
            matches!(
                pkts_name.as_slice(),
                [PlayClientbound::TabComplete { matches }] if matches.is_empty()
            ),
            "locked player name tab-complete must return empty matches, got {pkts_name:?}"
        );

        // 3. Unlocked player tab-completing player names ("Ali") -> returns AliceOnline.
        handle_play_packet(
            &inner,
            &unlocked_player,
            PlayServerbound::TabComplete {
                text: "Ali".to_string(),
                looked_at_block: None,
            },
        );
        let pkts_unlocked = drain_test_receiver(&mut unlocked_rx);
        assert!(
            matches!(
                pkts_unlocked.as_slice(),
                [PlayClientbound::TabComplete { matches }]
                    if matches.iter().any(|m| m == "AliceOnline")
            ),
            "unlocked player name tab-complete must still work, got {pkts_unlocked:?}"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn client_tick_end_packet_reaches_anticheat_and_resets_post_packet_latch() {
        use crate::server::ServerBuilder;
        use a05777mc_anticheat::CheckType;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let inner = running.server_inner_for_test();

        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        world.set_block(BlockPos::new(0, 3, 0), BlockState::new(block::STONE, 0));

        // Control player (no ClientTickEnd between Move and ArmSwing -> PostPacket flags BadPackets)
        let (control, _ctrl_rx) =
            insert_handler_test_player(&inner, "PostCtrl", loc, GameMode::Survival);
        inner.anticheat.on_player_join(
            control.profile.uuid,
            &control.profile.name,
            &world_name,
            loc,
            GameMode::Survival,
        );
        inner.anticheat.set_player_protocol(control.profile.uuid, 47);
        // Wired player (receives PlayServerbound::ClientTickEnd between Move and ArmSwing -> 0 BadPackets)
        let (wired, mut wired_rx) =
            insert_handler_test_player(&inner, "PostWired", loc, GameMode::Survival);
        inner.anticheat.on_player_join(
            wired.profile.uuid,
            &wired.profile.name,
            &world_name,
            loc,
            GameMode::Survival,
        );
        inner.anticheat.set_player_protocol(wired.profile.uuid, 47);
        let _ = drain_test_receiver(&mut wired_rx);

        // Clear initial join exempt/teleport grace so BadPackets/PostPacket checks run cleanly.
        for t in 1..=70_u64 {
            inner.anticheat.tick_decay(t);
        }
        let lookup = SingleWorldBlockLookup::from_world(&inner.worlds, &world_name, Arc::clone(&world));

        let mut t = 1_000_u64;
        for step in 0..10_u64 {
            t += 50;
            let tick = 100 + step;
            let _ = inner
                .anticheat
                .check_movement(control.profile.uuid, &world_name, loc, &lookup, t, tick);
            let _ = inner.anticheat.on_arm_swing(control.profile.uuid, t + 1);

            let _ = inner
                .anticheat
                .check_movement(wired.profile.uuid, &world_name, loc, &lookup, t, tick);
            handle_play_packet(&inner, &wired, PlayServerbound::ClientTickEnd);
            let _ = inner.anticheat.on_arm_swing(wired.profile.uuid, t + 1);
        }

        let ctrl_bad_packets = inner
            .anticheat
            .get_violations(control.profile.uuid)
            .get(&CheckType::BadPackets)
            .copied()
            .unwrap_or(0.0);
        let wired_bad_packets = inner
            .anticheat
            .get_violations(wired.profile.uuid)
            .get(&CheckType::BadPackets)
            .copied()
            .unwrap_or(0.0);
        assert!(
            ctrl_bad_packets > 0.0,
            "control player sending ArmSwing 1ms after Move without ClientTickEnd should flag PostPacket BadPackets"
        );
        assert_eq!(
            wired_bad_packets, 0.0,
            "PlayServerbound::ClientTickEnd via handle_play_packet must call on_client_tick_end_at and reset PostPacket latch (got BadPackets VL {wired_bad_packets})"
        );

        // Smoke-check 1.21.4 protocol handling emits no outbound packets and no violations.
        inner.anticheat.set_player_protocol(wired.profile.uuid, 769);
        handle_play_packet(&inner, &wired, PlayServerbound::ClientTickEnd);
        assert!(
            drain_test_receiver(&mut wired_rx).is_empty(),
            "ClientTickEnd must not emit outbound packets"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn same_world_perform_respawn_arms_teleport_guard_and_refreshes_anticheat() {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let inner = running.server_inner_for_test();

        let world_name = inner.default_world_name.clone();
        let death_loc = Location::new(48.5, 4.0, 48.5, 45.0, 10.0, true);
        let (actor, mut actor_rx) =
            insert_handler_test_player(&inner, "RespawnGuard", death_loc, GameMode::Survival);
        let uuid = actor.profile.uuid;
        inner.anticheat.on_player_join(
            uuid,
            &actor.profile.name,
            &world_name,
            death_loc,
            GameMode::Survival,
        );
        inner.anticheat.set_player_protocol(uuid, 47);
        let _ = drain_test_receiver(&mut actor_rx);

        // Clear initial join pending teleport before triggering same-world respawn.
        for t in 1..=70_u64 {
            inner.anticheat.tick_decay(t);
        }
        assert!(
            !inner.anticheat.has_pending_teleport(uuid),
            "precondition: pending teleport must be cleared before respawn"
        );
        actor
            .pending_outbound_teleports
            .store(0, Ordering::Release);
        actor.is_dead.store(true, Ordering::Release);
        actor.awaiting_client_respawn.store(true, Ordering::Release);

        handle_play_packet(
            &inner,
            &actor,
            PlayServerbound::ClientStatus {
                action: ClientStatusAction::PerformRespawn,
            },
        );

        assert!(
            !actor.is_dead.load(Ordering::Acquire),
            "same-world PerformRespawn must clear is_dead after enqueuing respawn packets"
        );
        assert!(
            inner.anticheat.has_pending_teleport(uuid),
            "same-world PerformRespawn must refresh anticheat pending teleport after chunk sync"
        );
        // OutboundTeleportGuard dropped cleanly after `PlayerPositionAndLook` was enqueued, so
        // `pending_outbound_teleports` equals exactly 1 (the single queued PlayerPositionAndLook).
        assert_eq!(
            actor.pending_outbound_teleports.load(Ordering::Acquire),
            1,
            "OutboundTeleportGuard must release cleanly leaving only the queued PlayerPositionAndLook reservation"
        );
        let spawn_chunk = inner.default_world().spawn_location().chunk_pos();
        assert!(
            actor
                .loaded_chunk_sent_ms
                .read()
                .contains_key(&spawn_chunk),
            "same-world PerformRespawn must record fresh loaded_chunk_sent_ms for the respawn chunk"
        );
        let pkts = drain_test_receiver(&mut actor_rx);
        assert!(
            pkts.iter()
                .any(|p| matches!(p, PlayClientbound::Respawn { .. })),
            "same-world PerformRespawn must emit Respawn"
        );
        assert!(
            pkts.iter()
                .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })),
            "same-world PerformRespawn must emit PlayerPositionAndLook"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn wave4_cancelled_block_place_emits_tx_boundary_and_item_use_hooks() {
        use crate::server::{OutboundPacket, ServerBuilder};
        use a05777mc_anticheat::TxEvent;
        use a05777mc_plugin::{BlockPlaceEvent, EventPriority};
        use a05777mc_types::{BlockPos, BlockState, ItemStack, ServerConfig};

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        cfg.anticheat.auto_kick_enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let inner = running.server_inner_for_test();
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        // Prepare solid ground block at (4, 3, 4) and air above at (4, 4, 4).
        let support = BlockPos::new(4, 3, 4);
        let target = BlockPos::new(4, 4, 4);
        world.set_block(support, BlockState::new(1, 0));
        world.set_block(target, BlockState::AIR);

        // Register listener that cancels placement at `target`.
        inner.events.register::<BlockPlaceEvent, _>(
            "w4-cancel-place-test",
            EventPriority::Normal,
            move |ev| {
                if ev.pos == target {
                    ev.cancelled = true;
                }
            },
        );

        let loc = Location::new(2.5, 4.0, 4.5, -90.0, 20.0, true);
        let (player, mut rx) =
            insert_handler_test_player(&inner, "W4CancelPlacer", loc, GameMode::Survival);
        inner.anticheat.on_player_join(
            player.profile.uuid,
            &player.profile.name,
            &world_name,
            loc,
            GameMode::Survival,
        );
        inner.anticheat.set_player_protocol(player.profile.uuid, 47);
        for t in 1..=60 {
            inner.anticheat.tick_decay(t);
        }

        // Hold wool in hotbar slot 0 and try to place on top of (4, 3, 4) -> cancelled!
        let wool = ItemStack::new(35, 16, 14);
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(wool.clone()));
        while rx.try_recv().is_ok() {}

        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: support,
                face: 1, // Up -> target (4, 4, 4)
                held_item: Some(wool),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );

        let mut raw_pkts = Vec::new();
        while let Ok(p) = rx.try_recv() {
            raw_pkts.push(p);
        }
        let bc_idx = raw_pkts.iter().position(|p| {
            matches!(
                p,
                OutboundPacket::Play(inner_pkt)
                    if matches!(**inner_pkt, PlayClientbound::BlockChange { location, .. } if location == target)
            )
        });
        let tx_idx = raw_pkts.iter().position(|p| {
            matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(**ev, TxEvent::BlockChange { pos, .. } if pos == target)
            )
        });
        assert!(
            bc_idx.is_some() && tx_idx.is_some() && bc_idx.unwrap() < tx_idx.unwrap(),
            "cancelled block place must send BlockChange strictly BEFORE TxBoundary(TxEvent::BlockChange), got {raw_pkts:?}"
        );

        // Verify classify_item_use_kind covers SwordBlock, Bow, Shield, Consumable, and None.
        use a05777mc_anticheat::ItemUseKind;
        for sword_id in [267, 268, 272, 276, 283] {
            assert_eq!(
                classify_item_use_kind(Some(&ItemStack::new(sword_id, 1, 0)), true),
                ItemUseKind::SwordBlock
            );
        }
        assert_eq!(
            classify_item_use_kind(Some(&ItemStack::new(261, 1, 0)), true),
            ItemUseKind::Bow
        );
        assert_eq!(
            classify_item_use_kind(Some(&ItemStack::new(442, 1, 0)), true),
            ItemUseKind::Shield
        );
        assert_eq!(
            classify_item_use_kind(Some(&ItemStack::new(322, 1, 0)), true),
            ItemUseKind::Consumable
        );
        assert_eq!(
            classify_item_use_kind(Some(&ItemStack::new(276, 1, 0)), false),
            ItemUseKind::None
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn release_use_item_stamps_autoblock_while_held_item_change_does_not_and_zero_vl_cancel_skips_alert() {
        use crate::server::{OutboundPacket, ServerBuilder};
        use a05777mc_anticheat::{CheckType, CheckViolation, ViolationAction};
        use a05777mc_protocol::UseEntityAction;
        use a05777mc_types::ServerConfig;
        use std::sync::{Arc, Mutex as StdMutex};
        use uuid::Uuid;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.pvp = true;
        cfg.anticheat.enabled = true;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let world_name = inner.default_world_name.clone();
        let origin = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let victim_loc = Location::new(0.5, 4.0, 2.5, 180.0, 0.0, true);

        let (victim, _rx_victim) =
            insert_handler_test_player(&inner, "AbVictim", victim_loc, GameMode::Survival);
        let (swap_player, _rx_swap) =
            insert_handler_test_player(&inner, "AbSwapUser", origin, GameMode::Survival);
        let (cheat_player, _rx_cheat) =
            insert_handler_test_player(&inner, "AbCheatUser", origin, GameMode::Survival);
        let (staff_player, mut rx_staff) =
            insert_handler_test_player(&inner, "AbStaff", origin, GameMode::Survival);
        inner.permissions.add_op(staff_player.profile.uuid);
        inner.anticheat.set_alerts(staff_player.profile.uuid, true);
        while rx_staff.try_recv().is_ok() {}

        let sword = ItemStack::new(276, 1, 0);
        for p in [&swap_player, &cheat_player] {
            inner.anticheat.on_player_join(
                p.profile.uuid,
                &p.profile.name,
                &world_name,
                origin,
                GameMode::Survival,
            );
            inner.anticheat.set_player_protocol(p.profile.uuid, 47);
            let mut st = p.state.write();
            st.inventory.set_slot(HOTBAR_START, Some(sword.clone()));
            st.inventory.set_slot(HOTBAR_START + 1, Some(sword.clone()));
        }
        inner.anticheat.on_player_join(
            victim.profile.uuid,
            &victim.profile.name,
            &world_name,
            victim_loc,
            GameMode::Survival,
        );
        for t in 1..=60 {
            inner.anticheat.tick_decay(t);
        }

        let captured_details: Arc<StdMutex<Vec<(Uuid, String)>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let captured_clone = Arc::clone(&captured_details);
        inner
            .events
            .register::<a05777mc_plugin::AnticheatViolationEvent, _>(
                "autoblock-test",
                a05777mc_plugin::EventPriority::Monitor,
                move |ev| {
                    captured_clone
                        .lock()
                        .unwrap()
                        .push((ev.uuid, ev.detail.clone()));
                },
            );

        // 1. 1.8.9 sword block -> movement tick -> `HeldItemChange` -> `Animation` -> `UseEntity(Attack)`
        //    must NEVER trigger `AutoBlock-SameTick`!
        let mut next_slot: i16 = 1;
        for cycle in 0..6_u64 {
            inner.tick_count.store(100 + cycle * 2, Ordering::Relaxed);
            handle_play_packet(
                &inner,
                &swap_player,
                PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(-1, -1, -1),
                    face: -1,
                    held_item: Some(sword.clone()),
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_z: 0,
                },
            );
            tokio::time::sleep(Duration::from_millis(55)).await;
            inner.tick_count.store(101 + cycle * 2, Ordering::Relaxed);
            handle_play_packet(
                &inner,
                &swap_player,
                PlayServerbound::PlayerPositionAndLook {
                    x: origin.x,
                    feet_y: origin.y,
                    z: origin.z,
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: true,
                },
            );
            handle_play_packet(
                &inner,
                &swap_player,
                PlayServerbound::HeldItemChange { slot: next_slot },
            );
            next_slot = 1 - next_slot;
            handle_play_packet(&inner, &swap_player, PlayServerbound::Animation);
            handle_play_packet(
                &inner,
                &swap_player,
                PlayServerbound::UseEntity {
                    target_entity_id: victim.entity_id,
                    action: UseEntityAction::Attack,
                },
            );
            victim.state.write().health = 20.0;
        }
        assert!(
            captured_details
                .lock()
                .unwrap()
                .iter()
                .filter(|(u, _)| *u == swap_player.profile.uuid)
                .all(|(_, d)| !d.contains("AutoBlock-SameTick")),
            "HeldItemChange must NOT stamp release for AutoBlock-SameTick: {:?}",
            captured_details.lock().unwrap()
        );

        // 2. Explicit `PlayerDigging { status: 5 }` (`RELEASE_USE_ITEM`) -> same-tick Attack
        //    MUST stamp release via `on_release_use_item` and trigger `AutoBlock-SameTick`!
        for cycle in 0..6_u64 {
            inner.tick_count.store(200 + cycle * 2, Ordering::Relaxed);
            handle_play_packet(
                &inner,
                &cheat_player,
                PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(-1, -1, -1),
                    face: -1,
                    held_item: Some(sword.clone()),
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_z: 0,
                },
            );
            tokio::time::sleep(Duration::from_millis(55)).await;
            inner.tick_count.store(201 + cycle * 2, Ordering::Relaxed);
            handle_play_packet(
                &inner,
                &cheat_player,
                PlayServerbound::PlayerPositionAndLook {
                    x: origin.x,
                    feet_y: origin.y,
                    z: origin.z,
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: true,
                },
            );
            handle_play_packet(
                &inner,
                &cheat_player,
                PlayServerbound::PlayerDigging {
                    status: 5,
                    location: BlockPos::new(0, 0, 0),
                    face: 0,
                },
            );
            handle_play_packet(&inner, &cheat_player, PlayServerbound::Animation);
            handle_play_packet(
                &inner,
                &cheat_player,
                PlayServerbound::UseEntity {
                    target_entity_id: victim.entity_id,
                    action: UseEntityAction::Attack,
                },
            );
            victim.state.write().health = 20.0;
        }
        assert!(
            captured_details
                .lock()
                .unwrap()
                .iter()
                .any(|(u, d)| *u == cheat_player.profile.uuid && d.contains("AutoBlock-SameTick")),
            "PlayerDigging(status=5) must call on_release_use_item and trigger AutoBlock-SameTick: {:?}",
            captured_details.lock().unwrap()
        );

        // 3. Silent 0.0-VL cancel (`added_vl == 0.0`, e.g. FairReach hit #1) honors `outcome.cancelled`
        //    while sending ZERO staff alert chat messages.
        while rx_staff.try_recv().is_ok() {}
        let silent_cancel = CheckViolation {
            player_uuid: cheat_player.profile.uuid,
            player_name: cheat_player.profile.name.clone(),
            check: CheckType::Reach,
            vl: 0.0,
            added_vl: 0.0,
            max_vl: 20.0,
            detail: "FairReach silent hit #1".to_string(),
            action: ViolationAction::Cancel,
            cancelled: true,
            setback_to: None,
        };
        let outcome = process_violations(&inner, &cheat_player, vec![silent_cancel]);
        assert!(outcome.cancelled, "silent 0.0-VL cancel must honor outcome.cancelled");
        let mut staff_msgs = Vec::new();
        while let Ok(p) = rx_staff.try_recv() {
            if matches!(
                p,
                OutboundPacket::Play(ref inner_p)
                    if matches!(**inner_p, PlayClientbound::ChatMessage { .. })
            ) {
                staff_msgs.push(p);
            }
        }
        assert!(
            staff_msgs.is_empty(),
            "added_vl <= 0.0 violation must skip staff alert broadcast, got {staff_msgs:?}"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn buckets_rejected_in_adventure_mode_and_allowed_in_survival_and_creative() {
        use crate::server::{OutboundPacket, ServerBuilder};
        use a05777mc_plugin::{BlockBreakEvent, BlockPlaceEvent, EventPriority};
        use a05777mc_types::ServerConfig;
        use std::sync::atomic::AtomicUsize;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.level_type = "flat".to_string();
        cfg.anticheat.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let world = inner.default_world();

        let place_count = Arc::new(AtomicUsize::new(0));
        let place_count_cb = Arc::clone(&place_count);
        inner.events.register::<BlockPlaceEvent, _>(
            "adv_bucket_place_count",
            EventPriority::Normal,
            move |_| {
                place_count_cb.fetch_add(1, Ordering::Relaxed);
            },
        );
        let break_count = Arc::new(AtomicUsize::new(0));
        let break_count_cb = Arc::clone(&break_count);
        inner.events.register::<BlockBreakEvent, _>(
            "adv_bucket_break_count",
            EventPriority::Normal,
            move |_| {
                break_count_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        for x in 0..=12 {
            for z in 0..=12 {
                world.set_block(BlockPos::new(x, 3, z), BlockState::new(block::STONE, 0));
                world.set_block(BlockPos::new(x, 4, z), BlockState::AIR);
            }
        }

        let player_loc = Location::new(5.5, 4.0, 3.5, 0.0, 29.0, true);
        let (player, mut rx) =
            insert_handler_test_player(&inner, "AdvBucketTester", player_loc, GameMode::Adventure);
        while rx.try_recv().is_ok() {}

        let drain_play = |rx: &mut tokio::sync::mpsc::Receiver<OutboundPacket>| {
            let mut pkts = Vec::new();
            while let Ok(pkt) = rx.try_recv() {
                if let OutboundPacket::Play(inner_pkt) = pkt {
                    pkts.push(inner_pkt);
                }
            }
            pkts
        };

        // 1. Adventure mode: Water Bucket (326) placement rejected with revert BlockChange + SetSlot.
        let water_bucket = ItemStack::new(326, 1, 0);
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(water_bucket.clone()));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(5, 3, 5),
                face: 1,
                held_item: Some(water_bucket),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(5, 4, 5)), BlockState::AIR);
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(326)
        );
        assert_eq!(place_count.load(Ordering::Relaxed), 0);
        let pkts = drain_play(&mut rx);
        assert!(
            pkts.iter().any(|p| matches!(
                p.as_ref(),
                PlayClientbound::BlockChange { location, block_state }
                    if *location == BlockPos::new(5, 4, 5) && *block_state == BlockState::AIR
            )),
            "Adventure Water Bucket rejection must send revert BlockChange: {pkts:?}"
        );
        assert!(
            pkts.iter().any(|p| matches!(
                p.as_ref(),
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot == HOTBAR_START as i16 && it.item_id == 326
            )),
            "Adventure Water Bucket rejection must resync held slot: {pkts:?}"
        );

        // 2. Adventure mode: Lava Bucket (327) placement rejected with revert BlockChange + SetSlot.
        let lava_bucket = ItemStack::new(327, 1, 0);
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(lava_bucket.clone()));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(6, 3, 5),
                face: 1,
                held_item: Some(lava_bucket),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(6, 4, 5)), BlockState::AIR);
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(327)
        );
        assert_eq!(place_count.load(Ordering::Relaxed), 0);
        let pkts = drain_play(&mut rx);
        assert!(pkts.iter().any(|p| matches!(
            p.as_ref(),
            PlayClientbound::BlockChange { location, block_state }
                if *location == BlockPos::new(6, 4, 5) && *block_state == BlockState::AIR
        )));
        assert!(pkts.iter().any(|p| matches!(
            p.as_ref(),
            PlayClientbound::SetSlot { slot, item: Some(it), .. }
                if *slot == HOTBAR_START as i16 && it.item_id == 327
        )));

        // 3. Adventure mode: Empty Bucket (325) block-scoop AND air-scoop rejected with revert BlockChange + SetSlot.
        let water_src = BlockState::new(block::WATER, 0);
        world.set_block(BlockPos::new(5, 4, 5), water_src);
        let empty_bucket = ItemStack::new(325, 1, 0);
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(empty_bucket.clone()));
        // 3a. Block-face scoop (`adj == (5, 4, 5)`).
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(5, 3, 5),
                face: 1,
                held_item: Some(empty_bucket.clone()),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(5, 4, 5)), water_src);
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(325)
        );
        assert_eq!(break_count.load(Ordering::Relaxed), 0);
        let pkts = drain_play(&mut rx);
        assert!(
            pkts.iter().any(|p| matches!(
                p.as_ref(),
                PlayClientbound::BlockChange { location, block_state }
                    if *location == BlockPos::new(5, 4, 5) && *block_state == water_src
            )),
            "Adventure Empty Bucket block-scoop rejection must send revert BlockChange: {pkts:?}"
        );
        assert!(pkts.iter().any(|p| matches!(
            p.as_ref(),
            PlayClientbound::SetSlot { slot, item: Some(it), .. }
                if *slot == HOTBAR_START as i16 && it.item_id == 325
        )));

        // 3b. Air raycast scoop (`face == -1`, looking directly at `(5, 4, 5)`).
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(empty_bucket.clone()),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(5, 4, 5)), water_src);
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(325)
        );
        assert_eq!(break_count.load(Ordering::Relaxed), 0);
        let pkts = drain_play(&mut rx);
        assert!(
            pkts.iter().any(|p| matches!(
                p.as_ref(),
                PlayClientbound::BlockChange { location, block_state }
                    if *location == BlockPos::new(5, 4, 5) && *block_state == water_src
            )),
            "Adventure Empty Bucket air-scoop rejection must send revert BlockChange: {pkts:?}"
        );
        assert!(pkts.iter().any(|p| matches!(
            p.as_ref(),
            PlayClientbound::SetSlot { slot, item: Some(it), .. }
                if *slot == HOTBAR_START as i16 && it.item_id == 325
        )));

        // 4. Survival mode: Water Bucket places + converts 326 -> 325, Empty Bucket scoops + converts 325 -> 326.
        player.state.write().gamemode = GameMode::Survival;
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(326, 1, 0)));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(7, 3, 5),
                face: 1,
                held_item: Some(ItemStack::new(326, 1, 0)),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(7, 4, 5)), water_src);
        assert!(place_count.load(Ordering::Relaxed) > 0);
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(325)
        );
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(7, 3, 5),
                face: 1,
                held_item: Some(empty_bucket.clone()),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(7, 4, 5)), BlockState::AIR);
        assert!(break_count.load(Ordering::Relaxed) > 0);
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(326)
        );

        // 5. Creative mode: Lava Bucket places (preserving 327), Empty Bucket scoops (preserving 325).
        player.state.write().gamemode = GameMode::Creative;
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(327, 1, 0)));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(8, 3, 5),
                face: 1,
                held_item: Some(ItemStack::new(327, 1, 0)),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(
            world.get_block(BlockPos::new(8, 4, 5)),
            BlockState::new(block::LAVA, 0)
        );
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(327)
        );
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(empty_bucket.clone()));
        handle_play_packet(
            &inner,
            &player,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(8, 3, 5),
                face: 1,
                held_item: Some(empty_bucket),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(8, 4, 5)), BlockState::AIR);
        assert_eq!(
            player
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|i| i.item_id),
            Some(325)
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn zero_damage_melee_restores_hurt_frames_on_cancel_and_blocks_concurrent_double_hit() {
        use crate::server::{OutboundPacket, ServerBuilder};
        use a05777mc_plugin::{EventPriority, PlayerDamageEvent};
        use a05777mc_protocol::UseEntityAction;
        use a05777mc_types::ServerConfig;
        use std::sync::atomic::AtomicBool;
        use std::sync::{mpsc, Mutex as StdMutex};
        use uuid::Uuid;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.pvp = true;
        cfg.anticheat.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();

        let (victim, mut rx_victim) = insert_handler_test_player(
            &inner,
            "BoxVictim",
            Location::new(0.5, 4.0, 2.5, 180.0, 0.0, true),
            GameMode::Survival,
        );
        let (atk1, _rx_atk1) = insert_handler_test_player(
            &inner,
            "BoxAttacker1",
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        let (atk2, _rx_atk2) = insert_handler_test_player(
            &inner,
            "BoxAttacker2",
            Location::new(1.2, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        victim.zero_damage_melee.store(true, Ordering::Relaxed);
        victim.max_no_damage_ticks.store(20, Ordering::Relaxed);

        let cancel_ev = Arc::new(AtomicBool::new(true));
        let cancel_ev_cb = Arc::clone(&cancel_ev);
        let seen_attackers: Arc<StdMutex<Vec<Option<Uuid>>>> = Arc::new(StdMutex::new(Vec::new()));
        let seen_attackers_cb = Arc::clone(&seen_attackers);
        let seen_hrt_inside_ev: Arc<StdMutex<Vec<(u8, f32)>>> = Arc::new(StdMutex::new(Vec::new()));
        let seen_hrt_inside_ev_cb = Arc::clone(&seen_hrt_inside_ev);
        let victim_for_cb = Arc::clone(&victim);

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (atk2_done_tx, atk2_done_rx) = mpsc::channel::<()>();
        let pause_for_race = Arc::new(AtomicBool::new(false));
        let pause_for_race_cb = Arc::clone(&pause_for_race);
        let entered_tx_cb = Arc::new(StdMutex::new(Some(entered_tx)));
        let atk2_done_rx_cb = Arc::new(StdMutex::new(atk2_done_rx));

        inner.events.register::<PlayerDamageEvent, _>(
            "boxing_toctou_test",
            EventPriority::Normal,
            move |ev| {
                seen_attackers_cb.lock().unwrap().push(ev.attacker);
                {
                    let hurt = victim_for_cb.hurt_state.lock();
                    seen_hrt_inside_ev_cb
                        .lock()
                        .unwrap()
                        .push((hurt.hurt_resistant_ticks, hurt.last_damage));
                }
                if cancel_ev_cb.load(Ordering::Relaxed) {
                    ev.cancelled = true;
                    return;
                }
                if pause_for_race_cb.swap(false, Ordering::AcqRel) {
                    if let Some(tx) = entered_tx_cb.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = atk2_done_rx_cb
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5));
                }
            },
        );

        let attack_pkt = || PlayServerbound::UseEntity {
            target_entity_id: victim.entity_id,
            action: UseEntityAction::Attack,
        };

        // 1. Cancelled `PlayerDamageEvent`: hurt frame is claimed BEFORE event fires, then cleanly
        //    restored to `(prev_hrt, prev_last_damage)` on cancel!
        {
            let mut hurt = victim.hurt_state.lock();
            hurt.hurt_resistant_ticks = 6;
            hurt.last_damage = 3.5;
        }
        handle_play_packet(&inner, &atk1, attack_pkt());
        assert_eq!(*seen_attackers.lock().unwrap(), vec![Some(atk1.profile.uuid)]);
        assert_eq!(
            *seen_hrt_inside_ev.lock().unwrap(),
            vec![(20, 0.0)],
            "hurt_resistant_ticks must already be atomically claimed BEFORE PlayerDamageEvent fires"
        );
        {
            let hurt = victim.hurt_state.lock();
            assert_eq!(
                hurt.hurt_resistant_ticks, 6,
                "cancelled PlayerDamageEvent must restore previous hurt_resistant_ticks"
            );
            assert_eq!(
                hurt.last_damage, 3.5,
                "cancelled PlayerDamageEvent must restore previous last_damage"
            );
        }

        // 2. Concurrent 2v2 Boxing double-hit race: while `atk1` is inside `PlayerDamageEvent`,
        //    `atk2` attacks on another OS thread and MUST be rejected immediately before firing
        //    a second `PlayerDamageEvent`!
        victim.reset_hurt_frames();
        seen_attackers.lock().unwrap().clear();
        seen_hrt_inside_ev.lock().unwrap().clear();
        while rx_victim.try_recv().is_ok() {}
        cancel_ev.store(false, Ordering::Relaxed);
        pause_for_race.store(true, Ordering::Release);

        let inner_t = Arc::clone(&inner);
        let atk2_t = Arc::clone(&atk2);
        let victim_eid = victim.entity_id;
        let race_thread = std::thread::spawn(move || {
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("atk1 must enter PlayerDamageEvent");
            handle_play_packet(
                &inner_t,
                &atk2_t,
                PlayServerbound::UseEntity {
                    target_entity_id: victim_eid,
                    action: UseEntityAction::Attack,
                },
            );
            let _ = atk2_done_tx.send(());
        });

        handle_play_packet(&inner, &atk1, attack_pkt());
        race_thread.join().expect("race thread join");

        assert_eq!(
            *seen_attackers.lock().unwrap(),
            vec![Some(atk1.profile.uuid)],
            "concurrent 2nd Boxing attacker must be rejected BEFORE firing PlayerDamageEvent"
        );
        assert_eq!(victim.hurt_state.lock().hurt_resistant_ticks, 20);
        assert_eq!(victim.state.read().health, 20.0);

        let mut status2_count = 0usize;
        let mut codec = a05777mc_protocol::PacketCodec::new();
        if victim.compression_threshold >= 0 {
            codec.set_compression(victim.compression_threshold);
        }
        while let Ok(pkt) = rx_victim.try_recv() {
            match pkt {
                OutboundPacket::Play(inner_pkt) => {
                    if matches!(
                        inner_pkt.as_ref(),
                        PlayClientbound::EntityStatus { entity_id, status: 2 }
                            if *entity_id == victim.entity_id
                    ) {
                        status2_count += 1;
                    }
                }
                OutboundPacket::PreFramed(frame)
                | OutboundPacket::PreFramedLowPriority(frame) => {
                    let mut buf = bytes::BytesMut::from(&frame[..]);
                    while let Ok(Some((pkt_id, payload))) = codec.try_decode_frame(&mut buf) {
                        let mut reader = a05777mc_protocol::PacketReader::new(&payload);
                        if let Ok(PlayClientbound::EntityStatus {
                            entity_id,
                            status: 2,
                        }) = <PlayClientbound as a05777mc_protocol::PacketDecode>::decode(
                            pkt_id,
                            &mut reader,
                        ) {
                            if entity_id == victim.entity_id {
                                status2_count += 1;
                            }
                        }
                    }
                }
                OutboundPacket::TxBoundary(_) => {}
            }
        }
        assert_eq!(
            status2_count, 1,
            "concurrent 2v2 Boxing double-hit must broadcast EntityStatus(2) exactly once"
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn throwable_snowball_and_egg_respect_gamemode_and_interact_cancel() {
        use crate::entities::{ITEM_EGG, ITEM_SNOWBALL};
        use crate::server::ServerBuilder;
        use a05777mc_plugin::EventPriority;
        use a05777mc_protocol::packets::play::clientbound::object_type;
        use a05777mc_types::ServerConfig;
        use std::sync::atomic::AtomicBool;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.level_type = "flat".to_string();
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap();
        let inner = server.server_inner_for_test();

        let block_interact = Arc::new(AtomicBool::new(false));
        let block_cb = Arc::clone(&block_interact);
        inner.events.register::<PlayerInteractEvent, _>(
            "throwable_cancel_gate",
            EventPriority::Normal,
            move |ev| {
                if block_cb.load(Ordering::Relaxed) {
                    ev.cancelled = true;
                }
            },
        );

        let origin = Location::new(4.5, 4.0, 4.5, 0.0, 0.0, true);
        let (surv, mut rx_surv) =
            insert_handler_test_player(&inner, "SnowThrower", origin, GameMode::Survival);
        let (creat, mut rx_creat) =
            insert_handler_test_player(&inner, "EggCreative", origin, GameMode::Creative);
        let (adv, mut rx_adv) =
            insert_handler_test_player(&inner, "AdvCage", origin, GameMode::Adventure);
        let _ = drain_test_receiver(&mut rx_surv);
        let _ = drain_test_receiver(&mut rx_creat);
        let _ = drain_test_receiver(&mut rx_adv);

        // 1. Survival right-clicking Snowball (332) consumes 1, spawns SpawnObject(61, data=0) + sound.
        let snowballs = ItemStack::new(ITEM_SNOWBALL, 3, 0);
        surv.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(snowballs.clone()));
        handle_play_packet(
            &inner,
            &surv,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(snowballs),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(inner.throwables.len(), 1);
        assert_eq!(
            surv.state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|s| s.count),
            Some(2),
            "Survival throw must consume 1 snowball"
        );
        let surv_pkts = drain_test_receiver(&mut rx_surv);
        assert!(
            surv_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::SpawnObject {
                    kind: object_type::SNOWBALL,
                    data: 0,
                    ..
                }
            )),
            "must broadcast SpawnObject(kind=61, data=0): {surv_pkts:?}"
        );
        assert!(
            surv_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::EntityVelocity {
                    velocity_z,
                    ..
                } if *velocity_z > 0
            )),
            "must emit non-zero initial EntityVelocity for 1.8.9 SpawnObject(data=0): {surv_pkts:?}"
        );
        assert!(
            surv_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "random.bow"
            )),
            "must broadcast random.bow sound: {surv_pkts:?}"
        );
        assert!(
            surv.active_item_use.lock().is_none(),
            "throwing snowball must never arm continuous using_item"
        );

        // 2. Creative right-clicking Egg (344) spawns SpawnObject(62, data=0) without consuming count.
        let eggs = ItemStack::new(ITEM_EGG, 5, 0);
        creat
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(eggs.clone()));
        handle_play_packet(
            &inner,
            &creat,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(eggs),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(inner.throwables.len(), 2);
        assert_eq!(
            creat
                .state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|s| s.count),
            Some(5),
            "Creative throw must leave item count intact"
        );
        let creat_pkts = drain_test_receiver(&mut rx_creat);
        assert!(
            creat_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::SpawnObject {
                    kind: object_type::EGG,
                    data: 0,
                    ..
                }
            )),
            "must broadcast SpawnObject(kind=62, data=0): {creat_pkts:?}"
        );

        // 3. Cancelled PlayerInteractEvent blocks throwing and preserves item count.
        block_interact.store(true, Ordering::Relaxed);
        let held_now = surv.state.read().inventory.held_item().clone();
        handle_play_packet(
            &inner,
            &surv,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: held_now,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(
            inner.throwables.len(),
            2,
            "cancelled PlayerInteractEvent must block throwing"
        );
        assert_eq!(
            surv.state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|s| s.count),
            Some(2)
        );
        block_interact.store(false, Ordering::Relaxed);

        // 4. Adventure player (e.g. SkyWars waiting cage / lobby) cannot throw and gets slot resync.
        let adv_snow = ItemStack::new(ITEM_SNOWBALL, 4, 0);
        adv.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(adv_snow.clone()));
        handle_play_packet(
            &inner,
            &adv,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(adv_snow),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(
            inner.throwables.len(),
            2,
            "Adventure player must not spawn throwables"
        );
        assert_eq!(
            adv.state
                .read()
                .inventory
                .get_slot(HOTBAR_START)
                .as_ref()
                .map(|s| s.count),
            Some(4)
        );
        let adv_pkts = drain_test_receiver(&mut rx_adv);
        assert!(adv_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::SetSlot {
                window_id: 0,
                slot,
                item: Some(it),
            } if *slot == HOTBAR_START as i16 && it.item_id == ITEM_SNOWBALL && it.count == 4
        )));
    }

    fn insert_handler_test_player_with_protocol(
        inner: &Arc<ServerInner>,
        name: &str,
        loc: Location,
        gamemode: GameMode,
        protocol_version: i32,
        version_name: &str,
    ) -> (
        Arc<ConnectedPlayer>,
        tokio::sync::mpsc::Receiver<crate::server::OutboundPacket>,
    ) {
        use a05777mc_types::GameProfile;
        use a05777mc_world::PlayerState;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        let profile = GameProfile::offline(name);
        let eid = inner.entity_ids.allocate();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut state = PlayerState::new(eid, profile.clone(), loc, gamemode, addr);
        for cpos in chunks_in_radius(loc.chunk_pos(), state.view_distance as i32) {
            state.loaded_chunks.insert(cpos);
        }
        let default_world = inner.default_world_name.clone();
        let (player, rx) = ConnectedPlayer::new(
            eid,
            profile.clone(),
            protocol_version,
            version_name.to_string(),
            default_world.clone(),
            state,
        );
        player.sent_tab_players.lock().insert(profile.uuid);
        let arc = Arc::new(player);
        let my_chunk = loc.chunk_pos();
        for other in inner.all_players() {
            arc.sent_tab_players.lock().insert(other.profile.uuid);
            other.sent_tab_players.lock().insert(profile.uuid);
            if *other.world.read() == default_world {
                let other_chunk = other.state.read().location.chunk_pos();
                if arc.state.read().loaded_chunks.contains(&other_chunk) {
                    ServerInner::track_player_link(&arc, &other);
                }
                if other.state.read().loaded_chunks.contains(&my_chunk) {
                    ServerInner::track_player_link(&other, &arc);
                }
            }
        }
        inner.register_online_player(Arc::clone(&arc), profile.name.to_ascii_lowercase());
        (arc, rx)
    }

    #[tokio::test]
    async fn hotbar_right_click_armor_equip_and_swap_multiversion() {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server");
        let inner = server.server_inner_for_test();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let stone_pos = BlockPos::new(1, 4, 0);
        let chest_pos = BlockPos::new(0, 4, 1);
        inner
            .default_world()
            .set_block(stone_pos, BlockState::new(block::STONE, 0));
        inner
            .default_world()
            .set_block(chest_pos, BlockState::new(block::CHEST, 0));

        let (viewer, mut rx_viewer) =
            insert_handler_test_player(&inner, "ArmorViewer", loc, GameMode::Survival);
        let (p189, mut rx_189) = insert_handler_test_player_with_protocol(
            &inner,
            "Armor189",
            loc,
            GameMode::Survival,
            47,
            "1.8.9",
        );
        let (p1204, mut rx_1204) = insert_handler_test_player_with_protocol(
            &inner,
            "Armor1204",
            loc,
            GameMode::Survival,
            765,
            "1.20.4",
        );
        let (p1214, mut rx_1214) = insert_handler_test_player_with_protocol(
            &inner,
            "Armor1214",
            loc,
            GameMode::Survival,
            769,
            "1.21.4",
        );
        let (p2641, mut rx_2641) = insert_handler_test_player_with_protocol(
            &inner,
            "Armor2641",
            loc,
            GameMode::Survival,
            779,
            "26.4.1",
        );
        let (adv, mut rx_adv) =
            insert_handler_test_player(&inner, "ArmorAdv", loc, GameMode::Adventure);
        let (soft_spec, mut rx_soft) =
            insert_handler_test_player(&inner, "ArmorSoftSpec", loc, GameMode::Adventure);
        soft_spec.state.write().abilities.allow_flying = true;
        soft_spec.invisible.store(true, Ordering::Relaxed);
        let _ = viewer;
        let _ = drain_test_receiver(&mut rx_viewer);

        // 1. 1.8.9 right-click air with empty chestplate slot -> equips Iron Chestplate (307) into slot 6.
        let iron_chest = ItemStack::new(307, 1, 0);
        p189.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(iron_chest.clone()));
        handle_play_packet(
            &inner,
            &p189,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(iron_chest.clone()),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(p189.state.read().inventory.get_slot(HOTBAR_START), &None);
        assert_eq!(
            p189.state.read().inventory.get_slot(6),
            &Some(iron_chest.clone())
        );
        let pkts_189 = drain_test_receiver(&mut rx_189);
        assert!(pkts_189.iter().any(|p| matches!(
            p,
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 6,
                item: Some(it),
            } if it.item_id == 307
        )));
        let viewer_pkts = drain_test_receiver(&mut rx_viewer);
        assert!(
            viewer_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::EntityEquipment {
                    entity_id,
                    slot: 3,
                    item: Some(it),
                } if *entity_id == p189.entity_id && it.item_id == 307
            )),
            "chestplate equip must broadcast EntityEquipment(slot=3): {viewer_pkts:?}"
        );

        // 2. 1.8.9 right-click non-interactable block with occupied armor slot -> NO swap (< 762), resyncs both slots!
        let dia_chest = ItemStack::new(311, 1, 0);
        p189.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(dia_chest.clone()));
        handle_play_packet(
            &inner,
            &p189,
            PlayServerbound::PlayerBlockPlacement {
                location: stone_pos,
                face: 1,
                held_item: Some(dia_chest.clone()),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(
            p189.state.read().inventory.get_slot(HOTBAR_START),
            &Some(dia_chest.clone())
        );
        assert_eq!(
            p189.state.read().inventory.get_slot(6),
            &Some(iron_chest.clone())
        );
        let pkts_189_occ = drain_test_receiver(&mut rx_189);
        assert!(pkts_189_occ.iter().any(|p| matches!(
            p,
            PlayClientbound::SetSlot { window_id: 0, slot, item: Some(it) }
                if *slot == HOTBAR_START as i16 && it.item_id == 311
        )));
        assert!(pkts_189_occ.iter().any(|p| matches!(
            p,
            PlayClientbound::SetSlot { window_id: 0, slot: 6, item: Some(it) } if it.item_id == 307
        )));

        // 3. 1.20.4 (765), 1.21.4 (769), and 26.4.1 (779) swap occupied armor cleanly on air AND stone clicks!
        for (idx, (p, rx)) in [
            (&p1204, &mut rx_1204),
            (&p1214, &mut rx_1214),
            (&p2641, &mut rx_2641),
        ]
        .into_iter()
        .enumerate()
        {
            p.state
                .write()
                .inventory
                .set_slot(6, Some(iron_chest.clone()));
            p.state
                .write()
                .inventory
                .set_slot(HOTBAR_START, Some(dia_chest.clone()));
            let _ = drain_test_receiver(rx);
            let _ = drain_test_receiver(&mut rx_viewer);
            let (loc_click, face_click) = if idx % 2 == 0 {
                (BlockPos::new(-1, -1, -1), -1)
            } else {
                (stone_pos, 1)
            };
            handle_play_packet(
                &inner,
                p,
                PlayServerbound::PlayerBlockPlacement {
                    location: loc_click,
                    face: face_click,
                    held_item: Some(dia_chest.clone()),
                    cursor_x: 8,
                    cursor_y: 16,
                    cursor_z: 8,
                },
            );
            assert_eq!(
                p.state.read().inventory.get_slot(6),
                &Some(dia_chest.clone()),
                "protocol {} must swap Diamond Chestplate into slot 6",
                p.protocol_version
            );
            assert_eq!(
                p.state.read().inventory.get_slot(HOTBAR_START),
                &Some(iron_chest.clone()),
                "protocol {} must swap Iron Chestplate back into hotbar",
                p.protocol_version
            );
            let v_pkts = drain_test_receiver(&mut rx_viewer);
            assert!(v_pkts.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::EntityEquipment {
                    entity_id,
                    slot: 3,
                    item: Some(it),
                } if *entity_id == p.entity_id && it.item_id == 311
            )));
        }

        // 4. Right-clicking interactable block (Chest) while not sneaking must NOT equip armor.
        let helm = ItemStack::new(310, 1, 0);
        p1214
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(helm.clone()));
        handle_play_packet(
            &inner,
            &p1214,
            PlayServerbound::PlayerBlockPlacement {
                location: chest_pos,
                face: 1,
                held_item: Some(helm.clone()),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(
            p1214.state.read().inventory.get_slot(5),
            &None,
            "clicking interactable chest must not equip held helmet"
        );

        // 5. Adventure & soft spectator cannot equip armor and receive SetSlot resync for both slots.
        for (p, rx) in [(&adv, &mut rx_adv), (&soft_spec, &mut rx_soft)] {
            p.state
                .write()
                .inventory
                .set_slot(HOTBAR_START, Some(helm.clone()));
            let _ = drain_test_receiver(rx);
            handle_play_packet(
                &inner,
                p,
                PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(-1, -1, -1),
                    face: -1,
                    held_item: Some(helm.clone()),
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_z: 0,
                },
            );
            assert_eq!(p.state.read().inventory.get_slot(5), &None);
            assert_eq!(
                p.state.read().inventory.get_slot(HOTBAR_START),
                &Some(helm.clone())
            );
            let pkts = drain_test_receiver(rx);
            assert!(pkts.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::SetSlot { window_id: 0, slot: 5, item: None }
            )));
            assert!(pkts.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::SetSlot { window_id: 0, slot, item: Some(it) }
                    if *slot == HOTBAR_START as i16 && it.item_id == 310
            )));
        }
    }

    #[tokio::test]
    async fn player_2x2_and_crafting_table_3x3_full_workflows_and_grid_return() {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server");
        let inner = server.server_inner_for_test();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let table_pos = BlockPos::new(1, 4, 0);
        inner
            .default_world()
            .set_block(table_pos, BlockState::new(block::CRAFTING_TABLE, 0));

        let (p, mut rx) =
            insert_handler_test_player(&inner, "Crafter", loc, GameMode::Survival);
        let _ = drain_test_receiver(&mut rx);

        // --- Part A: 2×2 Player Inventory Crafting (Logs -> Planks -> Sticks + CloseWindow return) ---
        // Give 2 Oak Logs in slot 9, pick up onto cursor, place into 2×2 slot 1.
        p.state
            .write()
            .inventory
            .set_slot(9, Some(ItemStack::new(17, 2, 0)));
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 9,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: None,
            },
        );
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 1,
                button: 0,
                action_number: 2,
                mode: 0,
                clicked_item: None,
            },
        );
        assert_eq!(
            p.state.read().inventory.get_slot(0),
            &Some(ItemStack::new(5, 4, 0)),
            "placing Oak Logs into 2×2 slot 1 must populate slot 0 with 4 Oak Planks"
        );
        let pkts_log = drain_test_receiver(&mut rx);
        assert!(pkts_log.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 0,
                item: Some(it),
            } if it.item_id == 5 && it.count == 4
        )));

        // Shift-click output slot 0 -> crafts both logs into 8 Oak Planks into hotbar/inv!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 0,
                button: 0,
                action_number: 3,
                mode: 1,
                clicked_item: None,
            },
        );
        assert_eq!(p.state.read().inventory.get_slot(1), &None);
        assert_eq!(p.state.read().inventory.get_slot(0), &None);
        assert_eq!(
            p.state.read().inventory.get_slot(HOTBAR_START),
            &Some(ItemStack::new(5, 8, 0))
        );

        // Place 2 vertical planks in slots 1 & 3 (right-click 1 each) -> 4 Sticks, then test CloseWindow return!
        // Pick up 8 planks from hotbar slot 36.
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: HOTBAR_START as i16,
                button: 0,
                action_number: 4,
                mode: 0,
                clicked_item: None,
            },
        );
        // Right-click 1 plank into slot 1, 1 plank into slot 3.
        for (act, sl) in [(5, 1i16), (6, 3i16)] {
            handle_play_packet(
                &inner,
                &p,
                PlayServerbound::ClickWindow {
                    window_id: 0,
                    slot: sl,
                    button: 1,
                    action_number: act,
                    mode: 0,
                    clicked_item: None,
                },
            );
        }
        assert_eq!(
            p.state.read().inventory.get_slot(0),
            &Some(ItemStack::new(280, 4, 0)),
            "2 vertical planks must preview 4 sticks in slot 0"
        );
        // Clicking slot 0 while holding planks on cursor MUST NOT place planks into slot 0 or craft!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 0,
                button: 0,
                action_number: 7,
                mode: 0,
                clicked_item: None,
            },
        );
        assert_eq!(
            p.state.read().inventory.get_slot(0),
            &Some(ItemStack::new(280, 4, 0))
        );
        // Put remaining 6 planks back into slot 9, then take 4 sticks from slot 0 onto cursor!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 9,
                button: 0,
                action_number: 8,
                mode: 0,
                clicked_item: None,
            },
        );
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 0,
                button: 0,
                action_number: 9,
                mode: 0,
                clicked_item: None,
            },
        );
        assert_eq!(*p.cursor_item.lock(), Some(ItemStack::new(280, 4, 0)));
        assert_eq!(p.state.read().inventory.get_slot(1), &None);
        assert_eq!(p.state.read().inventory.get_slot(3), &None);
        assert_eq!(p.state.read().inventory.get_slot(0), &None);

        // Place 6 planks in slot 1 and close window 0 -> planks + cursor sticks returned, slots 0..=4 empty!
        p.state
            .write()
            .inventory
            .set_slot(1, Some(ItemStack::new(5, 6, 0)));
        p.state.write().inventory.set_slot(9, None);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow { window_id: 0 },
        );
        for idx in 0..=4 {
            assert_eq!(p.state.read().inventory.get_slot(idx), &None);
        }
        let total_planks: i32 = (9..45)
            .filter_map(|i| p.state.read().inventory.get_slot(i).clone())
            .filter(|it| it.item_id == 5)
            .map(|it| i32::from(it.count))
            .sum();
        let total_sticks: i32 = (9..45)
            .filter_map(|i| p.state.read().inventory.get_slot(i).clone())
            .filter(|it| it.item_id == 280)
            .map(|it| i32::from(it.count))
            .sum();
        assert_eq!(total_planks, 6, "CloseWindow(0) must return crafting grid planks");
        assert_eq!(total_sticks, 4, "CloseWindow(0) must return cursor sticks");

        // --- Part B: 3×3 CRAFTING_TABLE (58) Open, Diamond Sword, Golden Apple, Grid Return ---
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::PlayerBlockPlacement {
                location: table_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        let open_pkts = drain_test_receiver(&mut rx);
        assert!(open_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::OpenWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                window_type,
                slot_count: 0,
                ..
            } if window_type == "minecraft:crafting_table"
        )));
        assert!(open_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowItems {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slots,
            } if slots.len() == 46
        )));

        // Load 2 Diamonds into slot 10 (inv 9) and craft Diamond Sword (276) in grid slots 2, 5, 8!
        p.state
            .write()
            .inventory
            .set_slot(9, Some(ItemStack::new(264, 2, 0)));
        p.state
            .write()
            .inventory
            .set_slot(10, Some(ItemStack::new(280, 1, 0)));
        // Pick up 2 diamonds (window slot 10 = inv 9), right-click 1 into grid slot 2 and 1 into grid slot 5.
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 10,
                button: 0,
                action_number: 10,
                mode: 0,
                clicked_item: None,
            },
        );
        for (act, gslot) in [(11, 2i16), (12, 5i16)] {
            handle_play_packet(
                &inner,
                &p,
                PlayServerbound::ClickWindow {
                    window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                    slot: gslot,
                    button: 1,
                    action_number: act,
                    mode: 0,
                    clicked_item: None,
                },
            );
        }
        // Pick up stick (window slot 11 = inv 10), place into grid slot 8.
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 11,
                button: 0,
                action_number: 13,
                mode: 0,
                clicked_item: None,
            },
        );
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 8,
                button: 0,
                action_number: 14,
                mode: 0,
                clicked_item: None,
            },
        );
        let preview_pkts = drain_test_receiver(&mut rx);
        assert!(preview_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SetSlot {
                window_id,
                slot: 0,
                item: Some(it),
            } if *window_id == crate::server::WINDOW_ID_CRAFTING_TABLE as i8 && it.item_id == 276
        )));
        // Q-drop (mode=4) on output slot 0 must NOT dupe or consume the sword!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 15,
                mode: 4,
                clicked_item: None,
            },
        );
        assert!(inner.dropped_items.is_empty(), "mode=4 on slot 0 must not dupe-drop");
        // Shift-click output slot 0 -> crafts Diamond Sword directly into inventory!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 16,
                mode: 1,
                clicked_item: None,
            },
        );
        let has_diamond_sword = (9..45).any(|i| {
            p.state
                .read()
                .inventory
                .get_slot(i)
                .as_ref()
                .is_some_and(|it| it.item_id == 276)
        });
        assert!(has_diamond_sword, "shift-clicking slot 0 must craft Diamond Sword");

        // Place 5 Iron Ingots in grid slot 1 via mode=2 hotbar swap, then close window -> returned!
        p.state
            .write()
            .inventory
            .set_slot(HOTBAR_START + 2, Some(ItemStack::new(265, 5, 0)));
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 1,
                button: 2,
                action_number: 17,
                mode: 2,
                clicked_item: None,
            },
        );
        assert_eq!(p.state.read().inventory.get_slot(HOTBAR_START + 2), &None);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
            },
        );
        assert!(p.open_container.lock().is_none());
        let total_iron: i32 = (9..45)
            .filter_map(|i| p.state.read().inventory.get_slot(i).clone())
            .filter(|it| it.item_id == 265)
            .map(|it| i32::from(it.count))
            .sum();
        assert_eq!(
            total_iron, 5,
            "closing CraftingTable must return all remaining grid items to player inventory"
        );

        // Re-open crafting table, put 3 gold ingots in grid, walk > 8 blocks away -> tick closes & returns!
        assert!(inner.open_crafting_table(p.profile.uuid, &inner.default_world_name, table_pos));
        if let Some(OpenContainer::CraftingTable { ref mut grid, .. }) = *p.open_container.lock() {
            grid[0] = Some(ItemStack::new(266, 3, 0));
        }
        p.state.write().location = Location::new(25.5, 4.0, 0.5, 0.0, 0.0, true);
        crate::server::tick_open_crafting_tables(&inner);
        assert!(
            p.open_container.lock().is_none(),
            "walking > 8 blocks from crafting table must close it"
        );
        let total_gold: i32 = (9..45)
            .filter_map(|i| p.state.read().inventory.get_slot(i).clone())
            .filter(|it| it.item_id == 266)
            .map(|it| i32::from(it.count))
            .sum();
        assert_eq!(total_gold, 3, "distance close must return crafting table grid items");

        // Move back next to crafting table, then test 3×3 Iron Helmet (306), Golden Apple (322:0),
        // and full-inventory overflow drop on CloseWindow(52)!
        p.state.write().location = loc;
        assert!(inner.open_crafting_table(p.profile.uuid, &inner.default_world_name, table_pos));
        if let Some(OpenContainer::CraftingTable { ref mut grid, .. }) = *p.open_container.lock() {
            grid[0] = Some(ItemStack::new(265, 1, 0));
            grid[1] = Some(ItemStack::new(265, 1, 0));
            grid[2] = Some(ItemStack::new(265, 1, 0));
            grid[3] = Some(ItemStack::new(265, 1, 0));
            grid[5] = Some(ItemStack::new(265, 1, 0));
        }
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 18,
                mode: 1,
                clicked_item: None,
            },
        );
        assert!(
            (9..45).any(|i| p.state.read().inventory.get_slot(i).as_ref().is_some_and(|it| it.item_id == 306)),
            "3×3 crafting table must craft Iron Helmet (306)"
        );
        if let Some(OpenContainer::CraftingTable { ref mut grid, .. }) = *p.open_container.lock() {
            for idx in 0..9 {
                grid[idx] = Some(ItemStack::new(if idx == 4 { 260 } else { 266 }, 1, 0));
            }
        }
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 19,
                mode: 1,
                clicked_item: None,
            },
        );
        assert!(
            (9..45).any(|i| p.state.read().inventory.get_slot(i).as_ref().is_some_and(|it| it.item_id == 322 && it.damage == 0)),
            "3×3 crafting table must craft Golden Apple (322:0)"
        );

        // Full inventory overflow on CloseWindow(52) must drop items in world (never delete!)
        {
            let mut st = p.state.write();
            st.location = loc;
            for i in 9..45 {
                st.inventory.set_slot(i, Some(ItemStack::new(1, 64, 0)));
            }
        }
        if let Some(OpenContainer::CraftingTable { ref mut grid, .. }) = *p.open_container.lock() {
            grid[0] = Some(ItemStack::new(388, 2, 0)); // 2 Emeralds
        }
        let drops_before = inner.dropped_items.len();
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow {
                window_id: crate::server::WINDOW_ID_CRAFTING_TABLE,
            },
        );
        assert!(
            inner.dropped_items.len() > drops_before,
            "full-inventory CraftingTable close must drop overflow emeralds instead of deleting them"
        );
        assert!(
            inner
                .dropped_items
                .iter()
                .any(|e| e.value().item.item_id == 388 && e.value().item.count == 2),
            "dropped overflow must contain the 2 emeralds from the crafting grid"
        );
    }

    #[tokio::test]
    async fn mid_air_bucket_rejected_soft_spectator_container_blocked_and_cancelled_interact_world_guard() {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server");
        let inner = server.server_inner_for_test();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);

        // 1. Mid-air Water/Lava Bucket AirPlace bypass must be rejected!
        let (p_bucket, mut rx_bucket) =
            insert_handler_test_player(&inner, "BucketCheck", loc, GameMode::Survival);
        let air_pos = BlockPos::new(1, 5, 0);
        let target_above_air = air_pos.offset(Direction::Up);
        inner
            .default_world()
            .set_block(air_pos, BlockState::AIR);
        inner
            .default_world()
            .set_block(target_above_air, BlockState::AIR);
        let water_bucket = ItemStack::new(326, 1, 0);
        p_bucket
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(water_bucket.clone()));
        let _ = drain_test_receiver(&mut rx_bucket);
        handle_play_packet(
            &inner,
            &p_bucket,
            PlayServerbound::PlayerBlockPlacement {
                location: air_pos,
                face: 1,
                held_item: Some(water_bucket.clone()),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(
            inner.default_world().get_block(target_above_air),
            BlockState::AIR,
            "mid-air Water Bucket AirPlace must NOT place floating water"
        );
        assert_eq!(
            p_bucket.state.read().inventory.get_slot(HOTBAR_START),
            &Some(water_bucket),
            "rejected AirPlace water bucket must remain a Water Bucket"
        );

        // 2. Soft spectator (`Adventure + allow_flying + invisible`) blocked in `handle_container_click`!
        let (soft_spec, mut rx_soft) =
            insert_handler_test_player(&inner, "SoftSpecChest", loc, GameMode::Adventure);
        soft_spec.state.write().abilities.allow_flying = true;
        soft_spec.invisible.store(true, Ordering::Relaxed);
        let chest_pos = BlockPos::new(2, 4, 0);
        let world_name = inner.default_world_name.clone();
        inner
            .default_world()
            .set_block(chest_pos, BlockState::new(block::CHEST, 0));
        let chest_arc = inner.chest_container_arc(&world_name, chest_pos);
        chest_arc.lock()[0] = Some(ItemStack::new(264, 4, 0));
        inner.set_player_open_container(
            &soft_spec,
            Some(OpenContainer::WorldChest {
                window_id: crate::server::WINDOW_ID_WORLD_CHEST,
                world: world_name.clone(),
                pos: chest_pos,
            }),
        );
        soft_spec
            .open_window_id
            .store(crate::server::WINDOW_ID_WORLD_CHEST, Ordering::Release);
        let _ = drain_test_receiver(&mut rx_soft);
        handle_play_packet(
            &inner,
            &soft_spec,
            PlayServerbound::ClickWindow {
                window_id: crate::server::WINDOW_ID_WORLD_CHEST,
                slot: 0,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: Some(ItemStack::new(264, 4, 0)),
            },
        );
        assert_eq!(
            chest_arc.lock()[0],
            Some(ItemStack::new(264, 4, 0)),
            "soft spectator must NOT loot chest slot"
        );
        assert!(
            soft_spec.open_container.lock().is_none(),
            "soft spectator container click must close the open container"
        );
        let soft_pkts = drain_test_receiver(&mut rx_soft);
        assert!(soft_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::CloseWindow {
                window_id: crate::server::WINDOW_ID_WORLD_CHEST
            }
        )));

        // 3. Cancelled `PlayerInteractEvent` that changes player's world must NOT send stale BlockChange!
        let dest_world = Arc::new(a05777mc_world::World::new(
            "interact_dest_world",
            Arc::new(a05777mc_world::EmptyGenerator::new()),
            None,
            a05777mc_types::Difficulty::Normal,
            a05777mc_types::Dimension::Overworld,
        ));
        inner.worlds.register_world("interact_dest_world", dest_world);
        let (p_warp, mut rx_warp) =
            insert_handler_test_player(&inner, "WarpClick", loc, GameMode::Survival);
        let warp_uuid = p_warp.profile.uuid;
        let inner_cb = Arc::clone(&inner);
        inner.events.register::<PlayerInteractEvent, _>(
            "warp_cancel_guard_test",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == warp_uuid {
                    let _ = inner_cb.transfer_player_world_internal(
                        warp_uuid,
                        "interact_dest_world",
                        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                        false,
                    );
                    ev.cancelled = true;
                }
            });
        let clicked_old = BlockPos::new(1, 4, 0);
        inner
            .default_world()
            .set_block(clicked_old, BlockState::new(block::STONE, 0));
        let _ = drain_test_receiver(&mut rx_warp);
        handle_play_packet(
            &inner,
            &p_warp,
            PlayServerbound::PlayerBlockPlacement {
                location: clicked_old,
                face: 1,
                held_item: Some(ItemStack::new(1, 1, 0)),
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(*p_warp.world.read(), "interact_dest_world");
        let warp_pkts = drain_test_receiver(&mut rx_warp);
        let stale_block_change = warp_pkts.iter().any(|pkt| {
            matches!(
                pkt,
                PlayClientbound::BlockChange { location, .. }
                    if *location == clicked_old || *location == clicked_old.offset(Direction::Up)
            )
        });
        assert!(
            !stale_block_change,
            "cancelled PlayerInteractEvent after world transfer must not send stale old-world BlockChange"
        );
    }

    #[tokio::test]
    async fn native_enchanting_table_full_flow_security_and_lossless_returns() {
        use crate::enchanting::{ITEM_LAPIS_DAMAGE, ITEM_LAPIS_ID};
        use crate::server::{ServerBuilder, WINDOW_ID_ENCHANTING_TABLE};
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server");
        let inner = server.server_inner_for_test();
        let handle: Arc<dyn ServerHandle> = inner.clone();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p, mut rx) = insert_handler_test_player(&inner, "Enchanter", loc, GameMode::Survival);
        let table_pos = BlockPos::new(2, 4, 0);
        inner
            .default_world()
            .set_block(table_pos, BlockState::new(block::ENCHANTING_TABLE, 0));

        // 1. Right-click Enchanting Table -> OpenWindow(53) + WindowItems(38) + initial WindowProperty.
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::PlayerBlockPlacement {
                location: table_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        let open_pkts = drain_test_receiver(&mut rx);
        assert!(open_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::OpenWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                window_type,
                slot_count: 0,
                ..
            } if window_type == "minecraft:enchanting_table"
        )));
        assert!(open_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowItems {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slots,
            } if slots.len() == 38
        )));
        for prop in 0..=2_i16 {
            assert!(open_pkts.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::WindowProperty {
                    window_id: WINDOW_ID_ENCHANTING_TABLE,
                    property,
                    value: 0,
                } if *property == prop
            )));
        }
        for prop in 4..=6_i16 {
            assert!(open_pkts.iter().any(|pkt| matches!(
                pkt,
                PlayClientbound::WindowProperty {
                    window_id: WINDOW_ID_ENCHANTING_TABLE,
                    property,
                    value: -1,
                } if *property == prop
            )));
        }

        // 2. Slot 1 (Lapis-only) MUST reject non-lapis (normal click + hotbar swap mode=2).
        p.state
            .write()
            .inventory
            .set_slot(9, Some(ItemStack::new(1, 5, 0))); // 5 stone at window slot 2
        p.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(351, 4, 1))); // rose red dye (damage != 4)
        // Pick up stone (window slot 2 = inv 9) onto cursor, attempt click into slot 1 -> rejected!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 2,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: None,
            },
        );
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 1,
                button: 0,
                action_number: 2,
                mode: 0,
                clicked_item: None,
            },
        );
        let rej_pkts = drain_test_receiver(&mut rx);
        assert!(rej_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::ConfirmTransaction {
                window_id,
                action_number: 2,
                accepted: false,
            } if *window_id == WINDOW_ID_ENCHANTING_TABLE as i8
        )));
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable { lapis: None, .. })
        ));
        assert_eq!(*p.cursor_item.lock(), Some(ItemStack::new(1, 5, 0)));

        // 3. Slot 0 max-stack-1 enforcement: placing 5 stone into empty slot 0 splits 1 off cursor!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 3,
                mode: 0,
                clicked_item: None,
            },
        );
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable {
                item: Some(ref it),
                ..
            }) if it.item_id == 1 && it.count == 1
        ));
        assert_eq!(*p.cursor_item.lock(), Some(ItemStack::new(1, 4, 0)));
        // Attempting to swap count=4 cursor into occupied slot 0 must be rejected!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 4,
                mode: 0,
                clicked_item: None,
            },
        );
        assert_eq!(*p.cursor_item.lock(), Some(ItemStack::new(1, 4, 0)));
        // Put remaining 4 stone back in slot 2, pick up 1 stone from slot 0 via shift-click -> merges back to 5!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 2,
                button: 0,
                action_number: 5,
                mode: 0,
                clicked_item: None,
            },
        );
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 6,
                mode: 1,
                clicked_item: None,
            },
        );
        assert_eq!(p.state.read().inventory.get_slot(9), &Some(ItemStack::new(1, 5, 0)));

        // Hotbar swap (mode=2) with non-lapis dye into slot 1 must be rejected!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 1,
                button: 0,
                action_number: 7,
                mode: 2,
                clicked_item: None,
            },
        );
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable { lapis: None, .. })
        ));
        // Hotbar swap (mode=2) with stacked item (count=4) into slot 0 must be rejected!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 8,
                mode: 2,
                clicked_item: None,
            },
        );
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable { item: None, .. })
        ));

        // 4. Place 15 bookshelves around the table, shift-click Diamond Sword (276) -> slot 0
        //    and Lapis Lazuli (351:4) -> slot 1, and verify WindowProperty offers reach level 30!
        let mut placed_shelves = 0;
        for dy in 0..=1 {
            for dx in -2..=2_i32 {
                for dz in -2..=2_i32 {
                    if (dx.abs() == 2 || dz.abs() == 2) && placed_shelves < 15 {
                        inner.default_world().set_block(
                            BlockPos::new(table_pos.x + dx, table_pos.y + dy, table_pos.z + dz),
                            BlockState::new(block::BOOKSHELF, 0),
                        );
                        placed_shelves += 1;
                    }
                }
            }
        }
        p.state
            .write()
            .inventory
            .set_slot(10, Some(ItemStack::new(276, 1, 0))); // window slot 3
        p.state
            .write()
            .inventory
            .set_slot(11, Some(ItemStack::new(ITEM_LAPIS_ID, 2, ITEM_LAPIS_DAMAGE))); // window slot 4
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 3,
                button: 0,
                action_number: 9,
                mode: 1,
                clicked_item: None,
            },
        );
        let offer_pkts = drain_test_receiver(&mut rx);
        assert!(offer_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                property: 2,
                value: 30,
            }
        )));
        assert!(offer_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                property: 6,
                value,
            } if *value >= 256
        )));
        // Shift-click 2 lapis (slot 4) into slot 1.
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 4,
                button: 0,
                action_number: 10,
                mode: 1,
                clicked_item: None,
            },
        );
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable {
                lapis: Some(ref lp),
                ..
            }) if lp.item_id == ITEM_LAPIS_ID && lp.damage == ITEM_LAPIS_DAMAGE && lp.count == 2
        ));

        // 5. EnchantItem rejected when XP insufficient (level 0) OR Lapis insufficient (button 2 needs 3 lapis).
        let seed_before = p.xp_seed.load(Ordering::Relaxed);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::EnchantItem {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                enchantment: 0,
            },
        );
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable {
                item: Some(ref it),
                ..
            }) if it.enchants().is_empty()
        ));
        // Give 30 levels (bar = 0.5) -> button 2 still rejected because only 2 lapis!
        handle.set_experience(p.profile.uuid, 0.5, 30, 1451);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::EnchantItem {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                enchantment: 2,
            },
        );
        assert_eq!(p.state.read().xp_level, 30, "insufficient lapis must not deduct XP");
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable {
                item: Some(ref it),
                lapis: Some(ref lp),
                ..
            }) if it.enchants().is_empty() && lp.count == 2
        ));

        // 6. Add 4 more lapis (total 6) and enchant with button 2 (cost 30, deducts 3 levels & 3 lapis)!
        p.state
            .write()
            .inventory
            .set_slot(11, Some(ItemStack::new(ITEM_LAPIS_ID, 4, ITEM_LAPIS_DAMAGE)));
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 4,
                button: 0,
                action_number: 11,
                mode: 1,
                clicked_item: None,
            },
        );
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::EnchantItem {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                enchantment: 2,
            },
        );
        let ench_pkts = drain_test_receiver(&mut rx);
        let seed_after = p.xp_seed.load(Ordering::Relaxed);
        assert_ne!(seed_after, seed_before, "enchanting must rotate xp_seed");
        assert_eq!(p.state.read().xp_level, 27, "button 2 must deduct 3 XP levels");
        assert!((p.state.read().xp_bar - 0.5).abs() < 1e-5, "xp_bar must stay intact");
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable {
                item: Some(ref it),
                lapis: Some(ref lp),
                ref offers,
                ..
            }) if !it.enchants().is_empty() && lp.count == 3 && offers.iter().all(Option::is_none)
        ));
        assert!(ench_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SetSlot {
                window_id,
                slot: 0,
                item: Some(it),
            } if *window_id == WINDOW_ID_ENCHANTING_TABLE as i8 && !it.enchants().is_empty()
        )));
        assert!(ench_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SetSlot {
                window_id,
                slot: 1,
                item: Some(lp),
            } if *window_id == WINDOW_ID_ENCHANTING_TABLE as i8 && lp.count == 3
        )));
        assert!(ench_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                property: 4,
                value: -1,
            }
        )));
        assert!(ench_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "random.levelup"
        )));

        // Double-enchant must be blocked (no extra lapis or XP deducted).
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::EnchantItem {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                enchantment: 0,
            },
        );
        assert_eq!(p.state.read().xp_level, 27);
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::EnchantingTable {
                lapis: Some(ref lp),
                ..
            }) if lp.count == 3
        ));

        // 7. CloseWindow(53) returns BOTH enchanted sword & remaining 3 lapis losslessly!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
            },
        );
        assert!(p.open_container.lock().is_none());
        assert!((9..45).any(|i| p
            .state
            .read()
            .inventory
            .get_slot(i)
            .as_ref()
            .is_some_and(|it| it.item_id == 276 && !it.enchants().is_empty())));
        let lapis_after_close: i32 = (9..45)
            .filter_map(|i| p.state.read().inventory.get_slot(i).clone())
            .filter(|it| it.item_id == ITEM_LAPIS_ID && it.damage == ITEM_LAPIS_DAMAGE)
            .map(|it| i32::from(it.count))
            .sum();
        assert_eq!(lapis_after_close, 3, "CloseWindow must return remaining lapis");

        // 8. Creative mode free enchant (0 XP, 0 Lapis -> succeeds without deducting XP or Lapis).
        let (pc, _rxc) = insert_handler_test_player(&inner, "CreativeEnch", loc, GameMode::Creative);
        assert!(inner.open_enchanting_table(pc.profile.uuid, &inner.default_world_name, table_pos));
        pc.state
            .write()
            .inventory
            .set_slot(9, Some(ItemStack::new(261, 1, 0))); // Bow
        handle_play_packet(
            &inner,
            &pc,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 2,
                button: 0,
                action_number: 1,
                mode: 1,
                clicked_item: None,
            },
        );
        handle_play_packet(
            &inner,
            &pc,
            PlayServerbound::EnchantItem {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                enchantment: 2,
            },
        );
        assert_eq!(pc.state.read().xp_level, 0);
        assert!(matches!(
            *pc.open_container.lock(),
            Some(OpenContainer::EnchantingTable {
                item: Some(ref it),
                lapis: None,
                ..
            }) if it.item_id == 261 && !it.enchants().is_empty()
        ));
        handle_play_packet(
            &inner,
            &pc,
            PlayServerbound::CloseWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
            },
        );

        // 9. Soft spectator blocked from opening AND from EnchantItem!
        let (soft, _rxs) =
            insert_handler_test_player(&inner, "SoftEnch", loc, GameMode::Adventure);
        soft.state.write().abilities.allow_flying = true;
        soft.invisible.store(true, Ordering::Relaxed);
        handle_play_packet(
            &inner,
            &soft,
            PlayServerbound::PlayerBlockPlacement {
                location: table_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert!(soft.open_container.lock().is_none(), "soft spectator must not open enchanting table");

        // Even if soft spectator somehow has EnchantingTable state open, EnchantItem must close without mutating.
        inner.set_player_open_container(
            &soft,
            Some(OpenContainer::EnchantingTable {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                pos: table_pos,
                world: inner.default_world_name.clone(),
                item: Some(ItemStack::new(276, 1, 0)),
                lapis: Some(ItemStack::new(ITEM_LAPIS_ID, 3, ITEM_LAPIS_DAMAGE)),
                offers: crate::enchanting::compute_offers(
                    &Some(ItemStack::new(276, 1, 0)),
                    15,
                    soft.xp_seed.load(Ordering::Relaxed),
                ),
            }),
        );
        soft.open_window_id
            .store(WINDOW_ID_ENCHANTING_TABLE, Ordering::Release);
        handle_play_packet(
            &inner,
            &soft,
            PlayServerbound::EnchantItem {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                enchantment: 0,
            },
        );
        assert!(soft.open_container.lock().is_none(), "soft spectator EnchantItem must close window");

        // 9b. Q-drop (mode=4) from slot 0 drops the item and clears WindowProperty offers.
        assert!(inner.open_enchanting_table(p.profile.uuid, &inner.default_world_name, table_pos));
        if let Some(OpenContainer::EnchantingTable {
            ref mut item,
            ref mut offers,
            ..
        }) = *p.open_container.lock()
        {
            *item = Some(ItemStack::new(276, 1, 0));
            *offers = crate::enchanting::compute_offers(item, 15, p.xp_seed.load(Ordering::Relaxed));
        }
        let drops_before_q = inner.dropped_items.len();
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                slot: 0,
                button: 0,
                action_number: 50,
                mode: 4,
                clicked_item: None,
            },
        );
        assert!(inner.dropped_items.len() > drops_before_q, "mode=4 on slot 0 must drop item");
        let q_pkts = drain_test_receiver(&mut rx);
        assert!(q_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
                property: 4,
                value: -1,
            }
        )));
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
            },
        );

        // 9c. Full-inventory overflow on CloseWindow(53) drops item + lapis into world instead of deleting.
        assert!(inner.open_enchanting_table(p.profile.uuid, &inner.default_world_name, table_pos));
        {
            let mut st = p.state.write();
            for i in 9..45 {
                st.inventory.set_slot(i, Some(ItemStack::new(1, 64, 0)));
            }
        }
        if let Some(OpenContainer::EnchantingTable {
            ref mut item,
            ref mut lapis,
            ..
        }) = *p.open_container.lock()
        {
            *item = Some(ItemStack::new(276, 1, 0));
            *lapis = Some(ItemStack::new(ITEM_LAPIS_ID, 6, ITEM_LAPIS_DAMAGE));
        }
        let drops_before_full = inner.dropped_items.len();
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow {
                window_id: WINDOW_ID_ENCHANTING_TABLE,
            },
        );
        assert!(
            inner.dropped_items.len() >= drops_before_full + 2,
            "full-inventory EnchantingTable close must drop both item and lapis instead of deleting"
        );

        // 10. Lossless return on block break (`set_block_in`), distance > 8, death (`keep_inventory`), and world transfer!
        let clear_inv = |player: &Arc<ConnectedPlayer>| {
            let mut st = player.state.write();
            for i in 9..45 {
                st.inventory.set_slot(i, None);
            }
        };
        let count_item = |player: &Arc<ConnectedPlayer>, id: i16, dmg: i16| -> i32 {
            (9..45)
                .filter_map(|i| player.state.read().inventory.get_slot(i).clone())
                .filter(|it| it.item_id == id && it.damage == dmg)
                .map(|it| i32::from(it.count))
                .sum()
        };

        // 10a. Block break (`set_block_in` replacing enchanting table with AIR) returns item + lapis!
        clear_inv(&p);
        assert!(inner.open_enchanting_table(p.profile.uuid, &inner.default_world_name, table_pos));
        if let Some(OpenContainer::EnchantingTable {
            ref mut item,
            ref mut lapis,
            ..
        }) = *p.open_container.lock()
        {
            *item = Some(ItemStack::new(278, 1, 0));
            *lapis = Some(ItemStack::new(ITEM_LAPIS_ID, 7, ITEM_LAPIS_DAMAGE));
        }
        assert!(handle.set_block_in(&inner.default_world_name, table_pos, BlockState::AIR));
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 278, 0), 1);
        assert_eq!(count_item(&p, ITEM_LAPIS_ID, ITEM_LAPIS_DAMAGE), 7);

        // Restore table for distance, transfer, and death checks.
        inner
            .default_world()
            .set_block(table_pos, BlockState::new(block::ENCHANTING_TABLE, 0));

        // 10b. Distance > 8 (`tick_open_enchanting_tables`) returns item + lapis!
        clear_inv(&p);
        assert!(inner.open_enchanting_table(p.profile.uuid, &inner.default_world_name, table_pos));
        if let Some(OpenContainer::EnchantingTable {
            ref mut item,
            ref mut lapis,
            ..
        }) = *p.open_container.lock()
        {
            *item = Some(ItemStack::new(310, 1, 0));
            *lapis = Some(ItemStack::new(ITEM_LAPIS_ID, 5, ITEM_LAPIS_DAMAGE));
        }
        p.state.write().location = Location::new(30.5, 4.0, 0.5, 0.0, 0.0, true);
        crate::server::tick_open_enchanting_tables(&inner);
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 310, 0), 1);
        assert_eq!(count_item(&p, ITEM_LAPIS_ID, ITEM_LAPIS_DAMAGE), 5);
        p.state.write().location = loc;

        // 10c. World transfer returns item + lapis!
        let dest_w = Arc::new(a05777mc_world::World::new(
            "ench_transfer_world",
            Arc::new(a05777mc_world::EmptyGenerator::new()),
            None,
            a05777mc_types::Difficulty::Normal,
            a05777mc_types::Dimension::Overworld,
        ));
        inner.worlds.register_world("ench_transfer_world", dest_w);
        clear_inv(&p);
        assert!(inner.open_enchanting_table(p.profile.uuid, &inner.default_world_name, table_pos));
        if let Some(OpenContainer::EnchantingTable {
            ref mut item,
            ref mut lapis,
            ..
        }) = *p.open_container.lock()
        {
            *item = Some(ItemStack::new(313, 1, 0));
            *lapis = Some(ItemStack::new(ITEM_LAPIS_ID, 9, ITEM_LAPIS_DAMAGE));
        }
        assert!(inner.transfer_player_world_internal(
            p.profile.uuid,
            "ench_transfer_world",
            loc,
            false
        ));
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 313, 0), 1);
        assert_eq!(count_item(&p, ITEM_LAPIS_ID, ITEM_LAPIS_DAMAGE), 9);

        // 10d. Death (`keep_inventory = true`) returns item + lapis!
        let puuid = p.profile.uuid;
        inner.events.register::<a05777mc_plugin::PlayerDeathEvent, _>(
            "keep_inv_enchant_test",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == puuid {
                    ev.keep_inventory = true;
                }
            },
        );
        clear_inv(&p);
        assert!(inner.open_enchanting_table(p.profile.uuid, "ench_transfer_world", table_pos));
        if let Some(OpenContainer::EnchantingTable {
            ref mut item,
            ref mut lapis,
            ..
        }) = *p.open_container.lock()
        {
            *item = Some(ItemStack::new(346, 1, 0));
            *lapis = Some(ItemStack::new(ITEM_LAPIS_ID, 4, ITEM_LAPIS_DAMAGE));
        }
        inner.damage_player_internal(p.profile.uuid, 40.0, None, DamageCause::Void, true);
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 346, 0), 1);
        assert_eq!(count_item(&p, ITEM_LAPIS_ID, ITEM_LAPIS_DAMAGE), 4);
    }

    #[tokio::test]
    async fn bottle_of_enchanting_throw_impact_xp_and_despawn_cleanup() {
        use crate::entities::{ITEM_EXP_BOTTLE, OBJECT_TYPE_EXP_BOTTLE};
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server");
        let inner = server.server_inner_for_test();
        let handle: Arc<dyn ServerHandle> = inner.clone();

        // Build solid stone floor at y = 3 so downward throw impacts cleanly.
        for x in -4..=4 {
            for z in -4..=4 {
                inner
                    .default_world()
                    .set_block(BlockPos::new(x, 3, z), BlockState::new(block::STONE, 0));
            }
        }
        // Look downward (pitch = 85°) so bottle hits stone floor within a few ticks.
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 85.0, true);
        let (p, mut rx) = insert_handler_test_player(&inner, "ExpThrower", loc, GameMode::Survival);
        p.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(ITEM_EXP_BOTTLE, 3, 0)));
        let _ = drain_test_receiver(&mut rx);

        // 1. Survival air right-click consumes 1 bottle & spawns SpawnObject(75).
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(ItemStack::new(ITEM_EXP_BOTTLE, 3, 0)),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(
            p.state.read().inventory.get_slot(HOTBAR_START),
            &Some(ItemStack::new(ITEM_EXP_BOTTLE, 2, 0)),
            "Survival throw must consume 1 Bottle o' Enchanting"
        );
        assert_eq!(inner.exp_bottles.len(), 1);
        let bottle_eid = *inner.exp_bottles.iter().next().unwrap().key();
        let spawn_pkts = drain_test_receiver(&mut rx);
        assert!(spawn_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SpawnObject {
                entity_id,
                kind: OBJECT_TYPE_EXP_BOTTLE,
                ..
            } if *entity_id == bottle_eid
        )));

        // 2. Tick until impact -> DestroyEntities + Effect(2002) + random.orb + SetExperience (6..=11 XP).
        let xp_before = p.state.read().total_xp;
        for _ in 0..30 {
            crate::server::tick_exp_bottles(&inner);
            if inner.exp_bottles.is_empty() {
                break;
            }
        }
        assert!(inner.exp_bottles.is_empty(), "exp bottle must impact stone floor");
        let xp_after = p.state.read().total_xp;
        let gained = xp_after - xp_before;
        assert!(
            (6..=11).contains(&gained),
            "exp bottle impact must grant 6..=11 XP, got {gained}"
        );
        let impact_pkts = drain_test_receiver(&mut rx);
        assert!(impact_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&bottle_eid)
        )));
        assert!(impact_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::Effect {
                effect_id: 2002,
                data: 0,
                disable_relative_volume: false,
                ..
            }
        )));
        assert!(impact_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "random.orb"
        )));
        assert!(impact_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SetExperience { total_experience, .. } if *total_experience == xp_after
        )));

        // 3. Adventure & soft spectator blocked from throwing Bottle o' Enchanting.
        let (adv, _rxa) = insert_handler_test_player(&inner, "AdvExp", loc, GameMode::Adventure);
        adv.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(ITEM_EXP_BOTTLE, 4, 0)));
        handle_play_packet(
            &inner,
            &adv,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(ItemStack::new(ITEM_EXP_BOTTLE, 4, 0)),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(inner.exp_bottles.is_empty(), "Adventure player must not throw exp bottles");
        assert_eq!(
            adv.state.read().inventory.get_slot(HOTBAR_START),
            &Some(ItemStack::new(ITEM_EXP_BOTTLE, 4, 0))
        );

        // 4. Creative throw does NOT consume stack, and despawn_world_arrows cleans mid-air exp bottles!
        let (cr, _rxc) = insert_handler_test_player(&inner, "CreativeExp", loc, GameMode::Creative);
        cr.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(ITEM_EXP_BOTTLE, 1, 0)));
        handle_play_packet(
            &inner,
            &cr,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(ItemStack::new(ITEM_EXP_BOTTLE, 1, 0)),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(inner.exp_bottles.len(), 1);
        assert_eq!(
            cr.state.read().inventory.get_slot(HOTBAR_START),
            &Some(ItemStack::new(ITEM_EXP_BOTTLE, 1, 0)),
            "Creative throw must keep bottle count intact"
        );
        let mid_air_eid = *inner.exp_bottles.iter().next().unwrap().key();
        let _ = drain_test_receiver(&mut rx);
        handle.despawn_world_arrows(&inner.default_world_name);
        assert!(
            inner.exp_bottles.is_empty(),
            "despawn_world_arrows must clean up mid-air exp bottles"
        );
        let cleanup_pkts = drain_test_receiver(&mut rx);
        assert!(cleanup_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&mid_air_eid)
        )));

        // 5. Mid-air EXP bottle impacting after thrower transitions to an Adventure soft
        //    spectator in the same arena world must NOT grant XP!
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: Some(ItemStack::new(ITEM_EXP_BOTTLE, 2, 0)),
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(
            inner.exp_bottles.len(),
            1,
            "Survival throw before soft-spectator transition must spawn mid-air bottle"
        );
        let spec_bottle_eid = *inner.exp_bottles.iter().next().unwrap().key();
        // Transition thrower to an eliminated Adventure soft spectator in the same world.
        {
            let mut st = p.state.write();
            st.gamemode = GameMode::Adventure;
            st.abilities.allow_flying = true;
            st.abilities.flying = true;
        }
        p.invisible.store(true, Ordering::Relaxed);
        let xp_before_spec_impact = p.state.read().total_xp;
        let _ = drain_test_receiver(&mut rx);
        for _ in 0..30 {
            crate::server::tick_exp_bottles(&inner);
            if inner.exp_bottles.is_empty() {
                break;
            }
        }
        assert!(
            inner.exp_bottles.is_empty(),
            "mid-air exp bottle must still impact and despawn cleanly"
        );
        assert_eq!(
            p.state.read().total_xp,
            xp_before_spec_impact,
            "eliminated Adventure soft spectator must NOT gain XP from earlier mid-air exp bottle"
        );
        let spec_impact_pkts = drain_test_receiver(&mut rx);
        assert!(spec_impact_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&spec_bottle_eid)
        )));
        assert!(
            !spec_impact_pkts
                .iter()
                .any(|pkt| matches!(pkt, PlayClientbound::SetExperience { .. })),
            "soft spectator must NOT receive SetExperience on earlier mid-air exp bottle impact"
        );
    }

    #[tokio::test]
    async fn native_anvil_full_flow_security_and_lossless_returns() {
        use crate::anvil::{with_stored_enchants, ITEM_ENCHANTED_BOOK};
        use crate::enchanting::ench;
        use crate::server::{ServerBuilder, WINDOW_ID_ANVIL};
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server");
        let inner = server.server_inner_for_test();
        let handle: Arc<dyn ServerHandle> = inner.clone();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p, mut rx) = insert_handler_test_player(&inner, "Smith", loc, GameMode::Survival);
        let anvil_pos = BlockPos::new(2, 4, 0);
        inner
            .default_world()
            .set_block(anvil_pos, BlockState::new(block::ANVIL, 0));

        let clear_inv = |player: &Arc<ConnectedPlayer>| {
            let mut st = player.state.write();
            for i in 9..45 {
                st.inventory.set_slot(i, None);
            }
        };
        let count_item = |player: &Arc<ConnectedPlayer>, id: i16| -> i32 {
            (9..45)
                .filter_map(|i| player.state.read().inventory.get_slot(i).clone())
                .filter(|it| it.item_id == id)
                .map(|it| i32::from(it.count))
                .sum()
        };

        // 1. Right-click ANVIL (145) -> OpenWindow(54, "minecraft:anvil", slot_count=0),
        //    WindowItems(54, 39 slots), WindowProperty(54, 0, 0).
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::PlayerBlockPlacement {
                location: anvil_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        let open_pkts = drain_test_receiver(&mut rx);
        assert!(open_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::OpenWindow {
                window_id: WINDOW_ID_ANVIL,
                window_type,
                slot_count: 0,
                ..
            } if window_type == "minecraft:anvil"
        )));
        assert!(open_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowItems {
                window_id: WINDOW_ID_ANVIL,
                slots,
            } if slots.len() == 39
        )));
        assert!(open_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ANVIL,
                property: 0,
                value: 0,
            }
        )));

        // 2. Shift-click two Sharpness I Diamond Swords (inv 9 -> window slot 3, inv 10 -> window slot 4)
        //    into slot 0 & slot 1 -> WindowProperty(54, 0, 2) + SetSlot(54, 2, Sharpness II).
        p.state.write().inventory.set_slot(
            9,
            Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)])),
        );
        p.state.write().inventory.set_slot(
            10,
            Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)])),
        );
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 3,
                button: 0,
                action_number: 1,
                mode: 1,
                clicked_item: None,
            },
        );
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 4,
                button: 0,
                action_number: 2,
                mode: 1,
                clicked_item: None,
            },
        );
        let combine_preview_pkts = drain_test_receiver(&mut rx);
        assert!(combine_preview_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ANVIL,
                property: 0,
                value: 2,
            }
        )));
        assert!(combine_preview_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SetSlot {
                window_id,
                slot: 2,
                item: Some(it),
            } if *window_id == WINDOW_ID_ANVIL as i8
                && it.item_id == 276
                && it.enchants() == vec![(ench::SHARPNESS, 2)]
        )));

        // 3. Guard virtual slot 2: Q-drop (mode=4), drag (mode=5), creative-middle (mode=3),
        //    double-click (mode=6), and offhand swap (mode=2, button=40) MUST all be blocked!
        let drops_before = inner.dropped_items.len();
        for (idx, (mode, button)) in [(4, 0), (4, 1), (5, 1), (3, 2), (6, 0), (2, 40)]
            .into_iter()
            .enumerate()
        {
            let _ = drain_test_receiver(&mut rx);
            handle_play_packet(
                &inner,
                &p,
                PlayServerbound::ClickWindow {
                    window_id: WINDOW_ID_ANVIL,
                    slot: 2,
                    button,
                    action_number: 10 + idx as i16,
                    mode,
                    clicked_item: None,
                },
            );
            let rej = drain_test_receiver(&mut rx);
            assert!(
                rej.iter().any(|pkt| matches!(
                    pkt,
                    PlayClientbound::ConfirmTransaction {
                        accepted: false,
                        ..
                    }
                )),
                "mode={mode} button={button} on virtual slot 2 must be rejected"
            );
        }
        assert_eq!(
            inner.dropped_items.len(),
            drops_before,
            "Q-drop on virtual slot 2 must NEVER spawn a dropped item"
        );
        assert!(p.cursor_item.lock().is_none());

        // 4. Insufficient XP (level 1 < cost 2): taking slot 2 MUST be rejected!
        p.state.write().xp_level = 1;
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 0,
                action_number: 20,
                mode: 0,
                clicked_item: None,
            },
        );
        let no_xp_pkts = drain_test_receiver(&mut rx);
        assert!(no_xp_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::ConfirmTransaction {
                action_number: 20,
                accepted: false,
                ..
            }
        )));
        assert!(p.cursor_item.lock().is_none());
        assert_eq!(p.state.read().xp_level, 1);

        // 5. Sufficient XP (level 5 >= cost 2): succeeds! Sharpness II on cursor, inputs consumed,
        //    XP deducted (5 -> 3), WindowProperty(54, 0, 0), "random.anvil_use" sound, block intact!
        p.state.write().xp_level = 5;
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 0,
                action_number: 21,
                mode: 0,
                clicked_item: None,
            },
        );
        let take_pkts = drain_test_receiver(&mut rx);
        assert_eq!(p.state.read().xp_level, 3, "XP must be deducted by 2 levels");
        let cur = p.cursor_item.lock().clone().expect("result on cursor");
        assert_eq!(cur.item_id, 276);
        assert_eq!(cur.enchants(), vec![(ench::SHARPNESS, 2)]);
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::Anvil {
                left: None,
                right: None,
                output: None,
                xp_cost: 0,
                ..
            })
        ));
        assert!(take_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ANVIL,
                property: 0,
                value: 0,
            }
        )));
        assert!(take_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "random.anvil_use"
        )));
        assert_eq!(
            inner.default_world().get_block_if_loaded(anvil_pos),
            Some(BlockState::new(block::ANVIL, 0)),
            "Anvil block must never be damaged/broken on use"
        );
        *p.cursor_item.lock() = None;

        // 6. RenameItem updates preview & cost, and shift-click output (`mode=1`) moves atomically.
        p.state
            .write()
            .inventory
            .set_slot(9, Some(ItemStack::new(276, 1, 0)));
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 3,
                button: 0,
                action_number: 22,
                mode: 1,
                clicked_item: None,
            },
        );
        let _ = drain_test_receiver(&mut rx);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::RenameItem {
                name: "  §b§lMid\x07Slayer  ".to_string(),
            },
        );
        let rename_pkts = drain_test_receiver(&mut rx);
        assert!(rename_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::WindowProperty {
                window_id: WINDOW_ID_ANVIL,
                property: 0,
                value: 1,
            }
        )));
        assert!(rename_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::SetSlot {
                window_id,
                slot: 2,
                item: Some(it),
            } if *window_id == WINDOW_ID_ANVIL as i8
                && it.display_name().as_deref() == Some("blMidSlayer")
        )));
        // Fill inventory completely -> shift-click output MUST fail atomically without consuming input/XP!
        {
            let mut st = p.state.write();
            for i in 9..45 {
                st.inventory.set_slot(i, Some(ItemStack::new(1, 64, 0)));
            }
        }
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 0,
                action_number: 23,
                mode: 1,
                clicked_item: None,
            },
        );
        assert_eq!(p.state.read().xp_level, 3, "full inv shift-click must NOT deduct XP");
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::Anvil {
                left: Some(_),
                output: Some(_),
                ..
            })
        ));
        // Free one slot -> shift-click output succeeds!
        p.state.write().inventory.set_slot(12, None);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 0,
                action_number: 24,
                mode: 1,
                clicked_item: None,
            },
        );
        assert_eq!(p.state.read().xp_level, 2);
        assert_eq!(
            p.state
                .read()
                .inventory
                .get_slot(12)
                .as_ref()
                .and_then(ItemStack::display_name)
                .as_deref(),
            Some("blMidSlayer")
        );

        // 7. Partial material repair + hotbar swap output (`mode=2, button=1`).
        clear_inv(&p);
        p.state.write().xp_level = 10;
        p.state
            .write()
            .inventory
            .set_slot(9, Some(ItemStack::new(276, 1, 400))); // needs 2 diamonds
        p.state
            .write()
            .inventory
            .set_slot(10, Some(ItemStack::new(264, 5, 0))); // 5 diamonds
        p.state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(4, 1, 0))); // occupied hotbar 0
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 3,
                button: 0,
                action_number: 25,
                mode: 1,
                clicked_item: None,
            },
        );
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 4,
                button: 0,
                action_number: 26,
                mode: 1,
                clicked_item: None,
            },
        );
        // Hotbar swap into occupied hotbar slot 0 -> rejected!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 0,
                action_number: 27,
                mode: 2,
                clicked_item: None,
            },
        );
        assert_eq!(p.state.read().xp_level, 10);
        // Hotbar swap into EMPTY hotbar slot 1 -> succeeds, consuming only 2 of 5 diamonds!
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 1,
                action_number: 28,
                mode: 2,
                clicked_item: None,
            },
        );
        assert_eq!(p.state.read().xp_level, 8);
        let repaired = p
            .state
            .read()
            .inventory
            .get_slot(HOTBAR_START + 1)
            .clone()
            .expect("repaired sword in hotbar 1");
        assert_eq!(repaired.item_id, 276);
        assert_eq!(repaired.damage, 0);
        assert!(matches!(
            *p.open_container.lock(),
            Some(OpenContainer::Anvil {
                left: None,
                right: Some(ref rem_diamonds),
                ..
            }) if rem_diamonds.item_id == 264 && rem_diamonds.count == 3
        ));

        // 8. Double-click gather (`mode=6`) on another slot MUST NOT gather virtual slot 2!
        clear_inv(&p);
        if let Some(OpenContainer::Anvil {
            ref mut left,
            ref mut right,
            ref mut rename_text,
            ref mut output,
            ref mut xp_cost,
            ref mut right_consumed,
            ..
        }) = *p.open_container.lock()
        {
            *left = Some(ItemStack::new(4, 1, 0));
            *right = None;
            *rename_text = "Bridge".to_string();
            let o = crate::anvil::compute_anvil_outcome(left, right, rename_text).unwrap();
            *output = o.result;
            *xp_cost = o.xp_cost;
            *right_consumed = o.right_consumed;
        }
        *p.cursor_item.lock() = Some(ItemStack::new(4, 1, 0).with_display_name("Bridge"));
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 5,
                button: 0,
                action_number: 29,
                mode: 6,
                clicked_item: None,
            },
        );
        assert_eq!(
            p.cursor_item.lock().as_ref().map(|c| c.count),
            Some(1),
            "mode=6 double-click must NEVER gather virtual slot 2"
        );
        *p.cursor_item.lock() = None;

        // 9. Survival >= 40 Too Expensive blocked even at level 100; Creative free combine bypasses!
        let heavy_left = with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[(ench::THORNS, 2)],
        );
        let heavy_right = with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[
                (ench::THORNS, 2),
                (ench::SILK_TOUCH, 1),
                (ench::INFINITY, 1),
                (ench::LOOTING, 3),
                (ench::FORTUNE, 3),
                (ench::FIRE_ASPECT, 2),
                (ench::LUCK_OF_THE_SEA, 3),
                (ench::LURE, 3),
            ],
        );
        if let Some(OpenContainer::Anvil {
            ref mut left,
            ref mut right,
            ref mut rename_text,
            ref mut output,
            ref mut xp_cost,
            ref mut right_consumed,
            ..
        }) = *p.open_container.lock()
        {
            *left = Some(heavy_left);
            *right = Some(heavy_right);
            rename_text.clear();
            let o = crate::anvil::compute_anvil_outcome(left, right, rename_text).unwrap();
            assert!(o.xp_cost >= 40);
            *output = o.result;
            *xp_cost = o.xp_cost;
            *right_consumed = o.right_consumed;
        }
        p.state.write().xp_level = 100;
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 0,
                action_number: 30,
                mode: 0,
                clicked_item: None,
            },
        );
        assert!(
            p.cursor_item.lock().is_none(),
            "Survival must reject xp_cost >= 40 (Too Expensive!) even at level 100"
        );
        assert_eq!(p.state.read().xp_level, 100);

        // Switch to Creative -> free combine succeeds even at level 0 and xp_cost >= 40!
        p.state.write().gamemode = GameMode::Creative;
        p.state.write().xp_level = 0;
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 2,
                button: 0,
                action_number: 31,
                mode: 0,
                clicked_item: None,
            },
        );
        assert!(
            p.cursor_item.lock().is_some(),
            "Creative mode must allow free combine regardless of XP level or >= 40 cost"
        );
        assert_eq!(p.state.read().xp_level, 0);
        *p.cursor_item.lock() = None;
        p.state.write().gamemode = GameMode::Survival;
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow {
                window_id: WINDOW_ID_ANVIL,
            },
        );

        // 10. Soft spectator (both Adventure invisible-flying AND Survival invulnerable) blocked
        //     from opening, clicking, AND RenameItem!
        let (soft, _soft_rx) =
            insert_handler_test_player(&inner, "SoftSpecAnvil", loc, GameMode::Survival);
        {
            let mut st = soft.state.write();
            st.abilities.invulnerable = true;
            st.abilities.allow_flying = true;
            st.abilities.flying = true;
        }
        soft.invisible.store(true, Ordering::Relaxed);
        handle_play_packet(
            &inner,
            &soft,
            PlayServerbound::PlayerBlockPlacement {
                location: anvil_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert!(
            soft.open_container.lock().is_none(),
            "Survival invulnerable soft spectator must not open anvil"
        );
        // Force-inject Anvil state -> RenameItem must close window without mutating!
        inner.set_player_open_container(
            &soft,
            Some(OpenContainer::Anvil {
                window_id: WINDOW_ID_ANVIL,
                pos: anvil_pos,
                world: inner.default_world_name.clone(),
                left: Some(ItemStack::new(276, 1, 0)),
                right: None,
                rename_text: String::new(),
                output: None,
                xp_cost: 0,
                right_consumed: 0,
            }),
        );
        soft.open_window_id.store(WINDOW_ID_ANVIL, Ordering::Release);
        handle_play_packet(
            &inner,
            &soft,
            PlayServerbound::RenameItem {
                name: "Blocked".to_string(),
            },
        );
        assert!(
            soft.open_container.lock().is_none(),
            "soft spectator RenameItem must close window"
        );
        // Adventure invisible-flying soft spectator also blocked from opening and ClickWindow!
        let (soft_adv, _soft_adv_rx) =
            insert_handler_test_player(&inner, "SoftAdvAnvil", loc, GameMode::Adventure);
        soft_adv.state.write().abilities.allow_flying = true;
        soft_adv.invisible.store(true, Ordering::Relaxed);
        handle_play_packet(
            &inner,
            &soft_adv,
            PlayServerbound::PlayerBlockPlacement {
                location: anvil_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert!(soft_adv.open_container.lock().is_none());
        inner.set_player_open_container(
            &soft_adv,
            Some(OpenContainer::Anvil {
                window_id: WINDOW_ID_ANVIL,
                pos: anvil_pos,
                world: inner.default_world_name.clone(),
                left: Some(ItemStack::new(276, 1, 0)),
                right: None,
                rename_text: String::new(),
                output: None,
                xp_cost: 0,
                right_consumed: 0,
            }),
        );
        soft_adv
            .open_window_id
            .store(WINDOW_ID_ANVIL, Ordering::Release);
        handle_play_packet(
            &inner,
            &soft_adv,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 0,
                button: 0,
                action_number: 40,
                mode: 0,
                clicked_item: None,
            },
        );
        assert!(
            soft_adv.open_container.lock().is_none(),
            "soft spectator ClickWindow must close window"
        );

        // 11. Lossless return of ONLY `left`/`right` (NEVER virtual `output`) on close,
        //     block break, distance > 8, world transfer, and death!
        let seed_anvil_with_preview = |player: &Arc<ConnectedPlayer>, world: &str| {
            assert!(inner.open_anvil(player.profile.uuid, world, anvil_pos));
            if let Some(OpenContainer::Anvil {
                ref mut left,
                ref mut right,
                ref mut output,
                ref mut xp_cost,
                ref mut right_consumed,
                ..
            }) = *player.open_container.lock()
            {
                *left = Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)]));
                *right = Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)]));
                let o = crate::anvil::compute_anvil_outcome(left, right, "").unwrap();
                *output = o.result; // virtual Sharpness II preview — must NEVER be returned!
                *xp_cost = o.xp_cost;
                *right_consumed = o.right_consumed;
            }
        };

        // 11a. CloseWindow returns ONLY 2 swords (left + right), NEVER the 3rd virtual preview sword!
        clear_inv(&p);
        seed_anvil_with_preview(&p, &inner.default_world_name);
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::CloseWindow {
                window_id: WINDOW_ID_ANVIL,
            },
        );
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 276), 2, "CloseWindow must return ONLY left+right (2), not virtual output (3)");

        // 11b. Block break (`set_block_in` replacing ANVIL with AIR) returns ONLY 2 swords!
        clear_inv(&p);
        seed_anvil_with_preview(&p, &inner.default_world_name);
        assert!(handle.set_block_in(&inner.default_world_name, anvil_pos, BlockState::AIR));
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 276), 2);
        inner
            .default_world()
            .set_block(anvil_pos, BlockState::new(block::ANVIL, 0));

        // 11c. Distance > 8 (`tick_open_anvils`) returns ONLY 2 swords!
        clear_inv(&p);
        seed_anvil_with_preview(&p, &inner.default_world_name);
        p.state.write().location = Location::new(30.5, 4.0, 0.5, 0.0, 0.0, true);
        crate::server::tick_open_anvils(&inner);
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 276), 2);
        p.state.write().location = loc;

        // 11d. World transfer returns ONLY 2 swords!
        let dest_w = Arc::new(a05777mc_world::World::new(
            "anvil_transfer_world",
            Arc::new(a05777mc_world::EmptyGenerator::new()),
            None,
            a05777mc_types::Difficulty::Normal,
            a05777mc_types::Dimension::Overworld,
        ));
        inner.worlds.register_world("anvil_transfer_world", dest_w);
        clear_inv(&p);
        seed_anvil_with_preview(&p, &inner.default_world_name);
        assert!(inner.transfer_player_world_internal(
            p.profile.uuid,
            "anvil_transfer_world",
            loc,
            false
        ));
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 276), 2);

        // 11e. Death (`keep_inventory = true`) returns ONLY 2 swords!
        let puuid = p.profile.uuid;
        inner.events.register::<a05777mc_plugin::PlayerDeathEvent, _>(
            "keep_inv_anvil_test",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == puuid {
                    ev.keep_inventory = true;
                }
            },
        );
        clear_inv(&p);
        seed_anvil_with_preview(&p, "anvil_transfer_world");
        inner.damage_player_internal(p.profile.uuid, 40.0, None, DamageCause::Void, true);
        assert!(p.open_container.lock().is_none());
        assert_eq!(count_item(&p, 276), 2);
    }

    #[tokio::test]
    async fn anvil_rename_item_while_slot0_empty_does_not_apply_stale_rename() {
        use crate::server::{ServerBuilder, WINDOW_ID_ANVIL};
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server");
        let inner = server.server_inner_for_test();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p, mut rx) = insert_handler_test_player(&inner, "RenameGuard", loc, GameMode::Survival);
        let anvil_pos = BlockPos::new(2, 4, 0);
        inner
            .default_world()
            .set_block(anvil_pos, BlockState::new(block::ANVIL, 0));

        assert!(inner.open_anvil(p.profile.uuid, &inner.default_world_name, anvil_pos));
        let _ = drain_test_receiver(&mut rx);

        // 1. Send RenameItem while slot 0 is empty -> rename_text must remain empty.
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::RenameItem {
                name: "Stale Name".to_string(),
            },
        );
        {
            let open = p.open_container.lock();
            match &*open {
                Some(OpenContainer::Anvil {
                    left,
                    rename_text,
                    output,
                    xp_cost,
                    ..
                }) => {
                    assert!(left.is_none());
                    assert!(
                        rename_text.is_empty(),
                        "RenameItem with empty slot 0 must not store stale rename_text"
                    );
                    assert!(output.is_none());
                    assert_eq!(*xp_cost, 0);
                }
                other => panic!("expected open Anvil, got {other:?}"),
            }
        }

        // 2. Place a Diamond Sword into slot 0 via shift-click from inventory slot 9 (window slot 3).
        p.state
            .write()
            .inventory
            .set_slot(9, Some(ItemStack::new(276, 1, 0)));
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 3,
                button: 0,
                action_number: 1,
                mode: 1,
                clicked_item: None,
            },
        );
        {
            let open = p.open_container.lock();
            match &*open {
                Some(OpenContainer::Anvil {
                    left,
                    rename_text,
                    output,
                    xp_cost,
                    ..
                }) => {
                    assert_eq!(left.as_ref().map(|it| it.item_id), Some(276));
                    assert!(rename_text.is_empty());
                    assert!(
                        output.is_none(),
                        "placing Diamond Sword into slot 0 must NOT produce a stale rename output"
                    );
                    assert_eq!(*xp_cost, 0);
                }
                other => panic!("expected open Anvil, got {other:?}"),
            }
        }

        // 3. Defense-in-depth: even if rename_text were somehow non-empty while slot 0 is None,
        //    a None -> Some(...) transition in handle_anvil_click must clear rename_text.
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 0,
                button: 0,
                action_number: 2,
                mode: 1,
                clicked_item: None,
            },
        );
        {
            let mut open = p.open_container.lock();
            if let Some(OpenContainer::Anvil {
                left, rename_text, ..
            }) = &mut *open
            {
                assert!(left.is_none());
                *rename_text = "Injected Stale".to_string();
            }
        }
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_ANVIL,
                slot: 3,
                button: 0,
                action_number: 3,
                mode: 1,
                clicked_item: None,
            },
        );
        {
            let open = p.open_container.lock();
            match &*open {
                Some(OpenContainer::Anvil {
                    left,
                    rename_text,
                    output,
                    xp_cost,
                    ..
                }) => {
                    assert_eq!(left.as_ref().map(|it| it.item_id), Some(276));
                    assert!(
                        rename_text.is_empty(),
                        "None -> Some(...) slot 0 transition must clear stale rename_text"
                    );
                    assert!(output.is_none());
                    assert_eq!(*xp_cost, 0);
                }
                other => panic!("expected open Anvil, got {other:?}"),
            }
        }

        // 4. Sending RenameItem AFTER Diamond Sword is in slot 0 works normally.
        handle_play_packet(
            &inner,
            &p,
            PlayServerbound::RenameItem {
                name: "Sky Edge".to_string(),
            },
        );
        {
            let open = p.open_container.lock();
            match &*open {
                Some(OpenContainer::Anvil {
                    rename_text,
                    output,
                    xp_cost,
                    ..
                }) => {
                    assert_eq!(rename_text, "Sky Edge");
                    assert_eq!(
                        output.as_ref().and_then(|it| it.display_name()).as_deref(),
                        Some("Sky Edge")
                    );
                    assert_eq!(*xp_cost, 1);
                }
                other => panic!("expected open Anvil, got {other:?}"),
            }
        }
    }
}
