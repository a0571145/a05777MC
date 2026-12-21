//! Module B — Rush Mode: auto 3-layer bed defense, Tier-4 custom forge rates,
//! and Fast Bridge directional block extension with obstacle & player AABB stops.

use crate::config::BwAddonsConfig;
use crate::helpers::active_playing_player;
use dashmap::DashMap;
use parking_lot::Mutex;
use a05777mc_bedwars_api::{
    BedwarsApi, BedwarsGameEndEvent, BedwarsGameStartEvent, BedwarsPlayerKillEvent,
    BedwarsPlayerLeaveArenaEvent, ForgeRatesOverride, TeamColor,
};
use a05777mc_plugin::{
    AuthApi, BlockBreakEvent, BlockPlaceEvent, Cancellable, CommandContext, CommandHandler,
    CommandSender, CommandSpec, EventPriority, PlayerDamageEvent, PlayerDeathEvent,
    PlayerInteractEntityEvent, PlayerInteractEvent, PlayerQuitEvent, PluginContext, ServerHandle,
    TaskId, TaskScheduler,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, GameMode, ItemStack, Location, ServerLanguage,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

const ARM_SWING_SUPPRESS_WINDOW: Duration = Duration::from_millis(150);

const NEIGHBORS_6: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

const fn is_bridge_block_item(item_id: i16) -> bool {
    matches!(
        item_id,
        1 | 4 | 5 | 20 | 24 | 35 | 45 | 82 | 95 | 98 | 121 | 159 | 172
    )
}

const fn is_replaceable_for_bridge(state: BlockState) -> bool {
    state.is_air() || matches!(state.block_id(), 31 | 32 | 51 | 78 | 106)
}

fn is_rush_arena(cfg: &BwAddonsConfig, bw: &dyn BedwarsApi, arena_id: &str) -> bool {
    cfg.is_rush(arena_id)
        || bw
            .get_arena(arena_id)
            .is_some_and(|snap| snap.mode.as_str().eq_ignore_ascii_case("rush"))
}

fn in_bounds(pos: BlockPos, bounds: Option<(BlockPos, BlockPos)>) -> bool {
    let Some((min, max)) = bounds else {
        return true;
    };
    pos.x >= min.x
        && pos.x <= max.x
        && pos.y >= min.y
        && pos.y <= max.y
        && pos.z >= min.z
        && pos.z <= max.z
}

fn is_protected_spot(
    bw: &dyn BedwarsApi,
    arena_id: &str,
    pos: BlockPos,
    spawns: &[(TeamColor, Location, Location)],
    beds: &HashSet<BlockPos>,
) -> bool {
    if beds.contains(&pos) || bw.is_protected_placement(arena_id, pos) {
        return true;
    }
    let loc = Location::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
        0.0,
        0.0,
        true,
    );
    spawns
        .iter()
        .any(|(_, s, f)| loc.distance_squared(s) <= 4.0 || loc.distance_squared(f) <= 4.0)
}

fn consume_matching_block(
    server: &dyn ServerHandle,
    uuid: Uuid,
    held_slot: u8,
    item_id: i16,
    meta: i16,
) -> Option<ItemStack> {
    let preferred = 36usize + usize::from(held_slot.min(8));
    // Atomically consume 1 matching block from the held hotbar slot first, then slots 9..45.
    let slot_order = std::iter::once(preferred).chain((9..45).filter(|&idx| idx != preferred));
    for idx in slot_order {
        if let Some(taken) = server.consume_one_from_slot_if(uuid, idx, item_id, Some(meta)) {
            return Some(taken);
        }
    }
    None
}

fn cancel_active_bridge(
    active_bridges: &DashMap<Uuid, (TaskId, String)>,
    scheduler: &TaskScheduler,
    uuid: Uuid,
) {
    if let Some((_, (tid, _))) = active_bridges.remove(&uuid) {
        scheduler.cancel(tid);
    }
}

#[allow(clippy::too_many_arguments)]
fn set_fast_bridge_enabled(
    fast_bridge: &DashMap<Uuid, String>,
    active_bridges: &DashMap<Uuid, (TaskId, String)>,
    scheduler: &TaskScheduler,
    server: &dyn ServerHandle,
    uuid: Uuid,
    arena_id: String,
    location: Location,
    enable: bool,
) {
    let lang = server.language();
    if enable {
        fast_bridge.insert(uuid, arena_id);
        let _ = server.send_message(
            uuid,
            ChatComponent::from_legacy_str(lang.tr(
                "§a极速搭桥：§2已开启",
                "§aFast Bridge: §2ENABLED",
            )),
        );
        let _ = server.send_action_bar(
            uuid,
            ChatComponent::from_legacy_str(lang.tr(
                "§a极速搭桥：§2已开启 §7（侧向放置自动延伸）",
                "§aFast Bridge: §2ENABLED §7(Place sideways to auto-bridge)",
            )),
        );
        server.play_sound(uuid, "random.orb", location, 0.8, 1.4);
    } else {
        fast_bridge.remove(&uuid);
        cancel_active_bridge(active_bridges, scheduler, uuid);
        let _ = server.send_message(
            uuid,
            ChatComponent::from_legacy_str(lang.tr(
                "§a极速搭桥：§c已关闭",
                "§aFast Bridge: §cDISABLED",
            )),
        );
        let _ = server.send_action_bar(
            uuid,
            ChatComponent::from_legacy_str(lang.tr(
                "§a极速搭桥：§c已关闭",
                "§aFast Bridge: §cDISABLED",
            )),
        );
        server.play_sound(uuid, "random.click", location, 0.8, 0.8);
    }
}

struct FastBridgeCommand {
    config: BwAddonsConfig,
    bw: Arc<dyn BedwarsApi>,
    fast_bridge: Arc<DashMap<Uuid, String>>,
    active_bridges: Arc<DashMap<Uuid, (TaskId, String)>>,
    scheduler: Arc<TaskScheduler>,
    language: ServerLanguage,
}

impl CommandHandler for FastBridgeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "fb".to_string(),
            aliases: vec!["fastbridge".to_string(), "bridge".to_string()],
            description: self
                .language
                .tr(
                    "在极速起床模式中开关快速搭桥功能",
                    "Toggle Fast Bridge in Rush BedWars",
                )
                .to_string(),
            usage: "/fb [on|off|status]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let CommandSender::Player { uuid, .. } = ctx.sender else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c该指令仅限玩家在游戏中执行。",
                "§cThis command can only be executed by a player in-game.",
            )));
            return Ok(());
        };
        let Some((arena_id, snap)) = active_playing_player(&*self.bw, &*ctx.server, uuid) else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c仅可在进行中的极速起床对局内使用极速搭桥！",
                "§cYou can only use Fast Bridge during an active Rush BedWars match!",
            )));
            return Ok(());
        };
        if !is_rush_arena(&self.config, &*self.bw, &arena_id) {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c当前房间未启用极速起床模式！",
                "§cRush Mode is not enabled in this arena!",
            )));
            return Ok(());
        }
        if self.config.fast_bridge_max_blocks == 0 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c当前服务器已关闭极速搭桥功能！",
                "§cFast Bridge is currently disabled on this server!",
            )));
            return Ok(());
        }
        let currently_on = self.fast_bridge.get(&uuid).is_some_and(|a| *a == arena_id);
        let sub = ctx.args.first().map(|s| s.to_ascii_lowercase());
        match sub.as_deref() {
            None | Some("toggle") => {
                set_fast_bridge_enabled(
                    &self.fast_bridge,
                    &self.active_bridges,
                    &self.scheduler,
                    &*ctx.server,
                    uuid,
                    arena_id,
                    snap.location,
                    !currently_on,
                );
            }
            Some("on" | "enable" | "open" | "开" | "开启") => {
                set_fast_bridge_enabled(
                    &self.fast_bridge,
                    &self.active_bridges,
                    &self.scheduler,
                    &*ctx.server,
                    uuid,
                    arena_id,
                    snap.location,
                    true,
                );
            }
            Some("off" | "disable" | "close" | "关" | "关闭") => {
                set_fast_bridge_enabled(
                    &self.fast_bridge,
                    &self.active_bridges,
                    &self.scheduler,
                    &*ctx.server,
                    uuid,
                    arena_id,
                    snap.location,
                    false,
                );
            }
            Some("status" | "state" | "状态") => {
                let msg = if currently_on {
                    lang.tr("§a极速搭桥：§2已开启", "§aFast Bridge: §2ENABLED")
                } else {
                    lang.tr("§a极速搭桥：§c已关闭", "§aFast Bridge: §cDISABLED")
                };
                ctx.reply(ChatComponent::from_legacy_str(msg));
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§e用法：/fb [on|off|status] §7（或手持方块左键空气切换）",
                    "§eUsage: /fb [on|off|status] §7(or left-click air with a block to toggle)",
                )));
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() <= 1 {
            let prefix = ctx
                .args
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            ["on", "off", "status"]
                .into_iter()
                .filter(|opt| opt.starts_with(&prefix))
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        }
    }
}

/// Wraps an active team's bed in 3 layers at/above bed Y without leaking through solid walls
/// or encasing team spawns/forges:
/// Layer 1: Oak Planks (`5:0`), Layer 2: Team Wool (`35:meta`), Layer 3: Team Glass (`95:meta`).
#[allow(clippy::too_many_arguments)]
fn protect_bed(
    arena_id: &str,
    world: &str,
    bed: (TeamColor, BlockPos, BlockPos),
    bounds: Option<(BlockPos, BlockPos)>,
    team_spawns: &[(TeamColor, Location, Location)],
    all_bed_blocks: &HashSet<BlockPos>,
    bw: &dyn BedwarsApi,
    server: &dyn ServerHandle,
) {
    let (color, foot, head) = bed;
    let min_y = foot.y.min(head.y);
    let mut visited: HashSet<BlockPos> = [foot, head].into_iter().collect();
    let mut frontier: Vec<BlockPos> = vec![foot, head];
    let mut changes: Vec<(BlockPos, BlockState)> = Vec::new();

    let layers = [
        BlockState::new(5, 0),
        BlockState::new(35, color.wool_meta()),
        BlockState::new(95, color.wool_meta()),
    ];

    for layer_state in layers {
        let mut next_frontier = Vec::new();
        for origin in frontier {
            for (dx, dy, dz) in NEIGHBORS_6 {
                let candidate = BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
                if candidate.y < min_y
                    || !(0..256).contains(&candidate.y)
                    || !in_bounds(candidate, bounds)
                    || is_protected_spot(bw, arena_id, candidate, team_spawns, all_bed_blocks)
                    || !visited.insert(candidate)
                {
                    continue;
                }
                // Only expand through open air so protection never bleeds past solid walls.
                if server.get_block_in(world, candidate).is_air() {
                    changes.push((candidate, layer_state));
                    next_frontier.push(candidate);
                }
            }
        }
        frontier = next_frontier;
    }

    if !changes.is_empty() {
        let positions: Vec<BlockPos> = changes.iter().map(|&(pos, _)| pos).collect();
        // Notify anticheat BEFORE writing world blocks so concurrent movement threads never hit a Phase race.
        server.notify_block_placed_for_anticheat(world, &positions);
        if server.set_blocks_batch(world, &changes) > 0 {
            let _ = bw.register_placed_blocks_batch(arena_id, &positions);
        }
    }
}

fn cardinal_step(against: BlockPos, placed: BlockPos) -> Option<(i32, i32, i32)> {
    let dx = placed.x.checked_sub(against.x)?;
    let dy = placed.y.checked_sub(against.y)?;
    let dz = placed.z.checked_sub(against.z)?;
    // Horizontal cardinal directions only so floor placements never build vertical pillars.
    if dy != 0 {
        return None;
    }
    let manhattan = dx.checked_abs()?.checked_add(dz.checked_abs()?)?;
    if manhattan == 1 {
        Some((dx, 0, dz))
    } else {
        None
    }
}

fn has_player_aabb_overlap(
    world: &str,
    target: BlockPos,
    placer_uuid: Uuid,
    server: &dyn ServerHandle,
) -> bool {
    let bx = f64::from(target.x) + 0.5;
    let by = f64::from(target.y);
    let bz = f64::from(target.z) + 0.5;
    server.online_players_in_world(world).into_iter().any(|p| {
        if p.gamemode == GameMode::Spectator {
            return false;
        }
        if p.uuid == placer_uuid {
            // Shrunken torso/head core box for the placer (matching `handler.rs`) so
            // edge-bridging, walking backward, or standing on slabs never falsely aborts
            // the placer's own bridge and drops them into the void.
            (p.location.x - bx).abs() < 0.65
                && (p.location.z - bz).abs() < 0.65
                && p.location.y + 0.45 < by + 1.0
                && p.location.y + 1.55 > by
        } else {
            // Full 0.6 x 1.8 AABB for all other players so bridges never suffocate teammates/enemies.
            (p.location.x - bx).abs() < 0.8
                && (p.location.z - bz).abs() < 0.8
                && p.location.y < by + 1.0
                && p.location.y + 1.8 > by
        }
    })
}

/// Registers Rush BedProtector, ForgeUpgrader, and FastBridge listeners and `/fb` command.
pub fn register(ctx: &PluginContext, config: &BwAddonsConfig, bw: Arc<dyn BedwarsApi>) {
    // Maps player UUID -> arena_id where Fast Bridge is toggled ON.
    let fast_bridge: Arc<DashMap<Uuid, String>> = Arc::new(DashMap::new());
    // Tracks at most ONE active Fast Bridge timer task per player: uuid -> (task_id, arena_id).
    let active_bridges: Arc<DashMap<Uuid, (TaskId, String)>> = Arc::new(DashMap::new());
    // Tracks recent combat attack / block break timestamps to suppress accidental Animation toggles.
    let recent_combat_or_break: Arc<DashMap<Uuid, Instant>> = Arc::new(DashMap::new());

    // Register `/fb` (`/fastbridge`, `/bridge`) command so players can toggle Fast Bridge anytime.
    ctx.register_command(Arc::new(FastBridgeCommand {
        config: config.clone(),
        bw: Arc::clone(&bw),
        fast_bridge: Arc::clone(&fast_bridge),
        active_bridges: Arc::clone(&active_bridges),
        scheduler: Arc::clone(&ctx.scheduler),
        language: ctx.server.language(),
    }));

    // 1. Game start: 3-layer bed wrap + Tier-4 Rush forge rates + player onboarding hint
    let cfg_start = config.clone();
    let bw_start = Arc::clone(&bw);
    let srv_start = Arc::clone(&ctx.server);
    ctx.register_listener::<BedwarsGameStartEvent, _>(EventPriority::Normal, move |ev| {
        if !is_rush_arena(&cfg_start, &*bw_start, &ev.arena_id) {
            return;
        }
        let Some(arena_snap) = bw_start.get_arena(&ev.arena_id) else {
            return;
        };
        let Some(world) = bw_start.arena_world(&ev.arena_id).or_else(|| {
            arena_snap
                .teams
                .iter()
                .flat_map(|t| t.alive_players.iter().chain(t.total_players.iter()))
                .find_map(|pid| srv_start.get_player(*pid).map(|s| s.world))
        }) else {
            return;
        };
        let bounds = bw_start.arena_bounds(&ev.arena_id);
        let team_spawns = bw_start.arena_team_spawns(&ev.arena_id);
        let beds = bw_start.arena_team_beds(&ev.arena_id);
        let all_bed_blocks: HashSet<BlockPos> = beds
            .iter()
            .flat_map(|(_, foot, head)| [*foot, *head])
            .collect();

        let rush_rates = ForgeRatesOverride {
            iron_ticks: 20,
            iron_amount: 4,
            iron_cap: 120,
            gold_ticks: 40,
            gold_amount: 4,
            gold_cap: 80,
            emerald_ticks: Some(200),
            emerald_amount: 2,
            emerald_cap: 20,
        };

        for &(color, foot, head) in &beds {
            protect_bed(
                &ev.arena_id,
                &world,
                (color, foot, head),
                bounds,
                &team_spawns,
                &all_bed_blocks,
                &*bw_start,
                &*srv_start,
            );
            bw_start.set_team_forge_rates(&ev.arena_id, color, rush_rates);
            bw_start.set_team_upgrade_level(&ev.arena_id, color, "iron_forge", 4);
        }

        if cfg_start.fast_bridge_max_blocks > 0 {
            let lang = srv_start.language();
            let start_tip_str = if lang.is_en() {
                format!(
                    "§e[Rush Mode] §f3-layer bed defense & Max Forge activated! §aLeft-click air with a block or run §e/fb §ato toggle Fast Bridge §7(up to {} blocks)",
                    cfg_start.fast_bridge_max_blocks
                )
            } else {
                format!(
                    "§e[极速起床] §f已自动三层包床并激活满级熔炉！§a手持方块左键空气或输入 §e/fb §a切换快速搭桥§7（最多延伸 {} 格）",
                    cfg_start.fast_bridge_max_blocks
                )
            };
            let start_tip = ChatComponent::from_legacy_str(&start_tip_str);
            let action_tip = ChatComponent::from_legacy_str(lang.tr(
                "§e极速起床 §7| §a手持方块左键空气或输入 /fb 开启快速搭桥",
                "§eRush Mode §7| §aLeft-click air with a block or run /fb to toggle Fast Bridge",
            ));
            let mut notified = HashSet::new();
            for pid in arena_snap
                .teams
                .iter()
                .flat_map(|t| t.alive_players.iter().copied())
            {
                if notified.insert(pid) {
                    let _ = srv_start.send_message(pid, start_tip.clone());
                    let _ = srv_start.send_action_bar(pid, action_tip.clone());
                }
            }
        }
    });

    // 2. Track recent attacks, block breaks/places, and block/entity interactions to ignore
    //    trailing arm-swing Animation packets within 150ms.
    let rcb_dmg = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<PlayerDamageEvent, _>(EventPriority::Monitor, move |ev| {
        if let Some(attacker) = ev.attacker {
            rcb_dmg.insert(attacker, Instant::now());
        }
    });

    let rcb_brk = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<BlockBreakEvent, _>(EventPriority::Monitor, move |ev| {
        rcb_brk.insert(ev.uuid, Instant::now());
    });

    let rcb_plc = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<BlockPlaceEvent, _>(EventPriority::Monitor, move |ev| {
        rcb_plc.insert(ev.uuid, Instant::now());
    });

    let rcb_ent = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<PlayerInteractEntityEvent, _>(EventPriority::Monitor, move |ev| {
        rcb_ent.insert(ev.uuid, Instant::now());
    });

    let rcb_int = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Monitor, move |ev| {
        if ev.is_right_click || ev.clicked_block.is_some() {
            rcb_int.insert(ev.uuid, Instant::now());
        }
    });

    // 3. Left-click air holding a valid building block toggles Fast Bridge
    let cfg_toggle = config.clone();
    let bw_toggle = Arc::clone(&bw);
    let srv_toggle = Arc::clone(&ctx.server);
    let fb_toggle = Arc::clone(&fast_bridge);
    let ab_toggle = Arc::clone(&active_bridges);
    let sched_toggle = Arc::clone(&ctx.scheduler);
    let rcb_toggle = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Normal, move |ev| {
        if ev.is_cancelled()
            || ev.is_right_click
            || ev.clicked_block.is_some()
            || cfg_toggle.fast_bridge_max_blocks == 0
        {
            return;
        }
        let Some(stack) = ev.item.as_ref() else {
            return;
        };
        if stack.is_empty() || !is_bridge_block_item(stack.item_id) {
            return;
        }
        if rcb_toggle
            .get(&ev.uuid)
            .is_some_and(|t| t.elapsed() < ARM_SWING_SUPPRESS_WINDOW)
        {
            return;
        }
        let Some((arena_id, snap)) = active_playing_player(&*bw_toggle, &*srv_toggle, ev.uuid)
        else {
            return;
        };
        if !is_rush_arena(&cfg_toggle, &*bw_toggle, &arena_id) {
            return;
        }

        let currently_on = fb_toggle.get(&ev.uuid).is_some_and(|a| *a == arena_id);
        set_fast_bridge_enabled(
            &fb_toggle,
            &ab_toggle,
            &sched_toggle,
            &*srv_toggle,
            ev.uuid,
            arena_id,
            snap.location,
            !currently_on,
        );
    });

    // 4. BlockPlaceEvent extends up to `fast_bridge_max_blocks` along cardinal direction
    let cfg_place = config.clone();
    let bw_place = Arc::clone(&bw);
    let srv_place = Arc::clone(&ctx.server);
    let services_place = Arc::clone(&ctx.services);
    let fb_place = Arc::clone(&fast_bridge);
    let ab_place = Arc::clone(&active_bridges);
    let sched_place = Arc::clone(&ctx.scheduler);
    let plugin_id = ctx.plugin_id.clone();
    ctx.register_listener::<BlockPlaceEvent, _>(EventPriority::Monitor, move |ev| {
        if ev.is_cancelled() || cfg_place.fast_bridge_max_blocks == 0 {
            return;
        }
        if services_place
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|a| a.is_locked(ev.uuid))
        {
            return;
        }
        // Fast-path: skip non-Fast-Bridge players immediately before any BedwarsApi/arena lock calls.
        let Some(fb_arena) = fb_place.get(&ev.uuid).map(|a| a.clone()) else {
            return;
        };
        let placed_item_id = ev.new_state.block_id() as i16;
        if !is_bridge_block_item(placed_item_id) {
            return;
        }
        let Some((dx, dy, dz)) = cardinal_step(ev.placed_against, ev.pos) else {
            return;
        };
        let Some((arena_id, snap)) = active_playing_player(&*bw_place, &*srv_place, ev.uuid)
        else {
            return;
        };
        if fb_arena != arena_id {
            return;
        }
        if !is_rush_arena(&cfg_place, &*bw_place, &arena_id) {
            return;
        }

        // Ensure at most one active Fast Bridge timer runs per player at any time.
        cancel_active_bridge(&ab_place, &sched_place, ev.uuid);

        let world = snap.world;
        let player_uuid = ev.uuid;
        let origin = ev.pos;
        let block_state = ev.new_state;
        let item_meta = i16::from(block_state.metadata());
        let max_blocks = cfg_place.fast_bridge_max_blocks;
        let period = cfg_place.fast_bridge_period_ticks.max(1);
        let bounds = bw_place.arena_bounds(&arena_id);
        let team_spawns = bw_place.arena_team_spawns(&arena_id);
        let bed_blocks: HashSet<BlockPos> = bw_place
            .arena_team_beds(&arena_id)
            .into_iter()
            .flat_map(|(_, f, h)| [f, h])
            .collect();
        let step = Arc::new(AtomicUsize::new(1));
        // Synchronize `(Option<TaskId>, stopped)` under a single mutex so registering into
        // `active_bridges` and cancelling/removing on completion cannot race and leak entries.
        let bridge_state: Arc<Mutex<(Option<TaskId>, bool)>> = Arc::new(Mutex::new((None, false)));

        let bridge_state_cb = Arc::clone(&bridge_state);
        let sched_cb = Arc::clone(&sched_place);
        let bw_cb = Arc::clone(&bw_place);
        let fb_cb = Arc::clone(&fb_place);
        let ab_cb = Arc::clone(&ab_place);
        let arena_cb = arena_id.clone();

        let cancel_self = move || {
            let tid_to_cancel = {
                let mut guard = bridge_state_cb.lock();
                guard.1 = true;
                if let Some(tid) = guard.0 {
                    ab_cb.remove_if(&player_uuid, |_, (cur_tid, _)| *cur_tid == tid);
                    Some(tid)
                } else {
                    None
                }
            };
            if let Some(tid) = tid_to_cancel {
                sched_cb.cancel(tid);
            }
        };

        let services_tick = Arc::clone(&services_place);
        let bridge_state_tick = Arc::clone(&bridge_state);
        let tid = sched_place.run_timer(plugin_id.clone(), period, period, move |srv| {
            if bridge_state_tick.lock().1 {
                cancel_self();
                return;
            }
            if services_tick
                .get::<Arc<dyn AuthApi>>()
                .is_some_and(|a| a.is_locked(player_uuid))
            {
                cancel_self();
                return;
            }
            let Some((cur_arena, cur_snap)) = active_playing_player(&*bw_cb, srv, player_uuid)
            else {
                cancel_self();
                return;
            };
            if cur_arena != arena_cb || fb_cb.get(&player_uuid).is_none_or(|a| *a != arena_cb) {
                cancel_self();
                return;
            }
            let cur = step.fetch_add(1, Ordering::Relaxed);
            if cur > max_blocks {
                cancel_self();
                return;
            }
            let offset = cur as i32;
            let prev_pos = BlockPos::new(
                origin.x + dx * (offset - 1),
                origin.y + dy * (offset - 1),
                origin.z + dz * (offset - 1),
            );
            let target = BlockPos::new(
                origin.x + dx * offset,
                origin.y + dy * offset,
                origin.z + dz * offset,
            );
            let target_state = srv.get_block_in(&world, target);
            // Stop immediately if the anchor/preceding block was broken so floating mid-air
            // bridge segments never materialize.
            if !(0..256).contains(&target.y)
                || !in_bounds(target, bounds)
                || srv.get_block_in(&world, prev_pos).is_air()
                || is_protected_spot(&*bw_cb, &arena_cb, target, &team_spawns, &bed_blocks)
                || !is_replaceable_for_bridge(target_state)
                || has_player_aabb_overlap(&world, target, player_uuid, srv)
            {
                cancel_self();
                return;
            }
            let consumed_item = if cur_snap.gamemode == GameMode::Creative {
                None
            } else {
                let Some(taken) = consume_matching_block(
                    srv,
                    player_uuid,
                    cur_snap.held_slot,
                    placed_item_id,
                    item_meta,
                ) else {
                    let _ = srv.send_action_bar(
                        player_uuid,
                        ChatComponent::from_legacy_str(srv.language().tr(
                            "§e极速搭桥：§c方块已耗尽",
                            "§eFast Bridge: §cOut of blocks",
                        )),
                    );
                    cancel_self();
                    return;
                };
                Some(taken)
            };
            let replacing_non_air = !target_state.is_air();
            if replacing_non_air {
                bw_cb.register_placed_block(&arena_cb, target);
            }
            // Notify anticheat BEFORE mutating the world so concurrent movement packets never hit Phase.
            srv.notify_block_placed_for_anticheat(&world, &[target]);
            if !srv.set_block_in(&world, target, block_state) {
                if let Some(refund) = consumed_item {
                    if !srv.give_item(player_uuid, refund.clone()) {
                        srv.spawn_dropped_item(&world, cur_snap.location, refund);
                    }
                }
                cancel_self();
                return;
            }
            if !replacing_non_air {
                bw_cb.register_placed_block(&arena_cb, target);
            }
            let place_sound = if placed_item_id == 35 {
                "dig.cloth"
            } else {
                "dig.stone"
            };
            let target_loc = Location::new(
                f64::from(target.x) + 0.5,
                f64::from(target.y) + 0.5,
                f64::from(target.z) + 0.5,
                0.0,
                0.0,
                true,
            );
            srv.play_sound_world(&world, place_sound, target_loc, 1.0, 0.8);
            if cur >= max_blocks {
                cancel_self();
            }
        });
        let (cancel_new, prev_tid_to_cancel) = {
            let mut guard = bridge_state.lock();
            guard.0 = Some(tid);
            if guard.1 {
                ab_place.remove_if(&player_uuid, |_, (cur_tid, _)| *cur_tid == tid);
                (true, None)
            } else {
                // Re-check player is still actively playing in the same arena with fast bridge on
                // so a concurrent quit/leave/lock before registration cannot leak an `active_bridges` entry.
                let still_eligible = !services_place
                    .get::<Arc<dyn AuthApi>>()
                    .is_some_and(|a| a.is_locked(player_uuid))
                    && active_playing_player(&*bw_place, &*srv_place, player_uuid)
                        .is_some_and(|(cur_arena, _)| cur_arena == arena_id)
                    && fb_place
                        .get(&player_uuid)
                        .is_some_and(|a| *a == arena_id);
                if !still_eligible {
                    guard.1 = true;
                    (true, None)
                } else {
                    let prev = ab_place
                        .insert(player_uuid, (tid, arena_id))
                        .map(|(prev_tid, _)| prev_tid)
                        .filter(|&prev_tid| prev_tid != tid);
                    (false, prev)
                }
            }
        };
        if cancel_new {
            sched_place.cancel(tid);
        }
        if let Some(prev_tid) = prev_tid_to_cancel {
            sched_place.cancel(prev_tid);
        }
    });

    // 5. Clean up Fast Bridge toggle state & active bridge tasks on death, kill, leave, quit, and game end
    let ab_death = Arc::clone(&active_bridges);
    let sched_death = Arc::clone(&ctx.scheduler);
    ctx.register_listener::<PlayerDeathEvent, _>(EventPriority::Monitor, move |ev| {
        cancel_active_bridge(&ab_death, &sched_death, ev.uuid);
    });

    let ab_kill = Arc::clone(&active_bridges);
    let sched_kill = Arc::clone(&ctx.scheduler);
    ctx.register_listener::<BedwarsPlayerKillEvent, _>(EventPriority::Monitor, move |ev| {
        cancel_active_bridge(&ab_kill, &sched_kill, ev.victim_uuid);
    });

    let fb_leave = Arc::clone(&fast_bridge);
    let ab_leave = Arc::clone(&active_bridges);
    let sched_leave = Arc::clone(&ctx.scheduler);
    let rcb_leave = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<BedwarsPlayerLeaveArenaEvent, _>(EventPriority::Monitor, move |ev| {
        fb_leave.remove(&ev.player_uuid);
        cancel_active_bridge(&ab_leave, &sched_leave, ev.player_uuid);
        rcb_leave.remove(&ev.player_uuid);
    });

    let fb_quit = Arc::clone(&fast_bridge);
    let ab_quit = Arc::clone(&active_bridges);
    let sched_quit = Arc::clone(&ctx.scheduler);
    let rcb_quit = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Monitor, move |ev| {
        fb_quit.remove(&ev.uuid);
        cancel_active_bridge(&ab_quit, &sched_quit, ev.uuid);
        rcb_quit.remove(&ev.uuid);
    });

    let fb_end = Arc::clone(&fast_bridge);
    let ab_end = Arc::clone(&active_bridges);
    let sched_end = Arc::clone(&ctx.scheduler);
    let rcb_end = Arc::clone(&recent_combat_or_break);
    ctx.register_listener::<BedwarsGameEndEvent, _>(EventPriority::Monitor, move |ev| {
        fb_end.retain(|_, aid| aid != &ev.arena_id);
        let to_cancel: Vec<(Uuid, TaskId)> = ab_end
            .iter()
            .filter(|e| e.value().1 == ev.arena_id)
            .map(|e| (*e.key(), e.value().0))
            .collect();
        for (uuid, tid) in to_cancel {
            ab_end.remove_if(&uuid, |_, (cur_tid, _)| *cur_tid == tid);
            sched_end.cancel(tid);
        }
        rcb_end.retain(|_, t| t.elapsed() < ARM_SWING_SUPPRESS_WINDOW);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::PlayerSnapshot;
    use a05777mc_types::{EntityId, ItemStack};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    #[test]
    fn consume_matching_block_uses_atomic_slot_consumption_respecting_held_and_meta() {
        let mock = MockServerHandle::new();
        let uuid = Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(1),
            uuid,
            "Bridger",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565)),
        );
        snap.held_slot = 2; // slot 38
        mock.add_player(snap);

        // Held slot has red wool (35:14, count=1); slot 9 has blue wool (35:11, count=4); slot 10 has red wool (35:14, count=2)
        mock.set_player_slot(uuid, 38, Some(ItemStack::new(35, 1, 14)));
        mock.set_player_slot(uuid, 9, Some(ItemStack::new(35, 4, 11)));
        mock.set_player_slot(uuid, 10, Some(ItemStack::new(35, 2, 14)));

        // 1st consume takes from held slot 38
        assert!(consume_matching_block(&mock, uuid, 2, 35, 14).is_some());
        assert!(mock.get_player_slot(uuid, 38).is_none());
        assert_eq!(mock.get_player_slot(uuid, 9).unwrap().count, 4);
        assert_eq!(mock.get_player_slot(uuid, 10).unwrap().count, 2);

        // 2nd & 3rd consumes skip wrong-meta blue wool in slot 9 and consume from slot 10
        assert!(consume_matching_block(&mock, uuid, 2, 35, 14).is_some());
        assert!(consume_matching_block(&mock, uuid, 2, 35, 14).is_some());
        assert!(mock.get_player_slot(uuid, 10).is_none());
        assert_eq!(mock.get_player_slot(uuid, 9).unwrap().count, 4);

        // 4th consume fails cleanly without touching blue wool
        assert!(consume_matching_block(&mock, uuid, 2, 35, 14).is_none());
        assert_eq!(mock.get_player_slot(uuid, 9).unwrap().count, 4);
    }

    #[test]
    fn placer_feet_edge_overlap_does_not_abort_own_bridge_while_other_player_stops_it() {
        let mock = MockServerHandle::new();
        let placer = Uuid::new_v4();
        let other = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));

        // Placer is speed-bridging / dipping slightly at y=65.85 over target block (2, 65, 0) (top=66.0)
        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            placer,
            "Placer",
            Location::new(2.1, 65.85, 0.5, 0.0, 0.0, false),
            addr,
        ));
        assert!(
            !has_player_aabb_overlap("world", BlockPos::new(2, 65, 0), placer, &mock),
            "placer's feet slightly dipping below block top must not abort their own bridge"
        );

        // Placer's torso/chest directly inside (2, 65, 0) (y=65.0) DOES stop to prevent suffocation
        mock.teleport_player(placer, Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true))
            .unwrap();
        assert!(has_player_aabb_overlap(
            "world",
            BlockPos::new(2, 65, 0),
            placer,
            &mock
        ));

        // Move placer away; another player's feet at y=65.85 DO stop the bridge
        mock.teleport_player(placer, Location::new(0.5, 66.0, 0.5, 0.0, 0.0, true))
            .unwrap();
        mock.add_player(PlayerSnapshot::new(
            EntityId(2),
            other,
            "Other",
            Location::new(2.1, 65.85, 0.5, 0.0, 0.0, false),
            addr,
        ));
        assert!(has_player_aabb_overlap(
            "world",
            BlockPos::new(2, 65, 0),
            placer,
            &mock
        ));
    }

    #[test]
    fn fast_bridge_timer_silently_cancels_when_player_becomes_auth_locked() {
        use a05777mc_bedwars_api::{
            ArenaConfig, ArenaId, ArenaSnapshot, ArenaState, BedwarsMode, BedwarsPlayerStats,
            CosmeticHook, CustomTrapHandler, GamePhase, LeaderboardEntry, LeaderboardMetric,
            PartyHook, PlaceholderProvider, ScoreboardProvider, ShopCategoryProvider, ShopItemDef,
            SpecialItemHandler, StatsStorageBackend, TeamUpgradeHandler,
        };
        use a05777mc_plugin::{
            BungeeApi, DefaultPermissionManager, EventBus, PermissionProvider, PluginContext,
            ServiceRegistry,
        };
        use std::sync::atomic::AtomicBool;

        struct ToggleAuth {
            locked: AtomicBool,
        }

        impl AuthApi for ToggleAuth {
            fn is_authenticated(&self, _uuid: Uuid) -> bool {
                !self.locked.load(Ordering::SeqCst)
            }

            fn is_locked(&self, _uuid: Uuid) -> bool {
                self.locked.load(Ordering::SeqCst)
            }

            fn is_registered(&self, _username: &str) -> bool {
                true
            }
        }

        struct StubBedwarsApi {
            player: Uuid,
            arena_id: String,
            world: String,
        }

        impl BedwarsApi for StubBedwarsApi {
            fn join_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn join_mode(&self, _: Uuid, _: BedwarsMode) -> anyhow::Result<ArenaId> {
                Ok(self.arena_id.clone())
            }
            fn quick_join(&self, _: Uuid) -> anyhow::Result<ArenaId> {
                Ok(self.arena_id.clone())
            }
            fn leave_arena(&self, _: Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn rejoin_arena(&self, _: Uuid) -> anyhow::Result<ArenaId> {
                Ok(self.arena_id.clone())
            }
            fn spectate_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn force_start(&self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn force_stop(&self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn arenas(&self) -> Vec<ArenaSnapshot> {
                self.get_arena(&self.arena_id).into_iter().collect()
            }
            fn get_arena(&self, arena_id: &str) -> Option<ArenaSnapshot> {
                (arena_id == self.arena_id).then(|| ArenaSnapshot {
                    id: self.arena_id.clone(),
                    display_name: "Rush Lock Test".to_string(),
                    mode: BedwarsMode::Solo,
                    state: ArenaState::Playing,
                    phase: GamePhase::DiamondII,
                    phase_remaining_secs: 300,
                    countdown_secs: None,
                    player_count: 2,
                    max_players: 8,
                    spectator_count: 0,
                    teams: Vec::new(),
                })
            }
            fn online_in_mode(&self, _: BedwarsMode) -> usize {
                2
            }
            fn total_playing(&self) -> usize {
                2
            }
            fn player_arena(&self, player_uuid: Uuid) -> Option<ArenaId> {
                (player_uuid == self.player).then(|| self.arena_id.clone())
            }
            fn player_team(&self, player_uuid: Uuid) -> Option<TeamColor> {
                (player_uuid == self.player).then_some(TeamColor::Red)
            }
            fn get_stats(&self, _: Uuid) -> Option<BedwarsPlayerStats> {
                None
            }
            fn top_leaderboard(&self, _: LeaderboardMetric, _: usize) -> Vec<LeaderboardEntry> {
                Vec::new()
            }
            fn open_item_shop(&self, _: Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn open_upgrades_shop(&self, _: Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn open_quick_buy_editor(&self, _: Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn register_shop_item(&self, _: ShopItemDef) {}
            fn register_shop_category(&self, _: Arc<dyn ShopCategoryProvider>) {}
            fn register_team_upgrade(&self, _: Arc<dyn TeamUpgradeHandler>) {}
            fn register_trap_handler(&self, _: Arc<dyn CustomTrapHandler>) {}
            fn register_special_item_handler(&self, _: Arc<dyn SpecialItemHandler>) {}
            fn register_cosmetic_hook(&self, _: Arc<dyn CosmeticHook>) {}
            fn register_scoreboard_provider(&self, _: Arc<dyn ScoreboardProvider>) {}
            fn register_placeholder_provider(&self, _: Arc<dyn PlaceholderProvider>) {}
            fn set_party_hook(&self, _: Arc<dyn PartyHook>) {}
            fn set_stats_storage(&self, _: Arc<dyn StatsStorageBackend>) {}
            fn register_arena(&self, _: ArenaConfig) -> anyhow::Result<()> {
                Ok(())
            }
            fn reload_arenas(&self) -> anyhow::Result<usize> {
                Ok(0)
            }
            fn arena_world(&self, arena_id: &str) -> Option<String> {
                (arena_id == self.arena_id).then(|| self.world.clone())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let mock = Arc::new(MockServerHandle::new());
        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
        let events = Arc::new(EventBus::new());
        let commands = Arc::new(a05777mc_plugin::CommandRegistry::new());
        let permissions: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
        let scheduler = Arc::new(TaskScheduler::new());
        let services = Arc::new(ServiceRegistry::new());
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        let p1 = Uuid::new_v4();
        let auth = Arc::new(ToggleAuth {
            locked: AtomicBool::new(false),
        });
        services.register(Arc::clone(&auth) as Arc<dyn AuthApi>);

        let bw: Arc<dyn BedwarsApi> = Arc::new(StubBedwarsApi {
            player: p1,
            arena_id: "rush_lock_test".to_string(),
            world: "rush_lock_world".to_string(),
        });

        let ctx = PluginContext {
            plugin_id: "a05777mc-bwaddons".to_string(),
            data_dir: dir.path().to_path_buf(),
            events: Arc::clone(&events),
            commands,
            permissions,
            scheduler: Arc::clone(&scheduler),
            server: Arc::clone(&srv_dyn),
            services: Arc::clone(&services),
            bungee,
        };

        let mut addons_cfg = BwAddonsConfig::default();
        addons_cfg.rush.push("rush_lock_test".to_string());
        addons_cfg.fast_bridge_max_blocks = 5;
        addons_cfg.fast_bridge_period_ticks = 1;
        register(&ctx, &addons_cfg, bw);

        mock.load_world("rush_lock_world", std::path::Path::new("maps/test"), "flat")
            .unwrap();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
        let mut snap = PlayerSnapshot::new(
            EntityId(1),
            p1,
            "Bridger",
            Location::new(-5.5, 66.0, 0.5, 0.0, 0.0, true),
            addr,
        );
        snap.world = "rush_lock_world".to_string();
        mock.add_player(snap);
        mock.set_player_slot(p1, 36, Some(ItemStack::new(35, 16, 14)));

        // Enable Fast Bridge via left-click air with wool.
        let mut toggle = PlayerInteractEvent {
            uuid: p1,
            clicked_block: None,
            face: None,
            item: Some(ItemStack::new(35, 16, 14)),
            is_right_click: false,
            cancelled: false,
        };
        events.fire(&mut toggle);

        // Place initial wool block at (0, 65, 0) against (-1, 65, 0) to start Fast Bridge along +X.
        mock.set_block_in("rush_lock_world", BlockPos::new(-1, 65, 0), BlockState::new(1, 0));
        mock.set_block_in("rush_lock_world", BlockPos::new(0, 65, 0), BlockState::new(35, 14));
        let mut place = BlockPlaceEvent {
            uuid: p1,
            pos: BlockPos::new(0, 65, 0),
            placed_against: BlockPos::new(-1, 65, 0),
            new_state: BlockState::new(35, 14),
            cancelled: false,
        };
        events.fire(&mut place);

        // First tick while unlocked extends to (1, 65, 0).
        scheduler.tick(1, &*srv_dyn);
        assert_eq!(
            mock.get_block_in("rush_lock_world", BlockPos::new(1, 65, 0)),
            BlockState::new(35, 14)
        );

        // Player now becomes auth-locked (and has inventory wiped by AuthPlugin).
        mock.clear_inventory(p1);
        mock.clear_recorded();
        auth.locked.store(true, Ordering::SeqCst);

        // Subsequent ticks must silently cancel the timer: zero blocks placed and zero ActionBars!
        for tick in 2..=6 {
            scheduler.tick(tick, &*srv_dyn);
        }
        assert!(mock.get_block_in("rush_lock_world", BlockPos::new(2, 65, 0)).is_air());
        assert!(
            mock.sent_action_bars().is_empty(),
            "locked player's Fast Bridge tick must not overwrite Auth login ActionBar"
        );
    }
}
