//! Module A — Quick Deposit: left-click chests or ender chests with BedWars currencies
//! (`Iron`, `Gold`, `Diamond`, `Emerald`) to deposit immediately.

use crate::config::BwAddonsConfig;
use crate::helpers::active_playing_player;
use a05777mc_bedwars_api::{BedwarsApi, TeamColor};
use a05777mc_plugin::{
    Cancellable, EventPriority, PlayerInteractEvent, PluginContext, ServerHandle,
};
use a05777mc_types::{BlockPos, ChatComponent, ItemStack, Location, ServerLanguage};
use std::sync::Arc;
use uuid::Uuid;

const MAX_DEPOSIT_REACH_SQ: f64 = 36.0; // 6.0 blocks

fn currency_name(item_id: i16, lang: ServerLanguage) -> Option<&'static str> {
    match item_id {
        265 => Some(lang.tr("铁锭", "Iron")),
        266 => Some(lang.tr("金锭", "Gold")),
        264 => Some(lang.tr("钻石", "Diamond")),
        388 => Some(lang.tr("绿宝石", "Emerald")),
        _ => None,
    }
}

fn chest_location(pos: BlockPos) -> Location {
    Location::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
        0.0,
        0.0,
        true,
    )
}

fn is_allowed_team_chest(
    bw: &dyn BedwarsApi,
    arena_id: &str,
    my_team: TeamColor,
    pos: BlockPos,
) -> bool {
    if let Some((min, max)) = bw.arena_bounds(arena_id) {
        if pos.x < min.x
            || pos.x > max.x
            || pos.y < min.y
            || pos.y > max.y
            || pos.z < min.z
            || pos.z > max.z
        {
            return false;
        }
    }
    let spawns = bw.arena_team_spawns(arena_id);
    if spawns.is_empty() {
        return true;
    }
    let chest_loc = chest_location(pos);
    let Some((_, my_spawn, my_forge)) = spawns.iter().find(|(t, _, _)| *t == my_team) else {
        return false;
    };
    let my_dist_sq = chest_loc
        .distance_squared(my_spawn)
        .min(chest_loc.distance_squared(my_forge));
    // Must be near own island base (<= 20 blocks) and closer to own base than any alive enemy team
    if my_dist_sq > 400.0 {
        return false;
    }
    let snap_opt = bw.get_arena(arena_id);
    for (other_team, o_spawn, o_forge) in &spawns {
        if *other_team == my_team {
            continue;
        }
        let eliminated = snap_opt
            .as_ref()
            .and_then(|s| s.teams.iter().find(|t| t.color == *other_team))
            .is_some_and(|t| t.eliminated);
        if eliminated {
            continue;
        }
        let enemy_dist_sq = chest_loc
            .distance_squared(o_spawn)
            .min(chest_loc.distance_squared(o_forge));
        if enemy_dist_sq <= my_dist_sq {
            return false;
        }
    }
    true
}

fn is_near_enemy_base(
    bw: &dyn BedwarsApi,
    arena_id: &str,
    my_team: TeamColor,
    pos: BlockPos,
) -> bool {
    let spawns = bw.arena_team_spawns(arena_id);
    if spawns.is_empty() {
        return false;
    }
    let chest_loc = chest_location(pos);
    spawns.iter().any(|(other_team, o_spawn, o_forge)| {
        *other_team != my_team
            && chest_loc
                .distance_squared(o_spawn)
                .min(chest_loc.distance_squared(o_forge))
                <= 400.0
    })
}

fn refund_remainder(
    server: &dyn ServerHandle,
    uuid: Uuid,
    world: &str,
    loc: Location,
    held_slot_idx: usize,
    remainder: ItemStack,
) {
    if remainder.is_empty() {
        return;
    }
    if let Err(unplaced) = server.give_item_preferring_slot(uuid, held_slot_idx, remainder) {
        server.spawn_dropped_item(world, loc, unplaced);
    }
}

/// Registers the global Quick Deposit listener for active BedWars players.
pub fn register(ctx: &PluginContext, config: &BwAddonsConfig, bw: Arc<dyn BedwarsApi>) {
    if !config.quick_deposit_enabled {
        return;
    }

    let server = Arc::clone(&ctx.server);
    ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Normal, move |ev| {
        if ev.is_cancelled() || ev.is_right_click {
            return;
        }
        let Some(pos) = ev.clicked_block else {
            return;
        };
        let Some(stack) = ev.item.as_ref() else {
            return;
        };
        if stack.is_empty() {
            return;
        }
        let lang = server.language();
        let Some(cname) = currency_name(stack.item_id, lang) else {
            return;
        };
        let Some((arena_id, snap)) = active_playing_player(&*bw, &*server, ev.uuid) else {
            return;
        };
        let chest_center = chest_location(pos);
        let dist_sq = snap.location.distance_squared(&chest_center);
        if !dist_sq.is_finite() || dist_sq > MAX_DEPOSIT_REACH_SQ {
            return;
        }

        let block_id = server.get_block_in(&snap.world, pos).block_id();
        let (is_ender, container_name, full_msg) = match block_id {
            130 => (
                true,
                lang.tr("末影箱", "Ender Chest"),
                lang.tr("§c你的末影箱已满！", "§cYour Ender Chest is full!"),
            ),
            54 | 146 => {
                let Some(my_team) = bw.player_team(ev.uuid) else {
                    return;
                };
                if !is_allowed_team_chest(&*bw, &arena_id, my_team, pos) {
                    if is_near_enemy_base(&*bw, &arena_id, my_team, pos) {
                        let _ = server.send_message(
                            ev.uuid,
                            ChatComponent::from_legacy_str(lang.tr(
                                "§c只能向自己队伍基地的箱子快捷存入资源！",
                                "§cYou can only quick-deposit into your own team's base chest!",
                            )),
                        );
                        ev.set_cancelled(true);
                    }
                    return;
                }
                (
                    false,
                    lang.tr("箱子", "Chest"),
                    lang.tr("§c该箱子已满！", "§cThat chest is full!"),
                )
            }
            _ => return,
        };

        let held_slot_idx = 36usize + usize::from(snap.held_slot.min(8));
        // Atomically deduct the matching currency from the held slot FIRST before depositing.
        // Prevents forge-pickup clobber, hotbar-swap item destruction, and concurrent death duplication.
        let Some(taken) = server.take_matching_slot(
            snap.uuid,
            held_slot_idx,
            stack.item_id,
            stack.damage,
            stack.count,
        ) else {
            return;
        };

        // Re-verify player is still alive/playing in the same arena and world after atomic deduction.
        let still_active = active_playing_player(&*bw, &*server, snap.uuid).is_some_and(
            |(cur_arena, cur_snap)| cur_arena == arena_id && cur_snap.world == snap.world,
        );
        if !still_active {
            return;
        }

        let taken_count = taken.count;
        let res = if is_ender {
            server.deposit_to_ender_chest(snap.uuid, taken)
        } else {
            server.deposit_to_chest(&snap.world, pos, taken)
        };

        match res {
            Ok(()) => {
                let msg = if lang.is_en() {
                    format!("§aDeposited {taken_count} {cname} into {container_name}.")
                } else {
                    format!("§a已将 {taken_count} 个{cname}存入{container_name}。")
                };
                let _ = server.send_message(snap.uuid, ChatComponent::from_legacy_str(&msg));
                server.play_sound(snap.uuid, "random.chestclosed", snap.location, 1.0, 1.0);
                ev.set_cancelled(true);
            }
            Err(remainder) => {
                let deposited = taken_count.saturating_sub(remainder.count);
                let can_refund = active_playing_player(&*bw, &*server, snap.uuid).is_some_and(
                    |(cur_arena, cur_snap)| cur_arena == arena_id && cur_snap.world == snap.world,
                );
                if can_refund {
                    refund_remainder(
                        &*server,
                        snap.uuid,
                        &snap.world,
                        snap.location,
                        held_slot_idx,
                        remainder,
                    );
                }
                if deposited > 0 {
                    let msg = if lang.is_en() {
                        format!("§aDeposited {deposited} {cname} into {container_name}.")
                    } else {
                        format!("§a已将 {deposited} 个{cname}存入{container_name}。")
                    };
                    let _ = server.send_message(snap.uuid, ChatComponent::from_legacy_str(&msg));
                    server.play_sound(snap.uuid, "random.chestclosed", snap.location, 1.0, 1.0);
                }
                let _ = server.send_message(snap.uuid, ChatComponent::from_legacy_str(full_msg));
                ev.set_cancelled(true);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::PlayerSnapshot;
    use a05777mc_types::EntityId;
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    fn test_player(mock: &MockServerHandle) -> (Uuid, Location) {
        let uuid = Uuid::new_v4();
        let loc = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            uuid,
            "Tester",
            loc,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565)),
        ));
        (uuid, loc)
    }

    #[test]
    fn refund_remainder_preserves_swapped_slot_and_merges_matching_stack() {
        let mock = MockServerHandle::new();
        let (uuid, loc) = test_player(&mock);

        // Case 1: Held slot was swapped to a sword -> must NOT overwrite sword, refund via give_item
        mock.set_player_slot(uuid, 36, Some(ItemStack::new(268, 1, 0)));
        refund_remainder(&mock, uuid, "world", loc, 36, ItemStack::new(265, 10, 0));
        assert_eq!(mock.get_player_slot(uuid, 36).unwrap().item_id, 268);
        assert_eq!(mock.get_player_slot(uuid, 37).unwrap().item_id, 265);
        assert_eq!(mock.get_player_slot(uuid, 37).unwrap().count, 10);

        // Case 2: Held slot has 60 matching iron -> merge 4 into held slot, overflow 6 to give_item
        mock.clear_inventory(uuid);
        mock.set_player_slot(uuid, 36, Some(ItemStack::new(265, 60, 0)));
        refund_remainder(&mock, uuid, "world", loc, 36, ItemStack::new(265, 10, 0));
        assert_eq!(mock.get_player_slot(uuid, 36).unwrap().count, 64);
        assert_eq!(mock.get_player_slot(uuid, 37).unwrap().item_id, 265);
        assert_eq!(mock.get_player_slot(uuid, 37).unwrap().count, 6);

        // Case 3: Entire inventory full with unstackable items -> falls back to world drop
        for slot in 9..45 {
            mock.set_player_slot(uuid, slot, Some(ItemStack::new(268, 1, 0)));
        }
        refund_remainder(&mock, uuid, "world", loc, 36, ItemStack::new(264, 3, 0));
        assert!(mock
            .active_drops()
            .values()
            .any(|d| d.item.item_id == 264 && d.item.count == 3));
    }
}
