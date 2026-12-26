//! Core server state, [`ServerBuilder`], [`Server`], [`RunningServer`], 20 TPS game loop,
//! multi-world management, fake-entity registries, and [`ServerHandle`] implementation.

use crate::auth::{
    OfflineSessionVerifier, RsaKeyPair, SessionVerifier, UnconfiguredOnlineSessionVerifier,
};
use crate::chunk_pool::ChunkLoadPool;
use crate::combat::{self, HurtFrameDecision, HurtFrameState};
use crate::commands;
use crate::entities::{
    velocity_to_proto, ArrowEntry, DroppedItemEntry, HologramLineEntry, MobEntry, NpcEntry,
    ObjectEntityEntry, HOLOGRAM_LINE_SPACING, NPC_HIDE_NAMETAG_TEAM,
};
use crate::network::connection::{self, build_player_metadata_full};
use crate::persistence::{self, PersistedBanEntry, PersistedOpEntry, PersistedPermissions};
use bytes::{Bytes, BytesMut};
use dashmap::{DashMap, DashSet};
use parking_lot::{Mutex, RwLock};
use rand::Rng;
use a05777mc_anticheat::{AnticheatEngine, EntityPosUpdate, TxEvent};
use a05777mc_plugin::{
    BungeeApi, CommandRegistry, DamageCause, DefaultPermissionManager, EventBus,
    PermissionProvider, PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent,
    PlayerItemConsumeEvent, PlayerPickupItemEvent, PlayerRespawnEvent, PlayerSnapshot,
    PlayerWorldChangeEvent, Plugin, PluginManager, PluginMetadata, ServerHandle, ServerTickEvent,
    ServiceRegistry, TaskScheduler,
};
use a05777mc_protocol::{
    encode_empty_void_chunk_packet, encode_update_light_for_dimension,
    is_stateless_play_clientbound, preframe_stateless_broadcast, preframe_stateless_packets_into,
    translate_chunk_data_with_block_entities, try_preframe_packet, BlockChangeRecord,
    ChatPosition, EntityMetadata, PlayClientbound, PlayerListAction, PlayerListAddEntry,
    ProtocolVersion, ScoreboardObjectiveMode, TeamMode, TitleAction, UpdateScoreAction,
    VersionTranslator, WireBlockEntity, NO_PACKET_ID,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, ChunkPos, Dimension, EntityId, GameMode, GameProfile,
    HologramSpec, ItemStack, Location, NpcSpec, PlayerAbilities, ProfileProperty, ServerConfig,
    ServerLanguage, Slot, MC_VERSION_1_8_9,
};
use a05777mc_world::entity::HOTBAR_START;
use a05777mc_world::{
    create_generator_with_structures, AnvilStorage, EmptyGenerator, EntityIdAllocator, PlayerState,
    World, WorldGenerator, WorldManager,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Outbound packet queue capacity per player connection.
const PLAYER_OUTBOUND_CAPACITY: usize = 2048;

/// Consecutive full-queue non-critical outbound packet drops before kicking a stalled client.
const OUTBOUND_CONGESTION_DROP_KICK_THRESHOLD: u32 = 256;

/// Grace period in milliseconds before an unreferenced idle chunk becomes eligible for unloading.
const CHUNK_UNLOAD_GRACE_MS: u64 = 30_000;

/// Interval in server ticks (5 seconds at 20 TPS) between background idle chunk unload sweeps.
const CHUNK_UNLOAD_SWEEP_INTERVAL_TICKS: u64 = 100;

/// Maximum number of idle chunks unloaded per world in a single sweep pass.
const CHUNK_UNLOAD_MAX_PER_WORLD_PER_SWEEP: usize = 128;

/// World population threshold above which horizontal entity tracking distance & per-viewer
/// player tracking caps engage (keeps small arenas/tests 100% vanilla while bounding 200-player lobbies).
pub(crate) const HIGH_DENSITY_PLAYER_THRESHOLD: usize = 32;

/// Maximum simultaneously tracked remote players per viewer in high-density worlds.
pub(crate) const HIGH_DENSITY_MAX_TRACKED_PLAYERS: usize = 64;

/// Maximum cached pre-compressed chunk wire entries across all worlds & protocol versions.
pub(crate) const DEFAULT_CHUNK_WIRE_CACHE_CAP: usize = 8_192;

/// Maximum dropped item entities permitted in a single world for player-initiated drops.
pub(crate) const MAX_DROPPED_ITEMS_PER_WORLD: usize = 256;

/// Maximum dropped item entities permitted server-wide for player-initiated drops.
pub(crate) const MAX_DROPPED_ITEMS_GLOBAL: usize = 512;

/// Maximum combat-scoped per-viewer entity position updates batched per 20 Hz movement tick.
const MAX_COMBAT_ENTITY_UPDATES_PER_TICK: usize = 16;

/// Squared fixed-point (`1/32` block) radius (`12` blocks) for 20 Hz combat movement tx boundaries.
const COMBAT_TX_MOVE_RADIUS_FX_SQ: i64 = (12 * 32) * (12 * 32);

/// Squared fixed-point (`1/32` block) radius (`16` blocks) for Spawn/Teleport/Destroy tx boundaries.
const COMBAT_TX_EVENT_RADIUS_FX_SQ: i64 = (16 * 32) * (16 * 32);

/// Compact outbound packet enqueued onto a player's bounded channel (`size_of <= 32` bytes).
#[derive(Clone, Debug)]
pub enum OutboundPacket {
    /// Ready-to-send unencrypted wire frame (already translated & Zlib-compressed; shared via `Arc<Bytes>`).
    PreFramed(Arc<Bytes>),
    /// Low-priority pre-framed wire frame (remote entity movement/look updates) eligible for a
    /// short coalescing flush delay (`4 ms`) when the socket write buffer has `< 16 KiB` queued.
    PreFramedLowPriority(Arc<Bytes>),
    /// Standard canonical `PlayClientbound` boxed so channel slots stay compact (`<= 32` B vs 912 B).
    Play(Box<PlayClientbound>),
    /// Drop-safe anticheat transaction boundary whose ID is allocated atomically by the socket
    /// writer right before encoding `PlayClientbound::TransactionPing`.
    TxBoundary(Box<TxEvent>),
}

const _: () = assert!(std::mem::size_of::<OutboundPacket>() <= 32);

/// Returns `true` if `(fx, fy, fz)` (fixed-point `1/32` blocks) is within `max_dist_sq` of `viewer`.
#[inline]
fn is_within_fx_radius_sq(
    viewer: &ConnectedPlayer,
    fx: i32,
    fy: i32,
    fz: i32,
    max_dist_sq: i64,
) -> bool {
    let dx = i64::from(fx) - i64::from(viewer.last_fx.load(Ordering::Relaxed));
    let dy = i64::from(fy) - i64::from(viewer.last_fy.load(Ordering::Relaxed));
    let dz = i64::from(fz) - i64::from(viewer.last_fz.load(Ordering::Relaxed));
    dx * dx + dy * dy + dz * dz <= max_dist_sq
}

/// Returns `true` for Minecraft 1.8.9–1.21+ damageable tools/weapons/armor whose `damage` field
/// represents durability (safe to zero when spoofing enemy equipment). Never matches block/item
/// subtype metadata items (wool `35`, stained glass/clay `95/159/160`, potions `373`, gapple `322`,
/// planks `5`, player heads `397`, etc.).
#[inline]
const fn is_damageable_equipment_item(item_id: i16) -> bool {
    matches!(
        item_id,
        256..=259 // iron shovel, iron pickaxe, iron axe, flint & steel
            | 261 // bow
            | 267..=279 // iron/wood/stone/diamond swords & tools
            | 283..=286 // gold sword & tools
            | 290..=294 // hoes
            | 298..=317 // leather/chain/iron/diamond/gold armor
            | 346 // fishing rod
            | 359 // shears
            | 398 // carrot on a stick
            | 442 // shield
            | 443 // elytra
    )
}

/// Spoofs an enemy's equipped/held item slot when `anticheat.hide_enemy_health_and_enchants` is
/// enabled: preserves `None` (invisible hidden armor), zeroes durability ONLY on damageable
/// tools/weapons/armor, clamps `count = 1`, replaces exact `ench` / modern `Enchantments` lists
/// with dummy Unbreaking I (`[(34, 1)]`) to preserve purple glint across `1.8.9–26.4.1`, strips
/// sensitive tooltip/repair/damage/hideflags/attribute tags, and strictly preserves `display.color`
/// (dyed leather armor) and `SkullOwner`.
pub(crate) fn spoof_enemy_equipment_slot(slot: &Slot) -> Slot {
    let Some(stack) = slot else {
        return None;
    };
    if stack.is_empty() {
        return Some(stack.clone());
    }
    let damage = if is_damageable_equipment_item(stack.item_id) {
        0
    } else {
        stack.damage
    };
    let mut out = ItemStack::new(stack.item_id, 1, damage);
    let Some(mut root) = stack.nbt_compound() else {
        return Some(out);
    };
    let has_modern_enchants = matches!(
        root.get("Enchantments"),
        Some(a05777mc_nbt::NbtTag::List(list)) if !list.is_empty()
    );
    let has_enchants = !stack.enchants().is_empty() || has_modern_enchants;
    root.remove("ench");
    root.remove("Enchantments");
    root.remove("Damage");
    root.remove("HideFlags");
    root.remove("StoredEnchantments");
    root.remove("RepairCost");
    root.remove("AttributeModifiers");
    root.remove("Unbreakable");
    if let Some(a05777mc_nbt::NbtTag::Compound(disp)) = root.get_mut("display") {
        disp.remove("Name");
        disp.remove("Lore");
        if disp.is_empty() {
            root.remove("display");
        }
    }
    if has_enchants {
        let mut entry = a05777mc_nbt::NbtCompound::new();
        entry.insert("id", a05777mc_nbt::NbtTag::Short(34));
        entry.insert("lvl", a05777mc_nbt::NbtTag::Short(1));
        root.insert(
            "ench",
            a05777mc_nbt::NbtTag::List(vec![a05777mc_nbt::NbtTag::Compound(entry)]),
        );
    }
    if !root.is_empty() {
        if let Ok(bytes) = a05777mc_nbt::to_bytes("", &root) {
            out.nbt_bytes = Some(bytes);
        }
    }
    Some(out)
}

/// Cached scoreboard team metadata for diffing `set_tablist_team_ex` updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedTeamMeta {
    pub display_name: String,
    pub prefix: String,
    pub suffix: String,
    pub friendly_fire: i8,
    pub name_tag_visibility: String,
    pub color: i8,
}

/// Per-viewer tracked scoreboard team metadata and member roster.
#[derive(Clone, Debug)]
pub struct TrackedTeamState {
    pub meta: TrackedTeamMeta,
    pub members: HashSet<String>,
}

/// Last wire-quantized movement state broadcast for a player (used by 20 Hz movement coalescing).
#[derive(Clone, Debug)]
pub(crate) struct SyncedMoveState {
    pub world: String,
    pub fx: i32,
    pub fy: i32,
    pub fz: i32,
    pub yaw_b: i8,
    pub pitch_b: i8,
    pub force_teleport: bool,
}

/// Cache key for pre-translated, pre-compressed chunk wire frames shared across viewers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChunkWireCacheKey {
    pub world_id: u64,
    pub world_name: String,
    pub pos: ChunkPos,
    pub protocol: i32,
    pub compression_threshold: i32,
}

/// Cached `(chunk_revision, shared_wire_frames)` entry stored inside [`ChunkWireCache`].
type CachedChunkEntry = (u64, Arc<[Arc<Bytes>]>);

/// Pre-framed chunk batch `(chunk_pos, shared_wire_frames)` prepared for immediate delivery.
type PreparedChunkBatch = Vec<(ChunkPos, Arc<[Arc<Bytes>]>)>;

/// Per-world online player map stored inside [`ServerInner::world_players`].
type WorldPlayerMap = Arc<RwLock<HashMap<Uuid, Arc<ConnectedPlayer>>>>;

/// Per-protocol pre-framed broadcast cache entry `((protocol, compression_threshold), frames)`.
type ProtoPreframeCacheEntry = ((i32, i32), Option<Vec<Arc<Bytes>>>);

/// Bounded concurrent cache of pre-framed chunk packets keyed by
/// `(world_id, world_name, pos, protocol, threshold)` and validated against
/// `World::get_chunk_revision(pos)` (`0` = unloaded pure empty-void chunk).
pub struct ChunkWireCache {
    entries: DashMap<ChunkWireCacheKey, CachedChunkEntry>,
    max_entries: usize,
    evict_cursor: AtomicUsize,
}

impl ChunkWireCache {
    /// Creates a new bounded [`ChunkWireCache`] holding at most `max_entries` entries.
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: DashMap::new(),
            max_entries: max_entries.max(64),
            evict_cursor: AtomicUsize::new(0),
        }
    }

    /// Returns cached wire frames if present and matching `expected_rev`.
    #[inline]
    pub fn get(
        &self,
        key: &ChunkWireCacheKey,
        expected_rev: u64,
    ) -> Option<Arc<[Arc<Bytes>]>> {
        self.entries
            .get(key)
            .and_then(|e| (e.value().0 == expected_rev).then(|| Arc::clone(&e.value().1)))
    }

    /// Inserts or replaces cached wire frames, evicting a rotating slice of entries if capacity is exceeded.
    pub fn insert(&self, key: ChunkWireCacheKey, rev: u64, frames: Arc<[Arc<Bytes>]>) {
        let len = self.entries.len();
        if len >= self.max_entries && !self.entries.contains_key(&key) {
            let evict_target = (self.max_entries / 4).max(1);
            let skip = self
                .evict_cursor
                .fetch_add(evict_target, Ordering::Relaxed)
                % len.max(1);
            let mut to_remove: Vec<ChunkWireCacheKey> = self
                .entries
                .iter()
                .skip(skip)
                .take(evict_target)
                .map(|e| e.key().clone())
                .collect();
            if to_remove.len() < evict_target {
                let remaining = evict_target - to_remove.len();
                to_remove.extend(
                    self.entries
                        .iter()
                        .take(remaining)
                        .map(|e| e.key().clone()),
                );
            }
            for stale_key in to_remove {
                self.entries.remove(&stale_key);
            }
        }
        self.entries.insert(key, (rev, frames));
    }

    /// Removes all cached chunk frames belonging to `world_name`.
    pub fn invalidate_world(&self, world_name: &str) {
        self.entries.retain(|k, _| k.world_name != world_name);
    }

    /// Removes cached chunk frames belonging to `world_name` whose positions are in `removed`.
    pub fn remove_chunks(&self, world_name: &str, removed: &HashSet<ChunkPos>) {
        if removed.is_empty() {
            return;
        }
        self.entries
            .retain(|k, _| k.world_name != world_name || !removed.contains(&k.pos));
    }

    /// Returns the number of cached chunk entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no chunk wire entries are cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Planned idle chunk unload batch for a single world: `(world_name, world, coords, cutoff_ms)`.
type IdleWorldUnloadPlan = (String, Arc<World>, Vec<ChunkPos>, u64);

/// Normalizes IPv4-mapped IPv6 addresses (`::ffff:x.x.x.x`) to their canonical IPv4 form.
#[inline]
fn canonicalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_canonical(),
        v4 => v4,
    }
}

/// RAII guard tracking an accepted pre-authentication TCP connection against both the global
/// pre-auth semaphore and the per-IP unauthenticated connection limit.
///
/// Released explicitly via [`Self::release`] once login succeeds (`login_reservation.promote(...)`),
/// or automatically on [`Drop`] if the connection disconnects, times out, or fails authentication.
pub(crate) struct UnauthConnGuard {
    server: Arc<ServerInner>,
    tracked_ip: Option<IpAddr>,
    _permit: OwnedSemaphorePermit,
}

impl UnauthConnGuard {
    /// Explicitly releases this pre-authentication connection slot after successful login promotion.
    pub(crate) fn release(self) {
        drop(self);
    }
}

impl Drop for UnauthConnGuard {
    fn drop(&mut self) {
        if let Some(ip) = self.tracked_ip.take() {
            if let dashmap::Entry::Occupied(mut occ) = self.server.unauth_conns_by_ip.entry(ip) {
                if *occ.get() <= 1 {
                    occ.remove();
                } else {
                    *occ.get_mut() -= 1;
                }
            }
        }
    }
}

/// Monotonic-clock token bucket for per-player rate limiting (e.g. chat/command throttling).
#[derive(Clone, Debug)]
pub(crate) struct TokenBucket {
    tokens: f64,
    capacity: f64,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl TokenBucket {
    /// Creates a new [`TokenBucket`] starting full at `capacity` tokens.
    pub(crate) fn new(capacity: f64, refill_per_sec: f64) -> Self {
        let cap = if capacity.is_finite() && capacity > 0.0 {
            capacity
        } else {
            1.0
        };
        let rate = if refill_per_sec.is_finite() && refill_per_sec >= 0.0 {
            refill_per_sec
        } else {
            0.0
        };
        Self {
            tokens: cap,
            capacity: cap,
            refill_per_sec: rate,
            last_refill: Instant::now(),
        }
    }

    /// Refills elapsed tokens up to `capacity` and consumes `1.0` token if available.
    pub(crate) fn try_consume(&mut self, now: Instant) -> bool {
        if now > self.last_refill {
            let elapsed = now.duration_since(self.last_refill).as_secs_f64();
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
            self.last_refill = now;
        }
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Per-player incremental chunk streaming queue (strict leaf lock).
///
/// Stored behind `Arc<Mutex<ChunkStreamQueue>>` on [`ConnectedPlayer`] so background
/// [`ChunkLoadPool`] workers hold only a `Weak<Mutex<ChunkStreamQueue>>` (never
/// `Arc<ConnectedPlayer>` or `Arc<ServerInner>`) when depositing ready wire frames.
#[derive(Default)]
pub(crate) struct ChunkStreamQueue {
    pub(crate) world_name: String,
    pub(crate) generation: u64,
    pub(crate) pending: VecDeque<ChunkPos>,
    pub(crate) pending_set: HashSet<ChunkPos>,
    pub(crate) in_flight: HashSet<ChunkPos>,
    pub(crate) ready: HashMap<ChunkPos, Arc<[Arc<Bytes>]>>,
}

/// RAII reservation keeping [`ConnectedPlayer::pending_outbound_teleports`] non-zero while a
/// teleport, world transfer, or setback updates `st.location` and streams chunks prior to calling
/// [`ConnectedPlayer::send`] with `PlayerPositionAndLook`.
///
/// Because [`ConnectedPlayer::try_send`] performs its own `fetch_add(1)` before enqueueing
/// `PlayerPositionAndLook`, enqueueing while this guard is alive and dropping it afterwards keeps
/// the counter strictly `>= 1` across the entire handoff with no dip to `0` and no double-count
/// (even on early return, full/closed channel, or panic).
pub(crate) struct OutboundTeleportGuard<'a> {
    player: &'a ConnectedPlayer,
}

impl<'a> OutboundTeleportGuard<'a> {
    #[inline]
    pub(crate) fn new(player: &'a ConnectedPlayer) -> Self {
        player
            .pending_outbound_teleports
            .fetch_add(1, Ordering::AcqRel);
        Self { player }
    }
}

impl Drop for OutboundTeleportGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        self.player
            .pending_outbound_teleports
            .fetch_sub(1, Ordering::AcqRel);
    }
}

/// Returns `true` if `packet` is a critical state-synchronization packet whose loss on an
/// overflowed outbound queue requires immediately disconnecting the stalled client.
#[inline]
fn is_critical_play_packet(packet: &PlayClientbound) -> bool {
    matches!(
        packet,
        PlayClientbound::JoinGame { .. }
            | PlayClientbound::Respawn { .. }
            | PlayClientbound::PlayerPositionAndLook { .. }
            | PlayClientbound::SpawnPlayer { .. }
            | PlayClientbound::DestroyEntities { .. }
            | PlayClientbound::PlayerListItem { .. }
            | PlayClientbound::OpenWindow { .. }
            | PlayClientbound::CloseWindow { .. }
            | PlayClientbound::WindowItems { .. }
            | PlayClientbound::SetSlot { .. }
            | PlayClientbound::UpdateHealth { .. }
            | PlayClientbound::BlockChange { .. }
            | PlayClientbound::MultiBlockChange { .. }
            | PlayClientbound::EntityVelocity { .. }
            | PlayClientbound::Explosion { .. }
            | PlayClientbound::EntityEffect { .. }
            | PlayClientbound::RemoveEntityEffect { .. }
            | PlayClientbound::ChangeGameState { .. }
            | PlayClientbound::PlayerAbilities(_)
            | PlayClientbound::KeepAlive { .. }
            | PlayClientbound::UpdateViewDistance { .. }
    )
}

/// Computes the canonical `ServerInner::ban_records` key (`"u:<uuid>"` or `"n:<lower_name>"`).
fn ban_record_key(uuid: Option<Uuid>, name_lower: Option<&str>) -> Option<String> {
    if let Some(u) = uuid {
        Some(format!("u:{u}"))
    } else {
        name_lower
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|n| format!("n:{}", n.to_ascii_lowercase()))
    }
}

/// Number of relative-movement broadcasts between periodic absolute `EntityTeleport` resyncs.
pub(crate) const ENTITY_TELEPORT_RESYNC_INTERVAL: u32 = 200;

/// Objective name used for per-player sidebar scoreboards (<= 16 chars in Protocol 47).
const SIDEBAR_OBJECTIVE_NAME: &str = "a05777mc_sb";

/// Per-player sidebar scoreboard diff tracker.
#[derive(Default)]
pub struct SidebarState {
    pub created: bool,
    pub title: String,
    pub lines: Vec<String>,
}

/// Number of slots in a standard 3-row chest / ender-chest container.
pub const CONTAINER_CHEST_SLOTS: usize = 27;

/// Window IDs used for native World Chest (`50`) and Ender Chest (`51`) GUIs.
pub const WINDOW_ID_WORLD_CHEST: u8 = 50;
pub const WINDOW_ID_ENDER_CHEST: u8 = 51;

/// Delay in ticks (~1.0s at 20 TPS) before removing `NPC_*` entries from legacy `< 1.19.3`
/// (`protocol < 761`) clients' Tablists so their skin/entity finishes loading first.
pub(crate) const NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS: u64 = 20;

/// 3D Euclidean enter radius (blocks) for spawning NPC entities to a viewer, strictly below
/// 1.8.9's 64-block entity render distance so waiting lobbies never spawn distant arena NPCs.
pub(crate) const NPC_TRACK_ENTER_RADIUS: f64 = 48.0;

/// 3D Euclidean keep radius (blocks) for retaining already-tracked NPC entities (8-block
/// hysteresis above [`NPC_TRACK_ENTER_RADIUS`] to avoid boundary flicker).
pub(crate) const NPC_TRACK_KEEP_RADIUS: f64 = 56.0;

/// Maximum 3D distance (blocks) at which a legacy (`< 1.19.3`) client is considered to have
/// sighted an NPC for skin loading before firing delayed `RemovePlayer`.
pub(crate) const NPC_LEGACY_TAB_REMOVE_MAX_DIST: f64 = 32.0;

/// Minimum cosine similarity (`~47°` half-angle) between the viewer's 3D look vector and the
/// direction to the NPC chest/head required to treat the NPC as sighted by a legacy client.
pub(crate) const NPC_LEGACY_TAB_VIEW_MIN_DOT: f64 = 0.68;

/// Pending delayed `RemovePlayer` entry for a legacy (`< 1.19.3`, `protocol < 761`) client's
/// NPC Tablist cleanup.
///
/// Legacy clients look up `NetworkPlayerInfo` lazily on the first rendered frame of the NPC;
/// entries stay held while `seen_in_view == false` and only start the 20-tick removal countdown
/// once the viewer actually looks at the NPC with unobstructed line of sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingNpcTabRemoval {
    pub(crate) due_tick: u64,
    pub(crate) uuid: Uuid,
    pub(crate) seen_in_view: bool,
}

/// Returns `true` if `npc_loc` is within 3D tracking range of `viewer_loc`, applying
/// enter (`48.0`) vs keep (`56.0`) hysteresis.
pub(crate) fn npc_within_track_radius(
    viewer_loc: Location,
    npc_loc: Location,
    already_tracked: bool,
) -> bool {
    let dx = viewer_loc.x - npc_loc.x;
    let dy = viewer_loc.y - npc_loc.y;
    let dz = viewer_loc.z - npc_loc.z;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !dist_sq.is_finite() {
        return false;
    }
    let radius = if already_tracked {
        NPC_TRACK_KEEP_RADIUS
    } else {
        NPC_TRACK_ENTER_RADIUS
    };
    dist_sq <= radius * radius
}

/// Cheap allocation-free 0.75-block step raycast returning `true` if any loaded intermediate
/// block between `start` and `end` (excluding the start and end blocks) is opaque.
fn ray_blocked_by_opaque_block(
    world: &World,
    start: (f64, f64, f64),
    end: (f64, f64, f64),
) -> bool {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let dz = end.2 - start.2;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if !dist.is_finite() || dist <= 0.75 {
        return false;
    }
    let start_block = BlockPos::new(
        start.0.floor() as i32,
        start.1.floor() as i32,
        start.2.floor() as i32,
    );
    let end_block = BlockPos::new(
        end.0.floor() as i32,
        end.1.floor() as i32,
        end.2.floor() as i32,
    );
    let steps = (dist / 0.75).ceil() as u32;
    let inv_steps = 1.0 / f64::from(steps.max(1));
    let mut last_block = start_block;
    for step in 1..steps {
        let t = f64::from(step) * inv_steps;
        let pos = BlockPos::new(
            (start.0 + dx * t).floor() as i32,
            (start.1 + dy * t).floor() as i32,
            (start.2 + dz * t).floor() as i32,
        );
        if pos == last_block || pos == start_block || pos == end_block {
            continue;
        }
        last_block = pos;
        if let Some(state) = world.get_block_if_loaded(pos) {
            if !a05777mc_world::block::is_transparent(state.block_id()) {
                return true;
            }
        }
    }
    false
}

/// Returns `true` if `npc_loc` is inside the legacy (`< 1.19.3`) client's active view frustum
/// and not fully occluded behind opaque blocks so the client is guaranteed to resolve the NPC's
/// `NetworkPlayerInfo` skin texture before `RemovePlayer` removes it from Tablist.
pub(crate) fn is_npc_in_legacy_skin_view(
    viewer_loc: Location,
    npc_loc: Location,
    world: Option<&World>,
) -> bool {
    let eye_x = viewer_loc.x;
    let eye_y = viewer_loc.y + 1.62;
    let eye_z = viewer_loc.z;
    let dx = npc_loc.x - eye_x;
    let dy = (npc_loc.y + 1.4) - eye_y;
    let dz = npc_loc.z - eye_z;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !dist_sq.is_finite() {
        return false;
    }
    if dist_sq <= 2.5 * 2.5 {
        return true;
    }
    if dist_sq > NPC_LEGACY_TAB_REMOVE_MAX_DIST * NPC_LEGACY_TAB_REMOVE_MAX_DIST {
        return false;
    }

    let yaw_rad = f64::from(viewer_loc.yaw).to_radians();
    let pitch_rad = f64::from(viewer_loc.pitch).to_radians();
    let cos_pitch = pitch_rad.cos();
    let lx = -yaw_rad.sin() * cos_pitch;
    let ly = -pitch_rad.sin();
    let lz = yaw_rad.cos() * cos_pitch;

    let dot = (dx * lx + dy * ly + dz * lz) / dist_sq.sqrt();
    if dot < NPC_LEGACY_TAB_VIEW_MIN_DOT {
        return false;
    }

    if let Some(w) = world {
        let eye = (eye_x, eye_y, eye_z);
        let body_blocked =
            ray_blocked_by_opaque_block(w, eye, (npc_loc.x, npc_loc.y + 1.0, npc_loc.z));
        if body_blocked {
            let head_blocked =
                ray_blocked_by_opaque_block(w, eye, (npc_loc.x, npc_loc.y + 1.6, npc_loc.z));
            if head_blocked {
                return false;
            }
        }
    }
    true
}

/// Per-tick coalesced container lid animation & sound broadcast state (strict leaf lock).
#[derive(Default)]
pub(crate) struct ContainerLidSyncState {
    /// Containers that already emitted a lid broadcast during the current tick, mapped to the
    /// viewer count most recently broadcast for `(world, pos)`.
    emitted_this_tick: HashMap<(String, BlockPos), usize>,
    /// Containers with additional viewer-count transitions coalesced for flush on the next tick.
    pending: HashSet<(String, BlockPos)>,
}

/// Per-tick coalesced shared-chest `WindowItems` co-viewer broadcast state (strict leaf lock).
#[derive(Default)]
pub(crate) struct ChestViewerSyncState {
    /// Chests that already broadcast a `WindowItems` sync to co-viewers during the current tick.
    emitted_this_tick: HashSet<(String, BlockPos)>,
    /// Chests with additional mutations coalesced for one authoritative flush on the next tick.
    pending: HashSet<(String, BlockPos)>,
}

/// Currently open persistent container window for a player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenContainer {
    WorldChest {
        window_id: u8,
        world: String,
        pos: BlockPos,
    },
    EnderChest {
        window_id: u8,
        owner: Uuid,
        block_pos: Option<(String, BlockPos)>,
    },
}

/// Kind of active held-item right-click use (`0x10` metadata flag).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ActiveItemUseKind {
    Bow,
    Consume { duration_ticks: u64 },
    SwordBlock,
    Shield,
}

/// Active held-item use state tracked on a [`ConnectedPlayer`].
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveItemUse {
    pub kind: ActiveItemUseKind,
    pub slot: usize,
    pub item: ItemStack,
    pub started_tick: u64,
}

/// Live connected player entry tracked by [`ServerInner`].
pub struct ConnectedPlayer {
    pub entity_id: EntityId,
    pub profile: GameProfile,
    pub protocol_version: i32,
    pub version_name: String,
    pub(crate) compression_threshold: i32,
    pub(crate) language: ServerLanguage,
    pub world: RwLock<String>,
    pub state: RwLock<PlayerState>,
    pub invisible: AtomicBool,
    pub is_dead: AtomicBool,
    /// Lock-free mirror of `state.gamemode == GameMode::Spectator` for 20 Hz movement flush gating.
    pub(crate) is_spectator: AtomicBool,
    pub(crate) death_in_progress: AtomicBool,
    pub awaiting_client_respawn: AtomicBool,
    pub teleport_seq: AtomicU64,
    pub pending_outbound_teleports: AtomicU32,
    pub velocity_seq: AtomicU64,
    pub gui_seq: AtomicU64,
    pub open_window_id: AtomicU8,
    pub open_container: Mutex<Option<OpenContainer>>,
    pub gui_window_slots: Mutex<Option<(u8, Vec<Slot>)>>,
    pub cursor_item: Mutex<Slot>,
    pub fall_start_y: Mutex<Option<f64>>,
    pub fall_distance: Mutex<f64>,
    pub hurt_state: Mutex<HurtFrameState>,
    pub absorption: Mutex<f32>,
    pub active_item_use: Mutex<Option<ActiveItemUse>>,
    pub last_vy: Mutex<f64>,
    pub regen_ticks: Mutex<u16>,
    pub last_action_packet_ms: AtomicU64,
    pub(crate) is_digging: AtomicBool,
    pub(crate) last_dig_swing_ms: AtomicU64,
    pub active_effects: Mutex<HashSet<i8>>,
    pub(crate) effect_states: Mutex<HashMap<i8, (i8, u64)>>,
    pub(crate) last_instant_break: Mutex<Option<(BlockPos, Instant)>>,
    pub(crate) pending_npc_tab_removals: Mutex<Vec<PendingNpcTabRemoval>>,
    pub(crate) chunk_stream_lock: Mutex<()>,
    /// Per-player incremental chunk streaming queue (strict leaf lock; never locks any other mutex/rwlock).
    pub(crate) chunk_stream_queue: Arc<Mutex<ChunkStreamQueue>>,
    pub(crate) has_pending_chunks: AtomicBool,
    pub(crate) chunk_batch_lock: Mutex<()>,
    pub(crate) entity_track_lock: Mutex<()>,
    pub(crate) sent_tab_players: Mutex<HashSet<Uuid>>,
    pub(crate) tracked_players: Mutex<HashMap<Uuid, EntityId>>,
    /// Reverse tracking index: all viewers currently tracking THIS player (`<= 64` in high-density worlds).
    /// Strict lock order: ALWAYS lock `viewer.tracked_players` BEFORE `target.tracked_by` (leaf lock).
    pub(crate) tracked_by: Mutex<HashMap<Uuid, Arc<ConnectedPlayer>>>,
    pub(crate) tracked_world_entities: Mutex<HashSet<EntityId>>,
    pub(crate) tracked_npcs: Mutex<HashMap<EntityId, (Uuid, String)>>,
    pub(crate) move_sync_counter: AtomicU32,
    pub(crate) movement_dirty: AtomicBool,
    pub(crate) last_synced_move: Mutex<SyncedMoveState>,
    /// Lock-free fixed-point (`1/32` blocks) position cache for combat-scoped anticheat tx distance checks.
    pub(crate) last_fx: AtomicI32,
    pub(crate) last_fy: AtomicI32,
    pub(crate) last_fz: AtomicI32,
    /// Server tick counter of the most recent combat-scoped `EntityPosBatch` tx boundary emitted to this viewer.
    pub(crate) last_entity_tx_tick: AtomicU64,
    pub(crate) last_swing_broadcast_tick: AtomicU64,
    pub(crate) swing_dirty: AtomicBool,
    pub(crate) last_metadata_broadcast_tick: AtomicU64,
    pub(crate) metadata_dirty: AtomicBool,
    pub(crate) last_equipment_broadcast_tick: [AtomicU64; 5],
    pub(crate) equipment_dirty_mask: AtomicU8,
    pub(crate) outbound_drop_streak: AtomicU32,
    pub(crate) chat_bucket: Mutex<TokenBucket>,
    pub(crate) drop_bucket: Mutex<TokenBucket>,
    pub(crate) last_broadcast_ping: AtomicI32,
    pub(crate) last_client_settings_stream: Mutex<Option<Instant>>,
    pub(crate) chunk_resync_due: Mutex<Option<Instant>>,
    pub(crate) smoothed_ac_ping_ms: Mutex<Option<u32>>,
    /// Outbound enqueue timestamps (`anticheat.elapsed_ms()`) per sent chunk for movement
    /// 1-RTT chunk-load grace (strict leaf lock; never locks any other mutex/rwlock).
    pub(crate) loaded_chunk_sent_ms: RwLock<HashMap<ChunkPos, u64>>,
    pub sidebar: Mutex<SidebarState>,
    pub created_teams: Mutex<HashMap<String, TrackedTeamState>>,
    pub outbound_tx: mpsc::Sender<OutboundPacket>,
    pub disconnect_flag: AtomicBool,
    pub disconnect_reason: Mutex<Option<ChatComponent>>,
    pub disconnect_notify: Notify,
    pub last_keep_alive_ack: RwLock<Instant>,
    pub pending_keep_alives: RwLock<VecDeque<(i32, Instant)>>,
    /// Actual socket-write timestamps recorded when `connection.rs` buffers outbound `KeepAlive`
    /// packets alongside their paired `TransactionPing` markers (strict leaf lock).
    pub(crate) keepalive_written_at: Mutex<VecDeque<(i32, Instant)>>,
}

impl ConnectedPlayer {
    /// Creates a new [`ConnectedPlayer`] and its compact outbound packet receiver.
    pub fn new(
        entity_id: EntityId,
        profile: GameProfile,
        protocol_version: i32,
        version_name: String,
        world: String,
        state: PlayerState,
    ) -> (Self, mpsc::Receiver<OutboundPacket>) {
        let (tx, rx) = mpsc::channel(PLAYER_OUTBOUND_CAPACITY);
        let (fx, fy, fz) = state.location.fixed_point_xyz();
        let yaw_b = state.location.yaw_byte();
        let pitch_b = state.location.pitch_byte();
        let initial_sync = SyncedMoveState {
            world: world.clone(),
            fx,
            fy,
            fz,
            yaw_b,
            pitch_b,
            force_teleport: false,
        };
        let is_spectator = state.gamemode == GameMode::Spectator;
        let player = Self {
            entity_id,
            profile,
            protocol_version,
            version_name,
            compression_threshold: -1,
            language: ServerLanguage::Zh,
            world: RwLock::new(world),
            state: RwLock::new(state),
            invisible: AtomicBool::new(false),
            is_dead: AtomicBool::new(false),
            is_spectator: AtomicBool::new(is_spectator),
            death_in_progress: AtomicBool::new(false),
            awaiting_client_respawn: AtomicBool::new(false),
            teleport_seq: AtomicU64::new(0),
            pending_outbound_teleports: AtomicU32::new(0),
            velocity_seq: AtomicU64::new(0),
            gui_seq: AtomicU64::new(0),
            open_window_id: AtomicU8::new(0),
            open_container: Mutex::new(None),
            gui_window_slots: Mutex::new(None),
            cursor_item: Mutex::new(None),
            fall_start_y: Mutex::new(None),
            fall_distance: Mutex::new(0.0),
            hurt_state: Mutex::new(HurtFrameState::default()),
            absorption: Mutex::new(0.0),
            active_item_use: Mutex::new(None),
            last_vy: Mutex::new(0.0),
            regen_ticks: Mutex::new(0),
            last_action_packet_ms: AtomicU64::new(0),
            is_digging: AtomicBool::new(false),
            last_dig_swing_ms: AtomicU64::new(0),
            active_effects: Mutex::new(HashSet::new()),
            effect_states: Mutex::new(HashMap::new()),
            last_instant_break: Mutex::new(None),
            pending_npc_tab_removals: Mutex::new(Vec::new()),
            chunk_stream_lock: Mutex::new(()),
            chunk_stream_queue: Arc::new(Mutex::new(ChunkStreamQueue::default())),
            has_pending_chunks: AtomicBool::new(false),
            chunk_batch_lock: Mutex::new(()),
            entity_track_lock: Mutex::new(()),
            sent_tab_players: Mutex::new(HashSet::new()),
            tracked_players: Mutex::new(HashMap::new()),
            tracked_by: Mutex::new(HashMap::new()),
            tracked_world_entities: Mutex::new(HashSet::new()),
            tracked_npcs: Mutex::new(HashMap::new()),
            move_sync_counter: AtomicU32::new(0),
            movement_dirty: AtomicBool::new(false),
            last_synced_move: Mutex::new(initial_sync),
            last_fx: AtomicI32::new(fx),
            last_fy: AtomicI32::new(fy),
            last_fz: AtomicI32::new(fz),
            last_entity_tx_tick: AtomicU64::new(u64::MAX),
            last_swing_broadcast_tick: AtomicU64::new(u64::MAX),
            swing_dirty: AtomicBool::new(false),
            last_metadata_broadcast_tick: AtomicU64::new(u64::MAX),
            metadata_dirty: AtomicBool::new(false),
            last_equipment_broadcast_tick: [
                AtomicU64::new(u64::MAX),
                AtomicU64::new(u64::MAX),
                AtomicU64::new(u64::MAX),
                AtomicU64::new(u64::MAX),
                AtomicU64::new(u64::MAX),
            ],
            equipment_dirty_mask: AtomicU8::new(0),
            outbound_drop_streak: AtomicU32::new(0),
            chat_bucket: Mutex::new(TokenBucket::new(10.0, 3.0)),
            drop_bucket: Mutex::new(TokenBucket::new(16.0, 8.0)),
            last_broadcast_ping: AtomicI32::new(i32::MIN),
            last_client_settings_stream: Mutex::new(None),
            chunk_resync_due: Mutex::new(None),
            smoothed_ac_ping_ms: Mutex::new(None),
            loaded_chunk_sent_ms: RwLock::new(HashMap::new()),
            sidebar: Mutex::new(SidebarState::default()),
            created_teams: Mutex::new(HashMap::new()),
            outbound_tx: tx,
            disconnect_flag: AtomicBool::new(false),
            disconnect_reason: Mutex::new(None),
            disconnect_notify: Notify::new(),
            last_keep_alive_ack: RwLock::new(Instant::now()),
            pending_keep_alives: RwLock::new(VecDeque::with_capacity(8)),
            keepalive_written_at: Mutex::new(VecDeque::with_capacity(8)),
        };
        (player, rx)
    }

    /// Records the outbound enqueue timestamp (`sent_ms`) for each chunk sent to this player.
    pub(crate) fn record_loaded_chunks_sent(&self, chunks: &[ChunkPos], sent_ms: u64) {
        if chunks.is_empty() {
            return;
        }
        let mut map = self.loaded_chunk_sent_ms.write();
        for &cpos in chunks {
            map.insert(cpos, sent_ms);
        }
    }

    /// Removes unload timestamps for chunks evicted from this player's loaded set.
    pub(crate) fn remove_loaded_chunks_sent(&self, chunks: &[ChunkPos]) {
        if chunks.is_empty() {
            return;
        }
        let mut map = self.loaded_chunk_sent_ms.write();
        for cpos in chunks {
            map.remove(cpos);
        }
    }

    /// Clears all per-chunk outbound send timestamps (e.g., on world switch or respawn).
    pub(crate) fn clear_loaded_chunks_sent(&self) {
        self.loaded_chunk_sent_ms.write().clear();
    }

    /// Records the actual socket-write timestamp for an outbound `KeepAlive` packet.
    pub(crate) fn record_keepalive_written(&self, keep_alive_id: i32, written_at: Instant) {
        let mut q = self.keepalive_written_at.lock();
        if q.len() >= 8 {
            q.pop_front();
        }
        q.push_back((keep_alive_id, written_at));
    }

    /// Consumes and returns the recorded socket-write timestamp for `keep_alive_id`.
    pub(crate) fn take_keepalive_written(&self, keep_alive_id: i32) -> Option<Instant> {
        let mut q = self.keepalive_written_at.lock();
        let pos = q.iter().position(|&(id, _)| id == keep_alive_id)?;
        let (_, written_at) = q[pos];
        q.drain(..=pos);
        Some(written_at)
    }

    /// Updates the lock-free fixed-point (`1/32` blocks) position cache when `state.location` mutates.
    #[inline]
    pub(crate) fn update_last_fixed_pos(&self, loc: Location) {
        let (fx, fy, fz) = loc.fixed_point_xyz();
        self.last_fx.store(fx, Ordering::Relaxed);
        self.last_fy.store(fy, Ordering::Relaxed);
        self.last_fz.store(fz, Ordering::Relaxed);
    }

    /// Returns `true` if `self` and `target_name` share a cooperative scoreboard team on `self`'s
    /// client (`see_friendly_invisibles`: `friendly_fire & 0x02 != 0`), distinguishing BedWars/team
    /// allies from cosmetic rank-prefix teams.
    pub(crate) fn is_cooperative_teammate(&self, target_name: &str) -> bool {
        self.created_teams.lock().values().any(|s| {
            (s.meta.friendly_fire & 0x02) != 0
                && s.members.contains(&self.profile.name)
                && s.members.contains(target_name)
        })
    }

    /// Updates the player's last-broadcast movement anchor (e.g. after teleport/setback/world switch)
    /// and clears the pending movement dirty flag.
    pub(crate) fn mark_movement_synced(&self, world: &str, loc: Location) {
        let _ = self.mark_movement_synced_returning_prev(world, loc);
    }

    /// Updates the player's last-broadcast movement anchor and returns the previous synced
    /// fixed-point `(fx, fy, fz)` if it belonged to the same `world`.
    pub(crate) fn mark_movement_synced_returning_prev(
        &self,
        world: &str,
        loc: Location,
    ) -> Option<(i32, i32, i32)> {
        let (fx, fy, fz) = loc.fixed_point_xyz();
        self.last_fx.store(fx, Ordering::Relaxed);
        self.last_fy.store(fy, Ordering::Relaxed);
        self.last_fz.store(fz, Ordering::Relaxed);
        let mut synced = self.last_synced_move.lock();
        let prev = if synced.world == world {
            Some((synced.fx, synced.fy, synced.fz))
        } else {
            synced.world.clear();
            synced.world.push_str(world);
            None
        };
        synced.fx = fx;
        synced.fy = fy;
        synced.fz = fz;
        synced.yaw_b = loc.yaw_byte();
        synced.pitch_b = loc.pitch_byte();
        synced.force_teleport = false;
        self.movement_dirty.store(false, Ordering::Release);
        prev
    }

    /// Forces the next coalesced movement flush for this player to emit an absolute `EntityTeleport`.
    pub(crate) fn mark_force_teleport_sync(&self) {
        self.last_synced_move.lock().force_teleport = true;
    }

    /// Returns `true` if `target_uuid` is currently spawned as an entity on this viewer's client.
    #[inline]
    pub(crate) fn is_tracking_player(&self, target_uuid: Uuid) -> bool {
        self.tracked_players.lock().contains_key(&target_uuid)
    }

    /// Returns `true` if world entity `entity_id` is currently spawned on this viewer's client.
    #[inline]
    pub(crate) fn is_tracking_world_entity(&self, entity_id: EntityId) -> bool {
        self.tracked_world_entities.lock().contains(&entity_id)
    }

    /// Resets tracked airborne fall-start height and accumulated fall distance.
    pub fn reset_fall(&self) {
        *self.fall_start_y.lock() = None;
        *self.fall_distance.lock() = 0.0;
    }

    /// Resets hurt invulnerability frame state (`hurt_resistant_ticks = 0`, `last_damage = 0.0`).
    pub fn reset_hurt_frames(&self) {
        self.hurt_state.lock().reset();
    }

    /// Returns `true` if the player is currently blocking with a sword.
    pub fn is_sword_blocking(&self) -> bool {
        self.active_item_use
            .lock()
            .as_ref()
            .is_some_and(|u| u.kind == ActiveItemUseKind::SwordBlock)
    }

    /// Returns the raw 0-indexed Minecraft potion amplifier (`Some(0)` = level I) for `effect_id`
    /// if active and non-expired at `current_tick`.
    pub fn effect_amplifier(&self, effect_id: i8, current_tick: u64) -> Option<i8> {
        let states = self.effect_states.lock();
        states
            .get(&effect_id)
            .and_then(|&(amp, expires_at)| (current_tick < expires_at).then_some(amp.max(0)))
    }

    /// Returns `(haste_amp, mining_fatigue_amp)` in raw 0-based Minecraft units
    /// (`None` = inactive, `Some(0)` = level I) for [`a05777mc_anticheat::is_vanilla_instant_break`].
    pub(crate) fn raw_mining_effect_amplifiers(&self, current_tick: u64) -> (Option<u8>, Option<u8>) {
        let states = self.effect_states.lock();
        let haste = states
            .get(&3)
            .and_then(|&(amp, expires_at)| (current_tick < expires_at).then_some(amp.max(0) as u8));
        let fatigue = states
            .get(&4)
            .and_then(|&(amp, expires_at)| (current_tick < expires_at).then_some(amp.max(0) as u8));
        (haste, fatigue)
    }

    /// Returns `(haste_level, mining_fatigue_level)` in 1-based units (`0` = none, `1` = level I)
    /// for non-expired mining potion effects at `current_tick`.
    #[allow(dead_code)]
    pub(crate) fn mining_effect_amplifiers(&self, current_tick: u64) -> (u8, u8) {
        let (haste, fatigue) = self.raw_mining_effect_amplifiers(current_tick);
        (
            haste.map_or(0, |a| a.saturating_add(1)),
            fatigue.map_or(0, |a| a.saturating_add(1)),
        )
    }

    /// Returns `true` if this player is disconnecting or has already been marked for kick.
    #[inline]
    pub(crate) fn is_disconnecting(&self) -> bool {
        self.disconnect_flag.load(Ordering::SeqCst)
    }

    /// Handles a full outbound channel error, disconnecting immediately on critical state
    /// packets or after [`OUTBOUND_CONGESTION_DROP_KICK_THRESHOLD`] consecutive non-critical drops.
    pub(crate) fn handle_outbound_full(&self, is_critical: bool) {
        if is_critical {
            tracing::warn!(
                player = %self.profile.name,
                "outbound queue overflowed on critical state packet; disconnecting stalled client"
            );
            self.kick(ChatComponent::from_legacy_str(self.language.tr(
                "§c网络连接拥塞，状态同步超时。",
                "§cNetwork congested: state sync timed out.",
            )));
            return;
        }
        let streak = self
            .outbound_drop_streak
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        if streak >= OUTBOUND_CONGESTION_DROP_KICK_THRESHOLD {
            tracing::warn!(
                player = %self.profile.name,
                drop_streak = streak,
                "sustained outbound queue congestion exceeded threshold; disconnecting stalled client"
            );
            self.kick(ChatComponent::from_legacy_str(self.language.tr(
                "§c网络连接拥塞，状态同步超时。",
                "§cNetwork congested: state sync timed out.",
            )));
        }
    }

    /// Attempts to enqueue a packet onto this player's non-blocking outbound channel,
    /// returning `Ok(())` when queued, `Err(true)` if the bounded queue is full, or `Err(false)`
    /// if the channel is closed / player is already disconnecting.
    pub fn try_send(&self, packet: PlayClientbound) -> Result<(), bool> {
        if self.disconnect_flag.load(Ordering::Acquire) {
            return Err(false);
        }
        let is_teleport = matches!(packet, PlayClientbound::PlayerPositionAndLook { .. });
        if is_teleport {
            self.pending_outbound_teleports
                .fetch_add(1, Ordering::AcqRel);
        }
        match self
            .outbound_tx
            .try_send(OutboundPacket::Play(Box::new(packet)))
        {
            Ok(()) => {
                self.outbound_drop_streak.store(0, Ordering::Relaxed);
                Ok(())
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                if is_teleport {
                    self.pending_outbound_teleports
                        .fetch_sub(1, Ordering::AcqRel);
                }
                Err(true)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                if is_teleport {
                    self.pending_outbound_teleports
                        .fetch_sub(1, Ordering::AcqRel);
                }
                Err(false)
            }
        }
    }

    /// Attempts to enqueue an already-framed, unencrypted wire frame onto this player's outbound channel.
    pub fn try_send_preframed(&self, frame: Arc<Bytes>) -> Result<(), bool> {
        if self.disconnect_flag.load(Ordering::Acquire) {
            return Err(false);
        }
        match self.outbound_tx.try_send(OutboundPacket::PreFramed(frame)) {
            Ok(()) => {
                self.outbound_drop_streak.store(0, Ordering::Relaxed);
                Ok(())
            }
            Err(mpsc::error::TrySendError::Full(_)) => Err(true),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(false),
        }
    }

    /// Enqueues a drop-safe anticheat transaction boundary onto this player's outbound channel.
    /// Never allocates a transaction ID if the queue is full or the player is disconnecting.
    pub(crate) fn try_send_tx_boundary(&self, ev: TxEvent) {
        let _ = self.try_send_tx_boundary_checked(ev);
    }

    /// Enqueues a drop-safe anticheat transaction boundary, returning `true` if accepted by the channel.
    pub(crate) fn try_send_tx_boundary_checked(&self, ev: TxEvent) -> bool {
        if self.disconnect_flag.load(Ordering::Acquire) {
            return false;
        }
        match self
            .outbound_tx
            .try_send(OutboundPacket::TxBoundary(Box::new(ev)))
        {
            Ok(()) => {
                self.outbound_drop_streak.store(0, Ordering::Relaxed);
                true
            }
            Err(_) => false,
        }
    }

    /// Enqueues a pre-framed wire frame onto this player's outbound channel.
    pub fn send_preframed(&self, frame: Arc<Bytes>) {
        let _ = self.send_preframed_checked(frame);
    }

    /// Enqueues a pre-framed wire frame onto this player's outbound channel, returning `true` if queued.
    pub(crate) fn send_preframed_checked(&self, frame: Arc<Bytes>) -> bool {
        match self.try_send_preframed(frame) {
            Ok(()) => true,
            Err(is_full) => {
                if is_full {
                    self.handle_outbound_full(false);
                }
                tracing::debug!(
                    player = %self.profile.name,
                    queue_full = is_full,
                    "dropping preframed outbound packet for slow/closed player channel"
                );
                false
            }
        }
    }

    /// Enqueues a low-priority pre-framed wire frame (e.g. remote entity movement/look) eligible
    /// for short coalescing delay in the connection writer loop.
    pub fn send_preframed_low_priority(&self, frame: Arc<Bytes>) {
        let _ = self.send_preframed_low_priority_checked(frame);
    }

    /// Enqueues a low-priority pre-framed wire frame, returning `true` if accepted by the channel.
    pub(crate) fn send_preframed_low_priority_checked(&self, frame: Arc<Bytes>) -> bool {
        if self.disconnect_flag.load(Ordering::Acquire) {
            return false;
        }
        match self
            .outbound_tx
            .try_send(OutboundPacket::PreFramedLowPriority(frame))
        {
            Ok(()) => {
                self.outbound_drop_streak.store(0, Ordering::Relaxed);
                true
            }
            Err(err) => {
                let is_full = matches!(err, mpsc::error::TrySendError::Full(_));
                if is_full {
                    self.handle_outbound_full(false);
                }
                tracing::debug!(
                    player = %self.profile.name,
                    queue_full = is_full,
                    "dropping low-priority preframed packet for slow/closed player channel"
                );
                false
            }
        }
    }

    /// Alias for [`Self::send`] wrapping `packet` into [`OutboundPacket::Play`].
    #[inline]
    pub fn send_packet(&self, packet: PlayClientbound) {
        self.send(packet);
    }

    /// Enqueues a packet onto this player's non-blocking outbound channel.
    ///
    /// If a critical state-synchronization packet cannot be enqueued because the
    /// outbound queue is full, kicks the stalled client so it cannot silently desync.
    pub fn send(&self, packet: PlayClientbound) {
        let is_critical = is_critical_play_packet(&packet);
        if let Err(is_full) = self.try_send(packet) {
            if is_full {
                self.handle_outbound_full(is_critical);
            }
            if !(is_full && is_critical) {
                tracing::debug!(
                    player = %self.profile.name,
                    queue_full = is_full,
                    "dropping outbound packet for slow/closed player channel"
                );
            }
        }
    }

    /// Atomically frames and enqueues `SetCenterChunk` (optional), `ChunkBatchStart`,
    /// pre-compressed shared chunk wire frames, and `ChunkBatchFinished { batch_size }` under
    /// `chunk_batch_lock`.
    pub(crate) fn send_preframed_chunk_batch(
        &self,
        center: Option<ChunkPos>,
        prepared: Vec<(ChunkPos, Arc<[Arc<Bytes>]>)>,
    ) -> Vec<ChunkPos> {
        let _batch_guard = self.chunk_batch_lock.lock();
        if let Some(c) = center {
            if let Err(true) = self.try_send(PlayClientbound::SetCenterChunk {
                chunk_x: c.x,
                chunk_z: c.z,
            }) {
                self.kick(ChatComponent::from_legacy_str(self.language.tr(
                    "§c网络连接拥塞，区块同步超时。",
                    "§cNetwork congested: chunk sync timed out.",
                )));
                return Vec::new();
            }
        }
        if prepared.is_empty() {
            return Vec::new();
        }
        if let Err(is_full) = self.try_send(PlayClientbound::ChunkBatchStart) {
            if is_full {
                self.kick(ChatComponent::from_legacy_str(self.language.tr(
                    "§c网络连接拥塞，区块同步超时。",
                    "§cNetwork congested: chunk sync timed out.",
                )));
            }
            return Vec::new();
        }

        let mut loaded = Vec::with_capacity(prepared.len());
        let mut stalled = false;
        'outer: for (cpos, frames) in prepared {
            if frames.is_empty() {
                continue;
            }
            for frame in frames.iter() {
                match self.try_send_preframed(Arc::clone(frame)) {
                    Ok(()) => {}
                    Err(true) => {
                        stalled = true;
                        break 'outer;
                    }
                    Err(false) => {
                        return loaded;
                    }
                }
            }
            loaded.push(cpos);
        }

        let batch_size = loaded.len() as i32;
        if let Err(true) = self.try_send(PlayClientbound::ChunkBatchFinished { batch_size }) {
            stalled = true;
        }
        if stalled {
            self.kick(ChatComponent::from_legacy_str(self.language.tr(
                "§c网络连接拥塞，区块同步超时。",
                "§cNetwork congested: chunk sync timed out.",
            )));
        }
        loaded
    }

    /// Atomically frames and enqueues `SetCenterChunk` (optional), `ChunkBatchStart`,
    /// non-empty chunk packets, and `ChunkBatchFinished { batch_size }` under `chunk_batch_lock`
    /// so concurrent callers can never nest `ChunkBatchStart` or miscount `batch_size`.
    ///
    /// Empty unload packets (`primary_bit_mask == 0 && data.is_empty()`) are filtered out prior
    /// to batching. If the outbound queue overflows mid-batch, the stalled client is kicked
    /// cleanly and failed chunks are not reported as loaded.
    #[cfg(test)]
    pub(crate) fn send_chunk_batch(
        &self,
        center: Option<ChunkPos>,
        prepared: Vec<(ChunkPos, PlayClientbound)>,
    ) -> Vec<ChunkPos> {
        let _batch_guard = self.chunk_batch_lock.lock();
        if let Some(c) = center {
            if let Err(true) = self.try_send(PlayClientbound::SetCenterChunk {
                chunk_x: c.x,
                chunk_z: c.z,
            }) {
                self.kick(ChatComponent::from_legacy_str(self.language.tr(
                    "§c网络连接拥塞，区块同步超时。",
                    "§cNetwork congested: chunk sync timed out.",
                )));
                return Vec::new();
            }
        }

        let valid: Vec<(ChunkPos, PlayClientbound)> = prepared
            .into_iter()
            .filter(|(_, pkt)| !is_empty_chunk_unload_packet(pkt))
            .collect();
        if valid.is_empty() {
            return Vec::new();
        }

        if let Err(is_full) = self.try_send(PlayClientbound::ChunkBatchStart) {
            if is_full {
                self.kick(ChatComponent::from_legacy_str(self.language.tr(
                    "§c网络连接拥塞，区块同步超时。",
                    "§cNetwork congested: chunk sync timed out.",
                )));
            }
            return Vec::new();
        }

        let mut loaded = Vec::with_capacity(valid.len());
        let mut stalled = false;
        for (cpos, pkt) in valid {
            match self.try_send(pkt) {
                Ok(()) => loaded.push(cpos),
                Err(true) => {
                    stalled = true;
                    break;
                }
                Err(false) => {
                    return loaded;
                }
            }
        }

        let batch_size = loaded.len() as i32;
        if let Err(true) = self.try_send(PlayClientbound::ChunkBatchFinished { batch_size }) {
            stalled = true;
        }
        if stalled {
            self.kick(ChatComponent::from_legacy_str(self.language.tr(
                "§c网络连接拥塞，区块同步超时。",
                "§cNetwork congested: chunk sync timed out.",
            )));
        }
        loaded
    }

    /// Records the disconnect reason and signals the connection loop to immediately send
    /// `PlayClientbound::Disconnect` and terminate without draining queued packets.
    pub fn kick(&self, reason: ChatComponent) {
        let mut guard = self.disconnect_reason.lock();
        if guard.is_none() && !self.disconnect_flag.load(Ordering::Acquire) {
            *guard = Some(reason);
            let was_set = self.disconnect_flag.swap(true, Ordering::SeqCst);
            drop(guard);
            if !was_set {
                self.disconnect_notify.notify_one();
            }
        }
    }

    /// Returns a read-only [`PlayerSnapshot`] of this player's current state.
    pub fn snapshot(&self) -> PlayerSnapshot {
        let world = self.world.read().clone();
        let st = self.state.read();
        PlayerSnapshot {
            entity_id: self.entity_id,
            uuid: self.profile.uuid,
            username: self.profile.name.clone(),
            location: st.location,
            gamemode: st.gamemode,
            ping: st.ping,
            bungee_forwarded: st.bungee_forwarded,
            remote_addr: st.remote_addr,
            world,
            protocol_version: self.protocol_version,
            version_name: self.version_name.clone(),
            health: st.health,
            food: st.food,
            held_slot: st.inventory.held_slot(),
            invisible: self.invisible.load(Ordering::Relaxed),
        }
    }

    /// Converts this player into a `PlayerListAddEntry` preserving live profile properties (skins).
    pub fn to_player_list_entry(&self) -> PlayerListAddEntry {
        let st = self.state.read();
        PlayerListAddEntry {
            profile: st.profile.clone(),
            gamemode: st.gamemode,
            ping: st.ping,
            display_name: None,
        }
    }

    /// Builds protocol metadata including sneaking, sprinting, item use (`0x10`),
    /// invisibility, health, blended potion swirl color (index `7`), skin parts, and
    /// absorption hearts (index `17`).
    pub fn current_metadata(&self) -> EntityMetadata {
        let invisible = self.invisible.load(Ordering::Relaxed);
        let using_item = self.active_item_use.lock().is_some();
        let potion_color = {
            let states = self.effect_states.lock();
            combat::compute_blended_potion_color(states.iter().map(|(&id, &(amp, _))| (id, amp)))
        };
        let absorption = *self.absorption.lock();
        let st = self.state.read();
        build_player_metadata_full(&st, invisible, using_item, potion_color, absorption)
    }
}

/// Reusable scratch buffers for 20 Hz coalesced player movement flushes, eliminating per-tick
/// `HashMap` / `Vec` reallocations across 200+ concurrent players.
#[derive(Default)]
pub(crate) struct MoveFlushScratch {
    recipients: Vec<Arc<ConnectedPlayer>>,
    encoded_buckets: Vec<(i32, i32, Option<Arc<Bytes>>)>,
    frame_slab: BytesMut,
    viewer_batches: HashMap<Uuid, (Arc<ConnectedPlayer>, Vec<EntityPosUpdate>)>,
    viewer_destroys: HashMap<Uuid, (Arc<ConnectedPlayer>, Vec<i32>)>,
}

/// Shared runtime state of a a05777MC server instance.
pub struct ServerInner {
    pub config: ServerConfig,
    pub runtime_config: RwLock<ServerConfig>,
    pub config_path: PathBuf,
    pub worlds: Arc<WorldManager>,
    pub default_world_name: String,
    pub persist_disk: bool,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) ops_persist_lock: Mutex<()>,
    pub(crate) bans_persist_lock: Mutex<()>,
    pub(crate) ops_load_failed: AtomicBool,
    pub(crate) bans_load_failed: AtomicBool,
    pub(crate) op_names: DashMap<Uuid, String>,
    pub(crate) ban_records: DashMap<String, PersistedBanEntry>,
    pub anticheat: Arc<AnticheatEngine>,
    /// Lock-free mirror of `runtime_config.anticheat.enabled` (avoids global RwLock contention
    /// across 4,000+ pkt/s hot paths; synced on startup and `/ac reload` / `/ac toggle`).
    pub(crate) anticheat_enabled: AtomicBool,
    /// Reusable per-tick scratch buffers for `flush_dirty_player_movements_with_snapshot`.
    pub(crate) move_flush_scratch: Mutex<MoveFlushScratch>,
    pub alerts_muted: DashSet<Uuid>,
    pub manual_exempt: DashSet<Uuid>,
    pub hidden_players: DashSet<(Uuid, Uuid)>,
    pub players: DashMap<Uuid, Arc<ConnectedPlayer>>,
    pub players_by_name: DashMap<String, Uuid>,
    pub players_by_entity_id: DashMap<EntityId, Arc<ConnectedPlayer>>,
    pub world_players: DashMap<String, WorldPlayerMap>,
    pub pending_uuids: DashSet<Uuid>,
    pub pending_names: DashSet<String>,
    /// UUIDs and lowercased usernames currently executing `PlayerSessionGuard::cleanup`
    /// (`PlayerQuitEvent` + quit broadcast) after unregistering from `players`.
    /// Guarded strictly under `login_lock` so `PlayerQuitEvent(Conn 1)` strictly happens-before
    /// `LoginReservation::acquire(Conn 2)` and `PlayerJoinEvent(Conn 2)`.
    pub(crate) quitting_uuids: Mutex<HashSet<Uuid>>,
    pub(crate) quitting_names: Mutex<HashSet<String>>,
    pub banned_uuids: DashMap<Uuid, String>,
    pub banned_names: DashMap<String, String>,
    pub(crate) unauth_conns_by_ip: DashMap<IpAddr, usize>,
    pub(crate) unauth_semaphore: Arc<Semaphore>,
    pub login_lock: Mutex<()>,
    /// Serializes `players` / `world_players` / `player.world` membership changes against `unload_world`
    /// (strict lock order: `login_lock` / `chunk_stream_lock` -> `world_index_lock` -> `player.world` -> `player.state` -> `world_players` bucket).
    pub world_index_lock: Mutex<()>,
    pub passenger_lock: Mutex<()>,
    pub vehicle_to_passenger: DashMap<Uuid, Uuid>,
    pub passenger_to_vehicle: DashMap<Uuid, Uuid>,
    pub world_chests: DashMap<(String, BlockPos), Arc<Mutex<[Slot; CONTAINER_CHEST_SLOTS]>>>,
    pub open_chest_viewers: DashMap<(String, BlockPos), HashSet<Uuid>>,
    pub(crate) container_lid_sync: Mutex<ContainerLidSyncState>,
    pub(crate) has_dirty_container_lids: AtomicBool,
    pub(crate) chest_viewer_sync: Mutex<ChestViewerSyncState>,
    pub(crate) has_dirty_chest_viewers: AtomicBool,
    pub ender_chests: DashMap<Uuid, Arc<Mutex<[Slot; CONTAINER_CHEST_SLOTS]>>>,
    pub npcs: DashMap<EntityId, NpcEntry>,
    pub holograms: DashMap<EntityId, HologramLineEntry>,
    pub dropped_items: DashMap<EntityId, DroppedItemEntry>,
    pub dropped_items_by_world: DashMap<String, Arc<RwLock<HashSet<EntityId>>>>,
    pub mobs: DashMap<EntityId, MobEntry>,
    /// Previous mob location + server tick recorded on each mob movement update for
    /// non-player combat lag compensation.
    pub(crate) mob_prev_locations: DashMap<EntityId, (Location, u64)>,
    pub objects: DashMap<EntityId, ObjectEntityEntry>,
    pub arrows: DashMap<EntityId, ArrowEntry>,
    pub chunk_wire_cache: Arc<ChunkWireCache>,
    pub(crate) chunk_load_pool: Arc<ChunkLoadPool>,
    pub(crate) pending_chunk_stream_count: AtomicUsize,
    pub(crate) chunk_unload_in_progress: Arc<AtomicBool>,
    pub(crate) pending_visual_dirty_count: AtomicIsize,
    pub ping_dirty_players: DashSet<Uuid>,
    pub pending_npc_tab_removal_count: AtomicUsize,
    pub pending_chunk_resync_count: AtomicUsize,
    pub entity_ids: EntityIdAllocator,
    pub rsa_keypair: RsaKeyPair,
    pub crypto_semaphore: Arc<Semaphore>,
    pub cached_favicon: Option<String>,
    pub session_verifier: Arc<dyn SessionVerifier>,
    pub events: Arc<EventBus>,
    pub commands: Arc<CommandRegistry>,
    pub scheduler: Arc<TaskScheduler>,
    pub permissions: Arc<DefaultPermissionManager>,
    pub services: Arc<ServiceRegistry>,
    pub plugin_manager: Mutex<Option<PluginManager>>,
    pub loaded_plugins_cache: Vec<PluginMetadata>,
    pub tps: RwLock<f64>,
    pub tick_count: AtomicU64,
    pub next_keep_alive_id: AtomicI32,
    pub active_connections: AtomicUsize,
    pub connections_drained: Notify,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_rx: watch::Receiver<bool>,
    pub stopped_tx: watch::Sender<bool>,
    pub stopped_rx: watch::Receiver<bool>,
}

impl ServerInner {
    /// Returns the primary/default [`World`] instance.
    pub fn default_world(&self) -> Arc<World> {
        self.worlds
            .get_world(&self.default_world_name)
            .expect("default world must always be registered")
    }

    /// Returns the number of currently connected players in `Play` state.
    pub fn online_player_count(&self) -> usize {
        self.players.len()
    }

    /// Returns the current server tick counter.
    pub fn current_tick(&self) -> u64 {
        self.tick_count.load(Ordering::Relaxed)
    }

    /// Returns whether anticheat is enabled in the active runtime server configuration (lock-free).
    #[inline]
    pub(crate) fn is_anticheat_enabled(&self) -> bool {
        self.anticheat_enabled.load(Ordering::Relaxed)
    }

    /// Allocates a strictly positive KeepAlive challenge ID shared between initial join and periodic polling.
    pub fn next_keep_alive_id(&self) -> i32 {
        loop {
            let cur = self.next_keep_alive_id.load(Ordering::Relaxed);
            let next = if cur >= i32::MAX - 1 || cur <= 0 {
                1
            } else {
                cur + 1
            };
            if self
                .next_keep_alive_id
                .compare_exchange(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return cur.max(1);
            }
        }
    }

    /// Allocates a strictly positive [`EntityId`] (`>= 1`, required by `26.2+` clients).
    pub fn allocate_entity_id(&self) -> EntityId {
        loop {
            let id = self.entity_ids.allocate();
            if id.0 >= 1 {
                return id;
            }
        }
    }

    /// Registers an online player across all fast indexes (`players`, `players_by_name`,
    /// `players_by_entity_id`, and `world_players`).
    pub(crate) fn register_online_player(
        &self,
        player: Arc<ConnectedPlayer>,
        profile_lower: String,
    ) {
        let uuid = player.profile.uuid;
        let eid = player.entity_id;
        let _idx_guard = self.world_index_lock.lock();
        let world_name = player.world.read().clone();
        self.players.insert(uuid, Arc::clone(&player));
        self.players_by_name.insert(profile_lower, uuid);
        self.players_by_entity_id.insert(eid, Arc::clone(&player));
        let bucket = self
            .world_players
            .entry(world_name)
            .or_insert_with(|| Arc::new(RwLock::new(HashMap::new())))
            .value()
            .clone();
        bucket.write().insert(uuid, player);
    }

    /// Unregisters an online player from all fast indexes if the live entry matches `entity_id`.
    pub(crate) fn unregister_online_player(
        &self,
        uuid: Uuid,
        entity_id: EntityId,
        profile_lower: &str,
    ) -> Option<Arc<ConnectedPlayer>> {
        let removed = {
            let _idx_guard = self.world_index_lock.lock();
            if !self
                .players
                .get(&uuid)
                .is_some_and(|p| p.entity_id == entity_id)
            {
                return None;
            }
            let removed = self.players.remove(&uuid).map(|(_, p)| p);
            self.players_by_name.remove(profile_lower);
            self.players_by_entity_id
                .remove_if(&entity_id, |_, p| p.profile.uuid == uuid);
            if let Some(ref player) = removed {
                player.disconnect_flag.store(true, Ordering::SeqCst);
                let world_name = player.world.read().clone();
                if let Some(bucket) = self
                    .world_players
                    .get(&world_name)
                    .map(|e| Arc::clone(e.value()))
                {
                    let empty = {
                        let mut map = bucket.write();
                        map.remove(&uuid);
                        map.is_empty()
                    };
                    if empty {
                        self.world_players
                            .remove_if(&world_name, |_, b| b.read().is_empty());
                    }
                }
                self.ping_dirty_players.remove(&uuid);
            }
            removed
        };
        if let Some(ref player) = removed {
            self.clear_player_visual_dirty(player);
            self.clear_player_chunk_stream(player);
            if player.chunk_resync_due.lock().take().is_some() {
                let _ = self.pending_chunk_resync_count.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(1)),
                );
            }
            let pending_npc_len = {
                let mut pending = player.pending_npc_tab_removals.lock();
                let n = pending.len();
                pending.clear();
                n
            };
            if pending_npc_len > 0 {
                let _ = self.pending_npc_tab_removal_count.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(pending_npc_len)),
                );
            }
        }
        removed
    }

    /// Moves `player` from `old_world` to `new_world` in the `world_players` index.
    /// Caller MUST already hold `self.world_index_lock`.
    fn move_player_world_index_locked(
        &self,
        player: &Arc<ConnectedPlayer>,
        old_world: &str,
        new_world: &str,
    ) {
        if old_world == new_world {
            return;
        }
        let uuid = player.profile.uuid;
        if let Some(old_bucket) = self
            .world_players
            .get(old_world)
            .map(|e| Arc::clone(e.value()))
        {
            let empty = {
                let mut map = old_bucket.write();
                map.remove(&uuid);
                map.is_empty()
            };
            if empty {
                self.world_players
                    .remove_if(old_world, |_, b| b.read().is_empty());
            }
        }
        if self
            .players
            .get(&uuid)
            .is_some_and(|p| p.entity_id == player.entity_id)
        {
            let new_bucket = self
                .world_players
                .entry(new_world.to_string())
                .or_insert_with(|| Arc::new(RwLock::new(HashMap::new())))
                .value()
                .clone();
            new_bucket.write().insert(uuid, Arc::clone(player));
        }
    }

    /// Moves `player` from `old_world` to `new_world` in the `world_players` index.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn move_player_world_index(
        &self,
        player: &Arc<ConnectedPlayer>,
        old_world: &str,
        new_world: &str,
    ) {
        let _idx_guard = self.world_index_lock.lock();
        self.move_player_world_index_locked(player, old_world, new_world);
    }

    /// Looks up a live player by UUID.
    pub fn player(&self, uuid: Uuid) -> Option<Arc<ConnectedPlayer>> {
        self.players.get(&uuid).map(|p| Arc::clone(p.value()))
    }

    /// Looks up a live player by [`EntityId`] in `O(1)`.
    pub fn player_by_entity_id(&self, entity_id: EntityId) -> Option<Arc<ConnectedPlayer>> {
        self.players_by_entity_id
            .get(&entity_id)
            .map(|p| Arc::clone(p.value()))
    }

    /// Looks up a live player by case-insensitive username.
    pub fn player_by_name(&self, name: &str) -> Option<Arc<ConnectedPlayer>> {
        let key = name.to_ascii_lowercase();
        let uuid = self.players_by_name.get(&key).map(|u| *u.value())?;
        self.player(uuid)
    }

    /// Returns cloned `Arc<ConnectedPlayer>` handles for all online players.
    pub fn all_players(&self) -> Vec<Arc<ConnectedPlayer>> {
        self.players
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect()
    }

    /// Returns the number of online players currently in `world` in `O(1)`.
    pub fn world_player_count(&self, world: &str) -> usize {
        self.world_players
            .get(world)
            .map(|entry| entry.value().read().len())
            .unwrap_or(0)
    }

    /// Returns cloned `Arc<ConnectedPlayer>` handles for all online players currently in `world`
    /// in `O(N_world)` using the per-world index.
    pub fn players_in_world(&self, world: &str) -> Vec<Arc<ConnectedPlayer>> {
        let Some(bucket) = self.world_players.get(world).map(|e| Arc::clone(e.value())) else {
            return Vec::new();
        };
        let guard = bucket.read();
        guard.values().cloned().collect()
    }

    /// Returns `true` if any other live non-spectator player, NPC, or mob in `world` is within
    /// `1.85` horizontal blocks and `1.95` vertical blocks of `pos` (for `1.9+` entity-push hints).
    ///
    /// Lock-free and zero-allocation on the player scan: compares directly against each player's
    /// atomic `last_fx`/`last_fy`/`last_fz`, `is_spectator`, and `is_dead` fields inside the
    /// `world_players` read lock (zero `Arc::clone`, zero heap `Vec`, zero `other.state.read()`).
    pub(crate) fn has_nearby_push_entity(
        &self,
        world: &str,
        self_uuid: Uuid,
        pos: Location,
    ) -> bool {
        const MAX_HORIZ_SQ: f64 = 1.85 * 1.85;
        const MAX_VERT: f64 = 1.95;

        let has_hidden = !self.hidden_players.is_empty();
        if let Some(bucket_ref) = self.world_players.get(world) {
            let guard = bucket_ref.value().read();
            if guard.len() > 1 {
                for other in guard.values() {
                    if other.profile.uuid == self_uuid
                        || other.is_dead.load(Ordering::Acquire)
                        || other.is_spectator.load(Ordering::Relaxed)
                        || (has_hidden
                            && self.hidden_players.contains(&(self_uuid, other.profile.uuid)))
                    {
                        continue;
                    }
                    let ox = f64::from(other.last_fx.load(Ordering::Relaxed)) / 32.0;
                    let oy = f64::from(other.last_fy.load(Ordering::Relaxed)) / 32.0;
                    let oz = f64::from(other.last_fz.load(Ordering::Relaxed)) / 32.0;
                    let dx = ox - pos.x;
                    let dz = oz - pos.z;
                    if dx * dx + dz * dz <= MAX_HORIZ_SQ && (oy - pos.y).abs() <= MAX_VERT {
                        return true;
                    }
                }
            }
        }

        if !self.npcs.is_empty() {
            for entry in self.npcs.iter() {
                let npc = entry.value();
                if npc.spec.world != world {
                    continue;
                }
                let nloc = npc.spec.location;
                let dx = nloc.x - pos.x;
                let dz = nloc.z - pos.z;
                if dx * dx + dz * dz <= MAX_HORIZ_SQ && (nloc.y - pos.y).abs() <= MAX_VERT {
                    return true;
                }
            }
        }

        if !self.mobs.is_empty() {
            for entry in self.mobs.iter() {
                let mob = entry.value();
                if mob.world != world {
                    continue;
                }
                let mloc = mob.location;
                let dx = mloc.x - pos.x;
                let dz = mloc.z - pos.z;
                if dx * dx + dz * dz <= MAX_HORIZ_SQ && (mloc.y - pos.y).abs() <= MAX_VERT {
                    return true;
                }
            }
        }

        false
    }

    /// Returns the most recently recorded previous `(location, tick)` for a moving mob entity, if any.
    #[inline]
    pub(crate) fn mob_prev_location(&self, entity_id: EntityId) -> Option<(Location, u64)> {
        self.mob_prev_locations.get(&entity_id).map(|e| *e.value())
    }

    /// Inserts `entity_id` into the per-world dropped-item index for `world`.
    #[inline]
    pub(crate) fn index_dropped_item_insert(&self, world: &str, entity_id: EntityId) {
        let bucket = self
            .dropped_items_by_world
            .entry(world.to_string())
            .or_insert_with(|| Arc::new(RwLock::new(HashSet::new())))
            .value()
            .clone();
        bucket.write().insert(entity_id);
    }

    /// Removes `entity_id` from the per-world dropped-item index for `world`.
    #[inline]
    pub(crate) fn index_dropped_item_remove(&self, world: &str, entity_id: EntityId) {
        if let Some(bucket) = self
            .dropped_items_by_world
            .get(world)
            .map(|e| Arc::clone(e.value()))
        {
            let empty = {
                let mut set = bucket.write();
                set.remove(&entity_id);
                set.is_empty()
            };
            if empty {
                self.dropped_items_by_world
                    .remove_if(world, |_, b| b.read().is_empty());
            }
        }
    }

    /// Attempts to reserve an unauthenticated pre-login connection slot for `peer_ip`.
    ///
    /// Enforces both the global pre-authentication semaphore and the per-IP limit
    /// (`config.network.max_unauthenticated_conns_per_ip`), bypassing the per-IP counter
    /// when `limit == 0` or `peer_ip` is a trusted BungeeCord proxy.
    pub(crate) fn try_acquire_unauth_conn(
        self: &Arc<Self>,
        peer_ip: IpAddr,
    ) -> Option<UnauthConnGuard> {
        let permit = Arc::clone(&self.unauth_semaphore)
            .try_acquire_owned()
            .ok()?;
        let limit = self.config.network.max_unauthenticated_conns_per_ip;
        let is_trusted_proxy =
            self.config.bungeecord.enabled && self.config.bungeecord.is_trusted_proxy(peer_ip);
        if limit == 0 || is_trusted_proxy {
            return Some(UnauthConnGuard {
                server: Arc::clone(self),
                tracked_ip: None,
                _permit: permit,
            });
        }
        let canon = canonicalize_ip(peer_ip);
        match self.unauth_conns_by_ip.entry(canon) {
            dashmap::Entry::Occupied(mut occ) => {
                if *occ.get() >= limit {
                    return None;
                }
                *occ.get_mut() += 1;
            }
            dashmap::Entry::Vacant(vac) => {
                vac.insert(1);
            }
        }
        Some(UnauthConnGuard {
            server: Arc::clone(self),
            tracked_ip: Some(canon),
            _permit: permit,
        })
    }

    /// Records a player arm swing, broadcasting immediately on the first swing in a tick and
    /// coalescing any additional swings within the same tick to cap broadcast rate at 20 Hz.
    pub(crate) fn record_player_swing(&self, player: &ConnectedPlayer, world_name: &str) {
        if player.is_disconnecting() {
            return;
        }
        let cur_tick = self.current_tick();
        if player
            .last_swing_broadcast_tick
            .swap(cur_tick, Ordering::AcqRel)
            != cur_tick
        {
            self.broadcast_world_except(
                world_name,
                player.profile.uuid,
                PlayClientbound::Animation {
                    entity_id: player.entity_id,
                    animation: 0,
                },
            );
        } else if !player.swing_dirty.swap(true, Ordering::SeqCst) {
            self.pending_visual_dirty_count
                .fetch_add(1, Ordering::SeqCst);
            if player.is_disconnecting() {
                self.clear_player_visual_dirty(player);
            }
        }
    }

    /// Records a player metadata change (e.g. sneak/sprint/active-item-use toggle), broadcasting
    /// immediately on the first change in a tick and coalescing rapid repeat toggles to 20 Hz.
    pub(crate) fn record_player_metadata_change(
        &self,
        player: &ConnectedPlayer,
        world_name: &str,
    ) {
        if player.is_disconnecting() {
            return;
        }
        let cur_tick = self.current_tick();
        if player
            .last_metadata_broadcast_tick
            .swap(cur_tick, Ordering::AcqRel)
            != cur_tick
        {
            self.broadcast_world_except(
                world_name,
                player.profile.uuid,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata: player.current_metadata(),
                },
            );
        } else if !player.metadata_dirty.swap(true, Ordering::SeqCst) {
            self.pending_visual_dirty_count
                .fetch_add(1, Ordering::SeqCst);
            if player.is_disconnecting() {
                self.clear_player_visual_dirty(player);
            }
        }
    }

    /// Records a player equipment change for `eq_slot` (`0` = held item, `1..=4` = armor slots),
    /// broadcasting immediately on the first change for that slot in a tick and coalescing rapid
    /// repeat changes within the same tick to cap per-slot observer broadcast rate at 20 Hz.
    pub(crate) fn record_player_equipment_change(
        &self,
        player: &ConnectedPlayer,
        world_name: &str,
        eq_slot: i16,
        item: Slot,
    ) {
        if player.is_disconnecting() {
            return;
        }
        if eq_slot > 0 && player.invisible.load(Ordering::Relaxed) {
            return;
        }
        if !(0..=4).contains(&eq_slot) {
            self.broadcast_world_except(
                world_name,
                player.profile.uuid,
                PlayClientbound::EntityEquipment {
                    entity_id: player.entity_id,
                    slot: eq_slot,
                    item,
                },
            );
            return;
        }
        let idx = eq_slot as usize;
        let cur_tick = self.current_tick();
        if player.last_equipment_broadcast_tick[idx].swap(cur_tick, Ordering::AcqRel) != cur_tick {
            self.broadcast_world_except(
                world_name,
                player.profile.uuid,
                PlayClientbound::EntityEquipment {
                    entity_id: player.entity_id,
                    slot: eq_slot,
                    item,
                },
            );
        } else {
            let bit = 1u8 << idx;
            let prev = player.equipment_dirty_mask.fetch_or(bit, Ordering::SeqCst);
            if prev == 0 {
                self.pending_visual_dirty_count
                    .fetch_add(1, Ordering::SeqCst);
                if player.is_disconnecting() {
                    self.clear_player_visual_dirty(player);
                }
            }
        }
    }

    /// Clears any pending coalesced swing/metadata/equipment dirty flags for `player` on
    /// disconnect so [`Self::pending_visual_dirty_count`] never leaks.
    pub(crate) fn clear_player_visual_dirty(&self, player: &ConnectedPlayer) {
        let mut cleared = 0isize;
        if player.swing_dirty.swap(false, Ordering::SeqCst) {
            cleared += 1;
        }
        if player.metadata_dirty.swap(false, Ordering::SeqCst) {
            cleared += 1;
        }
        if player.equipment_dirty_mask.swap(0, Ordering::SeqCst) != 0 {
            cleared += 1;
        }
        if cleared > 0 {
            self.pending_visual_dirty_count
                .fetch_sub(cleared, Ordering::SeqCst);
        }
    }

    /// Flushes coalesced 20 Hz swing animations, metadata updates, and equipment slot changes
    /// for all dirty players.
    pub(crate) fn flush_dirty_player_visuals_with_snapshot(
        &self,
        tick_players: &[Arc<ConnectedPlayer>],
    ) {
        if self.pending_visual_dirty_count.load(Ordering::Acquire) <= 0 || tick_players.is_empty() {
            return;
        }
        let cur_tick = self.current_tick();
        for player in tick_players {
            let disconnecting = player.is_disconnecting();
            if player.swing_dirty.swap(false, Ordering::SeqCst) {
                self.pending_visual_dirty_count
                    .fetch_sub(1, Ordering::SeqCst);
                if !disconnecting {
                    player
                        .last_swing_broadcast_tick
                        .store(cur_tick, Ordering::Release);
                    let world_name = player.world.read().clone();
                    self.broadcast_world_except(
                        &world_name,
                        player.profile.uuid,
                        PlayClientbound::Animation {
                            entity_id: player.entity_id,
                            animation: 0,
                        },
                    );
                }
            }
            if player.metadata_dirty.swap(false, Ordering::SeqCst) {
                self.pending_visual_dirty_count
                    .fetch_sub(1, Ordering::SeqCst);
                if !disconnecting {
                    player
                        .last_metadata_broadcast_tick
                        .store(cur_tick, Ordering::Release);
                    let world_name = player.world.read().clone();
                    self.broadcast_world_except(
                        &world_name,
                        player.profile.uuid,
                        PlayClientbound::EntityMetadata {
                            entity_id: player.entity_id,
                            metadata: player.current_metadata(),
                        },
                    );
                }
            }
            let eq_mask = player.equipment_dirty_mask.swap(0, Ordering::SeqCst);
            if eq_mask != 0 {
                self.pending_visual_dirty_count
                    .fetch_sub(1, Ordering::SeqCst);
                if !disconnecting {
                    let is_invisible = player.invisible.load(Ordering::Relaxed);
                    let world_name = player.world.read().clone();
                    let mut updates: Vec<(i16, Slot)> = Vec::new();
                    {
                        let st = player.state.read();
                        for (idx, last_tick) in
                            player.last_equipment_broadcast_tick.iter().enumerate()
                        {
                            if (eq_mask & (1u8 << idx)) == 0 {
                                continue;
                            }
                            if idx > 0 && is_invisible {
                                continue;
                            }
                            let item = match idx {
                                0 => st.inventory.held_item().clone(),
                                1 => st.inventory.get_slot(8).clone(),
                                2 => st.inventory.get_slot(7).clone(),
                                3 => st.inventory.get_slot(6).clone(),
                                4 => st.inventory.get_slot(5).clone(),
                                _ => unreachable!(),
                            };
                            last_tick.store(cur_tick, Ordering::Release);
                            updates.push((idx as i16, item));
                        }
                    }
                    for (eq_slot, item) in updates {
                        self.broadcast_world_except(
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
        }
    }

    /// Returns the effective per-player chunk streaming budget per tick (`0` config = unlimited).
    #[inline]
    pub(crate) fn effective_max_chunks_per_tick(&self) -> usize {
        if self.config.performance.max_chunks_per_tick == 0 {
            usize::MAX
        } else {
            self.config.performance.max_chunks_per_tick
        }
    }

    /// Non-blocking cache lookup for pre-compressed chunk wire frames.
    ///
    /// Never triggers disk I/O or generation, and never serves a stale `rev == 0` empty-void
    /// entry for unloaded chunks in writable disk-backed worlds.
    pub(crate) fn try_get_cached_chunk_wire_frames(
        &self,
        world_name: &str,
        world: &Arc<World>,
        cpos: ChunkPos,
        version: ProtocolVersion,
        threshold: i32,
    ) -> Option<Arc<[Arc<Bytes>]>> {
        try_get_cached_chunk_wire_frames_in(
            world_name,
            world.as_ref(),
            &self.chunk_wire_cache,
            cpos,
            version,
            threshold,
        )
    }

    /// Fetches or builds shared pre-compressed wire frame(s) for chunk `cpos` in `world`
    /// for `(version, compression_threshold)`, backed by [`ChunkWireCache`] and using the
    /// zero-round-trip empty-void fast path when `cpos` is an unloaded pure empty-void chunk.
    pub(crate) fn get_or_encode_chunk_wire_frames(
        &self,
        world: &World,
        cpos: ChunkPos,
        version: ProtocolVersion,
        compression_threshold: i32,
    ) -> Option<Arc<[Arc<Bytes>]>> {
        encode_chunk_wire_frames_impl(
            world.name(),
            world,
            &self.chunk_wire_cache,
            cpos,
            version,
            compression_threshold,
        )
    }

    /// Asynchronously fetches or encodes a batch of chunks in `world`, returning results in the
    /// exact input `chunks` order. Hot [`ChunkWireCache`] hits resolve inline with zero thread
    /// hops, while cold misses are offloaded as one batch job onto [`Self::chunk_load_pool`] with
    /// zero locks held across `.await`.
    pub(crate) async fn get_or_encode_chunks_async(
        &self,
        world_name: &str,
        world: &Arc<World>,
        chunks: &[ChunkPos],
        version: ProtocolVersion,
        threshold: i32,
    ) -> Vec<(ChunkPos, Arc<[Arc<Bytes>]>)> {
        if chunks.is_empty() {
            return Vec::new();
        }
        let mut slots: Vec<Option<Arc<[Arc<Bytes>]>>> = Vec::with_capacity(chunks.len());
        let mut misses: Vec<(usize, ChunkPos)> = Vec::new();
        for (idx, &cpos) in chunks.iter().enumerate() {
            if let Some(frames) =
                self.try_get_cached_chunk_wire_frames(world_name, world, cpos, version, threshold)
            {
                slots.push(Some(frames));
            } else {
                slots.push(None);
                misses.push((idx, cpos));
            }
        }
        if !misses.is_empty() {
            let world_name_owned = world_name.to_string();
            let world_ref = Arc::clone(world);
            let cache_ref = Arc::clone(&self.chunk_wire_cache);
            let misses_for_pool = misses.clone();
            let encoded_opt = self
                .chunk_load_pool
                .spawn_result(move || {
                    let mut out = Vec::with_capacity(misses_for_pool.len());
                    for (idx, cpos) in misses_for_pool {
                        if let Some(frames) = encode_chunk_wire_frames_standalone(
                            &world_name_owned,
                            &world_ref,
                            &cache_ref,
                            cpos,
                            version,
                            threshold,
                        ) {
                            out.push((idx, frames));
                        }
                    }
                    out
                })
                .await;
            if let Some(encoded) = encoded_opt {
                for (idx, frames) in encoded {
                    slots[idx] = Some(frames);
                }
            } else {
                for (idx, cpos) in misses {
                    if let Some(frames) = encode_chunk_wire_frames_standalone(
                        world_name,
                        world,
                        &self.chunk_wire_cache,
                        cpos,
                        version,
                        threshold,
                    ) {
                        slots[idx] = Some(frames);
                    }
                }
            }
        }
        let mut result = Vec::with_capacity(chunks.len());
        for (&cpos, frames_opt) in chunks.iter().zip(slots) {
            if let Some(frames) = frames_opt {
                if !frames.is_empty() {
                    result.push((cpos, frames));
                }
            }
        }
        result
    }

    /// Takes a pre-encoded chunk from `player`'s ready queue (if belonging to `world_name`) or
    /// falls back to a non-blocking [`Self::try_get_cached_chunk_wire_frames`] lookup.
    pub(crate) fn take_ready_or_cached_chunk(
        &self,
        player: &ConnectedPlayer,
        world_name: &str,
        world: &Arc<World>,
        cpos: ChunkPos,
        version: ProtocolVersion,
        threshold: i32,
    ) -> Option<Arc<[Arc<Bytes>]>> {
        let ready_hit = {
            let mut queue = player.chunk_stream_queue.lock();
            if queue.world_name == world_name {
                let hit = queue.ready.remove(&cpos);
                if hit.is_some() {
                    queue.pending_set.remove(&cpos);
                    queue.pending.retain(|c| *c != cpos);
                    if queue.pending.is_empty()
                        && player.has_pending_chunks.swap(false, Ordering::AcqRel)
                    {
                        let _ = self.pending_chunk_stream_count.try_update(
                            Ordering::AcqRel,
                            Ordering::Acquire,
                            |cur| Some(cur.saturating_sub(1)),
                        );
                    }
                }
                hit
            } else {
                None
            }
        };
        ready_hit.or_else(|| {
            self.try_get_cached_chunk_wire_frames(world_name, world, cpos, version, threshold)
        })
    }

    /// Queues `chunks` for incremental per-tick delivery to `player` (honoring
    /// `performance.max_chunks_per_tick`) and dispatches background lookahead encoding jobs onto
    /// [`Self::chunk_load_pool`] for cold misses.
    pub(crate) fn queue_player_chunk_stream(
        &self,
        player: &Arc<ConnectedPlayer>,
        world_name: &str,
        world: &Arc<World>,
        chunks: Vec<ChunkPos>,
        reset_queue: bool,
    ) {
        let has_pending = {
            let mut queue = player.chunk_stream_queue.lock();
            if player.is_disconnecting() {
                queue.pending.clear();
                queue.pending_set.clear();
                queue.in_flight.clear();
                queue.ready.clear();
                queue.generation = queue.generation.wrapping_add(1);
                if player.has_pending_chunks.swap(false, Ordering::AcqRel) {
                    let _ = self.pending_chunk_stream_count.try_update(
                        Ordering::AcqRel,
                        Ordering::Acquire,
                        |cur| Some(cur.saturating_sub(1)),
                    );
                }
                return;
            }
            if reset_queue || queue.world_name != world_name {
                queue.pending.clear();
                queue.pending_set.clear();
                queue.in_flight.clear();
                queue.ready.clear();
                queue.world_name.clear();
                queue.world_name.push_str(world_name);
                queue.generation = queue.generation.wrapping_add(1);
            }
            for cpos in chunks {
                if queue.pending_set.insert(cpos) {
                    queue.pending.push_back(cpos);
                }
            }
            if queue.pending.is_empty() {
                if player.has_pending_chunks.swap(false, Ordering::AcqRel) {
                    let _ = self.pending_chunk_stream_count.try_update(
                        Ordering::AcqRel,
                        Ordering::Acquire,
                        |cur| Some(cur.saturating_sub(1)),
                    );
                }
                false
            } else {
                if !player.has_pending_chunks.swap(true, Ordering::AcqRel) {
                    self.pending_chunk_stream_count
                        .fetch_add(1, Ordering::Release);
                }
                true
            }
        };
        if has_pending {
            self.submit_chunk_stream_lookahead(player, world_name, world);
        }
    }

    /// Submits up to lookahead cold-miss chunks from `player`'s stream queue onto
    /// [`Self::chunk_load_pool`]. Workers hold only `Weak<Mutex<ChunkStreamQueue>>`,
    /// `Arc<World>`, and `Arc<ChunkWireCache>` (never `Arc<ServerInner>` or `Arc<ConnectedPlayer>`).
    fn submit_chunk_stream_lookahead(
        &self,
        player: &ConnectedPlayer,
        world_name: &str,
        world: &Arc<World>,
    ) {
        if self.chunk_load_pool.is_closed() || player.is_disconnecting() {
            return;
        }
        let lookahead = self
            .effective_max_chunks_per_tick()
            .min(32)
            .saturating_mul(2)
            .clamp(8, 64);
        let (job_gen, candidates) = {
            let queue = player.chunk_stream_queue.lock();
            if queue.world_name != world_name || queue.pending.is_empty() {
                return;
            }
            let active = queue.in_flight.len() + queue.ready.len();
            if active >= lookahead {
                return;
            }
            let want = lookahead - active;
            let mut cands = Vec::with_capacity(want);
            for &cpos in &queue.pending {
                if cands.len() >= want {
                    break;
                }
                if !queue.in_flight.contains(&cpos) && !queue.ready.contains_key(&cpos) {
                    cands.push(cpos);
                }
            }
            (queue.generation, cands)
        };
        if candidates.is_empty() {
            return;
        }
        let version = ProtocolVersion {
            protocol: player.protocol_version,
        };
        let threshold = player.compression_threshold;
        let mut cold_misses = Vec::new();
        for cpos in candidates {
            if self
                .try_get_cached_chunk_wire_frames(world_name, world, cpos, version, threshold)
                .is_none()
            {
                cold_misses.push(cpos);
            }
        }
        if cold_misses.is_empty() {
            return;
        }
        let to_submit: Vec<ChunkPos> = {
            let mut queue = player.chunk_stream_queue.lock();
            if queue.generation != job_gen || queue.world_name != world_name {
                return;
            }
            let active = queue.in_flight.len() + queue.ready.len();
            let mut allowed = lookahead.saturating_sub(active);
            let mut accepted = Vec::with_capacity(cold_misses.len().min(allowed));
            for cpos in cold_misses {
                if allowed == 0 {
                    break;
                }
                if queue.pending_set.contains(&cpos)
                    && !queue.ready.contains_key(&cpos)
                    && queue.in_flight.insert(cpos)
                {
                    accepted.push(cpos);
                    allowed -= 1;
                }
            }
            accepted
        };
        for (idx, &cpos) in to_submit.iter().enumerate() {
            let queue_weak = Arc::downgrade(&player.chunk_stream_queue);
            let world_name_owned = world_name.to_string();
            let world_ref = Arc::clone(world);
            let cache_ref = Arc::clone(&self.chunk_wire_cache);
            let spawned = self.chunk_load_pool.spawn(move || {
                struct InFlightCleanup {
                    queue: std::sync::Weak<Mutex<ChunkStreamQueue>>,
                    world_name: String,
                    generation: u64,
                    cpos: ChunkPos,
                    done: bool,
                }
                impl Drop for InFlightCleanup {
                    fn drop(&mut self) {
                        if self.done {
                            return;
                        }
                        if let Some(q) = self.queue.upgrade() {
                            let mut guard = q.lock();
                            if guard.generation == self.generation
                                && guard.world_name == self.world_name
                            {
                                guard.in_flight.remove(&self.cpos);
                            }
                        }
                    }
                }
                let mut cleanup = InFlightCleanup {
                    queue: std::sync::Weak::clone(&queue_weak),
                    world_name: world_name_owned.clone(),
                    generation: job_gen,
                    cpos,
                    done: false,
                };
                let frames_opt = encode_chunk_wire_frames_standalone(
                    &world_name_owned,
                    &world_ref,
                    &cache_ref,
                    cpos,
                    version,
                    threshold,
                );
                if let Some(q) = queue_weak.upgrade() {
                    let mut guard = q.lock();
                    if guard.generation == job_gen && guard.world_name == world_name_owned {
                        guard.in_flight.remove(&cpos);
                        if let Some(frames) = frames_opt {
                            if frames.is_empty() {
                                guard.pending_set.remove(&cpos);
                            } else if guard.pending_set.contains(&cpos) {
                                guard.ready.insert(cpos, frames);
                            }
                        } else {
                            guard.pending_set.remove(&cpos);
                        }
                    }
                }
                cleanup.done = true;
            });
            if !spawned {
                let mut queue = player.chunk_stream_queue.lock();
                if queue.generation == job_gen && queue.world_name == world_name {
                    for unsubmitted in &to_submit[idx..] {
                        queue.in_flight.remove(unsubmitted);
                    }
                }
                break;
            }
        }
    }

    /// Retains only `desired` chunk coordinates in `player`'s pending and ready streaming queues.
    pub(crate) fn prune_player_chunk_stream(
        &self,
        player: &ConnectedPlayer,
        desired: &HashSet<ChunkPos>,
    ) {
        let mut queue = player.chunk_stream_queue.lock();
        if queue.pending.is_empty() && queue.ready.is_empty() {
            return;
        }
        queue.pending.retain(|c| desired.contains(c));
        queue.pending_set.retain(|c| desired.contains(c));
        queue.ready.retain(|c, _| desired.contains(c));
        if queue.pending.is_empty() && player.has_pending_chunks.swap(false, Ordering::AcqRel) {
            let _ = self.pending_chunk_stream_count.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |cur| Some(cur.saturating_sub(1)),
            );
        }
    }

    /// Clears `player`'s chunk streaming queue and bumps its generation so any in-flight worker
    /// jobs discard their results cleanly. Idempotent via `has_pending_chunks.swap(false)`.
    pub(crate) fn clear_player_chunk_stream(&self, player: &ConnectedPlayer) {
        let mut queue = player.chunk_stream_queue.lock();
        queue.pending.clear();
        queue.pending_set.clear();
        queue.in_flight.clear();
        queue.ready.clear();
        queue.generation = queue.generation.wrapping_add(1);
        if player.has_pending_chunks.swap(false, Ordering::AcqRel) {
            let _ = self.pending_chunk_stream_count.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |cur| Some(cur.saturating_sub(1)),
            );
        }
    }

    /// Collects unreferenced idle chunks older than `grace_ms` across all loaded worlds without
    /// performing any blocking disk I/O.
    fn collect_idle_chunk_unload_plan(&self, grace_ms: u64) -> Vec<IdleWorldUnloadPlan> {
        let now_ms = a05777mc_world::monotonic_ms();
        let cutoff_ms = if grace_ms == 0 {
            now_ms.saturating_add(1)
        } else {
            now_ms.saturating_sub(grace_ms)
        };
        let has_pending_logins = !self.pending_uuids.is_empty();
        let mut plan = Vec::new();
        for world_name in self.worlds.world_names() {
            let Some(world) = self.worlds.get_world(&world_name) else {
                continue;
            };
            if world.loaded_chunk_count() == 0 {
                continue;
            }
            let candidates = world.loaded_chunk_candidates_for_unload(cutoff_ms, false);
            if candidates.is_empty() {
                continue;
            }
            let players = self.players_in_world(&world_name);
            let mut guard_zones: Vec<(ChunkPos, u32)> = Vec::new();
            for player in &players {
                let (center, vd) = {
                    let st = player.state.read();
                    (st.location.chunk_pos(), st.view_distance)
                };
                let guard_radius = u32::from(vd.clamp(2, 16)) + 2;
                if let Some((_, existing_r)) = guard_zones.iter_mut().find(|(c, _)| *c == center) {
                    *existing_r = (*existing_r).max(guard_radius);
                } else {
                    guard_zones.push((center, guard_radius));
                }
            }
            if has_pending_logins {
                let spawn_cpos = world.spawn_location().chunk_pos();
                if let Some((_, existing_r)) =
                    guard_zones.iter_mut().find(|(c, _)| *c == spawn_cpos)
                {
                    *existing_r = (*existing_r).max(2);
                } else {
                    guard_zones.push((spawn_cpos, 2));
                }
            }

            // Fast-path: reject candidates inside any player/login guard zone in O(unique centers)
            // without allocating any HashSet or touching `loaded_chunks` / `chunk_stream_queue`.
            let mut outside_guard: Vec<ChunkPos> = candidates
                .into_iter()
                .filter(|cpos| {
                    !guard_zones.iter().any(|&(center, radius)| {
                        cpos.x.abs_diff(center.x).max(cpos.z.abs_diff(center.z)) <= radius
                    })
                })
                .collect();
            if outside_guard.is_empty() {
                continue;
            }

            // Only for candidates outside all guard zones, check players' live `loaded_chunks`
            // and active `chunk_stream_queue` entries directly (still zero HashSet allocations).
            for player in &players {
                {
                    let st = player.state.read();
                    outside_guard.retain(|cpos| !st.loaded_chunks.contains(cpos));
                }
                if outside_guard.is_empty() {
                    break;
                }
                {
                    let queue = player.chunk_stream_queue.lock();
                    if queue.world_name == world_name {
                        outside_guard.retain(|cpos| {
                            !queue.pending_set.contains(cpos)
                                && !queue.in_flight.contains(cpos)
                                && !queue.ready.contains_key(cpos)
                        });
                    }
                }
                if outside_guard.is_empty() {
                    break;
                }
            }
            outside_guard.truncate(CHUNK_UNLOAD_MAX_PER_WORLD_PER_SWEEP);
            if !outside_guard.is_empty() {
                plan.push((world_name, world, outside_guard, cutoff_ms));
            }
        }
        plan
    }

    /// Synchronously sweeps and unloads idle, unreferenced chunks older than `grace_ms` across all
    /// loaded worlds and purges their [`ChunkWireCache`] entries. Returns the number unloaded.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn sweep_idle_chunks_sync(&self, grace_ms: u64) -> usize {
        let plan = self.collect_idle_chunk_unload_plan(grace_ms);
        execute_idle_chunk_unload_plan(plan, &self.chunk_wire_cache)
    }

    /// Returns the configured server data directory for persisting `ops.json` and
    /// `banned-players.json`, or `None` when disk persistence or `data_dir` is disabled.
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    fn persist_permissions_locked(&self) {
        if !self.persist_disk || self.ops_load_failed.load(Ordering::Acquire) {
            return;
        }
        let Some(dir) = self.data_dir.as_deref() else {
            return;
        };
        let ops: Vec<PersistedOpEntry> = self
            .permissions
            .list_ops()
            .into_iter()
            .map(|uuid| {
                let name = self
                    .player(uuid)
                    .map(|p| p.profile.name.clone())
                    .or_else(|| self.op_names.get(&uuid).map(|n| n.value().clone()));
                PersistedOpEntry {
                    uuid,
                    name,
                    level: persistence::DEFAULT_OP_LEVEL,
                }
            })
            .collect();
        let data = PersistedPermissions {
            ops,
            player_permissions: self.permissions.list_player_permissions(),
        };
        if let Err(err) = persistence::save_persisted_permissions(dir, &data) {
            tracing::warn!(
                dir = %dir.display(),
                error = %err,
                "failed to persist ops.json"
            );
        }
    }

    /// Atomically persists the current operators and per-player permissions to `<data_dir>/ops.json`.
    pub fn persist_permissions(&self) {
        let _guard = self.ops_persist_lock.lock();
        self.persist_permissions_locked();
    }

    /// Promotes `uuid` to server operator, optionally caches their display name, and persists `ops.json`.
    pub fn add_op_and_persist(&self, uuid: Uuid, name: Option<String>) {
        let _guard = self.ops_persist_lock.lock();
        self.permissions.add_op(uuid);
        if let Some(n) = name {
            let trimmed = n.trim();
            if !trimmed.is_empty() {
                self.op_names.insert(uuid, trimmed.to_string());
            }
        }
        self.persist_permissions_locked();
    }

    /// Demotes `uuid` from server operator and persists `ops.json`. Returns `true` if they were an op.
    pub fn remove_op_and_persist(&self, uuid: Uuid) -> bool {
        let _guard = self.ops_persist_lock.lock();
        let removed = self.permissions.remove_op(uuid);
        self.op_names.remove(&uuid);
        self.persist_permissions_locked();
        removed
    }

    fn persist_bans_locked(&self) {
        if !self.persist_disk || self.bans_load_failed.load(Ordering::Acquire) {
            return;
        }
        let Some(dir) = self.data_dir.as_deref() else {
            return;
        };
        let entries = self.list_bans();
        if let Err(err) = persistence::save_persisted_bans(dir, &entries) {
            tracing::warn!(
                dir = %dir.display(),
                error = %err,
                "failed to persist banned-players.json"
            );
        }
    }

    /// Atomically persists the current player ban list to `<data_dir>/banned-players.json`.
    pub fn persist_bans(&self) {
        let _guard = self.bans_persist_lock.lock();
        self.persist_bans_locked();
    }

    /// Bans a player by UUID and/or username, updating lock-free login indexes and persisting
    /// `banned-players.json` atomically.
    pub fn ban_player(&self, uuid: Option<Uuid>, name: Option<&str>, reason: &str, source: &str) {
        let mut norm_name = name
            .map(|n| n.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let mut resolved_uuid = uuid;
        if resolved_uuid.is_none() && norm_name.is_none() {
            return;
        }
        let _guard = self.bans_persist_lock.lock();
        let matching_keys: Vec<String> = self
            .ban_records
            .iter()
            .filter(|e| {
                let v = e.value();
                (resolved_uuid.is_some() && v.uuid == resolved_uuid)
                    || (norm_name.is_some()
                        && v.name == norm_name
                        && (v.uuid.is_none() || resolved_uuid.is_none()))
            })
            .map(|e| e.key().clone())
            .collect();
        let matching_uuid_count = if resolved_uuid.is_none() {
            matching_keys
                .iter()
                .filter(|k| {
                    self.ban_records
                        .get(k.as_str())
                        .is_some_and(|e| e.value().uuid.is_some())
                })
                .count()
        } else {
            0
        };
        let mut old_names = Vec::new();
        for k in matching_keys {
            if resolved_uuid.is_none()
                && matching_uuid_count > 1
                && self
                    .ban_records
                    .get(&k)
                    .is_some_and(|e| e.value().uuid.is_some())
            {
                // Multiple distinct UUIDs already share this username; never delete/unban any
                // UUID-backed record — only merge a prior name-only entry if present.
                continue;
            }
            if let Some((_, old)) = self.ban_records.remove(&k) {
                if let Some(ou) = old.uuid {
                    if resolved_uuid.is_none() {
                        resolved_uuid = Some(ou);
                    }
                }
                if let Some(on) = old.name {
                    if norm_name.is_none() {
                        norm_name = Some(on);
                    } else if norm_name.as_deref() != Some(on.as_str()) {
                        old_names.push(on);
                    }
                }
            }
        }
        for on in old_names {
            if let Some(remaining_reason) = self
                .ban_records
                .iter()
                .find(|e| e.value().name.as_deref() == Some(on.as_str()))
                .map(|e| e.value().reason.clone())
            {
                self.banned_names.insert(on, remaining_reason);
            } else {
                self.banned_names.remove(&on);
            }
        }
        let entry = PersistedBanEntry {
            uuid: resolved_uuid,
            name: norm_name.clone(),
            reason: reason.to_string(),
            source: source.to_string(),
            created_unix_secs: persistence::unix_timestamp_secs(),
        };
        if let Some(u) = entry.uuid {
            self.banned_uuids.insert(u, entry.reason.clone());
        }
        if let Some(ref n) = entry.name {
            self.banned_names.insert(n.clone(), entry.reason.clone());
        }
        if let Some(key) = ban_record_key(entry.uuid, entry.name.as_deref()) {
            self.ban_records.insert(key, entry);
        }
        self.persist_bans_locked();
    }

    /// Unbans a player matching `target` (either a UUID string or case-insensitive username),
    /// removing both associated UUID and username indexes (preserving shared-name indexes still
    /// referenced by another remaining ban record) and persisting `banned-players.json`.
    pub fn unban_player(&self, target: &str) -> Option<PersistedBanEntry> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parsed_uuid = Uuid::parse_str(trimmed).ok();
        let lower = trimmed.to_ascii_lowercase();

        let _guard = self.bans_persist_lock.lock();
        let matching_keys: Vec<String> = self
            .ban_records
            .iter()
            .filter(|e| {
                let v = e.value();
                parsed_uuid.is_some_and(|u| v.uuid == Some(u))
                    || v.name.as_deref() == Some(lower.as_str())
            })
            .map(|e| e.key().clone())
            .collect();

        let mut removed_entries = Vec::with_capacity(matching_keys.len());
        for k in matching_keys {
            if let Some((_, entry)) = self.ban_records.remove(&k) {
                removed_entries.push(entry);
            }
        }

        let mut removed_entry: Option<PersistedBanEntry> = None;
        let mut changed = !removed_entries.is_empty();
        for entry in removed_entries {
            if let Some(u) = entry.uuid {
                if !self.ban_records.iter().any(|e| e.value().uuid == Some(u)) {
                    self.banned_uuids.remove(&u);
                }
            }
            if let Some(ref n) = entry.name {
                if let Some(remaining_reason) = self
                    .ban_records
                    .iter()
                    .find(|e| e.value().name.as_deref() == Some(n.as_str()))
                    .map(|e| e.value().reason.clone())
                {
                    self.banned_names.insert(n.clone(), remaining_reason);
                } else {
                    self.banned_names.remove(n);
                }
            }
            if removed_entry.is_none() {
                removed_entry = Some(entry);
            }
        }

        if let Some(u) = parsed_uuid {
            if !self.ban_records.iter().any(|e| e.value().uuid == Some(u)) {
                if let Some((_, reason)) = self.banned_uuids.remove(&u) {
                    changed = true;
                    if removed_entry.is_none() {
                        removed_entry = Some(PersistedBanEntry {
                            uuid: Some(u),
                            name: None,
                            reason,
                            source: String::new(),
                            created_unix_secs: 0,
                        });
                    }
                }
            }
        }
        if !self
            .ban_records
            .iter()
            .any(|e| e.value().name.as_deref() == Some(lower.as_str()))
        {
            if let Some((_, reason)) = self.banned_names.remove(&lower) {
                changed = true;
                if removed_entry.is_none() {
                    removed_entry = Some(PersistedBanEntry {
                        uuid: None,
                        name: Some(lower),
                        reason,
                        source: String::new(),
                        created_unix_secs: 0,
                    });
                }
            }
        }

        if changed {
            self.persist_bans_locked();
        }
        removed_entry
    }

    /// Returns a deterministically sorted snapshot of all active player bans, including any
    /// direct entries inserted into `banned_uuids` or `banned_names`.
    pub fn list_bans(&self) -> Vec<PersistedBanEntry> {
        let mut entries: Vec<PersistedBanEntry> = self
            .ban_records
            .iter()
            .map(|e| e.value().clone())
            .collect();
        let mut covered_uuids: HashSet<Uuid> = entries.iter().filter_map(|e| e.uuid).collect();
        let mut covered_names: HashSet<String> =
            entries.iter().filter_map(|e| e.name.clone()).collect();

        for entry in self.banned_uuids.iter() {
            let u = *entry.key();
            if covered_uuids.insert(u) {
                entries.push(PersistedBanEntry {
                    uuid: Some(u),
                    name: None,
                    reason: entry.value().clone(),
                    source: String::new(),
                    created_unix_secs: 0,
                });
            }
        }
        for entry in self.banned_names.iter() {
            let n = entry.key().to_ascii_lowercase();
            if covered_names.insert(n.clone()) {
                entries.push(PersistedBanEntry {
                    uuid: None,
                    name: Some(n),
                    reason: entry.value().clone(),
                    source: String::new(),
                    created_unix_secs: 0,
                });
            }
        }
        entries.sort_by(|a, b| {
            a.uuid
                .cmp(&b.uuid)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.created_unix_secs.cmp(&b.created_unix_secs))
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.reason.cmp(&b.reason))
        });
        entries
    }

    /// Delivers `packet` to every viewer in `viewers`, encoding & compressing ONCE per distinct
    /// `(protocol_version, compression_threshold)` when `viewers.len() >= 2` and `packet` is stateless.
    pub(crate) fn send_packet_to_viewers(
        viewers: &[Arc<ConnectedPlayer>],
        packet: PlayClientbound,
        low_priority: bool,
    ) {
        if viewers.is_empty() {
            return;
        }
        if viewers.len() == 1 {
            viewers[0].send(packet);
            return;
        }
        if !is_stateless_play_clientbound(&packet) {
            for viewer in viewers {
                viewer.send(packet.clone());
            }
            return;
        }
        let is_critical = is_critical_play_packet(&packet);
        // Group wire encoding once per distinct `(protocol_version, compression_threshold)` pair
        // (typically 1–4 variants across the server) and share `Arc<Bytes>` across all viewers.
        let mut per_proto: Vec<ProtoPreframeCacheEntry> = Vec::with_capacity(4);
        for viewer in viewers {
            let key = (viewer.protocol_version, viewer.compression_threshold);
            let cached_idx = if let Some(idx) = per_proto.iter().position(|(k, _)| *k == key) {
                idx
            } else {
                let encoded = preframe_stateless_broadcast(
                    ProtocolVersion {
                        protocol: viewer.protocol_version,
                    },
                    viewer.compression_threshold,
                    &packet,
                )
                .map(|frames| frames.into_iter().map(Arc::new).collect());
                per_proto.push((key, encoded));
                per_proto.len() - 1
            };
            if let Some(ref frames) = per_proto[cached_idx].1 {
                for frame in frames {
                    if low_priority && !is_critical {
                        viewer.send_preframed_low_priority(Arc::clone(frame));
                    } else if let Err(is_full) = viewer.try_send_preframed(Arc::clone(frame)) {
                        if is_full {
                            viewer.handle_outbound_full(is_critical);
                        }
                        if !(is_full && is_critical) {
                            tracing::debug!(
                                player = %viewer.profile.name,
                                queue_full = is_full,
                                "dropping preframed outbound packet for slow/closed player channel"
                            );
                        }
                    }
                }
            } else {
                viewer.send(packet.clone());
            }
        }
    }

    /// Broadcasts a packet to every online player globally using per-protocol shared pre-framing.
    pub fn broadcast_packet(&self, packet: PlayClientbound) {
        let viewers = self.all_players();
        Self::send_packet_to_viewers(&viewers, packet, false);
    }

    /// Returns the entity ID targeted by an entity-scoped packet, if any.
    #[inline]
    fn packet_target_entity_id(packet: &PlayClientbound) -> Option<EntityId> {
        match packet {
            PlayClientbound::EntityEquipment { entity_id, .. }
            | PlayClientbound::Animation { entity_id, .. }
            | PlayClientbound::EntityVelocity { entity_id, .. }
            | PlayClientbound::EntityRelativeMove { entity_id, .. }
            | PlayClientbound::EntityLook { entity_id, .. }
            | PlayClientbound::EntityLookAndRelativeMove { entity_id, .. }
            | PlayClientbound::EntityTeleport { entity_id, .. }
            | PlayClientbound::EntityHeadLook { entity_id, .. }
            | PlayClientbound::EntityStatus { entity_id, .. }
            | PlayClientbound::EntityMetadata { entity_id, .. }
            | PlayClientbound::EntityEffect { entity_id, .. }
            | PlayClientbound::RemoveEntityEffect { entity_id, .. }
            | PlayClientbound::EntityProperties { entity_id, .. } => Some(*entity_id),
            _ => None,
        }
    }

    /// Returns `true` if `entity_id` belongs to a server-managed non-player world entity.
    #[inline]
    fn is_registered_world_entity(&self, entity_id: EntityId) -> bool {
        self.npcs.contains_key(&entity_id)
            || self.holograms.contains_key(&entity_id)
            || self.dropped_items.contains_key(&entity_id)
            || self.mobs.contains_key(&entity_id)
            || self.objects.contains_key(&entity_id)
            || self.arrows.contains_key(&entity_id)
    }

    /// Delivers a player-targeted `packet` to `recipients`, partitioning cooperative teammates/self
    /// vs enemies when `anticheat.hide_enemy_health_and_enchants()` is enabled and `packet` is
    /// `EntityEquipment` so both groups preserve shared per-protocol pre-framing.
    fn send_player_targeted_packet_to_viewers(
        &self,
        target_player: &ConnectedPlayer,
        recipients: &[Arc<ConnectedPlayer>],
        packet: PlayClientbound,
        low_priority: bool,
    ) {
        if self.anticheat.hide_enemy_health_and_enchants() {
            if let PlayClientbound::EntityEquipment {
                entity_id,
                slot,
                ref item,
            } = packet
            {
                let target_uuid = target_player.profile.uuid;
                let target_name = &target_player.profile.name;
                let mut friendly = Vec::new();
                let mut enemies = Vec::new();
                for viewer in recipients {
                    if viewer.profile.uuid == target_uuid
                        || viewer.is_cooperative_teammate(target_name)
                    {
                        friendly.push(Arc::clone(viewer));
                    } else {
                        enemies.push(Arc::clone(viewer));
                    }
                }
                if !enemies.is_empty() {
                    let spoofed_pkt = PlayClientbound::EntityEquipment {
                        entity_id,
                        slot,
                        item: spoof_enemy_equipment_slot(item),
                    };
                    Self::send_packet_to_viewers(&enemies, spoofed_pkt, low_priority);
                }
                if !friendly.is_empty() {
                    Self::send_packet_to_viewers(&friendly, packet, low_priority);
                }
                return;
            }
        }
        Self::send_packet_to_viewers(recipients, packet, low_priority);
    }

    /// Broadcasts a packet to every online player in `world`, respecting per-viewer entity
    /// tracking and `hidden_players` for entity-targeted packets.
    pub fn broadcast_world(&self, world: &str, packet: PlayClientbound) {
        if let Some(eid) = Self::packet_target_entity_id(&packet) {
            if let Some(target_player) = self.player_by_entity_id(eid) {
                if *target_player.world.read() != world {
                    return;
                }
                let target_uuid = target_player.profile.uuid;
                let has_hidden = !self.hidden_players.is_empty();
                let mut recipients = {
                    let trackers = target_player.tracked_by.lock();
                    let mut list = Vec::with_capacity(trackers.len() + 1);
                    for viewer in trackers.values() {
                        if viewer.disconnect_flag.load(Ordering::Acquire) {
                            continue;
                        }
                        if has_hidden
                            && self.hidden_players.contains(&(viewer.profile.uuid, target_uuid))
                        {
                            continue;
                        }
                        list.push(Arc::clone(viewer));
                    }
                    list
                };
                if !target_player.disconnect_flag.load(Ordering::Acquire) {
                    recipients.push(Arc::clone(&target_player));
                }
                self.send_player_targeted_packet_to_viewers(
                    &target_player,
                    &recipients,
                    packet,
                    false,
                );
                return;
            }
            if self.is_registered_world_entity(eid) {
                let viewers = self.players_in_world(world);
                if viewers.is_empty() {
                    return;
                }
                let recipients: Vec<Arc<ConnectedPlayer>> = viewers
                    .into_iter()
                    .filter(|viewer| viewer.is_tracking_world_entity(eid))
                    .collect();
                Self::send_packet_to_viewers(&recipients, packet, false);
                return;
            }
        }
        let viewers = self.players_in_world(world);
        if viewers.is_empty() {
            return;
        }
        Self::send_packet_to_viewers(&viewers, packet, false);
    }

    /// Broadcasts a packet to every online player in `world` except `exclude_uuid`, respecting
    /// per-viewer entity tracking and `hidden_players` for entity-targeted packets.
    pub fn broadcast_world_except(&self, world: &str, exclude_uuid: Uuid, packet: PlayClientbound) {
        self.broadcast_world_except_inner(world, exclude_uuid, packet, false);
    }

    fn broadcast_world_except_inner(
        &self,
        world: &str,
        exclude_uuid: Uuid,
        packet: PlayClientbound,
        low_priority: bool,
    ) {
        let target_eid = Self::packet_target_entity_id(&packet);
        if let Some(eid) = target_eid {
            if let Some(target_player) = self.player_by_entity_id(eid) {
                if *target_player.world.read() != world {
                    return;
                }
                let target_uuid = target_player.profile.uuid;
                let has_hidden = !self.hidden_players.is_empty();
                let mut recipients = {
                    let trackers = target_player.tracked_by.lock();
                    let mut list = Vec::with_capacity(trackers.len() + 1);
                    for viewer in trackers.values() {
                        if viewer.profile.uuid == exclude_uuid
                            || viewer.disconnect_flag.load(Ordering::Acquire)
                        {
                            continue;
                        }
                        if has_hidden
                            && self.hidden_players.contains(&(viewer.profile.uuid, target_uuid))
                        {
                            continue;
                        }
                        list.push(Arc::clone(viewer));
                    }
                    list
                };
                if target_uuid != exclude_uuid
                    && !target_player.disconnect_flag.load(Ordering::Acquire)
                {
                    recipients.push(Arc::clone(&target_player));
                }
                self.send_player_targeted_packet_to_viewers(
                    &target_player,
                    &recipients,
                    packet,
                    low_priority,
                );
                return;
            }
            if !self.is_registered_world_entity(eid) {
                // Entity-targeted packet references neither a live player nor a registered world
                // entity (e.g., a concurrently disconnected player): do NOT leak it to viewers.
                return;
            }
            let viewers = self.players_in_world(world);
            if viewers.is_empty() {
                return;
            }
            let recipients: Vec<Arc<ConnectedPlayer>> = viewers
                .into_iter()
                .filter(|player| {
                    player.profile.uuid != exclude_uuid && player.is_tracking_world_entity(eid)
                })
                .collect();
            Self::send_packet_to_viewers(&recipients, packet, low_priority);
            return;
        }
        let viewers = self.players_in_world(world);
        if viewers.is_empty() {
            return;
        }
        let recipients: Vec<Arc<ConnectedPlayer>> = viewers
            .into_iter()
            .filter(|player| player.profile.uuid != exclude_uuid)
            .collect();
        Self::send_packet_to_viewers(&recipients, packet, low_priority);
    }

    /// Ensures `target` has been added to `viewer`'s TabList (`PlayerListItem::AddPlayer`) before
    /// any `SpawnPlayer` packet can be sent for `target`, preventing the 1.8.9 `getPlayerInfo == null`
    /// invisible-player race, duplicate `AddPlayer` entries, and stale adds after disconnect.
    ///
    /// Caller MUST already hold `viewer.entity_track_lock`.
    pub(crate) fn ensure_tab_player_sent_locked(
        &self,
        viewer: &ConnectedPlayer,
        target: &ConnectedPlayer,
    ) {
        if target.profile.uuid != viewer.profile.uuid
            && !self.players.contains_key(&target.profile.uuid)
        {
            return;
        }
        let need_add = viewer.sent_tab_players.lock().insert(target.profile.uuid);
        if need_add {
            viewer.send(PlayClientbound::PlayerListItem(
                PlayerListAction::AddPlayer(vec![target.to_player_list_entry()]),
            ));
        }
    }

    /// Acquires `viewer.entity_track_lock` and ensures `target` has been added to `viewer`'s TabList.
    pub(crate) fn ensure_tab_player_sent(
        &self,
        viewer: &ConnectedPlayer,
        target: &ConnectedPlayer,
    ) {
        let _track_guard = viewer.entity_track_lock.lock();
        self.ensure_tab_player_sent_locked(viewer, target);
    }

    /// Sends any active passenger mount link involving `target` to `viewer` when both endpoints
    /// are visible on `viewer`'s client.
    pub(crate) fn send_passenger_links_for_player(
        &self,
        viewer: &ConnectedPlayer,
        target: &ConnectedPlayer,
    ) {
        let target_uuid = target.profile.uuid;
        let viewer_uuid = viewer.profile.uuid;
        let viewer_world = viewer.world.read().clone();
        if let Some(vehicle_uuid) = self.get_vehicle(target_uuid) {
            if let Some(vehicle) = self.player(vehicle_uuid) {
                let same_world = *vehicle.world.read() == viewer_world;
                if same_world
                    && (vehicle_uuid == viewer_uuid || viewer.is_tracking_player(vehicle_uuid))
                {
                    viewer.send(PlayClientbound::AttachEntity {
                        entity_id: target.entity_id.0,
                        vehicle_id: vehicle.entity_id.0,
                        leash: false,
                    });
                }
            }
        }
        if let Some(passenger_uuid) = self.get_passenger(target_uuid) {
            if let Some(passenger) = self.player(passenger_uuid) {
                let same_world = *passenger.world.read() == viewer_world;
                if same_world
                    && (passenger_uuid == viewer_uuid || viewer.is_tracking_player(passenger_uuid))
                {
                    viewer.send(PlayClientbound::AttachEntity {
                        entity_id: passenger.entity_id.0,
                        vehicle_id: target.entity_id.0,
                        leash: false,
                    });
                }
            }
        }
    }

    /// Atomically links `viewer` -> `target` across `viewer.tracked_players` and `target.tracked_by`
    /// (strict lock order: `viewer.tracked_players` -> `target.tracked_by`).
    ///
    /// Returns `true` if `target` was newly added to `viewer.tracked_players`.
    /// Caller MUST hold `viewer.entity_track_lock`.
    #[inline]
    pub(crate) fn track_player_link(
        viewer: &Arc<ConnectedPlayer>,
        target: &ConnectedPlayer,
    ) -> bool {
        if viewer.disconnect_flag.load(Ordering::Acquire)
            || target.disconnect_flag.load(Ordering::Acquire)
        {
            return false;
        }
        let mut tracked = viewer.tracked_players.lock();
        if tracked.contains_key(&target.profile.uuid) {
            return false;
        }
        tracked.insert(target.profile.uuid, target.entity_id);
        target
            .tracked_by
            .lock()
            .insert(viewer.profile.uuid, Arc::clone(viewer));
        true
    }

    /// Atomically links `viewer` -> `target` only if `viewer` currently tracks fewer than
    /// `max_tracked` players. Returns `true` if newly added.
    /// Caller MUST hold `viewer.entity_track_lock`.
    #[inline]
    fn track_player_link_bounded(
        viewer: &Arc<ConnectedPlayer>,
        target: &ConnectedPlayer,
        max_tracked: usize,
    ) -> bool {
        if viewer.disconnect_flag.load(Ordering::Acquire)
            || target.disconnect_flag.load(Ordering::Acquire)
        {
            return false;
        }
        let mut tracked = viewer.tracked_players.lock();
        if tracked.contains_key(&target.profile.uuid) || tracked.len() >= max_tracked {
            return false;
        }
        tracked.insert(target.profile.uuid, target.entity_id);
        target
            .tracked_by
            .lock()
            .insert(viewer.profile.uuid, Arc::clone(viewer));
        true
    }

    /// Atomically unlinks `viewer` -> `target_uuid` across `viewer.tracked_players` and
    /// `target.tracked_by` (strict lock order: `viewer.tracked_players` -> `target.tracked_by`).
    ///
    /// Returns `Some(entity_id)` if `target_uuid` was previously tracked by `viewer`.
    /// Caller MUST hold `viewer.entity_track_lock`.
    #[inline]
    fn untrack_player_link(
        &self,
        viewer: &ConnectedPlayer,
        target_uuid: Uuid,
        known_target: Option<&ConnectedPlayer>,
    ) -> Option<EntityId> {
        let looked_up = if known_target.is_none() {
            self.player(target_uuid)
        } else {
            None
        };
        let target_ref = known_target.or(looked_up.as_deref());
        let mut tracked = viewer.tracked_players.lock();
        if let Some(target) = known_target {
            if tracked.get(&target_uuid) != Some(&target.entity_id) {
                return None;
            }
        }
        let removed_eid = tracked.remove(&target_uuid)?;
        if let Some(target) = target_ref {
            if target.entity_id == removed_eid {
                target.tracked_by.lock().remove(&viewer.profile.uuid);
            }
        }
        Some(removed_eid)
    }

    /// Drains `viewer`'s tracked sets on disconnect and removes `viewer` from every target's
    /// `tracked_by` reverse index so disconnecting viewers never leak `Arc<ConnectedPlayer>` handles.
    pub(crate) fn clear_viewer_tracking_on_disconnect(&self, viewer: &ConnectedPlayer) {
        let _track_guard = viewer.entity_track_lock.lock();
        let viewer_uuid = viewer.profile.uuid;
        let old_players: Vec<(Uuid, EntityId)> = viewer.tracked_players.lock().drain().collect();
        viewer.tracked_world_entities.lock().clear();
        viewer.tracked_npcs.lock().clear();
        for (other_uuid, _) in old_players {
            if let Some(other) = self.player(other_uuid) {
                other.tracked_by.lock().remove(&viewer_uuid);
            }
        }
    }

    /// Synchronizes all players and world entities visible to `viewer` against `viewer`'s
    /// current `world` and `loaded_chunks` under `viewer.entity_track_lock`.
    ///
    /// Spawns players/entities whose chunk is now loaded on `viewer`, and despawns any tracked
    /// players/entities that are hidden, in another world, or in an unloaded chunk.
    pub(crate) fn sync_viewer_tracking(&self, viewer: &Arc<ConnectedPlayer>) {
        let _track_guard = viewer.entity_track_lock.lock();
        let world = viewer.world.read().clone();
        let (loaded, viewer_loc) = {
            let st = viewer.state.read();
            (st.loaded_chunks.clone(), st.location)
        };
        self.sync_viewer_players_locked(viewer, &world, &loaded);
        self.sync_viewer_world_entities_locked(viewer, &world, &loaded, viewer_loc);
    }

    /// Synchronizes ONLY `viewer`'s 3D-distance-scoped tracked NPCs against `viewer`'s current
    /// `(world, location, loaded_chunks)` under `viewer.entity_track_lock`.
    ///
    /// Called on a lightweight staggered tick interval so players walking, bridging, or falling
    /// within a single chunk into `<= NPC_TRACK_ENTER_RADIUS` (or moving beyond
    /// `NPC_TRACK_KEEP_RADIUS`) promptly spawn/despawn NPCs without cloning `loaded_chunks` or
    /// rescanning non-NPC world entities.
    pub(crate) fn sync_viewer_npcs(&self, viewer: &ConnectedPlayer) {
        if self.npcs.is_empty() {
            return;
        }
        let _track_guard = viewer.entity_track_lock.lock();
        let world = viewer.world.read().clone();
        let viewer_loc = viewer.state.read().location;
        let tracked_snap: Vec<EntityId> = viewer.tracked_npcs.lock().keys().copied().collect();

        let mut keep_ids: Vec<(EntityId, ChunkPos)> = Vec::with_capacity(tracked_snap.len());
        let mut new_npcs: Vec<NpcEntry> = Vec::new();
        for npc in self.npcs.iter() {
            let v = npc.value();
            if v.spec.world != world {
                continue;
            }
            let already_tracked = tracked_snap.contains(&v.entity_id);
            if npc_within_track_radius(viewer_loc, v.spec.location, already_tracked) {
                let chunk = v.spec.location.chunk_pos();
                if already_tracked {
                    keep_ids.push((v.entity_id, chunk));
                } else {
                    new_npcs.push(v.clone());
                }
            }
        }

        if !keep_ids.is_empty() || !new_npcs.is_empty() {
            let st = viewer.state.read();
            keep_ids.retain(|&(_, chunk)| st.loaded_chunks.contains(&chunk));
            new_npcs.retain(|npc| st.loaded_chunks.contains(&npc.spec.location.chunk_pos()));
        }

        if *viewer.world.read() != world {
            return;
        }

        let stale_npc_ids: Vec<EntityId> = tracked_snap
            .into_iter()
            .filter(|eid| !keep_ids.iter().any(|(keep_eid, _)| keep_eid == eid))
            .collect();

        if stale_npc_ids.is_empty() && new_npcs.is_empty() {
            return;
        }

        if !stale_npc_ids.is_empty() {
            {
                let mut tracked_entities = viewer.tracked_world_entities.lock();
                for eid in &stale_npc_ids {
                    tracked_entities.remove(eid);
                }
            }
            let mut removed_npc_uuids = Vec::with_capacity(stale_npc_ids.len());
            let mut removed_npc_names = Vec::with_capacity(stale_npc_ids.len());
            {
                let mut tracked_npcs = viewer.tracked_npcs.lock();
                for &eid in &stale_npc_ids {
                    if let Some((npc_uuid, npc_name)) = tracked_npcs.remove(&eid) {
                        removed_npc_uuids.push(npc_uuid);
                        removed_npc_names.push(npc_name);
                    }
                }
            }
            viewer.send(PlayClientbound::DestroyEntities {
                entity_ids: stale_npc_ids,
            });
            if !removed_npc_uuids.is_empty() {
                self.cancel_legacy_npc_tab_removals(viewer, &removed_npc_uuids);
                viewer.send(PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(removed_npc_uuids),
                ));
            }
            for npc_name in &removed_npc_names {
                self.send_npc_team_remove(viewer, npc_name);
            }
        }

        if !new_npcs.is_empty() {
            {
                let mut tracked_entities = viewer.tracked_world_entities.lock();
                for npc in &new_npcs {
                    tracked_entities.insert(npc.entity_id);
                }
            }
            let mut npc_names = Vec::with_capacity(new_npcs.len());
            let world_arc = if viewer.protocol_version < 761 {
                self.worlds.get_world(&world)
            } else {
                None
            };
            let mut legacy_entries = if viewer.protocol_version < 761 {
                Vec::with_capacity(new_npcs.len())
            } else {
                Vec::new()
            };
            {
                let mut tracked_npcs = viewer.tracked_npcs.lock();
                for npc in &new_npcs {
                    tracked_npcs.insert(
                        npc.entity_id,
                        (npc.profile.uuid, npc.profile.name.clone()),
                    );
                }
            }
            for npc in &new_npcs {
                npc_names.push(npc.profile.name.clone());
                if viewer.protocol_version < 761 {
                    let seen = is_npc_in_legacy_skin_view(
                        viewer_loc,
                        npc.spec.location,
                        world_arc.as_deref(),
                    );
                    legacy_entries.push((npc.profile.uuid, seen));
                }
                for pkt in npc.spawn_packets() {
                    viewer.send(pkt);
                }
            }
            self.send_npc_team_add(viewer, npc_names);
            self.schedule_legacy_npc_tab_removals_checked(viewer, &legacy_entries);
        }
    }

    /// Synchronizes ONLY `viewer`'s tracked players against `viewer`'s current `world` and
    /// `loaded_chunks` (used by staggered high-density refresh so stationary viewers promptly
    /// discover approaching players even when capped at 64 tracked players).
    pub(crate) fn sync_viewer_players_for_current_state(&self, viewer: &Arc<ConnectedPlayer>) {
        let _track_guard = viewer.entity_track_lock.lock();
        let world = viewer.world.read().clone();
        let loaded = viewer.state.read().loaded_chunks.clone();
        self.sync_viewer_players_locked(viewer, &world, &loaded);
    }

    /// Synchronizes only `viewer`'s tracked players against `(world, loaded_chunks)`.
    /// Caller MUST hold `viewer.entity_track_lock`.
    fn sync_viewer_players_locked(
        &self,
        viewer: &Arc<ConnectedPlayer>,
        world: &str,
        loaded_chunks: &HashSet<ChunkPos>,
    ) {
        let viewer_uuid = viewer.profile.uuid;
        let world_players = self.players_in_world(world);
        let high_density = world_players.len() > HIGH_DENSITY_PLAYER_THRESHOLD;
        let has_hidden = !self.hidden_players.is_empty();

        let mut desired: HashMap<Uuid, Arc<ConnectedPlayer>> = HashMap::with_capacity(
            world_players.len().min(HIGH_DENSITY_MAX_TRACKED_PLAYERS),
        );

        if high_density {
            let viewer_loc = viewer.state.read().location;
            let track_radius = self
                .config
                .performance
                .entity_activation_range
                .clamp(32.0, 64.0);
            let enter_sq = track_radius * track_radius;
            let keep_sq = (track_radius + 4.0) * (track_radius + 4.0);
            let tracked_snap: HashSet<Uuid> =
                viewer.tracked_players.lock().keys().copied().collect();

            let mut candidates: Vec<(f64, Arc<ConnectedPlayer>)> =
                Vec::with_capacity(world_players.len());
            for other in world_players {
                let other_uuid = other.profile.uuid;
                if other_uuid == viewer_uuid
                    || other.disconnect_flag.load(Ordering::Acquire)
                    || (has_hidden && self.hidden_players.contains(&(viewer_uuid, other_uuid)))
                {
                    continue;
                }
                if *other.world.read() != world {
                    continue;
                }
                let other_loc = other.state.read().location;
                if !loaded_chunks.contains(&other_loc.chunk_pos()) {
                    continue;
                }
                let dx = other_loc.x - viewer_loc.x;
                let dz = other_loc.z - viewer_loc.z;
                let dist_sq = dx * dx + dz * dz;
                let was_tracked = tracked_snap.contains(&other_uuid);
                let max_sq = if was_tracked { keep_sq } else { enter_sq };
                if dist_sq <= max_sq {
                    // ~8% radial hysteresis (~2.5 blocks at 32-block range) for already-tracked
                    // players to prevent boundary flicker.
                    let score = if was_tracked {
                        dist_sq * 0.85
                    } else {
                        dist_sq
                    };
                    candidates.push((score, other));
                }
            }
            if candidates.len() > HIGH_DENSITY_MAX_TRACKED_PLAYERS {
                candidates.select_nth_unstable_by(HIGH_DENSITY_MAX_TRACKED_PLAYERS, |a, b| {
                    a.0.total_cmp(&b.0)
                });
                candidates.truncate(HIGH_DENSITY_MAX_TRACKED_PLAYERS);
            }
            for (_, other) in candidates {
                desired.insert(other.profile.uuid, other);
            }
        } else {
            for other in world_players {
                if other.profile.uuid == viewer_uuid
                    || other.disconnect_flag.load(Ordering::Acquire)
                {
                    continue;
                }
                if has_hidden
                    && self
                        .hidden_players
                        .contains(&(viewer_uuid, other.profile.uuid))
                {
                    continue;
                }
                if *other.world.read() != world {
                    continue;
                }
                let other_chunk = other.state.read().location.chunk_pos();
                if loaded_chunks.contains(&other_chunk) {
                    desired.insert(other.profile.uuid, other);
                }
            }
        }

        let stale_candidates: Vec<(Uuid, EntityId)> = {
            let tracked = viewer.tracked_players.lock();
            tracked
                .iter()
                .filter(|(u, _)| !desired.contains_key(*u))
                .map(|(&u, &eid)| (u, eid))
                .collect()
        };
        if !stale_candidates.is_empty() {
            let stale_with_targets: Vec<(Uuid, EntityId, Option<Arc<ConnectedPlayer>>)> =
                stale_candidates
                    .into_iter()
                    .map(|(u, eid)| (u, eid, self.player(u)))
                    .collect();
            let mut despawn_ids = Vec::with_capacity(stale_with_targets.len());
            let mut nearby_ac_destroy_ids = Vec::new();
            let ac_enabled = self.is_anticheat_enabled();
            {
                let mut tracked = viewer.tracked_players.lock();
                for (u, eid, target_opt) in stale_with_targets {
                    if tracked.remove(&u).is_some() {
                        despawn_ids.push(eid);
                        if let Some(target) = target_opt {
                            target.tracked_by.lock().remove(&viewer_uuid);
                            if ac_enabled
                                && is_within_fx_radius_sq(
                                    viewer,
                                    target.last_fx.load(Ordering::Relaxed),
                                    target.last_fy.load(Ordering::Relaxed),
                                    target.last_fz.load(Ordering::Relaxed),
                                    COMBAT_TX_EVENT_RADIUS_FX_SQ,
                                )
                            {
                                nearby_ac_destroy_ids.push(eid.0);
                            }
                        } else if ac_enabled {
                            nearby_ac_destroy_ids.push(eid.0);
                        }
                    }
                }
            }
            if !despawn_ids.is_empty() {
                viewer.send(PlayClientbound::DestroyEntities {
                    entity_ids: despawn_ids,
                });
                if !nearby_ac_destroy_ids.is_empty() {
                    viewer.try_send_tx_boundary(TxEvent::EntityDestroy(nearby_ac_destroy_ids));
                }
            }
        }

        let mut newly_spawned = Vec::new();
        for (_other_uuid, other) in desired {
            if Self::track_player_link(viewer, &other) {
                self.send_player_spawn_and_equipment_locked(viewer, &other);
                newly_spawned.push(other);
            }
        }
        for other in newly_spawned {
            self.send_passenger_links_for_player(viewer, &other);
        }
    }

    /// Synchronizes `viewer`'s tracked non-player world entities against `(world, loaded_chunks, viewer_loc)`.
    /// Caller MUST hold `viewer.entity_track_lock`.
    fn sync_viewer_world_entities_locked(
        &self,
        viewer: &ConnectedPlayer,
        world: &str,
        loaded_chunks: &HashSet<ChunkPos>,
        viewer_loc: Location,
    ) {
        // Snapshot currently tracked IDs BEFORE iterating the 6 DashMaps to avoid holding
        // `tracked_world_entities` across DashMap shard locks.
        let tracked_snapshot = viewer.tracked_world_entities.lock().clone();
        let mut desired_ids: HashSet<EntityId> = HashSet::new();
        let mut new_npcs: Vec<NpcEntry> = Vec::new();
        let mut new_holos: Vec<PlayClientbound> = Vec::new();
        let mut new_items: Vec<[PlayClientbound; 2]> = Vec::new();
        let mut new_mobs: Vec<PlayClientbound> = Vec::new();
        let mut new_objs: Vec<Vec<PlayClientbound>> = Vec::new();
        let mut new_arrows: Vec<Vec<PlayClientbound>> = Vec::new();

        for npc in self.npcs.iter() {
            let v = npc.value();
            let already_tracked = tracked_snapshot.contains(&v.entity_id);
            if v.spec.world == world
                && loaded_chunks.contains(&v.spec.location.chunk_pos())
                && npc_within_track_radius(viewer_loc, v.spec.location, already_tracked)
            {
                desired_ids.insert(v.entity_id);
                if !already_tracked {
                    new_npcs.push(v.clone());
                }
            }
        }
        for holo in self.holograms.iter() {
            let v = holo.value();
            if v.world == world && loaded_chunks.contains(&v.location.chunk_pos()) {
                desired_ids.insert(v.entity_id);
                if !tracked_snapshot.contains(&v.entity_id) {
                    new_holos.push(v.spawn_packet());
                }
            }
        }
        for item in self.dropped_items.iter() {
            let v = item.value();
            if v.world == world && loaded_chunks.contains(&v.location.chunk_pos()) {
                desired_ids.insert(v.entity_id);
                if !tracked_snapshot.contains(&v.entity_id) {
                    new_items.push(v.spawn_packets());
                }
            }
        }
        for mob in self.mobs.iter() {
            let v = mob.value();
            if v.world == world && loaded_chunks.contains(&v.location.chunk_pos()) {
                desired_ids.insert(v.entity_id);
                if !tracked_snapshot.contains(&v.entity_id) {
                    new_mobs.push(v.spawn_packet());
                }
            }
        }
        for obj in self.objects.iter() {
            let v = obj.value();
            if v.world == world && loaded_chunks.contains(&v.location.chunk_pos()) {
                desired_ids.insert(v.entity_id);
                if !tracked_snapshot.contains(&v.entity_id) {
                    new_objs.push(v.spawn_packets());
                }
            }
        }
        for arrow in self.arrows.iter() {
            let v = arrow.value();
            if v.world == world && loaded_chunks.contains(&v.location.chunk_pos()) {
                desired_ids.insert(v.entity_id);
                if !tracked_snapshot.contains(&v.entity_id) {
                    new_arrows.push(v.spawn_packets());
                }
            }
        }

        let stale_ids: Vec<EntityId> = {
            let mut tracked = viewer.tracked_world_entities.lock();
            let stale: Vec<EntityId> = tracked
                .iter()
                .copied()
                .filter(|eid| !desired_ids.contains(eid))
                .collect();
            for eid in &stale {
                tracked.remove(eid);
            }
            for &eid in &desired_ids {
                tracked.insert(eid);
            }
            stale
        };

        if !stale_ids.is_empty() {
            let mut removed_npc_uuids = Vec::new();
            let mut removed_npc_names = Vec::new();
            {
                let mut tracked_npcs = viewer.tracked_npcs.lock();
                for &eid in &stale_ids {
                    if let Some((npc_uuid, npc_name)) = tracked_npcs.remove(&eid) {
                        removed_npc_uuids.push(npc_uuid);
                        removed_npc_names.push(npc_name);
                    }
                }
            }
            viewer.send(PlayClientbound::DestroyEntities {
                entity_ids: stale_ids,
            });
            if !removed_npc_uuids.is_empty() {
                self.cancel_legacy_npc_tab_removals(viewer, &removed_npc_uuids);
                viewer.send(PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(removed_npc_uuids),
                ));
            }
            for npc_name in &removed_npc_names {
                self.send_npc_team_remove(viewer, npc_name);
            }
        }

        if !new_npcs.is_empty() {
            let mut npc_names = Vec::with_capacity(new_npcs.len());
            let world_arc = if viewer.protocol_version < 761 {
                self.worlds.get_world(world)
            } else {
                None
            };
            let mut legacy_entries = if viewer.protocol_version < 761 {
                Vec::with_capacity(new_npcs.len())
            } else {
                Vec::new()
            };
            {
                let mut tracked_npcs = viewer.tracked_npcs.lock();
                for npc in &new_npcs {
                    tracked_npcs.insert(
                        npc.entity_id,
                        (npc.profile.uuid, npc.profile.name.clone()),
                    );
                }
            }
            for npc in &new_npcs {
                npc_names.push(npc.profile.name.clone());
                if viewer.protocol_version < 761 {
                    let seen = is_npc_in_legacy_skin_view(
                        viewer_loc,
                        npc.spec.location,
                        world_arc.as_deref(),
                    );
                    legacy_entries.push((npc.profile.uuid, seen));
                }
                for pkt in npc.spawn_packets() {
                    viewer.send(pkt);
                }
            }
            self.send_npc_team_add(viewer, npc_names);
            self.schedule_legacy_npc_tab_removals_checked(viewer, &legacy_entries);
        }
        for pkt in new_holos {
            viewer.send(pkt);
        }
        for pkts in new_items {
            for pkt in pkts {
                viewer.send(pkt);
            }
        }
        for pkt in new_mobs {
            viewer.send(pkt);
        }
        for pkts in new_objs {
            for pkt in pkts {
                viewer.send(pkt);
            }
        }
        for pkts in new_arrows {
            for pkt in pkts {
                viewer.send(pkt);
            }
        }
    }

    /// Despawns any tracked players and world entities located in `unloading_chunks` from `viewer`
    /// BEFORE `ChunkData(mask=0)` unloads are sent, matching Vanilla 1.8.9 lifecycle ordering.
    pub(crate) fn despawn_entities_in_unloading_chunks(
        &self,
        viewer: &ConnectedPlayer,
        world: &str,
        unloading_chunks: &HashSet<ChunkPos>,
    ) {
        if unloading_chunks.is_empty() {
            return;
        }
        let _track_guard = viewer.entity_track_lock.lock();
        let mut despawn_ids = Vec::new();
        let mut removed_npc_uuids = Vec::new();
        let mut removed_npc_names = Vec::new();

        let tracked_players_snap: Vec<(Uuid, EntityId)> = viewer
            .tracked_players
            .lock()
            .iter()
            .map(|(&u, &eid)| (u, eid))
            .collect();
        let mut remove_players: Vec<(Uuid, Option<Arc<ConnectedPlayer>>)> = Vec::new();
        let mut despawned_player_eids: Vec<i32> = Vec::new();
        for (other_uuid, cached_eid) in tracked_players_snap {
            if let Some(other) = self.player(other_uuid) {
                let other_world = other.world.read().clone();
                let other_chunk = other.state.read().location.chunk_pos();
                if other_world != world || unloading_chunks.contains(&other_chunk) {
                    remove_players.push((other_uuid, Some(other)));
                    despawn_ids.push(cached_eid);
                    despawned_player_eids.push(cached_eid.0);
                }
            } else {
                remove_players.push((other_uuid, None));
                despawn_ids.push(cached_eid);
                despawned_player_eids.push(cached_eid.0);
            }
        }
        if !remove_players.is_empty() {
            let viewer_uuid = viewer.profile.uuid;
            let mut tracked = viewer.tracked_players.lock();
            for (u, target_opt) in remove_players {
                if tracked.remove(&u).is_some() {
                    if let Some(target) = target_opt {
                        target.tracked_by.lock().remove(&viewer_uuid);
                    }
                }
            }
        }

        let tracked_eids: Vec<EntityId> = viewer
            .tracked_world_entities
            .lock()
            .iter()
            .copied()
            .collect();
        let mut remove_eids = Vec::new();
        for eid in tracked_eids {
            let should_remove = if let Some(npc) = self.npcs.get(&eid) {
                let v = npc.value();
                v.spec.world != world || unloading_chunks.contains(&v.spec.location.chunk_pos())
            } else if let Some(h) = self.holograms.get(&eid) {
                let v = h.value();
                v.world != world || unloading_chunks.contains(&v.location.chunk_pos())
            } else if let Some(it) = self.dropped_items.get(&eid) {
                let v = it.value();
                v.world != world || unloading_chunks.contains(&v.location.chunk_pos())
            } else if let Some(m) = self.mobs.get(&eid) {
                let v = m.value();
                v.world != world || unloading_chunks.contains(&v.location.chunk_pos())
            } else if let Some(o) = self.objects.get(&eid) {
                let v = o.value();
                v.world != world || unloading_chunks.contains(&v.location.chunk_pos())
            } else if let Some(a) = self.arrows.get(&eid) {
                let v = a.value();
                v.world != world || unloading_chunks.contains(&v.location.chunk_pos())
            } else {
                true
            };
            if should_remove {
                remove_eids.push(eid);
                despawn_ids.push(eid);
            }
        }
        if !remove_eids.is_empty() {
            {
                let mut tracked = viewer.tracked_world_entities.lock();
                for eid in &remove_eids {
                    tracked.remove(eid);
                }
            }
            let mut tracked_npcs = viewer.tracked_npcs.lock();
            for eid in remove_eids {
                if let Some((npc_uuid, npc_name)) = tracked_npcs.remove(&eid) {
                    removed_npc_uuids.push(npc_uuid);
                    removed_npc_names.push(npc_name);
                }
            }
        }

        if !despawn_ids.is_empty() {
            viewer.send(PlayClientbound::DestroyEntities {
                entity_ids: despawn_ids,
            });
            if self.is_anticheat_enabled() && !despawned_player_eids.is_empty() {
                viewer.try_send_tx_boundary(TxEvent::EntityDestroy(despawned_player_eids));
            }
        }
        if !removed_npc_uuids.is_empty() {
            self.cancel_legacy_npc_tab_removals(viewer, &removed_npc_uuids);
            viewer.send(PlayClientbound::PlayerListItem(
                PlayerListAction::RemovePlayer(removed_npc_uuids),
            ));
        }
        for npc_name in &removed_npc_names {
            self.send_npc_team_remove(viewer, npc_name);
        }
    }

    /// Clears all tracked players and world entities on `viewer` (used on world transfer / respawn),
    /// emitting `DestroyEntities` and NPC Tab/Team cleanup when `send_destroy` is `true`.
    pub(crate) fn clear_viewer_tracking(
        &self,
        viewer: &ConnectedPlayer,
        old_world: &str,
        send_destroy: bool,
    ) {
        let _track_guard = viewer.entity_track_lock.lock();
        let viewer_uuid = viewer.profile.uuid;
        let old_players: Vec<(Uuid, EntityId)> = viewer.tracked_players.lock().drain().collect();
        for &(other_uuid, _) in &old_players {
            if let Some(other) = self.player(other_uuid) {
                other.tracked_by.lock().remove(&viewer_uuid);
            }
        }
        let old_entities: Vec<EntityId> = viewer.tracked_world_entities.lock().drain().collect();
        let old_npcs: Vec<(EntityId, (Uuid, String))> =
            viewer.tracked_npcs.lock().drain().collect();
        let mut despawn_ids = Vec::with_capacity(old_players.len() + old_entities.len());
        let mut removed_npc_uuids = Vec::new();
        let mut removed_npc_names = Vec::new();

        for (_, eid) in old_players {
            despawn_ids.push(eid);
        }
        for eid in old_entities {
            despawn_ids.push(eid);
        }
        for (_, (npc_uuid, npc_name)) in old_npcs {
            removed_npc_uuids.push(npc_uuid);
            removed_npc_names.push(npc_name);
        }
        // Also cancel/clean any old-world NPC tab entries that may still be pending.
        for npc in self.npcs.iter() {
            let v = npc.value();
            if v.spec.world == old_world && !removed_npc_uuids.contains(&v.profile.uuid) {
                removed_npc_uuids.push(v.profile.uuid);
                removed_npc_names.push(v.profile.name.clone());
            }
        }

        if send_destroy && !despawn_ids.is_empty() {
            viewer.send(PlayClientbound::DestroyEntities {
                entity_ids: despawn_ids,
            });
        }
        if self.is_anticheat_enabled() {
            viewer.try_send_tx_boundary(TxEvent::ClearTrackedEntities);
        }
        if !removed_npc_uuids.is_empty() {
            self.cancel_legacy_npc_tab_removals(viewer, &removed_npc_uuids);
            viewer.send(PlayClientbound::PlayerListItem(
                PlayerListAction::RemovePlayer(removed_npc_uuids),
            ));
        }
        for npc_name in &removed_npc_names {
            self.send_npc_team_remove(viewer, npc_name);
        }
    }

    /// Updates visibility of `target` across all other viewers in `target`'s current world
    /// (spawning `target` to viewers whose `loaded_chunks` contain `target`, and despawning from
    /// viewers who no longer have `target`'s chunk loaded or hide `target`).
    pub(crate) fn sync_player_visibility_for_target(&self, target: &ConnectedPlayer) {
        self.sync_player_visibility_for_target_inner(target, false, &[]);
    }

    fn sync_player_visibility_for_target_inner(
        &self,
        target: &ConnectedPlayer,
        send_teleport_to_kept: bool,
        prev_fx_positions: &[(i32, i32, i32)],
    ) {
        let target_uuid = target.profile.uuid;
        let target_eid = target.entity_id;
        let target_world = target.world.read().clone();
        let target_loc = target.state.read().location;
        let (target_fx, target_fy, target_fz) = target_loc.fixed_point_xyz();
        let target_chunk = target_loc.chunk_pos();
        let ac_enabled = self.is_anticheat_enabled();
        let is_within_combat_event_radius = |viewer: &ConnectedPlayer| {
            is_within_fx_radius_sq(
                viewer,
                target_fx,
                target_fy,
                target_fz,
                COMBAT_TX_EVENT_RADIUS_FX_SQ,
            ) || prev_fx_positions.iter().any(|&(ox, oy, oz)| {
                is_within_fx_radius_sq(viewer, ox, oy, oz, COMBAT_TX_EVENT_RADIUS_FX_SQ)
            })
        };
        let teleport_coords = send_teleport_to_kept.then(|| {
            (
                target_fx,
                target_fy,
                target_fz,
                target_loc.yaw_byte(),
                target_loc.pitch_byte(),
                target_loc.on_ground,
            )
        });

        let viewers = self.players_in_world(&target_world);
        let high_density = viewers.len() > HIGH_DENSITY_PLAYER_THRESHOLD;
        let track_radius = self
            .config
            .performance
            .entity_activation_range
            .clamp(32.0, 64.0);
        let enter_sq = track_radius * track_radius;
        let keep_sq = (track_radius + 4.0) * (track_radius + 4.0);

        enum VisAction {
            KeepTracked,
            KeepUntracked,
            Spawn,
            Despawn(EntityId),
        }

        let has_hidden = !self.hidden_players.is_empty();
        for viewer in viewers {
            if viewer.profile.uuid == target_uuid {
                continue;
            }
            let _track_guard = viewer.entity_track_lock.lock();
            if *viewer.world.read() != target_world {
                continue;
            }
            let (chunk_loaded, viewer_loc) = {
                let vst = viewer.state.read();
                (vst.loaded_chunks.contains(&target_chunk), vst.location)
            };
            let hidden =
                has_hidden && self.hidden_players.contains(&(viewer.profile.uuid, target_uuid));
            let base_should_track = chunk_loaded
                && !hidden
                && !viewer.disconnect_flag.load(Ordering::Acquire)
                && !target.disconnect_flag.load(Ordering::Acquire);
            let action = {
                let mut tracked = viewer.tracked_players.lock();
                let was_tracked = tracked.contains_key(&target_uuid);
                let mut should_track = base_should_track;
                if should_track && high_density {
                    let dx = target_loc.x - viewer_loc.x;
                    let dz = target_loc.z - viewer_loc.z;
                    let dist_sq = dx * dx + dz * dz;
                    let max_sq = if was_tracked { keep_sq } else { enter_sq };
                    if dist_sq > max_sq
                        || (!was_tracked && tracked.len() >= HIGH_DENSITY_MAX_TRACKED_PLAYERS)
                    {
                        should_track = false;
                    }
                }
                if should_track {
                    if !was_tracked {
                        tracked.insert(target_uuid, target_eid);
                        target
                            .tracked_by
                            .lock()
                            .insert(viewer.profile.uuid, Arc::clone(&viewer));
                        VisAction::Spawn
                    } else {
                        VisAction::KeepTracked
                    }
                } else if let Some(eid) = tracked.remove(&target_uuid) {
                    target.tracked_by.lock().remove(&viewer.profile.uuid);
                    VisAction::Despawn(eid)
                } else {
                    VisAction::KeepUntracked
                }
            };
            match action {
                VisAction::Spawn => {
                    self.send_player_spawn_and_equipment_locked(&viewer, target);
                    self.send_passenger_links_for_player(&viewer, target);
                }
                VisAction::Despawn(eid) => {
                    viewer.send(PlayClientbound::DestroyEntities {
                        entity_ids: vec![eid],
                    });
                    if ac_enabled && is_within_combat_event_radius(&viewer) {
                        viewer.try_send_tx_boundary(TxEvent::EntityDestroy(vec![eid.0]));
                    }
                }
                VisAction::KeepTracked => {
                    if let Some((fx, fy, fz, yaw_b, pitch_b, on_ground)) = teleport_coords {
                        viewer.send(PlayClientbound::EntityTeleport {
                            entity_id: target_eid,
                            x: fx,
                            y: fy,
                            z: fz,
                            yaw: yaw_b,
                            pitch: pitch_b,
                            on_ground,
                        });
                        viewer.send(PlayClientbound::EntityHeadLook {
                            entity_id: target_eid,
                            head_yaw: yaw_b,
                        });
                        if ac_enabled && is_within_combat_event_radius(&viewer) {
                            viewer.try_send_tx_boundary(TxEvent::EntityPosBatch(vec![
                                EntityPosUpdate {
                                    entity_id: target_eid.0,
                                    fx,
                                    fy,
                                    fz,
                                    is_teleport: true,
                                },
                            ]));
                        }
                    }
                }
                VisAction::KeepUntracked => {}
            }
        }
    }

    /// Emits a combat-scoped `TxEvent::EntityPosBatch` boundary after a direct `EntityTeleport`
    /// broadcast (e.g. anticheat setback) to all tracking viewers within `16` blocks.
    pub(crate) fn emit_nearby_entity_teleport_tx(
        &self,
        target: &ConnectedPlayer,
        fx: i32,
        fy: i32,
        fz: i32,
    ) {
        if !self.is_anticheat_enabled() {
            return;
        }
        let target_uuid = target.profile.uuid;
        let has_hidden = !self.hidden_players.is_empty();
        let viewers: Vec<Arc<ConnectedPlayer>> = {
            let trackers = target.tracked_by.lock();
            trackers
                .values()
                .filter(|v| {
                    !v.disconnect_flag.load(Ordering::Acquire)
                        && (!has_hidden
                            || !self.hidden_players.contains(&(v.profile.uuid, target_uuid)))
                })
                .cloned()
                .collect()
        };
        for viewer in viewers {
            if is_within_fx_radius_sq(&viewer, fx, fy, fz, COMBAT_TX_EVENT_RADIUS_FX_SQ) {
                viewer.try_send_tx_boundary(TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                    entity_id: target.entity_id.0,
                    fx,
                    fy,
                    fz,
                    is_teleport: true,
                }]));
            }
        }
    }

    /// Forces a clean `DestroyEntities` + fresh `SpawnPlayer` cycle for `target` on all viewers
    /// in `target`'s world (fixing Vanilla 1.8.9 same-world death/respawn where `EntityOtherPlayerMP`
    /// stays tilted/dead or is deleted by `onDeathUpdate` after 20 ticks).
    pub(crate) fn force_respawn_player_to_trackers(&self, target: &ConnectedPlayer) {
        let target_uuid = target.profile.uuid;
        let target_world = target.world.read().clone();
        let target_loc = target.state.read().location;
        let (target_fx, target_fy, target_fz) = target_loc.fixed_point_xyz();
        let target_chunk = target_loc.chunk_pos();
        let ac_enabled = self.is_anticheat_enabled();

        for viewer in self.players_in_world(&target_world) {
            if viewer.profile.uuid == target_uuid {
                continue;
            }
            let _track_guard = viewer.entity_track_lock.lock();
            let mut destroyed_old_eid = None;
            if let Some(old_eid) = self.untrack_player_link(&viewer, target_uuid, Some(target)) {
                viewer.send(PlayClientbound::DestroyEntities {
                    entity_ids: vec![old_eid],
                });
                destroyed_old_eid = Some(old_eid);
            }
            if *viewer.world.read() != target_world {
                if let Some(old_eid) = destroyed_old_eid {
                    if ac_enabled
                        && is_within_fx_radius_sq(
                            &viewer,
                            target_fx,
                            target_fy,
                            target_fz,
                            COMBAT_TX_EVENT_RADIUS_FX_SQ,
                        )
                    {
                        viewer.try_send_tx_boundary(TxEvent::EntityDestroy(vec![old_eid.0]));
                    }
                }
                continue;
            }
            let chunk_loaded = viewer.state.read().loaded_chunks.contains(&target_chunk);
            let should_track = chunk_loaded
                && !self
                    .hidden_players
                    .contains(&(viewer.profile.uuid, target_uuid));
            if should_track && Self::track_player_link(&viewer, target) {
                self.send_player_spawn_and_equipment_locked(&viewer, target);
                self.send_passenger_links_for_player(&viewer, target);
            } else if let Some(old_eid) = destroyed_old_eid {
                if ac_enabled
                    && is_within_fx_radius_sq(
                        &viewer,
                        target_fx,
                        target_fy,
                        target_fz,
                        COMBAT_TX_EVENT_RADIUS_FX_SQ,
                    )
                {
                    viewer.try_send_tx_boundary(TxEvent::EntityDestroy(vec![old_eid.0]));
                }
            }
        }
    }

    /// Removes `leaving` from every other online player's tracked set (and `leaving.tracked_by`),
    /// sending `DestroyEntities` if tracked and optionally removing them from every viewer's
    /// TabList (`PlayerListItem::RemovePlayer`).
    pub(crate) fn despawn_player_from_all_trackers(
        &self,
        leaving: &ConnectedPlayer,
        remove_from_tab: bool,
    ) {
        self.despawn_player_from_all_trackers_inner(leaving, remove_from_tab, None);
    }

    fn despawn_player_from_all_trackers_inner(
        &self,
        leaving: &ConnectedPlayer,
        remove_from_tab: bool,
        prev_fx_pos: Option<(i32, i32, i32)>,
    ) {
        let leaving_uuid = leaving.profile.uuid;
        let ac_enabled = self.is_anticheat_enabled();
        let leaving_fx = leaving.last_fx.load(Ordering::Relaxed);
        let leaving_fy = leaving.last_fy.load(Ordering::Relaxed);
        let leaving_fz = leaving.last_fz.load(Ordering::Relaxed);
        for viewer in self.all_players() {
            if viewer.profile.uuid == leaving_uuid {
                continue;
            }
            let _track_guard = viewer.entity_track_lock.lock();
            if let Some(eid) = self.untrack_player_link(&viewer, leaving_uuid, Some(leaving)) {
                viewer.send(PlayClientbound::DestroyEntities {
                    entity_ids: vec![eid],
                });
                if ac_enabled
                    && (is_within_fx_radius_sq(
                        &viewer,
                        leaving_fx,
                        leaving_fy,
                        leaving_fz,
                        COMBAT_TX_EVENT_RADIUS_FX_SQ,
                    ) || prev_fx_pos.is_some_and(|(ox, oy, oz)| {
                        is_within_fx_radius_sq(&viewer, ox, oy, oz, COMBAT_TX_EVENT_RADIUS_FX_SQ)
                    }))
                {
                    viewer.try_send_tx_boundary(TxEvent::EntityDestroy(vec![eid.0]));
                }
            }
            if remove_from_tab && !self.players.contains_key(&leaving_uuid) {
                viewer.sent_tab_players.lock().remove(&leaving_uuid);
                viewer.send(PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(vec![leaving_uuid]),
                ));
            }
        }
        if remove_from_tab {
            // Leaving player is already unregistered from `self.players`; clear any remaining
            // reverse links (e.g. from concurrently disconnecting viewers) to prevent Arc cycles.
            leaving.tracked_by.lock().clear();
        }
    }

    /// Spawns a non-player world entity to every viewer in `world` whose `loaded_chunks` contains `chunk`.
    pub(crate) fn broadcast_spawn_world_entity(
        &self,
        world: &str,
        entity_id: EntityId,
        chunk: ChunkPos,
        packets: &[PlayClientbound],
    ) {
        for viewer in self.players_in_world(world) {
            let _track_guard = viewer.entity_track_lock.lock();
            if *viewer.world.read() != world {
                continue;
            }
            let has_chunk = viewer.state.read().loaded_chunks.contains(&chunk);
            if has_chunk && viewer.tracked_world_entities.lock().insert(entity_id) {
                for pkt in packets {
                    viewer.send(pkt.clone());
                }
            }
        }
    }

    /// Despawns one or more non-player world entities from every viewer in `world` currently tracking them.
    pub(crate) fn broadcast_despawn_world_entities(&self, world: &str, entity_ids: &[EntityId]) {
        if entity_ids.is_empty() {
            return;
        }
        for viewer in self.players_in_world(world) {
            let _track_guard = viewer.entity_track_lock.lock();
            let mut to_send = Vec::new();
            {
                let mut tracked = viewer.tracked_world_entities.lock();
                for &eid in entity_ids {
                    if tracked.remove(&eid) {
                        to_send.push(eid);
                    }
                }
            }
            if !to_send.is_empty() {
                viewer.send(PlayClientbound::DestroyEntities {
                    entity_ids: to_send,
                });
            }
        }
    }

    /// Updates per-viewer tracking when a moving world entity (`dropped_item`, `mob`, `object`, `arrow`)
    /// crosses from one chunk to `new_chunk`.
    pub(crate) fn sync_world_entity_trackers_on_move(
        &self,
        world: &str,
        entity_id: EntityId,
        new_chunk: ChunkPos,
        spawn_packets: &[PlayClientbound],
    ) {
        for viewer in self.players_in_world(world) {
            let _track_guard = viewer.entity_track_lock.lock();
            if *viewer.world.read() != world {
                continue;
            }
            let has_chunk = viewer.state.read().loaded_chunks.contains(&new_chunk);
            if has_chunk {
                if viewer.tracked_world_entities.lock().insert(entity_id) {
                    for pkt in spawn_packets {
                        viewer.send(pkt.clone());
                    }
                }
            } else if viewer.tracked_world_entities.lock().remove(&entity_id) {
                viewer.send(PlayClientbound::DestroyEntities {
                    entity_ids: vec![entity_id],
                });
            }
        }
    }

    /// Prunes a disconnecting player's username from every remaining viewer's `created_teams`
    /// and removes any now-empty non-NPC scoreboard teams (sending `TeamMode::Remove` to keep
    /// client scoreboards synchronized and prevent unbounded team-map growth).
    pub(crate) fn prune_disconnected_player_from_teams(
        &self,
        leaving_uuid: Uuid,
        leaving_name: &str,
    ) {
        for viewer in self.all_players() {
            if viewer.profile.uuid == leaving_uuid {
                continue;
            }
            let empty_teams: Vec<String> = {
                let mut teams = viewer.created_teams.lock();
                let mut to_remove = Vec::new();
                for (team_name, state) in teams.iter_mut() {
                    if state.members.remove(leaving_name)
                        && state.members.is_empty()
                        && team_name != NPC_HIDE_NAMETAG_TEAM
                    {
                        to_remove.push(team_name.clone());
                    }
                }
                for name in &to_remove {
                    teams.remove(name);
                }
                to_remove
            };
            for team_name in empty_teams {
                viewer.send(PlayClientbound::Teams {
                    team_name,
                    mode: TeamMode::Remove,
                });
            }
        }
    }

    /// Ensures `viewer` has the [`NPC_HIDE_NAMETAG_TEAM`] scoreboard team (`nameTagVisibility = "never"`,
    /// and `collisionRule = "never"` on `1.9+` via `VersionTranslator`) and adds any new `"NPC_<id>"`
    /// profile names so raw fake-player nametags stay hidden and NPCs never push modern clients.
    pub(crate) fn send_npc_team_add(&self, viewer: &ConnectedPlayer, npc_names: Vec<String>) {
        if npc_names.is_empty() {
            return;
        }
        let mut teams = viewer.created_teams.lock();
        if let Some(state) = teams.get_mut(NPC_HIDE_NAMETAG_TEAM) {
            let mut new_names = Vec::new();
            for name in npc_names {
                if state.members.insert(name.clone()) {
                    new_names.push(name);
                }
            }
            if !new_names.is_empty() {
                viewer.send(PlayClientbound::Teams {
                    team_name: NPC_HIDE_NAMETAG_TEAM.to_string(),
                    mode: TeamMode::AddPlayers(new_names),
                });
            }
        } else {
            let mut members = HashSet::with_capacity(npc_names.len());
            let mut unique_names = Vec::with_capacity(npc_names.len());
            for name in npc_names {
                if members.insert(name.clone()) {
                    unique_names.push(name);
                }
            }
            if !unique_names.is_empty() {
                teams.insert(
                    NPC_HIDE_NAMETAG_TEAM.to_string(),
                    TrackedTeamState {
                        meta: TrackedTeamMeta {
                            display_name: String::new(),
                            prefix: String::new(),
                            suffix: String::new(),
                            friendly_fire: 0,
                            name_tag_visibility: "never".to_string(),
                            color: -1,
                        },
                        members,
                    },
                );
                viewer.send(PlayClientbound::Teams {
                    team_name: NPC_HIDE_NAMETAG_TEAM.to_string(),
                    mode: TeamMode::Create {
                        display_name: String::new(),
                        prefix: String::new(),
                        suffix: String::new(),
                        friendly_fire: 0,
                        name_tag_visibility: "never".to_string(),
                        color: -1,
                        players: unique_names,
                    },
                });
            }
        }
    }

    /// Removes `npc_name` from `viewer`'s [`NPC_HIDE_NAMETAG_TEAM`] scoreboard team if tracked.
    pub(crate) fn send_npc_team_remove(&self, viewer: &ConnectedPlayer, npc_name: &str) {
        let mut teams = viewer.created_teams.lock();
        let removed = teams
            .get_mut(NPC_HIDE_NAMETAG_TEAM)
            .is_some_and(|state| state.members.remove(npc_name));
        if removed {
            viewer.send(PlayClientbound::Teams {
                team_name: NPC_HIDE_NAMETAG_TEAM.to_string(),
                mode: TeamMode::RemovePlayers(vec![npc_name.to_string()]),
            });
        }
    }

    /// Schedules a delayed `PlayerListItem(RemovePlayer)` for `npc_uuids` on legacy `< 1.19.3`
    /// (`protocol < 761`) clients so the client finishes loading the NPC entity/skin without
    /// permanently cluttering Tablist with `NPC_*` entries.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn schedule_legacy_npc_tab_removals(
        &self,
        viewer: &ConnectedPlayer,
        npc_uuids: &[Uuid],
    ) {
        if viewer.protocol_version >= 761 || npc_uuids.is_empty() {
            return;
        }
        let due_tick = self
            .current_tick()
            .saturating_add(NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS);
        let mut pending = viewer.pending_npc_tab_removals.lock();
        for &uuid in npc_uuids {
            pending.push(PendingNpcTabRemoval {
                due_tick,
                uuid,
                seen_in_view: true,
            });
        }
        self.pending_npc_tab_removal_count
            .fetch_add(npc_uuids.len(), Ordering::Release);
    }

    /// Schedules delayed `RemovePlayer` Tablist cleanup for `< 1.19.3` clients with explicit
    /// initial sighting state `(uuid, seen_in_view)`.
    ///
    /// Unseen entries stay held until [`flush_pending_npc_tab_removals_with_snapshot`] observes
    /// the viewer actually looking at the NPC, preventing 1.8.9 from missing `getPlayerInfo()`
    /// and falling back to Steve/Alex when NPCs spawn behind the player's camera or occluded.
    pub(crate) fn schedule_legacy_npc_tab_removals_checked(
        &self,
        viewer: &ConnectedPlayer,
        entries: &[(Uuid, bool)],
    ) {
        if viewer.protocol_version >= 761 || entries.is_empty() {
            return;
        }
        let due_tick = self
            .current_tick()
            .saturating_add(NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS);
        let mut pending = viewer.pending_npc_tab_removals.lock();
        for &(uuid, seen_in_view) in entries {
            pending.push(PendingNpcTabRemoval {
                due_tick: if seen_in_view { due_tick } else { u64::MAX },
                uuid,
                seen_in_view,
            });
        }
        self.pending_npc_tab_removal_count
            .fetch_add(entries.len(), Ordering::Release);
    }

    /// Cancels any pending legacy Tablist removals for `npc_uuids` on `viewer`.
    pub(crate) fn cancel_legacy_npc_tab_removals(
        &self,
        viewer: &ConnectedPlayer,
        npc_uuids: &[Uuid],
    ) {
        if viewer.protocol_version >= 761 || npc_uuids.is_empty() {
            return;
        }
        let mut pending = viewer.pending_npc_tab_removals.lock();
        if !pending.is_empty() {
            let before = pending.len();
            pending.retain(|entry| !npc_uuids.contains(&entry.uuid));
            let removed = before.saturating_sub(pending.len());
            if removed > 0 {
                let _ = self.pending_npc_tab_removal_count.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(removed)),
                );
            }
        }
    }

    /// Spawns all NPCs (within 3D tracking radius), holograms, dropped items, mobs, objects, and
    /// arrows registered in `world` whose chunk is currently loaded on `player`.
    pub fn send_world_entities_to(&self, player: &ConnectedPlayer, world: &str) {
        let _track_guard = player.entity_track_lock.lock();
        let (loaded, viewer_loc) = {
            let st = player.state.read();
            (st.loaded_chunks.clone(), st.location)
        };
        self.sync_viewer_world_entities_locked(player, world, &loaded, viewer_loc);
    }

    /// Synchronizes any passenger currently riding `vehicle_uuid` to `vehicle_loc + (0, 1.5, 0)`,
    /// updating server state, anticheat position, and chunk streaming cleanly.
    pub(crate) fn sync_carried_passenger(
        &self,
        vehicle_uuid: Uuid,
        world_name: &str,
        vehicle_loc: Location,
    ) {
        if let Some(passenger_uuid) = self.get_passenger(vehicle_uuid) {
            if let Some(passenger) = self.player(passenger_uuid) {
                passenger.reset_fall();
                *passenger.last_vy.lock() = 0.0;
                let (old_p_chunk, synced) = {
                    let mut pst = passenger.state.write();
                    let old_chunk = pst.location.chunk_pos();
                    pst.location = Location::new(
                        vehicle_loc.x,
                        vehicle_loc.y + 1.5,
                        vehicle_loc.z,
                        pst.location.yaw,
                        pst.location.pitch,
                        false,
                    );
                    passenger.update_last_fixed_pos(pst.location);
                    (old_chunk, pst.location)
                };
                self.anticheat.sync_passenger_position(
                    passenger_uuid,
                    world_name,
                    synced,
                    self.anticheat.elapsed_ms(),
                );
                if old_p_chunk != synced.chunk_pos() {
                    crate::play::handler::sync_chunks_around_current_state(self, &passenger);
                    self.sync_player_visibility_for_target(&passenger);
                }
            }
        }
    }

    /// Starts (or updates) active held-item use (`Bow`, `Consume`, `SwordBlock`) and broadcasts
    /// the `EATING_DRINKING_BLOCKING` (`0x10`) metadata flag to observers via 20 Hz coalescing.
    pub(crate) fn start_active_item_use(&self, player: &ConnectedPlayer, use_state: ActiveItemUse) {
        let should_broadcast = {
            let mut guard = player.active_item_use.lock();
            let same_active = guard.as_ref().is_some_and(|cur| {
                cur.kind == use_state.kind
                    && cur.slot == use_state.slot
                    && cur.item.item_id == use_state.item.item_id
                    && cur.item.damage == use_state.item.damage
            });
            if same_active {
                false
            } else {
                *guard = Some(use_state);
                true
            }
        };
        if should_broadcast {
            let world_name = player.world.read().clone();
            self.record_player_metadata_change(player, &world_name);
        }
    }

    /// Clears any active held-item use (`Bow`, `Consume`, `SwordBlock`, `Shield`), synchronously
    /// clears anticheat `using_item` (even when `active_item_use` was already `None`), notifies
    /// the player themselves for server-initiated hand-state sync, and coalesces observer metadata
    /// updates at 20 Hz.
    pub(crate) fn clear_active_item_use(&self, player: &ConnectedPlayer) -> Option<ActiveItemUse> {
        let prev = player.active_item_use.lock().take();
        let _ = self.anticheat.set_using_item(
            player.profile.uuid,
            false,
            self.anticheat.elapsed_ms(),
        );
        if prev.is_some() {
            if !player.is_disconnecting() {
                player.send(PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata: player.current_metadata(),
                });
            }
            let world_name = player.world.read().clone();
            self.record_player_metadata_change(player, &world_name);
        }
        prev
    }

    /// Broadcasts an entity attach/detach packet to every viewer in `world` that is currently
    /// tracking the relevant endpoint(s) (or is one of the endpoints themselves).
    pub fn broadcast_attach_to_world(&self, world: &str, passenger_eid: EntityId, vehicle_id: i32) {
        let pkt = PlayClientbound::AttachEntity {
            entity_id: passenger_eid.0,
            vehicle_id,
            leash: false,
        };
        let vehicle_eid = (vehicle_id >= 0).then_some(EntityId(vehicle_id));
        for viewer in self.players_in_world(world) {
            let passenger_visible = viewer.entity_id == passenger_eid
                || viewer
                    .tracked_players
                    .lock()
                    .values()
                    .any(|&id| id == passenger_eid)
                || viewer.is_tracking_world_entity(passenger_eid);
            if !passenger_visible {
                continue;
            }
            if let Some(v_eid) = vehicle_eid {
                let vehicle_visible = viewer.entity_id == v_eid
                    || viewer
                        .tracked_players
                        .lock()
                        .values()
                        .any(|&id| id == v_eid)
                    || viewer.is_tracking_world_entity(v_eid);
                if !vehicle_visible {
                    continue;
                }
            }
            viewer.send(pkt.clone());
        }
    }

    /// Sends all active passenger mount links in `world` to `viewer` where both endpoints are
    /// visible on `viewer`'s client.
    pub fn send_world_passenger_links_to(&self, viewer: &ConnectedPlayer, world: &str) {
        let viewer_uuid = viewer.profile.uuid;
        let pairs: Vec<(Uuid, Uuid)> = self
            .vehicle_to_passenger
            .iter()
            .map(|entry| (*entry.key(), *entry.value()))
            .collect();
        for (vehicle_uuid, passenger_uuid) in pairs {
            if let (Some(vehicle), Some(passenger)) =
                (self.player(vehicle_uuid), self.player(passenger_uuid))
            {
                let v_world = vehicle.world.read().clone();
                let p_world = passenger.world.read().clone();
                if v_world != world || p_world != world {
                    continue;
                }
                let vehicle_visible = vehicle_uuid == viewer_uuid
                    || (viewer.is_tracking_player(vehicle_uuid)
                        && !self.hidden_players.contains(&(viewer_uuid, vehicle_uuid)));
                let passenger_visible = passenger_uuid == viewer_uuid
                    || (viewer.is_tracking_player(passenger_uuid)
                        && !self.hidden_players.contains(&(viewer_uuid, passenger_uuid)));
                if vehicle_visible && passenger_visible {
                    viewer.send(PlayClientbound::AttachEntity {
                        entity_id: passenger.entity_id.0,
                        vehicle_id: vehicle.entity_id.0,
                        leash: false,
                    });
                }
            }
        }
    }

    /// Detaches `vehicle_uuid`'s current passenger; caller must hold `self.passenger_lock`.
    fn eject_passenger_locked(&self, vehicle_uuid: Uuid) -> Option<Uuid> {
        let (_, passenger_uuid) = self.vehicle_to_passenger.remove(&vehicle_uuid)?;
        self.passenger_to_vehicle
            .remove_if(&passenger_uuid, |_, v| *v == vehicle_uuid);

        if let Some(passenger) = self.player(passenger_uuid) {
            passenger.reset_fall();
            passenger.teleport_seq.fetch_add(1, Ordering::Release);
            let world_name = passenger.world.read().clone();
            let ploc = passenger.state.read().location;
            self.anticheat.on_passenger_eject(
                passenger_uuid,
                &world_name,
                ploc,
                self.anticheat.elapsed_ms(),
            );
            self.broadcast_attach_to_world(&world_name, passenger.entity_id, -1);
        }
        Some(passenger_uuid)
    }

    /// Ejects any carrier or passenger riding link involving `uuid`.
    pub fn detach_all_links(&self, uuid: Uuid) {
        if self.vehicle_to_passenger.contains_key(&uuid) {
            let _ = self.eject_passenger(uuid);
        }
        if let Some(vehicle_uuid) = self.get_vehicle(uuid) {
            let _ = self.eject_passenger(vehicle_uuid);
        }
    }

    /// Returns the shared 27-slot container mutex for a persistent chest at `(world, pos)`.
    pub fn chest_container_arc(
        &self,
        world: &str,
        pos: BlockPos,
    ) -> Arc<Mutex<[Slot; CONTAINER_CHEST_SLOTS]>> {
        self.world_chests
            .entry((world.to_string(), pos))
            .or_insert_with(|| Arc::new(Mutex::new(std::array::from_fn(|_| None))))
            .value()
            .clone()
    }

    /// Returns the shared 27-slot container mutex for a player's personal ender chest.
    pub fn ender_chest_arc(&self, player_uuid: Uuid) -> Arc<Mutex<[Slot; CONTAINER_CHEST_SLOTS]>> {
        self.ender_chests
            .entry(player_uuid)
            .or_insert_with(|| Arc::new(Mutex::new(std::array::from_fn(|_| None))))
            .value()
            .clone()
    }

    #[inline]
    fn open_container_block_key(container: &OpenContainer) -> Option<(String, BlockPos)> {
        match container {
            OpenContainer::WorldChest { world, pos, .. } => Some((world.clone(), *pos)),
            OpenContainer::EnderChest {
                block_pos: Some((world, pos)),
                ..
            } => Some((world.clone(), *pos)),
            OpenContainer::EnderChest {
                block_pos: None, ..
            } => None,
        }
    }

    /// Updates `player.open_container` to `next` and broadcasts `BlockAction(1, viewer_count, block_id)`
    /// plus `"random.chestopen"` / `"random.chestclosed"` on `0 <-> 1` viewer transitions for any
    /// opened or closed world chest (`54`/`146`) or ender chest (`130`).
    pub(crate) fn set_player_open_container(
        &self,
        player: &ConnectedPlayer,
        next: Option<OpenContainer>,
    ) {
        let prev = {
            let mut guard = player.open_container.lock();
            std::mem::replace(&mut *guard, next.clone())
        };
        if prev.as_ref() == next.as_ref() {
            return;
        }
        let old_key = prev.as_ref().and_then(Self::open_container_block_key);
        let new_key = next.as_ref().and_then(Self::open_container_block_key);
        if old_key == new_key {
            return;
        }
        let player_uuid = player.profile.uuid;
        if let Some(old) = prev {
            if let Some(key) = old_key {
                let mut remove_key = false;
                if let Some(mut entry) = self.open_chest_viewers.get_mut(&key) {
                    entry.remove(&player_uuid);
                    remove_key = entry.is_empty();
                }
                if remove_key {
                    self.open_chest_viewers
                        .remove_if(&key, |_, set| set.is_empty());
                }
            }
            self.broadcast_container_lid_state(&old, false);
        }
        if let Some(new_container) = next {
            if let Some(key) = new_key {
                self.open_chest_viewers
                    .entry(key)
                    .or_default()
                    .insert(player_uuid);
            }
            self.broadcast_container_lid_state(&new_container, true);
        }
    }

    fn emit_container_lid_state(
        &self,
        world_name: &str,
        pos: BlockPos,
        block_id: u16,
        viewers: usize,
        sound: Option<&'static str>,
    ) {
        self.broadcast_world(
            world_name,
            PlayClientbound::BlockAction {
                location: pos,
                byte1: 1,
                byte2: viewers.min(u8::MAX as usize) as u8,
                block_type: i32::from(block_id),
            },
        );
        if let Some(sound_name) = sound {
            let pitch = rand::thread_rng().gen_range(0.9_f32..=1.0_f32);
            let sound_loc = Location::new(
                pos.x as f64 + 0.5,
                pos.y as f64 + 0.5,
                pos.z as f64 + 0.5,
                0.0,
                0.0,
                false,
            );
            self.play_sound_world(world_name, sound_name, sound_loc, 0.5, pitch);
        }
    }

    fn broadcast_container_lid_state(&self, container: &OpenContainer, is_opening: bool) {
        let Some((world_name, pos)) = Self::open_container_block_key(container) else {
            return;
        };
        let Some(world) = self.worlds.get_world(&world_name) else {
            return;
        };
        let block_id = world.get_block(pos).block_id();
        if !matches!(
            block_id,
            a05777mc_world::block::CHEST
                | a05777mc_world::block::TRAPPED_CHEST
                | a05777mc_world::block::ENDER_CHEST
        ) {
            return;
        }
        let key = (world_name.clone(), pos);
        let viewers = self
            .open_chest_viewers
            .get(&key)
            .map(|set| set.len())
            .unwrap_or(0);
        let emit_now = {
            let mut sync_guard = self.container_lid_sync.lock();
            let sync = &mut *sync_guard;
            self.has_dirty_container_lids.store(true, Ordering::Release);
            match sync.emitted_this_tick.entry(key) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    sync.pending.insert(entry.key().clone());
                    false
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(viewers);
                    true
                }
            }
        };
        if !emit_now {
            return;
        }
        let sound = if is_opening && viewers == 1 {
            Some("random.chestopen")
        } else if !is_opening && viewers == 0 {
            Some("random.chestclosed")
        } else {
            None
        };
        self.emit_container_lid_state(&world_name, pos, block_id, viewers, sound);
    }

    /// Flushes coalesced 20 Hz container lid animations and sounds for containers that
    /// experienced multiple open/close transitions during the previous tick.
    pub(crate) fn flush_dirty_container_lids(&self) {
        if !self.has_dirty_container_lids.swap(false, Ordering::AcqRel) {
            return;
        }
        let (prev_emitted, pending) = {
            let mut sync = self.container_lid_sync.lock();
            (
                std::mem::take(&mut sync.emitted_this_tick),
                std::mem::take(&mut sync.pending),
            )
        };
        if pending.is_empty() {
            return;
        }
        let mut re_emitted: Vec<((String, BlockPos), usize)> = Vec::new();
        for key in pending {
            let (world_name, pos) = &key;
            let Some(world) = self.worlds.get_world(world_name) else {
                continue;
            };
            let block_id = world.get_block(*pos).block_id();
            if !matches!(
                block_id,
                a05777mc_world::block::CHEST
                    | a05777mc_world::block::TRAPPED_CHEST
                    | a05777mc_world::block::ENDER_CHEST
            ) {
                continue;
            }
            let live_viewers = self
                .open_chest_viewers
                .get(&key)
                .map(|set| set.len())
                .unwrap_or(0);
            let prev_viewers = prev_emitted.get(&key).copied().unwrap_or(0);
            if live_viewers == prev_viewers {
                continue;
            }
            let sound = if prev_viewers == 0 && live_viewers > 0 {
                Some("random.chestopen")
            } else if prev_viewers > 0 && live_viewers == 0 {
                Some("random.chestclosed")
            } else {
                None
            };
            self.emit_container_lid_state(world_name, *pos, block_id, live_viewers, sound);
            re_emitted.push((key, live_viewers));
        }
        if !re_emitted.is_empty() {
            let mut sync = self.container_lid_sync.lock();
            for (key, viewers) in re_emitted {
                sync.emitted_this_tick.entry(key).or_insert(viewers);
            }
            self.has_dirty_container_lids.store(true, Ordering::Release);
        }
    }

    /// Opens a chest GUI window and atomically transitions `player.open_container` to
    /// `target_container` without generating a redundant close-then-reopen lid transition.
    fn open_chest_gui_with_container(
        &self,
        uuid: Uuid,
        window_id: u8,
        title: ChatComponent,
        rows: u8,
        items: Vec<(usize, ItemStack)>,
        target_container: Option<OpenContainer>,
    ) -> bool {
        if window_id == 0 {
            return false;
        }
        let Some(player) = self.player(uuid) else {
            return false;
        };
        let rows = rows.clamp(1, 6);
        let slot_count = rows * 9;
        let mut slots = vec![None; slot_count as usize];
        for (idx, item) in items {
            if idx < slots.len() {
                slots[idx] = Some(item);
            }
        }
        self.clear_active_item_use(&player);
        self.return_cursor_item(&player);
        let is_persistent_container = target_container.is_some();
        *player.gui_window_slots.lock() = if is_persistent_container {
            None
        } else {
            Some((window_id, slots.clone()))
        };
        player.gui_seq.fetch_add(1, Ordering::Release);
        player.open_window_id.store(window_id, Ordering::Release);
        player.send(PlayClientbound::OpenWindow {
            window_id,
            window_type: "minecraft:chest".to_string(),
            window_title: title,
            slot_count,
            entity_id: None,
        });
        player.send(PlayClientbound::WindowItems { window_id, slots });
        self.set_player_open_container(&player, target_container);
        true
    }

    /// Opens `player_uuid`'s personal ender chest GUI, optionally tracking the world block coordinates
    /// so open/close `BlockAction` lid animations are broadcast for that ender chest block.
    pub(crate) fn open_ender_chest_at(
        &self,
        player_uuid: Uuid,
        block_pos: Option<(String, BlockPos)>,
    ) -> bool {
        if self.player(player_uuid).is_none() {
            return false;
        }
        let container = self.ender_chest_arc(player_uuid);
        let items: Vec<(usize, ItemStack)> = {
            let slots = container.lock();
            slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| s.clone().map(|item| (i, item)))
                .collect()
        };
        self.open_chest_gui_with_container(
            player_uuid,
            WINDOW_ID_ENDER_CHEST,
            ChatComponent::text(self.config.language.tr("末影箱", "Ender Chest")),
            3,
            items,
            Some(OpenContainer::EnderChest {
                window_id: WINDOW_ID_ENDER_CHEST,
                owner: player_uuid,
                block_pos,
            }),
        )
    }

    /// Returns any item held on `player`'s open cursor back to their inventory on window close,
    /// dropping any overflow remainder into the world instead of deleting it and broadcasting
    /// held `EntityEquipment(slot=0)` if the active hotbar slot changed.
    pub fn return_cursor_item(&self, player: &ConnectedPlayer) {
        let held = player.cursor_item.lock().take();
        if let Some(item) = held {
            if !item.is_empty() {
                let (slots, remainder, held_update, loc, sneaking) = {
                    let mut st = player.state.write();
                    let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                    let held_before = st.inventory.get_slot(held_idx).clone();
                    let (_, rem) = st.inventory.give_item_detailed(item);
                    let held_after = st.inventory.get_slot(held_idx).clone();
                    let held_update = (held_after != held_before).then_some(held_after);
                    (
                        st.inventory.slots().to_vec(),
                        rem,
                        held_update,
                        st.location,
                        st.sneaking,
                    )
                };
                player.send(PlayClientbound::WindowItems {
                    window_id: 0,
                    slots,
                });
                let world_name = player.world.read().clone();
                if let Some(held_now) = held_update {
                    self.record_player_equipment_change(player, &world_name, 0, held_now);
                }
                if let Some(rem_item) = remainder {
                    if !rem_item.is_empty() && self.can_player_drop_item(player, &world_name) {
                        let mut drop_ev = PlayerDropItemEvent {
                            uuid: player.profile.uuid,
                            slot: 0,
                            item: rem_item,
                            cancelled: false,
                        };
                        self.events.fire(&mut drop_ev);
                        if !drop_ev.cancelled && !drop_ev.item.is_empty() {
                            let eye_h = if sneaking {
                                if player.protocol_version >= 477 {
                                    1.27
                                } else {
                                    1.54
                                }
                            } else {
                                1.62
                            };
                            let drop_loc =
                                Location::new(loc.x, loc.y + eye_h - 0.3, loc.z, 0.0, 0.0, false);
                            let yaw_rad = (loc.yaw as f64).to_radians();
                            let pitch_rad = (loc.pitch as f64).to_radians();
                            let throw_vel = (
                                -yaw_rad.sin() * pitch_rad.cos() * 0.3,
                                -pitch_rad.sin() * 0.3 + 0.1,
                                yaw_rad.cos() * pitch_rad.cos() * 0.3,
                            );
                            self.spawn_dropped_item_with_delay(
                                &world_name,
                                drop_loc,
                                drop_ev.item,
                                20,
                                throw_vel,
                            );
                        }
                    }
                }
            }
            player.send(PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: None,
            });
        }
    }

    /// Sends `PlayerListItem(AddPlayer)` (if not yet sent), `SpawnPlayer`, `EntityHeadLook`,
    /// and equipped held/armor `EntityEquipment` for `target` to `viewer`.
    /// Caller MUST hold `viewer.entity_track_lock`.
    pub(crate) fn send_player_spawn_and_equipment_locked(
        &self,
        viewer: &ConnectedPlayer,
        target: &ConnectedPlayer,
    ) {
        if self
            .hidden_players
            .contains(&(viewer.profile.uuid, target.profile.uuid))
        {
            return;
        }
        self.ensure_tab_player_sent_locked(viewer, target);
        self.send_player_spawn_and_equipment_packets(viewer, target);
    }

    /// Sends `PlayerListItem(AddPlayer)` (if not yet sent), `SpawnPlayer`, `EntityHeadLook`,
    /// and equipped held/armor `EntityEquipment` for `target` to `viewer` without holding
    /// `viewer.entity_track_lock`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn send_player_spawn_and_equipment(
        &self,
        viewer: &ConnectedPlayer,
        target: &ConnectedPlayer,
    ) {
        if self
            .hidden_players
            .contains(&(viewer.profile.uuid, target.profile.uuid))
        {
            return;
        }
        self.ensure_tab_player_sent(viewer, target);
        self.send_player_spawn_and_equipment_packets(viewer, target);
    }

    fn send_player_spawn_and_equipment_packets(
        &self,
        viewer: &ConnectedPlayer,
        target: &ConnectedPlayer,
    ) {
        let is_invisible = target.invisible.load(Ordering::Relaxed);
        let meta = target.current_metadata();
        let (fx, fy, fz, yaw, pitch, held_slot, armor) = {
            // Strict lock order: `last_synced_move -> state` (matches `flush_movement_updates`).
            // Checking `movement_dirty` and comparing against `synced` while holding both locks
            // prevents a concurrent movement tick from interleaving and causing `viewer` to
            // double-apply a relative move delta on top of `SpawnPlayer`.
            let mut synced = target.last_synced_move.lock();
            let st = target.state.read();
            let (fx, fy, fz) = st.location.fixed_point_xyz();
            let yaw = st.location.yaw_byte();
            let pitch = st.location.pitch_byte();
            if target.movement_dirty.load(Ordering::Acquire)
                || fx != synced.fx
                || fy != synced.fy
                || fz != synced.fz
            {
                synced.force_teleport = true;
            }
            let held_slot = st.inventory.held_item().clone();
            let armor = [
                (1i16, st.inventory.get_slot(8).clone()),
                (2i16, st.inventory.get_slot(7).clone()),
                (3i16, st.inventory.get_slot(6).clone()),
                (4i16, st.inventory.get_slot(5).clone()),
            ];
            (fx, fy, fz, yaw, pitch, held_slot, armor)
        };
        let spoof_equipment = self.anticheat.hide_enemy_health_and_enchants()
            && viewer.profile.uuid != target.profile.uuid
            && !viewer.is_cooperative_teammate(&target.profile.name);
        let out_held = if spoof_equipment {
            spoof_enemy_equipment_slot(&held_slot)
        } else {
            held_slot
        };
        let held_item_id = out_held.as_ref().map_or(0, |s| s.item_id);
        viewer.send(PlayClientbound::SpawnPlayer {
            entity_id: target.entity_id,
            player_uuid: target.profile.uuid,
            x: fx,
            y: fy,
            z: fz,
            yaw,
            pitch,
            current_item: held_item_id,
            metadata: meta,
        });
        viewer.send(PlayClientbound::EntityHeadLook {
            entity_id: target.entity_id,
            head_yaw: yaw,
        });
        if out_held.is_some() {
            viewer.send(PlayClientbound::EntityEquipment {
                entity_id: target.entity_id,
                slot: 0,
                item: out_held,
            });
        }
        if !is_invisible {
            for (eq_slot, item) in armor {
                if item.is_some() {
                    let out_item = if spoof_equipment {
                        spoof_enemy_equipment_slot(&item)
                    } else {
                        item
                    };
                    viewer.send(PlayClientbound::EntityEquipment {
                        entity_id: target.entity_id,
                        slot: eq_slot,
                        item: out_item,
                    });
                }
            }
        }
        if self.is_anticheat_enabled()
            && is_within_fx_radius_sq(viewer, fx, fy, fz, COMBAT_TX_EVENT_RADIUS_FX_SQ)
        {
            viewer.try_send_tx_boundary(TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: target.entity_id.0,
                fx,
                fy,
                fz,
                is_teleport: true,
            }]));
        }
    }

    /// Sends targeted `SetSlot` packets and optional held `EntityEquipment` broadcast.
    pub(crate) fn sync_player_slot_updates(
        &self,
        player: &ConnectedPlayer,
        slot_updates: Vec<(usize, Slot)>,
        held_update: Option<Slot>,
    ) {
        for (slot_idx, slot_item) in slot_updates {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: slot_idx as i16,
                item: slot_item,
            });
        }
        if let Some(held) = held_update {
            let _ = self.clear_active_item_use(player);
            let world = player.world.read().clone();
            self.broadcast_world_except(
                &world,
                player.profile.uuid,
                PlayClientbound::EntityEquipment {
                    entity_id: player.entity_id,
                    slot: 0,
                    item: held,
                },
            );
        }
    }

    /// Closes any open container windows referencing the chest or ender-chest block at `(world, pos)`.
    pub(crate) fn close_viewers_of_world_chest(&self, world: &str, pos: BlockPos) {
        let viewer_ids: Vec<Uuid> = self
            .open_chest_viewers
            .get(&(world.to_string(), pos))
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        for viewer_uuid in viewer_ids {
            let Some(viewer) = self.player(viewer_uuid) else {
                continue;
            };
            let wid = {
                let open = viewer.open_container.lock();
                match &*open {
                    Some(OpenContainer::WorldChest {
                        window_id,
                        world: w,
                        pos: p,
                    }) if w == world && *p == pos => Some(*window_id),
                    Some(OpenContainer::EnderChest {
                        window_id,
                        block_pos: Some((w, p)),
                        ..
                    }) if w == world && *p == pos => Some(*window_id),
                    _ => None,
                }
            };
            if let Some(wid) = wid {
                self.close_window(viewer_uuid, wid);
            }
        }
    }

    /// Closes any open `WorldChest` container windows in `world`.
    pub(crate) fn close_viewers_of_world_containers(&self, world: &str) {
        let viewer_ids: Vec<Uuid> = self
            .open_chest_viewers
            .iter()
            .filter(|e| e.key().0 == world)
            .flat_map(|e| e.value().iter().copied().collect::<Vec<_>>())
            .collect();
        for viewer_uuid in viewer_ids {
            let Some(viewer) = self.player(viewer_uuid) else {
                continue;
            };
            let wid = {
                let open = viewer.open_container.lock();
                match &*open {
                    Some(OpenContainer::WorldChest {
                        window_id,
                        world: w,
                        ..
                    }) if w == world => Some(*window_id),
                    _ => None,
                }
            };
            if let Some(wid) = wid {
                self.close_window(viewer_uuid, wid);
            }
        }
    }

    /// Closes any open `EnderChest` container windows belonging to `owner`.
    pub(crate) fn close_viewers_of_ender_chest(&self, owner: Uuid) {
        let Some(viewer) = self.player(owner) else {
            return;
        };
        let wid = {
            let open = viewer.open_container.lock();
            match &*open {
                Some(OpenContainer::EnderChest {
                    window_id,
                    owner: o,
                    ..
                }) if *o == owner => Some(*window_id),
                _ => None,
            }
        };
        if let Some(wid) = wid {
            self.close_window(owner, wid);
        }
    }

    /// Evicts persisted chest contents and closes open viewers when a chest or ender-chest block
    /// is replaced by a different block type.
    pub(crate) fn evict_replaced_chest(
        &self,
        world: &str,
        pos: BlockPos,
        prev: BlockState,
        next: BlockState,
    ) {
        if matches!(
            prev.block_id(),
            a05777mc_world::block::CHEST | a05777mc_world::block::TRAPPED_CHEST
        ) && !matches!(
            next.block_id(),
            a05777mc_world::block::CHEST | a05777mc_world::block::TRAPPED_CHEST
        ) {
            self.close_viewers_of_world_chest(world, pos);
            self.world_chests.remove(&(world.to_string(), pos));
        } else if prev.block_id() == a05777mc_world::block::ENDER_CHEST
            && next.block_id() != a05777mc_world::block::ENDER_CHEST
        {
            self.close_viewers_of_world_chest(world, pos);
        }
    }

    /// Returns the time of day in `world_name`, if loaded.
    pub(crate) fn world_time_in(&self, world_name: &str) -> Option<i64> {
        self.worlds.get_world(world_name).map(|w| w.time_of_day())
    }

    /// Sets the time of day in `world_name` and broadcasts `TimeUpdate` to its players.
    pub(crate) fn set_world_time_in(&self, world_name: &str, time: i64) -> Option<i64> {
        let world = self.worlds.get_world(world_name)?;
        world.set_time_of_day(time);
        let tod = world.time_of_day();
        self.broadcast_world(
            world_name,
            PlayClientbound::TimeUpdate {
                world_age: world.world_age(),
                time_of_day: tod,
            },
        );
        Some(tod)
    }

    /// Enforces per-player drop rate limiting (`drop_bucket`) plus per-world and global
    /// dropped-item entity caps across all player-initiated item drop paths.
    pub(crate) fn can_player_drop_item(&self, player: &ConnectedPlayer, world_name: &str) -> bool {
        if self.dropped_items.len() >= MAX_DROPPED_ITEMS_GLOBAL {
            return false;
        }
        let world_drops = self
            .dropped_items_by_world
            .get(world_name)
            .map_or(0, |bucket| bucket.read().len());
        if world_drops >= MAX_DROPPED_ITEMS_PER_WORLD {
            return false;
        }
        player.drop_bucket.lock().try_consume(Instant::now())
    }

    /// Spawns a dropped item entity with an explicit pickup delay (in ticks) and initial velocity.
    pub(crate) fn spawn_dropped_item_with_delay(
        &self,
        world: &str,
        location: Location,
        item: ItemStack,
        pickup_delay_ticks: u16,
        velocity: (f64, f64, f64),
    ) -> EntityId {
        let entity_id = self.allocate_entity_id();
        let entry = DroppedItemEntry {
            entity_id,
            world: world.to_string(),
            location,
            item,
            pickup_delay_ticks,
            age_ticks: 0,
            vx: velocity.0,
            vy: velocity.1,
            vz: velocity.2,
            on_ground: false,
        };
        let packets = entry.spawn_packets();
        let chunk = location.chunk_pos();
        self.dropped_items.insert(entity_id, entry);
        self.index_dropped_item_insert(world, entity_id);
        self.broadcast_spawn_world_entity(world, entity_id, chunk, &packets);
        entity_id
    }

    fn send_chest_snapshot_to_viewers(
        &self,
        world: &str,
        pos: BlockPos,
        chest_slots: &[Slot; CONTAINER_CHEST_SLOTS],
        exclude_uuid: Option<Uuid>,
    ) -> usize {
        let viewer_ids: Vec<Uuid> = self
            .open_chest_viewers
            .get(&(world.to_string(), pos))
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        if viewer_ids.is_empty() {
            return 0;
        }
        let slots_vec = chest_slots.to_vec();
        let mut sent = 0usize;
        for viewer_uuid in viewer_ids {
            if Some(viewer_uuid) == exclude_uuid {
                continue;
            }
            let Some(viewer) = self.player(viewer_uuid) else {
                continue;
            };
            let matching_wid = {
                let open = viewer.open_container.lock();
                match *open {
                    Some(OpenContainer::WorldChest {
                        window_id,
                        world: ref w,
                        pos: p,
                    }) if w == world && p == pos => Some(window_id),
                    _ => None,
                }
            };
            if let Some(wid) = matching_wid {
                viewer.send(PlayClientbound::WindowItems {
                    window_id: wid,
                    slots: slots_vec.clone(),
                });
                if let Some(cursor) = viewer.cursor_item.lock().clone() {
                    viewer.send(PlayClientbound::SetSlot {
                        window_id: -1,
                        slot: -1,
                        item: Some(cursor),
                    });
                }
                sent += 1;
            }
        }
        sent
    }

    /// Syncs a persistent world chest's contents to all open viewers of `(world, pos)` except
    /// `exclude_uuid`, emitting immediately on the first mutation in a tick and coalescing rapid
    /// repeat clicks within the same tick to cap co-viewer `WindowItems` broadcasts at 20 Hz.
    pub(crate) fn broadcast_chest_viewers(
        &self,
        world: &str,
        pos: BlockPos,
        chest_slots: &[Slot; CONTAINER_CHEST_SLOTS],
        exclude_uuid: Option<Uuid>,
    ) {
        let key = (world.to_string(), pos);
        let has_recipients = self
            .open_chest_viewers
            .get(&key)
            .is_some_and(|set| set.iter().any(|&id| Some(id) != exclude_uuid));
        if !has_recipients {
            return;
        }
        let emit_now = {
            let mut sync = self.chest_viewer_sync.lock();
            self.has_dirty_chest_viewers.store(true, Ordering::Release);
            if sync.emitted_this_tick.contains(&key) {
                sync.pending.insert(key);
                false
            } else {
                sync.emitted_this_tick.insert(key);
                true
            }
        };
        if emit_now {
            self.send_chest_snapshot_to_viewers(world, pos, chest_slots, exclude_uuid);
        }
    }

    /// Flushes coalesced 20 Hz authoritative `WindowItems` snapshots for shared world chests
    /// mutated multiple times during the previous tick.
    pub(crate) fn flush_dirty_chest_viewers(&self) {
        if !self.has_dirty_chest_viewers.swap(false, Ordering::AcqRel) {
            return;
        }
        let pending = {
            let mut sync = self.chest_viewer_sync.lock();
            sync.emitted_this_tick.clear();
            std::mem::take(&mut sync.pending)
        };
        if pending.is_empty() {
            return;
        }
        let mut re_emitted: Vec<(String, BlockPos)> = Vec::new();
        for key in pending {
            let Some(container_arc) = self.world_chests.get(&key).map(|e| Arc::clone(e.value()))
            else {
                continue;
            };
            let snapshot = container_arc.lock().clone();
            let sent = self.send_chest_snapshot_to_viewers(&key.0, key.1, &snapshot, None);
            if sent > 0 {
                re_emitted.push(key);
            }
        }
        if !re_emitted.is_empty() {
            let mut sync = self.chest_viewer_sync.lock();
            for key in re_emitted {
                sync.emitted_this_tick.insert(key);
            }
            self.has_dirty_chest_viewers.store(true, Ordering::Release);
        }
    }

    /// Evaluates defense reductions, i-frames, and `PlayerDamageEvent`, returning the resulting
    /// [`HurtFrameDecision`] (`Rejected`, `Differential`, or `Full`).
    pub(crate) fn damage_player_checked(
        &self,
        uuid: Uuid,
        amount: f32,
        attacker: Option<Uuid>,
        cause: DamageCause,
    ) -> HurtFrameDecision {
        if !amount.is_finite() || amount <= 0.0 {
            return HurtFrameDecision::Rejected;
        }
        let Some(player) = self.player(uuid) else {
            return HurtFrameDecision::Rejected;
        };
        if player.is_dead.load(Ordering::Acquire) {
            return HurtFrameDecision::Rejected;
        }
        let current_tick = self.current_tick();
        if cause == DamageCause::Fire && player.effect_amplifier(12, current_tick).is_some() {
            return HurtFrameDecision::Rejected;
        }

        let armor_slots = {
            let st = player.state.read();
            if st.gamemode == GameMode::Spectator
                || (cause != DamageCause::Void
                    && (st.gamemode == GameMode::Creative || st.abilities.invulnerable))
            {
                return HurtFrameDecision::Rejected;
            }
            [
                st.inventory.get_slot(5).clone(),
                st.inventory.get_slot(6).clone(),
                st.inventory.get_slot(7).clone(),
                st.inventory.get_slot(8).clone(),
            ]
        };
        let resistance_amp = player.effect_amplifier(11, current_tick);
        let reduced = combat::apply_defense_reductions(
            amount,
            cause,
            player.is_sword_blocking(),
            &armor_slots,
            resistance_amp,
        );
        if !reduced.is_finite() || reduced <= 0.0 {
            return HurtFrameDecision::Rejected;
        }

        // Read-only i-frame peek before firing PlayerDamageEvent so spam clicks during i-frames
        // never trigger plugin side-effects, and Differential hits report their effective HP delta.
        let (event_damage, prior_window_damage) =
            match combat::peek_hurt_frames(&player.hurt_state.lock(), reduced, cause) {
                HurtFrameDecision::Rejected => return HurtFrameDecision::Rejected,
                HurtFrameDecision::Full { applied_damage } => (applied_damage, 0.0),
                HurtFrameDecision::Differential { applied_damage } => {
                    (applied_damage, (reduced - applied_damage).max(0.0))
                }
            };

        let mut dmg_ev = PlayerDamageEvent {
            uuid,
            attacker,
            damage: event_damage,
            cause,
            cancelled: false,
        };
        self.events.fire(&mut dmg_ev);
        if dmg_ev.cancelled || !dmg_ev.damage.is_finite() || dmg_ev.damage <= 0.0 {
            return HurtFrameDecision::Rejected;
        }

        let decision = {
            let mut hurt = player.hurt_state.lock();
            let eval_amount = if hurt.hurt_resistant_ticks > 10 {
                dmg_ev.damage + prior_window_damage
            } else {
                dmg_ev.damage
            };
            combat::evaluate_hurt_frames(&mut hurt, eval_amount, cause)
        };
        self.apply_post_event_damage_with_decision(&player, decision, attacker, cause);
        decision
    }

    /// Applies post-event damage (evaluating i-frames), absorption, hurt FX, and death/respawn flow.
    #[allow(dead_code)]
    pub(crate) fn apply_post_event_damage(
        &self,
        player: &Arc<ConnectedPlayer>,
        amount: f32,
        attacker: Option<Uuid>,
        cause: DamageCause,
    ) {
        let decision = combat::evaluate_hurt_frames(&mut player.hurt_state.lock(), amount, cause);
        self.apply_post_event_damage_with_decision(player, decision, attacker, cause);
    }

    /// Applies an already-evaluated [`HurtFrameDecision`] (`Full` or `Differential`), deducting
    /// from absorption hearts before health, emitting `EntityStatus(2)` + randomized hurt sound
    /// on full hits, and running death/respawn cleanup on lethal damage.
    pub(crate) fn apply_post_event_damage_with_decision(
        &self,
        player: &Arc<ConnectedPlayer>,
        decision: HurtFrameDecision,
        attacker: Option<Uuid>,
        cause: DamageCause,
    ) {
        let (applied_damage, play_hurt_fx) = match decision {
            HurtFrameDecision::Rejected => return,
            HurtFrameDecision::Differential { applied_damage } => (applied_damage, false),
            HurtFrameDecision::Full { applied_damage } => (applied_damage, true),
        };
        if !applied_damage.is_finite() || applied_damage <= 0.0 {
            return;
        }
        if player.is_dead.load(Ordering::Acquire) {
            return;
        }

        let uuid = player.profile.uuid;
        let world_name = player.world.read().clone();

        // Deduct from absorption hearts BEFORE health.
        let mut remaining_dmg = applied_damage;
        let mut absorption_changed = false;
        {
            let mut abs = player.absorption.lock();
            if *abs > 0.0 {
                let absorbed = (*abs).min(remaining_dmg);
                *abs = (*abs - absorbed).max(0.0);
                remaining_dmg -= absorbed;
                absorption_changed = true;
            }
        }

        let (new_health, food, sat, loc) = {
            let mut st = player.state.write();
            st.health = (st.health - remaining_dmg).max(0.0);
            (st.health, st.food, st.food_saturation, st.location)
        };

        if absorption_changed {
            self.broadcast_world(
                &world_name,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata: player.current_metadata(),
                },
            );
        }

        if new_health > 0.0 {
            player.send(PlayClientbound::UpdateHealth {
                health: new_health,
                food,
                food_saturation: sat,
            });
        }

        if play_hurt_fx {
            self.broadcast_world(
                &world_name,
                PlayClientbound::EntityStatus {
                    entity_id: player.entity_id,
                    status: 2,
                },
            );
            let pitch = rand::thread_rng().gen_range(0.85_f32..=1.15_f32);
            let hurt_sound = if cause == DamageCause::Fall {
                if applied_damage <= 4.0 {
                    "game.player.hurt.fall.small"
                } else {
                    "game.player.hurt.fall.big"
                }
            } else {
                "game.player.hurt"
            };
            self.play_sound_world(&world_name, hurt_sound, loc, 1.0, pitch);
        }

        if new_health <= 0.0 {
            // Atomically claim death so concurrent lethal hits can never double-fire PlayerDeathEvent.
            if player.is_dead.swap(true, Ordering::AcqRel) {
                return;
            }
            player.death_in_progress.store(true, Ordering::Release);
            player.is_digging.store(false, Ordering::Relaxed);
            self.broadcast_world_except(
                &world_name,
                uuid,
                PlayClientbound::EntityStatus {
                    entity_id: player.entity_id,
                    status: 3,
                },
            );
            let die_pitch = rand::thread_rng().gen_range(0.85_f32..=1.15_f32);
            self.play_sound_world(&world_name, "game.player.die", loc, 1.0, die_pitch);

            // Close any open window, cancel active item use, and reset timers.
            // Preserve `cursor_item` until `PlayerDeathEvent` determines `keep_inventory`.
            let prev_wid = player.open_window_id.swap(0, Ordering::AcqRel);
            if prev_wid != 0 {
                player.send(PlayClientbound::CloseWindow {
                    window_id: prev_wid,
                });
            }
            self.set_player_open_container(player, None);
            *player.gui_window_slots.lock() = None;
            player.gui_seq.fetch_add(1, Ordering::Release);
            let _ = player.active_item_use.lock().take();
            *player.absorption.lock() = 0.0;
            *player.last_vy.lock() = 0.0;
            *player.regen_ticks.lock() = 0;

            self.detach_all_links(uuid);
            player.reset_fall();
            let attacker_name =
                attacker.and_then(|u| self.player(u).map(|p| p.profile.name.clone()));
            let default_text = if let Some(killer) = attacker_name {
                if self.config.language.is_en() {
                    format!("§7{} was slain by {}.", player.profile.name, killer)
                } else {
                    format!("§7{} 被 {} 击杀了。", player.profile.name, killer)
                }
            } else if self.config.language.is_en() {
                format!("§7{} died.", player.profile.name)
            } else {
                format!("§7{} 阵亡了。", player.profile.name)
            };
            let default_msg = ChatComponent::from_legacy_str(&default_text);
            let mut death_ev = PlayerDeathEvent {
                uuid,
                killer: attacker,
                cause,
                death_message: Some(default_msg),
                keep_inventory: false,
            };
            self.events.fire(&mut death_ev);

            if let Some(msg) = death_ev.death_message {
                self.broadcast(msg);
            }
            if death_ev.keep_inventory {
                self.return_cursor_item(player);
            } else {
                self.clear_inventory(uuid);
            }

            // Reset default vitals, effects, and visibility BEFORE firing `PlayerRespawnEvent`
            // so any health/effects/invisibility applied by respawn listeners are preserved,
            // while keeping `is_dead` and `death_in_progress` set until relocation finishes.
            {
                let mut st = player.state.write();
                st.health = 20.0;
                st.food = 20;
                st.food_saturation = 5.0;
                st.sprinting = false;
            }
            if player.invisible.load(Ordering::Relaxed) {
                self.set_invisible(uuid, false);
            }
            self.clear_potion_effects(uuid);
            self.anticheat.on_player_respawn(uuid);

            let world_after_death = player.world.read().clone();
            let default_spawn = self
                .worlds
                .get_world(&world_after_death)
                .map(|w| w.spawn_location())
                .unwrap_or_else(|| self.default_world().spawn_location());
            let mut respawn_ev = PlayerRespawnEvent {
                uuid,
                respawn_world: world_after_death,
                respawn_location: default_spawn,
            };
            self.events.fire(&mut respawn_ev);

            let cur_world = player.world.read().clone();
            let same_world_respawn = if respawn_ev.respawn_world != cur_world {
                if !self.transfer_player_world(
                    uuid,
                    &respawn_ev.respawn_world,
                    respawn_ev.respawn_location,
                ) {
                    let _ = self.teleport_player(uuid, respawn_ev.respawn_location);
                    true
                } else {
                    false
                }
            } else {
                let _ = self.teleport_player(uuid, respawn_ev.respawn_location);
                true
            };

            // Defer hurt-frame reset and clearing `is_dead` until AFTER moving the player.
            let (final_world, final_health, final_food, final_sat) = {
                let w = player.world.read().clone();
                let st = player.state.read();
                (w, st.health, st.food, st.food_saturation)
            };
            let still_dead = final_health <= 0.0;
            player.reset_hurt_frames();
            player.death_in_progress.store(false, Ordering::Release);
            player
                .awaiting_client_respawn
                .store(still_dead, Ordering::Release);
            player.is_dead.store(still_dead, Ordering::Release);
            player.send(PlayClientbound::UpdateHealth {
                health: final_health,
                food: final_food,
                food_saturation: final_sat,
            });
            if same_world_respawn {
                // Force DestroyEntities + fresh SpawnPlayer on viewers so 1.8.9 clients do not
                // keep the player in `dead = true` / tilted / deleted `onDeathUpdate` state after EntityStatus(3).
                self.force_respawn_player_to_trackers(player);
            }
            self.broadcast_world(
                &final_world,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata: player.current_metadata(),
                },
            );
        }
    }

    /// Prepares immediate chunk wire frames around `center` for a world transfer or live skin
    /// refresh:
    /// - When `max_chunks_per_tick == 0` (explicit unlimited mode), synchronously encodes all
    ///   chunks within `view_distance` so deterministic full-load paths remain immediate.
    /// - When `max_chunks_per_tick > 0`, synchronously encodes ONLY `idx == 0` (destination /
    ///   center chunk), probes `1..budget` via non-blocking
    ///   [`Self::try_get_cached_chunk_wire_frames`], and defers all cold misses plus remaining
    ///   outer chunks to [`Self::queue_player_chunk_stream`].
    fn prepare_immediate_chunks_for_transition(
        &self,
        world: &Arc<World>,
        center: ChunkPos,
        view_distance: u8,
        player_ver: ProtocolVersion,
        compression_threshold: i32,
    ) -> (PreparedChunkBatch, Vec<ChunkPos>) {
        let radius = (view_distance as i32).clamp(2, 16);
        let coords = chunks_in_radius(center, radius);
        if coords.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let allow_sync_all = self.config.performance.max_chunks_per_tick == 0;
        let budget = self
            .effective_max_chunks_per_tick()
            .clamp(1, coords.len());
        let mut prepared = Vec::with_capacity(budget);
        let mut deferred = Vec::new();
        for (idx, &cpos) in coords.iter().enumerate() {
            let ready_frames = if idx == 0 || allow_sync_all {
                self.get_or_encode_chunk_wire_frames(
                    world,
                    cpos,
                    player_ver,
                    compression_threshold,
                )
            } else if idx < budget {
                self.try_get_cached_chunk_wire_frames(
                    world.name(),
                    world,
                    cpos,
                    player_ver,
                    compression_threshold,
                )
            } else {
                None
            };
            if let Some(frames) = ready_frames {
                prepared.push((cpos, frames));
            } else if !allow_sync_all {
                deferred.push(cpos);
            }
        }
        (prepared, deferred)
    }

    /// Transfers `uuid` to `world_name` at `location`. When `force_respawn` is `true`
    /// (e.g. cross-world `PerformRespawn`), always emits `Respawn` + `1.20.3+` level-chunk wait
    /// state + full player state resync even if source and destination share the same
    /// [`Dimension`]. On legacy `< 1.16` (`protocol < 735`) distinct-world same-dimension
    /// transfers, emits a cross-dimension `Respawn(temp_dim) -> Respawn(target_dim)` bounce so
    /// Vanilla / OptiFine / Lunar `1.8.9–1.15.2` tear down `WorldClient` + `RenderGlobal` cleanly
    /// (preventing ghost `TileEntityBanner` / `RenderChunk` TESR leaks across worlds).
    pub(crate) fn transfer_player_world_internal(
        &self,
        uuid: Uuid,
        world_name: &str,
        location: Location,
        force_respawn: bool,
    ) -> bool {
        struct WorldTransferSnapshot {
            old_world: String,
            old_chunks: Vec<ChunkPos>,
            old_fx_pos: (i32, i32, i32),
            gamemode: GameMode,
            abilities: PlayerAbilities,
            health: f32,
            food: i32,
            food_saturation: f32,
            xp_bar: f32,
            xp_level: i32,
            total_xp: i32,
            held_slot: u8,
            inv_slots: Vec<Slot>,
        }

        let Some(player) = self.player(uuid) else {
            return false;
        };
        let Some(target_world) = self.worlds.get_world(world_name) else {
            return false;
        };

        let old_world = player.world.read().clone();
        let old_dim = self
            .worlds
            .get_world(&old_world)
            .map(|w| w.dimension())
            .unwrap_or(Dimension::Overworld);
        let target_dim = target_world.dimension();

        self.detach_all_links(uuid);
        player.is_digging.store(false, Ordering::Relaxed);
        player.reset_fall();
        *player.last_vy.lock() = 0.0;
        let had_active_use = player.active_item_use.lock().take().is_some();
        let prev_wid = player.open_window_id.swap(0, Ordering::AcqRel);
        if prev_wid != 0 {
            player.send(PlayClientbound::CloseWindow {
                window_id: prev_wid,
            });
        }
        self.set_player_open_container(&player, None);
        *player.gui_window_slots.lock() = None;
        player.gui_seq.fetch_add(1, Ordering::Release);
        self.return_cursor_item(&player);

        // 1. Pre-build immediate target chunks (sync-encoding only `dest_chunk` at index 0 when
        //    `max_chunks_per_tick > 0`, probing `1..budget` non-blockingly from `ChunkWireCache`,
        //    and deferring cold misses + outer chunks) BEFORE mutating world/location/anticheat
        //    state so slow chunk generation cannot race with incoming old-world movement packets,
        //    drain teleport grace, or open a ghost-player window in `old_world`.
        let pre_view_distance = player.state.read().view_distance;
        let dest_chunk = location.chunk_pos();
        let player_ver = ProtocolVersion {
            protocol: player.protocol_version,
        };
        let (mut prepared_chunks, mut deferred_chunks) = self
            .prepare_immediate_chunks_for_transition(
                &target_world,
                dest_chunk,
                pre_view_distance,
                player_ver,
                player.compression_threshold,
            );

        // 2. Serialize the entire world/chunk transition under `player.chunk_stream_lock` so
        //    concurrent movement / ClientSettings / teleport streams can never unload newly
        //    loaded destination chunks or interleave old-world chunks on top of `world_name`.
        {
            let _stream_guard = player.chunk_stream_lock.lock();
            let mut tp_guard: Option<OutboundTeleportGuard<'_>> = None;
            // Atomically verify under `world_index_lock` that `player` is still online with the
            // same entity_id and `world_name` is still registered (preventing ghost-player leaks
            // and `unload_world` TOCTOU races), then switch `player.world`, `player.state`, and
            // `world_players` together.
            let transition = {
                let _idx_guard = self.world_index_lock.lock();
                let still_online = self
                    .players
                    .get(&uuid)
                    .is_some_and(|p| p.entity_id == player.entity_id)
                    && !player.disconnect_flag.load(Ordering::Acquire);
                let target_still_loaded = self.worlds.get_world(world_name).is_some();
                if !still_online || !target_still_loaded {
                    None
                } else {
                    tp_guard = Some(OutboundTeleportGuard::new(&player));
                    self.anticheat
                        .on_player_teleport(uuid, world_name, location);
                    self.anticheat.exempt_player_ticks(uuid, 25);
                    let snap = {
                        // Canonical lock order: `world_index_lock -> player.world -> player.state`
                        let mut world_guard = player.world.write();
                        let mut st = player.state.write();
                        let prev_world =
                            std::mem::replace(&mut *world_guard, world_name.to_string());
                        let old: Vec<ChunkPos> = st.loaded_chunks.drain().collect();
                        let old_fx_pos = (
                            player.last_fx.load(Ordering::Relaxed),
                            player.last_fy.load(Ordering::Relaxed),
                            player.last_fz.load(Ordering::Relaxed),
                        );
                        st.location = location;
                        player.update_last_fixed_pos(location);
                        WorldTransferSnapshot {
                            old_world: prev_world,
                            old_chunks: old,
                            old_fx_pos,
                            gamemode: st.gamemode,
                            abilities: st.abilities,
                            health: st.health,
                            food: st.food,
                            food_saturation: st.food_saturation,
                            xp_bar: st.xp_bar,
                            xp_level: st.xp_level,
                            total_xp: st.total_xp,
                            held_slot: st.inventory.held_slot(),
                            inv_slots: st.inventory.slots().to_vec(),
                        }
                    };
                    self.move_player_world_index_locked(&player, &snap.old_world, world_name);
                    player.teleport_seq.fetch_add(1, Ordering::Release);
                    Some(snap)
                }
            };
            let Some(WorldTransferSnapshot {
                old_world: current_old_world,
                old_chunks,
                old_fx_pos,
                gamemode: player_gamemode,
                abilities,
                health,
                food,
                food_saturation,
                xp_bar,
                xp_level,
                total_xp,
                held_slot,
                inv_slots,
            }) = transition
            else {
                return false;
            };

            player.clear_loaded_chunks_sent();
            player.mark_movement_synced(world_name, location);
            self.clear_player_chunk_stream(&player);
            let cleared_resync_due = player.chunk_resync_due.lock().take().is_some();
            if cleared_resync_due {
                let _ = self.pending_chunk_resync_count.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(1)),
                );
            }
            let live_view_distance = player.state.read().view_distance;
            if live_view_distance != pre_view_distance {
                (prepared_chunks, deferred_chunks) = self.prepare_immediate_chunks_for_transition(
                    &target_world,
                    dest_chunk,
                    live_view_distance,
                    player_ver,
                    player.compression_threshold,
                );
            }

            let current_old_dim = self
                .worlds
                .get_world(&current_old_world)
                .map(|w| w.dimension())
                .unwrap_or(old_dim);
            let changing_world = current_old_world != world_name;
            // On 1.8.9–1.15.2 (< 735), `NetHandlerPlayClient.handleRespawn` ONLY calls
            // `Minecraft.loadWorld(new WorldClient(...))` + `RenderGlobal.setWorldAndLoadRenderers`
            // when `dimension != current_dimension`. Replacing overlapping chunks across two
            // distinct same-dimension worlds without tearing down `WorldClient` leaks
            // `TileEntityBanner` / `RenderChunk` TESR state in Vanilla / OptiFine / Lunar 1.8.9
            // (e.g., `bw_lobby`'s standing banners floating mid-air inside empty arena chunks!).
            // Bounce through an opposite temporary dimension (`temp_dim -> target_dim`) so the
            // client cleanly recreates `WorldClient` + `RenderGlobal` while preserving its
            // `Scoreboard` (teams & objectives) and Tablist (`playerInfoMap`).
            let legacy_cross_world_dim_bounce =
                player.protocol_version < 735 && changing_world && target_dim == current_old_dim;
            let will_respawn =
                force_respawn || target_dim != current_old_dim || legacy_cross_world_dim_bounce;
            // On 1.16+ (>= 735), any `Respawn` constructs a fresh ClientLevel clearing all chunks &
            // entities. On 1.8.9–1.15.2 (< 735), `handleRespawn` ONLY recreates WorldClient when
            // `dimension != current_dimension` (a true dimension change or our cross-world bounce).
            let client_clears_world = will_respawn
                && (player.protocol_version >= 735
                    || target_dim != current_old_dim
                    || legacy_cross_world_dim_bounce);
            // On legacy `< 1.14` (< 477, including 1.8.9–1.12.2), `ChunkProviderClient.loadChunk`
            // leaks `chunkListing`, leaves ghost TileEntities, and orphans entities out of
            // `newChunk.entityLists` if an already-loaded chunk is overwritten in-place without a
            // prior unload. Unload ALL old chunks BEFORE sending new chunks on `< 1.14` whenever
            // the client did NOT recreate its `WorldClient`; on `1.14+` (`ClientChunkCache` ring
            // buffer), replace overlapping chunks cleanly and unload only non-overlapping old chunks.
            let unload_all_before_load = !client_clears_world && player.protocol_version < 477;

            // Despawn mover from all old-world viewers and clear mover's tracked old-world entities.
            self.despawn_player_from_all_trackers_inner(&player, false, Some(old_fx_pos));
            self.clear_viewer_tracking(&player, &current_old_world, !client_clears_world);

            if will_respawn {
                let target_difficulty = target_world.difficulty();
                let target_level_type = target_world.level_type().to_string();
                if legacy_cross_world_dim_bounce {
                    let temp_dim = match target_dim {
                        Dimension::Overworld => Dimension::Nether,
                        Dimension::Nether | Dimension::End => Dimension::Overworld,
                    };
                    player.send(PlayClientbound::Respawn {
                        dimension: temp_dim,
                        difficulty: target_difficulty,
                        gamemode: player_gamemode,
                        level_type: target_level_type.clone(),
                    });
                }
                player.send(PlayClientbound::Respawn {
                    dimension: target_dim,
                    difficulty: target_difficulty,
                    gamemode: player_gamemode,
                    level_type: target_level_type,
                });
                if player.protocol_version >= 765 {
                    player.send(PlayClientbound::ChangeGameState {
                        reason: 13,
                        value: 0.0,
                    });
                }
                player.send(PlayClientbound::ServerDifficulty {
                    difficulty: target_difficulty,
                });
                player.send(PlayClientbound::SpawnPosition {
                    location: target_world.spawn_location().block_pos(),
                });
                player.send(PlayClientbound::PlayerAbilities(abilities));
                player.send(PlayClientbound::UpdateHealth {
                    health,
                    food,
                    food_saturation,
                });
                player.send(PlayClientbound::SetExperience {
                    experience_bar: xp_bar,
                    level: xp_level,
                    total_experience: total_xp,
                });
                player.send(PlayClientbound::HeldItemChange {
                    slot: held_slot as i8,
                });
                player.send(PlayClientbound::TimeUpdate {
                    world_age: target_world.world_age(),
                    time_of_day: target_world.time_of_day(),
                });
                player.send(PlayClientbound::WindowItems {
                    window_id: 0,
                    slots: inv_slots,
                });

                // Resync active non-expired potion effects and player metadata after Respawn.
                let now_tick = self.current_tick();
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
            } else {
                player.send(PlayClientbound::ServerDifficulty {
                    difficulty: target_world.difficulty(),
                });
                player.send(PlayClientbound::SpawnPosition {
                    location: target_world.spawn_location().block_pos(),
                });
                player.send(PlayClientbound::TimeUpdate {
                    world_age: target_world.world_age(),
                    time_of_day: target_world.time_of_day(),
                });
                if had_active_use {
                    player.send(PlayClientbound::EntityMetadata {
                        entity_id: player.entity_id,
                        metadata: player.current_metadata(),
                    });
                }
            }

            // When the client did NOT recreate its world on Respawn (`< 1.16` same-dimension
            // transfer):
            // - `< 1.14` (`unload_all_before_load`): unload ALL old chunks first so Vanilla
            //   1.8.9–1.13.2 never overwrites a live chunk in-place (which leaks `chunkListing`,
            //   ghosts TileEntities, and orphans entities out of `newChunk.entityLists`).
            // - `1.14–1.15.2`: unload old chunks not in `prepared_chunks` BEFORE emitting
            //   `SetCenterChunk(dest_chunk)` so `ClientChunkCache.drop()` sees them in-range.
            if !client_clears_world {
                let prepared_set: HashSet<ChunkPos> = if unload_all_before_load {
                    HashSet::new()
                } else {
                    prepared_chunks.iter().map(|(c, _)| *c).collect()
                };
                for cpos in &old_chunks {
                    if !unload_all_before_load && prepared_set.contains(cpos) {
                        continue;
                    }
                    if let Err(true) = player.try_send(PlayClientbound::ChunkData {
                        chunk_x: cpos.x,
                        chunk_z: cpos.z,
                        ground_up_continuous: true,
                        primary_bit_mask: 0,
                        data: Vec::new(),
                    }) {
                        player.kick(ChatComponent::from_legacy_str(
                            self.config.language.tr(
                                "§c网络连接拥塞，区块同步超时。",
                                "§cNetwork congested: chunk sync timed out.",
                            ),
                        ));
                        return false;
                    }
                }
            }

            // If a view-distance change occurred during pre-build (or a deferred resync was just
            // absorbed above), resize the `1.14+` client's `ClientChunkCache` before streaming.
            if (cleared_resync_due || live_view_distance != pre_view_distance)
                && player.protocol_version >= 477
            {
                player.send(PlayClientbound::UpdateViewDistance {
                    view_distance: i32::from(live_view_distance.clamp(2, 16)),
                });
            }

            // Stream immediate destination chunks and record ONLY chunks that were actually enqueued,
            // then queue outer chunks for incremental tick-budgeted delivery.
            let sent_chunks = player.send_preframed_chunk_batch(Some(dest_chunk), prepared_chunks);
            if !sent_chunks.is_empty() {
                {
                    let mut st = player.state.write();
                    for &cpos in &sent_chunks {
                        st.loaded_chunks.insert(cpos);
                    }
                }
                player.record_loaded_chunks_sent(&sent_chunks, self.anticheat.elapsed_ms());
            }
            if !deferred_chunks.is_empty() && !player.is_disconnecting() {
                self.queue_player_chunk_stream(
                    &player,
                    world_name,
                    &target_world,
                    deferred_chunks,
                    true,
                );
            }

            // Refresh teleport grace right before sending PlayerPositionAndLook.
            self.anticheat
                .on_player_teleport(uuid, world_name, location);
            player.send(PlayClientbound::PlayerPositionAndLook {
                x: location.x,
                y: location.y,
                z: location.z,
                yaw: location.yaw,
                pitch: location.pitch,
                flags: 0,
            });
            drop(tp_guard);

            // Spawn new-world players and world entities located in the mover's freshly loaded chunks.
            self.sync_viewer_tracking(&player);
            self.send_world_passenger_links_to(&player, world_name);
        }

        // 3. Spawn mover to new-world viewers whose loaded_chunks contain `dest_chunk`.
        self.sync_player_visibility_for_target(&player);

        // 4. Fire PlayerWorldChangeEvent
        let mut ev = PlayerWorldChangeEvent {
            uuid,
            from_world: old_world,
            to_world: world_name.to_string(),
        };
        self.events.fire(&mut ev);
        true
    }

    /// Updates `uuid`'s `"textures"` property (setting `Some(prop)` or removing when `None`)
    /// and performs a live visual skin refresh for both other viewers and the player's own
    /// client (`1.8.9–26.4+`) without firing `PlayerWorldChangeEvent` or `PlayerRespawnEvent`.
    pub(crate) fn apply_player_skin_change(
        &self,
        uuid: Uuid,
        textures: Option<ProfileProperty>,
    ) -> bool {
        let Some(player) = self.player(uuid) else {
            return false;
        };
        if player.disconnect_flag.load(Ordering::Acquire) {
            return false;
        }

        // 1. Update live `st.profile.properties` (canonical lock order: `world -> state`).
        let (entry, target_world, target_chunk) = {
            let world_guard = player.world.read();
            let mut st = player.state.write();
            st.profile.properties.retain(|p| p.name != "textures");
            if let Some(prop) = textures {
                st.profile.properties.push(prop);
            }
            let entry = PlayerListAddEntry {
                profile: st.profile.clone(),
                gamemode: st.gamemode,
                ping: st.ping,
                display_name: None,
            };
            (entry, world_guard.clone(), st.location.chunk_pos())
        };

        // 2. Refresh other online viewers (respecting `hidden_players` and invisible armor rules).
        let target_meta = player.current_metadata();
        for viewer in self.all_players() {
            if viewer.profile.uuid == uuid {
                continue;
            }
            let _track_guard = viewer.entity_track_lock.lock();
            if self.hidden_players.contains(&(viewer.profile.uuid, uuid)) {
                continue;
            }
            if !self.players.contains_key(&uuid) {
                return false;
            }

            let had_tab = viewer.sent_tab_players.lock().remove(&uuid);
            if had_tab {
                viewer.send(PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(vec![uuid]),
                ));
            }
            viewer.sent_tab_players.lock().insert(uuid);
            viewer.send(PlayClientbound::PlayerListItem(
                PlayerListAction::AddPlayer(vec![entry.clone()]),
            ));

            let old_eid_opt = self.untrack_player_link(&viewer, uuid, Some(&player));
            if let Some(old_eid) = old_eid_opt {
                viewer.send(PlayClientbound::DestroyEntities {
                    entity_ids: vec![old_eid],
                });
                let viewer_same_world_and_loaded = {
                    let vw = viewer.world.read();
                    let vst = viewer.state.read();
                    *vw == target_world && vst.loaded_chunks.contains(&target_chunk)
                };
                let reinserted =
                    viewer_same_world_and_loaded && Self::track_player_link(&viewer, &player);
                if reinserted {
                    self.send_player_spawn_and_equipment_locked(&viewer, &player);
                    viewer.send(PlayClientbound::EntityMetadata {
                        entity_id: player.entity_id,
                        metadata: target_meta.clone(),
                    });
                    self.send_passenger_links_for_player(&viewer, &player);
                } else if self.is_anticheat_enabled()
                    && is_within_fx_radius_sq(
                        &viewer,
                        player.last_fx.load(Ordering::Relaxed),
                        player.last_fy.load(Ordering::Relaxed),
                        player.last_fz.load(Ordering::Relaxed),
                        COMBAT_TX_EVENT_RADIUS_FX_SQ,
                    )
                {
                    viewer.try_send_tx_boundary(TxEvent::EntityDestroy(vec![old_eid.0]));
                }
            }
        }

        // 3. SkinsRestorer-style live self-refresh when alive (1.8.9–26.4+).
        if player.is_dead.load(Ordering::Acquire) || player.disconnect_flag.load(Ordering::Acquire) {
            return true;
        }

        // Close any active GUI screen, clear active item use, and return cursor item before snapshotting inventory.
        let _ = self.clear_active_item_use(&player);
        let prev_wid = player.open_window_id.swap(0, Ordering::AcqRel);
        if prev_wid != 0 {
            player.send(PlayClientbound::CloseWindow {
                window_id: prev_wid,
            });
        }
        self.set_player_open_container(&player, None);
        *player.gui_window_slots.lock() = None;
        player.gui_seq.fetch_add(1, Ordering::Release);
        self.return_cursor_item(&player);

        // Pre-build view-distance chunks before acquiring `chunk_stream_lock`.
        let (pre_world_name, pre_chunk, pre_view_distance) = {
            let w = player.world.read();
            let st = player.state.read();
            (w.clone(), st.location.chunk_pos(), st.view_distance)
        };
        let player_ver = ProtocolVersion {
            protocol: player.protocol_version,
        };
        let mut world_arc = self
            .worlds
            .get_world(&pre_world_name)
            .unwrap_or_else(|| self.default_world());
        let (mut prepared_chunks, mut deferred_chunks) = self
            .prepare_immediate_chunks_for_transition(
                &world_arc,
                pre_chunk,
                pre_view_distance,
                player_ver,
                player.compression_threshold,
            );

        {
            let _stream_guard = player.chunk_stream_lock.lock();
            if player.disconnect_flag.load(Ordering::Acquire)
                || player.is_dead.load(Ordering::Acquire)
                || !self.players.contains_key(&uuid)
            {
                return true;
            }

            let (live_world, old_chunks, loc, gamemode, view_distance, live_entry) = {
                let w = player.world.read();
                let mut st = player.state.write();
                let old: Vec<ChunkPos> = st.loaded_chunks.drain().collect();
                let live_entry = PlayerListAddEntry {
                    profile: st.profile.clone(),
                    gamemode: st.gamemode,
                    ping: st.ping,
                    display_name: None,
                };
                (
                    w.clone(),
                    old,
                    st.location,
                    st.gamemode,
                    st.view_distance,
                    live_entry,
                )
            };

            let dest_chunk = loc.chunk_pos();
            if live_world != pre_world_name
                || dest_chunk != pre_chunk
                || view_distance != pre_view_distance
            {
                world_arc = self
                    .worlds
                    .get_world(&live_world)
                    .unwrap_or_else(|| self.default_world());
                (prepared_chunks, deferred_chunks) = self.prepare_immediate_chunks_for_transition(
                    &world_arc,
                    dest_chunk,
                    view_distance,
                    player_ver,
                    player.compression_threshold,
                );
            }

            // Refresh own TabList entry BEFORE Respawn so recreated local player resolves new skin.
            {
                let _track_guard = player.entity_track_lock.lock();
                let had_self = player.sent_tab_players.lock().remove(&uuid);
                if had_self {
                    player.send(PlayClientbound::PlayerListItem(
                        PlayerListAction::RemovePlayer(vec![uuid]),
                    ));
                }
                player.sent_tab_players.lock().insert(uuid);
                player.send(PlayClientbound::PlayerListItem(
                    PlayerListAction::AddPlayer(vec![live_entry]),
                ));
            }

            player.clear_loaded_chunks_sent();
            player.teleport_seq.fetch_add(1, Ordering::Release);
            self.clear_player_chunk_stream(&player);
            if player.chunk_resync_due.lock().take().is_some() {
                let _ = self.pending_chunk_resync_count.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(1)),
                );
            }

            let target_dim = world_arc.dimension();
            let difficulty = world_arc.difficulty();
            let level_type = world_arc.level_type().to_string();

            if player.protocol_version < 735 {
                // 1.8.9–1.15.2: despawn tracked entities & unload old chunks cleanly, then emit
                // cross-dimension Respawn (e.g. Overworld -> Nether -> Overworld) to force client
                // to reconstruct EntityPlayerSP and reload skin textures.
                self.clear_viewer_tracking(&player, &live_world, true);
                for cpos in &old_chunks {
                    if let Err(true) = player.try_send(PlayClientbound::ChunkData {
                        chunk_x: cpos.x,
                        chunk_z: cpos.z,
                        ground_up_continuous: true,
                        primary_bit_mask: 0,
                        data: Vec::new(),
                    }) {
                        player.kick(ChatComponent::from_legacy_str(
                            self.config.language.tr(
                                "§c网络连接拥塞，区块同步超时。",
                                "§cNetwork congested: chunk sync timed out.",
                            ),
                        ));
                        return false;
                    }
                }
                let temp_dim = match target_dim {
                    Dimension::Overworld => Dimension::Nether,
                    Dimension::Nether | Dimension::End => Dimension::Overworld,
                };
                player.send(PlayClientbound::Respawn {
                    dimension: temp_dim,
                    difficulty,
                    gamemode,
                    level_type: level_type.clone(),
                });
                player.send(PlayClientbound::Respawn {
                    dimension: target_dim,
                    difficulty,
                    gamemode,
                    level_type,
                });
            } else {
                // 1.16–26.4+: single same-dimension Respawn rebuilds ClientLevel & LocalPlayer.
                self.clear_viewer_tracking(&player, &live_world, false);
                player.send(PlayClientbound::Respawn {
                    dimension: target_dim,
                    difficulty,
                    gamemode,
                    level_type,
                });
                if player.protocol_version >= 765 {
                    player.send(PlayClientbound::ChangeGameState {
                        reason: 13,
                        value: 0.0,
                    });
                }
            }

            // Re-read live player state right after Respawn so concurrent inventory/gamemode
            // changes (e.g., AuthPlugin unlock or lockdown) are never overwritten by stale snapshots.
            let (
                live_gamemode,
                live_abilities,
                live_health,
                live_food,
                live_food_saturation,
                live_xp_bar,
                live_xp_level,
                live_total_xp,
                live_held_slot,
                live_inv_slots,
            ) = {
                let st = player.state.read();
                (
                    st.gamemode,
                    st.abilities,
                    st.health,
                    st.food,
                    st.food_saturation,
                    st.xp_bar,
                    st.xp_level,
                    st.total_xp,
                    st.inventory.held_slot(),
                    st.inventory.slots().to_vec(),
                )
            };

            // Restore full player HUD, world info, inventory, potion effects, and metadata.
            player.send(PlayClientbound::ServerDifficulty { difficulty });
            player.send(PlayClientbound::SpawnPosition {
                location: world_arc.spawn_location().block_pos(),
            });
            if live_gamemode != gamemode {
                player.send(PlayClientbound::ChangeGameState {
                    reason: 3,
                    value: live_gamemode.as_u8() as f32,
                });
            }
            player.send(PlayClientbound::PlayerAbilities(live_abilities));
            player.send(PlayClientbound::UpdateHealth {
                health: live_health,
                food: live_food,
                food_saturation: live_food_saturation,
            });
            player.send(PlayClientbound::SetExperience {
                experience_bar: live_xp_bar,
                level: live_xp_level,
                total_experience: live_total_xp,
            });
            player.send(PlayClientbound::HeldItemChange {
                slot: live_held_slot as i8,
            });
            player.send(PlayClientbound::TimeUpdate {
                world_age: world_arc.world_age(),
                time_of_day: world_arc.time_of_day(),
            });
            player.send(PlayClientbound::WindowItems {
                window_id: 0,
                slots: live_inv_slots,
            });

            let now_tick = self.current_tick();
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

            // Re-stream immediate chunks, record only actually enqueued chunks, and queue outer chunks.
            let sent_chunks = player.send_preframed_chunk_batch(Some(dest_chunk), prepared_chunks);
            if !sent_chunks.is_empty() {
                {
                    let mut st = player.state.write();
                    for &cpos in &sent_chunks {
                        st.loaded_chunks.insert(cpos);
                    }
                }
                player.record_loaded_chunks_sent(&sent_chunks, self.anticheat.elapsed_ms());
            }
            if !deferred_chunks.is_empty() && !player.is_disconnecting() {
                self.queue_player_chunk_stream(
                    &player,
                    &live_world,
                    &world_arc,
                    deferred_chunks,
                    true,
                );
            }

            // Restore original coordinates/look with anticheat teleport + 20-tick exemption.
            self.anticheat.on_player_teleport(uuid, &live_world, loc);
            self.anticheat.exempt_player_ticks(uuid, 20);
            player.send(PlayClientbound::PlayerPositionAndLook {
                x: loc.x,
                y: loc.y,
                z: loc.z,
                yaw: loc.yaw,
                pitch: loc.pitch,
                flags: 0,
            });

            self.sync_viewer_tracking(&player);
            self.send_world_passenger_links_to(&player, &live_world);
        }

        true
    }

    /// Constructs a [`BungeeApi`] bound to this server handle.
    pub fn bungee_api(self: &Arc<Self>) -> BungeeApi {
        BungeeApi::new(Arc::clone(self) as Arc<dyn ServerHandle>)
    }

    /// Signals graceful shutdown.
    pub fn request_shutdown_signal(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Returns `true` if server shutdown has been requested.
    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown_rx.borrow()
    }
}

impl ServerHandle for ServerInner {
    fn server_version(&self) -> &str {
        MC_VERSION_1_8_9
    }

    fn config(&self) -> ServerConfig {
        self.runtime_config.read().clone()
    }

    fn language(&self) -> ServerLanguage {
        self.config.language
    }

    fn online_players(&self) -> Vec<PlayerSnapshot> {
        self.players
            .iter()
            .map(|entry| entry.value().snapshot())
            .collect()
    }

    fn online_player_count(&self) -> usize {
        self.players.len()
    }

    fn online_players_in_world(&self, world: &str) -> Vec<PlayerSnapshot> {
        self.players_in_world(world)
            .into_iter()
            .map(|p| p.snapshot())
            .collect()
    }

    fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
        self.player(uuid).map(|p| p.snapshot())
    }

    fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
        self.player_by_name(name).map(|p| p.snapshot())
    }

    fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
        let player = self
            .player(uuid)
            .ok_or_else(|| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Player {uuid} is not online")
                } else {
                    anyhow::anyhow!("玩家 {uuid} 当前不在线")
                }
            })?;
        player.send(PlayClientbound::ChatMessage {
            message,
            position: ChatPosition::Chat,
        });
        Ok(())
    }

    fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
        let player = self
            .player(uuid)
            .ok_or_else(|| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Player {uuid} is not online")
                } else {
                    anyhow::anyhow!("玩家 {uuid} 当前不在线")
                }
            })?;
        player.send(PlayClientbound::ChatMessage {
            message,
            position: ChatPosition::ActionBar,
        });
        Ok(())
    }

    fn send_title(
        &self,
        uuid: Uuid,
        title: Option<ChatComponent>,
        subtitle: Option<ChatComponent>,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> anyhow::Result<()> {
        let player = self
            .player(uuid)
            .ok_or_else(|| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Player {uuid} is not online")
                } else {
                    anyhow::anyhow!("玩家 {uuid} 当前不在线")
                }
            })?;
        if title.is_none()
            && subtitle.is_none()
            && fade_in == 0
            && stay == 0
            && fade_out == 0
        {
            player.send(PlayClientbound::Title(TitleAction::Reset));
            return Ok(());
        }
        player.send(PlayClientbound::Title(TitleAction::SetTimes {
            fade_in,
            stay,
            fade_out,
        }));
        if let Some(sub) = subtitle {
            player.send(PlayClientbound::Title(TitleAction::SetSubtitle(sub)));
        }
        if let Some(main_title) = title {
            player.send(PlayClientbound::Title(TitleAction::SetTitle(main_title)));
        }
        Ok(())
    }

    fn broadcast(&self, message: ChatComponent) {
        let plain = message.to_plain_text();
        if !plain.is_empty() {
            tracing::info!("[{}] {plain}", self.config.language.tr("聊天", "Chat"));
        }
        self.broadcast_packet(PlayClientbound::ChatMessage {
            message,
            position: ChatPosition::Chat,
        });
    }

    fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()> {
        let player = self
            .player(uuid)
            .ok_or_else(|| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Player {uuid} is not online")
                } else {
                    anyhow::anyhow!("玩家 {uuid} 当前不在线")
                }
            })?;
        player.kick(reason);
        Ok(())
    }

    fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()> {
        let player = self
            .player(uuid)
            .ok_or_else(|| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Player {uuid} is not online")
                } else {
                    anyhow::anyhow!("玩家 {uuid} 当前不在线")
                }
            })?;
        if let Some(vehicle_uuid) = self.get_vehicle(uuid) {
            let _ = self.eject_passenger(vehicle_uuid);
        }
        let world_name = player.world.read().clone();
        player.reset_fall();
        *player.last_vy.lock() = 0.0;
        let tp_guard = OutboundTeleportGuard::new(&player);
        // Arm anticheat teleport BEFORE mutating `st.location` or streaming chunks so concurrent
        // `Player`/`PlayerLook` packets cannot feed `old_loc -> location` into `Fly`/`Speed`.
        self.anticheat
            .on_player_teleport(uuid, &world_name, location);
        let (old_chunk, old_fx_pos, tp_seq) = {
            let mut st = player.state.write();
            let old_chunk = st.location.chunk_pos();
            let old_fx_pos = (
                player.last_fx.load(Ordering::Relaxed),
                player.last_fy.load(Ordering::Relaxed),
                player.last_fz.load(Ordering::Relaxed),
            );
            st.location = location;
            player.update_last_fixed_pos(location);
            let tp_seq = player
                .teleport_seq
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
            (old_chunk, old_fx_pos, tp_seq)
        };
        // Immediately sync movement anchor before streaming chunks so a concurrent tick flush
        // cannot emit stale pre-teleport coordinates while chunks are loading.
        let old_synced_fx_pos = player.mark_movement_synced_returning_prev(&world_name, location);
        if old_chunk != location.chunk_pos() {
            crate::play::handler::sync_chunks_around_current_state_ext(self, &player, true, true);
        } else {
            self.sync_viewer_tracking(&player);
        }
        if player.teleport_seq.load(Ordering::Acquire) != tp_seq {
            return Ok(());
        }
        // Refresh teleport grace right before sending PlayerPositionAndLook so chunk loading
        // duration does not drain the grace window.
        self.anticheat
            .on_player_teleport(uuid, &world_name, location);
        if let Some(passenger_uuid) = self.get_passenger(uuid) {
            if let Some(passenger) = self.player(passenger_uuid) {
                passenger.reset_fall();
                let (old_p_chunk, old_p_fx_pos, synced) = {
                    let mut pst = passenger.state.write();
                    let old_chunk = pst.location.chunk_pos();
                    let old_fx_pos = (
                        passenger.last_fx.load(Ordering::Relaxed),
                        passenger.last_fy.load(Ordering::Relaxed),
                        passenger.last_fz.load(Ordering::Relaxed),
                    );
                    pst.location = Location::new(
                        location.x,
                        location.y + 1.5,
                        location.z,
                        pst.location.yaw,
                        pst.location.pitch,
                        false,
                    );
                    passenger.update_last_fixed_pos(pst.location);
                    passenger.teleport_seq.fetch_add(1, Ordering::Release);
                    (old_chunk, old_fx_pos, pst.location)
                };
                self.anticheat.sync_passenger_position(
                    passenger_uuid,
                    &world_name,
                    synced,
                    self.anticheat.elapsed_ms(),
                );
                if old_p_chunk != synced.chunk_pos() {
                    crate::play::handler::sync_chunks_around_current_state(self, &passenger);
                    self.sync_player_visibility_for_target_inner(
                        &passenger,
                        false,
                        &[old_p_fx_pos],
                    );
                }
            }
        }

        if player.teleport_seq.load(Ordering::Acquire) != tp_seq {
            return Ok(());
        }
        player.send(PlayClientbound::PlayerPositionAndLook {
            x: location.x,
            y: location.y,
            z: location.z,
            yaw: location.yaw,
            pitch: location.pitch,
            flags: 0,
        });
        drop(tp_guard);
        player.mark_movement_synced(&world_name, location);

        // Update viewer tracking and emit `EntityTeleport` + `EntityHeadLook` ONLY to viewers
        // who were already tracking `player` before the teleport and remain in tracking range
        // (`VisAction::KeepTracked`). Newly-tracking viewers receive `SpawnPlayer` +
        // `EntityHeadLook` at the destination directly without a duplicate `EntityTeleport`, and
        // out-of-range viewers receive `DestroyEntities` (or nothing).
        // Pass both the pre-teleport `last_fx/fy/fz` and the pre-teleport synced anchor so any
        // viewer who was within 16 blocks BEFORE the teleport (even if destination is > 16 blocks)
        // still receives the combat-scoped `EntityPosBatch`/`EntityDestroy` transaction boundary.
        let mut prev_fx_buf = [old_fx_pos, old_fx_pos];
        let prev_fx_len = if let Some(synced_prev) = old_synced_fx_pos {
            if synced_prev != old_fx_pos {
                prev_fx_buf[1] = synced_prev;
                2
            } else {
                1
            }
        } else {
            1
        };
        self.sync_player_visibility_for_target_inner(&player, true, &prev_fx_buf[..prev_fx_len]);
        Ok(())
    }

    fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()> {
        let player = self
            .player(uuid)
            .ok_or_else(|| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Player {uuid} is not online")
                } else {
                    anyhow::anyhow!("玩家 {uuid} 当前不在线")
                }
            })?;
        let abilities = PlayerAbilities::from_gamemode(gamemode);
        let prev_gamemode = {
            let mut st = player.state.write();
            let prev = st.gamemode;
            st.gamemode = gamemode;
            st.abilities = abilities;
            prev
        };
        player
            .is_spectator
            .store(gamemode == GameMode::Spectator, Ordering::Release);
        if gamemode != GameMode::Survival {
            player.is_digging.store(false, Ordering::Relaxed);
        }
        if matches!(gamemode, GameMode::Creative | GameMode::Spectator)
            || matches!(prev_gamemode, GameMode::Creative | GameMode::Spectator)
        {
            player.reset_fall();
        }
        if matches!(gamemode, GameMode::Spectator | GameMode::Creative) {
            let _ = self.clear_active_item_use(&player);
        }
        if gamemode == GameMode::Spectator {
            let prev_wid = player.open_window_id.swap(0, Ordering::AcqRel);
            if prev_wid != 0 {
                player.send(PlayClientbound::CloseWindow {
                    window_id: prev_wid,
                });
            }
            self.set_player_open_container(&player, None);
            *player.gui_window_slots.lock() = None;
            player.gui_seq.fetch_add(1, Ordering::Release);
            self.return_cursor_item(&player);
        }
        self.anticheat
            .set_player_flight(uuid, abilities.allow_flying, abilities.flying);
        self.anticheat.on_player_gamemode_change(uuid, gamemode);
        player.send(PlayClientbound::ChangeGameState {
            reason: 3,
            value: gamemode.as_u8() as f32,
        });
        player.send(PlayClientbound::PlayerAbilities(abilities));
        if prev_gamemode == GameMode::Spectator
            && gamemode != GameMode::Spectator
            && self.is_anticheat_enabled()
        {
            let tracked_uuids: Vec<(Uuid, EntityId)> = {
                let tracked = player.tracked_players.lock();
                tracked.iter().map(|(&u, &eid)| (u, eid)).collect()
            };
            if !tracked_uuids.is_empty() {
                let mut updates =
                    Vec::with_capacity(tracked_uuids.len().min(MAX_COMBAT_ENTITY_UPDATES_PER_TICK));
                for (u, eid) in tracked_uuids {
                    if updates.len() >= MAX_COMBAT_ENTITY_UPDATES_PER_TICK {
                        break;
                    }
                    if let Some(other) = self.player(u) {
                        let fx = other.last_fx.load(Ordering::Relaxed);
                        let fy = other.last_fy.load(Ordering::Relaxed);
                        let fz = other.last_fz.load(Ordering::Relaxed);
                        if !is_within_fx_radius_sq(&player, fx, fy, fz, COMBAT_TX_EVENT_RADIUS_FX_SQ)
                        {
                            continue;
                        }
                        updates.push(EntityPosUpdate {
                            entity_id: eid.0,
                            fx,
                            fy,
                            fz,
                            is_teleport: true,
                        });
                    }
                }
                if !updates.is_empty() {
                    player.try_send_tx_boundary(TxEvent::EntityPosBatch(updates));
                }
            }
        }
        self.broadcast_packet(PlayClientbound::PlayerListItem(
            PlayerListAction::UpdateGamemode(vec![(uuid, gamemode)]),
        ));
        Ok(())
    }

    fn send_plugin_message(&self, uuid: Uuid, channel: &str, data: &[u8]) -> anyhow::Result<()> {
        let player = self
            .player(uuid)
            .ok_or_else(|| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Player {uuid} is not online")
                } else {
                    anyhow::anyhow!("玩家 {uuid} 当前不在线")
                }
            })?;
        player.send(PlayClientbound::PluginMessage {
            channel: channel.to_string(),
            data: data.to_vec(),
        });
        Ok(())
    }

    fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState> {
        Ok(self.default_world().get_block(pos))
    }

    fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()> {
        if !(0..256).contains(&pos.y) {
            if self.config.language.is_en() {
                anyhow::bail!("Block Y coordinate {} is out of valid range (0..256)", pos.y);
            }
            anyhow::bail!("方块 Y 坐标 {} 超出合法范围 (0..256)", pos.y);
        }
        let _ = self.set_block_in(&self.default_world_name, pos, state);
        Ok(())
    }

    fn world_time(&self) -> i64 {
        self.default_world().time_of_day()
    }

    fn set_world_time(&self, time: i64) {
        let _ = self.set_world_time_in(&self.default_world_name, time);
    }

    fn tps(&self) -> f64 {
        *self.tps.read()
    }

    fn save_world(&self) -> anyhow::Result<()> {
        if !self.persist_disk {
            return Ok(());
        }
        self.worlds
            .save_all()
            .map(|_| ())
            .map_err(anyhow::Error::from)
    }

    fn request_shutdown(&self) {
        self.request_shutdown_signal();
    }

    fn loaded_plugins(&self) -> Vec<PluginMetadata> {
        self.loaded_plugins_cache.clone()
    }

    fn send_console_message(&self, message: ChatComponent) {
        tracing::info!(
            "[{}] {}",
            self.config.language.tr("控制台", "Console"),
            message.to_plain_text()
        );
    }

    // ---- Multi-world APIs ----

    fn world_names(&self) -> Vec<String> {
        self.worlds.world_names()
    }

    fn player_world(&self, uuid: Uuid) -> Option<String> {
        self.player(uuid).map(|p| p.world.read().clone())
    }

    fn load_world(&self, name: &str, dir: &Path, generator: &str) -> anyhow::Result<()> {
        if self.worlds.get_world(name).is_some() {
            return Ok(());
        }
        let gen = build_world_generator(
            generator,
            self.config.world.seed,
            self.config.world.generate_structures,
        );
        if self.persist_disk {
            let _ = self.worlds.get_or_load_anvil_world(
                name,
                dir,
                gen,
                self.config.world.difficulty,
                Dimension::Overworld,
            );
        } else {
            let storage = if dir.exists() {
                Some(AnvilStorage::new(dir))
            } else {
                None
            };
            let world = Arc::new(World::new(
                name,
                gen,
                storage,
                self.config.world.difficulty,
                Dimension::Overworld,
            ));
            self.worlds.register_world(name, world);
        }
        Ok(())
    }

    fn load_world_readonly(&self, name: &str, dir: &Path, generator: &str) -> anyhow::Result<()> {
        if self.worlds.get_world(name).is_some() {
            return Ok(());
        }
        let gen = build_world_generator(
            generator,
            self.config.world.seed,
            self.config.world.generate_structures,
        );
        if self.persist_disk && dir.is_dir() {
            let _ = self.worlds.get_or_load_anvil_world_readonly(
                name,
                dir,
                gen,
                self.config.world.difficulty,
                Dimension::Overworld,
            );
        } else {
            let storage = if dir.exists() {
                Some(AnvilStorage::new(dir))
            } else {
                None
            };
            let world = Arc::new(World::new_readonly(
                name,
                gen,
                storage,
                self.config.world.difficulty,
                Dimension::Overworld,
            ));
            self.worlds.register_world(name, world);
        }
        Ok(())
    }

    fn unload_world(&self, name: &str) -> bool {
        if name == self.default_world_name {
            return false;
        }
        // Pre-flush dirty chunks before acquiring the global `world_index_lock` so
        // writable disk-backed worlds do not stall server-wide logins/transfers on I/O.
        if let Some(world) = self.worlds.get_world(name) {
            if !world.is_read_only() && world.has_storage() && self.world_player_count(name) == 0 {
                let _ = world.save_all_dirty();
            }
        }
        let _idx_guard = self.world_index_lock.lock();
        if self.world_player_count(name) > 0 || self.worlds.get_world(name).is_none() {
            return false;
        }
        if !self.worlds.unload_world(name).unwrap_or(false) {
            return false;
        }
        self.world_players
            .remove_if(name, |_, b| b.read().is_empty());
        self.chunk_wire_cache.invalidate_world(name);
        // Clean up all world-scoped entities and containers under `_idx_guard` so a
        // concurrently reloaded same-name world cannot have its freshly spawned entities wiped.
        self.npcs.retain(|_, v| v.spec.world != name);
        self.holograms.retain(|_, v| v.world != name);
        self.dropped_items.retain(|_, v| v.world != name);
        self.dropped_items_by_world.remove(name);
        self.mobs.retain(|eid, v| {
            if v.world == name {
                self.mob_prev_locations.remove(eid);
                false
            } else {
                true
            }
        });
        self.objects.retain(|_, v| v.world != name);
        self.arrows.retain(|_, v| v.world != name);
        self.world_chests.retain(|(w, _), _| w != name);
        self.open_chest_viewers.retain(|(w, _), _| w != name);
        true
    }

    fn transfer_player_world(&self, uuid: Uuid, world_name: &str, location: Location) -> bool {
        self.transfer_player_world_internal(uuid, world_name, location, false)
    }

    fn get_block_in(&self, world: &str, pos: BlockPos) -> BlockState {
        self.worlds
            .get_world(world)
            .map(|w| w.get_block(pos))
            .unwrap_or(BlockState::AIR)
    }

    fn set_block_in(&self, world: &str, pos: BlockPos, state: BlockState) -> bool {
        if !(0..256).contains(&pos.y) {
            return false;
        }
        let Some(w) = self.worlds.get_world(world) else {
            return false;
        };
        if !state.is_air() && !a05777mc_world::block::is_liquid(state.block_id()) {
            self.anticheat.record_recent_block_places(world, &[pos]);
        }
        let prev = w.set_block(pos, state);
        if should_record_block_break(prev, state) {
            self.anticheat
                .record_recent_block_breaks(world, &[(pos, prev)]);
        }
        self.evict_replaced_chest(world, pos, prev, state);
        let cpos = pos.chunk_pos();
        let pkt = PlayClientbound::BlockChange {
            location: pos,
            block_state: state,
        };
        for viewer in self.players_in_world(world) {
            if viewer.state.read().loaded_chunks.contains(&cpos) {
                viewer.send(pkt.clone());
            }
        }
        true
    }

    fn set_blocks_batch(&self, world: &str, blocks: &[(BlockPos, BlockState)]) -> usize {
        let Some(w) = self.worlds.get_world(world) else {
            return 0;
        };
        let placed_positions: Vec<BlockPos> = blocks
            .iter()
            .filter_map(|&(pos, state)| {
                ((0..256).contains(&pos.y)
                    && !state.is_air()
                    && !a05777mc_world::block::is_liquid(state.block_id()))
                .then_some(pos)
            })
            .collect();
        if !placed_positions.is_empty() {
            self.anticheat
                .record_recent_block_places(world, &placed_positions);
        }
        let applied = w.set_blocks_batch_with_prev(blocks);
        let mut by_chunk: HashMap<ChunkPos, Vec<BlockChangeRecord>> = HashMap::new();
        let mut broken_for_ac: Vec<(BlockPos, BlockState)> = Vec::new();
        let count = applied.len();
        for (pos, prev, state) in applied {
            if should_record_block_break(prev, state) {
                broken_for_ac.push((pos, prev));
            }
            self.evict_replaced_chest(world, pos, prev, state);
            let cpos = pos.chunk_pos();
            let local_x = pos.x.rem_euclid(16) as u8;
            let local_z = pos.z.rem_euclid(16) as u8;
            by_chunk
                .entry(cpos)
                .or_default()
                .push(BlockChangeRecord::new(local_x, pos.y as u8, local_z, state));
        }
        if !broken_for_ac.is_empty() {
            self.anticheat
                .record_recent_block_breaks(world, &broken_for_ac);
        }
        if !by_chunk.is_empty() {
            let players = self.players_in_world(world);
            for (cpos, records) in by_chunk {
                let has_block_entity = records.iter().any(|rec| {
                    matches!(
                        rec.block_state.block_id(),
                        26 | 54 | 63 | 68 | 130 | 144 | 146 | 176 | 177
                    )
                });
                if has_block_entity || records.len() == 1 {
                    for rec in records {
                        let location = BlockPos::new(
                            cpos.x * 16 + i32::from(rec.local_x()),
                            i32::from(rec.y),
                            cpos.z * 16 + i32::from(rec.local_z()),
                        );
                        let pkt = PlayClientbound::BlockChange {
                            location,
                            block_state: rec.block_state,
                        };
                        for viewer in &players {
                            if viewer.state.read().loaded_chunks.contains(&cpos) {
                                viewer.send(pkt.clone());
                            }
                        }
                    }
                } else {
                    let pkt = PlayClientbound::MultiBlockChange {
                        chunk_x: cpos.x,
                        chunk_z: cpos.z,
                        records,
                    };
                    for viewer in &players {
                        if viewer.state.read().loaded_chunks.contains(&cpos) {
                            viewer.send(pkt.clone());
                        }
                    }
                }
            }
        }
        count
    }

    // ---- Inventory & Chest GUI APIs ----

    fn set_player_slot(&self, uuid: Uuid, slot: usize, item: Slot) -> bool {
        let Some(player) = self.player(uuid) else {
            return false;
        };
        if slot == 45 {
            let _ = self.clear_active_item_use(&player);
            return false;
        }
        if slot >= 45 {
            return false;
        }
        let item = item.filter(|s| !s.is_empty());
        let (eq_slot, is_held) = {
            let mut st = player.state.write();
            let held = slot == HOTBAR_START + (st.inventory.held_slot() as usize);
            st.inventory.set_slot(slot, item.clone());
            let eq = match slot {
                8 => Some(1i16),
                7 => Some(2i16),
                6 => Some(3i16),
                5 => Some(4i16),
                _ if held => Some(0i16),
                _ => None,
            };
            (eq, held)
        };
        if is_held {
            let _ = self.clear_active_item_use(&player);
        }
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: slot as i16,
            item: item.clone(),
        });
        if let Some(eq) = eq_slot {
            if eq == 0 || !player.invisible.load(Ordering::Relaxed) {
                let world = player.world.read().clone();
                self.broadcast_world_except(
                    &world,
                    uuid,
                    PlayClientbound::EntityEquipment {
                        entity_id: player.entity_id,
                        slot: eq,
                        item,
                    },
                );
            }
        }
        true
    }

    fn get_player_slot(&self, uuid: Uuid, slot: usize) -> Slot {
        let player = self.player(uuid)?;
        let st = player.state.read();
        st.inventory.get_slot(slot).clone()
    }

    fn get_player_inventory(&self, uuid: Uuid) -> Vec<Slot> {
        let Some(player) = self.player(uuid) else {
            return Vec::new();
        };
        let slots = player.state.read().inventory.slots().to_vec();
        slots
    }

    fn clear_inventory(&self, uuid: Uuid) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        let _ = self.clear_active_item_use(&player);
        *player.cursor_item.lock() = None;
        let (slots, had_armor) = {
            let mut st = player.state.write();
            let had_armor = [
                (1i16, st.inventory.get_slot(8).is_some()),
                (2i16, st.inventory.get_slot(7).is_some()),
                (3i16, st.inventory.get_slot(6).is_some()),
                (4i16, st.inventory.get_slot(5).is_some()),
            ];
            for idx in 0..45 {
                st.inventory.set_slot(idx, None);
            }
            (st.inventory.slots().to_vec(), had_armor)
        };
        player.send(PlayClientbound::WindowItems {
            window_id: 0,
            slots,
        });
        player.send(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item: None,
        });
        let world = player.world.read().clone();
        self.broadcast_world_except(
            &world,
            uuid,
            PlayClientbound::EntityEquipment {
                entity_id: player.entity_id,
                slot: 0,
                item: None,
            },
        );
        if !player.invisible.load(Ordering::Relaxed) {
            for (eq_slot, was_set) in had_armor {
                if was_set {
                    self.broadcast_world_except(
                        &world,
                        uuid,
                        PlayClientbound::EntityEquipment {
                            entity_id: player.entity_id,
                            slot: eq_slot,
                            item: None,
                        },
                    );
                }
            }
        }
    }

    fn give_item(&self, uuid: Uuid, item: ItemStack) -> bool {
        let Some(player) = self.player(uuid) else {
            return false;
        };
        let Some((slot_updates, held_update)) = ({
            let mut st = player.state.write();
            st.inventory.give_item_all_or_nothing_slots(item).map(|changed| {
                let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                let updates: Vec<(usize, Slot)> = changed
                    .iter()
                    .map(|&idx| (idx, st.inventory.get_slot(idx).clone()))
                    .collect();
                let held = changed
                    .contains(&held_idx)
                    .then(|| st.inventory.get_slot(held_idx).clone());
                (updates, held)
            })
        }) else {
            return false;
        };
        self.sync_player_slot_updates(&player, slot_updates, held_update);
        true
    }

    fn get_player_cursor_item(&self, uuid: Uuid) -> Option<ItemStack> {
        self.player(uuid).and_then(|p| p.cursor_item.lock().clone())
    }

    fn take_matching_slot(
        &self,
        uuid: Uuid,
        slot: usize,
        item_id: i16,
        damage: i16,
        max_count: i8,
    ) -> Option<ItemStack> {
        if max_count <= 0 || slot >= 45 {
            return None;
        }
        let player = self.player(uuid)?;
        let (taken, remaining, eq_slot) = {
            let mut st = player.state.write();
            let mut stack = st.inventory.get_slot(slot).clone()?;
            if stack.is_empty() || stack.item_id != item_id || stack.damage != damage {
                return None;
            }
            let take = stack.count.min(max_count);
            let mut taken = stack.clone();
            taken.count = take;
            let remaining = if stack.count <= take {
                None
            } else {
                stack.count -= take;
                Some(stack)
            };
            st.inventory.set_slot(slot, remaining.clone());
            let held = slot == HOTBAR_START + (st.inventory.held_slot() as usize);
            let eq = match slot {
                8 => Some(1i16),
                7 => Some(2i16),
                6 => Some(3i16),
                5 => Some(4i16),
                _ if held => Some(0i16),
                _ => None,
            };
            (taken, remaining, eq)
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: slot as i16,
            item: remaining.clone(),
        });
        if let Some(eq) = eq_slot {
            if eq == 0 || !player.invisible.load(Ordering::Relaxed) {
                let world = player.world.read().clone();
                self.broadcast_world_except(
                    &world,
                    uuid,
                    PlayClientbound::EntityEquipment {
                        entity_id: player.entity_id,
                        slot: eq,
                        item: remaining,
                    },
                );
            }
        }
        Some(taken)
    }

    fn consume_one_from_slot_if(
        &self,
        uuid: Uuid,
        slot: usize,
        expected_item_id: i16,
        expected_damage: Option<i16>,
    ) -> Option<ItemStack> {
        if slot >= 45 {
            return None;
        }
        let player = self.player(uuid)?;
        let (single, remaining, eq_slot) = {
            let mut st = player.state.write();
            let mut stack = st.inventory.get_slot(slot).clone()?;
            if stack.is_empty() || stack.item_id != expected_item_id {
                return None;
            }
            if let Some(dmg) = expected_damage {
                if stack.damage != dmg {
                    return None;
                }
            }
            let mut single = stack.clone();
            single.count = 1;
            let remaining = if stack.count <= 1 {
                None
            } else {
                stack.count -= 1;
                Some(stack)
            };
            st.inventory.set_slot(slot, remaining.clone());
            let held = slot == HOTBAR_START + (st.inventory.held_slot() as usize);
            let eq = match slot {
                8 => Some(1i16),
                7 => Some(2i16),
                6 => Some(3i16),
                5 => Some(4i16),
                _ if held => Some(0i16),
                _ => None,
            };
            (single, remaining, eq)
        };
        player.send(PlayClientbound::SetSlot {
            window_id: 0,
            slot: slot as i16,
            item: remaining.clone(),
        });
        if let Some(eq) = eq_slot {
            if eq == 0 || !player.invisible.load(Ordering::Relaxed) {
                let world = player.world.read().clone();
                self.broadcast_world_except(
                    &world,
                    uuid,
                    PlayClientbound::EntityEquipment {
                        entity_id: player.entity_id,
                        slot: eq,
                        item: remaining,
                    },
                );
            }
        }
        Some(single)
    }

    fn convert_one_item_in_slot(
        &self,
        uuid: Uuid,
        slot: usize,
        expected_item_id: i16,
        replacement: ItemStack,
    ) -> bool {
        if slot >= 45 || replacement.is_empty() {
            return false;
        }
        let Some(player) = self.player(uuid) else {
            return false;
        };
        let Some((slot_updates, equip_updates)) = ({
            let mut st = player.state.write();
            let Some(original) = st.inventory.get_slot(slot).clone() else {
                return false;
            };
            if original.is_empty() || original.item_id != expected_item_id {
                return false;
            }
            let changed_opt = if original.count <= 1
                && (9..45).contains(&slot)
                && replacement.count <= replacement.max_stack_size()
            {
                // Replace single-item stack in-place (vanilla bucket/potion conversion keeps
                // the converted item in the active slot rather than jumping to slot 36).
                st.inventory.set_slot(slot, Some(replacement));
                Some(vec![slot])
            } else {
                let updated = if original.count <= 1 {
                    None
                } else {
                    let mut dec = original.clone();
                    dec.count -= 1;
                    Some(dec)
                };
                st.inventory.set_slot(slot, updated);
                match st.inventory.give_item_all_or_nothing_slots(replacement) {
                    None => {
                        st.inventory.set_slot(slot, Some(original));
                        None
                    }
                    Some(mut changed) => {
                        if !changed.contains(&slot) {
                            changed.push(slot);
                        }
                        Some(changed)
                    }
                }
            };
            changed_opt.map(|changed| {
                let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                let mut updates = Vec::with_capacity(changed.len());
                let mut equip = Vec::new();
                for idx in changed {
                    let val = st.inventory.get_slot(idx).clone();
                    updates.push((idx, val.clone()));
                    let eq = match idx {
                        8 => Some(1i16),
                        7 => Some(2i16),
                        6 => Some(3i16),
                        5 => Some(4i16),
                        _ if idx == held_idx => Some(0i16),
                        _ => None,
                    };
                    if let Some(eq_id) = eq {
                        equip.push((eq_id, val));
                    }
                }
                (updates, equip)
            })
        }) else {
            return false;
        };

        for (slot_idx, slot_item) in slot_updates {
            player.send(PlayClientbound::SetSlot {
                window_id: 0,
                slot: slot_idx as i16,
                item: slot_item,
            });
        }
        if !equip_updates.is_empty() {
            let is_invisible = player.invisible.load(Ordering::Relaxed);
            let world = player.world.read().clone();
            for (eq_slot, eq_item) in equip_updates {
                if eq_slot != 0 && is_invisible {
                    continue;
                }
                self.broadcast_world_except(
                    &world,
                    uuid,
                    PlayClientbound::EntityEquipment {
                        entity_id: player.entity_id,
                        slot: eq_slot,
                        item: eq_item,
                    },
                );
            }
        }
        true
    }

    fn consume_items_atomic(&self, uuid: Uuid, item_id: i16, amount: u32) -> bool {
        if amount == 0 {
            return true;
        }
        let Some(player) = self.player(uuid) else {
            return false;
        };
        let Some((slot_updates, held_update)) = ({
            let mut st = player.state.write();
            let available: u32 = (9..45)
                .filter_map(|idx| st.inventory.get_slot(idx).as_ref())
                .filter(|item| !item.is_empty() && item.item_id == item_id)
                .map(|item| u32::try_from(item.count).unwrap_or(0))
                .sum();
            if available < amount {
                return false;
            }
            let mut remaining = amount;
            let mut changed = Vec::new();
            for slot_idx in 9..45 {
                if remaining == 0 {
                    break;
                }
                if let Some(mut item) = st.inventory.get_slot(slot_idx).clone() {
                    if !item.is_empty() && item.item_id == item_id {
                        let count = u32::try_from(item.count).unwrap_or(0);
                        if count <= remaining {
                            remaining -= count;
                            st.inventory.set_slot(slot_idx, None);
                        } else {
                            item.count = (count - remaining) as i8;
                            remaining = 0;
                            st.inventory.set_slot(slot_idx, Some(item));
                        }
                        changed.push(slot_idx);
                    }
                }
            }
            let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
            let updates: Vec<(usize, Slot)> = changed
                .iter()
                .map(|&idx| (idx, st.inventory.get_slot(idx).clone()))
                .collect();
            let held = changed
                .contains(&held_idx)
                .then(|| st.inventory.get_slot(held_idx).clone());
            Some((updates, held))
        }) else {
            return false;
        };
        self.sync_player_slot_updates(&player, slot_updates, held_update);
        true
    }

    fn give_item_preferring_slot(
        &self,
        uuid: Uuid,
        preferred_slot: usize,
        mut item: ItemStack,
    ) -> Result<(), ItemStack> {
        if item.is_empty() {
            return Ok(());
        }
        let Some(player) = self.player(uuid) else {
            return Err(item);
        };
        let (slot_updates, held_update, remainder) = {
            let mut st = player.state.write();
            let max_stack = item.max_stack_size().max(1);
            let mut changed: Vec<usize> = Vec::new();
            let mut record_change = |idx: usize| {
                if !changed.contains(&idx) {
                    changed.push(idx);
                }
            };

            if (9..45).contains(&preferred_slot) {
                match st.inventory.get_slot(preferred_slot).clone() {
                    None => {
                        let put = item.count.min(max_stack);
                        let mut placed = item.clone();
                        placed.count = put;
                        st.inventory.set_slot(preferred_slot, Some(placed));
                        item.count -= put;
                        record_change(preferred_slot);
                    }
                    Some(mut existing)
                        if existing.can_stack_with(&item) && existing.count < max_stack =>
                    {
                        let add = item.count.min(max_stack - existing.count);
                        existing.count += add;
                        st.inventory.set_slot(preferred_slot, Some(existing));
                        item.count -= add;
                        record_change(preferred_slot);
                    }
                    _ => {}
                }
            }

            // Stack onto existing partial stacks (hotbar 36..45, then main 9..36).
            if item.count > 0 {
                for idx in (36..45).chain(9..36) {
                    if item.count <= 0 {
                        break;
                    }
                    if let Some(mut existing) = st.inventory.get_slot(idx).clone() {
                        if existing.can_stack_with(&item) && existing.count < max_stack {
                            let add = item.count.min(max_stack - existing.count);
                            existing.count += add;
                            st.inventory.set_slot(idx, Some(existing));
                            item.count -= add;
                            record_change(idx);
                        }
                    }
                }
            }

            // Place remainder into empty slots (hotbar 36..45, then main 9..36).
            if item.count > 0 {
                for idx in (36..45).chain(9..36) {
                    if item.count <= 0 {
                        break;
                    }
                    if st.inventory.get_slot(idx).is_none() {
                        let put = item.count.min(max_stack);
                        let mut placed = item.clone();
                        placed.count = put;
                        st.inventory.set_slot(idx, Some(placed));
                        item.count -= put;
                        record_change(idx);
                    }
                }
            }

            let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
            let updates: Vec<(usize, Slot)> = changed
                .iter()
                .map(|&idx| (idx, st.inventory.get_slot(idx).clone()))
                .collect();
            let held = changed
                .contains(&held_idx)
                .then(|| st.inventory.get_slot(held_idx).clone());
            let rem = if item.count > 0 { Some(item) } else { None };
            (updates, held, rem)
        };
        if !slot_updates.is_empty() {
            self.sync_player_slot_updates(&player, slot_updates, held_update);
        }
        match remainder {
            None => Ok(()),
            Some(rem) => Err(rem),
        }
    }

    fn open_chest_gui(
        &self,
        uuid: Uuid,
        window_id: u8,
        title: ChatComponent,
        rows: u8,
        items: Vec<(usize, ItemStack)>,
    ) -> bool {
        self.open_chest_gui_with_container(uuid, window_id, title, rows, items, None)
    }

    fn update_chest_gui(
        &self,
        uuid: Uuid,
        window_id: u8,
        rows: u8,
        items: Vec<(usize, ItemStack)>,
    ) -> bool {
        if window_id == 0 {
            return false;
        }
        let Some(player) = self.player(uuid) else {
            return false;
        };
        if player.open_window_id.load(Ordering::Acquire) != window_id {
            return false;
        }
        let rows = rows.clamp(1, 6);
        let slot_count = rows * 9;
        let mut slots = vec![None; slot_count as usize];
        for (idx, item) in items {
            if idx < slots.len() {
                slots[idx] = Some(item);
            }
        }
        *player.gui_window_slots.lock() = Some((window_id, slots.clone()));
        player.send(PlayClientbound::WindowItems { window_id, slots });
        true
    }

    fn close_window(&self, uuid: Uuid, window_id: u8) {
        if let Some(player) = self.player(uuid) {
            let _ = self.clear_active_item_use(&player);
            let cur = player.open_window_id.load(Ordering::Acquire);
            if window_id == 0 || cur == window_id {
                player.open_window_id.store(0, Ordering::Release);
                self.set_player_open_container(&player, None);
                *player.gui_window_slots.lock() = None;
                player.gui_seq.fetch_add(1, Ordering::Release);
            }
            let had_cursor = player.cursor_item.lock().is_some();
            self.return_cursor_item(&player);
            if window_id == 0 {
                if cur != 0 {
                    player.send(PlayClientbound::CloseWindow { window_id: cur });
                } else if had_cursor {
                    player.send(PlayClientbound::CloseWindow { window_id: 0 });
                }
            } else {
                player.send(PlayClientbound::CloseWindow { window_id });
            }
        }
    }

    // ---- Combat, Health, Effects, Audio/FX ----

    fn set_health(&self, uuid: Uuid, health: f32, food: i32) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        let clamped_health = if health.is_finite() {
            health.clamp(0.0, 20.0)
        } else {
            20.0
        };
        let clamped_food = food.clamp(0, 20);
        let sat = {
            let mut st = player.state.write();
            st.health = clamped_health;
            st.food = clamped_food;
            st.food_saturation
        };
        let is_now_dead = clamped_health <= 0.0;
        if !player.death_in_progress.load(Ordering::Acquire) {
            player.is_dead.store(is_now_dead, Ordering::Release);
            player
                .awaiting_client_respawn
                .store(is_now_dead, Ordering::Release);
        }
        player.send(PlayClientbound::UpdateHealth {
            health: clamped_health,
            food: clamped_food,
            food_saturation: sat,
        });
        let world_name = player.world.read().clone();
        self.broadcast_world_except(
            &world_name,
            uuid,
            PlayClientbound::EntityMetadata {
                entity_id: player.entity_id,
                metadata: player.current_metadata(),
            },
        );
    }

    fn get_player_absorption(&self, uuid: Uuid) -> f32 {
        self.player(uuid)
            .map(|p| *p.absorption.lock())
            .unwrap_or(0.0)
    }

    fn damage_player(&self, uuid: Uuid, amount: f32, attacker: Option<Uuid>, cause: DamageCause) {
        let _ = self.damage_player_checked(uuid, amount, attacker, cause);
    }

    fn apply_velocity(&self, uuid: Uuid, vx: f64, vy: f64, vz: f64) {
        self.apply_velocity_with_grace(uuid, vx, vy, vz, 0);
    }

    fn set_invisible(&self, uuid: Uuid, invisible: bool) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        player.invisible.store(invisible, Ordering::Relaxed);
        let metadata = player.current_metadata();
        let armor: [(i16, Slot); 4] = {
            let st = player.state.read();
            if invisible {
                [(1, None), (2, None), (3, None), (4, None)]
            } else {
                [
                    (1, st.inventory.get_slot(8).clone()),
                    (2, st.inventory.get_slot(7).clone()),
                    (3, st.inventory.get_slot(6).clone()),
                    (4, st.inventory.get_slot(5).clone()),
                ]
            }
        };
        let world_name = player.world.read().clone();
        self.broadcast_world(
            &world_name,
            PlayClientbound::EntityMetadata {
                entity_id: player.entity_id,
                metadata,
            },
        );
        for (eq_slot, item) in armor {
            self.broadcast_world_except(
                &world_name,
                uuid,
                PlayClientbound::EntityEquipment {
                    entity_id: player.entity_id,
                    slot: eq_slot,
                    item,
                },
            );
        }
    }

    fn set_player_hidden(&self, viewer: Uuid, target: Uuid, hidden: bool) -> bool {
        if viewer == target {
            return false;
        }
        if hidden {
            self.hidden_players.insert((viewer, target));
            if let Some(viewer_player) = self.player(viewer) {
                let target_player = self.player(target);
                let _track_guard = viewer_player.entity_track_lock.lock();
                if let Some(eid) =
                    self.untrack_player_link(&viewer_player, target, target_player.as_deref())
                {
                    viewer_player.send(PlayClientbound::DestroyEntities {
                        entity_ids: vec![eid],
                    });
                    if self.is_anticheat_enabled() {
                        let nearby = target_player.as_ref().is_none_or(|tp| {
                            is_within_fx_radius_sq(
                                &viewer_player,
                                tp.last_fx.load(Ordering::Relaxed),
                                tp.last_fy.load(Ordering::Relaxed),
                                tp.last_fz.load(Ordering::Relaxed),
                                COMBAT_TX_EVENT_RADIUS_FX_SQ,
                            )
                        });
                        if nearby {
                            viewer_player
                                .try_send_tx_boundary(TxEvent::EntityDestroy(vec![eid.0]));
                        }
                    }
                }
            }
        } else if self.hidden_players.remove(&(viewer, target)).is_some() {
            if let (Some(viewer_player), Some(target_player)) =
                (self.player(viewer), self.player(target))
            {
                let _track_guard = viewer_player.entity_track_lock.lock();
                let viewer_world = viewer_player.world.read().clone();
                let target_world = target_player.world.read().clone();
                let target_chunk = target_player.state.read().location.chunk_pos();
                let chunk_loaded = viewer_player
                    .state
                    .read()
                    .loaded_chunks
                    .contains(&target_chunk);
                if viewer_world == target_world
                    && chunk_loaded
                    && Self::track_player_link(&viewer_player, &target_player)
                {
                    self.send_player_spawn_and_equipment_locked(&viewer_player, &target_player);
                    self.send_passenger_links_for_player(&viewer_player, &target_player);
                }
            }
        }
        true
    }

    fn set_players_hidden_batch(
        &self,
        viewer: Uuid,
        targets: &[Uuid],
        hidden: bool,
    ) -> anyhow::Result<()> {
        if targets.is_empty() {
            return Ok(());
        }
        if hidden {
            for &target in targets {
                if target != viewer {
                    self.hidden_players.insert((viewer, target));
                }
            }
            if let Some(viewer_player) = self.player(viewer) {
                let target_handles: Vec<(Uuid, Option<Arc<ConnectedPlayer>>)> = targets
                    .iter()
                    .copied()
                    .filter(|&t| t != viewer)
                    .map(|t| (t, self.player(t)))
                    .collect();
                let _track_guard = viewer_player.entity_track_lock.lock();
                let mut despawn_ids = Vec::new();
                let mut nearby_ac_destroy_ids = Vec::new();
                let ac_enabled = self.is_anticheat_enabled();
                {
                    let mut tracked = viewer_player.tracked_players.lock();
                    for (target, target_opt) in target_handles {
                        if let Some(eid) = tracked.remove(&target) {
                            despawn_ids.push(eid);
                            if let Some(target_player) = target_opt {
                                target_player.tracked_by.lock().remove(&viewer);
                                if ac_enabled
                                    && is_within_fx_radius_sq(
                                        &viewer_player,
                                        target_player.last_fx.load(Ordering::Relaxed),
                                        target_player.last_fy.load(Ordering::Relaxed),
                                        target_player.last_fz.load(Ordering::Relaxed),
                                        COMBAT_TX_EVENT_RADIUS_FX_SQ,
                                    )
                                {
                                    nearby_ac_destroy_ids.push(eid.0);
                                }
                            } else if ac_enabled {
                                nearby_ac_destroy_ids.push(eid.0);
                            }
                        }
                    }
                }
                if !despawn_ids.is_empty() {
                    viewer_player.send(PlayClientbound::DestroyEntities {
                        entity_ids: despawn_ids,
                    });
                    if !nearby_ac_destroy_ids.is_empty() {
                        viewer_player
                            .try_send_tx_boundary(TxEvent::EntityDestroy(nearby_ac_destroy_ids));
                    }
                }
            }
        } else {
            let mut unhidden = Vec::new();
            for &target in targets {
                if target != viewer && self.hidden_players.remove(&(viewer, target)).is_some() {
                    unhidden.push(target);
                }
            }
            if !unhidden.is_empty() {
                if let Some(viewer_player) = self.player(viewer) {
                    let _track_guard = viewer_player.entity_track_lock.lock();
                    let viewer_world = viewer_player.world.read().clone();
                    let (loaded_chunks, viewer_loc) = {
                        let st = viewer_player.state.read();
                        (st.loaded_chunks.clone(), st.location)
                    };
                    let high_density =
                        self.world_player_count(&viewer_world) > HIGH_DENSITY_PLAYER_THRESHOLD;
                    let track_radius = self
                        .config
                        .performance
                        .entity_activation_range
                        .clamp(32.0, 64.0);
                    let enter_sq = track_radius * track_radius;
                    let mut newly_spawned = Vec::new();
                    for target in unhidden {
                        let Some(target_player) = self.player(target) else {
                            continue;
                        };
                        if *target_player.world.read() != viewer_world {
                            continue;
                        }
                        let target_loc = target_player.state.read().location;
                        if !loaded_chunks.contains(&target_loc.chunk_pos()) {
                            continue;
                        }
                        if high_density {
                            let dx = target_loc.x - viewer_loc.x;
                            let dz = target_loc.z - viewer_loc.z;
                            if dx * dx + dz * dz > enter_sq {
                                continue;
                            }
                        }
                        let inserted = if high_density {
                            Self::track_player_link_bounded(
                                &viewer_player,
                                &target_player,
                                HIGH_DENSITY_MAX_TRACKED_PLAYERS,
                            )
                        } else {
                            Self::track_player_link(&viewer_player, &target_player)
                        };
                        if inserted {
                            self.send_player_spawn_and_equipment_locked(
                                &viewer_player,
                                &target_player,
                            );
                            newly_spawned.push(target_player);
                        }
                    }
                    for target_player in newly_spawned {
                        self.send_passenger_links_for_player(&viewer_player, &target_player);
                    }
                }
            }
        }
        Ok(())
    }

    fn add_potion_effect(&self, uuid: Uuid, effect_id: i8, amplifier: i8, duration_ticks: i32) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        if duration_ticks > 0 {
            let clamped_amp = amplifier.max(0);
            player.active_effects.lock().insert(effect_id);
            let expires_at = self.current_tick().saturating_add(duration_ticks as u64);
            player
                .effect_states
                .lock()
                .insert(effect_id, (clamped_amp, expires_at));
            if effect_id == 22 {
                *player.absorption.lock() = 4.0 * (f32::from(clamped_amp) + 1.0);
            }
            // Register positive movement/mining buffs in anticheat BEFORE sending `EntityEffect`
            // to eliminate the 1-packet race; keep debuffs after `send` so their activation delay
            // never starts before the packet is queued.
            let is_positive_buff = matches!(effect_id, 1 | 3 | 8 | 25 | 28 | 29 | 30);
            if is_positive_buff {
                self.anticheat
                    .apply_potion_effect(uuid, effect_id, clamped_amp, duration_ticks);
            }
            player.send(PlayClientbound::EntityEffect {
                entity_id: player.entity_id,
                effect_id,
                amplifier: clamped_amp,
                duration: duration_ticks,
                hide_particles: false,
            });
            if !is_positive_buff {
                self.anticheat
                    .apply_potion_effect(uuid, effect_id, clamped_amp, duration_ticks);
            }
        } else {
            player.active_effects.lock().remove(&effect_id);
            player.effect_states.lock().remove(&effect_id);
            if effect_id == 22 {
                *player.absorption.lock() = 0.0;
            }
            // Send RemoveEntityEffect rather than EntityEffect(duration <= 0), because on MC
            // 1.19.4+ `duration == -1` grants an INFINITE potion effect on the client!
            player.send(PlayClientbound::RemoveEntityEffect {
                entity_id: player.entity_id,
                effect_id,
            });
            self.anticheat.remove_potion_effect(uuid, effect_id);
        }
        let world_name = player.world.read().clone();
        self.broadcast_world(
            &world_name,
            PlayClientbound::EntityMetadata {
                entity_id: player.entity_id,
                metadata: player.current_metadata(),
            },
        );
    }

    fn get_player_potion_effect(&self, uuid: Uuid, effect_id: i8) -> Option<(i8, i32)> {
        let player = self.player(uuid)?;
        let current_tick = self.current_tick();
        let states = player.effect_states.lock();
        let &(amp, expires_at) = states.get(&effect_id)?;
        if current_tick < expires_at {
            let remaining = (expires_at - current_tick).min(i32::MAX as u64) as i32;
            Some((amp.max(0), remaining))
        } else {
            None
        }
    }

    fn add_potion_effect_if_stronger(
        &self,
        uuid: Uuid,
        effect_id: i8,
        amplifier: i8,
        duration_ticks: i32,
    ) -> bool {
        if duration_ticks <= 0 {
            return false;
        }
        let Some(player) = self.player(uuid) else {
            return false;
        };
        let current_tick = self.current_tick();
        let clamped_amp = amplifier.max(0);
        {
            let mut active = player.active_effects.lock();
            let mut states = player.effect_states.lock();
            if let Some(&(existing_amp, expires_at)) = states.get(&effect_id) {
                if current_tick < expires_at {
                    let existing_norm = existing_amp.max(0);
                    let existing_remaining = expires_at - current_tick;
                    if existing_norm > clamped_amp
                        || (existing_norm == clamped_amp
                            && existing_remaining >= duration_ticks as u64)
                    {
                        return false;
                    }
                }
            }
            active.insert(effect_id);
            let expires_at = current_tick.saturating_add(duration_ticks as u64);
            states.insert(effect_id, (clamped_amp, expires_at));
        }
        if effect_id == 22 {
            *player.absorption.lock() = 4.0 * (f32::from(clamped_amp) + 1.0);
        }
        let is_positive_buff = matches!(effect_id, 1 | 3 | 8 | 25 | 28 | 29 | 30);
        if is_positive_buff {
            self.anticheat
                .apply_potion_effect(uuid, effect_id, clamped_amp, duration_ticks);
        }
        player.send(PlayClientbound::EntityEffect {
            entity_id: player.entity_id,
            effect_id,
            amplifier: clamped_amp,
            duration: duration_ticks,
            hide_particles: false,
        });
        let world_name = player.world.read().clone();
        self.broadcast_world(
            &world_name,
            PlayClientbound::EntityMetadata {
                entity_id: player.entity_id,
                metadata: player.current_metadata(),
            },
        );
        if !is_positive_buff {
            self.anticheat
                .apply_potion_effect(uuid, effect_id, clamped_amp, duration_ticks);
        }
        true
    }

    fn remove_potion_effect(&self, uuid: Uuid, effect_id: i8) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        player.active_effects.lock().remove(&effect_id);
        player.effect_states.lock().remove(&effect_id);
        if effect_id == 22 {
            *player.absorption.lock() = 0.0;
        }
        player.send(PlayClientbound::RemoveEntityEffect {
            entity_id: player.entity_id,
            effect_id,
        });
        let world_name = player.world.read().clone();
        self.broadcast_world(
            &world_name,
            PlayClientbound::EntityMetadata {
                entity_id: player.entity_id,
                metadata: player.current_metadata(),
            },
        );
        self.anticheat.remove_potion_effect(uuid, effect_id);
    }

    fn play_sound(&self, uuid: Uuid, sound: &str, location: Location, volume: f32, pitch: f32) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        let pitch_u8 = (pitch * 63.0).round().clamp(0.0, 255.0) as u8;
        player.send(PlayClientbound::SoundEffect {
            sound_name: sound.to_string(),
            effect_x: (location.x * 8.0).round() as i32,
            effect_y: (location.y * 8.0).round() as i32,
            effect_z: (location.z * 8.0).round() as i32,
            volume,
            pitch: pitch_u8,
        });
    }

    fn play_sound_world(
        &self,
        world: &str,
        sound: &str,
        location: Location,
        volume: f32,
        pitch: f32,
    ) {
        let pitch_u8 = (pitch * 63.0).round().clamp(0.0, 255.0) as u8;
        self.broadcast_world(
            world,
            PlayClientbound::SoundEffect {
                sound_name: sound.to_string(),
                effect_x: (location.x * 8.0).round() as i32,
                effect_y: (location.y * 8.0).round() as i32,
                effect_z: (location.z * 8.0).round() as i32,
                volume,
                pitch: pitch_u8,
            },
        );
    }

    fn spawn_particle(
        &self,
        world: &str,
        particle_id: i32,
        location: Location,
        offset: (f32, f32, f32),
        speed: f32,
        count: i32,
    ) {
        self.broadcast_world(
            world,
            PlayClientbound::Particle {
                particle_id,
                long_distance: false,
                x: location.x as f32,
                y: location.y as f32,
                z: location.z as f32,
                offset_x: offset.0,
                offset_y: offset.1,
                offset_z: offset.2,
                particle_data: speed,
                count,
                data: Vec::new(),
            },
        );
    }

    fn spawn_explosion(
        &self,
        world: &str,
        location: Location,
        radius: f32,
        knockback_players: bool,
    ) {
        for player in self.players_in_world(world) {
            let (ploc, gamemode, invulnerable) = {
                let st = player.state.read();
                (st.location, st.gamemode, st.abilities.invulnerable)
            };
            let dist_sq = ploc.distance_squared(&location);
            let can_knockback = knockback_players
                && !player.is_dead.load(Ordering::Acquire)
                && !matches!(gamemode, GameMode::Spectator | GameMode::Creative)
                && !invulnerable;
            let (vx, vy, vz) = if can_knockback {
                let dx = ploc.x - location.x;
                let dy = (ploc.y + 0.5) - location.y;
                let dz = ploc.z - location.z;
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                let reach = (radius as f64) * 2.0;
                if dist < reach && dist > 1e-4 {
                    let strength = (1.0 - dist / reach) * 1.1;
                    let kx = (dx / dist) * strength;
                    let ky = ((dy / dist).max(0.35)) * strength;
                    let kz = (dz / dist) * strength;
                    player.velocity_seq.fetch_add(1, Ordering::Release);
                    self.anticheat.register_explosion_knockback(
                        player.profile.uuid,
                        kx,
                        ky,
                        kz,
                        15,
                    );
                    (kx as f32, ky as f32, kz as f32)
                } else {
                    (0.0, 0.0, 0.0)
                }
            } else {
                (0.0, 0.0, 0.0)
            };

            let has_impulse = vx != 0.0 || vy != 0.0 || vz != 0.0;
            if !has_impulse && dist_sq > 64.0 * 64.0 {
                continue;
            }

            player.send(PlayClientbound::Explosion {
                x: location.x as f32,
                y: location.y as f32,
                z: location.z as f32,
                radius,
                records: Vec::new(),
                player_vx: vx,
                player_vy: vy,
                player_vz: vz,
            });
        }
    }

    fn spawn_explosion_detailed(
        &self,
        world: &str,
        location: Location,
        radius: f32,
        affected_blocks: &[BlockPos],
        player_impulses: &[(Uuid, f64, f64, f64, u32)],
    ) {
        let cx = location.x.floor() as i32;
        let cy = location.y.floor() as i32;
        let cz = location.z.floor() as i32;
        let records: Vec<(i8, i8, i8)> = affected_blocks
            .iter()
            .filter_map(|b| {
                let dx = b.x - cx;
                let dy = b.y - cy;
                let dz = b.z - cz;
                if (i8::MIN as i32..=i8::MAX as i32).contains(&dx)
                    && (i8::MIN as i32..=i8::MAX as i32).contains(&dy)
                    && (i8::MIN as i32..=i8::MAX as i32).contains(&dz)
                {
                    Some((dx as i8, dy as i8, dz as i8))
                } else {
                    None
                }
            })
            .collect();

        let impulse_map: HashMap<Uuid, (f64, f64, f64, u32)> = player_impulses
            .iter()
            .map(|&(pid, vx, vy, vz, grace)| (pid, (vx, vy, vz, grace)))
            .collect();

        let sound_x = (location.x * 8.0).round() as i32;
        let sound_y = (location.y * 8.0).round() as i32;
        let sound_z = (location.z * 8.0).round() as i32;
        let sound_pitch = (0.7_f32 * 63.0).round().clamp(0.0, 255.0) as u8;

        for player in self.players_in_world(world) {
            let uuid = player.profile.uuid;
            let ploc = player.state.read().location;
            let impulse = impulse_map.get(&uuid).copied();
            if impulse.is_none() && ploc.distance_squared(&location) > 64.0 * 64.0 {
                continue;
            }
            let (player_vx, player_vy, player_vz) = if let Some((vx, vy, vz, grace)) = impulse {
                player.velocity_seq.fetch_add(1, Ordering::Release);
                self.anticheat
                    .register_explosion_knockback(uuid, vx, vy, vz, grace);
                (vx as f32, vy as f32, vz as f32)
            } else {
                (0.0, 0.0, 0.0)
            };
            player.send(PlayClientbound::Explosion {
                x: location.x as f32,
                y: location.y as f32,
                z: location.z as f32,
                radius,
                records: records.clone(),
                player_vx,
                player_vy,
                player_vz,
            });
            // 1.20.3+ (>= 765) Explosion packet already embeds SoundEvent; sending SoundEffect
            // only to < 765 prevents double explosion audio on modern clients.
            if player.protocol_version < 765 {
                player.send(PlayClientbound::SoundEffect {
                    sound_name: "random.explode".to_string(),
                    effect_x: sound_x,
                    effect_y: sound_y,
                    effect_z: sound_z,
                    volume: 4.0,
                    pitch: sound_pitch,
                });
            }
        }
    }

    fn set_compass_target(&self, uuid: Uuid, target: BlockPos) {
        if let Some(player) = self.player(uuid) {
            player.send(PlayClientbound::SpawnPosition { location: target });
        }
    }

    fn is_player_sneaking(&self, uuid: Uuid) -> bool {
        self.player(uuid)
            .map(|p| p.state.read().sneaking)
            .unwrap_or(false)
    }

    // ---- Scoreboard & Tablist ----

    fn set_sidebar_scoreboard(&self, uuid: Uuid, title: &str, lines: &[String]) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        let legacy_limits = player.protocol_version <= 340;
        let effective_title = if legacy_limits {
            clamp_legacy_scoreboard_str(title, 32)
        } else {
            title.to_string()
        };
        let effective_lines: Vec<String> = if legacy_limits {
            lines
                .iter()
                .map(|line| clamp_legacy_scoreboard_str(line, 40))
                .collect()
        } else {
            lines.to_vec()
        };

        let mut sb = player.sidebar.lock();
        if sb.created && sb.title == effective_title && sb.lines == effective_lines {
            return;
        }
        if !sb.created {
            player.send(PlayClientbound::ScoreboardObjective {
                name: SIDEBAR_OBJECTIVE_NAME.to_string(),
                mode: ScoreboardObjectiveMode::Create,
                value: Some(effective_title.clone()),
                kind: Some("integer".to_string()),
            });
            player.send(PlayClientbound::DisplayScoreboard {
                position: 1,
                score_name: SIDEBAR_OBJECTIVE_NAME.to_string(),
            });
            sb.created = true;
            sb.title = effective_title;
        } else if sb.title != effective_title {
            player.send(PlayClientbound::ScoreboardObjective {
                name: SIDEBAR_OBJECTIVE_NAME.to_string(),
                mode: ScoreboardObjectiveMode::Update,
                value: Some(effective_title.clone()),
                kind: Some("integer".to_string()),
            });
            sb.title = effective_title;
        }

        let old_total = sb.lines.len() as i32;
        let old_scores: HashMap<&str, i32> = sb
            .lines
            .iter()
            .enumerate()
            .map(|(idx, line)| (line.as_str(), old_total - idx as i32))
            .collect();
        let new_set: HashSet<&str> = effective_lines.iter().map(String::as_str).collect();
        for old_line in &sb.lines {
            if !new_set.contains(old_line.as_str()) {
                player.send(PlayClientbound::UpdateScore {
                    score_name: old_line.clone(),
                    action: UpdateScoreAction::Remove,
                    objective_name: SIDEBAR_OBJECTIVE_NAME.to_string(),
                    value: None,
                });
            }
        }

        let total = effective_lines.len() as i32;
        for (idx, line) in effective_lines.iter().enumerate() {
            let new_score = total - idx as i32;
            if old_scores.get(line.as_str()) != Some(&new_score) {
                player.send(PlayClientbound::UpdateScore {
                    score_name: line.clone(),
                    action: UpdateScoreAction::CreateOrUpdate,
                    objective_name: SIDEBAR_OBJECTIVE_NAME.to_string(),
                    value: Some(new_score),
                });
            }
        }
        sb.lines = effective_lines;
    }

    fn clear_sidebar_scoreboard(&self, uuid: Uuid) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        let mut sb = player.sidebar.lock();
        if sb.created {
            player.send(PlayClientbound::ScoreboardObjective {
                name: SIDEBAR_OBJECTIVE_NAME.to_string(),
                mode: ScoreboardObjectiveMode::Remove,
                value: None,
                kind: None,
            });
            sb.created = false;
            sb.title.clear();
            sb.lines.clear();
        }
    }

    fn set_tablist_team(
        &self,
        viewer: Uuid,
        team_name: &str,
        target_player: &str,
        prefix: &str,
        suffix: &str,
        color: i8,
    ) {
        self.set_tablist_team_ex(viewer, team_name, target_player, prefix, suffix, color, false);
    }

    fn set_tablist_team_ex(
        &self,
        viewer: Uuid,
        team_name: &str,
        target_player: &str,
        prefix: &str,
        suffix: &str,
        color: i8,
        see_friendly_invisibles: bool,
    ) {
        let Some(player) = self.player(viewer) else {
            return;
        };
        let legacy_limits = player.protocol_version <= 340;
        let effective_team_name = if legacy_limits {
            clamp_legacy_scoreboard_str(team_name, 16)
        } else {
            team_name.to_string()
        };
        let effective_display_name = if legacy_limits {
            clamp_legacy_scoreboard_str(team_name, 32)
        } else {
            team_name.to_string()
        };
        let effective_prefix = if legacy_limits {
            clamp_legacy_scoreboard_str(prefix, 16)
        } else {
            prefix.to_string()
        };
        let effective_suffix = if legacy_limits {
            clamp_legacy_scoreboard_str(suffix, 16)
        } else {
            suffix.to_string()
        };

        let friendly_fire = if see_friendly_invisibles { 3 } else { 1 };
        let new_meta = TrackedTeamMeta {
            display_name: effective_display_name,
            prefix: effective_prefix,
            suffix: effective_suffix,
            friendly_fire,
            name_tag_visibility: "always".to_string(),
            color,
        };
        let mut teams = player.created_teams.lock();
        // Mirror vanilla Scoreboard.addPlayerToTeam: a player can belong to at most one team,
        // so assigning them to `effective_team_name` implicitly removes them from any other team.
        for (other_name, state) in teams.iter_mut() {
            if other_name != &effective_team_name {
                state.members.remove(target_player);
            }
        }
        if let Some(state) = teams.get_mut(&effective_team_name) {
            if state.meta != new_meta {
                state.meta = new_meta.clone();
                player.send(PlayClientbound::Teams {
                    team_name: effective_team_name.clone(),
                    mode: TeamMode::UpdateInfo {
                        display_name: new_meta.display_name,
                        prefix: new_meta.prefix,
                        suffix: new_meta.suffix,
                        friendly_fire: new_meta.friendly_fire,
                        name_tag_visibility: new_meta.name_tag_visibility,
                        color: new_meta.color,
                    },
                });
            }
            if state.members.insert(target_player.to_string()) {
                player.send(PlayClientbound::Teams {
                    team_name: effective_team_name,
                    mode: TeamMode::AddPlayers(vec![target_player.to_string()]),
                });
            }
        } else {
            let mut members = HashSet::new();
            members.insert(target_player.to_string());
            let create_meta = new_meta.clone();
            teams.insert(
                effective_team_name.clone(),
                TrackedTeamState {
                    meta: new_meta,
                    members,
                },
            );
            player.send(PlayClientbound::Teams {
                team_name: effective_team_name,
                mode: TeamMode::Create {
                    display_name: create_meta.display_name,
                    prefix: create_meta.prefix,
                    suffix: create_meta.suffix,
                    friendly_fire: create_meta.friendly_fire,
                    name_tag_visibility: create_meta.name_tag_visibility,
                    color: create_meta.color,
                    players: vec![target_player.to_string()],
                },
            });
        }
    }

    fn remove_tablist_team_entry(&self, viewer: Uuid, team_name: &str, target_player: &str) {
        let Some(player) = self.player(viewer) else {
            return;
        };
        let effective_team_name = if player.protocol_version <= 340 {
            clamp_legacy_scoreboard_str(team_name, 16)
        } else {
            team_name.to_string()
        };
        let mut teams = player.created_teams.lock();
        let removed = teams
            .get_mut(&effective_team_name)
            .is_some_and(|state| state.members.remove(target_player));
        if !removed {
            return;
        }
        player.send(PlayClientbound::Teams {
            team_name: effective_team_name,
            mode: TeamMode::RemovePlayers(vec![target_player.to_string()]),
        });
    }

    fn set_tablist_header_footer(
        &self,
        uuid: Uuid,
        header: ChatComponent,
        footer: ChatComponent,
    ) {
        if let Some(player) = self.player(uuid) {
            player.send(PlayClientbound::PlayerListHeaderAndFooter { header, footer });
        }
    }

    // ---- Entity Passengers & Persistent Containers ----

    fn set_passenger(&self, vehicle_uuid: Uuid, passenger_uuid: Uuid) -> bool {
        if vehicle_uuid == passenger_uuid {
            return false;
        }
        let _guard = self.passenger_lock.lock();
        let (Some(vehicle), Some(passenger)) = (self.player(vehicle_uuid), self.player(passenger_uuid)) else {
            return false;
        };
        let world_name = vehicle.world.read().clone();
        if *passenger.world.read() != world_name {
            return false;
        }
        if self.passenger_to_vehicle.contains_key(&vehicle_uuid) {
            return false;
        }

        if let Some(prev_vehicle) = self.get_vehicle(passenger_uuid) {
            let _ = self.eject_passenger_locked(prev_vehicle);
        }
        if self.vehicle_to_passenger.contains_key(&vehicle_uuid) {
            let _ = self.eject_passenger_locked(vehicle_uuid);
        }
        if self.vehicle_to_passenger.contains_key(&passenger_uuid) {
            let _ = self.eject_passenger_locked(passenger_uuid);
        }

        self.vehicle_to_passenger
            .insert(vehicle_uuid, passenger_uuid);
        self.passenger_to_vehicle
            .insert(passenger_uuid, vehicle_uuid);

        let vloc = vehicle.state.read().location;
        passenger.reset_fall();
        let (old_p_chunk, synced) = {
            let mut pst = passenger.state.write();
            let old_chunk = pst.location.chunk_pos();
            pst.location = Location::new(
                vloc.x,
                vloc.y + 1.5,
                vloc.z,
                pst.location.yaw,
                pst.location.pitch,
                false,
            );
            passenger.update_last_fixed_pos(pst.location);
            passenger.teleport_seq.fetch_add(1, Ordering::Release);
            (old_chunk, pst.location)
        };
        self.anticheat.sync_passenger_position(
            passenger_uuid,
            &world_name,
            synced,
            self.anticheat.elapsed_ms(),
        );
        if old_p_chunk != synced.chunk_pos() {
            crate::play::handler::sync_chunks_around_current_state(self, &passenger);
            self.sync_player_visibility_for_target(&passenger);
        }
        self.broadcast_attach_to_world(&world_name, passenger.entity_id, vehicle.entity_id.0);
        true
    }

    fn eject_passenger(&self, vehicle_uuid: Uuid) -> Option<Uuid> {
        let _guard = self.passenger_lock.lock();
        self.eject_passenger_locked(vehicle_uuid)
    }

    fn get_passenger(&self, vehicle_uuid: Uuid) -> Option<Uuid> {
        self.vehicle_to_passenger
            .get(&vehicle_uuid)
            .map(|r| *r.value())
    }

    fn get_vehicle(&self, passenger_uuid: Uuid) -> Option<Uuid> {
        self.passenger_to_vehicle
            .get(&passenger_uuid)
            .map(|r| *r.value())
    }

    fn deposit_to_chest(&self, world: &str, pos: BlockPos, item: ItemStack) -> Result<(), ItemStack> {
        let container = self.chest_container_arc(world, pos);
        let (res, snapshot) = {
            let mut slots = container.lock();
            let res = deposit_into_container_slots(&mut *slots, item);
            (res, slots.clone())
        };
        self.broadcast_chest_viewers(world, pos, &snapshot, None);
        res
    }

    fn deposit_to_ender_chest(
        &self,
        player_uuid: Uuid,
        item: ItemStack,
    ) -> Result<(), ItemStack> {
        let container = self.ender_chest_arc(player_uuid);
        let (res, snapshot) = {
            let mut slots = container.lock();
            let res = deposit_into_container_slots(&mut *slots, item);
            (res, slots.clone())
        };
        if let Some(player) = self.player(player_uuid) {
            let matching_wid = match *player.open_container.lock() {
                Some(OpenContainer::EnderChest {
                    window_id, owner, ..
                }) if owner == player_uuid => Some(window_id),
                _ => None,
            };
            if let Some(wid) = matching_wid {
                player.send(PlayClientbound::WindowItems {
                    window_id: wid,
                    slots: snapshot.to_vec(),
                });
                if let Some(cursor) = player.cursor_item.lock().clone() {
                    player.send(PlayClientbound::SetSlot {
                        window_id: -1,
                        slot: -1,
                        item: Some(cursor),
                    });
                }
            }
        }
        res
    }

    fn open_world_chest(&self, player_uuid: Uuid, world: &str, pos: BlockPos) -> bool {
        if self.player(player_uuid).is_none() {
            return false;
        }
        let container = self.chest_container_arc(world, pos);
        let items: Vec<(usize, ItemStack)> = {
            let slots = container.lock();
            slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| s.clone().map(|item| (i, item)))
                .collect()
        };
        self.open_chest_gui_with_container(
            player_uuid,
            WINDOW_ID_WORLD_CHEST,
            ChatComponent::text(self.config.language.tr("箱子", "Chest")),
            3,
            items,
            Some(OpenContainer::WorldChest {
                window_id: WINDOW_ID_WORLD_CHEST,
                world: world.to_string(),
                pos,
            }),
        )
    }

    fn open_ender_chest(&self, player_uuid: Uuid) -> bool {
        self.open_ender_chest_at(player_uuid, None)
    }

    fn clear_world_containers(&self, world: &str) {
        self.close_viewers_of_world_containers(world);
        self.world_chests.retain(|(w, _), _| w != world);
    }

    fn clear_player_ender_chest(&self, player_uuid: Uuid) {
        self.close_viewers_of_ender_chest(player_uuid);
        self.ender_chests.remove(&player_uuid);
    }

    // ---- Fake Entities / NPCs / Holograms / Drops / Mobs ----

    fn spawn_npc(&self, spec: NpcSpec) -> EntityId {
        let entity_id = self.allocate_entity_id();
        let entry = NpcEntry::new(entity_id, spec);
        let world = entry.spec.world.clone();
        let entry_loc = entry.spec.location;
        let chunk = entry_loc.chunk_pos();
        let npc_name = entry.profile.name.clone();
        let npc_uuid = entry.profile.uuid;
        let packets = entry.spawn_packets();
        self.npcs.insert(entity_id, entry);

        let world_arc = self.worlds.get_world(&world);
        for player in self.players_in_world(&world) {
            let _track_guard = player.entity_track_lock.lock();
            if *player.world.read() != world {
                continue;
            }
            let (chunk_loaded, viewer_loc) = {
                let st = player.state.read();
                (st.loaded_chunks.contains(&chunk), st.location)
            };
            if chunk_loaded
                && npc_within_track_radius(viewer_loc, entry_loc, false)
                && player.tracked_world_entities.lock().insert(entity_id)
            {
                player
                    .tracked_npcs
                    .lock()
                    .insert(entity_id, (npc_uuid, npc_name.clone()));
                for pkt in &packets {
                    player.send(pkt.clone());
                }
                self.send_npc_team_add(&player, vec![npc_name.clone()]);
                if player.protocol_version < 761 {
                    let seen =
                        is_npc_in_legacy_skin_view(viewer_loc, entry_loc, world_arc.as_deref());
                    self.schedule_legacy_npc_tab_removals_checked(&player, &[(npc_uuid, seen)]);
                }
            }
        }
        entity_id
    }

    fn despawn_npc(&self, entity_id: EntityId) {
        let Some((_, entry)) = self.npcs.remove(&entity_id) else {
            return;
        };
        let world = entry.spec.world;
        let uuid = entry.profile.uuid;
        let npc_name = entry.profile.name;
        for player in self.players_in_world(&world) {
            let _track_guard = player.entity_track_lock.lock();
            let was_tracked = player.tracked_world_entities.lock().remove(&entity_id);
            let had_npc = player.tracked_npcs.lock().remove(&entity_id).is_some();
            self.cancel_legacy_npc_tab_removals(&player, &[uuid]);
            if was_tracked || had_npc {
                player.send(PlayClientbound::DestroyEntities {
                    entity_ids: vec![entity_id],
                });
                player.send(PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(vec![uuid]),
                ));
                self.send_npc_team_remove(&player, &npc_name);
            }
        }
    }

    fn update_npc_look(&self, entity_id: EntityId, yaw: f32, pitch: f32) {
        let (world, yaw_b, pitch_b, yaw_changed) = {
            let Some(mut entry) = self.npcs.get_mut(&entity_id) else {
                return;
            };
            entry.spec.location.yaw = yaw;
            entry.spec.location.pitch = pitch;
            let yaw_b = entry.spec.location.yaw_byte();
            let pitch_b = entry.spec.location.pitch_byte();
            if yaw_b == entry.last_yaw_byte && pitch_b == entry.last_pitch_byte {
                return;
            }
            let yaw_changed = yaw_b != entry.last_yaw_byte;
            entry.last_yaw_byte = yaw_b;
            entry.last_pitch_byte = pitch_b;
            (entry.spec.world.clone(), yaw_b, pitch_b, yaw_changed)
        };
        self.broadcast_world(
            &world,
            PlayClientbound::EntityLook {
                entity_id,
                yaw: yaw_b,
                pitch: pitch_b,
                on_ground: true,
            },
        );
        if yaw_changed {
            self.broadcast_world(
                &world,
                PlayClientbound::EntityHeadLook {
                    entity_id,
                    head_yaw: yaw_b,
                },
            );
        }
    }

    fn spawn_hologram(&self, spec: HologramSpec) -> Vec<EntityId> {
        let count = spec.lines.len();
        let mut ids = Vec::with_capacity(count);
        for (idx, line) in spec.lines.into_iter().enumerate() {
            let entity_id = self.allocate_entity_id();
            let offset_y = (count.saturating_sub(1 + idx)) as f64 * HOLOGRAM_LINE_SPACING;
            let mut loc = spec.location;
            loc.y += offset_y;
            let entry = HologramLineEntry {
                entity_id,
                world: spec.world.clone(),
                location: loc,
                text: line,
            };
            let pkt = entry.spawn_packet();
            let chunk = loc.chunk_pos();
            self.holograms.insert(entity_id, entry);
            self.broadcast_spawn_world_entity(&spec.world, entity_id, chunk, &[pkt]);
            ids.push(entity_id);
        }
        ids
    }

    fn update_hologram(&self, entity_ids: &[EntityId], lines: &[String]) {
        for (eid, new_text) in entity_ids.iter().zip(lines.iter()) {
            let Some(mut entry) = self.holograms.get_mut(eid) else {
                continue;
            };
            if entry.text == *new_text {
                continue;
            }
            entry.text = new_text.clone();
            let world = entry.world.clone();
            let metadata = entry.metadata();
            drop(entry);
            self.broadcast_world(
                &world,
                PlayClientbound::EntityMetadata {
                    entity_id: *eid,
                    metadata,
                },
            );
        }
    }

    fn despawn_hologram(&self, entity_ids: &[EntityId]) {
        let mut by_world: HashMap<String, Vec<EntityId>> = HashMap::new();
        for eid in entity_ids {
            if let Some((_, entry)) = self.holograms.remove(eid) {
                by_world.entry(entry.world).or_default().push(*eid);
            }
        }
        for (world, ids) in by_world {
            self.broadcast_despawn_world_entities(&world, &ids);
        }
    }

    fn spawn_dropped_item(&self, world: &str, location: Location, item: ItemStack) -> EntityId {
        self.spawn_dropped_item_with_delay(world, location, item, 0, (0.0, 0.0, 0.0))
    }

    fn count_dropped_items_near(
        &self,
        world: &str,
        location: Location,
        radius: f64,
        item_id: i16,
    ) -> u32 {
        if !radius.is_finite() || radius < 0.0 {
            return 0;
        }
        let Some(bucket) = self
            .dropped_items_by_world
            .get(world)
            .map(|e| Arc::clone(e.value()))
        else {
            return 0;
        };
        let eids: Vec<EntityId> = bucket.read().iter().copied().collect();
        let radius_sq = radius * radius;
        let mut total = 0u32;
        for eid in eids {
            if let Some(entry) = self.dropped_items.get(&eid) {
                let v = entry.value();
                if v.world == world
                    && v.item.item_id == item_id
                    && v.location.distance_squared(&location) <= radius_sq
                {
                    total = total.saturating_add(v.item.count.max(0) as u32);
                }
            }
        }
        total
    }

    fn despawn_dropped_items_in_world(&self, world: &str) {
        let eids: Vec<EntityId> = if let Some((_, bucket)) = self.dropped_items_by_world.remove(world)
        {
            bucket.read().iter().copied().collect()
        } else {
            self.dropped_items
                .iter()
                .filter(|e| e.value().world == world)
                .map(|e| *e.key())
                .collect()
        };
        let mut removed = Vec::with_capacity(eids.len());
        for eid in eids {
            if self.dropped_items.remove(&eid).is_some() {
                removed.push(eid);
            }
        }
        if !removed.is_empty() {
            self.broadcast_despawn_world_entities(world, &removed);
        }
    }

    fn despawn_world_arrows(&self, world: &str) {
        let eids: Vec<EntityId> = self
            .arrows
            .iter()
            .filter(|e| e.value().world == world)
            .map(|e| *e.key())
            .collect();
        let mut removed = Vec::with_capacity(eids.len());
        for eid in eids {
            if self.arrows.remove(&eid).is_some() {
                removed.push(eid);
            }
        }
        if !removed.is_empty() {
            self.broadcast_despawn_world_entities(world, &removed);
        }
    }

    fn despawn_entity(&self, _world: &str, entity_id: EntityId) {
        if let Some((_, npc)) = self.npcs.remove(&entity_id) {
            for player in self.players_in_world(&npc.spec.world) {
                let _track_guard = player.entity_track_lock.lock();
                let was_tracked = player.tracked_world_entities.lock().remove(&entity_id);
                let had_npc = player.tracked_npcs.lock().remove(&entity_id).is_some();
                self.cancel_legacy_npc_tab_removals(&player, &[npc.profile.uuid]);
                if was_tracked || had_npc {
                    player.send(PlayClientbound::DestroyEntities {
                        entity_ids: vec![entity_id],
                    });
                    player.send(PlayClientbound::PlayerListItem(
                        PlayerListAction::RemovePlayer(vec![npc.profile.uuid]),
                    ));
                    self.send_npc_team_remove(&player, &npc.profile.name);
                }
            }
            return;
        }
        let actual_world = self
            .holograms
            .remove(&entity_id)
            .map(|(_, e)| e.world)
            .or_else(|| {
                self.dropped_items.remove(&entity_id).map(|(_, e)| {
                    self.index_dropped_item_remove(&e.world, entity_id);
                    e.world
                })
            })
            .or_else(|| {
                self.mobs.remove(&entity_id).map(|(_, e)| {
                    self.mob_prev_locations.remove(&entity_id);
                    e.world
                })
            })
            .or_else(|| self.objects.remove(&entity_id).map(|(_, e)| e.world))
            .or_else(|| self.arrows.remove(&entity_id).map(|(_, e)| e.world));
        if let Some(world_name) = actual_world {
            self.broadcast_despawn_world_entities(&world_name, &[entity_id]);
        }
    }

    fn spawn_mob(
        &self,
        world: &str,
        mob_type: u8,
        location: Location,
        custom_name: Option<String>,
    ) -> EntityId {
        let entity_id = self.allocate_entity_id();
        let entry = MobEntry {
            entity_id,
            world: world.to_string(),
            mob_type,
            location,
            custom_name,
        };
        let pkt = entry.spawn_packet();
        let chunk = location.chunk_pos();
        self.mobs.insert(entity_id, entry);
        self.broadcast_spawn_world_entity(world, entity_id, chunk, &[pkt]);
        entity_id
    }

    fn spawn_object(
        &self,
        world: &str,
        kind: i8,
        location: Location,
        velocity: (f64, f64, f64),
        data: i32,
    ) -> EntityId {
        let entity_id = self.allocate_entity_id();
        let entry = ObjectEntityEntry {
            entity_id,
            world: world.to_string(),
            kind,
            location,
            velocity,
            data,
        };
        let packets = entry.spawn_packets();
        let chunk = location.chunk_pos();
        self.objects.insert(entity_id, entry);
        self.broadcast_spawn_world_entity(world, entity_id, chunk, &packets);
        entity_id
    }

    fn move_entity(
        &self,
        world: &str,
        entity_id: EntityId,
        location: Location,
        velocity: Option<(f64, f64, f64)>,
    ) {
        let prev_loc = if let Some(mut obj) = self.objects.get_mut(&entity_id) {
            let prev = obj.location;
            obj.location = location;
            if let Some(vel) = velocity {
                obj.velocity = vel;
            }
            let spawn_pkts = if prev.chunk_pos() != location.chunk_pos() {
                Some(obj.spawn_packets())
            } else {
                None
            };
            Some((prev, false, spawn_pkts))
        } else if let Some(mut mob) = self.mobs.get_mut(&entity_id) {
            let prev = mob.location;
            mob.location = location;
            self.mob_prev_locations
                .insert(entity_id, (prev, self.current_tick()));
            let spawn_pkts = if prev.chunk_pos() != location.chunk_pos() {
                Some(vec![mob.spawn_packet()])
            } else {
                None
            };
            Some((prev, true, spawn_pkts))
        } else if let Some(mut arrow) = self.arrows.get_mut(&entity_id) {
            let prev = arrow.location;
            arrow.location = location;
            if let Some((vx, vy, vz)) = velocity {
                arrow.vx = vx;
                arrow.vy = vy;
                arrow.vz = vz;
            }
            let spawn_pkts = if prev.chunk_pos() != location.chunk_pos() {
                Some(arrow.spawn_packets())
            } else {
                None
            };
            Some((prev, false, spawn_pkts))
        } else {
            None
        };

        let Some((from, is_mob, maybe_spawn_pkts)) = prev_loc else {
            return;
        };
        if let Some(spawn_pkts) = maybe_spawn_pkts {
            self.sync_world_entity_trackers_on_move(
                world,
                entity_id,
                location.chunk_pos(),
                &spawn_pkts,
            );
        }
        let (old_fx, old_fy, old_fz) = from.fixed_point_xyz();
        let (new_fx, new_fy, new_fz) = location.fixed_point_xyz();
        let dx = i64::from(new_fx) - i64::from(old_fx);
        let dy = i64::from(new_fy) - i64::from(old_fy);
        let dz = i64::from(new_fz) - i64::from(old_fz);
        let yaw_b = location.yaw_byte();
        let pitch_b = location.pitch_byte();
        let rot_changed = yaw_b != from.yaw_byte() || pitch_b != from.pitch_byte();
        let moved = dx != 0 || dy != 0 || dz != 0;

        if moved {
            if (-128..=127).contains(&dx) && (-128..=127).contains(&dy) && (-128..=127).contains(&dz)
            {
                if rot_changed {
                    self.broadcast_world(
                        world,
                        PlayClientbound::EntityLookAndRelativeMove {
                            entity_id,
                            delta_x: dx as i8,
                            delta_y: dy as i8,
                            delta_z: dz as i8,
                            yaw: yaw_b,
                            pitch: pitch_b,
                            on_ground: location.on_ground,
                        },
                    );
                    if is_mob {
                        self.broadcast_world(
                            world,
                            PlayClientbound::EntityHeadLook {
                                entity_id,
                                head_yaw: yaw_b,
                            },
                        );
                    }
                } else {
                    self.broadcast_world(
                        world,
                        PlayClientbound::EntityRelativeMove {
                            entity_id,
                            delta_x: dx as i8,
                            delta_y: dy as i8,
                            delta_z: dz as i8,
                            on_ground: location.on_ground,
                        },
                    );
                }
            } else {
                self.broadcast_world(
                    world,
                    PlayClientbound::EntityTeleport {
                        entity_id,
                        x: new_fx,
                        y: new_fy,
                        z: new_fz,
                        yaw: yaw_b,
                        pitch: pitch_b,
                        on_ground: location.on_ground,
                    },
                );
                if is_mob {
                    self.broadcast_world(
                        world,
                        PlayClientbound::EntityHeadLook {
                            entity_id,
                            head_yaw: yaw_b,
                        },
                    );
                }
            }
        } else if rot_changed {
            self.broadcast_world(
                world,
                PlayClientbound::EntityLook {
                    entity_id,
                    yaw: yaw_b,
                    pitch: pitch_b,
                    on_ground: location.on_ground,
                },
            );
            if is_mob {
                self.broadcast_world(
                    world,
                    PlayClientbound::EntityHeadLook {
                        entity_id,
                        head_yaw: yaw_b,
                    },
                );
            }
        }

        if let Some((vx, vy, vz)) = velocity {
            self.broadcast_world(
                world,
                PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_x: velocity_to_proto(vx),
                    velocity_y: velocity_to_proto(vy),
                    velocity_z: velocity_to_proto(vz),
                },
            );
        }
    }

    fn set_entity_velocity(
        &self,
        world: &str,
        entity_id: EntityId,
        vx: f64,
        vy: f64,
        vz: f64,
    ) {
        if let Some(mut obj) = self.objects.get_mut(&entity_id) {
            obj.velocity = (vx, vy, vz);
        } else if let Some(mut arrow) = self.arrows.get_mut(&entity_id) {
            arrow.vx = vx;
            arrow.vy = vy;
            arrow.vz = vz;
        } else if let Some(p) = self
            .player_by_entity_id(entity_id)
            .filter(|p| *p.world.read() == world)
        {
            p.velocity_seq.fetch_add(1, Ordering::Release);
            self.anticheat.register_knockback(p.profile.uuid, vx, vy, vz);
        }
        self.broadcast_world(
            world,
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x: velocity_to_proto(vx),
                velocity_y: velocity_to_proto(vy),
                velocity_z: velocity_to_proto(vz),
            },
        );
    }

    fn update_mob_name(&self, world: &str, entity_id: EntityId, custom_name: String) {
        let updated = if let Some(mut mob) = self.mobs.get_mut(&entity_id) {
            if mob.world != world {
                false
            } else {
                mob.custom_name = if custom_name.is_empty() {
                    None
                } else {
                    Some(custom_name.clone())
                };
                true
            }
        } else {
            false
        };
        if updated {
            let metadata = EntityMetadata::new()
                .with_custom_name(&custom_name)
                .with_custom_name_visible(!custom_name.is_empty());
            self.broadcast_world(
                world,
                PlayClientbound::EntityMetadata {
                    entity_id,
                    metadata,
                },
            );
        }
    }

    fn send_entity_status(&self, world: &str, entity_id: EntityId, status: i8) {
        self.broadcast_world(world, PlayClientbound::EntityStatus { entity_id, status });
    }

    fn get_entity_location(&self, world: &str, entity_id: EntityId) -> Option<Location> {
        if let Some(obj) = self.objects.get(&entity_id) {
            if obj.world == world {
                return Some(obj.location);
            }
        }
        if let Some(mob) = self.mobs.get(&entity_id) {
            if mob.world == world {
                return Some(mob.location);
            }
        }
        if let Some(arrow) = self.arrows.get(&entity_id) {
            if arrow.world == world {
                return Some(arrow.location);
            }
        }
        if let Some(drop) = self.dropped_items.get(&entity_id) {
            if drop.world == world {
                return Some(drop.location);
            }
        }
        if let Some(holo) = self.holograms.get(&entity_id) {
            if holo.world == world {
                return Some(holo.location);
            }
        }
        if let Some(npc) = self.npcs.get(&entity_id) {
            if npc.spec.world == world {
                return Some(npc.spec.location);
            }
        }
        self.player_by_entity_id(entity_id)
            .filter(|p| *p.world.read() == world)
            .map(|p| p.state.read().location)
    }

    // ---- Cross-Version & Anticheat Hooks ----

    fn player_protocol_version(&self, uuid: Uuid) -> Option<i32> {
        self.player(uuid).map(|p| p.protocol_version)
    }

    fn player_version_name(&self, uuid: Uuid) -> Option<String> {
        self.player(uuid).map(|p| p.version_name.clone())
    }

    fn anticheat_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
        self.anticheat.exempt_player_ticks(uuid, ticks);
    }

    fn anticheat_movement_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
        self.anticheat.grant_movement_exempt_ticks(uuid, ticks);
    }

    fn notify_block_placed_for_anticheat(&self, world: &str, positions: &[BlockPos]) {
        self.anticheat.record_recent_block_places(world, positions);
    }

    fn anticheat_register_knockback(&self, uuid: Uuid, vx: f64, vy: f64, vz: f64) {
        self.anticheat.register_knockback(uuid, vx, vy, vz);
    }

    fn apply_velocity_with_grace(
        &self,
        uuid: Uuid,
        vx: f64,
        vy: f64,
        vz: f64,
        extra_movement_grace_ticks: u32,
    ) {
        if !vx.is_finite() || !vy.is_finite() || !vz.is_finite() {
            return;
        }
        let Some(player) = self.player(uuid) else {
            return;
        };
        player.velocity_seq.fetch_add(1, Ordering::Release);
        self.anticheat.register_knockback_with_grace(
            uuid,
            vx,
            vy,
            vz,
            extra_movement_grace_ticks,
        );
        player.send(PlayClientbound::EntityVelocity {
            entity_id: player.entity_id,
            velocity_x: velocity_to_proto(vx),
            velocity_y: velocity_to_proto(vy),
            velocity_z: velocity_to_proto(vz),
        });
    }

    fn clear_potion_effects(&self, uuid: Uuid) {
        let Some(player) = self.player(uuid) else {
            return;
        };
        let effect_ids: Vec<i8> = {
            let mut set = player.active_effects.lock();
            set.drain().collect()
        };
        player.effect_states.lock().clear();
        let had_absorption = {
            let mut abs = player.absorption.lock();
            let had = *abs > 0.0;
            *abs = 0.0;
            had
        };
        for &effect_id in &effect_ids {
            player.send(PlayClientbound::RemoveEntityEffect {
                entity_id: player.entity_id,
                effect_id,
            });
            self.anticheat.remove_potion_effect(uuid, effect_id);
        }
        if !effect_ids.is_empty() || had_absorption {
            let world_name = player.world.read().clone();
            self.broadcast_world(
                &world_name,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata: player.current_metadata(),
                },
            );
        }
    }

    fn world_spawn_location(&self, world: &str) -> Option<Location> {
        self.worlds.get_world(world).map(|w| w.spawn_location())
    }

    fn set_world_spawn_location(&self, world: &str, location: Location) {
        if let Some(w) = self.worlds.get_world(world) {
            w.set_spawn_location(location);
        }
    }

    fn set_player_skin(&self, uuid: Uuid, value: String, signature: String) -> bool {
        if value.is_empty() {
            return false;
        }
        let prop = ProfileProperty {
            name: "textures".to_string(),
            value,
            signature: (!signature.is_empty()).then_some(signature),
        };
        self.apply_player_skin_change(uuid, Some(prop))
    }

    fn clear_player_skin(&self, uuid: Uuid) -> bool {
        self.apply_player_skin_change(uuid, None)
    }

    fn get_player_skin(&self, uuid: Uuid) -> Option<(String, Option<String>)> {
        let player = self.player(uuid)?;
        let st = player.state.read();
        st.profile
            .properties
            .iter()
            .find(|p| p.name == "textures")
            .map(|p| (p.value.clone(), p.signature.clone()))
    }
}

/// Fluent builder for configuring and constructing a [`Server`].
pub struct ServerBuilder {
    config: ServerConfig,
    config_path: PathBuf,
    plugins: Vec<Box<dyn Plugin>>,
    fallback_plugins: Vec<Box<dyn Plugin>>,
    world_dir: Option<PathBuf>,
    level_world_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    persist_disk: bool,
    scan_dynamic_plugins: bool,
    auth_provider: Option<Arc<dyn SessionVerifier>>,
}

impl ServerBuilder {
    /// Starts building a new server with the given [`ServerConfig`].
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config,
            config_path: PathBuf::from("server.toml"),
            plugins: Vec::new(),
            fallback_plugins: Vec::new(),
            world_dir: None,
            level_world_dir: None,
            data_dir: None,
            persist_disk: true,
            scan_dynamic_plugins: true,
            auth_provider: None,
        }
    }

    /// Sets the configuration file path used by `/ac reload`.
    pub fn with_config_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.config_path = path.into();
        self
    }

    /// Sets the server data directory used for persisting `ops.json` and `banned-players.json`.
    pub fn with_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(dir.into());
        self
    }

    /// Registers a statically linked [`Plugin`] instance.
    pub fn with_plugin(mut self, plugin: Box<dyn Plugin>) -> Self {
        self.plugins.push(plugin);
        self
    }

    /// Registers a statically linked [`Plugin`] only if no plugin with the same ID was
    /// already loaded (e.g., from the dynamic `plugins/` directory).
    pub fn with_fallback_plugin(mut self, plugin: Box<dyn Plugin>) -> Self {
        self.fallback_plugins.push(plugin);
        self
    }

    /// Overrides the default world's Anvil directory and enables disk persistence.
    pub fn with_world_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.world_dir = Some(dir.into());
        self.persist_disk = true;
        self
    }

    /// Overrides `config.world.level_name`'s Anvil directory without displacing `lobby_world`.
    pub fn with_level_world_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.level_world_dir = Some(dir.into());
        self.persist_disk = true;
        self
    }

    /// Disables Anvil disk persistence (useful for ephemeral test servers).
    pub fn without_disk_persistence(mut self) -> Self {
        self.persist_disk = false;
        self
    }

    /// Disables scanning `config.plugins.directory` for dynamic `cdylib` plugins.
    pub fn without_dynamic_plugins(mut self) -> Self {
        self.scan_dynamic_plugins = false;
        self
    }

    /// Sets a custom [`SessionVerifier`] for online-mode authentication.
    pub fn with_auth_provider(mut self, provider: Arc<dyn SessionVerifier>) -> Self {
        self.auth_provider = Some(provider);
        self
    }

    /// Builds the [`Server`], initializes the multi-world manager, anticheat engine, and plugins,
    /// and returns it ready to [`Server::start`].
    pub fn build(self) -> anyhow::Result<Server> {
        self.config
            .validate()
            .map_err(|e| {
                if self.config.language.is_en() {
                    anyhow::anyhow!("Server config validation failed: {e}")
                } else {
                    anyhow::anyhow!("服务端配置校验失败：{e}")
                }
            })?;
        let default_world_name = self
            .config
            .world
            .lobby_world
            .clone()
            .unwrap_or_else(|| self.config.world.level_name.clone());
        let level_world_name = self.config.world.level_name.clone();

        let worlds = Arc::new(WorldManager::new());
        let level_generator = build_world_generator(
            &self.config.world.level_type,
            self.config.world.seed,
            self.config.world.generate_structures,
        );
        let has_explicit_world_dir = self.world_dir.is_some();
        let lobby_map_candidate =
            PathBuf::from(&self.config.world.maps_dir).join(&default_world_name);
        let fallback_maps_candidate = PathBuf::from("maps").join(&default_world_name);
        let resolved_lobby_dir = if lobby_map_candidate.join("region").is_dir() {
            Some(lobby_map_candidate.clone())
        } else if self.config.world.lobby_world.is_some()
            && fallback_maps_candidate.join("region").is_dir()
        {
            Some(fallback_maps_candidate)
        } else if lobby_map_candidate.is_dir() {
            Some(lobby_map_candidate.clone())
        } else {
            None
        };

        let default_dir = if let Some(explicit) = self.world_dir {
            Some(explicit)
        } else if default_world_name == level_world_name {
            if let Some(ref lvl_dir) = self.level_world_dir {
                Some(lvl_dir.clone())
            } else if let Some(ref lobby_dir) = resolved_lobby_dir {
                Some(lobby_dir.clone())
            } else if self.config.world.lobby_world.is_some() {
                Some(lobby_map_candidate.clone())
            } else {
                Some(PathBuf::from(&default_world_name))
            }
        } else if let Some(ref lobby_dir) = resolved_lobby_dir {
            Some(lobby_dir.clone())
        } else if self.config.world.lobby_world.is_some() {
            Some(lobby_map_candidate.clone())
        } else {
            Some(PathBuf::from(&default_world_name))
        };

        let is_dedicated_void_lobby = self.config.world.lobby_world.is_some()
            && !has_explicit_world_dir
            && default_dir
                .as_ref()
                .is_some_and(|d| d.join("region").is_dir());
        let default_generator: Arc<dyn WorldGenerator> = if is_dedicated_void_lobby {
            Arc::new(EmptyGenerator::new())
        } else {
            Arc::clone(&level_generator)
        };

        let default_storage = if self.persist_disk {
            default_dir.map(AnvilStorage::new)
        } else if is_dedicated_void_lobby {
            default_dir
                .filter(|d| d.join("region").is_dir())
                .map(AnvilStorage::new)
        } else {
            None
        };

        let default_world = if is_dedicated_void_lobby {
            Arc::new(World::new_readonly(
                &default_world_name,
                default_generator,
                default_storage,
                self.config.world.difficulty,
                Dimension::Overworld,
            ))
        } else {
            Arc::new(World::new(
                &default_world_name,
                default_generator,
                default_storage,
                self.config.world.difficulty,
                Dimension::Overworld,
            ))
        };
        if self.config.world.lobby_world.is_none()
            && (self.config.world.spawn_x, self.config.world.spawn_y, self.config.world.spawn_z)
                != (0, 64, 0)
            && (0..256).contains(&self.config.world.spawn_y)
        {
            default_world.set_spawn_location(Location::new(
                self.config.world.spawn_x as f64 + 0.5,
                self.config.world.spawn_y as f64,
                self.config.world.spawn_z as f64 + 0.5,
                0.0,
                0.0,
                true,
            ));
        }
        worlds.register_world(&default_world_name, default_world);

        if default_world_name != level_world_name {
            if let Some(lvl_dir) = self.level_world_dir {
                let storage = self.persist_disk.then(|| AnvilStorage::new(lvl_dir));
                let level_world = Arc::new(World::new(
                    &level_world_name,
                    level_generator,
                    storage,
                    self.config.world.difficulty,
                    Dimension::Overworld,
                ));
                worlds.register_world(&level_world_name, level_world);
            }
        }

        let mut plugin_manager = PluginManager::new();
        for plugin in self.plugins {
            plugin_manager.register_static(plugin)?;
        }

        let plugins_dir = PathBuf::from(&self.config.plugins.directory);
        if self.config.plugins.enabled && self.scan_dynamic_plugins && plugins_dir.is_dir() {
            for res in plugin_manager.load_directory(&plugins_dir) {
                match res {
                    Ok(meta) => {
                        tracing::info!(
                            plugin_id = %meta.id,
                            version = %meta.version,
                            "{}",
                            self.config
                                .language
                                .tr("已加载动态插件", "Loaded dynamic plugin")
                        );
                    }
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            "{}",
                            self.config
                                .language
                                .tr("加载动态插件失败", "Failed to load dynamic plugin")
                        );
                    }
                }
            }
        }

        for plugin in self.fallback_plugins {
            let id = plugin.metadata().id;
            if !plugin_manager
                .loaded_metadata()
                .iter()
                .any(|m| m.id == id)
            {
                plugin_manager.register_static(plugin)?;
            }
        }

        let events = Arc::clone(plugin_manager.events());
        let commands_reg = Arc::clone(plugin_manager.commands());
        let scheduler = Arc::clone(plugin_manager.scheduler());
        let permissions = Arc::clone(plugin_manager.permissions());
        let services = Arc::clone(plugin_manager.services());
        let loaded_plugins_cache = plugin_manager.loaded_metadata();

        let data_dir = if self.persist_disk {
            self.data_dir
        } else {
            None
        };
        let op_names: DashMap<Uuid, String> = DashMap::new();
        let banned_uuids: DashMap<Uuid, String> = DashMap::new();
        let banned_names: DashMap<String, String> = DashMap::new();
        let ban_records: DashMap<String, PersistedBanEntry> = DashMap::new();
        let mut ops_load_failed = false;
        let mut bans_load_failed = false;

        if let Some(ref dir) = data_dir {
            let ops_res = persistence::load_persisted_permissions(dir);
            ops_load_failed = ops_res.load_failed;
            let mut op_uuids = Vec::with_capacity(ops_res.data.ops.len());
            for entry in ops_res.data.ops {
                op_uuids.push(entry.uuid);
                if let Some(name) = entry.name {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        op_names.insert(entry.uuid, trimmed.to_string());
                    }
                }
            }
            permissions.load_persisted(op_uuids, ops_res.data.player_permissions);

            let bans_res = persistence::load_persisted_bans(dir);
            bans_load_failed = bans_res.load_failed;
            for mut entry in bans_res.data {
                entry.name = entry
                    .name
                    .map(|n| n.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                if entry.uuid.is_none() && entry.name.is_none() {
                    continue;
                }
                if let Some(u) = entry.uuid {
                    banned_uuids.insert(u, entry.reason.clone());
                }
                if let Some(ref n) = entry.name {
                    banned_names.insert(n.clone(), entry.reason.clone());
                }
                if let Some(key) = ban_record_key(entry.uuid, entry.name.as_deref()) {
                    ban_records.insert(key, entry);
                }
            }
        }

        let unauth_capacity = (self.config.network.max_players as usize)
            .saturating_mul(2)
            .clamp(64, 1024);
        let unauth_semaphore = Arc::new(Semaphore::new(unauth_capacity));
        let chunk_load_threads = if self.config.performance.chunk_load_threads == 0 {
            2
        } else {
            self.config.performance.chunk_load_threads
        };
        let chunk_load_pool = Arc::new(ChunkLoadPool::new(chunk_load_threads));

        let anticheat = Arc::new(AnticheatEngine::with_language(
            self.config.anticheat.clone(),
            self.config.language,
        ));
        let rsa_keypair = RsaKeyPair::generate()?;
        let crypto_semaphore = Arc::new(Semaphore::new(16));
        let cached_favicon = load_cached_favicon(self.config.network.favicon_path.as_deref());
        let session_verifier: Arc<dyn SessionVerifier> = match self.auth_provider {
            Some(provider) => provider,
            None if self.config.network.online_mode && !self.config.bungeecord.enabled => {
                tracing::error!(
                    "online_mode = true 未配置 SessionVerifier；已启用 fail-closed 策略拒绝未验证登录。请调用 .with_auth_provider(Arc::new(MojangSessionVerifier::new())) 或将 online_mode 设为 false / 启用 BungeeCord。"
                );
                Arc::new(UnconfiguredOnlineSessionVerifier)
            }
            None => Arc::new(OfflineSessionVerifier),
        };
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (stopped_tx, stopped_rx) = watch::channel(false);

        let ac_enabled_initial = self.config.anticheat.enabled;
        let inner = Arc::new(ServerInner {
            runtime_config: RwLock::new(self.config.clone()),
            config: self.config,
            config_path: self.config_path,
            worlds,
            default_world_name,
            persist_disk: self.persist_disk,
            data_dir,
            ops_persist_lock: Mutex::new(()),
            bans_persist_lock: Mutex::new(()),
            ops_load_failed: AtomicBool::new(ops_load_failed),
            bans_load_failed: AtomicBool::new(bans_load_failed),
            op_names,
            ban_records,
            anticheat,
            anticheat_enabled: AtomicBool::new(ac_enabled_initial),
            move_flush_scratch: Mutex::new(MoveFlushScratch::default()),
            alerts_muted: DashSet::new(),
            manual_exempt: DashSet::new(),
            hidden_players: DashSet::new(),
            players: DashMap::new(),
            players_by_name: DashMap::new(),
            players_by_entity_id: DashMap::new(),
            world_players: DashMap::new(),
            pending_uuids: DashSet::new(),
            pending_names: DashSet::new(),
            quitting_uuids: Mutex::new(HashSet::new()),
            quitting_names: Mutex::new(HashSet::new()),
            banned_uuids,
            banned_names,
            unauth_conns_by_ip: DashMap::new(),
            unauth_semaphore,
            login_lock: Mutex::new(()),
            world_index_lock: Mutex::new(()),
            passenger_lock: Mutex::new(()),
            vehicle_to_passenger: DashMap::new(),
            passenger_to_vehicle: DashMap::new(),
            world_chests: DashMap::new(),
            open_chest_viewers: DashMap::new(),
            container_lid_sync: Mutex::new(ContainerLidSyncState::default()),
            has_dirty_container_lids: AtomicBool::new(false),
            chest_viewer_sync: Mutex::new(ChestViewerSyncState::default()),
            has_dirty_chest_viewers: AtomicBool::new(false),
            ender_chests: DashMap::new(),
            npcs: DashMap::new(),
            holograms: DashMap::new(),
            dropped_items: DashMap::new(),
            dropped_items_by_world: DashMap::new(),
            mobs: DashMap::new(),
            mob_prev_locations: DashMap::new(),
            objects: DashMap::new(),
            arrows: DashMap::new(),
            chunk_wire_cache: Arc::new(ChunkWireCache::new(DEFAULT_CHUNK_WIRE_CACHE_CAP)),
            chunk_load_pool,
            pending_chunk_stream_count: AtomicUsize::new(0),
            chunk_unload_in_progress: Arc::new(AtomicBool::new(false)),
            pending_visual_dirty_count: AtomicIsize::new(0),
            ping_dirty_players: DashSet::new(),
            pending_npc_tab_removal_count: AtomicUsize::new(0),
            pending_chunk_resync_count: AtomicUsize::new(0),
            entity_ids: EntityIdAllocator::new(),
            rsa_keypair,
            crypto_semaphore,
            cached_favicon,
            session_verifier,
            events,
            commands: commands_reg,
            scheduler,
            permissions,
            services,
            plugin_manager: Mutex::new(Some(plugin_manager)),
            loaded_plugins_cache,
            tps: RwLock::new(20.0),
            tick_count: AtomicU64::new(0),
            next_keep_alive_id: AtomicI32::new(1),
            active_connections: AtomicUsize::new(0),
            connections_drained: Notify::new(),
            shutdown_tx,
            shutdown_rx,
            stopped_tx,
            stopped_rx,
        });

        commands::register_builtin_commands(&inner);

        let mut pm_guard = inner.plugin_manager.lock();
        if let Some(pm) = pm_guard.as_mut() {
            pm.enable_all_with_order(
                &plugins_dir,
                Arc::clone(&inner) as Arc<dyn ServerHandle>,
                &inner.config.plugins.load_order,
            )?;
        }
        drop(pm_guard);

        Ok(Server { inner })
    }
}

/// Configured, initialized a05777MC server ready to bind and start.
pub struct Server {
    inner: Arc<ServerInner>,
}

impl Server {
    /// Returns a [`ServerHandle`] to this server before or during execution.
    pub fn handle(&self) -> Arc<dyn ServerHandle> {
        Arc::clone(&self.inner) as Arc<dyn ServerHandle>
    }

    /// Binds the TCP listener and starts the accept loop and 20 TPS game loop.
    pub fn start(self) -> anyhow::Result<RunningServer> {
        let std_listener = std::net::TcpListener::bind(&self.inner.config.network.bind_address)?;
        std_listener.set_nonblocking(true)?;
        let local_addr = std_listener.local_addr()?;
        let listener = tokio::net::TcpListener::from_std(std_listener)?;

        let lang = self.inner.config.language;
        tracing::info!(
            bind = %local_addr,
            default_world = %self.inner.default_world_name,
            multiversion = self.inner.config.multiversion.enabled,
            anticheat = self.inner.config.anticheat.enabled,
            bungeecord = self.inner.config.bungeecord.enabled,
            online_mode = self.inner.config.network.online_mode,
            lang = %lang,
            "{}",
            lang.tr(
                "a05777MC 服务器开始监听连接（支持 Minecraft 1.8.9 - 26.4.1+）",
                "a05777MC server listening for connections (Minecraft 1.8.9 - 26.4.1+)",
            )
        );

        let accept_inner = Arc::clone(&self.inner);
        let accept_handle = tokio::spawn(async move {
            run_accept_loop(accept_inner, listener).await;
        });

        let tick_inner = Arc::clone(&self.inner);
        let mut tick_handle = tokio::spawn(async move {
            run_tick_loop(tick_inner).await;
        });

        let wait_inner = Arc::clone(&self.inner);
        let lifecycle_handle = tokio::spawn(async move {
            let mut rx = wait_inner.shutdown_rx.clone();
            let tick_finished = tokio::select! {
                _ = async {
                    while !*rx.borrow() {
                        if rx.changed().await.is_err() {
                            break;
                        }
                    }
                } => false,
                tick_res = &mut tick_handle => {
                    match tick_res {
                        Err(err) => {
                            tracing::error!(
                                error = %err,
                                "主游戏循环 (run_tick_loop) 发生 panic 异常崩溃，正在触发安全停服保存！"
                            );
                        }
                        Ok(()) if !*rx.borrow() => {
                            tracing::error!(
                                "主游戏循环 (run_tick_loop) 意外退出，正在触发安全停服保存！"
                            );
                        }
                        Ok(()) => {}
                    }
                    wait_inner.request_shutdown_signal();
                    true
                }
            };

            // Kick all connected players cleanly before stopping loops.
            let shutdown_kick = wait_inner.config.language.tr(
                "§c服务器正在关闭，请稍后重新连接。",
                "§cServer is shutting down. Please reconnect shortly.",
            );
            for player in wait_inner.all_players() {
                player.kick(ChatComponent::from_legacy_str(shutdown_kick));
            }

            let _ = accept_handle.await;
            if !tick_finished {
                if let Err(err) = tick_handle.await {
                    tracing::error!(error = %err, "主游戏循环 (run_tick_loop) 退出时发生异常");
                }
            }

            // Wait briefly for in-flight connection tasks to finish disconnect cleanup and flush.
            let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                let notified = wait_inner.connections_drained.notified();
                if wait_inner.active_connections.load(Ordering::Acquire) == 0 {
                    break;
                }
                if tokio::time::timeout_at(drain_deadline, notified)
                    .await
                    .is_err()
                {
                    break;
                }
            }

            // Shut down the dedicated chunk load/unload worker pool after loops and connections
            // have finished, ensuring zero background Anvil I/O races with final `worlds.save_all()`.
            let chunk_pool_to_stop = Arc::clone(&wait_inner.chunk_load_pool);
            let _ = tokio::task::spawn_blocking(move || {
                chunk_pool_to_stop.shutdown();
            })
            .await;

            // Disable plugins (destroying plugin instances while keeping `.so` libraries loaded until
            // `ServerInner::drop`, so caller `Arc<dyn Service>` handles cannot dangle on shutdown)
            // and flush all dirty chunks across all worlds to disk.
            if let Some(pm) = wait_inner.plugin_manager.lock().as_mut() {
                pm.disable_all();
                pm.release_disabled_instances();
            }
            if wait_inner.persist_disk {
                match wait_inner.worlds.save_all() {
                    Ok(saved) => tracing::info!(
                        saved_chunks = saved,
                        "{}",
                        wait_inner
                            .config
                            .language
                            .tr("关闭时已保存世界区块", "Saved world chunks on shutdown")
                    ),
                    Err(err) => tracing::error!(
                        error = %err,
                        "{}",
                        wait_inner.config.language.tr(
                            "关闭时保存世界区块失败",
                            "Failed to save world chunks on shutdown"
                        )
                    ),
                }
                if wait_inner.data_dir.is_some() {
                    wait_inner.persist_permissions();
                    wait_inner.persist_bans();
                }
            }

            let _ = wait_inner.stopped_tx.send(true);
        });

        Ok(RunningServer {
            inner: self.inner,
            local_addr,
            lifecycle_handle: Mutex::new(Some(lifecycle_handle)),
        })
    }
}

/// Handle to a live, running a05777MC server.
pub struct RunningServer {
    inner: Arc<ServerInner>,
    local_addr: SocketAddr,
    lifecycle_handle: Mutex<Option<JoinHandle<()>>>,
}

impl RunningServer {
    /// Returns the actual bound TCP [`SocketAddr`] (useful when bound to `127.0.0.1:0`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the [`ServerHandle`] trait object.
    pub fn server_handle(&self) -> Arc<dyn ServerHandle> {
        Arc::clone(&self.inner) as Arc<dyn ServerHandle>
    }

    #[cfg(test)]
    pub(crate) fn server_inner_for_test(&self) -> Arc<ServerInner> {
        Arc::clone(&self.inner)
    }

    /// Returns the server's [`EventBus`].
    pub fn plugin_events(&self) -> Arc<EventBus> {
        Arc::clone(&self.inner.events)
    }

    /// Returns the server's [`CommandRegistry`].
    pub fn plugin_commands(&self) -> Arc<CommandRegistry> {
        Arc::clone(&self.inner.commands)
    }

    /// Returns the server's [`PermissionProvider`].
    pub fn permissions(&self) -> Arc<dyn PermissionProvider> {
        Arc::clone(&self.inner.permissions) as Arc<dyn PermissionProvider>
    }

    /// Returns the concrete [`DefaultPermissionManager`] for op/permission management.
    pub fn permission_manager(&self) -> Arc<DefaultPermissionManager> {
        Arc::clone(&self.inner.permissions)
    }

    /// Returns the server's cross-`cdylib` [`ServiceRegistry`].
    pub fn services(&self) -> Arc<ServiceRegistry> {
        Arc::clone(&self.inner.services)
    }

    /// Returns the server's default [`World`].
    pub fn world(&self) -> Arc<World> {
        self.inner.default_world()
    }

    /// Returns the multi-world [`WorldManager`].
    pub fn world_manager(&self) -> Arc<WorldManager> {
        Arc::clone(&self.inner.worlds)
    }

    /// Returns the core [`AnticheatEngine`].
    pub fn anticheat(&self) -> Arc<AnticheatEngine> {
        Arc::clone(&self.inner.anticheat)
    }

    /// Bans a player by UUID and/or username and persists `banned-players.json` if configured.
    pub fn ban_player(&self, uuid: Option<Uuid>, name: Option<&str>, reason: &str, source: &str) {
        self.inner.ban_player(uuid, name, reason, source);
    }

    /// Unbans a player by UUID string or username and persists `banned-players.json` if configured.
    pub fn unban_player(&self, target: &str) -> Option<PersistedBanEntry> {
        self.inner.unban_player(target)
    }

    /// Returns a deterministically sorted snapshot of all active player bans.
    pub fn list_bans(&self) -> Vec<PersistedBanEntry> {
        self.inner.list_bans()
    }

    /// Promotes `uuid` to server operator and persists `ops.json` if configured.
    pub fn add_op_and_persist(&self, uuid: Uuid, name: Option<String>) {
        self.inner.add_op_and_persist(uuid, name);
    }

    /// Demotes `uuid` from server operator and persists `ops.json` if configured.
    pub fn remove_op_and_persist(&self, uuid: Uuid) -> bool {
        self.inner.remove_op_and_persist(uuid)
    }

    /// Persists the current operator list and per-player permissions to `ops.json` if configured.
    pub fn persist_permissions(&self) {
        self.inner.persist_permissions();
    }

    /// Initiates a graceful server shutdown without waiting for completion.
    pub fn shutdown(&self) {
        self.inner.request_shutdown_signal();
    }

    /// Returns `true` if graceful server shutdown has been initiated.
    pub fn is_shutting_down(&self) -> bool {
        self.inner.is_shutting_down()
    }

    /// Waits asynchronously until the server has stopped, disabled all plugins, and saved chunks.
    pub async fn wait_stopped(&self) {
        let mut rx = self.inner.stopped_rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
        let handle = self.lifecycle_handle.lock().take();
        if let Some(h) = handle {
            let _ = h.await;
        }
    }
}

fn build_world_generator(
    name: &str,
    seed: i64,
    generate_structures: bool,
) -> Arc<dyn WorldGenerator> {
    if name.trim().eq_ignore_ascii_case("empty") {
        Arc::new(EmptyGenerator::new())
    } else {
        create_generator_with_structures(name, seed, generate_structures)
    }
}

async fn run_accept_loop(server: Arc<ServerInner>, listener: tokio::net::TcpListener) {
    let mut shutdown_rx = server.shutdown_rx.clone();
    let max_concurrent_conns = (server.config.network.max_players as usize)
        .saturating_mul(4)
        .clamp(64, 4096);
    let conn_semaphore = Arc::new(Semaphore::new(max_concurrent_conns));

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, peer_addr)) => {
                        let Some(unauth_guard) = server.try_acquire_unauth_conn(peer_addr.ip()) else {
                            tracing::debug!(
                                peer = %peer_addr,
                                "Dropping unauthenticated connection: per-IP or pre-auth limit reached"
                            );
                            drop(stream);
                            continue;
                        };
                        let Ok(conn_permit) = Arc::clone(&conn_semaphore).try_acquire_owned() else {
                            tracing::debug!(
                                peer = %peer_addr,
                                "Dropping connection: global concurrent connection limit reached"
                            );
                            drop(unauth_guard);
                            drop(stream);
                            continue;
                        };
                        let _ = stream.set_nodelay(true);
                        let conn_server = Arc::clone(&server);
                        tokio::spawn(async move {
                            let _conn_permit = conn_permit;
                            if let Err(err) = connection::handle_connection(
                                conn_server,
                                stream,
                                peer_addr,
                                Some(unauth_guard),
                            )
                            .await
                            {
                                tracing::debug!(peer = %peer_addr, error = %err, "connection closed");
                            }
                        });
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "TCP 接收连接异常");
                        // Back off briefly on transient EMFILE/ENFILE errors to avoid 100% CPU busy-spin.
                        tokio::select! {
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                        }
                    }
                }
            }
        }
    }
}

async fn run_tick_loop(server: Arc<ServerInner>) {
    let target_tps = server.config.performance.tps.max(1) as u64;
    let tick_ms = (1000 / target_tps).max(1);
    let mut interval = tokio::time::interval(Duration::from_millis(tick_ms));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut shutdown_rx = server.shutdown_rx.clone();
    let mut tick_count: u64 = 0;
    let mut tick_timestamps: VecDeque<Instant> = VecDeque::with_capacity(101);
    let auto_save_ticks = server.config.world.auto_save_interval_secs.saturating_mul(target_tps);
    let auto_save_in_progress = Arc::new(AtomicBool::new(false));
    let timeout_secs = server.config.network.read_timeout_secs.max(30);
    let server_handle: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = interval.tick() => {
                if *shutdown_rx.borrow() {
                    break;
                }

                tick_count += 1;
                server.tick_count.store(tick_count, Ordering::Relaxed);

                let now = Instant::now();
                tick_timestamps.push_back(now);
                if tick_timestamps.len() > 20 {
                    if let Some(oldest) = tick_timestamps.pop_front() {
                        let elapsed = now.duration_since(oldest).as_secs_f64();
                        if elapsed > 0.0 {
                            let measured = (tick_timestamps.len() as f64 / elapsed).min(target_tps as f64);
                            *server.tps.write() = measured;
                        }
                    }
                }

                // 1. Advance world age and time of day across all loaded worlds.
                server.worlds.tick_all();

                // Snapshot online players ONCE per tick for all per-tick subsystems.
                let tick_players = server.all_players();

                // 1a-0. Flush coalesced 20 Hz player movement & rotation updates.
                flush_dirty_player_movements_with_snapshot(&server, &tick_players);

                // 1a-1. Flush coalesced 20 Hz player swing animations & metadata changes.
                server.flush_dirty_player_visuals_with_snapshot(&tick_players);

                // 1a-2. Flush coalesced 20 Hz container lid animations & shared chest viewer updates.
                if server.has_dirty_container_lids.load(Ordering::Acquire) {
                    server.flush_dirty_container_lids();
                }
                if server.has_dirty_chest_viewers.load(Ordering::Acquire) {
                    server.flush_dirty_chest_viewers();
                }

                // 1a. Tick player vitals (i-frames, potion effects & expiry, natural regen, active item use).
                tick_player_vitals_with_snapshot(&server, tick_count, &tick_players);

                // 1b. Tick server-simulated arrows at 20 Hz (lock-free substeps + spatial player buckets).
                tick_arrows_with_snapshot(&server, &tick_players);

                // 1c. Tick dropped items at full 20 Hz (spatial chunk buckets + throttled rest/merge checks).
                tick_dropped_items_with_snapshot(&server, tick_count, &tick_players);

                // 1d. Flush delayed legacy (< 1.19.3) NPC Tablist removals (guarded by fast counter).
                if server.pending_npc_tab_removal_count.load(Ordering::Acquire) > 0 {
                    flush_pending_npc_tab_removals_with_snapshot(&server, tick_count, &tick_players);
                }

                // 1e. Flush any coalesced ClientSettings view-distance chunk resyncs (guarded by fast counter).
                if server.pending_chunk_resync_count.load(Ordering::Acquire) > 0 {
                    flush_due_chunk_resyncs_with_snapshot(&server, now, &tick_players);
                }

                // 1f. Flush tick-budgeted incremental chunk streaming queues (guarded by fast counter).
                if server.pending_chunk_stream_count.load(Ordering::Acquire) > 0 {
                    flush_pending_chunk_streams_with_snapshot(&server, &tick_players);
                }

                // 2. Periodic TimeUpdate & batched UpdateLatency every 20 ticks (1 second).
                if tick_count.is_multiple_of(20) {
                    if !tick_players.is_empty() {
                        let world_entries: Vec<(String, Vec<Arc<ConnectedPlayer>>)> = server
                            .world_players
                            .iter()
                            .map(|e| (e.key().clone(), e.value().read().values().cloned().collect()))
                            .collect();
                        for (wname, viewers) in world_entries {
                            if viewers.is_empty() {
                                continue;
                            }
                            if let Some(world) = server.worlds.get_world(&wname) {
                                ServerInner::send_packet_to_viewers(
                                    &viewers,
                                    PlayClientbound::TimeUpdate {
                                        world_age: world.world_age(),
                                        time_of_day: world.time_of_day(),
                                    },
                                    false,
                                );
                            }
                        }
                    }
                    flush_dirty_pings(&server, &tick_players);
                }

                // 3. Staggered KeepAlive every 30 ticks (1.5s per player, spread evenly across 30 ticks)
                //    + read timeout check.
                for player in &tick_players {
                    let phase = tick_count.wrapping_add(player.entity_id.0.max(0) as u64);
                    if !phase.is_multiple_of(30) {
                        continue;
                    }
                    let timed_out = player.last_keep_alive_ack.read().elapsed()
                        > Duration::from_secs(timeout_secs);
                    if timed_out {
                        player.kick(ChatComponent::from_legacy_str(
                            server.config.language.tr(
                                "§c连接超时（心跳无响应），已断开连接。",
                                "§cTimed out (no KeepAlive response).",
                            ),
                        ));
                        continue;
                    }
                    let ka_id = server.next_keep_alive_id();
                    {
                        let mut pending = player.pending_keep_alives.write();
                        if pending.len() >= 8 {
                            pending.pop_front();
                        }
                        pending.push_back((ka_id, now));
                    }
                    player.send(PlayClientbound::KeepAlive {
                        keep_alive_id: ka_id,
                    });
                }

                // 3a. Staggered high-density player tracker refresh (every 40 ticks / 2s per player)
                //     so stationary viewers capped at 64 distant players promptly discover approaching
                //     players without waiting for a chunk-boundary crossing.
                if tick_players.len() > HIGH_DENSITY_PLAYER_THRESHOLD {
                    for player in &tick_players {
                        let phase = tick_count.wrapping_add(player.entity_id.0.max(0) as u64);
                        if !phase.is_multiple_of(40) {
                            continue;
                        }
                        let world = player.world.read().clone();
                        if server.world_player_count(&world) > HIGH_DENSITY_PLAYER_THRESHOLD {
                            server.sync_viewer_players_for_current_state(player);
                        }
                    }
                }

                // 3b. Staggered intra-chunk 3D NPC tracking refresh (every 10 ticks / 0.5s per player)
                //     so players walking, bridging, or falling within a single chunk into <= 48 blocks
                //     promptly spawn NPCs and players moving beyond 56 blocks despawn distant NPCs.
                if !server.npcs.is_empty() {
                    for player in &tick_players {
                        let phase = tick_count.wrapping_add(player.entity_id.0.max(0) as u64);
                        if phase.is_multiple_of(10) {
                            server.sync_viewer_npcs(player);
                        }
                    }
                }

                // 4. Anticheat tick decay + exempt timers.
                server.anticheat.tick_decay(tick_count);

                // 5. Plugin scheduler & ServerTickEvent.
                server.scheduler.tick(tick_count, server_handle.as_ref());
                server.events.fire(&mut ServerTickEvent { tick: tick_count });

                // 6. Periodic auto-save across all worlds offloaded to blocking pool (non-overlapping).
                if server.persist_disk
                    && auto_save_ticks > 0
                    && tick_count.is_multiple_of(auto_save_ticks)
                    && auto_save_in_progress
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    let worlds_ref = Arc::clone(&server.worlds);
                    let save_flag = Arc::clone(&auto_save_in_progress);
                    tokio::task::spawn_blocking(move || {
                        struct FlagReset(Arc<AtomicBool>);
                        impl Drop for FlagReset {
                            fn drop(&mut self) {
                                self.0.store(false, Ordering::Release);
                            }
                        }
                        let _reset = FlagReset(save_flag);
                        if let Err(err) = worlds_ref.save_all() {
                            tracing::error!(error = %err, "定时自动保存世界失败");
                        }
                    });
                }

                // 7. Periodic background idle chunk GC sweep offloaded onto `chunk_load_pool`.
                if tick_count.is_multiple_of(CHUNK_UNLOAD_SWEEP_INTERVAL_TICKS) {
                    schedule_idle_chunk_sweep(&server);
                }
            }
        }
    }
}

/// Flushes coalesced 20 Hz movement and look updates for all players marked dirty since the last tick.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn flush_dirty_player_movements(server: &ServerInner) {
    let players = server.all_players();
    flush_dirty_player_movements_with_snapshot(server, &players);
}

fn flush_dirty_player_movements_with_snapshot(
    server: &ServerInner,
    players: &[Arc<ConnectedPlayer>],
) {
    if players.is_empty() {
        return;
    }

    let ac_enabled = server.is_anticheat_enabled();
    let (pvp_enabled, disabled_worlds): (bool, Vec<String>) = if ac_enabled {
        let cfg = server.runtime_config.read();
        if cfg.world.pvp {
            let dw = if cfg.anticheat.disabled_worlds.is_empty() {
                Vec::new()
            } else {
                cfg.anticheat.disabled_worlds.clone()
            };
            (true, dw)
        } else {
            (false, Vec::new())
        }
    } else {
        (false, Vec::new())
    };
    let lobby_world = server.config.world.lobby_world.as_deref();
    let cur_tick = server.current_tick();
    let has_hidden = !server.hidden_players.is_empty();

    let mut scratch = server.move_flush_scratch.lock();
    let MoveFlushScratch {
        recipients,
        encoded_buckets,
        frame_slab,
        viewer_batches,
        viewer_destroys,
    } = &mut *scratch;
    recipients.clear();
    encoded_buckets.clear();
    viewer_batches.clear();
    viewer_destroys.clear();
    if recipients.capacity() < HIGH_DENSITY_MAX_TRACKED_PLAYERS {
        recipients.reserve(HIGH_DENSITY_MAX_TRACKED_PLAYERS - recipients.capacity());
    }
    if encoded_buckets.capacity() < 4 {
        encoded_buckets.reserve(4 - encoded_buckets.capacity());
    }
    if frame_slab.capacity() < 4096 {
        *frame_slab = BytesMut::with_capacity(4096);
    }

    for player in players {
        if !player.movement_dirty.load(Ordering::Acquire) {
            continue;
        }
        if player.disconnect_flag.load(Ordering::Acquire) {
            player.movement_dirty.store(false, Ordering::Release);
            continue;
        }
        let uuid = player.profile.uuid;

        // Strict lock order: `last_synced_move -> world -> state`.
        // Holding `last_synced_move` across the `(world, state)` read and `teleport_seq` check
        // guarantees a concurrent teleport / setback / world transfer cannot advance `player.state`
        // and `last_synced_move` before we write back a stale anchor or broadcast old coordinates.
        let (
            loc,
            prev_fx,
            prev_fy,
            prev_fz,
            new_fx,
            new_fy,
            new_fz,
            yaw_b,
            pitch_b,
            dx,
            dy,
            dz,
            yaw_changed,
            rot_changed,
            force_tp,
            tp_seq_before,
            combat_tx_world_allowed,
        ) = {
            let mut synced = player.last_synced_move.lock();
            if !player.movement_dirty.swap(false, Ordering::AcqRel) {
                continue;
            }
            if player.is_dead.load(Ordering::Acquire) {
                continue;
            }
            let tp_seq_before = player.teleport_seq.load(Ordering::Acquire);
            let (world_matches, loc, combat_tx_world_allowed) = {
                let w = player.world.read();
                let st = player.state.read();
                let allowed = ac_enabled
                    && pvp_enabled
                    && lobby_world.is_none_or(|lw| lw != w.as_str())
                    && (disabled_worlds.is_empty()
                        || !disabled_worlds
                            .iter()
                            .any(|dw| dw.trim().eq_ignore_ascii_case(w.as_str())));
                (*w == synced.world, st.location, allowed)
            };
            if player.teleport_seq.load(Ordering::Acquire) != tp_seq_before || !world_matches {
                // Concurrent teleport/setback/world switch in flight: do NOT clobber `synced`
                // or broadcast stale pre-teleport / cross-world coordinates.
                continue;
            }

            let (new_fx, new_fy, new_fz) = loc.fixed_point_xyz();
            let yaw_b = loc.yaw_byte();
            let pitch_b = loc.pitch_byte();
            let prev_fx = synced.fx;
            let prev_fy = synced.fy;
            let prev_fz = synced.fz;
            let dx = i64::from(new_fx) - i64::from(prev_fx);
            let dy = i64::from(new_fy) - i64::from(prev_fy);
            let dz = i64::from(new_fz) - i64::from(prev_fz);
            let yaw_changed = yaw_b != synced.yaw_b;
            let pitch_changed = pitch_b != synced.pitch_b;
            let force_tp = synced.force_teleport;

            synced.fx = new_fx;
            synced.fy = new_fy;
            synced.fz = new_fz;
            synced.yaw_b = yaw_b;
            synced.pitch_b = pitch_b;
            synced.force_teleport = false;

            (
                loc,
                prev_fx,
                prev_fy,
                prev_fz,
                new_fx,
                new_fy,
                new_fz,
                yaw_b,
                pitch_b,
                dx,
                dy,
                dz,
                yaw_changed,
                yaw_changed || pitch_changed,
                force_tp,
                tp_seq_before,
                combat_tx_world_allowed,
            )
        };

        player.last_fx.store(new_fx, Ordering::Relaxed);
        player.last_fy.store(new_fy, Ordering::Relaxed);
        player.last_fz.store(new_fz, Ordering::Relaxed);

        let fixed_moved = dx != 0 || dy != 0 || dz != 0;
        if !fixed_moved && !rot_changed && !force_tp {
            continue;
        }
        let track_combat_tx = combat_tx_world_allowed && (fixed_moved || force_tp);

        // Build the 1 or 2 movement packets to combine into ONE pre-framed wire slice per protocol.
        let mut pkt_storage: [Option<PlayClientbound>; 2] = [None, None];
        let pkt_count: usize;
        let low_priority: bool;

        if fixed_moved || force_tp {
            let sync_step = player.move_sync_counter.fetch_add(1, Ordering::Relaxed) + 1;
            let force_absolute_teleport =
                force_tp || sync_step.is_multiple_of(ENTITY_TELEPORT_RESYNC_INTERVAL);
            if !force_absolute_teleport
                && (-128..=127).contains(&dx)
                && (-128..=127).contains(&dy)
                && (-128..=127).contains(&dz)
            {
                low_priority = true;
                if rot_changed {
                    pkt_storage[0] = Some(PlayClientbound::EntityLookAndRelativeMove {
                        entity_id: player.entity_id,
                        delta_x: dx as i8,
                        delta_y: dy as i8,
                        delta_z: dz as i8,
                        yaw: yaw_b,
                        pitch: pitch_b,
                        on_ground: loc.on_ground,
                    });
                    if yaw_changed {
                        pkt_storage[1] = Some(PlayClientbound::EntityHeadLook {
                            entity_id: player.entity_id,
                            head_yaw: yaw_b,
                        });
                        pkt_count = 2;
                    } else {
                        pkt_count = 1;
                    }
                } else {
                    pkt_storage[0] = Some(PlayClientbound::EntityRelativeMove {
                        entity_id: player.entity_id,
                        delta_x: dx as i8,
                        delta_y: dy as i8,
                        delta_z: dz as i8,
                        on_ground: loc.on_ground,
                    });
                    pkt_count = 1;
                }
            } else {
                low_priority = false;
                pkt_storage[0] = Some(PlayClientbound::EntityTeleport {
                    entity_id: player.entity_id,
                    x: new_fx,
                    y: new_fy,
                    z: new_fz,
                    yaw: yaw_b,
                    pitch: pitch_b,
                    on_ground: loc.on_ground,
                });
                if yaw_changed || force_tp {
                    pkt_storage[1] = Some(PlayClientbound::EntityHeadLook {
                        entity_id: player.entity_id,
                        head_yaw: yaw_b,
                    });
                    pkt_count = 2;
                } else {
                    pkt_count = 1;
                }
            }
        } else {
            low_priority = true;
            pkt_storage[0] = Some(PlayClientbound::EntityLook {
                entity_id: player.entity_id,
                yaw: yaw_b,
                pitch: pitch_b,
                on_ground: loc.on_ground,
            });
            if yaw_changed {
                pkt_storage[1] = Some(PlayClientbound::EntityHeadLook {
                    entity_id: player.entity_id,
                    head_yaw: yaw_b,
                });
                pkt_count = 2;
            } else {
                pkt_count = 1;
            }
        }

        // Snapshot ONLY the viewers actually tracking `player` directly from `player.tracked_by`
        // (zero `players_in_world` scan, zero per-viewer `tracked_players.lock()`, zero
        // `hidden_players` probes when empty).
        recipients.clear();
        {
            let trackers = player.tracked_by.lock();
            if trackers.is_empty() {
                continue;
            }
            for viewer in trackers.values() {
                if viewer.disconnect_flag.load(Ordering::Acquire) {
                    continue;
                }
                if has_hidden && server.hidden_players.contains(&(viewer.profile.uuid, uuid)) {
                    continue;
                }
                recipients.push(Arc::clone(viewer));
            }
        }
        if recipients.is_empty() {
            continue;
        }

        // Final teleport_seq guard right before emitting so a racing teleport cannot be followed
        // by a stale pre-teleport relative move.
        if player.teleport_seq.load(Ordering::Acquire) != tp_seq_before {
            continue;
        }

        let first_pkt = pkt_storage[0].as_ref().unwrap();
        let pkt_refs: [&PlayClientbound; 2] = [
            first_pkt,
            pkt_storage[1].as_ref().unwrap_or(first_pkt),
        ];
        let batch_slice = &pkt_refs[..pkt_count];

        encoded_buckets.clear();
        for viewer in recipients.iter() {
            let proto = viewer.protocol_version;
            let threshold = viewer.compression_threshold;
            let bucket_idx = if let Some(idx) = encoded_buckets
                .iter()
                .position(|&(p, t, _)| p == proto && t == threshold)
            {
                idx
            } else {
                if frame_slab.capacity() < 128 {
                    *frame_slab = BytesMut::with_capacity(4096);
                }
                let encoded = preframe_stateless_packets_into(
                    ProtocolVersion { protocol: proto },
                    threshold,
                    batch_slice,
                    frame_slab,
                )
                .map(|()| Arc::new(frame_slab.split().freeze()));
                encoded_buckets.push((proto, threshold, encoded));
                encoded_buckets.len() - 1
            };
            let mut swapped_prev_tick: Option<u64> = None;
            let eligible_viewer = track_combat_tx
                && !viewer.is_dead.load(Ordering::Acquire)
                && !viewer.is_spectator.load(Ordering::Relaxed);
            let new_within_12 = eligible_viewer
                && is_within_fx_radius_sq(
                    viewer,
                    new_fx,
                    new_fy,
                    new_fz,
                    COMBAT_TX_MOVE_RADIUS_FX_SQ,
                );
            let crossed_out_12 = eligible_viewer
                && !new_within_12
                && is_within_fx_radius_sq(
                    viewer,
                    prev_fx,
                    prev_fy,
                    prev_fz,
                    COMBAT_TX_MOVE_RADIUS_FX_SQ,
                );
            let record_combat_update = new_within_12
                && viewer_batches
                    .get(&viewer.profile.uuid)
                    .map_or(0, |(_, updates)| updates.len())
                    < MAX_COMBAT_ENTITY_UPDATES_PER_TICK;
            if record_combat_update {
                let prev = viewer.last_entity_tx_tick.swap(cur_tick, Ordering::AcqRel);
                if prev != cur_tick {
                    swapped_prev_tick = Some(prev);
                    if prev == u64::MAX || prev.saturating_add(1) != cur_tick {
                        viewer.try_send_tx_boundary(TxEvent::PingMarker);
                    }
                }
            }
            let sent_ok = if let Some(ref frame) = encoded_buckets[bucket_idx].2 {
                if !frame.is_empty() {
                    if low_priority {
                        viewer.send_preframed_low_priority_checked(Arc::clone(frame))
                    } else {
                        viewer.send_preframed_checked(Arc::clone(frame))
                    }
                } else {
                    false
                }
            } else {
                let mut all_ok = true;
                for pkt in batch_slice {
                    if let Err(is_full) = viewer.try_send((*pkt).clone()) {
                        all_ok = false;
                        if is_full {
                            viewer.handle_outbound_full(false);
                        }
                    }
                }
                all_ok
            };
            if record_combat_update {
                if sent_ok {
                    let entry = viewer_batches
                        .entry(viewer.profile.uuid)
                        .or_insert_with(|| (Arc::clone(viewer), Vec::with_capacity(4)));
                    entry.1.push(EntityPosUpdate {
                        entity_id: player.entity_id.0,
                        fx: new_fx,
                        fy: new_fy,
                        fz: new_fz,
                        is_teleport: force_tp,
                    });
                } else if let Some(prev) = swapped_prev_tick {
                    if !viewer_batches.contains_key(&viewer.profile.uuid) {
                        viewer.last_entity_tx_tick.store(prev, Ordering::Release);
                    }
                }
            } else if crossed_out_12 && sent_ok {
                let entry = viewer_destroys
                    .entry(viewer.profile.uuid)
                    .or_insert_with(|| (Arc::clone(viewer), Vec::with_capacity(2)));
                entry.1.push(player.entity_id.0);
            }
        }
    }

    // Drop transient `Arc<ConnectedPlayer>` / `Arc<Bytes>` handles while retaining scratch capacities.
    recipients.clear();
    encoded_buckets.clear();
    for (_, (viewer, updates)) in viewer_batches.drain() {
        if !updates.is_empty()
            && !viewer.try_send_tx_boundary_checked(TxEvent::EntityPosBatch(updates))
        {
            viewer
                .last_entity_tx_tick
                .store(u64::MAX, Ordering::Release);
        }
    }
    for (_, (viewer, eids)) in viewer_destroys.drain() {
        if !eids.is_empty() {
            viewer.try_send_tx_boundary(TxEvent::EntityDestroy(eids));
        }
    }
}

/// Flushes dirty player ping updates in one batched pre-framed `PlayerListAction::UpdateLatency`
/// broadcast once per second (slashing 40,000 individual ping packets down to 200 shared frames).
pub(crate) fn flush_dirty_pings(server: &ServerInner, players: &[Arc<ConnectedPlayer>]) {
    if server.ping_dirty_players.is_empty() || players.is_empty() {
        return;
    }
    let dirty_uuids: Vec<Uuid> = server
        .ping_dirty_players
        .iter()
        .map(|entry| *entry.key())
        .collect();
    let mut batch = Vec::with_capacity(dirty_uuids.len());
    for uuid in dirty_uuids {
        server.ping_dirty_players.remove(&uuid);
        if let Some(p) = server.player(uuid) {
            let ping = p.state.read().ping;
            p.last_broadcast_ping.store(ping, Ordering::Relaxed);
            batch.push((uuid, ping));
        }
    }
    if !batch.is_empty() {
        ServerInner::send_packet_to_viewers(
            players,
            PlayClientbound::PlayerListItem(PlayerListAction::UpdateLatency(batch)),
            false,
        );
    }
}

/// Runs 20 Hz player vitals simulation: hurt i-frame countdown, potion effects (Regen, Poison,
/// Wither, Absorption expiry, swirl metadata & anticheat sync), natural health regeneration,
/// and active item consumption completion (`PlayerItemConsumeEvent`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn tick_player_vitals(server: &Arc<ServerInner>, tick_count: u64) {
    let players = server.all_players();
    tick_player_vitals_with_snapshot(server, tick_count, &players);
}

fn tick_player_vitals_with_snapshot(
    server: &Arc<ServerInner>,
    tick_count: u64,
    players: &[Arc<ConnectedPlayer>],
) {
    for player in players {
        if player.is_dead.load(Ordering::Acquire) {
            continue;
        }
        let uuid = player.profile.uuid;

        // 1. Decrement hurt invulnerability frames.
        player.hurt_state.lock().tick();

        // 2. Sweep expired potion effects and collect periodic tick effects (Regen/Poison/Wither).
        let (expired_effects, regen_amp, poison_amp, wither_amp) = {
            let mut states = player.effect_states.lock();
            if states.is_empty() {
                (Vec::new(), None, None, None)
            } else {
                let mut expired = Vec::new();
                states.retain(|&eff_id, &mut (_, expires_at)| {
                    if tick_count >= expires_at {
                        expired.push(eff_id);
                        false
                    } else {
                        true
                    }
                });
                let regen = states.get(&10).map(|&(amp, _)| amp.max(0));
                let poison = states.get(&19).map(|&(amp, _)| amp.max(0));
                let wither = states.get(&20).map(|&(amp, _)| amp.max(0));
                (expired, regen, poison, wither)
            }
        };

        if !expired_effects.is_empty() {
            let world_name = player.world.read().clone();
            {
                let mut active = player.active_effects.lock();
                for &eff_id in &expired_effects {
                    active.remove(&eff_id);
                }
            }
            for &eff_id in &expired_effects {
                if eff_id == 22 {
                    *player.absorption.lock() = 0.0;
                }
                player.send(PlayClientbound::RemoveEntityEffect {
                    entity_id: player.entity_id,
                    effect_id: eff_id,
                });
                server.anticheat.remove_potion_effect(uuid, eff_id);
            }
            server.broadcast_world(
                &world_name,
                PlayClientbound::EntityMetadata {
                    entity_id: player.entity_id,
                    metadata: player.current_metadata(),
                },
            );
        }

        // Regeneration (effect 10): +1.0 HP every (50 >> amp).max(1) ticks.
        if let Some(amp) = regen_amp {
            let interval = (50u64 >> (amp.clamp(0, 31) as u32)).max(1);
            if tick_count.is_multiple_of(interval) {
                let healed = {
                    let mut st = player.state.write();
                    if st.health > 0.0 && st.health < 20.0 {
                        st.health = (st.health + 1.0).min(20.0);
                        Some((st.health, st.food, st.food_saturation))
                    } else {
                        None
                    }
                };
                if let Some((health, food, food_saturation)) = healed {
                    player.send(PlayClientbound::UpdateHealth {
                        health,
                        food,
                        food_saturation,
                    });
                }
            }
        }

        // Poison (effect 19): 1.0 HP damage (floor 1.0) every (25 >> amp).max(1) ticks.
        if let Some(amp) = poison_amp {
            let interval = (25u64 >> (amp.clamp(0, 31) as u32)).max(1);
            if tick_count.is_multiple_of(interval) {
                let (can_hurt, loc, armor_slots) = {
                    let st = player.state.read();
                    (
                        matches!(st.gamemode, GameMode::Survival | GameMode::Adventure)
                            && !st.abilities.invulnerable
                            && st.health > 1.0,
                        st.location,
                        [
                            st.inventory.get_slot(5).clone(),
                            st.inventory.get_slot(6).clone(),
                            st.inventory.get_slot(7).clone(),
                            st.inventory.get_slot(8).clone(),
                        ],
                    )
                };
                if can_hurt {
                    let resistance_amp = player.effect_amplifier(11, tick_count);
                    let reduced = combat::apply_defense_reductions(
                        1.0,
                        DamageCause::Custom,
                        player.is_sword_blocking(),
                        &armor_slots,
                        resistance_amp,
                    );
                    if reduced.is_finite()
                        && reduced > 0.0
                        && !matches!(
                            combat::peek_hurt_frames(
                                &player.hurt_state.lock(),
                                reduced,
                                DamageCause::Custom,
                            ),
                            HurtFrameDecision::Rejected
                        )
                    {
                        let mut dmg_ev = PlayerDamageEvent {
                            uuid,
                            attacker: None,
                            damage: reduced,
                            cause: DamageCause::Custom,
                            cancelled: false,
                        };
                        server.events.fire(&mut dmg_ev);
                        if !dmg_ev.cancelled
                            && dmg_ev.damage.is_finite()
                            && dmg_ev.damage > 0.0
                            && !player.is_dead.load(Ordering::Acquire)
                        {
                            let decision = combat::evaluate_hurt_frames(
                                &mut player.hurt_state.lock(),
                                dmg_ev.damage,
                                DamageCause::Custom,
                            );
                            if let HurtFrameDecision::Full { applied_damage }
                            | HurtFrameDecision::Differential { applied_damage } = decision
                            {
                                let mut remaining_dmg = applied_damage;
                                let mut absorption_changed = false;
                                {
                                    let mut abs = player.absorption.lock();
                                    if *abs > 0.0 {
                                        let absorbed = (*abs).min(remaining_dmg);
                                        *abs = (*abs - absorbed).max(0.0);
                                        remaining_dmg -= absorbed;
                                        absorption_changed = true;
                                    }
                                }
                                let (new_h, food, sat) = {
                                    let mut st = player.state.write();
                                    st.health = (st.health - remaining_dmg).max(1.0);
                                    (st.health, st.food, st.food_saturation)
                                };
                                let world_name = player.world.read().clone();
                                if absorption_changed {
                                    server.broadcast_world(
                                        &world_name,
                                        PlayClientbound::EntityMetadata {
                                            entity_id: player.entity_id,
                                            metadata: player.current_metadata(),
                                        },
                                    );
                                }
                                player.send(PlayClientbound::UpdateHealth {
                                    health: new_h,
                                    food,
                                    food_saturation: sat,
                                });
                                if matches!(decision, HurtFrameDecision::Full { .. }) {
                                    server.broadcast_world(
                                        &world_name,
                                        PlayClientbound::EntityStatus {
                                            entity_id: player.entity_id,
                                            status: 2,
                                        },
                                    );
                                    let pitch = rand::thread_rng().gen_range(0.85_f32..=1.15_f32);
                                    server.play_sound_world(
                                        &world_name,
                                        "game.player.hurt",
                                        loc,
                                        1.0,
                                        pitch,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // Wither (effect 20): 1.0 HP lethal damage every (40 >> amp).max(1) ticks.
        if let Some(amp) = wither_amp {
            let interval = (40u64 >> (amp.clamp(0, 31) as u32)).max(1);
            if tick_count.is_multiple_of(interval) {
                let can_hurt = {
                    let st = player.state.read();
                    matches!(st.gamemode, GameMode::Survival | GameMode::Adventure)
                        && !st.abilities.invulnerable
                };
                if can_hurt {
                    server.damage_player(uuid, 1.0, None, DamageCause::Custom);
                }
            }
        }

        // Void damage every 10 ticks for alive non-Spectator/non-Creative players below y = -64.0.
        if tick_count.is_multiple_of(10) && !player.is_dead.load(Ordering::Acquire) {
            let in_void = {
                let st = player.state.read();
                st.location.y < -64.0 && !matches!(st.gamemode, GameMode::Spectator | GameMode::Creative)
            };
            if in_void {
                server.damage_player(uuid, 4.0, None, DamageCause::Void);
            }
        }

        if player.is_dead.load(Ordering::Acquire) {
            continue;
        }

        // 3. Natural Health Regen: +1.0 HP every 80 ticks when 0 < health < 20 && food >= 18.
        let can_natural_regen = {
            let st = player.state.read();
            matches!(st.gamemode, GameMode::Survival | GameMode::Adventure)
                && st.health > 0.0
                && st.health < 20.0
                && st.food >= 18
        };
        if can_natural_regen {
            let should_heal = {
                let mut rt = player.regen_ticks.lock();
                *rt = rt.saturating_add(1);
                if *rt >= 80 {
                    *rt = 0;
                    true
                } else {
                    false
                }
            };
            if should_heal {
                let (health, food, food_saturation) = {
                    let mut st = player.state.write();
                    st.health = (st.health + 1.0).min(20.0);
                    (st.health, st.food, st.food_saturation)
                };
                player.send(PlayClientbound::UpdateHealth {
                    health,
                    food,
                    food_saturation,
                });
            }
        } else {
            *player.regen_ticks.lock() = 0;
        }

        // 4. ActiveItemUse slot validation & Consume completion (32 ticks).
        let active_opt = player.active_item_use.lock().clone();
        if let Some(active) = active_opt {
            let (slot_matches, gamemode) = {
                let st = player.state.read();
                let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                let held_matches = held_idx == active.slot
                    && st.inventory.get_slot(held_idx).as_ref().is_some_and(|s| {
                        !s.is_empty()
                            && s.item_id == active.item.item_id
                            && s.damage == active.item.damage
                            && s.nbt_bytes == active.item.nbt_bytes
                    });
                (held_matches, st.gamemode)
            };
            if !slot_matches || gamemode == GameMode::Spectator {
                server.clear_active_item_use(player);
            } else if let ActiveItemUseKind::Consume { duration_ticks } = active.kind {
                if tick_count >= active.started_tick.saturating_add(duration_ticks) {
                    let before_slot = player.state.read().inventory.get_slot(active.slot).clone();
                    server.clear_active_item_use(player);

                    let mut consume_ev = PlayerItemConsumeEvent {
                        uuid,
                        slot: active.slot,
                        item: active.item.clone(),
                        cancelled: false,
                    };
                    server.events.fire(&mut consume_ev);

                    let finish_sound = if matches!(consume_ev.item.item_id, 373 | 335) {
                        "random.drink"
                    } else {
                        "random.burp"
                    };

                    if consume_ev.cancelled {
                        // Only emit consume completion FX when a plugin listener (e.g. BedWars)
                        // consumed/replaced the held item itself and cancelled core fallback.
                        let after_slot =
                            player.state.read().inventory.get_slot(active.slot).clone();
                        if after_slot != before_slot {
                            let cur_world = player.world.read().clone();
                            let cur_loc = player.state.read().location;
                            player.send(PlayClientbound::EntityStatus {
                                entity_id: player.entity_id,
                                status: 9,
                            });
                            server.play_sound_world(&cur_world, finish_sound, cur_loc, 0.5, 1.0);
                        }
                    } else {
                        let consumed_ok = if gamemode == GameMode::Creative {
                            let st = player.state.read();
                            let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                            held_idx == active.slot
                                && st.inventory.get_slot(active.slot).as_ref().is_some_and(|s| {
                                    !s.is_empty()
                                        && s.item_id == active.item.item_id
                                        && s.damage == active.item.damage
                                        && s.nbt_bytes == active.item.nbt_bytes
                                })
                        } else {
                            let updated = {
                                let mut st = player.state.write();
                                let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                                if held_idx == active.slot {
                                    if let Some(mut stack) =
                                        st.inventory.get_slot(active.slot).clone()
                                    {
                                        if !stack.is_empty()
                                            && stack.item_id == active.item.item_id
                                            && stack.damage == active.item.damage
                                            && stack.nbt_bytes == active.item.nbt_bytes
                                        {
                                            stack.count -= 1;
                                            let next =
                                                if stack.count > 0 { Some(stack) } else { None };
                                            st.inventory.set_slot(active.slot, next.clone());
                                            Some(next)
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
                            if let Some(next_item) = updated {
                                let cur_world = player.world.read().clone();
                                player.send(PlayClientbound::SetSlot {
                                    window_id: 0,
                                    slot: active.slot as i16,
                                    item: next_item.clone(),
                                });
                                server.broadcast_world_except(
                                    &cur_world,
                                    uuid,
                                    PlayClientbound::EntityEquipment {
                                        entity_id: player.entity_id,
                                        slot: 0,
                                        item: next_item,
                                    },
                                );
                                true
                            } else {
                                false
                            }
                        };

                        if consumed_ok {
                            let cur_world = player.world.read().clone();
                            let cur_loc = player.state.read().location;
                            player.send(PlayClientbound::EntityStatus {
                                entity_id: player.entity_id,
                                status: 9,
                            });
                            server.play_sound_world(&cur_world, finish_sound, cur_loc, 0.5, 1.0);
                            apply_consumed_item_effect(server, player, &consume_ev.item);
                        }
                    }
                }
            }
        }
    }
}

fn apply_consumed_item_effect(
    server: &Arc<ServerInner>,
    player: &Arc<ConnectedPlayer>,
    item: &ItemStack,
) {
    let uuid = player.profile.uuid;
    match item.item_id {
        322 => {
            // Golden Apple (normal / enchanted)
            if item.damage == 1 {
                server.add_potion_effect(uuid, 10, 4, 600);
                server.add_potion_effect(uuid, 22, 0, 2400);
                server.add_potion_effect(uuid, 11, 0, 6000);
                server.add_potion_effect(uuid, 12, 0, 6000);
            } else {
                server.add_potion_effect(uuid, 10, 1, 100);
                server.add_potion_effect(uuid, 22, 0, 2400);
            }
            let (health, food, sat) = {
                let mut st = player.state.write();
                st.food = (st.food + 4).min(20);
                st.food_saturation = (st.food_saturation + 9.6).min(st.food as f32);
                (st.health, st.food, st.food_saturation)
            };
            player.send(PlayClientbound::UpdateHealth {
                health,
                food,
                food_saturation: sat,
            });
        }
        335 => {
            // Milk Bucket: clears active potion effects
            server.clear_potion_effects(uuid);
        }
        373 => {
            // Drinkable Potion: CustomPotionEffects NBT or 1.8.9 damage bits
            for (eff_id, amp, dur) in combat::potion_effects_from_item(item) {
                match eff_id {
                    6 => {
                        let heal_amt = 4.0 * (1u32 << (amp.clamp(0, 4) as u32)) as f32;
                        let (health, food, sat) = {
                            let mut st = player.state.write();
                            st.health = (st.health + heal_amt).min(20.0);
                            (st.health, st.food, st.food_saturation)
                        };
                        player.send(PlayClientbound::UpdateHealth {
                            health,
                            food,
                            food_saturation: sat,
                        });
                    }
                    7 => {
                        let dmg_amt = 6.0 * (1u32 << (amp.clamp(0, 4) as u32)) as f32;
                        server.damage_player(uuid, dmg_amt, None, DamageCause::Custom);
                    }
                    _ if dur > 0 => {
                        server.add_potion_effect(uuid, eff_id, amp, dur);
                    }
                    _ => {}
                }
            }
        }
        other => {
            if let Some((food_add, sat_add)) = combat::food_restore_values(other) {
                let (health, food, sat) = {
                    let mut st = player.state.write();
                    st.food = (st.food + food_add).min(20);
                    st.food_saturation = (st.food_saturation + sat_add).min(st.food as f32);
                    (st.health, st.food, st.food_saturation)
                };
                player.send(PlayClientbound::UpdateHealth {
                    health,
                    food,
                    food_saturation: sat,
                });
            }
        }
    }
}

/// Runs 20 Hz simulation for tracked [`ArrowEntry`] projectiles: drag `0.99`, gravity `-0.05`,
/// substepped block and player AABB collisions, Power/Punch/crit damage, knockback, and sounds.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn tick_arrows(server: &Arc<ServerInner>) {
    let players = server.all_players();
    tick_arrows_with_snapshot(server, &players);
}

fn tick_arrows_with_snapshot(server: &Arc<ServerInner>, players: &[Arc<ConnectedPlayer>]) {
    if server.arrows.is_empty() {
        return;
    }

    let mut arrow_ids: Vec<EntityId> = server.arrows.iter().map(|e| *e.key()).collect();
    arrow_ids.sort_by_key(|e| e.0);

    let pvp_enabled = server.runtime_config.read().world.pvp;
    let mut targets: Vec<(&Arc<ConnectedPlayer>, String, Location)> = Vec::new();
    if pvp_enabled {
        targets.reserve(players.len());
        for p in players {
            if p.is_dead.load(Ordering::Acquire) {
                continue;
            }
            let st = p.state.read();
            if st.gamemode == GameMode::Spectator || st.abilities.invulnerable {
                continue;
            }
            let loc = st.location;
            drop(st);
            let w = p.world.read().clone();
            targets.push((p, w, loc));
        }
    }
    let mut target_buckets: HashMap<&str, HashMap<ChunkPos, Vec<usize>>> = HashMap::new();
    for (idx, (_, w, loc)) in targets.iter().enumerate() {
        target_buckets
            .entry(w.as_str())
            .or_default()
            .entry(loc.chunk_pos())
            .or_default()
            .push(idx);
    }

    enum ArrowStepOutcome {
        Despawn(String),
        HitPlayer {
            world_name: String,
            victim_uuid: Uuid,
            victim_on_ground: bool,
            shooter_uuid: Uuid,
            impact_loc: Location,
            speed: f64,
            vx: f64,
            vz: f64,
            is_crit: bool,
            power_level: u8,
            punch_level: u8,
        },
        HitBlock {
            world_name: String,
            impact_loc: Location,
        },
        Moved {
            world_name: String,
            from: Location,
            to: Location,
            vx: f64,
            vy: f64,
            vz: f64,
        },
        None,
    }

    for eid in arrow_ids {
        // Copy arrow physics state out and DROP the DashMap shard guard BEFORE running substeps!
        let Some(mut local_arrow) = server.arrows.get(&eid).map(|e| e.value().clone()) else {
            continue;
        };

        local_arrow.age_ticks = local_arrow.age_ticks.saturating_add(1);
        let outcome = if local_arrow.age_ticks >= 1200 || local_arrow.location.y < -64.0 {
            ArrowStepOutcome::Despawn(local_arrow.world.clone())
        } else if local_arrow.in_ground {
            local_arrow.in_ground_ticks = local_arrow.in_ground_ticks.saturating_add(1);
            if local_arrow.in_ground_ticks >= 200 {
                ArrowStepOutcome::Despawn(local_arrow.world.clone())
            } else {
                if let (Some(bpos), Some(world)) = (
                    local_arrow.in_ground_block,
                    server.worlds.get_world(&local_arrow.world),
                ) {
                    if let Some(state) = world.get_block_if_loaded(bpos) {
                        if !a05777mc_world::block::is_solid(state.block_id()) {
                            local_arrow.in_ground = false;
                            local_arrow.in_ground_block = None;
                            local_arrow.in_ground_ticks = 0;
                            local_arrow.vx = 0.0;
                            local_arrow.vy = -0.05;
                            local_arrow.vz = 0.0;
                        }
                    }
                }
                ArrowStepOutcome::None
            }
        } else {
            let world_name = local_arrow.world.clone();
            let from = local_arrow.location;
            let vx = local_arrow.vx;
            let vy = local_arrow.vy;
            let vz = local_arrow.vz;
            let speed = (vx * vx + vy * vy + vz * vz).sqrt();
            let steps = ((speed / 0.25).ceil() as usize).clamp(1, 16);
            let step_x = vx / steps as f64;
            let step_y = vy / steps as f64;
            let step_z = vz / steps as f64;

            let world_opt = server.worlds.get_world(&world_name);
            let world_target_buckets = target_buckets.get(world_name.as_str());
            let mut cx = from.x;
            let mut cy = from.y;
            let mut cz = from.z;
            let mut step_outcome: Option<ArrowStepOutcome> = None;

            'substeps: for _ in 0..steps {
                cx += step_x;
                cy += step_y;
                cz += step_z;

                // Solid block collision BEFORE player AABB so arrows cannot pierce walls
                // to hit players standing behind cover.
                if let Some(ref world) = world_opt {
                    let bpos = BlockPos::new(
                        cx.floor() as i32,
                        cy.floor() as i32,
                        cz.floor() as i32,
                    );
                    if (0..256).contains(&bpos.y)
                        && world
                            .get_block_if_loaded(bpos)
                            .is_some_and(|s| a05777mc_world::block::is_solid(s.block_id()))
                    {
                        let impact_loc = Location::new(cx, cy, cz, from.yaw, from.pitch, true);
                        local_arrow.location = impact_loc;
                        local_arrow.vx = 0.0;
                        local_arrow.vy = 0.0;
                        local_arrow.vz = 0.0;
                        local_arrow.in_ground = true;
                        local_arrow.in_ground_block = Some(bpos);
                        local_arrow.in_ground_ticks = 0;
                        step_outcome = Some(ArrowStepOutcome::HitBlock {
                            world_name: world_name.clone(),
                            impact_loc,
                        });
                        break 'substeps;
                    }
                }

                // Player AABB collision (0.6x1.8 expanded by 0.3 margin like vanilla 1.8.9),
                // inspecting ONLY spatially bucketed players in the arrow's chunk(s).
                if let Some(world_buckets) = world_target_buckets {
                    let min_cx = (cx - 0.6).floor() as i32 >> 4;
                    let max_cx = (cx + 0.6).floor() as i32 >> 4;
                    let min_cz = (cz - 0.6).floor() as i32 >> 4;
                    let max_cz = (cz + 0.6).floor() as i32 >> 4;
                    for bcx in min_cx..=max_cx {
                        for bcz in min_cz..=max_cz {
                            let Some(indices) = world_buckets.get(&ChunkPos::new(bcx, bcz)) else {
                                continue;
                            };
                            for &t_idx in indices {
                                let (victim, _, vloc) = &targets[t_idx];
                                if local_arrow.age_ticks < 5
                                    && victim.profile.uuid == local_arrow.shooter_uuid
                                {
                                    continue;
                                }
                                if victim.is_dead.load(Ordering::Acquire) {
                                    continue;
                                }
                                if cx >= vloc.x - 0.6
                                    && cx <= vloc.x + 0.6
                                    && cy >= vloc.y - 0.3
                                    && cy <= vloc.y + 2.1
                                    && cz >= vloc.z - 0.6
                                    && cz <= vloc.z + 0.6
                                {
                                    step_outcome = Some(ArrowStepOutcome::HitPlayer {
                                        world_name: world_name.clone(),
                                        victim_uuid: victim.profile.uuid,
                                        victim_on_ground: vloc.on_ground,
                                        shooter_uuid: local_arrow.shooter_uuid,
                                        impact_loc: Location::new(
                                            cx, cy, cz, from.yaw, from.pitch, false,
                                        ),
                                        speed,
                                        vx,
                                        vz,
                                        is_crit: local_arrow.is_crit,
                                        power_level: local_arrow.power_level,
                                        punch_level: local_arrow.punch_level,
                                    });
                                    break 'substeps;
                                }
                            }
                        }
                    }
                }
            }

            if let Some(hit) = step_outcome {
                hit
            } else {
                let nvx = vx * 0.99;
                let nvy = vy * 0.99 - 0.05;
                let nvz = vz * 0.99;
                let horiz = (nvx * nvx + nvz * nvz).sqrt();
                let yaw = ((-nvx).atan2(nvz).to_degrees()) as f32;
                let pitch = ((-nvy).atan2(horiz).to_degrees()) as f32;
                let to = Location::new(cx, cy, cz, yaw, pitch, false);
                local_arrow.location = to;
                local_arrow.vx = nvx;
                local_arrow.vy = nvy;
                local_arrow.vz = nvz;
                ArrowStepOutcome::Moved {
                    world_name,
                    from,
                    to,
                    vx: nvx,
                    vy: nvy,
                    vz: nvz,
                }
            }
        };

        // Write back updated arrow physics state briefly only when the arrow survives this tick.
        if !matches!(
            outcome,
            ArrowStepOutcome::Despawn(_) | ArrowStepOutcome::HitPlayer { .. }
        ) {
            if let Some(mut arrow) = server.arrows.get_mut(&eid) {
                arrow.age_ticks = local_arrow.age_ticks;
                arrow.in_ground = local_arrow.in_ground;
                arrow.in_ground_block = local_arrow.in_ground_block;
                arrow.in_ground_ticks = local_arrow.in_ground_ticks;
                arrow.location = local_arrow.location;
                arrow.vx = local_arrow.vx;
                arrow.vy = local_arrow.vy;
                arrow.vz = local_arrow.vz;
            }
        }

        match outcome {
            ArrowStepOutcome::Despawn(world_name) => {
                if server.arrows.remove(&eid).is_some() {
                    server.broadcast_despawn_world_entities(&world_name, &[eid]);
                }
            }
            ArrowStepOutcome::HitPlayer {
                world_name,
                victim_uuid,
                victim_on_ground,
                shooter_uuid,
                impact_loc,
                speed,
                vx,
                vz,
                is_crit,
                power_level,
                punch_level,
            } => {
                if server.arrows.remove(&eid).is_some() {
                    server.broadcast_despawn_world_entities(&world_name, &[eid]);
                }
                if !server.runtime_config.read().world.pvp {
                    continue;
                }
                let Some(victim) = server.player(victim_uuid).filter(|p| {
                    if p.is_dead.load(Ordering::Acquire) {
                        return false;
                    }
                    if *p.world.read() != world_name {
                        return false;
                    }
                    let st = p.state.read();
                    st.gamemode != GameMode::Spectator && !st.abilities.invulnerable
                }) else {
                    continue;
                };
                let raw_dmg = combat::compute_arrow_damage(speed, is_crit, power_level, None);
                let victim_tp_seq_before = victim.teleport_seq.load(Ordering::Acquire);
                let victim_vel_seq_before = victim.velocity_seq.load(Ordering::Acquire);
                let decision = server.damage_player_checked(
                    victim_uuid,
                    raw_dmg,
                    Some(shooter_uuid),
                    DamageCause::Projectile,
                );
                if matches!(decision, HurtFrameDecision::Full { .. }) {
                    let should_knockback = !victim.is_dead.load(Ordering::Acquire)
                        && *victim.world.read() == world_name
                        && victim.teleport_seq.load(Ordering::Acquire) == victim_tp_seq_before
                        && victim.velocity_seq.load(Ordering::Acquire) == victim_vel_seq_before;
                    if should_knockback {
                        let (kx, ky, kz) =
                            combat::compute_arrow_knockback(vx, vz, punch_level, victim_on_ground);
                        server.apply_velocity(victim_uuid, kx, ky, kz);
                    }
                }
                if !matches!(decision, HurtFrameDecision::Rejected) {
                    let hit_pitch =
                        1.2 / (rand::thread_rng().gen_range(0.0_f32..=1.0_f32) * 0.2 + 0.9);
                    server.play_sound_world(
                        &world_name,
                        "random.bowhit",
                        impact_loc,
                        1.0,
                        hit_pitch,
                    );
                    if victim_uuid != shooter_uuid {
                        if let Some(shooter) = server.player(shooter_uuid) {
                            let sloc = shooter.state.read().location;
                            server.play_sound(
                                shooter_uuid,
                                "random.successful_hit",
                                sloc,
                                0.5,
                                0.5,
                            );
                        }
                    }
                }
            }
            ArrowStepOutcome::HitBlock {
                world_name,
                impact_loc,
            } => {
                let (fx, fy, fz) = impact_loc.fixed_point_xyz();
                server.broadcast_world(
                    &world_name,
                    PlayClientbound::EntityTeleport {
                        entity_id: eid,
                        x: fx,
                        y: fy,
                        z: fz,
                        yaw: impact_loc.yaw_byte(),
                        pitch: impact_loc.pitch_byte(),
                        on_ground: true,
                    },
                );
                server.broadcast_world(
                    &world_name,
                    PlayClientbound::EntityVelocity {
                        entity_id: eid,
                        velocity_x: 0,
                        velocity_y: 0,
                        velocity_z: 0,
                    },
                );
                let hit_pitch = 1.2 / (rand::thread_rng().gen_range(0.0_f32..=1.0_f32) * 0.2 + 0.9);
                server.play_sound_world(&world_name, "random.bowhit", impact_loc, 1.0, hit_pitch);
            }
            ArrowStepOutcome::Moved {
                world_name,
                from,
                to,
                vx,
                vy,
                vz,
            } => {
                if from.chunk_pos() != to.chunk_pos() {
                    if let Some(entry) = server.arrows.get(&eid) {
                        let pkts = entry.value().spawn_packets();
                        drop(entry);
                        server.sync_world_entity_trackers_on_move(
                            &world_name,
                            eid,
                            to.chunk_pos(),
                            &pkts,
                        );
                    }
                }
                let (old_fx, old_fy, old_fz) = from.fixed_point_xyz();
                let (new_fx, new_fy, new_fz) = to.fixed_point_xyz();
                let dx = i64::from(new_fx) - i64::from(old_fx);
                let dy = i64::from(new_fy) - i64::from(old_fy);
                let dz = i64::from(new_fz) - i64::from(old_fz);
                if (-128..=127).contains(&dx)
                    && (-128..=127).contains(&dy)
                    && (-128..=127).contains(&dz)
                {
                    server.broadcast_world(
                        &world_name,
                        PlayClientbound::EntityLookAndRelativeMove {
                            entity_id: eid,
                            delta_x: dx as i8,
                            delta_y: dy as i8,
                            delta_z: dz as i8,
                            yaw: to.yaw_byte(),
                            pitch: to.pitch_byte(),
                            on_ground: false,
                        },
                    );
                } else {
                    server.broadcast_world(
                        &world_name,
                        PlayClientbound::EntityTeleport {
                            entity_id: eid,
                            x: new_fx,
                            y: new_fy,
                            z: new_fz,
                            yaw: to.yaw_byte(),
                            pitch: to.pitch_byte(),
                            on_ground: false,
                        },
                    );
                }
                server.broadcast_world(
                    &world_name,
                    PlayClientbound::EntityVelocity {
                        entity_id: eid,
                        velocity_x: velocity_to_proto(vx),
                        velocity_y: velocity_to_proto(vy),
                        velocity_z: velocity_to_proto(vz),
                    },
                );
            }
            ArrowStepOutcome::None => {}
        }
    }
}

/// Runs 20 Hz dropped-item simulation: aging/despawn, gravity settling, stack merging,
/// and instant multi-item pickup via `PlayerPickupItemEvent` + `CollectItem`.
#[cfg_attr(not(test), allow(dead_code))]
fn tick_dropped_items(server: &Arc<ServerInner>) {
    let players = server.all_players();
    tick_dropped_items_with_snapshot(server, server.current_tick(), &players);
}

fn tick_dropped_items_with_snapshot(
    server: &Arc<ServerInner>,
    tick_count: u64,
    players: &[Arc<ConnectedPlayer>],
) {
    if server.dropped_items.is_empty() {
        return;
    }

    let recheck_resting_ground = tick_count.is_multiple_of(10);
    let run_merge_pass = tick_count.is_multiple_of(4);

    // 1. Advance age_ticks & pickup_delay_ticks, despawn expired/void items, and simulate gravity.
    let mut item_ids: Vec<EntityId> = server.dropped_items.iter().map(|e| *e.key()).collect();
    item_ids.sort_by_key(|e| e.0);

    for eid in &item_ids {
        let mut expired_world: Option<String> = None;
        let mut teleport_update: Option<(String, Location, bool)> = None;

        if let Some(mut entry) = server.dropped_items.get_mut(eid) {
            entry.age_ticks = entry.age_ticks.saturating_add(1);
            entry.pickup_delay_ticks = entry.pickup_delay_ticks.saturating_sub(1);
            if entry.age_ticks >= 6000 || entry.location.y < -64.0 {
                expired_world = Some(entry.world.clone());
            } else {
                // Re-check ground support beneath resting items every 10 ticks using non-blocking
                // `get_block_if_loaded_or_empty` so resting items never trigger Anvil disk I/O
                // while still falling into known empty-void chunks.
                if entry.on_ground && recheck_resting_ground {
                    if let Some(world) = server.worlds.get_world(&entry.world) {
                        let below_y = (entry.location.y - 0.2).floor() as i32;
                        let below_pos = BlockPos::new(
                            entry.location.x.floor() as i32,
                            below_y,
                            entry.location.z.floor() as i32,
                        );
                        if let Some(below_state) = world.get_block_if_loaded_or_empty(below_pos) {
                            if !a05777mc_world::block::is_solid(below_state.block_id()) {
                                entry.on_ground = false;
                            }
                        }
                    }
                }
                if !entry.on_ground {
                    let world_name = entry.world.clone();
                    if let Some(world) = server.worlds.get_world(&world_name) {
                        let old_loc = entry.location;
                        let mut vx = entry.vx * 0.98;
                        let mut vy = (entry.vy - 0.04).max(-0.5);
                        let mut vz = entry.vz * 0.98;
                        let mut nx = old_loc.x + vx;
                        let mut ny = old_loc.y + vy;
                        let mut nz = old_loc.z + vz;

                        if nx.floor() as i32 != old_loc.x.floor() as i32
                            || nz.floor() as i32 != old_loc.z.floor() as i32
                        {
                            let horiz_pos = BlockPos::new(
                                nx.floor() as i32,
                                old_loc.y.floor() as i32,
                                nz.floor() as i32,
                            );
                            if world
                                .get_block_if_loaded(horiz_pos)
                                .is_some_and(|b| a05777mc_world::block::is_solid(b.block_id()))
                            {
                                nx = old_loc.x;
                                nz = old_loc.z;
                                vx = 0.0;
                                vz = 0.0;
                            }
                        }

                        let mut on_ground = false;
                        let mut in_unloaded_chunk = false;
                        if vy <= 0.0 {
                            let below_y = (ny - 0.05).floor() as i32;
                            let below_pos =
                                BlockPos::new(nx.floor() as i32, below_y, nz.floor() as i32);
                            if (0..256).contains(&below_y) {
                                match world.get_block_if_loaded_or_empty(below_pos) {
                                    None => {
                                        // Pause gravity in unloaded chunks so items do not fall into the void.
                                        in_unloaded_chunk = true;
                                    }
                                    Some(b) if a05777mc_world::block::is_solid(b.block_id()) => {
                                        ny = (below_y + 1) as f64 + 0.125;
                                        vx = 0.0;
                                        vy = 0.0;
                                        vz = 0.0;
                                        on_ground = true;
                                    }
                                    Some(_) => {}
                                }
                            }
                        }

                        if !in_unloaded_chunk {
                            entry.vx = vx;
                            entry.vy = vy;
                            entry.vz = vz;
                            entry.on_ground = on_ground;
                            entry.location = Location::new(nx, ny, nz, 0.0, 0.0, on_ground);
                        }

                        if entry.location.y < -64.0 {
                            expired_world = Some(world_name);
                        } else if entry.location.distance_squared(&old_loc) >= 0.05 * 0.05 {
                            let chunk_changed = old_loc.chunk_pos() != entry.location.chunk_pos();
                            teleport_update = Some((world_name, entry.location, chunk_changed));
                        }
                    }
                }
            }
        }

        if let Some(world_name) = expired_world {
            if server.dropped_items.remove(eid).is_some() {
                server.index_dropped_item_remove(&world_name, *eid);
                server.broadcast_despawn_world_entities(&world_name, &[*eid]);
            }
        } else if let Some((world_name, loc, chunk_changed)) = teleport_update {
            if chunk_changed {
                if let Some(entry) = server.dropped_items.get(eid) {
                    let pkts = entry.value().spawn_packets();
                    drop(entry);
                    server.sync_world_entity_trackers_on_move(
                        &world_name,
                        *eid,
                        loc.chunk_pos(),
                        &pkts,
                    );
                }
            }
            let (fx, fy, fz) = loc.fixed_point_xyz();
            server.broadcast_world(
                &world_name,
                PlayClientbound::EntityTeleport {
                    entity_id: *eid,
                    x: fx,
                    y: fy,
                    z: fz,
                    yaw: 0,
                    pitch: 0,
                    on_ground: loc.on_ground,
                },
            );
        }
    }

    // 2. Merge nearby identical stackable items every 4 ticks using spatial `(world, ChunkPos)`
    //    buckets (`3×3` neighbor lookup -> O(I) instead of O(I^2)).
    if run_merge_pass {
        let mut active_items: Vec<(EntityId, String, Location, ItemStack)> = server
            .dropped_items
            .iter()
            .map(|e| {
                let v = e.value();
                (*e.key(), v.world.clone(), v.location, v.item.clone())
            })
            .collect();
        active_items.sort_by_key(|(eid, _, _, _)| eid.0);

        let mut item_buckets: HashMap<&str, HashMap<ChunkPos, Vec<usize>>> = HashMap::new();
        for (idx, (_, w, loc, _)) in active_items.iter().enumerate() {
            item_buckets
                .entry(w.as_str())
                .or_default()
                .entry(loc.chunk_pos())
                .or_default()
                .push(idx);
        }

        let mut absorbed_mask = vec![false; active_items.len()];
        for i in 0..active_items.len() {
            if absorbed_mask[i] {
                continue;
            }
            let surv_eid = active_items[i].0;
            let surv_world = active_items[i].1.as_str();
            let surv_loc = active_items[i].2;
            let orig_surv_item = &active_items[i].3;
            let max_stack = i32::from(orig_surv_item.max_stack_size());
            if orig_surv_item.is_empty() || i32::from(orig_surv_item.count) >= max_stack {
                continue;
            }

            let Some(world_buckets) = item_buckets.get(surv_world) else {
                continue;
            };
            let mut planned_total = i32::from(orig_surv_item.count);
            let mut absorbed_eids: Vec<EntityId> = Vec::new();
            let cpos = surv_loc.chunk_pos();

            for dx_c in -1..=1 {
                for dz_c in -1..=1 {
                    let Some(bucket) =
                        world_buckets.get(&ChunkPos::new(cpos.x + dx_c, cpos.z + dz_c))
                    else {
                        continue;
                    };
                    for &j in bucket {
                        if j <= i || absorbed_mask[j] {
                            continue;
                        }
                        let (other_eid, _, other_loc, ref other_item) = active_items[j];
                        if !orig_surv_item.can_stack_with(other_item) {
                            continue;
                        }
                        let dx = surv_loc.x - other_loc.x;
                        let dy = surv_loc.y - other_loc.y;
                        let dz = surv_loc.z - other_loc.z;
                        if dx * dx + dz * dz > 1.5 * 1.5 || dy.abs() > 1.0 {
                            continue;
                        }
                        let next_total = planned_total + i32::from(other_item.count);
                        if next_total <= max_stack {
                            planned_total = next_total;
                            absorbed_mask[j] = true;
                            absorbed_eids.push(other_eid);
                        }
                    }
                }
            }

            if !absorbed_eids.is_empty() {
                // Remove absorbed entries FIRST and accumulate only actually-removed counts so
                // concurrent despawn/pickup can never duplicate or delete items.
                let mut removed_entries: Vec<(EntityId, DroppedItemEntry)> =
                    Vec::with_capacity(absorbed_eids.len());
                let mut removed_count: i32 = 0;
                let mut min_delay: Option<u16> = None;

                for abs_eid in absorbed_eids {
                    if let Some((_, abs_entry)) = server.dropped_items.remove(&abs_eid) {
                        let abs_cnt = i32::from(abs_entry.item.count);
                        if abs_entry.world == surv_world
                            && abs_entry.item.can_stack_with(orig_surv_item)
                            && abs_cnt > 0
                            && i32::from(orig_surv_item.count) + removed_count + abs_cnt
                                <= max_stack
                        {
                            server.index_dropped_item_remove(surv_world, abs_eid);
                            removed_count += abs_cnt;
                            min_delay = Some(
                                min_delay.map_or(abs_entry.pickup_delay_ticks, |m| {
                                    m.min(abs_entry.pickup_delay_ticks)
                                }),
                            );
                            removed_entries.push((abs_eid, abs_entry));
                        } else {
                            server.dropped_items.insert(abs_eid, abs_entry);
                        }
                    }
                }

                if !removed_entries.is_empty() {
                    let merged_item =
                        if let Some(mut entry) = server.dropped_items.get_mut(&surv_eid) {
                            let new_total = i32::from(entry.item.count) + removed_count;
                            if entry.item.can_stack_with(orig_surv_item) && new_total <= max_stack
                            {
                                entry.item.count = new_total as i8;
                                if let Some(md) = min_delay {
                                    entry.pickup_delay_ticks = entry.pickup_delay_ticks.min(md);
                                }
                                Some(entry.item.clone())
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                    if let Some(item_for_meta) = merged_item {
                        let removed_ids: Vec<EntityId> =
                            removed_entries.into_iter().map(|(eid, _)| eid).collect();
                        server.broadcast_world(
                            surv_world,
                            PlayClientbound::EntityMetadata {
                                entity_id: surv_eid,
                                metadata: EntityMetadata::new()
                                    .with_item_slot(Some(item_for_meta)),
                            },
                        );
                        server.broadcast_despawn_world_entities(surv_world, &removed_ids);
                    } else {
                        // Survivor disappeared or grew concurrently: restore all removed items intact.
                        for (abs_eid, abs_entry) in removed_entries {
                            let w = abs_entry.world.clone();
                            server.dropped_items.insert(abs_eid, abs_entry);
                            server.index_dropped_item_insert(&w, abs_eid);
                        }
                    }
                }
            }
        }
    }

    // 3. Instant 20 Hz multi-item pickup (spatially bucketed by `(world, ChunkPos)`).
    let mut pickup_candidates: Vec<(EntityId, String, Location, ItemStack)> = server
        .dropped_items
        .iter()
        .filter_map(|e| {
            let v = e.value();
            if v.pickup_delay_ticks == 0 && !v.item.is_empty() {
                Some((*e.key(), v.world.clone(), v.location, v.item.clone()))
            } else {
                None
            }
        })
        .collect();
    if pickup_candidates.is_empty() || players.is_empty() {
        return;
    }
    pickup_candidates.sort_by_key(|(eid, _, _, _)| eid.0);

    let mut alive_players: Vec<(&Arc<ConnectedPlayer>, String, Location)> =
        Vec::with_capacity(players.len());
    for p in players {
        if p.is_dead.load(Ordering::Acquire) {
            continue;
        }
        let st = p.state.read();
        if st.gamemode == GameMode::Spectator {
            continue;
        }
        let loc = st.location;
        drop(st);
        let w = p.world.read().clone();
        alive_players.push((p, w, loc));
    }
    if alive_players.is_empty() {
        return;
    }
    let mut player_buckets: HashMap<&str, HashMap<ChunkPos, Vec<usize>>> = HashMap::new();
    for (idx, (_, w, loc)) in alive_players.iter().enumerate() {
        player_buckets
            .entry(w.as_str())
            .or_default()
            .entry(loc.chunk_pos())
            .or_default()
            .push(idx);
    }

    for (item_eid, world_name, item_loc, item_stack) in pickup_candidates {
        if !server.dropped_items.contains_key(&item_eid) {
            continue;
        }
        let Some(world_buckets) = player_buckets.get(world_name.as_str()) else {
            continue;
        };

        let ic = item_loc.chunk_pos();
        let mut in_range: Vec<(f64, usize)> = Vec::new();
        for dx_c in -1..=1 {
            for dz_c in -1..=1 {
                let Some(bucket) = world_buckets.get(&ChunkPos::new(ic.x + dx_c, ic.z + dz_c))
                else {
                    continue;
                };
                for &idx in bucket {
                    let ploc = alive_players[idx].2;
                    let dx = item_loc.x - ploc.x;
                    let dz = item_loc.z - ploc.z;
                    let dy = item_loc.y - ploc.y;
                    if dx.abs() <= 1.65 && dz.abs() <= 1.65 && (-0.75..=2.1).contains(&dy) {
                        in_range.push((dx * dx + dy * dy + dz * dz, idx));
                    }
                }
            }
        }
        if in_range.is_empty() {
            continue;
        }
        in_range.sort_by(|a, b| a.0.total_cmp(&b.0));

        for (_, p_idx) in in_range {
            let player = alive_players[p_idx].0;
            if player.is_dead.load(Ordering::Acquire) || *player.world.read() != world_name {
                continue;
            }
            // Wait until the collector's destination chunk has been streamed and `item_eid`
            // has been spawned on their client so teleports never pick up unseen items before
            // `ChunkData` / `SpawnObject` and miss `CollectItem`.
            if !player.is_tracking_world_entity(item_eid) {
                continue;
            }
            let can_fit = {
                let st = player.state.read();
                if st.gamemode == GameMode::Spectator {
                    0
                } else {
                    st.inventory.available_capacity_for(&item_stack)
                }
            };
            if can_fit == 0 {
                continue;
            }
            let mut pickup_item = item_stack.clone();
            let offer_count = item_stack.count.min(can_fit.min(i8::MAX as u32) as i8);
            if offer_count <= 0 {
                continue;
            }
            pickup_item.count = offer_count;

            let mut ev = PlayerPickupItemEvent {
                uuid: player.profile.uuid,
                entity_id: item_eid,
                item: pickup_item,
                cancelled: false,
            };
            server.events.fire(&mut ev);
            if ev.cancelled || ev.item.is_empty() {
                continue;
            }

            // Atomically claim the dropped item BEFORE modifying player inventory so concurrent
            // despawns/pickups can never duplicate items.
            let Some((_, mut claimed_entry)) = server.dropped_items.remove(&item_eid) else {
                break;
            };
            if claimed_entry.world != world_name || claimed_entry.item.is_empty() {
                server.dropped_items.insert(item_eid, claimed_entry);
                break;
            }

            let actual_available = claimed_entry.item.count;
            let same_item_kind = ev.item.item_id == claimed_entry.item.item_id
                && ev.item.damage == claimed_entry.item.damage;
            let (to_give, unoffered_on_ground) = if same_item_kind {
                let take_from_ground = ev.item.count.clamp(0, actual_available);
                let mut give_stack = ev.item.clone();
                give_stack.count = take_from_ground;
                (give_stack, actual_available - take_from_ground)
            } else {
                let take_from_ground = offer_count.min(actual_available);
                (ev.item.clone(), actual_available - take_from_ground)
            };

            if to_give.is_empty() {
                server.dropped_items.insert(item_eid, claimed_entry);
                continue;
            }

            let give_result = {
                let mut st = player.state.write();
                if st.gamemode == GameMode::Spectator || player.is_dead.load(Ordering::Acquire) {
                    None
                } else {
                    let (changed, rem) = st.inventory.give_item_detailed(to_give.clone());
                    if changed.is_empty() {
                        None
                    } else {
                        let held_idx = HOTBAR_START + (st.inventory.held_slot() as usize);
                        let updates: Vec<(usize, Slot)> = changed
                            .iter()
                            .map(|&slot_idx| (slot_idx, st.inventory.get_slot(slot_idx).clone()))
                            .collect();
                        let held = changed
                            .contains(&held_idx)
                            .then(|| st.inventory.get_slot(held_idx).clone());
                        Some((rem, updates, held))
                    }
                }
            };

            let Some((insert_rem, slot_updates, held_update)) = give_result else {
                server.dropped_items.insert(item_eid, claimed_entry);
                continue;
            };

            server.sync_player_slot_updates(player, slot_updates, held_update);

            let given_leftover = insert_rem.as_ref().map_or(0, |r| r.count.max(0));
            let picked_count = i32::from(to_give.count) - i32::from(given_leftover);
            let collect_pkt = PlayClientbound::CollectItem {
                collected_entity_id: item_eid,
                collector_entity_id: player.entity_id,
                pickup_item_count: picked_count.max(1),
            };
            let world_viewers = server.players_in_world(&world_name);
            for viewer in &world_viewers {
                if !viewer.is_tracking_world_entity(item_eid) {
                    continue;
                }
                let can_see_collector = viewer.profile.uuid == player.profile.uuid
                    || (viewer.is_tracking_player(player.profile.uuid)
                        && !server
                            .hidden_players
                            .contains(&(viewer.profile.uuid, player.profile.uuid)));
                if can_see_collector {
                    viewer.send(collect_pkt.clone());
                }
            }

            let total_remaining = if same_item_kind {
                unoffered_on_ground.saturating_add(given_leftover)
            } else {
                unoffered_on_ground
            };

            if total_remaining <= 0 {
                server.index_dropped_item_remove(&world_name, item_eid);
                server.broadcast_despawn_world_entities(&world_name, &[item_eid]);
            } else {
                claimed_entry.item.count = total_remaining;
                let rem_for_meta = claimed_entry.item.clone();
                let spawn_pkts = claimed_entry.spawn_packets();
                server.dropped_items.insert(item_eid, claimed_entry);

                let meta_pkt = PlayClientbound::EntityMetadata {
                    entity_id: item_eid,
                    metadata: EntityMetadata::new().with_item_slot(Some(rem_for_meta)),
                };
                for viewer in &world_viewers {
                    if !viewer.is_tracking_world_entity(item_eid) {
                        continue;
                    }
                    let saw_collect = viewer.profile.uuid == player.profile.uuid
                        || (viewer.is_tracking_player(player.profile.uuid)
                            && !server
                                .hidden_players
                                .contains(&(viewer.profile.uuid, player.profile.uuid)));
                    if viewer.protocol_version < 315 && saw_collect {
                        // Legacy < 1.11 clients remove the item entity on CollectItem;
                        // re-spawn the remainder entity with updated metadata.
                        for pkt in &spawn_pkts {
                            viewer.send(pkt.clone());
                        }
                    } else {
                        viewer.send(meta_pkt.clone());
                    }
                }
            }
            break;
        }
    }
}

/// Inserts `item` into a 27-slot chest/ender-chest array, merging onto matching stacks
/// (respecting `item.max_stack_size()` and `can_stack_with`) before filling empty slots.
/// Returns `Ok(())` when completely stored or `Err(remainder)`.
pub(crate) fn deposit_into_container_slots(
    slots: &mut [Slot],
    mut item: ItemStack,
) -> Result<(), ItemStack> {
    if item.is_empty() {
        return Ok(());
    }
    let max_stack = item.max_stack_size().max(1);
    for slot in slots.iter_mut() {
        if item.count <= 0 {
            return Ok(());
        }
        if let Some(existing) = slot {
            if existing.can_stack_with(&item) && existing.count < max_stack {
                let add = item.count.min(max_stack - existing.count);
                existing.count += add;
                item.count -= add;
            }
        }
    }
    if item.count <= 0 {
        return Ok(());
    }
    for slot in slots.iter_mut() {
        if item.count <= 0 {
            return Ok(());
        }
        if slot.is_none() {
            let put = item.count.min(max_stack);
            let mut placed = item.clone();
            placed.count = put;
            *slot = Some(placed);
            item.count -= put;
        }
    }
    if item.count <= 0 {
        Ok(())
    } else {
        Err(item)
    }
}

/// Returns `true` when replacing `prev` with `next` removes or lowers a collidable/liquid/climbable
/// block that could have supported or suspended a player during the 1-RTT packet window.
pub(crate) fn should_record_block_break(prev: BlockState, next: BlockState) -> bool {
    if prev == next || prev.is_air() {
        return false;
    }
    let pid = prev.block_id();
    let nid = next.block_id();
    let prev_relevant = a05777mc_world::block::is_solid(pid)
        || a05777mc_anticheat::is_liquid(prev)
        || a05777mc_anticheat::is_climbable(prev)
        || pid == a05777mc_world::block::SNOW_LAYER
        || pid == a05777mc_world::block::WEB;
    if !prev_relevant {
        return false;
    }
    // Always record when replaced with air, or when a liquid/climbable/web/solid block changes type
    next.is_air() || pid != nid
}

/// Returns `true` when `pkt` represents an empty chunk unload (`primary_bit_mask == 0 && data.is_empty()`),
/// which must NEVER be sent inside `ChunkBatchStart..ChunkBatchFinished` or counted in `batch_size`.
pub(crate) fn is_empty_chunk_unload_packet(pkt: &PlayClientbound) -> bool {
    matches!(
        pkt,
        PlayClientbound::ChunkData {
            primary_bit_mask: 0,
            data,
            ..
        } if data.is_empty()
    )
}

/// Loads and base64-encodes the server favicon once at startup, rejecting files larger than 64 KiB.
fn load_cached_favicon(path: Option<&str>) -> Option<String> {
    const MAX_FAVICON_BYTES: u64 = 64 * 1024;
    let path = path?;
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_FAVICON_BYTES {
        tracing::warn!(
            path = %path,
            size = meta.len(),
            "忽略异常大小的服务器图标文件（最大支持 64 KiB）"
        );
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > MAX_FAVICON_BYTES {
        return None;
    }
    Some(format!(
        "data:image/png;base64,{}",
        connection::encode_base64(&bytes)
    ))
}

/// Builds the appropriate `ChunkData` (or `ChunkDataWithBlockEntities` when the chunk carries
/// parsed `.mca`/runtime block entities) packet for loading `cpos` from `world`.
///
/// Empty unloads (`mask == 0 && data.is_empty()`) always use `PlayClientbound::ChunkData`.
pub(crate) fn chunk_data_packet_for(
    world: &World,
    cpos: ChunkPos,
    sky_light: bool,
) -> PlayClientbound {
    let (mask, data) = world.get_or_load_chunk_payload_1_8_9(cpos, sky_light);
    if mask == 0 && data.is_empty() {
        return PlayClientbound::ChunkData {
            chunk_x: cpos.x,
            chunk_z: cpos.z,
            ground_up_continuous: true,
            primary_bit_mask: 0,
            data: Vec::new(),
        };
    }
    let chunk_block_entities = world.get_chunk_block_entities(cpos);
    if chunk_block_entities.is_empty() {
        PlayClientbound::ChunkData {
            chunk_x: cpos.x,
            chunk_z: cpos.z,
            ground_up_continuous: true,
            primary_bit_mask: mask,
            data,
        }
    } else {
        let block_entities = chunk_block_entities
            .into_iter()
            .map(|be| WireBlockEntity {
                x: be.x,
                y: be.y,
                z: be.z,
                id: be.id,
                nbt: be.nbt,
            })
            .collect();
        PlayClientbound::ChunkDataWithBlockEntities {
            chunk_x: cpos.x,
            chunk_z: cpos.z,
            ground_up_continuous: true,
            primary_bit_mask: mask,
            data,
            block_entities,
        }
    }
}

/// Pure non-blocking [`ChunkWireCache`] lookup matching the live revision of `cpos` in `world`.
///
/// Never performs disk I/O or chunk generation, and never returns a stale `rev == 0` empty-void
/// entry for unloaded chunks in writable disk-backed worlds.
fn try_get_cached_chunk_wire_frames_in(
    world_name: &str,
    world: &World,
    chunk_wire_cache: &ChunkWireCache,
    cpos: ChunkPos,
    version: ProtocolVersion,
    threshold: i32,
) -> Option<Arc<[Arc<Bytes>]>> {
    let norm_threshold = if threshold < 0 { -1 } else { threshold };
    let key = ChunkWireCacheKey {
        world_id: world.id(),
        world_name: world_name.to_string(),
        pos: cpos,
        protocol: version.protocol,
        compression_threshold: norm_threshold,
    };
    if let Some(rev) = world.get_chunk_revision(cpos) {
        chunk_wire_cache.get(&key, rev)
    } else if world.is_read_only() || !world.has_storage() {
        chunk_wire_cache.get(&key, 0)
    } else {
        None
    }
}

/// Standalone chunk wire-frame loader, translator, compressor, and cache inserter shared by
/// synchronous callers and off-Tokio [`ChunkLoadPool`] background workers without requiring `&ServerInner`.
pub(crate) fn encode_chunk_wire_frames_standalone(
    world_name: &str,
    world: &Arc<World>,
    chunk_wire_cache: &ChunkWireCache,
    cpos: ChunkPos,
    version: ProtocolVersion,
    threshold: i32,
) -> Option<Arc<[Arc<Bytes>]>> {
    encode_chunk_wire_frames_impl(
        world_name,
        world.as_ref(),
        chunk_wire_cache,
        cpos,
        version,
        threshold,
    )
}

fn encode_chunk_wire_frames_impl(
    world_name: &str,
    world: &World,
    chunk_wire_cache: &ChunkWireCache,
    cpos: ChunkPos,
    version: ProtocolVersion,
    threshold: i32,
) -> Option<Arc<[Arc<Bytes>]>> {
    let norm_threshold = if threshold < 0 { -1 } else { threshold };
    let key = ChunkWireCacheKey {
        world_id: world.id(),
        world_name: world_name.to_string(),
        pos: cpos,
        protocol: version.protocol,
        compression_threshold: norm_threshold,
    };

    let rev_opt = world.get_chunk_revision(cpos);
    if let Some(rev) = rev_opt {
        if let Some(hit) = chunk_wire_cache.get(&key, rev) {
            return Some(hit);
        }
    } else {
        // Only consult the pre-probe sentinel `rev == 0` empty-void cache when the world
        // cannot have newly-saved disk chunks behind an unloaded coordinate (read-only or
        // pure in-memory worlds). For writable disk-backed worlds, probe disk FIRST so a
        // chunk saved to Anvil and later unloaded is never masked by a stale `rev == 0` entry.
        let can_use_preprobe_void_cache =
            (world.is_read_only() || !world.has_storage()) && world.is_chunk_known_empty(cpos);
        if can_use_preprobe_void_cache {
            if let Some(hit) = chunk_wire_cache.get(&key, 0) {
                return Some(hit);
            }
        }
        // Probe disk/generator without allocating a 12.5 KiB 1.8.9 section-0 buffer:
        // for `EmptyGenerator` chunks absent on disk, `probe_chunk_for_wire` leaves `cpos` unloaded.
        let probe_ok = match world.probe_chunk_for_wire(cpos) {
            Ok(_) => true,
            Err(err) => {
                tracing::error!(
                    world = %world_name,
                    chunk_x = cpos.x,
                    chunk_z = cpos.z,
                    error = %err,
                    "Anvil 区块探测失败，跳过空虚空缓存"
                );
                false
            }
        };
        if world.get_chunk_revision(cpos).is_none() {
            if probe_ok && !can_use_preprobe_void_cache {
                if let Some(hit) = chunk_wire_cache.get(&key, 0) {
                    return Some(hit);
                }
            }
            let dim = world.dimension();
            let sky_light = dim == Dimension::Overworld;
            let ids = version.clientbound_ids_ref();
            let mut raw_frames: Vec<(i32, Vec<u8>)> = Vec::with_capacity(2);
            if (477..=756).contains(&version.protocol) && ids.update_light != NO_PACKET_ID {
                let light =
                    encode_update_light_for_dimension(version, dim, cpos.x, cpos.z, 0, &[]).ok()?;
                raw_frames.push((ids.update_light, light));
            }
            if dim == Dimension::Overworld {
                raw_frames.push(encode_empty_void_chunk_packet(
                    version, cpos.x, cpos.z, sky_light,
                ));
            } else {
                let payload = translate_chunk_data_with_block_entities(
                    version,
                    dim,
                    sky_light,
                    cpos.x,
                    cpos.z,
                    true,
                    0,
                    &[1u8; 256],
                    &[],
                )
                .ok()?;
                raw_frames.push((ids.chunk_data, payload));
            }
            let mut framed = Vec::with_capacity(raw_frames.len());
            for (pkt_id, payload) in raw_frames {
                let bytes = try_preframe_packet(norm_threshold, pkt_id, &payload).ok()?;
                framed.push(Arc::new(bytes));
            }
            let shared: Arc<[Arc<Bytes>]> = Arc::from(framed);
            if probe_ok {
                chunk_wire_cache.insert(key, 0, Arc::clone(&shared));
            }
            return Some(shared);
        }
    }

    // Populated/loaded chunk path: re-check cache under its live revision, then encode once.
    let live_rev = world.get_chunk_revision(cpos);
    if let Some(rev) = live_rev {
        if let Some(hit) = chunk_wire_cache.get(&key, rev) {
            return Some(hit);
        }
    }
    let dim = world.dimension();
    let sky_light = dim == Dimension::Overworld;
    let pkt = chunk_data_packet_for(world, cpos, sky_light);
    if is_empty_chunk_unload_packet(&pkt) {
        return None;
    }
    let mut tr = VersionTranslator::new(version);
    if dim != Dimension::Overworld {
        let _ = tr.encode_play_clientbound(&PlayClientbound::Respawn {
            dimension: dim,
            difficulty: world.difficulty(),
            gamemode: GameMode::Survival,
            level_type: "default".to_string(),
        });
    }
    let raw_frames = tr.encode_play_clientbound(&pkt).ok()?;
    let mut framed = Vec::with_capacity(raw_frames.len());
    for (pkt_id, payload) in raw_frames {
        let bytes = try_preframe_packet(norm_threshold, pkt_id, &payload).ok()?;
        framed.push(Arc::new(bytes));
    }
    let shared: Arc<[Arc<Bytes>]> = Arc::from(framed);
    // Only cache if revision was known and did not advance mid-encode.
    if let Some(rev) = live_rev {
        if world.get_chunk_revision(cpos) == Some(rev) {
            chunk_wire_cache.insert(key, rev, Arc::clone(&shared));
        }
    }
    Some(shared)
}

/// Executes a precomputed idle chunk unload plan, saving/unloading idle chunks via
/// `World::unload_chunk_if_idle(..., false)` and removing unloaded entries from `chunk_wire_cache`.
fn execute_idle_chunk_unload_plan(
    plan: Vec<IdleWorldUnloadPlan>,
    chunk_wire_cache: &ChunkWireCache,
) -> usize {
    let mut total_unloaded = 0usize;
    for (world_name, world, coords, cutoff_ms) in plan {
        let mut removed_set = HashSet::with_capacity(coords.len());
        for cpos in coords {
            match world.unload_chunk_if_idle(cpos, cutoff_ms, false) {
                Ok(true) => {
                    removed_set.insert(cpos);
                    total_unloaded += 1;
                }
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(
                        world = %world_name,
                        chunk_x = cpos.x,
                        chunk_z = cpos.z,
                        error = %err,
                        "failed to save and unload idle chunk"
                    );
                }
            }
        }
        if !removed_set.is_empty() {
            chunk_wire_cache.remove_chunks(&world_name, &removed_set);
        }
    }
    total_unloaded
}

/// Schedules a non-overlapping background idle chunk unload sweep onto `server.chunk_load_pool`.
///
/// The worker closure holds only `plan`, `Arc<ChunkWireCache>`, and the `Arc<AtomicBool>` guard
/// (never `Arc<ServerInner>`).
fn schedule_idle_chunk_sweep(server: &Arc<ServerInner>) {
    if server.chunk_load_pool.is_closed() {
        return;
    }
    if server
        .chunk_unload_in_progress
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    struct FlagReset(Arc<AtomicBool>);
    impl Drop for FlagReset {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let reset_guard = FlagReset(Arc::clone(&server.chunk_unload_in_progress));
    let plan = server.collect_idle_chunk_unload_plan(CHUNK_UNLOAD_GRACE_MS);
    if plan.is_empty() {
        drop(reset_guard);
        return;
    }
    let wire_cache = Arc::clone(&server.chunk_wire_cache);
    let _ = server.chunk_load_pool.spawn(move || {
        let _reset = reset_guard;
        let unloaded = execute_idle_chunk_unload_plan(plan, &wire_cache);
        if unloaded > 0 {
            tracing::debug!(unloaded_chunks = unloaded, "swept idle world chunks");
        }
    });
}

/// Flushes tick-budgeted incremental chunk streaming queues for all players with pending chunks.
#[cfg(test)]
pub(crate) fn flush_pending_chunk_streams(server: &Arc<ServerInner>) {
    let players = server.all_players();
    flush_pending_chunk_streams_with_snapshot(server, &players);
}

fn flush_pending_chunk_streams_with_snapshot(
    server: &Arc<ServerInner>,
    tick_players: &[Arc<ConnectedPlayer>],
) {
    if server.pending_chunk_stream_count.load(Ordering::Acquire) == 0 || tick_players.is_empty() {
        return;
    }
    let budget = server.effective_max_chunks_per_tick();
    for player in tick_players {
        if !player.has_pending_chunks.load(Ordering::Acquire) {
            continue;
        }
        let _stream_guard = player.chunk_stream_lock.lock();
        if player.is_disconnecting()
            || !server
                .players
                .get(&player.profile.uuid)
                .is_some_and(|p| p.entity_id == player.entity_id)
        {
            server.clear_player_chunk_stream(player);
            continue;
        }
        let world_name = player.world.read().clone();
        let Some(world) = server.worlds.get_world(&world_name) else {
            server.clear_player_chunk_stream(player);
            continue;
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
        let player_ver = ProtocolVersion {
            protocol: player.protocol_version,
        };
        let threshold = player.compression_threshold;

        // 1. Under strict leaf lock `chunk_stream_queue`: prune stale/already-loaded/out-of-range
        //    entries, harvest ready chunks up to `budget` (skipping still-in-flight entries so the
        //    tick loop never stalls), and collect non-in-flight cache probe candidates.
        let mut prepared: Vec<(ChunkPos, Arc<[Arc<Bytes>]>)> = Vec::new();
        let mut cache_candidates: Vec<ChunkPos> = Vec::new();
        let mut job_gen = 0u64;
        let mut queue_matches_world = true;
        {
            let mut queue_guard = player.chunk_stream_queue.lock();
            let queue = &mut *queue_guard;
            if queue.world_name != world_name {
                queue_matches_world = false;
            } else {
                job_gen = queue.generation;
                let mut pruned_pending = VecDeque::with_capacity(queue.pending.len());
                let mut pruned_set = HashSet::with_capacity(queue.pending_set.len());
                for cpos in queue.pending.drain(..) {
                    let in_range = cpos
                        .x
                        .abs_diff(center.x)
                        .max(cpos.z.abs_diff(center.z))
                        <= radius.max(0) as u32;
                    if in_range
                        && !loaded_snapshot.contains(&cpos)
                        && queue.pending_set.contains(&cpos)
                        && pruned_set.insert(cpos)
                    {
                        pruned_pending.push_back(cpos);
                    } else {
                        queue.ready.remove(&cpos);
                    }
                }
                queue.pending = pruned_pending;
                queue.pending_set = pruned_set;
                queue.ready.retain(|c, _| queue.pending_set.contains(c));

                let mut remaining_pending = VecDeque::with_capacity(queue.pending.len());
                for cpos in queue.pending.drain(..) {
                    if prepared.len() < budget {
                        if let Some(frames) = queue.ready.remove(&cpos) {
                            queue.pending_set.remove(&cpos);
                            if !frames.is_empty() {
                                prepared.push((cpos, frames));
                            }
                            continue;
                        }
                        if !queue.in_flight.contains(&cpos)
                            && prepared.len().saturating_add(cache_candidates.len()) < budget
                        {
                            cache_candidates.push(cpos);
                        }
                    }
                    remaining_pending.push_back(cpos);
                }
                queue.pending = remaining_pending;

                if queue.pending.is_empty()
                    && player.has_pending_chunks.swap(false, Ordering::AcqRel)
                {
                    let _ = server.pending_chunk_stream_count.try_update(
                        Ordering::AcqRel,
                        Ordering::Acquire,
                        |cur| Some(cur.saturating_sub(1)),
                    );
                }
            }
        }
        if !queue_matches_world {
            server.clear_player_chunk_stream(player);
            continue;
        }

        // 2. Outside `chunk_stream_queue`, probe ChunkWireCache for non-in-flight candidates.
        if !cache_candidates.is_empty() {
            let mut cache_hits: Vec<(ChunkPos, Arc<[Arc<Bytes>]>)> = Vec::new();
            for cpos in cache_candidates {
                if let Some(frames) = server.try_get_cached_chunk_wire_frames(
                    &world_name,
                    &world,
                    cpos,
                    player_ver,
                    threshold,
                ) {
                    if !frames.is_empty() {
                        cache_hits.push((cpos, frames));
                    }
                }
            }
            if !cache_hits.is_empty() {
                let mut queue = player.chunk_stream_queue.lock();
                if queue.generation == job_gen && queue.world_name == world_name {
                    let hit_set: HashSet<ChunkPos> = cache_hits.iter().map(|(c, _)| *c).collect();
                    queue.pending.retain(|c| !hit_set.contains(c));
                    for (cpos, frames) in cache_hits {
                        if queue.pending_set.remove(&cpos) {
                            queue.ready.remove(&cpos);
                            prepared.push((cpos, frames));
                        }
                    }
                    if queue.pending.is_empty()
                        && player.has_pending_chunks.swap(false, Ordering::AcqRel)
                    {
                        let _ = server.pending_chunk_stream_count.try_update(
                            Ordering::AcqRel,
                            Ordering::Acquire,
                            |cur| Some(cur.saturating_sub(1)),
                        );
                    }
                }
            }
        }

        // 3. Dispatch background lookahead encoding onto `chunk_load_pool` for remaining cold misses.
        if player.has_pending_chunks.load(Ordering::Acquire) {
            server.submit_chunk_stream_lookahead(player, &world_name, &world);
        }

        // 4. Send prepared chunk batch, record loaded chunks, and run density-aware tracking sync.
        if !prepared.is_empty() {
            let sent_chunks = player.send_preframed_chunk_batch(None, prepared);
            if !sent_chunks.is_empty() {
                {
                    let mut st = player.state.write();
                    for &cpos in &sent_chunks {
                        st.loaded_chunks.insert(cpos);
                    }
                }
                player.record_loaded_chunks_sent(&sent_chunks, server.anticheat.elapsed_ms());
            }
            if player.is_disconnecting() {
                server.clear_player_chunk_stream(player);
                continue;
            }
            if !sent_chunks.is_empty() {
                let queue_drained = !player.has_pending_chunks.load(Ordering::Acquire);
                let should_sync_tracking =
                    if server.world_player_count(&world_name) > HIGH_DENSITY_PLAYER_THRESHOLD {
                        let activation_chunks = (server
                            .config
                            .performance
                            .entity_activation_range
                            .clamp(32.0, 64.0)
                            / 16.0)
                            .ceil() as i32
                            + 2;
                        queue_drained
                            || sent_chunks.iter().any(|cpos| {
                                cpos.x
                                    .abs_diff(center.x)
                                    .max(cpos.z.abs_diff(center.z))
                                    <= activation_chunks.max(0) as u32
                            })
                    } else {
                        true
                    };
                if should_sync_tracking {
                    server.sync_viewer_tracking(player);
                }
            }
        }
    }
}

/// Truncates a legacy scoreboard title (`<= 32` UTF-16 units) or entry (`<= 40` UTF-16 units)
/// safely on char boundaries for `1.8.9–1.12.2` (`protocol <= 340`) without leaving a dangling `§`.
pub(crate) fn clamp_legacy_scoreboard_str(s: &str, max_utf16_units: usize) -> String {
    if s.encode_utf16().count() <= max_utf16_units {
        return s.to_string();
    }
    let mut utf16_len = 0usize;
    let mut byte_end = 0usize;
    for (idx, ch) in s.char_indices() {
        let units = ch.len_utf16();
        if utf16_len + units > max_utf16_units {
            break;
        }
        utf16_len += units;
        byte_end = idx + ch.len_utf8();
    }
    let mut slice = &s[..byte_end];
    while let Some(stripped) = slice.strip_suffix('§') {
        slice = stripped;
    }
    slice.to_string()
}

/// Flushes deferred `ClientSettings` chunk resyncs whose cooldown deadline has elapsed.
fn flush_due_chunk_resyncs_with_snapshot(
    server: &ServerInner,
    now: Instant,
    players: &[Arc<ConnectedPlayer>],
) {
    let mut flushed_count = 0usize;
    for player in players {
        let is_due = {
            let mut due = player.chunk_resync_due.lock();
            if let Some(ts) = *due {
                if now >= ts {
                    *due = None;
                    flushed_count += 1;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if is_due {
            *player.last_client_settings_stream.lock() = Some(now);
            if player.protocol_version >= 477 {
                let new_vd = player.state.read().view_distance.clamp(2, 16);
                player.send(PlayClientbound::UpdateViewDistance {
                    view_distance: i32::from(new_vd),
                });
            }
            crate::play::handler::sync_chunks_around_current_state(server, player);
        }
    }
    if flushed_count > 0 {
        let _ = server.pending_chunk_resync_count.try_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |cur| Some(cur.saturating_sub(flushed_count)),
        );
    }
}

/// Sends due delayed `PlayerListItem(RemovePlayer)` packets for `NPC_*` entries to `< 1.19.3` clients.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn flush_pending_npc_tab_removals(server: &ServerInner, current_tick: u64) {
    let players = server.all_players();
    flush_pending_npc_tab_removals_with_snapshot(server, current_tick, &players);
}

fn flush_pending_npc_tab_removals_with_snapshot(
    server: &ServerInner,
    current_tick: u64,
    players: &[Arc<ConnectedPlayer>],
) {
    let mut flushed_count = 0usize;
    let mut unseen_uuids: Vec<Uuid> = Vec::new();
    for player in players {
        if player.protocol_version >= 761 {
            continue;
        }
        // Step 1: Quick leaf-lock peek — skip idle players and capture currently unseen UUIDs
        // BEFORE releasing `pending_npc_tab_removals` so strict leaf lock ordering is preserved.
        unseen_uuids.clear();
        let is_empty = {
            let pending = player.pending_npc_tab_removals.lock();
            if pending.is_empty() {
                true
            } else {
                for entry in pending.iter() {
                    if !entry.seen_in_view && !unseen_uuids.contains(&entry.uuid) {
                        unseen_uuids.push(entry.uuid);
                    }
                }
                false
            }
        };
        if is_empty {
            continue;
        }

        struct LegacyNpcSightContext {
            viewer_loc: Location,
            world: Option<Arc<World>>,
            tracked_npc_locs: HashMap<Uuid, Location>,
        }

        // Step 2: Only when unseen entries exist, snapshot viewer pose, world, and tracked NPC
        // locations (releasing `tracked_npcs` before touching `pending_npc_tab_removals`).
        let sight_ctx: Option<LegacyNpcSightContext> = if !unseen_uuids.is_empty() {
            let viewer_world = player.world.read().clone();
            let viewer_loc = player.state.read().location;
            let world = server.worlds.get_world(&viewer_world);
            let tracked_eids: Vec<(EntityId, Uuid)> = player
                .tracked_npcs
                .lock()
                .iter()
                .map(|(&eid, &(uuid, _))| (eid, uuid))
                .collect();
            let mut tracked_npc_locs = HashMap::with_capacity(tracked_eids.len());
            for (eid, uuid) in tracked_eids {
                if let Some(entry) = server.npcs.get(&eid) {
                    if entry.spec.world == viewer_world {
                        tracked_npc_locs.insert(uuid, entry.spec.location);
                    }
                }
            }
            Some(LegacyNpcSightContext {
                viewer_loc,
                world,
                tracked_npc_locs,
            })
        } else {
            None
        };

        // Step 3: Re-acquire leaf lock `pending_npc_tab_removals`, promote sighted entries to a
        // 20-tick countdown, and drain entries whose `due_tick` has elapsed.
        let due_uuids: Vec<Uuid> = {
            let mut pending = player.pending_npc_tab_removals.lock();
            if pending.is_empty() {
                continue;
            }
            let before_len = pending.len();
            let mut due = Vec::new();
            let mut seen_due = HashSet::new();
            pending.retain_mut(|entry| {
                if !entry.seen_in_view {
                    if let Some(ref ctx) = sight_ctx {
                        if !unseen_uuids.contains(&entry.uuid) {
                            // Concurrently scheduled after Step 1; evaluate on the next tick.
                            return true;
                        }
                        if let Some(&npc_loc) = ctx.tracked_npc_locs.get(&entry.uuid) {
                            if is_npc_in_legacy_skin_view(
                                ctx.viewer_loc,
                                npc_loc,
                                ctx.world.as_deref(),
                            ) {
                                entry.seen_in_view = true;
                                entry.due_tick = current_tick
                                    .saturating_add(NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS);
                            } else {
                                return true;
                            }
                        } else {
                            // NPC is no longer tracked or was despawned — flush immediately.
                            entry.seen_in_view = true;
                            entry.due_tick = current_tick;
                        }
                    } else {
                        // Concurrently scheduled after Step 1; evaluate on the next tick.
                        return true;
                    }
                }
                if entry.seen_in_view && current_tick >= entry.due_tick {
                    if seen_due.insert(entry.uuid) {
                        due.push(entry.uuid);
                    }
                    false
                } else {
                    true
                }
            });
            flushed_count += before_len.saturating_sub(pending.len());
            due
        };
        if !due_uuids.is_empty() {
            player.send(PlayClientbound::PlayerListItem(
                PlayerListAction::RemovePlayer(due_uuids),
            ));
        }
    }
    if flushed_count > 0 {
        let _ = server.pending_npc_tab_removal_count.try_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |cur| Some(cur.saturating_sub(flushed_count)),
        );
    }
}

/// Computes all [`ChunkPos`] coordinates within Chebyshev `radius` of `center`,
/// ordered spirally / by squared Euclidean distance from `center`.
pub fn chunks_in_radius(center: ChunkPos, radius: i32) -> Vec<ChunkPos> {
    let mut coords = Vec::with_capacity(((radius * 2 + 1) * (radius * 2 + 1)) as usize);
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            coords.push(ChunkPos::new(center.x + dx, center.z + dz));
        }
    }
    coords.sort_by_key(|c| {
        let dx = c.x - center.x;
        let dz = c.z - center.z;
        (dx * dx + dz * dz, dx.abs(), dz.abs())
    });
    coords
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_example_plugin::ExamplePlugin;
    use a05777mc_types::Difficulty;

    #[tokio::test]
    async fn server_builder_start_tick_and_graceful_shutdown() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;

        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .with_plugin(Box::new(ExamplePlugin::new()))
            .build()
            .unwrap();

        let running = server.start().unwrap();
        assert_ne!(running.local_addr().port(), 0);
        assert_eq!(running.server_handle().loaded_plugins().len(), 1);

        // Wait a couple ticks so tick loop runs at least once.
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(running.world().world_age() >= 1);

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn multiworld_and_npc_hologram_registry_integration() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        cfg.world.lobby_world = Some("bw_lobby".to_string());

        let server = ServerBuilder::new(cfg)
            .with_world_dir(dir.path().join("bw_lobby"))
            .build()
            .unwrap();
        let running = server.start().unwrap();
        let handle = running.server_handle();

        assert_eq!(handle.world_names(), vec!["bw_lobby".to_string()]);
        let arena_dir = dir.path().join("arena_lighthouse");
        handle.load_world("arena_lighthouse", &arena_dir, "flat").unwrap();
        let names = handle.world_names();
        assert!(names.contains(&"bw_lobby".to_string()));
        assert!(names.contains(&"arena_lighthouse".to_string()));

        assert!(handle.set_block_in(
            "arena_lighthouse",
            BlockPos::new(1, 5, 1),
            BlockState::new(57, 0)
        ));
        assert_eq!(
            handle.get_block_in("arena_lighthouse", BlockPos::new(1, 5, 1)),
            BlockState::new(57, 0)
        );
        assert_eq!(
            handle.get_block_in("bw_lobby", BlockPos::new(1, 5, 1)),
            BlockState::AIR
        );

        let npc_id = handle.spawn_npc(NpcSpec::new(
            "bw_solo",
            "§e§lBedWars Solo",
            "bw_lobby",
            Location::new(2.5, 4.0, 2.5, 0.0, 0.0, true),
        ));
        assert!(npc_id.0 > 0);
        handle.update_npc_look(npc_id, 90.0, 15.0);

        let holo_ids = handle.spawn_hologram(HologramSpec::new(
            "bw_solo_holo",
            "bw_lobby",
            Location::new(2.5, 6.2, 2.5, 0.0, 0.0, false),
            vec!["§e§lSOLO".to_string(), "§aClick to Play!".to_string()],
        ));
        assert_eq!(holo_ids.len(), 2);
        handle.update_hologram(
            &holo_ids,
            &["§e§lSOLO".to_string(), "§b4 Playing".to_string()],
        );

        handle.despawn_hologram(&holo_ids);
        handle.despawn_npc(npc_id);
        assert_eq!(running.world_manager().get_world("arena_lighthouse").unwrap().difficulty(), Difficulty::Normal);

        running.shutdown();
        running.wait_stopped().await;
    }

    struct TestPacketReceiver {
        rx: mpsc::Receiver<OutboundPacket>,
        protocol_version: i32,
        compression_threshold: i32,
        pending: VecDeque<PlayClientbound>,
    }

    impl TestPacketReceiver {
        fn new(
            rx: mpsc::Receiver<OutboundPacket>,
            protocol_version: i32,
            compression_threshold: i32,
        ) -> Self {
            Self {
                rx,
                protocol_version,
                compression_threshold,
                pending: VecDeque::new(),
            }
        }

        fn try_recv(&mut self) -> Result<PlayClientbound, mpsc::error::TryRecvError> {
            use bytes::BytesMut;
            use a05777mc_protocol::{PacketCodec, PacketDecode, PacketReader};
            loop {
                if let Some(pkt) = self.pending.pop_front() {
                    return Ok(pkt);
                }
                match self.rx.try_recv()? {
                    OutboundPacket::Play(pkt) => return Ok(*pkt),
                    OutboundPacket::TxBoundary(_) => {}
                    OutboundPacket::PreFramed(frame)
                    | OutboundPacket::PreFramedLowPriority(frame) => {
                        if self.protocol_version == 47 {
                            let mut codec = PacketCodec::new();
                            if self.compression_threshold >= 0 {
                                codec.set_compression(self.compression_threshold);
                            }
                            let mut buf = BytesMut::from(&frame[..]);
                            while let Ok(Some((pkt_id, payload))) = codec.try_decode_frame(&mut buf)
                            {
                                let mut reader = PacketReader::new(&payload);
                                if let Ok(decoded) = PlayClientbound::decode(pkt_id, &mut reader) {
                                    self.pending.push_back(decoded);
                                }
                            }
                        }
                        // For non-1.8.9 preframed packets (e.g. modern cached chunk wire frames),
                        // continue draining until the next canonical PlayClientbound packet.
                    }
                }
            }
        }
    }

    fn insert_test_player(
        inner: &Arc<ServerInner>,
        name: &str,
        loc: Location,
        gamemode: GameMode,
    ) -> (Arc<ConnectedPlayer>, TestPacketReceiver) {
        let profile = GameProfile::offline(name);
        let eid = inner.entity_ids.allocate();
        let addr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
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
        (arc, TestPacketReceiver::new(rx, 47, -1))
    }

    #[tokio::test]
    async fn passenger_attach_eject_and_steer_vehicle_dismount() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (carrier, mut carrier_rx) = insert_test_player(&inner, "Carrier", loc, GameMode::Survival);
        let (rider, mut rider_rx) = insert_test_player(&inner, "Rider", loc, GameMode::Survival);

        assert!(inner.set_passenger(carrier.profile.uuid, rider.profile.uuid));
        assert_eq!(inner.get_passenger(carrier.profile.uuid), Some(rider.profile.uuid));
        assert_eq!(inner.get_vehicle(rider.profile.uuid), Some(carrier.profile.uuid));

        let attached_pkt = carrier_rx.try_recv().unwrap();
        assert_eq!(
            attached_pkt,
            PlayClientbound::AttachEntity {
                entity_id: rider.entity_id.0,
                vehicle_id: carrier.entity_id.0,
                leash: false,
            }
        );
        assert_eq!(rider_rx.try_recv().unwrap(), attached_pkt);

        // Cancelled EntityDismountEvent keeps passenger attached
        use a05777mc_plugin::{Cancellable, EntityDismountEvent, EventPriority};
        let cancel_flag = Arc::new(AtomicBool::new(true));
        let flag_ref = Arc::clone(&cancel_flag);
        inner.events.register::<EntityDismountEvent, _>(
            "test",
            EventPriority::Normal,
            move |ev| {
                if flag_ref.load(Ordering::Relaxed) {
                    ev.set_cancelled(true);
                }
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &rider,
            a05777mc_protocol::PlayServerbound::SteerVehicle {
                sideways: 0.0,
                forward: 0.0,
                flags: a05777mc_protocol::steer_flags::UNMOUNT,
            },
        );
        assert_eq!(inner.get_passenger(carrier.profile.uuid), Some(rider.profile.uuid));
        // Drain re-attach packets
        while carrier_rx.try_recv().is_ok() {}
        while rider_rx.try_recv().is_ok() {}

        // Uncancelled dismount ejects passenger cleanly
        cancel_flag.store(false, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &rider,
            a05777mc_protocol::PlayServerbound::SteerVehicle {
                sideways: 0.0,
                forward: 0.0,
                flags: a05777mc_protocol::steer_flags::UNMOUNT,
            },
        );
        assert_eq!(inner.get_passenger(carrier.profile.uuid), None);
        assert_eq!(inner.get_vehicle(rider.profile.uuid), None);
        assert_eq!(
            carrier_rx.try_recv().unwrap(),
            PlayClientbound::AttachEntity {
                entity_id: rider.entity_id.0,
                vehicle_id: -1,
                leash: false,
            }
        );

        // Re-attach then verify eject_passenger
        assert!(inner.set_passenger(carrier.profile.uuid, rider.profile.uuid));
        assert_eq!(inner.eject_passenger(carrier.profile.uuid), Some(rider.profile.uuid));
        assert_eq!(inner.get_vehicle(rider.profile.uuid), None);
    }

    #[tokio::test]
    async fn fall_damage_calculation_and_event_clamp() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();

        let p0 = Location::new(0.0, 70.0, 0.0, 0.0, 0.0, true);
        let (player, _rx) = insert_test_player(&inner, "FallTester", p0, GameMode::Survival);
        // Place solid stone landing pad at y = 61 so server-side ground detection triggers at y = 62.0
        for bx in -1..=1 {
            for bz in -1..=1 {
                inner
                    .default_world()
                    .set_block(BlockPos::new(bx, 61, bz), BlockState::new(1, 0));
            }
        }

        // 8-block fall -> 8.0 - 3.0 = 5.0 damage
        let p1 = Location::new(0.0, 69.0, 0.0, 0.0, 0.0, false);
        let p2 = Location::new(0.0, 62.0, 0.0, 0.0, 0.0, false);
        let p3 = Location::new(0.0, 62.0, 0.0, 0.0, 0.0, true);
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, p0, p1);
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, p1, p2);
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, p2, p3);
        assert!((player.state.read().health - 15.0).abs() < 1e-4);

        // <= 3-block fall -> 0 damage
        let s0 = Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true);
        let s1 = Location::new(0.0, 63.0, 0.0, 0.0, 0.0, false);
        let s2 = Location::new(0.0, 62.0, 0.0, 0.0, 0.0, true);
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, s0, s1);
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, s1, s2);
        assert!((player.state.read().health - 15.0).abs() < 1e-4);

        // Clamp Fall damage to <= 3.0 via PlayerDamageEvent.
        // Advance past the 10-tick hurt invulnerability window before the second independent fall.
        player.reset_hurt_frames();
        inner.events.register::<PlayerDamageEvent, _>(
            "clamp_test",
            a05777mc_plugin::EventPriority::Normal,
            |ev| {
                if ev.cause == DamageCause::Fall && ev.damage > 3.0 {
                    ev.damage = 3.0;
                }
            },
        );
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, p0, p1);
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, p1, p2);
        crate::play::handler::update_fall_damage(&inner, &player, &world_name, p2, p3);
        assert!((player.state.read().health - 12.0).abs() < 1e-4);
    }

    #[tokio::test]
    async fn chest_and_ender_chest_deposit_open_full_and_clear() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (player, mut rx) = insert_test_player(&inner, "ChestUser", loc, GameMode::Survival);
        let chest_pos = BlockPos::new(5, 4, 5);

        // Stack merge across slots: 40 + 30 gold -> 64 in slot 0, 6 in slot 1
        assert!(inner
            .deposit_to_chest(&world_name, chest_pos, ItemStack::new(266, 40, 0))
            .is_ok());
        assert!(inner
            .deposit_to_chest(&world_name, chest_pos, ItemStack::new(266, 30, 0))
            .is_ok());

        // Fill remaining 25 slots with 64-stacks of stone
        for _ in 0..25 {
            assert!(inner
                .deposit_to_chest(&world_name, chest_pos, ItemStack::new(1, 64, 0))
                .is_ok());
        }
        // Container now full (all 27 slots used, stone stacks at 64, gold at 64 + 6)
        let rem = inner
            .deposit_to_chest(&world_name, chest_pos, ItemStack::new(4, 12, 0))
            .unwrap_err();
        assert_eq!(rem.count, 12);

        assert!(inner.open_world_chest(player.profile.uuid, &world_name, chest_pos));
        assert!(matches!(
            rx.try_recv().unwrap(),
            PlayClientbound::OpenWindow {
                window_id: WINDOW_ID_WORLD_CHEST,
                slot_count: 27,
                ..
            }
        ));
        let items_pkt = rx.try_recv().unwrap();
        match items_pkt {
            PlayClientbound::WindowItems { window_id, slots } => {
                assert_eq!(window_id, WINDOW_ID_WORLD_CHEST);
                assert_eq!(slots.len(), 27);
                assert_eq!(slots[0].as_ref().unwrap().count, 64);
                assert_eq!(slots[1].as_ref().unwrap().count, 6);
            }
            other => panic!("expected WindowItems, got {other:?}"),
        }

        // Live open viewer receives WindowItems sync on deposit_to_chest
        assert!(inner
            .deposit_to_chest(&world_name, chest_pos, ItemStack::new(266, 1, 0))
            .is_ok());
        match rx.try_recv().unwrap() {
            PlayClientbound::WindowItems { window_id, slots } => {
                assert_eq!(window_id, WINDOW_ID_WORLD_CHEST);
                assert_eq!(slots[1].as_ref().unwrap().count, 7);
            }
            other => panic!("expected viewer WindowItems sync after deposit_to_chest, got {other:?}"),
        }

        // clear_world_containers closes open viewers of containers in that world
        inner.clear_world_containers(&world_name);
        let mut saw_close_world_chest = false;
        while let Ok(pkt) = rx.try_recv() {
            if matches!(pkt, PlayClientbound::CloseWindow { window_id: WINDOW_ID_WORLD_CHEST }) {
                saw_close_world_chest = true;
            }
        }
        assert!(saw_close_world_chest, "clear_world_containers must close open world chest viewers");
        assert!(player.open_container.lock().is_none());
        assert!(inner
            .deposit_to_chest(&world_name, chest_pos, ItemStack::new(4, 12, 0))
            .is_ok());

        // Ender chest deposit, open, full, clear
        for _ in 0..27 {
            assert!(inner
                .deposit_to_ender_chest(player.profile.uuid, ItemStack::new(264, 64, 0))
                .is_ok());
        }
        assert_eq!(
            inner
                .deposit_to_ender_chest(player.profile.uuid, ItemStack::new(264, 5, 0))
                .unwrap_err()
                .count,
            5
        );
        assert!(inner.open_ender_chest(player.profile.uuid));
        assert!(matches!(
            rx.try_recv().unwrap(),
            PlayClientbound::OpenWindow {
                window_id: WINDOW_ID_ENDER_CHEST,
                slot_count: 27,
                ..
            }
        ));
        let _ = rx.try_recv().unwrap();

        inner.clear_player_ender_chest(player.profile.uuid);
        assert!(inner
            .deposit_to_ender_chest(player.profile.uuid, ItemStack::new(264, 5, 0))
            .is_ok());
    }

    #[tokio::test]
    async fn remove_tablist_team_entry_only_for_created_teams() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (viewer, mut rx) = insert_test_player(&inner, "Viewer", loc, GameMode::Survival);

        // Removing from an uncreated team must NOT send Teams packet
        inner.remove_tablist_team_entry(viewer.profile.uuid, "kt_04_newbie", "Alice");
        assert!(rx.try_recv().is_err());

        inner.set_tablist_team(
            viewer.profile.uuid,
            "kt_04_newbie",
            "Alice",
            "§7[新兵] ",
            "",
            7,
        );
        let _create = rx.try_recv().unwrap();

        inner.remove_tablist_team_entry(viewer.profile.uuid, "kt_04_newbie", "Alice");
        assert_eq!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                team_name: "kt_04_newbie".to_string(),
                mode: TeamMode::RemovePlayers(vec!["Alice".to_string()]),
            }
        );
    }

    #[tokio::test]
    async fn tablist_team_membership_tracking_prevents_invalid_remove_players() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (viewer, mut rx) = insert_test_player(&inner, "Viewer", loc, GameMode::Survival);

        // 1. Removing a player who was never added to an uncreated team sends NO packet.
        inner.remove_tablist_team_entry(viewer.profile.uuid, "kt_04_newbie", "PlayerA");
        assert!(rx.try_recv().is_err());

        // 2. Adding PlayerA to kt_04_newbie, then removing PlayerB (not in team) sends NO packet.
        inner.set_tablist_team(
            viewer.profile.uuid,
            "kt_04_newbie",
            "PlayerA",
            "§7[新兵] ",
            "",
            7,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                ref team_name,
                mode: TeamMode::Create { ref players, .. },
            } if team_name == "kt_04_newbie" && players == &vec!["PlayerA".to_string()]
        ));
        inner.remove_tablist_team_entry(viewer.profile.uuid, "kt_04_newbie", "PlayerB");
        assert!(rx.try_recv().is_err());

        // 3. Removing PlayerA sends RemovePlayers(["PlayerA"]); a second removal sends NO packet.
        inner.remove_tablist_team_entry(viewer.profile.uuid, "kt_04_newbie", "PlayerA");
        assert_eq!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                team_name: "kt_04_newbie".to_string(),
                mode: TeamMode::RemovePlayers(vec!["PlayerA".to_string()]),
            }
        );
        inner.remove_tablist_team_entry(viewer.profile.uuid, "kt_04_newbie", "PlayerA");
        assert!(rx.try_recv().is_err());

        // 4. Re-adding PlayerA to kt_04_newbie with identical metadata skips redundant UpdateInfo
        //    and emits ONLY AddPlayers; updating metadata emits UpdateInfo without duplicate AddPlayers;
        //    moving PlayerA to bw_red removes PlayerA from kt_04_newbie's tracked membership.
        inner.set_tablist_team(
            viewer.profile.uuid,
            "kt_04_newbie",
            "PlayerA",
            "§7[新兵] ",
            "",
            7,
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                team_name: "kt_04_newbie".to_string(),
                mode: TeamMode::AddPlayers(vec!["PlayerA".to_string()]),
            }
        );
        assert!(rx.try_recv().is_err());

        // Changing prefix on existing member emits ONLY UpdateInfo (not duplicate AddPlayers)
        inner.set_tablist_team(
            viewer.profile.uuid,
            "kt_04_newbie",
            "PlayerA",
            "§a[老兵] ",
            "",
            10,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                ref team_name,
                mode: TeamMode::UpdateInfo { .. },
            } if team_name == "kt_04_newbie"
        ));
        assert!(rx.try_recv().is_err());

        inner.set_tablist_team(viewer.profile.uuid, "bw_red", "PlayerA", "§c[红] ", "", 12);
        assert!(matches!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                ref team_name,
                mode: TeamMode::Create { ref players, .. },
            } if team_name == "bw_red" && players == &vec!["PlayerA".to_string()]
        ));

        inner.remove_tablist_team_entry(viewer.profile.uuid, "kt_04_newbie", "PlayerA");
        assert!(rx.try_recv().is_err());

        // Removing PlayerA from the new team bw_red still works once and not twice.
        inner.remove_tablist_team_entry(viewer.profile.uuid, "bw_red", "PlayerA");
        assert_eq!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                team_name: "bw_red".to_string(),
                mode: TeamMode::RemovePlayers(vec!["PlayerA".to_string()]),
            }
        );
        inner.remove_tablist_team_entry(viewer.profile.uuid, "bw_red", "PlayerA");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn perform_respawn_rejected_for_live_player_and_allowed_when_dead() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let far_loc = Location::new(42.0, 10.0, 42.0, 0.0, 0.0, true);
        let (player, mut rx) = insert_test_player(&inner, "Respawner", far_loc, GameMode::Survival);

        // Injure player to 4.0 HP (alive) and inject spoofed PerformRespawn
        inner.set_health(player.profile.uuid, 4.0, 8);
        while rx.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClientStatus {
                action: a05777mc_protocol::ClientStatusAction::PerformRespawn,
            },
        );
        // Live player must stay injured and unmoved with no Respawn packet
        assert!((player.state.read().health - 4.0).abs() < 1e-4);
        assert!((player.state.read().location.x - 42.0).abs() < 1e-4);
        assert!(rx.try_recv().is_err());

        // Mark dead via set_health(0.0) and now PerformRespawn heals and teleports to spawn
        inner.set_health(player.profile.uuid, 0.0, 0);
        while rx.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClientStatus {
                action: a05777mc_protocol::ClientStatusAction::PerformRespawn,
            },
        );
        assert!((player.state.read().health - 20.0).abs() < 1e-4);
        let spawn = inner.default_world().spawn_location();
        assert!((player.state.read().location.x - spawn.x).abs() < 1e-4);
    }

    #[tokio::test]
    async fn block_placement_is_server_authoritative_and_consumes_survival_item() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (player, mut rx) = insert_test_player(&inner, "Builder", loc, GameMode::Survival);
        inner.anticheat.on_player_join(
            player.profile.uuid,
            &player.profile.name,
            &inner.default_world_name,
            loc,
            GameMode::Survival,
        );

        let ground = BlockPos::new(1, 3, 1);
        let place_pos = BlockPos::new(1, 4, 1);
        inner
            .default_world()
            .set_block(ground, a05777mc_types::BlockState::new(1, 0));

        // 1. Spoofed held_item with empty server inventory must NOT place a block
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: ground,
                face: 1,
                held_item: Some(ItemStack::new(35, 1, 14)),
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert_eq!(inner.default_world().get_block(place_pos), a05777mc_types::BlockState::AIR);

        // 2. Put 2 wool blocks in hotbar slot 0 and place once -> consumes 1, leaves 1
        player
            .state
            .write()
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(35, 2, 14)));
        while rx.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: ground,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert_eq!(
            inner.default_world().get_block(place_pos),
            a05777mc_types::BlockState::new(35, 14)
        );
        assert_eq!(player.state.read().inventory.held_item().as_ref().unwrap().count, 1);

        // 3. Attempting to overwrite non-replaceable solid block must be rejected
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: ground,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert_eq!(player.state.read().inventory.held_item().as_ref().unwrap().count, 1);

        // 4. Adventure mode cannot place blocks
        inner.set_gamemode(player.profile.uuid, GameMode::Adventure).unwrap();
        let adv_target = BlockPos::new(2, 4, 1);
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(2, 3, 1),
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert_eq!(inner.default_world().get_block(adv_target), a05777mc_types::BlockState::AIR);
    }

    #[tokio::test]
    async fn player_move_event_teleport_preserved_and_nan_rejected() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let start = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (player, _rx) = insert_test_player(&inner, "VoidMover", start, GameMode::Survival);
        inner.anticheat.on_player_join(
            player.profile.uuid,
            &player.profile.name,
            &inner.default_world_name,
            start,
            GameMode::Survival,
        );

        let hub_spawn = Location::new(100.0, 64.0, 100.0, 0.0, 0.0, true);
        let inner_cb = Arc::clone(&inner);
        inner.events.register::<a05777mc_plugin::PlayerMoveEvent, _>(
            "void_tp",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.to.y < 0.0 {
                    let _ = inner_cb.teleport_player(ev.uuid, hub_spawn);
                }
            },
        );

        // Moving into void triggers teleport_player inside PlayerMoveEvent without setting cancelled;
        // handle_movement must not overwrite hub_spawn back with ev.to.
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::PlayerPosition {
                x: 0.2,
                feet_y: -1.0,
                z: 0.2,
                on_ground: false,
            },
        );
        let loc_after = player.state.read().location;
        assert!((loc_after.x - 100.0).abs() < 1e-4);
        assert!((loc_after.y - 64.0).abs() < 1e-4);

        // NaN coordinates must never enter player.state
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::PlayerPosition {
                x: f64::NAN,
                feet_y: 64.0,
                z: 100.0,
                on_ground: false,
            },
        );
        assert!(player.state.read().location.x.is_finite());
        assert!((player.state.read().location.x - 100.0).abs() < 1e-4);
    }

    #[tokio::test]
    async fn container_reach_shared_chest_broadcast_and_cancelled_gui_resync() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (p1, _rx1) = insert_test_player(&inner, "ChestA", loc, GameMode::Survival);
        let (p2, mut rx2) = insert_test_player(&inner, "ChestB", loc, GameMode::Survival);

        // Cancelled custom chest GUI resyncs cached WindowItems
        assert!(inner.open_chest_gui(
            p2.profile.uuid,
            9,
            ChatComponent::text("Shop"),
            3,
            vec![(4, ItemStack::new(264, 1, 0))],
        ));
        while rx2.try_recv().is_ok() {}
        inner.events.register::<a05777mc_plugin::InventoryClickEvent, _>(
            "shop_cancel",
            a05777mc_plugin::EventPriority::Normal,
            |ev| {
                if ev.window_id == 9 {
                    ev.cancelled = true;
                }
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p2,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 9,
                slot: 4,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: Some(ItemStack::new(264, 1, 0)),
            },
        );
        let mut saw_shop_resync = false;
        while let Ok(pkt) = rx2.try_recv() {
            if let PlayClientbound::WindowItems { window_id: 9, slots } = pkt {
                assert_eq!(slots.len(), 27);
                assert_eq!(slots[4].as_ref().unwrap().item_id, 264);
                saw_shop_resync = true;
            }
        }
        assert!(saw_shop_resync);

        // Shared WorldChest click syncs to second viewer, and closing chest ignores wrong window_id
        let chest_pos = BlockPos::new(1, 4, 1);
        inner
            .default_world()
            .set_block(chest_pos, a05777mc_types::BlockState::new(a05777mc_world::block::CHEST, 0));
        assert!(inner
            .deposit_to_chest(&inner.default_world_name, chest_pos, ItemStack::new(266, 5, 0))
            .is_ok());
        assert!(inner.open_world_chest(p1.profile.uuid, &inner.default_world_name, chest_pos));
        assert!(inner.open_world_chest(p2.profile.uuid, &inner.default_world_name, chest_pos));
        while rx2.try_recv().is_ok() {}

        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_WORLD_CHEST,
                slot: 0,
                button: 0,
                action_number: 2,
                mode: 0,
                clicked_item: None,
            },
        );
        let mut saw_shared_sync = false;
        while let Ok(pkt) = rx2.try_recv() {
            if let PlayClientbound::WindowItems {
                window_id: WINDOW_ID_WORLD_CHEST,
                slots,
            } = pkt
            {
                assert!(slots[0].is_none());
                saw_shared_sync = true;
            }
        }
        assert!(saw_shared_sync);
    }

    #[tokio::test]
    async fn pvp_guards_and_commands_and_anticheat_bridge_fixes() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let tmp_cfg = std::env::temp_dir().join(format!("a05777mc_test_cfg_{}.toml", Uuid::new_v4()));
        std::fs::write(&tmp_cfg, cfg.to_toml_string().unwrap()).unwrap();

        let server = ServerBuilder::new(cfg)
            .with_config_path(&tmp_cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (attacker, _rx_a) = insert_test_player(&inner, "Attacker", loc, GameMode::Spectator);
        let (victim, _rx_v) = insert_test_player(&inner, "Victim", loc, GameMode::Creative);
        inner.anticheat.on_player_join(
            attacker.profile.uuid,
            &attacker.profile.name,
            &inner.default_world_name,
            loc,
            GameMode::Spectator,
        );

        // Spectator attacker and Creative invulnerable victim cannot deal melee damage
        crate::play::handler::handle_play_packet(
            &inner,
            &attacker,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: victim.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        assert!((victim.state.read().health - 20.0).abs() < 1e-4);
        inner.set_gamemode(attacker.profile.uuid, GameMode::Survival).unwrap();
        crate::play::handler::handle_play_packet(
            &inner,
            &attacker,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: victim.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        assert!((victim.state.read().health - 20.0).abs() < 1e-4);

        // AC-01: offhand swap (status = 6) must not raise BadPackets violations
        crate::play::handler::handle_play_packet(
            &inner,
            &attacker,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 6,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        assert!(inner.anticheat.get_violations(attacker.profile.uuid).is_empty());

        // /time add i64::MAX must wrap cleanly without overflow panic
        let bungee = inner.bungee_api();
        let res_time = inner.commands.dispatch_with_services(
            a05777mc_plugin::CommandSender::Console,
            &format!("time add {}", i64::MAX),
            Arc::clone(&inner) as Arc<dyn ServerHandle>,
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>,
            bungee.clone(),
            Arc::clone(&inner.services),
        );
        assert!(matches!(res_time, a05777mc_plugin::CommandDispatchResult::Executed));

        // /give Victim 1 200 clamps count to 64
        let res_give = inner.commands.dispatch_with_services(
            a05777mc_plugin::CommandSender::Console,
            "give Victim 1 200",
            Arc::clone(&inner) as Arc<dyn ServerHandle>,
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>,
            bungee.clone(),
            Arc::clone(&inner.services),
        );
        assert!(matches!(res_give, a05777mc_plugin::CommandDispatchResult::Executed));
        assert_eq!(victim.state.read().inventory.held_item().as_ref().unwrap().count, 64);

        // /ac exempt rejects invalid state string instead of enabling exemption
        let bed_pos = BlockPos::new(50, 50, 50);
        inner
            .default_world()
            .set_block(bed_pos, a05777mc_types::BlockState::new(a05777mc_world::block::BED, 0));
        for t in 1..=15 {
            inner.anticheat.tick_decay(t);
        }
        let _ = inner.commands.dispatch_with_services(
            a05777mc_plugin::CommandSender::Console,
            "ac exempt Attacker bogus_arg",
            Arc::clone(&inner) as Arc<dyn ServerHandle>,
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>,
            bungee.clone(),
            Arc::clone(&inner.services),
        );
        let lookup = crate::anticheat_bridge::WorldManagerBlockLookup(Arc::clone(&inner.worlds));
        let dig_before = inner.anticheat.check_dig(
            attacker.profile.uuid,
            &inner.default_world_name,
            bed_pos,
            0,
            1,
            &lookup,
            inner.anticheat.elapsed_ms(),
            16,
        );
        assert!(!dig_before.is_empty());

        let _ = inner.commands.dispatch_with_services(
            a05777mc_plugin::CommandSender::Console,
            "ac exempt Attacker on",
            Arc::clone(&inner) as Arc<dyn ServerHandle>,
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>,
            bungee.clone(),
            Arc::clone(&inner.services),
        );
        let dig_after = inner.anticheat.check_dig(
            attacker.profile.uuid,
            &inner.default_world_name,
            bed_pos,
            0,
            1,
            &lookup,
            inner.anticheat.elapsed_ms() + 100,
            17,
        );
        assert!(dig_after.is_empty());

        // /deop revokes anticheat alerts
        inner.permissions.add_op(attacker.profile.uuid);
        crate::anticheat_bridge::sync_player_anticheat_perms(&inner, attacker.profile.uuid);
        let _ = inner.commands.dispatch_with_services(
            a05777mc_plugin::CommandSender::Console,
            "deop Attacker",
            Arc::clone(&inner) as Arc<dyn ServerHandle>,
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>,
            bungee.clone(),
            Arc::clone(&inner.services),
        );
        assert!(!inner.anticheat.alert_subscribers().contains(&attacker.profile.uuid));

        // /ac reload updates runtime_config from custom config_path
        let mut updated_cfg = ServerConfig::default();
        updated_cfg.network.bind_address = "127.0.0.1:0".to_string();
        updated_cfg.plugins.enabled = false;
        updated_cfg.anticheat.lag_compensation_ms = 777;
        std::fs::write(&tmp_cfg, updated_cfg.to_toml_string().unwrap()).unwrap();
        let _ = inner.commands.dispatch_with_services(
            a05777mc_plugin::CommandSender::Console,
            "ac reload",
            Arc::clone(&inner) as Arc<dyn ServerHandle>,
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>,
            bungee,
            Arc::clone(&inner.services),
        );
        let reload_deadline = Instant::now() + Duration::from_secs(2);
        while inner.config().anticheat.lag_compensation_ms != 777
            && Instant::now() < reload_deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(inner.config().anticheat.lag_compensation_ms, 777);
        assert_eq!(inner.anticheat.config().lag_compensation_ms, 777);
        // Manual /ac exempt on Attacker persists across /deop and /ac reload
        assert!(inner.manual_exempt.contains(&attacker.profile.uuid));
        assert!(inner
            .anticheat
            .check_dig(
                attacker.profile.uuid,
                &inner.default_world_name,
                bed_pos,
                0,
                1,
                &lookup,
                inner.anticheat.elapsed_ms() + 200,
                13,
            )
            .is_empty());

        let _ = std::fs::remove_file(&tmp_cfg);
    }

    #[tokio::test]
    async fn world_transfer_cleans_npcs_sends_respawn_on_dim_change_and_syncs_armor() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        inner.worlds.register_world(
            "nether_arena",
            Arc::new(World::new(
                "nether_arena",
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Nether,
            )),
        );
        let start = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (mover, mut rx_mover) = insert_test_player(&inner, "Mover", start, GameMode::Survival);
        let (observer, _rx_obs) = insert_test_player(&inner, "Observer", start, GameMode::Survival);
        assert!(inner.transfer_player_world(observer.profile.uuid, "nether_arena", start));
        // Equip helmet (slot 5) on observer via set_player_slot
        assert!(inner.set_player_slot(observer.profile.uuid, 5, Some(ItemStack::new(310, 1, 0))));

        let npc_id = inner.spawn_npc(NpcSpec::new(
            "old_npc",
            "Shop",
            inner.default_world_name.clone(),
            start,
        ));
        let npc_uuid = inner.npcs.get(&npc_id).unwrap().profile.uuid;
        while rx_mover.try_recv().is_ok() {}

        assert!(inner.transfer_player_world(mover.profile.uuid, "nether_arena", start));
        let mut saw_npc_remove = false;
        let mut saw_respawn_nether = false;
        let mut saw_helmet_eq = false;
        while let Ok(pkt) = rx_mover.try_recv() {
            match pkt {
                PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids))
                    if uuids.contains(&npc_uuid) =>
                {
                    saw_npc_remove = true;
                }
                PlayClientbound::Respawn {
                    dimension: Dimension::Nether,
                    ..
                } => {
                    saw_respawn_nether = true;
                }
                PlayClientbound::EntityEquipment {
                    entity_id,
                    slot: 4,
                    item: Some(it),
                } if entity_id == observer.entity_id && it.item_id == 310 => {
                    saw_helmet_eq = true;
                }
                _ => {}
            }
        }
        assert!(saw_npc_remove);
        assert!(saw_respawn_nether);
        assert!(saw_helmet_eq);
    }

    #[tokio::test]
    async fn multiversion_respawn_chunk_batch_offhand_and_entity_ids() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        inner.worlds.register_world(
            "nether_respawn",
            Arc::new(World::new(
                "nether_respawn",
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Nether,
            )),
        );
        inner.worlds.register_world(
            "overworld_respawn",
            Arc::new(World::new(
                "overworld_respawn",
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Overworld,
            )),
        );

        // 1. allocate_entity_id always returns >= 1
        for _ in 0..10 {
            assert!(inner.allocate_entity_id().0 >= 1);
        }

        // Insert a 1.21.4 (769) player for testing modern respawn & offhand swap
        let profile = GameProfile::offline("ModernPlayer");
        let eid = inner.allocate_entity_id();
        let loc = Location::new(16.5, 4.0, 16.5, 0.0, 0.0, true);
        let addr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
        let mut state = PlayerState::new(eid, profile.clone(), loc, GameMode::Survival, addr);
        state.view_distance = 2;
        state
            .inventory
            .set_slot(HOTBAR_START, Some(ItemStack::new(276, 1, 0)));
        let (p_raw, rx_raw) = ConnectedPlayer::new(
            eid,
            profile.clone(),
            769,
            "1.21.4".to_string(),
            inner.default_world_name.clone(),
            state,
        );
        let mut rx = TestPacketReceiver::new(rx_raw, 769, -1);
        let player = Arc::new(p_raw);
        inner.register_online_player(Arc::clone(&player), profile.name.to_ascii_lowercase());

        // 2. Offhand swap (status == 6) resyncs active hotbar slot AND clears offhand slot 45
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 6,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        let mut saw_hotbar_resync = false;
        let mut saw_offhand_clear = false;
        while let Ok(pkt) = rx.try_recv() {
            match pkt {
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot,
                    item: Some(it),
                } if slot == HOTBAR_START as i16 && it.item_id == 276 => {
                    saw_hotbar_resync = true;
                }
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 45,
                    item: None,
                } => {
                    saw_offhand_clear = true;
                }
                _ => {}
            }
        }
        assert!(saw_hotbar_resync, "expected active hotbar slot resync on status=6");
        assert!(saw_offhand_clear, "expected offhand slot 45 clear on status=6");

        // 3. Same-world PerformRespawn sends Respawn + ChangeGameState(13) + SetCenterChunk + ChunkBatch + inventory + pos
        inner.set_health(player.profile.uuid, 0.0, 0);
        while rx.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClientStatus {
                action: a05777mc_protocol::ClientStatusAction::PerformRespawn,
            },
        );
        let mut pkts = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            pkts.push(pkt);
        }
        assert_eq!(
            pkts.iter()
                .filter(|p| matches!(p, PlayClientbound::Respawn { .. }))
                .count(),
            1
        );
        assert!(pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::ChangeGameState { reason: 13, .. }
        )));
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::SetCenterChunk { .. })));
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::ChunkBatchStart)));
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::ChunkBatchFinished { batch_size } if *batch_size > 0)));
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerAbilities(_))));
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::HeldItemChange { .. })));
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::WindowItems { window_id: 0, .. })));
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })));

        // 4. Cross-world PerformRespawn to Nether sends Respawn EXACTLY ONCE (no double Respawn!)
        inner.events.register::<PlayerRespawnEvent, _>(
            "cross_world_respawn_test",
            a05777mc_plugin::EventPriority::Normal,
            |ev| {
                ev.respawn_world = "nether_respawn".to_string();
                ev.respawn_location = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
            },
        );
        inner.set_health(player.profile.uuid, 0.0, 0);
        while rx.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClientStatus {
                action: a05777mc_protocol::ClientStatusAction::PerformRespawn,
            },
        );
        let mut cross_pkts = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            cross_pkts.push(pkt);
        }
        assert_eq!(
            cross_pkts
                .iter()
                .filter(|p| matches!(p, PlayClientbound::Respawn { .. }))
                .count(),
            1,
            "cross-world PerformRespawn must send Respawn exactly once"
        );
        assert!(cross_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::ChangeGameState { reason: 13, .. }
        )));
        assert!(cross_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::SetCenterChunk { .. })));
        assert!(cross_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::ChunkBatchStart)));
        assert!(cross_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::ChunkBatchFinished { batch_size } if *batch_size > 0)));
    }

    #[tokio::test]
    async fn send_player_spawn_and_equipment_sends_full_held_nbt_and_hides_armor_when_invisible() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (viewer, mut viewer_rx) = insert_test_player(&inner, "Viewer", loc, GameMode::Survival);
        let (target, _target_rx) = insert_test_player(&inner, "Target", loc, GameMode::Survival);

        let held_sword = ItemStack::new(276, 1, 12)
            .with_display_name("§b锋利钻石剑")
            .with_enchants(&[(16, 1)]);
        let helmet = ItemStack::new(298, 1, 0).with_leather_color(0xE53935);
        let boots = ItemStack::new(309, 1, 0).with_enchants(&[(0, 2)]);
        {
            let mut st = target.state.write();
            st.inventory.set_slot(HOTBAR_START, Some(held_sword.clone()));
            st.inventory.set_slot(5, Some(helmet.clone()));
            st.inventory.set_slot(8, Some(boots.clone()));
        }

        // Visible target: SpawnPlayer + EntityHeadLook + held EntityEquipment(slot=0) with full NBT + armor slots
        inner.send_player_spawn_and_equipment(&viewer, &target);
        let mut pkts = Vec::new();
        while let Ok(pkt) = viewer_rx.try_recv() {
            pkts.push(pkt);
        }
        assert!(pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { entity_id, slot: 0, item: Some(it) }
                if *entity_id == target.entity_id && *it == held_sword
        )));
        assert!(pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { entity_id, slot: 4, item: Some(it) }
                if *entity_id == target.entity_id && *it == helmet
        )));
        assert!(pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { entity_id, slot: 1, item: Some(it) }
                if *entity_id == target.entity_id && *it == boots
        )));

        // Invisible target: still sends held EntityEquipment(slot=0), must NOT send armor slots 1..=4
        target.invisible.store(true, Ordering::Relaxed);
        inner.send_player_spawn_and_equipment(&viewer, &target);
        let mut invis_pkts = Vec::new();
        while let Ok(pkt) = viewer_rx.try_recv() {
            invis_pkts.push(pkt);
        }
        assert!(invis_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { entity_id, slot: 0, item: Some(it) }
                if *entity_id == target.entity_id && *it == held_sword
        )));
        assert!(
            !invis_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::EntityEquipment { entity_id, slot, .. }
                    if *entity_id == target.entity_id && (1..=4).contains(slot)
            )),
            "invisible target must not send armor EntityEquipment slots 1..=4 on spawn"
        );
    }

    #[tokio::test]
    async fn set_invisible_hides_and_restores_armor_and_suppresses_armor_broadcasts() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (target, mut target_rx) = insert_test_player(&inner, "Ninja", loc, GameMode::Survival);
        let (_viewer, mut viewer_rx) =
            insert_test_player(&inner, "Observer", loc, GameMode::Survival);

        let helmet = ItemStack::new(298, 1, 0).with_leather_color(0x1E88E5);
        let chest = ItemStack::new(299, 1, 0).with_leather_color(0x1E88E5);
        let legs = ItemStack::new(308, 1, 0);
        let boots = ItemStack::new(309, 1, 0);
        assert!(inner.set_player_slot(target.profile.uuid, 5, Some(helmet.clone())));
        assert!(inner.set_player_slot(target.profile.uuid, 6, Some(chest.clone())));
        assert!(inner.set_player_slot(target.profile.uuid, 7, Some(legs.clone())));
        assert!(inner.set_player_slot(target.profile.uuid, 8, Some(boots.clone())));
        while viewer_rx.try_recv().is_ok() {}
        while target_rx.try_recv().is_ok() {}

        // set_invisible(true) hides armor slots 1..=4 on observer
        inner.set_invisible(target.profile.uuid, true);
        let mut hidden_slots = Vec::new();
        while let Ok(pkt) = viewer_rx.try_recv() {
            if let PlayClientbound::EntityEquipment {
                entity_id,
                slot,
                item: None,
            } = pkt
            {
                if entity_id == target.entity_id {
                    hidden_slots.push(slot);
                }
            }
        }
        hidden_slots.sort();
        assert_eq!(hidden_slots, vec![1, 2, 3, 4]);

        // While invisible, updating armor via set_player_slot sends SetSlot to self but NO EntityEquipment to observer
        let upgraded_boots = ItemStack::new(313, 1, 0).with_enchants(&[(0, 1)]);
        while target_rx.try_recv().is_ok() {}
        assert!(inner.set_player_slot(target.profile.uuid, 8, Some(upgraded_boots.clone())));
        let mut self_saw_set_slot = false;
        while let Ok(pkt) = target_rx.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::SetSlot { window_id: 0, slot: 8, item: Some(ref it) }
                    if *it == upgraded_boots
            ) {
                self_saw_set_slot = true;
            }
        }
        assert!(self_saw_set_slot, "player must still receive own SetSlot while invisible");
        assert!(
            viewer_rx.try_recv().is_err(),
            "armor EntityEquipment must be suppressed for other viewers while invisible"
        );

        // Also verify inventory click changing armor slot 5 while invisible suppresses armor broadcast
        *target.cursor_item.lock() = Some(ItemStack::new(310, 1, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &target,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 5,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: None,
            },
        );
        assert!(
            viewer_rx.try_recv().is_err(),
            "inventory click on armor slot while invisible must not broadcast EntityEquipment"
        );

        // set_invisible(false) restores current armor slots 1..=4 to observer
        inner.set_invisible(target.profile.uuid, false);
        let mut restored: HashMap<i16, Slot> = HashMap::new();
        while let Ok(pkt) = viewer_rx.try_recv() {
            if let PlayClientbound::EntityEquipment {
                entity_id,
                slot,
                item,
            } = pkt
            {
                if entity_id == target.entity_id {
                    restored.insert(slot, item);
                }
            }
        }
        assert_eq!(restored.get(&1), Some(&Some(upgraded_boots)));
        assert_eq!(restored.get(&2), Some(&Some(legs)));
        assert_eq!(restored.get(&3), Some(&Some(chest)));
        assert_eq!(restored.get(&4), Some(&Some(ItemStack::new(310, 1, 0))));
    }

    #[tokio::test]
    async fn npc_spawn_and_despawn_manage_hide_nametag_scoreboard_team() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (_viewer1, mut rx1) = insert_test_player(&inner, "Viewer1", loc, GameMode::Survival);

        // 1. Spawning first NPC creates `_a05777mc_npcs` team with nameTagVisibility="never"
        let npc1 = inner.spawn_npc(NpcSpec::new(
            "shop_npc",
            "§e道具商店",
            inner.default_world_name.clone(),
            loc,
        ));
        let npc1_name = format!("NPC_{}", npc1.0);
        let mut saw_create = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::Teams {
                team_name,
                mode:
                    TeamMode::Create {
                        name_tag_visibility,
                        color,
                        players,
                        ..
                    },
            } = pkt
            {
                if team_name == NPC_HIDE_NAMETAG_TEAM {
                    assert_eq!(name_tag_visibility, "never");
                    assert_eq!(color, -1);
                    assert_eq!(players, vec![npc1_name.clone()]);
                    saw_create = true;
                }
            }
        }
        assert!(saw_create, "expected TeamMode::Create for _a05777mc_npcs");

        // 2. Spawning second NPC appends via AddPlayers
        let npc2 = inner.spawn_npc(NpcSpec::new(
            "upgrade_npc",
            "§b团队升级",
            inner.default_world_name.clone(),
            loc,
        ));
        let npc2_name = format!("NPC_{}", npc2.0);
        let mut saw_add = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::Teams {
                team_name,
                mode: TeamMode::AddPlayers(players),
            } = pkt
            {
                if team_name == NPC_HIDE_NAMETAG_TEAM {
                    assert_eq!(players, vec![npc2_name.clone()]);
                    saw_add = true;
                }
            }
        }
        assert!(saw_add, "expected TeamMode::AddPlayers for second NPC");

        // 3. Despawning first NPC removes it via RemovePlayers
        inner.despawn_npc(npc1);
        let mut saw_remove = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::Teams {
                team_name,
                mode: TeamMode::RemovePlayers(players),
            } = pkt
            {
                if team_name == NPC_HIDE_NAMETAG_TEAM {
                    assert_eq!(players, vec![npc1_name.clone()]);
                    saw_remove = true;
                }
            }
        }
        assert!(saw_remove, "expected TeamMode::RemovePlayers on despawn_npc");

        // 4. Newly joining viewer receives TeamMode::Create via send_world_entities_to
        let (viewer2, mut rx2) = insert_test_player(&inner, "Viewer2", loc, GameMode::Survival);
        inner.send_world_entities_to(&viewer2, &inner.default_world_name);
        let mut saw_join_create = false;
        while let Ok(pkt) = rx2.try_recv() {
            if let PlayClientbound::Teams {
                team_name,
                mode:
                    TeamMode::Create {
                        name_tag_visibility,
                        players,
                        ..
                    },
            } = pkt
            {
                if team_name == NPC_HIDE_NAMETAG_TEAM {
                    assert_eq!(name_tag_visibility, "never");
                    assert_eq!(players, vec![npc2_name.clone()]);
                    saw_join_create = true;
                }
            }
        }
        assert!(
            saw_join_create,
            "expected send_world_entities_to to create _a05777mc_npcs team for joining viewer"
        );
    }

    #[tokio::test]
    async fn container_click_respects_max_stack_size_and_cancelled_gui_resyncs_cursor() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (player, mut rx) = insert_test_player(&inner, "ChestTester", loc, GameMode::Survival);

        // 1. Unstackable diamond sword (id=276, max_stack_size=1) must NOT stack to 2 in a chest
        let chest_pos = BlockPos::new(1, 4, 1);
        inner
            .default_world()
            .set_block(chest_pos, BlockState::new(a05777mc_world::block::CHEST, 0));
        assert!(inner
            .deposit_to_chest(&world_name, chest_pos, ItemStack::new(276, 1, 0))
            .is_ok());
        assert!(inner.open_world_chest(player.profile.uuid, &world_name, chest_pos));

        // Put another identical diamond sword on the player's cursor and left-click slot 0
        *player.cursor_item.lock() = Some(ItemStack::new(276, 1, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_WORLD_CHEST,
                slot: 0,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: None,
            },
        );
        {
            let chest = inner.chest_container_arc(&world_name, chest_pos);
            let slots = chest.lock();
            assert_eq!(slots[0].as_ref().unwrap().count, 1);
        }
        assert_eq!(player.cursor_item.lock().as_ref().unwrap().count, 1);

        // Right-click slot 0 with diamond sword on cursor must also NOT stack to 2
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_WORLD_CHEST,
                slot: 0,
                button: 1,
                action_number: 2,
                mode: 0,
                clicked_item: None,
            },
        );
        {
            let chest = inner.chest_container_arc(&world_name, chest_pos);
            let slots = chest.lock();
            assert_eq!(slots[0].as_ref().unwrap().count, 1);
        }
        assert_eq!(player.cursor_item.lock().as_ref().unwrap().count, 1);

        // Ender pearls (id=368, max_stack_size=16) cap at 16 when left-clicking in chest
        {
            let chest = inner.chest_container_arc(&world_name, chest_pos);
            chest.lock()[1] = Some(ItemStack::new(368, 12, 0));
        }
        *player.cursor_item.lock() = Some(ItemStack::new(368, 8, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: WINDOW_ID_WORLD_CHEST,
                slot: 1,
                button: 0,
                action_number: 3,
                mode: 0,
                clicked_item: None,
            },
        );
        {
            let chest = inner.chest_container_arc(&world_name, chest_pos);
            assert_eq!(chest.lock()[1].as_ref().unwrap().count, 16);
        }
        assert_eq!(player.cursor_item.lock().as_ref().unwrap().count, 4);
        *player.cursor_item.lock() = None;

        // 2. Cancelled GUI click that re-opens another Chest GUI (incrementing gui_seq) must still
        //    send SetSlot(-1, -1, None) after the re-opened GUI packets to clear < 1.17.1 client cursors
        assert!(inner.open_chest_gui(
            player.profile.uuid,
            12,
            ChatComponent::text("Tab 1"),
            3,
            vec![(0, ItemStack::new(265, 1, 0))],
        ));
        while rx.try_recv().is_ok() {}
        let inner_cb = Arc::clone(&inner);
        inner.events.register::<a05777mc_plugin::InventoryClickEvent, _>(
            "tab_switch_resync",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.window_id == 12 {
                    ev.cancelled = true;
                    inner_cb.open_chest_gui(
                        ev.uuid,
                        12,
                        ChatComponent::text("Tab 2"),
                        3,
                        vec![(1, ItemStack::new(266, 1, 0))],
                    );
                }
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 12,
                slot: 0,
                button: 0,
                action_number: 4,
                mode: 0,
                clicked_item: Some(ItemStack::new(265, 1, 0)),
            },
        );
        let mut pkts = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            pkts.push(pkt);
        }
        assert!(pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::OpenWindow { window_id: 12, .. })));
        assert!(
            matches!(
                pkts.last(),
                Some(PlayClientbound::SetSlot {
                    window_id: -1,
                    slot: -1,
                    item: None
                })
            ),
            "expected final SetSlot(-1, -1, None) to clear client cursor after GUI re-open, got: {pkts:?}"
        );
    }

    #[test]
    fn directional_block_placement_metadata_covers_all_orientations() {
        use crate::play::handler::compute_placed_block_state;
        use a05777mc_types::Direction;
        use a05777mc_world::block;

        // 1. Ladders: wall face North=2, South=3, West=4, East=5; Up/Down never 0
        assert_eq!(
            compute_placed_block_state(block::LADDER, 0, Direction::North, 8, 0.0, 0.0),
            BlockState::new(block::LADDER, 2)
        );
        assert_eq!(
            compute_placed_block_state(block::LADDER, 0, Direction::South, 8, 0.0, 0.0),
            BlockState::new(block::LADDER, 3)
        );
        assert_eq!(
            compute_placed_block_state(block::LADDER, 0, Direction::West, 8, 0.0, 0.0),
            BlockState::new(block::LADDER, 4)
        );
        assert_eq!(
            compute_placed_block_state(block::LADDER, 0, Direction::East, 8, 0.0, 0.0),
            BlockState::new(block::LADDER, 5)
        );
        // Placed on Up while looking South (yaw=0) -> opposite is North (2), never 0
        let up_ladder = compute_placed_block_state(block::LADDER, 0, Direction::Up, 16, 0.0, 0.0);
        assert!((2..=5).contains(&up_ladder.metadata()));
        assert_eq!(up_ladder.metadata(), 2);

        // 2. Torches & Redstone Torches
        assert_eq!(
            compute_placed_block_state(block::TORCH, 0, Direction::East, 8, 0.0, 0.0).metadata(),
            1
        );
        assert_eq!(
            compute_placed_block_state(block::TORCH, 0, Direction::West, 8, 0.0, 0.0).metadata(),
            2
        );
        assert_eq!(
            compute_placed_block_state(block::REDSTONE_TORCH, 0, Direction::South, 8, 0.0, 0.0)
                .metadata(),
            3
        );
        assert_eq!(
            compute_placed_block_state(
                block::UNLIT_REDSTONE_TORCH,
                0,
                Direction::North,
                8,
                0.0,
                0.0
            )
            .metadata(),
            4
        );
        assert_eq!(
            compute_placed_block_state(block::TORCH, 0, Direction::Up, 16, 0.0, 0.0).metadata(),
            5
        );
        assert_eq!(
            compute_placed_block_state(block::TORCH, 0, Direction::Down, 0, 0.0, 0.0).metadata(),
            5
        );

        // 3. Chests / Ender Chests / Furnaces: face toward player
        assert_eq!(
            compute_placed_block_state(block::CHEST, 0, Direction::Up, 16, 0.0, 0.0).metadata(),
            2 // looking South -> chest faces North (toward player)
        );
        assert_eq!(
            compute_placed_block_state(block::ENDER_CHEST, 0, Direction::Up, 16, 180.0, 0.0)
                .metadata(),
            3 // looking North -> faces South
        );
        assert_eq!(
            compute_placed_block_state(block::FURNACE, 0, Direction::Up, 16, 270.0, 0.0)
                .metadata(),
            4 // looking East -> faces West
        );
        assert_eq!(
            compute_placed_block_state(block::TRAPPED_CHEST, 0, Direction::Up, 16, 90.0, 0.0)
                .metadata(),
            5 // looking West -> faces East
        );

        // 4. Dispensers / Droppers / Pistons: up/down by pitch, else 2..=5
        assert_eq!(
            compute_placed_block_state(block::DISPENSER, 0, Direction::Up, 16, 0.0, 60.0)
                .metadata(),
            1
        );
        assert_eq!(
            compute_placed_block_state(block::PISTON, 0, Direction::Down, 0, 0.0, -60.0)
                .metadata(),
            0
        );
        assert_eq!(
            compute_placed_block_state(block::DROPPER, 0, Direction::Up, 16, 180.0, 0.0)
                .metadata(),
            3
        );

        // 5. Stairs: facing away (0=E,1=W,2=S,3=N) + top bit 0x04
        assert_eq!(
            compute_placed_block_state(block::OAK_STAIRS, 0, Direction::Up, 16, 270.0, 0.0)
                .metadata(),
            0
        );
        assert_eq!(
            compute_placed_block_state(block::STONE_STAIRS, 0, Direction::Down, 0, 180.0, 0.0)
                .metadata(),
            3 | 0x04
        );
        assert_eq!(
            compute_placed_block_state(block::QUARTZ_STAIRS, 0, Direction::North, 12, 90.0, 0.0)
                .metadata(),
            1 | 0x04
        );

        // 6. Slabs: variant + top bit 0x08
        assert_eq!(
            compute_placed_block_state(block::STONE_SLAB, 5, Direction::Up, 16, 0.0, 0.0)
                .metadata(),
            5
        );
        assert_eq!(
            compute_placed_block_state(block::STONE_SLAB, 5, Direction::Down, 0, 0.0, 0.0)
                .metadata(),
            5 | 0x08
        );
        assert_eq!(
            compute_placed_block_state(block::WOODEN_SLAB, 2, Direction::East, 10, 0.0, 0.0)
                .metadata(),
            2 | 0x08
        );

        // 7. Logs, Hay Bale, Quartz Pillar
        assert_eq!(
            compute_placed_block_state(block::LOG, 1, Direction::Up, 16, 0.0, 0.0).metadata(),
            1
        );
        assert_eq!(
            compute_placed_block_state(block::LOG, 1, Direction::East, 8, 0.0, 0.0).metadata(),
            1 | 0x04
        );
        assert_eq!(
            compute_placed_block_state(block::LOG2, 1, Direction::North, 8, 0.0, 0.0).metadata(),
            1 | 0x08
        );
        assert_eq!(
            compute_placed_block_state(block::HAY_BLOCK, 0, Direction::West, 8, 0.0, 0.0)
                .metadata(),
            4
        );
        assert_eq!(
            compute_placed_block_state(block::HAY_BLOCK, 0, Direction::South, 8, 0.0, 0.0)
                .metadata(),
            8
        );
        assert_eq!(
            compute_placed_block_state(block::QUARTZ_BLOCK, 2, Direction::Up, 16, 0.0, 0.0)
                .metadata(),
            2
        );
        assert_eq!(
            compute_placed_block_state(block::QUARTZ_BLOCK, 2, Direction::East, 8, 0.0, 0.0)
                .metadata(),
            3
        );
        assert_eq!(
            compute_placed_block_state(block::QUARTZ_BLOCK, 2, Direction::North, 8, 0.0, 0.0)
                .metadata(),
            4
        );
        assert_eq!(
            compute_placed_block_state(block::QUARTZ_BLOCK, 1, Direction::North, 8, 0.0, 0.0)
                .metadata(),
            1
        );

        // 8. Fence Gates, Trapdoors, Buttons, Pumpkins
        assert_eq!(
            compute_placed_block_state(block::FENCE_GATE, 0, Direction::Up, 16, 90.0, 0.0)
                .metadata(),
            1
        );
        assert_eq!(
            compute_placed_block_state(block::TRAPDOOR, 0, Direction::South, 12, 0.0, 0.0)
                .metadata(),
            1 | 0x08
        );
        assert_eq!(
            compute_placed_block_state(block::IRON_TRAPDOOR, 0, Direction::North, 4, 0.0, 0.0)
                .metadata(),
            0
        );
        assert_eq!(
            compute_placed_block_state(block::STONE_BUTTON, 0, Direction::Down, 0, 0.0, 0.0)
                .metadata(),
            0
        );
        assert_eq!(
            compute_placed_block_state(block::WOODEN_BUTTON, 0, Direction::Up, 16, 0.0, 0.0)
                .metadata(),
            5
        );
        assert_eq!(
            compute_placed_block_state(block::PUMPKIN, 0, Direction::Up, 16, 180.0, 0.0)
                .metadata(),
            0 // looking North -> pumpkin faces South (toward player)
        );
        assert_eq!(
            compute_placed_block_state(block::LIT_PUMPKIN, 0, Direction::Up, 16, 0.0, 0.0)
                .metadata(),
            2 // looking South -> jack o'lantern faces North (toward player)
        );
    }

    #[tokio::test]
    async fn chunk_block_entities_chest_lid_action_and_scoreboard_legacy_clamping() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        // 1. chunk_data_packet_for returns ChunkData when empty, ChunkDataWithBlockEntities when populated
        let cpos = ChunkPos::new(0, 0);
        assert!(matches!(
            chunk_data_packet_for(&world, cpos, true),
            PlayClientbound::ChunkData { primary_bit_mask, .. } if primary_bit_mask != 0
        ));
        world.set_block_entity(a05777mc_world::ChunkBlockEntity {
            x: 2,
            y: 4,
            z: 2,
            id: "Sign".to_string(),
            nbt: vec![0x0A, 0x00, 0x00, 0x00],
        });
        match chunk_data_packet_for(&world, cpos, true) {
            PlayClientbound::ChunkDataWithBlockEntities {
                chunk_x,
                chunk_z,
                block_entities,
                ..
            } => {
                assert_eq!((chunk_x, chunk_z), (0, 0));
                assert_eq!(block_entities.len(), 1);
                assert_eq!(block_entities[0].id, "Sign");
            }
            other => panic!("expected ChunkDataWithBlockEntities, got {other:?}"),
        }

        // 2. World spawn location API
        let custom_spawn = Location::new(12.5, 70.0, -4.5, 90.0, 0.0, true);
        inner.set_world_spawn_location(&world_name, custom_spawn);
        assert_eq!(inner.world_spawn_location(&world_name), Some(custom_spawn));

        // 3. Chest & Ender Chest BlockAction lid open/close viewer counts
        let loc = Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "LidA", loc, GameMode::Survival);
        let (p2, mut rx2) = insert_test_player(&inner, "LidB", loc, GameMode::Survival);
        let chest_pos = BlockPos::new(1, 4, 1);
        world.set_block(chest_pos, BlockState::new(a05777mc_world::block::CHEST, 2));
        while rx1.try_recv().is_ok() {}
        while rx2.try_recv().is_ok() {}

        assert!(inner.open_world_chest(p1.profile.uuid, &world_name, chest_pos));
        let mut saw_open_1 = false;
        while let Ok(pkt) = rx2.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::BlockAction {
                    location,
                    byte1: 1,
                    byte2: 1,
                    block_type: 54
                } if location == chest_pos
            ) {
                saw_open_1 = true;
            }
        }
        assert!(saw_open_1, "expected BlockAction(byte1=1, byte2=1, chest=54) on open");

        while rx1.try_recv().is_ok() {}
        assert!(inner.open_world_chest(p2.profile.uuid, &world_name, chest_pos));
        inner.flush_dirty_container_lids();
        let mut saw_open_2 = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::BlockAction {
                    location,
                    byte1: 1,
                    byte2: 2,
                    block_type: 54
                } if location == chest_pos
            ) {
                saw_open_2 = true;
            }
        }
        assert!(saw_open_2, "expected BlockAction(byte2=2) when second viewer opens chest");

        inner.close_window(p1.profile.uuid, WINDOW_ID_WORLD_CHEST);
        inner.close_window(p2.profile.uuid, WINDOW_ID_WORLD_CHEST);
        inner.flush_dirty_container_lids();
        let mut saw_close_0 = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::BlockAction {
                    location,
                    byte1: 1,
                    byte2: 0,
                    block_type: 54
                } if location == chest_pos
            ) {
                saw_close_0 = true;
            }
        }
        assert!(saw_close_0, "expected BlockAction(byte2=0) when last viewer closes chest");

        // Ender chest lid animation (block_type=130) via right-click handler
        let echest_pos = BlockPos::new(2, 4, 1);
        world.set_block(echest_pos, BlockState::new(a05777mc_world::block::ENDER_CHEST, 2));
        while rx2.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: echest_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        let mut saw_echest_open = false;
        while let Ok(pkt) = rx2.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::BlockAction {
                    location,
                    byte1: 1,
                    byte2: 1,
                    block_type: 130
                } if location == echest_pos
            ) {
                saw_echest_open = true;
            }
        }
        assert!(saw_echest_open, "expected EnderChest BlockAction(byte2=1, block_type=130)");
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::CloseWindow {
                window_id: WINDOW_ID_ENDER_CHEST,
            },
        );
        inner.flush_dirty_container_lids();
        let mut saw_echest_close = false;
        while let Ok(pkt) = rx2.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::BlockAction {
                    location,
                    byte1: 1,
                    byte2: 0,
                    block_type: 130
                } if location == echest_pos
            ) {
                saw_echest_close = true;
            }
        }
        assert!(saw_echest_close, "expected EnderChest BlockAction(byte2=0, block_type=130)");

        // 4. Scoreboard <= 340 clamps title <= 32 UTF-16 & line <= 40 UTF-16 without dangling §
        let long_title = "§e§l".to_string() + &"A".repeat(40);
        let long_line = format!("{}§aXYZ", "B".repeat(39));
        while rx1.try_recv().is_ok() {}
        inner.set_sidebar_scoreboard(p1.profile.uuid, &long_title, &[long_line]);
        let mut saw_clamped_obj = false;
        let mut saw_clamped_score = false;
        while let Ok(pkt) = rx1.try_recv() {
            match pkt {
                PlayClientbound::ScoreboardObjective {
                    value: Some(v), ..
                } => {
                    assert!(v.encode_utf16().count() <= 32);
                    assert!(!v.ends_with('§'));
                    saw_clamped_obj = true;
                }
                PlayClientbound::UpdateScore { score_name, .. } => {
                    assert!(score_name.encode_utf16().count() <= 40);
                    assert!(!score_name.ends_with('§'));
                    saw_clamped_score = true;
                }
                _ => {}
            }
        }
        assert!(saw_clamped_obj && saw_clamped_score);

        // 5. Legacy (< 761) NPC Tablist delayed cleanup vs modern (>= 761) untouched
        let modern_profile = GameProfile::offline("ModernViewer");
        let modern_eid = inner.allocate_entity_id();
        let addr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
        let modern_state =
            PlayerState::new(modern_eid, modern_profile.clone(), loc, GameMode::Survival, addr);
        let (modern_raw, modern_rx_raw) = ConnectedPlayer::new(
            modern_eid,
            modern_profile.clone(),
            769,
            "1.21.4".to_string(),
            world_name.clone(),
            modern_state,
        );
        let mut modern_rx = TestPacketReceiver::new(modern_rx_raw, 769, -1);
        let modern = Arc::new(modern_raw);
        inner.register_online_player(
            Arc::clone(&modern),
            modern_profile.name.to_ascii_lowercase(),
        );

        while rx1.try_recv().is_ok() {}
        while modern_rx.try_recv().is_ok() {}
        let npc_id = inner.spawn_npc(NpcSpec::new("tab_clean_npc", "Shop", world_name, loc));
        let npc_uuid = inner.npcs.get(&npc_id).unwrap().profile.uuid;
        while rx1.try_recv().is_ok() {}
        while modern_rx.try_recv().is_ok() {}

        // Before 20 ticks: no RemovePlayer yet
        flush_pending_npc_tab_removals(&inner, NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS - 1);
        assert!(rx1.try_recv().is_err());
        // At 20 ticks: legacy 1.8.9 receives RemovePlayer, modern 1.21.4 does NOT
        flush_pending_npc_tab_removals(&inner, NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS);
        let mut legacy_removed = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids)) = pkt {
                if uuids.contains(&npc_uuid) {
                    legacy_removed = true;
                }
            }
        }
        assert!(legacy_removed, "expected delayed RemovePlayer for NPC on protocol < 761");
        assert!(
            modern_rx.try_recv().is_err(),
            "protocol >= 761 uses listed=false and must not receive delayed RemovePlayer"
        );
    }

    #[tokio::test]
    async fn survival_instant_break_oob_place_rollback_and_anticheat_bridge_fixes() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.pvp = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "AcBridgeA", loc, GameMode::Survival);
        let (p2, _rx2) = insert_test_player(&inner, "AcBridgeB", loc, GameMode::Survival);
        inner.anticheat.on_player_join(
            p1.profile.uuid,
            &p1.profile.name,
            &world_name,
            loc,
            GameMode::Survival,
        );
        inner.anticheat.on_player_join(
            p2.profile.uuid,
            &p2.profile.name,
            &world_name,
            loc,
            GameMode::Survival,
        );
        for t in 1..=10 {
            inner.anticheat.tick_decay(t);
        }

        // 1. Survival instant-break on status == 0 (TNT + Wool with Shears Eff V) & graceful status == 2 on AIR
        let tnt_pos = BlockPos::new(1, 4, 0);
        world.set_block(tnt_pos, BlockState::new(a05777mc_world::block::TNT, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: tnt_pos,
                face: 1,
            },
        );
        assert_eq!(world.get_block(tnt_pos), BlockState::AIR);
        // Follow-up status == 2 on now-AIR block must not trigger FastBreak
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 2,
                location: tnt_pos,
                face: 1,
            },
        );
        assert!(inner.anticheat.get_violations(p1.profile.uuid).is_empty());

        // Bedrock must NOT instant-break on status == 0
        let bedrock_pos = BlockPos::new(2, 4, 0);
        world.set_block(bedrock_pos, BlockState::new(a05777mc_world::block::BEDROCK, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: bedrock_pos,
                face: 1,
            },
        );
        assert_eq!(
            world.get_block(bedrock_pos),
            BlockState::new(a05777mc_world::block::BEDROCK, 0)
        );

        // Wool + Shears Eff V instant-breaks on status == 0
        let wool_pos = BlockPos::new(1, 5, 0);
        world.set_block(wool_pos, BlockState::new(a05777mc_world::block::WOOL, 0));
        let eff_shears = ItemStack::new(359, 1, 0).with_enchants(&[(32, 5)]);
        assert!(inner.set_player_slot(p1.profile.uuid, HOTBAR_START, Some(eff_shears)));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: wool_pos,
                face: 1,
            },
        );
        assert_eq!(world.get_block(wool_pos), BlockState::AIR);

        // 2. Adventure mode digging (status <= 2) must NOT invoke anticheat check_dig
        let far_bed = BlockPos::new(50, 50, 50);
        world.set_block(far_bed, BlockState::new(a05777mc_world::block::BED, 0));
        inner.set_gamemode(p1.profile.uuid, GameMode::Adventure).unwrap();
        for t in 11..=40 {
            inner.anticheat.tick_decay(t);
        }
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: far_bed,
                face: 1,
            },
        );
        assert!(inner.anticheat.get_violations(p1.profile.uuid).is_empty());
        inner.set_gamemode(p1.profile.uuid, GameMode::Survival).unwrap();
        for t in 41..=70 {
            inner.anticheat.tick_decay(t);
        }

        // 3. 1.18+ out-of-range Y placement (y = -1) sends BlockChange(AIR) + SetSlot resync
        assert!(inner.set_player_slot(
            p1.profile.uuid,
            HOTBAR_START,
            Some(ItemStack::new(35, 10, 0))
        ));
        while rx1.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(0, 0, 0),
                face: 0, // Down -> target_pos.y == -1
                held_item: None,
                cursor_x: 8,
                cursor_y: 0,
                cursor_z: 8,
            },
        );
        let mut saw_oob_air = false;
        let mut saw_slot_resync = false;
        while let Ok(pkt) = rx1.try_recv() {
            match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if location == BlockPos::new(0, -1, 0) && block_state == BlockState::AIR => {
                    saw_oob_air = true;
                }
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot,
                    ..
                } if slot == HOTBAR_START as i16 => {
                    saw_slot_resync = true;
                }
                _ => {}
            }
        }
        assert!(saw_oob_air, "expected BlockChange(AIR) rollback for y=-1 placement");
        assert!(saw_slot_resync, "expected held SetSlot resync for y=-1 placement");

        // 4. Passenger attach / eject does NOT inject phantom pending_teleport
        assert!(inner.set_passenger(p1.profile.uuid, p2.profile.uuid));
        assert!(!inner.anticheat.has_pending_teleport(p2.profile.uuid));
        assert_eq!(inner.eject_passenger(p1.profile.uuid), Some(p2.profile.uuid));
        assert!(!inner.anticheat.has_pending_teleport(p2.profile.uuid));

        // 5. Potion tracking + clear_potion_effects + fake death respawn preserves sneaking & clears effects
        inner.add_potion_effect(p1.profile.uuid, 1, 1, 200); // Speed II
        inner.add_potion_effect(p1.profile.uuid, 8, 0, 200); // Jump I
        assert!(p1.active_effects.lock().contains(&1));
        assert!(p1.active_effects.lock().contains(&8));
        p1.state.write().sneaking = true;
        inner.anticheat.set_player_sneaking(p1.profile.uuid, true);
        while rx1.try_recv().is_ok() {}
        inner.damage_player(p1.profile.uuid, 40.0, None, DamageCause::Fall);
        let mut removed_effects = HashSet::new();
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::RemoveEntityEffect { effect_id, .. } = pkt {
                removed_effects.insert(effect_id);
            }
        }
        assert!(removed_effects.contains(&1) && removed_effects.contains(&8));
        assert!(p1.active_effects.lock().is_empty());
        assert!(
            p1.state.read().sneaking,
            "fake death respawn must not silently wipe player.state.sneaking"
        );

        // 6. Non-position Player packet during pending_teleport must not mutate on_ground / trigger fall
        inner
            .teleport_player(p1.profile.uuid, Location::new(0.5, 20.0, 0.5, 0.0, 0.0, false))
            .unwrap();
        assert!(inner.anticheat.has_pending_teleport(p1.profile.uuid));
        *p1.fall_start_y.lock() = Some(30.0);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::Player { on_ground: true },
        );
        assert!(
            !p1.state.read().location.on_ground,
            "stale pre-teleport Player(on_ground=true) must be ignored during pending_teleport"
        );
        assert!((p1.state.read().health - 20.0).abs() < 1e-4);

        // 7. Creative -> Survival resets fall_start_y
        inner.set_gamemode(p1.profile.uuid, GameMode::Creative).unwrap();
        *p1.fall_start_y.lock() = Some(50.0);
        inner.set_gamemode(p1.profile.uuid, GameMode::Survival).unwrap();
        assert!(p1.fall_start_y.lock().is_none());

        // 8. Spoofed PlayerAbilities(flying=true) in Survival flags BadPackets & resyncs abilities
        for t in 71..=135 {
            inner.anticheat.tick_decay(t);
        }
        inner.anticheat.reset_violations(p1.profile.uuid);
        while rx1.try_recv().is_ok() {}
        let mut spoofed = PlayerAbilities::from_gamemode(GameMode::Survival);
        spoofed.flying = true;
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerAbilities(spoofed),
        );
        assert!(
            inner
                .anticheat
                .get_violations(p1.profile.uuid)
                .contains_key(&a05777mc_anticheat::CheckType::BadPackets),
            "spoofed flying=true in Survival must flag BadPackets"
        );
        let mut saw_abilities_resync = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::PlayerAbilities(ab) = pkt {
                if !ab.flying && !ab.allow_flying {
                    saw_abilities_resync = true;
                }
            }
        }
        assert!(saw_abilities_resync);

        // 9. Self-attack in non-PvP world (pvp=false) still catches BadPackets!
        inner.anticheat.reset_violations(p1.profile.uuid);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: p1.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        assert!(
            inner
                .anticheat
                .get_violations(p1.profile.uuid)
                .contains_key(&a05777mc_anticheat::CheckType::BadPackets),
            "self-attack must flag BadPackets even when world.pvp == false"
        );

        // 10. Cancelled AnticheatViolationEvent on setback reverts AC location to attempted_to
        inner.anticheat.reset_violations(p2.profile.uuid);
        for t in 136..=175 {
            inner.anticheat.tick_decay(t);
        }
        let p2_uuid = p2.profile.uuid;
        inner.events.register::<a05777mc_plugin::AnticheatViolationEvent, _>(
            "cancel_p2_setback",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == p2_uuid {
                    ev.cancelled = true;
                }
            },
        );
        // Huge jump triggers Speed setback, but listener cancels it -> player moves AND AC syncs to (8.5, 4.0, 0.5)
        crate::play::handler::handle_play_packet(
            &inner,
            &p2,
            a05777mc_protocol::PlayServerbound::PlayerPosition {
                x: 8.5,
                feet_y: 4.0,
                z: 0.5,
                on_ground: true,
            },
        );
        assert!((p2.state.read().location.x - 8.5).abs() < 1e-4);
        // Next small legal step from (8.5 -> 8.7) must NOT trigger a huge delta from old (0.5)!
        let lookup = crate::anticheat_bridge::WorldManagerBlockLookup(Arc::clone(&inner.worlds));
        let next_v = inner.anticheat.check_movement_with_pos_flag(
            p2.profile.uuid,
            &world_name,
            Location::new(8.7, 4.0, 0.5, 0.0, 0.0, true),
            &lookup,
            inner.anticheat.elapsed_ms() + 50,
            161,
            true,
        );
        assert!(
            next_v.is_empty(),
            "after cancelled setback, AC location must match player.state (got violations: {next_v:?})"
        );
    }

    #[tokio::test]
    async fn pvp_combat_iframes_crits_sharpness_sword_block_wtap_and_absorption() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.pvp = true;
        cfg.anticheat.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let att_loc = Location::new(0.0, 5.0, 0.0, 0.0, 0.0, false);
        let vic_loc = Location::new(0.0, 4.0, 2.0, 180.0, 0.0, true);
        let (attacker, mut rx_a) = insert_test_player(&inner, "PvpAtt", att_loc, GameMode::Survival);
        let (victim, mut rx_v) = insert_test_player(&inner, "PvpVic", vic_loc, GameMode::Survival);

        // 1. Falling crit + Diamond Sword (8.0) + Sharpness I (+1.25) = 13.25 damage
        let sharp_sword = ItemStack::new(276, 1, 0).with_enchants(&[(16, 1)]);
        assert!(inner.set_player_slot(attacker.profile.uuid, HOTBAR_START, Some(sharp_sword)));
        *attacker.last_vy.lock() = -0.15;
        while rx_a.try_recv().is_ok() {}
        while rx_v.try_recv().is_ok() {}

        crate::play::handler::handle_play_packet(
            &inner,
            &attacker,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: victim.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        assert!((victim.state.read().health - 6.75).abs() < 1e-4);

        let mut saw_crit = false;
        let mut saw_sharp = false;
        let mut saw_hurt_status = false;
        let mut saw_legacy_anim_1 = false;
        let mut saw_vel = false;
        while let Ok(pkt) = rx_v.try_recv() {
            match pkt {
                PlayClientbound::Animation { animation: 4, .. } => saw_crit = true,
                PlayClientbound::Animation { animation: 5, .. } => saw_sharp = true,
                PlayClientbound::Animation { animation: 1, .. } => saw_legacy_anim_1 = true,
                PlayClientbound::EntityStatus { status: 2, .. } => saw_hurt_status = true,
                PlayClientbound::EntityVelocity { .. } => saw_vel = true,
                _ => {}
            }
        }
        assert!(saw_crit, "expected Animation(4) crit particles");
        assert!(saw_sharp, "expected Animation(5) sharpness particles");
        assert!(saw_hurt_status, "expected EntityStatus(2) red hurt flash");
        assert!(!saw_legacy_anim_1, "legacy Animation(1) must be replaced by EntityStatus(2)");
        assert!(saw_vel, "expected melee knockback EntityVelocity");

        // 2. Immediate weaker hit during 10-tick i-frame window is completely rejected
        assert!(inner.set_player_slot(
            attacker.profile.uuid,
            HOTBAR_START,
            Some(ItemStack::new(268, 1, 0)),
        ));
        while rx_v.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &attacker,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: victim.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        assert!((victim.state.read().health - 6.75).abs() < 1e-4);
        assert!(rx_v.try_recv().is_err(), "rejected i-frame hit must emit no packets");

        // 3. Higher damage during i-frames deals ONLY differential (15.0 - 13.25 = 1.75), NO KB / FX
        let ticks_before = victim.hurt_state.lock().hurt_resistant_ticks;
        inner.damage_player(victim.profile.uuid, 15.0, Some(attacker.profile.uuid), DamageCause::Melee);
        assert!((victim.state.read().health - 5.0).abs() < 1e-4);
        assert_eq!(victim.hurt_state.lock().hurt_resistant_ticks, ticks_before);
        let mut saw_diff_fx = false;
        while let Ok(pkt) = rx_v.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::EntityStatus { status: 2, .. } | PlayClientbound::EntityVelocity { .. }
            ) {
                saw_diff_fx = true;
            }
        }
        assert!(!saw_diff_fx, "differential i-frame hit must NOT replay hurt FX or KB");

        // 4. Advance 10 ticks -> i-frames expire; test W-tap sprint reset + KB I stick (> 4000) + Absorption + Sword Block
        for t in 1..=10 {
            tick_player_vitals(&inner, t);
        }
        inner.set_health(victim.profile.uuid, 20.0, 20);
        inner.add_potion_effect(victim.profile.uuid, 22, 0, 200); // 4.0 absorption
        assert!((*victim.absorption.lock() - 4.0).abs() < 1e-4);

        // Victim starts blocking with Iron Sword
        assert!(inner.set_player_slot(
            victim.profile.uuid,
            HOTBAR_START,
            Some(ItemStack::new(267, 1, 0)),
        ));
        crate::play::handler::handle_play_packet(
            &inner,
            &victim,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(victim.is_sword_blocking());

        // Attacker sprints with Knockback I Iron Sword (7.0 -> blocked (7+1)*0.5 = 4.0 -> fully absorbed by 4.0 absorption!)
        let kb_sword = ItemStack::new(267, 1, 0).with_enchants(&[(19, 1)]);
        assert!(inner.set_player_slot(attacker.profile.uuid, HOTBAR_START, Some(kb_sword)));
        attacker.state.write().location.on_ground = true;
        attacker.state.write().sprinting = true;
        *attacker.last_vy.lock() = 0.0;
        while rx_v.try_recv().is_ok() {}

        crate::play::handler::handle_play_packet(
            &inner,
            &attacker,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: victim.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        assert!(!attacker.state.read().sprinting, "sprint hit must reset attacker.sprinting (W-tap)");
        assert!((*victim.absorption.lock()).abs() < 1e-4, "4.0 blocked dmg must consume 4.0 absorption");
        assert!((victim.state.read().health - 20.0).abs() < 1e-4, "health untouched when absorption covers damage");

        let mut max_kb_z = 0i16;
        while let Ok(pkt) = rx_v.try_recv() {
            if let PlayClientbound::EntityVelocity { velocity_z, .. } = pkt {
                max_kb_z = max_kb_z.max(velocity_z);
            }
        }
        assert!(max_kb_z > 4000, "KB I + sprint hit must emit strong velocity (> 4000), got {max_kb_z}");
    }

    #[tokio::test]
    async fn vitals_potion_effects_swirl_consume_and_bow_arrow_simulation() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.pvp = true;
        cfg.anticheat.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let shooter_loc = Location::new(0.0, 10.0, 0.0, 0.0, 0.0, true); // facing +Z
        let target_loc = Location::new(0.0, 10.0, 5.0, 180.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "Archer", shooter_loc, GameMode::Survival);
        let (p2, mut rx2) = insert_test_player(&inner, "Target", target_loc, GameMode::Survival);

        // 1. Golden Apple consume: 32 ticks -> PlayerItemConsumeEvent, EntityStatus(9), burp, Regen II + Absorption I, stack -1
        assert!(inner.set_player_slot(
            p1.profile.uuid,
            HOTBAR_START,
            Some(ItemStack::new(322, 2, 0)),
        ));
        let consumed_seen = Arc::new(AtomicBool::new(false));
        let consumed_cb = Arc::clone(&consumed_seen);
        inner.events.register::<PlayerItemConsumeEvent, _>(
            "consume_check",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.item.item_id == 322 {
                    consumed_cb.store(true, Ordering::Release);
                }
            },
        );
        inner.tick_count.store(100, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(p1.active_item_use.lock().is_some());
        while rx1.try_recv().is_ok() {}
        for t in 101..=132 {
            inner.tick_count.store(t, Ordering::Relaxed);
            tick_player_vitals(&inner, t);
        }
        assert!(consumed_seen.load(Ordering::Acquire));
        assert!(p1.active_item_use.lock().is_none());
        assert_eq!(p1.state.read().inventory.held_item().as_ref().unwrap().count, 1);
        assert!((*p1.absorption.lock() - 4.0).abs() < 1e-4);

        let mut saw_status_9 = false;
        let mut saw_burp = false;
        let mut saw_swirl_and_abs = false;
        while let Ok(pkt) = rx1.try_recv() {
            match pkt {
                PlayClientbound::EntityStatus { status: 9, .. } => saw_status_9 = true,
                PlayClientbound::SoundEffect { ref sound_name, .. } if sound_name == "random.burp" => {
                    saw_burp = true;
                }
                PlayClientbound::EntityMetadata { metadata, .. } => {
                    let has_color = matches!(
                        metadata.get(7),
                        Some(a05777mc_protocol::MetadataValue::Int(c)) if *c != 0
                    );
                    let has_abs = matches!(
                        metadata.get(17),
                        Some(a05777mc_protocol::MetadataValue::Float(a)) if (*a - 4.0).abs() < 1e-4
                    );
                    if has_color && has_abs {
                        saw_swirl_and_abs = true;
                    }
                }
                _ => {}
            }
        }
        assert!(saw_status_9, "expected EntityStatus(9) on finish consume");
        assert!(saw_burp, "expected random.burp on Golden Apple consume");
        assert!(saw_swirl_and_abs, "expected potion swirl (idx 7) & absorption (idx 17) metadata");

        // 2. Natural health regen (+1.0 HP after 80 ticks when food >= 18)
        inner.clear_potion_effects(p1.profile.uuid);
        inner.set_health(p1.profile.uuid, 15.0, 20);
        for t in 133..=212 {
            inner.tick_count.store(t, Ordering::Relaxed);
            tick_player_vitals(&inner, t);
        }
        assert!((p1.state.read().health - 16.0).abs() < 1e-4);

        // 3. Full bow charge + release -> PlayerShootBowEvent, consumes Arrow, spawns ArrowEntry, hits target!
        let power_bow = ItemStack::new(261, 1, 0).with_enchants(&[(48, 1), (49, 1)]);
        assert!(inner.set_player_slot(p1.profile.uuid, HOTBAR_START, Some(power_bow)));
        assert!(inner.set_player_slot(p1.profile.uuid, HOTBAR_START + 1, Some(ItemStack::new(262, 5, 0))));
        inner.tick_count.store(300, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        inner.tick_count.store(320, Ordering::Relaxed); // 20 ticks = full draw (force = 1.0)
        while rx1.try_recv().is_ok() {}
        while rx2.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 5,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        assert_eq!(p1.state.read().inventory.get_slot(HOTBAR_START + 1).as_ref().unwrap().count, 4);
        assert_eq!(inner.arrows.len(), 1);

        // Tick arrows until target is hit
        for _ in 0..10 {
            tick_arrows(&inner);
            if inner.arrows.is_empty() {
                break;
            }
        }
        assert!(inner.arrows.is_empty(), "arrow must despawn on player hit");
        assert!(p2.state.read().health < 20.0, "target must take arrow Projectile damage");
        let mut saw_ding = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(pkt, PlayClientbound::SoundEffect { ref sound_name, .. } if sound_name == "random.successful_hit") {
                saw_ding = true;
            }
        }
        assert!(saw_ding, "shooter must hear random.successful_hit ding on arrow impact");
    }

    #[tokio::test]
    async fn new_server_handle_apis_explosions_multiblock_and_dropped_items() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();

        // Legacy 1.8.9 (47) near explosion, modern 1.20.4 (765) near explosion, and far viewer (> 64 blocks)
        let near_loc = Location::new(10.0, 20.0, 10.0, 0.0, 0.0, true);
        let far_loc = Location::new(200.0, 20.0, 200.0, 0.0, 0.0, true);
        let (p_legacy, mut rx_leg) = insert_test_player(&inner, "LegacyExp", near_loc, GameMode::Survival);
        let (_p_far, mut rx_far) = insert_test_player(&inner, "FarExp", far_loc, GameMode::Survival);

        let prof_mod = GameProfile::offline("ModernExp");
        let eid_mod = inner.allocate_entity_id();
        let addr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
        let st_mod = PlayerState::new(eid_mod, prof_mod.clone(), near_loc, GameMode::Survival, addr);
        let (p_mod_raw, rx_mod_raw) = ConnectedPlayer::new(
            eid_mod,
            prof_mod.clone(),
            765,
            "1.20.4".to_string(),
            world_name.clone(),
            st_mod,
        );
        let mut rx_mod = TestPacketReceiver::new(rx_mod_raw, 765, -1);
        let p_mod = Arc::new(p_mod_raw);
        inner.register_online_player(Arc::clone(&p_mod), prof_mod.name.to_ascii_lowercase());

        // 1. spawn_explosion_detailed: < 765 gets SoundEffect, >= 765 does NOT, > 64 blocks culled!
        let exp_loc = Location::new(10.0, 20.0, 10.0, 0.0, 0.0, false);
        inner.spawn_explosion_detailed(
            &world_name,
            exp_loc,
            3.0,
            &[BlockPos::new(11, 20, 10)],
            &[(p_legacy.profile.uuid, 0.5, 0.8, 0.0, 10)],
        );
        let mut leg_exp = false;
        let mut leg_sound = false;
        while let Ok(pkt) = rx_leg.try_recv() {
            match pkt {
                PlayClientbound::Explosion { records, player_vx, player_vy, .. } => {
                    assert_eq!(records, vec![(1, 0, 0)]);
                    assert!((player_vx - 0.5).abs() < 1e-4 && (player_vy - 0.8).abs() < 1e-4);
                    leg_exp = true;
                }
                PlayClientbound::SoundEffect { ref sound_name, .. } if sound_name == "random.explode" => {
                    leg_sound = true;
                }
                _ => {}
            }
        }
        assert!(leg_exp && leg_sound, "< 765 viewer must receive Explosion + random.explode SoundEffect");

        let mut mod_exp = false;
        let mut mod_sound = false;
        while let Ok(pkt) = rx_mod.try_recv() {
            match pkt {
                PlayClientbound::Explosion { .. } => mod_exp = true,
                PlayClientbound::SoundEffect { ref sound_name, .. } if sound_name == "random.explode" => {
                    mod_sound = true;
                }
                _ => {}
            }
        }
        assert!(mod_exp && !mod_sound, ">= 765 viewer must receive Explosion WITHOUT duplicate SoundEffect");
        assert!(rx_far.try_recv().is_err(), "viewer > 64 blocks away must be culled from explosion");

        // 2. spawn_object, move_entity, get_entity_location, update_mob_name, send_entity_status
        let obj_id = inner.spawn_object(&world_name, 63, near_loc, (0.5, 0.0, 0.0), 0);
        assert_eq!(inner.get_entity_location(&world_name, obj_id), Some(near_loc));
        let moved_loc = Location::new(11.0, 20.0, 10.0, 45.0, 0.0, false);
        inner.move_entity(&world_name, obj_id, moved_loc, Some((0.5, 0.0, 0.0)));
        assert_eq!(inner.get_entity_location(&world_name, obj_id), Some(moved_loc));
        inner.despawn_entity(&world_name, obj_id);
        assert!(inner.get_entity_location(&world_name, obj_id).is_none());

        // 3. update_chest_gui sends WindowItems WITHOUT OpenWindow; set_tablist_team_ex friendly_fire=3; set_compass_target
        assert!(inner.open_chest_gui(p_legacy.profile.uuid, 22, ChatComponent::text("Shop"), 3, vec![]));
        while rx_leg.try_recv().is_ok() {}
        assert!(inner.update_chest_gui(p_legacy.profile.uuid, 22, 3, vec![(0, ItemStack::new(264, 1, 0))]));
        let mut saw_open = false;
        let mut saw_items = false;
        while let Ok(pkt) = rx_leg.try_recv() {
            match pkt {
                PlayClientbound::OpenWindow { .. } => saw_open = true,
                PlayClientbound::WindowItems { window_id: 22, .. } => saw_items = true,
                _ => {}
            }
        }
        assert!(!saw_open && saw_items, "update_chest_gui must send WindowItems without OpenWindow");

        inner.set_tablist_team_ex(p_legacy.profile.uuid, "red", "LegacyExp", "§c", "", 12, true);
        inner.set_compass_target(p_legacy.profile.uuid, BlockPos::new(50, 64, -20));
        let mut saw_ff3 = false;
        let mut saw_compass = false;
        while let Ok(pkt) = rx_leg.try_recv() {
            match pkt {
                PlayClientbound::Teams {
                    mode: TeamMode::Create { friendly_fire: 3, .. },
                    ..
                } => saw_ff3 = true,
                PlayClientbound::SpawnPosition { location }
                    if location == BlockPos::new(50, 64, -20) =>
                {
                    saw_compass = true;
                }
                _ => {}
            }
        }
        assert!(saw_ff3, "set_tablist_team_ex(see_friendly_invisibles=true) must set friendly_fire=3");
        assert!(saw_compass, "set_compass_target must emit SpawnPosition");

        // 4. set_blocks_batch groups by ChunkPos into MultiBlockChange sent only to loaded_chunks viewers
        let c0 = ChunkPos::new(0, 0);
        p_legacy.state.write().loaded_chunks.insert(c0);
        while rx_leg.try_recv().is_ok() {}
        while rx_far.try_recv().is_ok() {}
        let applied = inner.set_blocks_batch(
            &world_name,
            &[
                (BlockPos::new(1, 5, 1), BlockState::new(35, 14)),
                (BlockPos::new(2, 5, 2), BlockState::new(35, 14)),
            ],
        );
        assert_eq!(applied, 2);
        let mut leg_mbc = false;
        while let Ok(pkt) = rx_leg.try_recv() {
            if let PlayClientbound::MultiBlockChange { chunk_x: 0, chunk_z: 0, records } = pkt {
                assert_eq!(records.len(), 2);
                leg_mbc = true;
            }
        }
        assert!(leg_mbc, "loaded_chunks viewer must receive grouped MultiBlockChange");
        assert!(rx_far.try_recv().is_err(), "unloaded-chunk viewer must NOT receive MultiBlockChange");

        // 5. Dropped item falls when supporting block breaks, and despawns below y < -64
        let support = BlockPos::new(30, 50, 30);
        inner.default_world().set_block(support, BlockState::new(35, 0));
        let drop_id = inner.spawn_dropped_item_with_delay(
            &world_name,
            Location::new(30.5, 51.125, 30.5, 0.0, 0.0, true),
            ItemStack::new(265, 1, 0),
            40,
            (0.0, 0.0, 0.0),
        );
        inner.dropped_items.get_mut(&drop_id).unwrap().on_ground = true;
        inner.default_world().set_block(support, BlockState::AIR);
        tick_dropped_items(&inner);
        assert!(!inner.dropped_items.get(&drop_id).unwrap().on_ground, "item must un-ground when support breaks");
        assert!(inner.dropped_items.get(&drop_id).unwrap().location.y < 51.125);

        let void_drop = inner.spawn_dropped_item_with_delay(
            &world_name,
            Location::new(30.5, -65.0, 30.5, 0.0, 0.0, false),
            ItemStack::new(265, 1, 0),
            40,
            (0.0, 0.0, 0.0),
        );
        tick_dropped_items(&inner);
        assert!(!inner.dropped_items.contains_key(&void_drop), "dropped item at y < -64 must despawn");
    }

    #[tokio::test]
    async fn inventory_clickwindow_modes_drop_event_armswing_blocks_and_fall_jump_boost() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        let p_loc = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "InvUser", p_loc, GameMode::Survival);
        let (p2, _rx2) = insert_test_player(
            &inner,
            "OtherPlayer",
            Location::new(2.5, 64.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );

        // 1. Jump Boost II (amp=1) negates 5-block fall; 6.2-block fall rounds up to 2.0
        world.set_block(BlockPos::new(0, 63, 0), BlockState::new(1, 0));
        inner.add_potion_effect(p1.profile.uuid, 8, 1, 200);
        let top5 = Location::new(0.5, 69.0, 0.5, 0.0, 0.0, false);
        let mid5 = Location::new(0.5, 66.0, 0.5, 0.0, 0.0, false);
        let land = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        crate::play::handler::update_fall_damage(&inner, &p1, &world_name, top5, mid5);
        crate::play::handler::update_fall_damage(&inner, &p1, &world_name, mid5, land);
        assert!((p1.state.read().health - 20.0).abs() < 1e-4, "Jump Boost II must negate 5-block fall");

        let top62 = Location::new(0.5, 70.2, 0.5, 0.0, 0.0, false);
        let mid62 = Location::new(0.5, 67.0, 0.5, 0.0, 0.0, false);
        crate::play::handler::update_fall_damage(&inner, &p1, &world_name, top62, mid62);
        crate::play::handler::update_fall_damage(&inner, &p1, &world_name, mid62, land);
        assert!((p1.state.read().health - 18.0).abs() < 1e-4, "6.2 - 3.0 - 2.0 = 1.2 -> ceil = 2.0");

        // 2. Survival status==2 on Bedrock rejected even when AC is disabled
        let br_pos = BlockPos::new(0, 63, 1);
        world.set_block(br_pos, BlockState::new(a05777mc_world::block::BEDROCK, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 2,
                location: br_pos,
                face: 1,
            },
        );
        assert_eq!(world.get_block(br_pos).block_id(), a05777mc_world::block::BEDROCK);

        // 3. Block placement blocked by OTHER player's 0.6x1.8 AABB, and blocked on interactable Bed (26)
        assert!(inner.set_player_slot(
            p1.profile.uuid,
            HOTBAR_START,
            Some(ItemStack::new(35, 16, 0)),
        ));
        world.set_block(BlockPos::new(2, 63, 0), BlockState::new(1, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(2, 63, 0),
                face: 1, // Up -> (2, 64, 0) overlaps OtherPlayer at (2.5, 64.0, 0.5)
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(world.get_block(BlockPos::new(2, 64, 0)), BlockState::AIR);

        let bed_pos = BlockPos::new(0, 64, 2);
        world.set_block(bed_pos, BlockState::new(a05777mc_world::block::BED, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: bed_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 16,
                cursor_z: 8,
            },
        );
        assert_eq!(
            world.get_block(BlockPos::new(0, 65, 2)),
            BlockState::AIR,
            "right-clicking Bed (interactable) while not sneaking must not place wool"
        );

        // 4. ArmSwing suppression within 60ms of UseEntity
        let swing_events = Arc::new(AtomicUsize::new(0));
        let swing_cb = Arc::clone(&swing_events);
        inner.events.register::<a05777mc_plugin::PlayerInteractEvent, _>(
            "swing_count",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if !ev.is_right_click && ev.clicked_block.is_none() {
                    swing_cb.fetch_add(1, Ordering::Relaxed);
                }
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: p2.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::Animation,
        );
        assert_eq!(swing_events.load(Ordering::Relaxed), 0, "Animation within 60ms of UseEntity must be suppressed");

        // 5. PlayerDropItemEvent cancels Q drop & resyncs slot
        inner.events.register::<a05777mc_plugin::PlayerDropItemEvent, _>(
            "cancel_wool_drop",
            a05777mc_plugin::EventPriority::Normal,
            |ev| {
                if ev.item.item_id == 35 {
                    ev.cancelled = true;
                }
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 4,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        assert_eq!(p1.state.read().inventory.held_item().as_ref().unwrap().count, 16);

        // 6. ClickWindow: Mode 1 armor auto-equip + Mode 6 double-click gather + ConfirmTransaction on < 755
        assert!(inner.set_player_slot(p1.profile.uuid, 9, Some(ItemStack::new(310, 1, 0)))); // Diamond helmet
        assert!(inner.set_player_slot(p1.profile.uuid, 10, Some(ItemStack::new(265, 20, 0))));
        assert!(inner.set_player_slot(p1.profile.uuid, 11, Some(ItemStack::new(265, 30, 0))));
        while rx1.try_recv().is_ok() {}
        // Shift-click helmet -> equips to slot 5
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 9,
                button: 0,
                action_number: 7,
                mode: 1,
                clicked_item: None,
            },
        );
        assert_eq!(p1.state.read().inventory.get_slot(5).as_ref().unwrap().item_id, 310);
        let mut saw_confirm = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::ConfirmTransaction {
                    window_id: 0,
                    action_number: 7,
                    accepted: true,
                }
            ) {
                saw_confirm = true;
            }
        }
        assert!(saw_confirm, "< 755 client must receive ConfirmTransaction");

        // Double-click gather (Mode 6) with 5 iron on cursor -> gathers 20 + 30 -> 55 on cursor
        *p1.cursor_item.lock() = Some(ItemStack::new(265, 5, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 10,
                button: 0,
                action_number: 8,
                mode: 6,
                clicked_item: None,
            },
        );
        assert_eq!(p1.cursor_item.lock().as_ref().unwrap().count, 55);
        assert!(p1.state.read().inventory.get_slot(10).is_none());
        assert!(p1.state.read().inventory.get_slot(11).is_none());

        // 7. status == 6 on 1.8.9 (protocol 47) must NOT send SetSlot(0, 45, None)
        while rx1.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 6,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        let mut saw_slot_45 = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(pkt, PlayClientbound::SetSlot { window_id: 0, slot: 45, .. }) {
                saw_slot_45 = true;
            }
        }
        assert!(!saw_slot_45, "1.8.9 client must NOT receive SetSlot for offhand slot 45");
    }

    #[tokio::test]
    async fn part_a_new_server_handle_atomic_methods_and_cursor_fixes() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "PartA1", loc, GameMode::Survival);
        let (_p2, mut rx2) = insert_test_player(&inner, "PartA2", loc, GameMode::Survival);
        let u1 = p1.profile.uuid;

        // 1. get_player_absorption (offline = 0.0, online with Absorption II = 8.0)
        assert_eq!(handle.get_player_absorption(Uuid::new_v4()), 0.0);
        assert_eq!(handle.get_player_absorption(u1), 0.0);
        handle.add_potion_effect(u1, 22, 1, 200);
        assert!((handle.get_player_absorption(u1) - 8.0).abs() < 1e-4);

        // 2. get_player_cursor_item + clear_inventory clears cursor & sends SetSlot(-1, -1, None)
        *p1.cursor_item.lock() = Some(ItemStack::new(264, 5, 0));
        assert_eq!(
            handle.get_player_cursor_item(u1).as_ref().map(|i| (i.item_id, i.count)),
            Some((264, 5))
        );
        while rx1.try_recv().is_ok() {}
        handle.clear_inventory(u1);
        assert!(handle.get_player_cursor_item(u1).is_none());
        let mut saw_cursor_clear = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::SetSlot {
                    window_id: -1,
                    slot: -1,
                    item: None
                }
            ) {
                saw_cursor_clear = true;
            }
        }
        assert!(saw_cursor_clear, "clear_inventory must emit SetSlot(-1, -1, None)");

        // 3. take_matching_slot: mismatch returns None; partial + full take sync SetSlot & Equipment
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(265, 10, 0))));
        assert!(handle.take_matching_slot(u1, HOTBAR_START, 266, 0, 5).is_none());
        assert!(handle.take_matching_slot(u1, HOTBAR_START, 265, 1, 5).is_none());
        while rx1.try_recv().is_ok() {}
        while rx2.try_recv().is_ok() {}
        let taken = handle.take_matching_slot(u1, HOTBAR_START, 265, 0, 4).unwrap();
        assert_eq!((taken.item_id, taken.count), (265, 4));
        assert_eq!(
            p1.state.read().inventory.get_slot(HOTBAR_START).as_ref().unwrap().count,
            6
        );
        let mut saw_slot_sync = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(pkt, PlayClientbound::SetSlot { window_id: 0, slot: 36, .. }) {
                saw_slot_sync = true;
            }
        }
        let mut saw_equip = false;
        while let Ok(pkt) = rx2.try_recv() {
            if matches!(pkt, PlayClientbound::EntityEquipment { slot: 0, .. }) {
                saw_equip = true;
            }
        }
        assert!(saw_slot_sync && saw_equip);
        let taken_all = handle.take_matching_slot(u1, HOTBAR_START, 265, 0, 64).unwrap();
        assert_eq!(taken_all.count, 6);
        assert!(p1.state.read().inventory.get_slot(HOTBAR_START).is_none());

        // 4. consume_one_from_slot_if: checks expected_damage (Some vs None) & decrements by 1
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(35, 3, 14))));
        assert!(handle.consume_one_from_slot_if(u1, HOTBAR_START, 35, Some(11)).is_none());
        let one = handle.consume_one_from_slot_if(u1, HOTBAR_START, 35, Some(14)).unwrap();
        assert_eq!((one.item_id, one.damage, one.count), (35, 14, 1));
        assert_eq!(p1.state.read().inventory.get_slot(HOTBAR_START).as_ref().unwrap().count, 2);
        let any_dmg = handle.consume_one_from_slot_if(u1, HOTBAR_START, 35, None).unwrap();
        assert_eq!(any_dmg.count, 1);
        assert_eq!(p1.state.read().inventory.get_slot(HOTBAR_START).as_ref().unwrap().count, 1);

        // 5. convert_one_item_in_slot: succeeds with space; rolls back atomically when full!
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(326, 2, 0)))); // 2 Water Buckets (unstackable? count=2 test)
        assert!(handle.convert_one_item_in_slot(u1, HOTBAR_START, 326, ItemStack::new(325, 1, 0)));
        assert_eq!(p1.state.read().inventory.get_slot(HOTBAR_START).as_ref().unwrap().count, 1);
        assert!(handle.get_player_inventory(u1).iter().any(|s| s.as_ref().is_some_and(|i| i.item_id == 325)));
        // Fill ALL slots 9..45 with non-stacking swords, leaving 2 potions in slot 9 -> conversion must fail & roll back untouched!
        for idx in 9..45 {
            assert!(handle.set_player_slot(u1, idx, Some(ItemStack::new(276, 1, 0))));
        }
        assert!(handle.set_player_slot(u1, 9, Some(ItemStack::new(373, 2, 0))));
        assert!(
            !handle.convert_one_item_in_slot(u1, 9, 373, ItemStack::new(374, 1, 0)),
            "convert_one_item_in_slot must return false when inventory cannot fit replacement"
        );
        assert_eq!(
            p1.state.read().inventory.get_slot(9).as_ref().map(|i| (i.item_id, i.count)),
            Some((373, 2)),
            "failed convert_one_item_in_slot must roll back source slot untouched"
        );

        // 6. despawn_world_arrows: removes ONLY target world's arrows & broadcasts DestroyEntities
        let a1 = inner.allocate_entity_id();
        let a2 = inner.allocate_entity_id();
        inner.arrows.insert(
            a1,
            ArrowEntry {
                entity_id: a1,
                world: world_name.clone(),
                shooter_uuid: u1,
                shooter_entity_id: p1.entity_id,
                location: loc,
                vx: 0.0,
                vy: 0.0,
                vz: 0.0,
                is_crit: false,
                power_level: 0,
                punch_level: 0,
                in_ground: false,
                in_ground_block: None,
                age_ticks: 0,
                in_ground_ticks: 0,
            },
        );
        inner.arrows.insert(
            a2,
            ArrowEntry {
                entity_id: a2,
                world: "other_world".to_string(),
                shooter_uuid: u1,
                shooter_entity_id: p1.entity_id,
                location: loc,
                vx: 0.0,
                vy: 0.0,
                vz: 0.0,
                is_crit: false,
                power_level: 0,
                punch_level: 0,
                in_ground: false,
                in_ground_block: None,
                age_ticks: 0,
                in_ground_ticks: 0,
            },
        );
        inner.sync_viewer_tracking(&p1);
        while rx1.try_recv().is_ok() {}
        handle.despawn_world_arrows(&world_name);
        assert!(!inner.arrows.contains_key(&a1));
        assert!(inner.arrows.contains_key(&a2));
        let mut saw_destroy = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::DestroyEntities { entity_ids } = pkt {
                if entity_ids.contains(&a1) {
                    saw_destroy = true;
                }
            }
        }
        assert!(saw_destroy, "despawn_world_arrows must broadcast DestroyEntities");

        // 7. get_player_potion_effect & add_potion_effect_if_stronger (no downgrade!)
        inner.tick_count.store(100, Ordering::Relaxed);
        assert!(handle.add_potion_effect_if_stronger(u1, 1, 1, 200)); // Speed II, 200t
        assert_eq!(handle.get_player_potion_effect(u1, 1), Some((1, 200)));
        assert!(
            !handle.add_potion_effect_if_stronger(u1, 1, 0, 500),
            "weaker amplifier must not downgrade existing Speed II"
        );
        assert!(
            !handle.add_potion_effect_if_stronger(u1, 1, 1, 150),
            "shorter duration at same amplifier must not downgrade"
        );
        assert!(
            handle.add_potion_effect_if_stronger(u1, 1, 1, 300),
            "longer duration at same amplifier must upgrade"
        );
        assert_eq!(handle.get_player_potion_effect(u1, 1), Some((1, 300)));
        assert!(
            handle.add_potion_effect_if_stronger(u1, 1, 2, 50),
            "stronger amplifier must upgrade even with shorter duration"
        );
        assert_eq!(handle.get_player_potion_effect(u1, 1), Some((2, 50)));

        // 8. return_cursor_item respects cancelled PlayerDropItemEvent when inventory is full!
        inner.events.register::<PlayerDropItemEvent, _>(
            "block_cursor_drop",
            a05777mc_plugin::EventPriority::Normal,
            |ev| ev.cancelled = true,
        );
        *p1.cursor_item.lock() = Some(ItemStack::new(268, 1, 0)); // Wood Sword on cursor while inv full
        inner.dropped_items.clear();
        inner.return_cursor_item(&p1);
        assert!(
            inner.dropped_items.is_empty(),
            "cancelled PlayerDropItemEvent must prevent return_cursor_item from spawning a ground drop"
        );
    }

    #[tokio::test]
    async fn domain3a_bungeecord_forged_channel_hidden_concurrency_chunk_batch_and_double_death() {
        use a05777mc_plugin::PluginMessageEvent;
        use std::sync::atomic::AtomicUsize;

        // 1. Forged "BungeeCord" & "bungeecord:main" plugin messages dropped unless bungeecord.enabled && bungee_forwarded
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.bungeecord.enabled = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (direct_p, mut rx_direct) =
            insert_test_player(&inner, "DirectSpoofer", loc, GameMode::Survival);
        let (fwd_p, _rx_fwd) = insert_test_player(&inner, "BungeePlayer", loc, GameMode::Survival);
        fwd_p.state.write().bungee_forwarded = true;

        let pm_count = Arc::new(AtomicUsize::new(0));
        let pm_count_c = Arc::clone(&pm_count);
        inner.events.register::<PluginMessageEvent, _>(
            "bungee_pm_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |_| {
                pm_count_c.fetch_add(1, Ordering::SeqCst);
            },
        );
        for ch in ["BungeeCord", "bungeecord:main", "BUNGEECORD"] {
            crate::play::handler::handle_play_packet(
                &inner,
                &direct_p,
                a05777mc_protocol::PlayServerbound::PluginMessage {
                    channel: ch.to_string(),
                    data: vec![1, 2, 3],
                },
            );
        }
        assert_eq!(
            pm_count.load(Ordering::SeqCst),
            0,
            "non-forwarded direct client must have forged BungeeCord messages dropped"
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &fwd_p,
            a05777mc_protocol::PlayServerbound::PluginMessage {
                channel: "BungeeCord".to_string(),
                data: vec![1, 2, 3],
            },
        );
        assert_eq!(
            pm_count.load(Ordering::SeqCst),
            1,
            "bungee_forwarded client with bungeecord.enabled=true may send BungeeCord messages"
        );

        // 2. set_player_hidden multi-threaded concurrency stress test (no AB-BA deadlock!)
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let alt_dir = tempfile::tempdir().unwrap();
        handle
            .load_world("hidden_alt", alt_dir.path(), "void")
            .unwrap();
        let ua = direct_p.profile.uuid;
        let ub = fwd_p.profile.uuid;
        let w_default = inner.default_world_name.clone();
        let t1 = {
            let h = Arc::clone(&handle);
            std::thread::spawn(move || {
                for i in 0..80 {
                    h.set_player_hidden(ua, ub, i % 2 == 0);
                }
            })
        };
        let t2 = {
            let h = Arc::clone(&handle);
            std::thread::spawn(move || {
                for i in 0..80 {
                    h.set_player_hidden(ub, ua, i % 2 == 0);
                }
            })
        };
        let t3 = {
            let h = Arc::clone(&handle);
            let wd = w_default.clone();
            std::thread::spawn(move || {
                for i in 0..20 {
                    let target_w = if i % 2 == 0 { "hidden_alt" } else { wd.as_str() };
                    let _ = h.transfer_player_world(ua, target_w, loc);
                }
            })
        };
        let t4 = {
            let h = Arc::clone(&handle);
            let wd = w_default.clone();
            std::thread::spawn(move || {
                for i in 0..20 {
                    let target_w = if i % 2 == 0 { wd.as_str() } else { "hidden_alt" };
                    let _ = h.transfer_player_world(ub, target_w, loc);
                }
            })
        };
        t1.join().unwrap();
        t2.join().unwrap();
        t3.join().unwrap();
        t4.join().unwrap();

        // 3. Atomic ChunkBatchStart..ChunkBatchFinished framing + empty-unload filtering + full-channel kick
        let (batch_p, mut rx_batch) =
            insert_test_player(&inner, "BatchPlayer", loc, GameMode::Survival);
        let dummy_chunk = |cx: i32| PlayClientbound::ChunkData {
            chunk_x: cx,
            chunk_z: 0,
            ground_up_continuous: true,
            primary_bit_mask: 1,
            data: vec![1, 2, 3],
        };
        let unload_chunk = PlayClientbound::ChunkData {
            chunk_x: 99,
            chunk_z: 99,
            ground_up_continuous: true,
            primary_bit_mask: 0,
            data: Vec::new(),
        };
        let loaded = batch_p.send_chunk_batch(
            None,
            vec![
                (ChunkPos::new(0, 0), dummy_chunk(0)),
                (ChunkPos::new(99, 99), unload_chunk),
                (ChunkPos::new(1, 0), dummy_chunk(1)),
            ],
        );
        assert_eq!(loaded.len(), 2, "empty unload packet must be filtered out of batch");
        let mut pkts = Vec::new();
        while let Ok(pkt) = rx_batch.try_recv() {
            pkts.push(pkt);
        }
        assert!(matches!(pkts.first(), Some(PlayClientbound::ChunkBatchStart)));
        assert!(matches!(
            pkts.last(),
            Some(PlayClientbound::ChunkBatchFinished { batch_size: 2 })
        ));
        let _ = rx_direct.try_recv();

        // Tiny bounded channel (cap=2) overflows mid-batch -> kicks stalled client & does NOT record dropped chunks
        let (tiny_tx, _tiny_rx) = mpsc::channel(2);
        let tiny_profile = GameProfile::offline("StalledClient");
        let tiny_eid = EntityId(555);
        let tiny_state = PlayerState::new(
            tiny_eid,
            tiny_profile.clone(),
            loc,
            GameMode::Survival,
            "127.0.0.1:25565".parse().unwrap(),
        );
        let (mut tiny_raw, _unused_rx) = ConnectedPlayer::new(
            tiny_eid,
            tiny_profile,
            769,
            "1.21.4".to_string(),
            w_default.clone(),
            tiny_state,
        );
        tiny_raw.outbound_tx = tiny_tx;
        let tiny_player = Arc::new(tiny_raw);
        let tiny_loaded = tiny_player.send_chunk_batch(
            None,
            vec![
                (ChunkPos::new(0, 0), dummy_chunk(0)),
                (ChunkPos::new(1, 0), dummy_chunk(1)),
                (ChunkPos::new(2, 0), dummy_chunk(2)),
            ],
        );
        assert!(
            tiny_loaded.len() < 3,
            "stalled queue must not report unsent chunks as loaded"
        );
        assert!(
            tiny_player.disconnect_flag.load(Ordering::Acquire),
            "stalled chunk batch overflow must kick client cleanly"
        );

        // 4. Concurrent double-death atomic guard + PerformRespawn rejected during auto-respawn + keep_inventory cursor
        let (victim, mut rx_v) = insert_test_player(&inner, "RaceVictim", loc, GameMode::Survival);
        let vu = victim.profile.uuid;
        let death_events = Arc::new(AtomicUsize::new(0));
        let death_events_c = Arc::clone(&death_events);
        let keep_inv_flag = Arc::new(AtomicBool::new(true));
        let keep_inv_c = Arc::clone(&keep_inv_flag);
        inner.events.register::<PlayerDeathEvent, _>(
            "double_death_counter",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                death_events_c.fetch_add(1, Ordering::SeqCst);
                ev.keep_inventory = keep_inv_c.load(Ordering::SeqCst);
                // Hold the death listener briefly to widen any concurrent race window
                std::thread::sleep(std::time::Duration::from_millis(15));
            },
        );

        // Put a cursor item on victim with keep_inventory = true -> must be preserved into inventory!
        *victim.cursor_item.lock() = Some(ItemStack::new(264, 3, 0));
        let h1 = Arc::clone(&handle);
        let h2 = Arc::clone(&handle);
        let d1 = std::thread::spawn(move || h1.damage_player(vu, 50.0, None, DamageCause::Custom));
        let d2 = std::thread::spawn(move || h2.damage_player(vu, 50.0, None, DamageCause::Custom));
        d1.join().unwrap();
        d2.join().unwrap();
        assert_eq!(
            death_events.load(Ordering::SeqCst),
            1,
            "concurrent lethal hits must fire PlayerDeathEvent EXACTLY ONCE"
        );
        assert!(
            victim.cursor_item.lock().is_none(),
            "cursor must be returned to inventory on keep_inventory=true"
        );
        assert!(
            handle
                .get_player_inventory(vu)
                .iter()
                .any(|s| s.as_ref().is_some_and(|i| i.item_id == 264 && i.count == 3)),
            "keep_inventory=true must preserve cursor item inside inventory"
        );

        // PerformRespawn while awaiting_client_respawn == false must be ignored!
        let respawn_ev_count = Arc::new(AtomicUsize::new(0));
        let respawn_ev_c = Arc::clone(&respawn_ev_count);
        inner.events.register::<PlayerRespawnEvent, _>(
            "respawn_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |_| {
                respawn_ev_c.fetch_add(1, Ordering::SeqCst);
            },
        );
        victim.is_dead.store(true, Ordering::Release);
        victim.awaiting_client_respawn.store(false, Ordering::Release);
        crate::play::handler::handle_play_packet(
            &inner,
            &victim,
            a05777mc_protocol::PlayServerbound::ClientStatus {
                action: a05777mc_protocol::ClientStatusAction::PerformRespawn,
            },
        );
        assert_eq!(
            respawn_ev_count.load(Ordering::SeqCst),
            0,
            "PerformRespawn must be rejected when awaiting_client_respawn=false"
        );
        victim.is_dead.store(false, Ordering::Release);

        // Now test keep_inventory = false clears cursor item & sends SetSlot(-1, -1, None)
        keep_inv_flag.store(false, Ordering::SeqCst);
        victim.reset_hurt_frames();
        *victim.cursor_item.lock() = Some(ItemStack::new(266, 7, 0));
        while rx_v.try_recv().is_ok() {}
        handle.damage_player(vu, 50.0, None, DamageCause::Custom);
        assert!(victim.cursor_item.lock().is_none());
        assert!(
            !handle
                .get_player_inventory(vu)
                .iter()
                .any(|s| s.as_ref().is_some_and(|i| i.item_id == 266)),
            "keep_inventory=false must discard cursor item"
        );
    }

    #[tokio::test]
    async fn domain3a_dropped_item_merge_and_pickup_conservation() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(5.5, 4.0, 5.5, 0.0, 0.0, true);
        let (p1, _rx1) = insert_test_player(&inner, "PickupTester", loc, GameMode::Survival);
        let u1 = p1.profile.uuid;
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;

        // 1. Merge conservation: 2 stacks of 40 + 30 iron -> 64 + 6 (zero loss, zero dup!)
        let d1 = handle.spawn_dropped_item(
            &world_name,
            Location::new(10.5, 4.0, 10.5, 0.0, 0.0, false),
            ItemStack::new(265, 40, 0),
        );
        let d2 = handle.spawn_dropped_item(
            &world_name,
            Location::new(10.6, 4.0, 10.5, 0.0, 0.0, false),
            ItemStack::new(265, 30, 0),
        );
        inner.tick_count.store(5, Ordering::Relaxed);
        tick_dropped_items(&inner);
        let total_merged: i32 = inner
            .dropped_items
            .iter()
            .map(|e| i32::from(e.value().item.count))
            .sum();
        assert_eq!(total_merged, 70, "merge must conserve exact item count 40+30=70");
        assert!(inner.dropped_items.contains_key(&d1) || inner.dropped_items.contains_key(&d2));
        inner.dropped_items.clear();

        // 2. Pickup cancellation leaves item intact on ground
        let cancel_flag = Arc::new(AtomicBool::new(true));
        let cancel_c = Arc::clone(&cancel_flag);
        let modify_count = Arc::new(AtomicBool::new(false));
        let modify_c = Arc::clone(&modify_count);
        inner.events.register::<PlayerPickupItemEvent, _>(
            "pickup_conservation_test",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if cancel_c.load(Ordering::SeqCst) {
                    ev.cancelled = true;
                } else if modify_c.load(Ordering::SeqCst) {
                    ev.item.count = 3; // Only allow picking up 3 out of 10!
                }
            },
        );
        let item_eid = handle.spawn_dropped_item(&world_name, loc, ItemStack::new(264, 10, 0));
        if let Some(mut e) = inner.dropped_items.get_mut(&item_eid) {
            e.pickup_delay_ticks = 0;
        }
        tick_dropped_items(&inner);
        assert_eq!(
            inner.dropped_items.get(&item_eid).map(|e| e.item.count),
            Some(10),
            "cancelled PlayerPickupItemEvent must re-insert full item stack"
        );

        // 3. Listener modifying ev.item.count from 10 -> 3 gives 3 and leaves exact 7 on ground!
        cancel_flag.store(false, Ordering::SeqCst);
        modify_count.store(true, Ordering::SeqCst);
        tick_dropped_items(&inner);
        let inv_diamonds: i32 = handle
            .get_player_inventory(u1)
            .into_iter()
            .flatten()
            .filter(|i| i.item_id == 264)
            .map(|i| i32::from(i.count))
            .sum();
        let ground_diamonds: i32 = inner
            .dropped_items
            .iter()
            .filter(|e| e.item.item_id == 264)
            .map(|e| i32::from(e.item.count))
            .sum();
        assert_eq!(inv_diamonds, 3, "player should receive modified count 3");
        assert_eq!(ground_diamonds, 7, "exact remainder 10 - 3 = 7 must stay on ground");
    }

    #[tokio::test]
    async fn domain3b_dig_place_reach_loaded_chunks_unbreakable_and_double_blocks() {
        use a05777mc_plugin::BlockBreakEvent;
        use std::sync::atomic::AtomicUsize;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p1, _rx1) = insert_test_player(&inner, "ReachTester", loc, GameMode::Survival);
        let u1 = p1.profile.uuid;
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        inner.anticheat.on_player_join(u1, &p1.profile.name, &world_name, loc, GameMode::Survival);

        // 1. Remote dig (> 6.5 blocks) must NOT load/generate remote chunk or fire BlockBreakEvent!
        let break_count = Arc::new(AtomicUsize::new(0));
        let break_c = Arc::clone(&break_count);
        inner.events.register::<BlockBreakEvent, _>(
            "reach_break_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |_| {
                break_c.fetch_add(1, Ordering::SeqCst);
            },
        );
        let remote_pos = BlockPos::new(100_000, 64, 100_000);
        assert!(world.get_block_if_loaded(remote_pos).is_none());
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 2,
                location: remote_pos,
                face: 1,
            },
        );
        assert!(
            world.get_block_if_loaded(remote_pos).is_none(),
            "remote PlayerDigging must NEVER generate/load an unloaded chunk"
        );
        assert_eq!(break_count.load(Ordering::SeqCst), 0);

        // Loaded block 9 blocks away in Survival must also be refused before BlockBreakEvent
        let far_stone = BlockPos::new(10, 4, 0);
        world.set_block(far_stone, BlockState::new(1, 0));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 2,
                location: far_stone,
                face: 1,
            },
        );
        assert_eq!(world.get_block(far_stone).block_id(), 1);
        assert_eq!(break_count.load(Ordering::SeqCst), 0);

        // 2. Survival breaking of WATER, LAVA, PORTAL, PISTON_EXTENSION refused on both status=0 and status=2
        for (idx, block_id) in [
            a05777mc_world::block::WATER,
            a05777mc_world::block::LAVA,
            a05777mc_world::block::PORTAL,
            a05777mc_world::block::PISTON_EXTENSION,
        ]
        .into_iter()
        .enumerate()
        {
            let pos = BlockPos::new(1 + idx as i32, 4, 2);
            world.set_block(pos, BlockState::new(block_id, 0));
            for status in [0u8, 2u8] {
                crate::play::handler::handle_play_packet(
                    &inner,
                    &p1,
                    a05777mc_protocol::PlayServerbound::PlayerDigging {
                        status,
                        location: pos,
                        face: 1,
                    },
                );
            }
            assert_eq!(
                world.get_block(pos).block_id(),
                block_id,
                "block_id {block_id} must be unbreakable in Survival"
            );
        }

        // 3. Double-block partner clearing: BED, WOODEN_DOOR, DOUBLE_PLANT (use Creative instant break)
        handle.set_gamemode(u1, GameMode::Creative).unwrap();
        // Bed: foot at (2, 4, 0) meta=3 (East), head at (3, 4, 0) meta=3|0x08
        let bed_foot = BlockPos::new(2, 4, 0);
        let bed_head = BlockPos::new(3, 4, 0);
        a05777mc_world::block::place_bed_blocks(&world, bed_foot, a05777mc_types::Direction::East);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: bed_foot,
                face: 1,
            },
        );
        assert!(world.get_block(bed_foot).is_air());
        assert!(world.get_block(bed_head).is_air(), "breaking bed foot must clear bed head");

        // Door: lower at (2, 4, 1) meta=0, upper at (2, 5, 1) meta=0x08
        let door_lo = BlockPos::new(2, 4, 1);
        let door_hi = BlockPos::new(2, 5, 1);
        world.set_block(door_lo, BlockState::new(a05777mc_world::block::WOODEN_DOOR, 0));
        world.set_block(door_hi, BlockState::new(a05777mc_world::block::WOODEN_DOOR, 0x08));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: door_hi,
                face: 1,
            },
        );
        assert!(world.get_block(door_hi).is_air());
        assert!(world.get_block(door_lo).is_air(), "breaking upper door must clear lower door");

        // Double plant: lower at (0, 4, 2) meta=0, upper at (0, 5, 2) meta=0x08
        let plant_lo = BlockPos::new(0, 4, 2);
        let plant_hi = BlockPos::new(0, 5, 2);
        world.set_block(plant_lo, BlockState::new(a05777mc_world::block::DOUBLE_PLANT, 0));
        world.set_block(plant_hi, BlockState::new(a05777mc_world::block::DOUBLE_PLANT, 0x08));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: plant_lo,
                face: 1,
            },
        );
        assert!(world.get_block(plant_lo).is_air());
        assert!(world.get_block(plant_hi).is_air(), "breaking lower double plant must clear upper");

        // 4. Air-click & remote block placement rejected; pending_teleport blocks digging & placing
        handle.set_gamemode(u1, GameMode::Survival).unwrap();
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(35, 16, 0))));
        let air_pos = BlockPos::new(0, 6, 2);
        world.set_block(air_pos, BlockState::AIR);
        world.set_block(BlockPos::new(0, 7, 2), BlockState::AIR);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: air_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert!(world.get_block(air_pos).is_air(), "clicking AIR must not replace in place");
        assert!(
            world.get_block(BlockPos::new(0, 7, 2)).is_air(),
            "clicking AIR must not place floating block"
        );

        // Remote block placement must NOT load unloaded chunks
        let remote_place = BlockPos::new(-100_000, 64, -100_000);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: remote_place,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert!(world.get_block_if_loaded(remote_place).is_none());

        // pending_teleport blocks digging and block placement
        let tp_stone = BlockPos::new(2, 4, 0);
        world.set_block(tp_stone, BlockState::new(1, 0));
        handle.set_gamemode(u1, GameMode::Creative).unwrap();
        inner.anticheat.on_player_teleport(u1, &world_name, loc);
        assert!(inner.anticheat.has_pending_teleport(u1));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: tp_stone,
                face: 1,
            },
        );
        assert_eq!(
            world.get_block(tp_stone).block_id(),
            1,
            "digging must be blocked while pending_teleport is active"
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: tp_stone,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert!(
            world.get_block(BlockPos::new(2, 5, 0)).is_air(),
            "placing must be blocked while pending_teleport is active"
        );
    }

    #[tokio::test]
    async fn domain3b_chat_sanitization_nofall_ground_crit_and_vitals() {
        use a05777mc_plugin::PlayerChatEvent;
        use std::sync::atomic::AtomicUsize;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.pvp = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;

        // 1. Chat length (> 256 UTF-16), section sign `§`, control char kick BEFORE PlayerChatEvent; whitespace ignored
        let chat_count = Arc::new(AtomicUsize::new(0));
        let chat_c = Arc::clone(&chat_count);
        inner.events.register::<PlayerChatEvent, _>(
            "chat_guard_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |_| {
                chat_c.fetch_add(1, Ordering::SeqCst);
            },
        );
        let base_loc = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (ws_p, _rx_ws) = insert_test_player(&inner, "WsChat", base_loc, GameMode::Survival);
        crate::play::handler::handle_play_packet(
            &inner,
            &ws_p,
            a05777mc_protocol::PlayServerbound::ChatMessage {
                message: "   \t  ".to_string(),
            },
        );
        assert_eq!(chat_count.load(Ordering::SeqCst), 0);
        assert!(
            ws_p.disconnect_flag.load(Ordering::Acquire),
            "tab control character must kick player"
        );

        let (ws2, _) = insert_test_player(&inner, "WsSpace", base_loc, GameMode::Survival);
        crate::play::handler::handle_play_packet(
            &inner,
            &ws2,
            a05777mc_protocol::PlayServerbound::ChatMessage {
                message: "     ".to_string(),
            },
        );
        assert_eq!(chat_count.load(Ordering::SeqCst), 0, "whitespace-only chat must be ignored");
        assert!(!ws2.disconnect_flag.load(Ordering::Acquire));

        let (sec_p, _) = insert_test_player(&inner, "SecChat", base_loc, GameMode::Survival);
        crate::play::handler::handle_play_packet(
            &inner,
            &sec_p,
            a05777mc_protocol::PlayServerbound::ChatMessage {
                message: "hello §cworld".to_string(),
            },
        );
        assert!(sec_p.disconnect_flag.load(Ordering::Acquire), "`§` must kick client");
        assert_eq!(chat_count.load(Ordering::SeqCst), 0);

        let (long_p, _) = insert_test_player(&inner, "LongChat", base_loc, GameMode::Survival);
        crate::play::handler::handle_play_packet(
            &inner,
            &long_p,
            a05777mc_protocol::PlayServerbound::ChatMessage {
                message: "a".repeat(257),
            },
        );
        assert!(long_p.disconnect_flag.load(Ordering::Acquire), ">256 chars must kick client");
        assert_eq!(chat_count.load(Ordering::SeqCst), 0);

        // 2. Server-side NoFall immunity + Lava does NOT reset fall + Water DOES reset fall
        for bx in -1..=1 {
            for bz in -1..=1 {
                world.set_block(BlockPos::new(bx, 63, bz), BlockState::new(1, 0));
            }
        }
        let (faller, _) = insert_test_player(
            &inner,
            "NoFallCheater",
            Location::new(0.5, 74.0, 0.5, 0.0, 0.0, false),
            GameMode::Survival,
        );
        // Fall 74 -> 70 (air), upward bump 70 -> 70.5 (air), spoof on_ground=true at 68 (air),
        // then land at 64.0 on stone with spoofed on_ground=false -> MUST still take fall damage!
        let f0 = Location::new(0.5, 74.0, 0.5, 0.0, 0.0, false);
        let f1 = Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false);
        let f2 = Location::new(0.5, 70.5, 0.5, 0.0, 0.0, false);
        let f3 = Location::new(0.5, 68.0, 0.5, 0.0, 0.0, true); // spoofed mid-air on_ground=true
        let f4 = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false); // spoofed on_ground=false on real stone
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, f0, f1);
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, f1, f2);
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, f2, f3);
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, f3, f4);
        assert!(
            faller.state.read().health < 14.0,
            "NoFall spoof + mid-air upward bump must still take full fall damage, hp={}",
            faller.state.read().health
        );

        // Lava at y=65 must NOT reset fall distance; landing at y=64 on stone still hurts
        faller.reset_hurt_frames();
        handle.set_health(faller.profile.uuid, 20.0, 20);
        world.set_block(BlockPos::new(0, 65, 0), BlockState::new(a05777mc_world::block::LAVA, 0));
        let l0 = Location::new(0.5, 72.0, 0.5, 0.0, 0.0, false);
        let l1 = Location::new(0.5, 65.5, 0.5, 0.0, 0.0, false); // inside lava
        let l2 = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false); // hits stone below lava
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, l0, l1);
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, l1, l2);
        assert!(
            faller.state.read().health < 20.0,
            "Lava must NOT reset fall damage"
        );

        // Water at y=65 DOES reset fall distance -> 0 fall damage
        faller.reset_hurt_frames();
        handle.set_health(faller.profile.uuid, 20.0, 20);
        world.set_block(BlockPos::new(0, 65, 0), BlockState::new(a05777mc_world::block::WATER, 0));
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, l0, l1);
        crate::play::handler::update_fall_damage(&inner, &faller, &world_name, l1, l2);
        assert_eq!(faller.state.read().health, 20.0, "Water must reset fall damage");
        world.set_block(BlockPos::new(0, 65, 0), BlockState::AIR);

        // 3. Ground crit blocked when attacker is server-supported on ground even with spoofed on_ground=false & last_vy<0
        let atk_loc = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false); // standing on stone y=63, spoofing on_ground=false
        let vic_loc = Location::new(0.5, 64.0, 2.0, 0.0, 0.0, true);
        let (atk, _) = insert_test_player(&inner, "CritSpoofer", atk_loc, GameMode::Survival);
        let (vic, _) = insert_test_player(&inner, "CritTarget", vic_loc, GameMode::Survival);
        *atk.last_vy.lock() = -0.2;
        assert!(handle.set_player_slot(
            atk.profile.uuid,
            HOTBAR_START,
            Some(ItemStack::new(276, 1, 0)) // Diamond Sword (base 8.0, crit would be 12.0)
        ));
        crate::play::handler::handle_play_packet(
            &inner,
            &atk,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: vic.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        let dmg_taken = 20.0 - vic.state.read().health;
        assert!(
            (dmg_taken - 8.0).abs() < 1e-3,
            "ground-supported attacker spoofing on_ground=false must deal base 8.0, not 12.0 crit (got {dmg_taken})"
        );

        // 4. Fire Resistance (effect 12) negates Fire; Absorption amp=127 -> 512.0 (no i8 overflow);
        //    Void damage at y < -64.0; teleport_player ejects passenger; /ac toggle updates runtime_config
        handle.add_potion_effect(vic.profile.uuid, 12, 0, 200);
        vic.reset_hurt_frames();
        assert_eq!(
            inner.damage_player_checked(vic.profile.uuid, 5.0, None, DamageCause::Fire),
            HurtFrameDecision::Rejected,
            "Fire Resistance must short-circuit DamageCause::Fire"
        );

        handle.add_potion_effect(vic.profile.uuid, 22, 127, 200);
        assert!(
            (handle.get_player_absorption(vic.profile.uuid) - 512.0).abs() < 1e-3,
            "Absorption amplifier 127 must be 4*(127+1)=512.0 without i8 overflow"
        );

        // Void damage every 10 ticks at y < -64.0 (not in Creative)
        let (void_p, _) = insert_test_player(
            &inner,
            "VoidVictim",
            Location::new(0.5, -65.0, 0.5, 0.0, 0.0, false),
            GameMode::Survival,
        );
        let (void_c, _) = insert_test_player(
            &inner,
            "VoidCreative",
            Location::new(0.5, -65.0, 0.5, 0.0, 0.0, false),
            GameMode::Creative,
        );
        tick_player_vitals(&inner, 10);
        assert!((void_p.state.read().health - 16.0).abs() < 1e-3);
        assert_eq!(void_c.state.read().health, 20.0);

        // teleport_player ejects riding passenger
        assert!(handle.set_passenger(atk.profile.uuid, vic.profile.uuid));
        assert_eq!(handle.get_vehicle(vic.profile.uuid), Some(atk.profile.uuid));
        handle.teleport_player(vic.profile.uuid, base_loc).unwrap();
        assert_eq!(
            handle.get_vehicle(vic.profile.uuid),
            None,
            "teleport_player must eject riding passenger"
        );

        // /ac toggle mirrors into runtime_config.anticheat
        let before_fly = inner.config().anticheat.check_config("fly").enabled;
        let bungee = inner.bungee_api();
        let _ = inner.commands.dispatch_with_services(
            a05777mc_plugin::CommandSender::Console,
            "ac toggle fly",
            Arc::clone(&handle),
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>,
            bungee,
            Arc::clone(&inner.services),
        );
        assert_eq!(
            inner.config().anticheat.check_config("fly").enabled,
            !before_fly,
            "/ac toggle must mirror updated state into runtime_config.anticheat"
        );
    }

    #[tokio::test]
    async fn domain3b_spectator_adventure_clickwindow_creative_sanitization_and_anticheat_bridge() {
        use a05777mc_plugin::AnticheatViolationEvent;
        use std::sync::atomic::AtomicUsize;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "InvSecUser", loc, GameMode::Survival);
        let u1 = p1.profile.uuid;

        // 1. Bow release after swapping away from bow slot must NOT shoot arrow (LOW-23)
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(261, 1, 0))));
        assert!(handle.set_player_slot(u1, HOTBAR_START + 1, Some(ItemStack::new(262, 5, 0))));
        inner.tick_count.store(100, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(p1.active_item_use.lock().is_some());
        // Replace bow in slot 36 with cobblestone before releasing bow
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(4, 1, 0))));
        inner.tick_count.store(125, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 5,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        assert!(
            inner.arrows.is_empty(),
            "bow release without bow still in active slot must not shoot"
        );

        // 2. set_gamemode(Spectator) closes open chest container & clears active_item_use;
        //    Spectator ClickWindow rejected with ConfirmTransaction(accepted=false)
        let chest_pos = BlockPos::new(1, 4, 0);
        world.set_block(chest_pos, BlockState::new(a05777mc_world::block::CHEST, 2));
        assert!(inner.open_world_chest(u1, &world_name, chest_pos));
        assert!(p1.open_container.lock().is_some());
        handle.set_gamemode(u1, GameMode::Spectator).unwrap();
        assert!(
            p1.open_container.lock().is_none(),
            "entering Spectator must close open world containers"
        );
        while rx1.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: HOTBAR_START as i16,
                button: 0,
                action_number: 41,
                mode: 0,
                clicked_item: None,
            },
        );
        let mut saw_spec_reject = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::ConfirmTransaction {
                    action_number: 41,
                    accepted: false,
                    ..
                }
            ) {
                saw_spec_reject = true;
            }
        }
        assert!(saw_spec_reject, "Spectator ClickWindow must be rejected");

        // 3. Adventure ClickWindow drop (mode=0, slot=-999 & mode=4) blocked without PlayerDropItemEvent!
        handle.set_gamemode(u1, GameMode::Adventure).unwrap();
        let drop_count = Arc::new(AtomicUsize::new(0));
        let drop_c = Arc::clone(&drop_count);
        inner.events.register::<PlayerDropItemEvent, _>(
            "adv_drop_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |_| {
                drop_c.fetch_add(1, Ordering::SeqCst);
            },
        );
        *p1.cursor_item.lock() = Some(ItemStack::new(265, 5, 0));
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(264, 3, 0))));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: -999,
                button: 0,
                action_number: 42,
                mode: 0,
                clicked_item: None,
            },
        );
        *p1.cursor_item.lock() = None;
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: HOTBAR_START as i16,
                button: 0,
                action_number: 43,
                mode: 4,
                clicked_item: None,
            },
        );
        assert_eq!(drop_count.load(Ordering::SeqCst), 0, "Adventure ClickWindow drops must be blocked");
        assert_eq!(p1.state.read().inventory.get_slot(HOTBAR_START).as_ref().unwrap().count, 3);

        // 4. Unsupported click mode (mode=3, mode=5) rejected with ConfirmTransaction(accepted=false)
        handle.set_gamemode(u1, GameMode::Survival).unwrap();
        while rx1.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: HOTBAR_START as i16,
                button: 2,
                action_number: 44,
                mode: 3,
                clicked_item: None,
            },
        );
        let mut saw_mode3_reject = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::ConfirmTransaction {
                    action_number: 44,
                    accepted: false,
                    ..
                }
            ) {
                saw_mode3_reject = true;
            }
        }
        assert!(saw_mode3_reject, "unsupported ClickWindow mode 3 must be rejected");

        // 5. CreativeInventoryAction sanitizes negative count, zero item_id, >64 count, and armor slots
        handle.set_gamemode(u1, GameMode::Creative).unwrap();
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::CreativeInventoryAction {
                slot: 36,
                clicked_item: Some(ItemStack::new(264, -5, 0)),
            },
        );
        assert!(
            p1.state.read().inventory.get_slot(36).is_none(),
            "negative count in CreativeInventoryAction must sanitize to None"
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::CreativeInventoryAction {
                slot: 36,
                clicked_item: Some(ItemStack::new(264, 120, 0)),
            },
        );
        assert_eq!(
            p1.state.read().inventory.get_slot(36).as_ref().unwrap().count,
            64,
            "count > 64 must clamp to 64"
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::CreativeInventoryAction {
                slot: 5, // Helmet slot
                clicked_item: Some(ItemStack::new(276, 1, 0)), // Diamond Sword (invalid helmet!)
            },
        );
        assert!(
            p1.state.read().inventory.get_slot(5).is_none(),
            "non-armor item in helmet slot 5 must be rejected"
        );

        // 6. anticheat_bridge: cancelled AnticheatViolationEvent refunds added_vl & teleport_seq skips stale setback
        let (ac_p, _) = insert_test_player(&inner, "AcRefundUser", loc, GameMode::Survival);
        let acu = ac_p.profile.uuid;
        inner.anticheat.on_player_join(acu, &ac_p.profile.name, &world_name, loc, GameMode::Survival);
        let lookup = crate::anticheat_bridge::WorldManagerBlockLookup(Arc::clone(&inner.worlds));
        let violations = inner.anticheat.check_movement(
            acu,
            &world_name,
            Location::new(0.5, 4.0, 0.5, 0.0, 120.0, true), // BadPackets pitch=120
            &lookup,
            100,
            1,
        );
        assert!(!violations.is_empty());
        assert!(
            inner
                .anticheat
                .get_violations(acu)
                .get(&a05777mc_anticheat::CheckType::BadPackets)
                .copied()
                .unwrap_or(0.0)
                > 0.0
        );
        let h_tp = Arc::clone(&handle);
        let tp_dest = Location::new(20.5, 10.0, 20.5, 0.0, 0.0, true);
        inner.events.register::<AnticheatViolationEvent, _>(
            "refund_and_tp_test",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == acu {
                    ev.cancelled = true;
                    let _ = h_tp.teleport_player(acu, tp_dest);
                }
            },
        );
        let outcome = crate::anticheat_bridge::process_violations(&inner, &ac_p, violations);
        assert!(!outcome.cancelled);
        assert!(
            outcome.setback_to.is_none(),
            "plugin teleport changing teleport_seq must skip stale setback"
        );
        assert!(
            inner
                .anticheat
                .get_violations(acu)
                .get(&a05777mc_anticheat::CheckType::BadPackets)
                .copied()
                .unwrap_or(0.0)
                < 1e-6,
            "cancelled AnticheatViolationEvent must refund added_vl via refund_violation_vl"
        );
        assert!((ac_p.state.read().location.x - 20.5).abs() < 1e-3);
    }

    #[tokio::test]
    async fn continuous_mining_and_dead_spectator_animation_and_digging_guards() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p1, _rx1) = insert_test_player(&inner, "Miner", loc, GameMode::Survival);
        let (viewer, mut rx_v) = insert_test_player(&inner, "Viewer", loc, GameMode::Survival);
        let u1 = p1.profile.uuid;
        inner
            .anticheat
            .on_player_join(u1, &p1.profile.name, &world_name, loc, GameMode::Survival);
        let _ = viewer;

        let stone_pos = BlockPos::new(1, 4, 0);
        world.set_block(stone_pos, BlockState::new(1, 0)); // Stone

        let left_click_air = Arc::new(AtomicUsize::new(0));
        let left_click_block = Arc::new(AtomicUsize::new(0));
        let lca_cb = Arc::clone(&left_click_air);
        let lcb_cb = Arc::clone(&left_click_block);
        inner
            .events
            .register::<a05777mc_plugin::PlayerInteractEvent, _>(
            "dig_anim_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == u1 && !ev.is_right_click {
                    if ev.clicked_block.is_none() {
                        lca_cb.fetch_add(1, Ordering::SeqCst);
                    } else {
                        lcb_cb.fetch_add(1, Ordering::SeqCst);
                    }
                }
            },
        );

        // 1. StartDigging on stone sets `is_digging = true` and suppresses Animation left-click-air
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: stone_pos,
                face: 4,
            },
        );
        assert!(p1.is_digging.load(Ordering::Relaxed));
        p1.last_action_packet_ms.store(0, Ordering::Relaxed);
        while rx_v.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::Animation,
        );
        assert_eq!(
            left_click_air.load(Ordering::SeqCst),
            0,
            "Animation while continuous mining must NOT fire left-click-air PlayerInteractEvent"
        );
        let mut viewer_saw_swing = false;
        while let Ok(pkt) = rx_v.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::Animation {
                    entity_id,
                    animation: 0
                } if entity_id == p1.entity_id
            ) {
                viewer_saw_swing = true;
            }
        }
        assert!(
            viewer_saw_swing,
            "viewers must still see arm swing Animation during mining"
        );

        // 2. CancelDigging clears `is_digging`; subsequent Animation fires left-click-air
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 1,
                location: stone_pos,
                face: 4,
            },
        );
        assert!(!p1.is_digging.load(Ordering::Relaxed));
        p1.last_action_packet_ms.store(0, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::Animation,
        );
        assert_eq!(left_click_air.load(Ordering::SeqCst), 1);

        // 3. HeldItemChange clears `is_digging`
        p1.is_digging.store(true, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::HeldItemChange { slot: 2 },
        );
        assert!(!p1.is_digging.load(Ordering::Relaxed));

        // 4. Dead player Animation emits neither PlayerInteractEvent nor swing broadcast
        p1.is_dead.store(true, Ordering::Release);
        p1.last_action_packet_ms.store(0, Ordering::Relaxed);
        while rx_v.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::Animation,
        );
        assert_eq!(left_click_air.load(Ordering::SeqCst), 1);
        assert!(
            rx_v.try_recv().is_err(),
            "dead player Animation must not broadcast swing"
        );
        p1.is_dead.store(false, Ordering::Release);

        // 5. Spectator Animation and PlayerDigging fire neither event nor swing broadcast
        handle.set_gamemode(u1, GameMode::Spectator).unwrap();
        let prev_block_clicks = left_click_block.load(Ordering::SeqCst);
        p1.last_action_packet_ms.store(0, Ordering::Relaxed);
        while rx_v.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::Animation,
        );
        assert_eq!(left_click_air.load(Ordering::SeqCst), 1);
        assert!(
            rx_v.try_recv().is_err(),
            "spectator Animation must not broadcast swing"
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: stone_pos,
                face: 4,
            },
        );
        assert_eq!(
            left_click_block.load(Ordering::SeqCst),
            prev_block_clicks,
            "spectator PlayerDigging must never fire PlayerInteractEvent"
        );
        assert!(!p1.is_digging.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn set_block_oob_rejection_and_anticheat_placement_recording() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world_name = inner.default_world_name.clone();

        let loc = Location::new(4.5, 64.0, 4.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "PhaseCheck", loc, GameMode::Survival);
        let u1 = p1.profile.uuid;
        inner
            .anticheat
            .on_player_join(u1, &p1.profile.name, &world_name, loc, GameMode::Survival);
        let floor_pos = BlockPos::new(4, 63, 4);
        inner
            .default_world()
            .set_block(floor_pos, BlockState::new(1, 0));
        while rx1.try_recv().is_ok() {}

        // 1. OOB Y coordinates rejected cleanly without broadcasting BlockChange
        assert!(!handle.set_block_in(&world_name, BlockPos::new(4, -1, 4), BlockState::new(1, 0)));
        assert!(!handle.set_block_in(&world_name, BlockPos::new(4, 256, 4), BlockState::new(1, 0)));
        assert!(handle
            .set_block(BlockPos::new(4, 300, 4), BlockState::new(1, 0))
            .is_err());
        assert!(
            rx1.try_recv().is_err(),
            "OOB set_block/set_block_in must NOT broadcast BlockChange"
        );

        // 2. set_block_in records recent block placement in anticheat before mutating world,
        //    so a player overlapping the newly placed block does NOT get Phase-flagged.
        let overlap_pos = BlockPos::new(4, 64, 4);
        assert!(handle.set_block_in(&world_name, overlap_pos, BlockState::new(35, 0)));
        let lookup = crate::anticheat_bridge::WorldManagerBlockLookup(Arc::clone(&inner.worlds));
        let violations = inner.anticheat.check_movement(
            u1,
            &world_name,
            Location::new(4.55, 64.0, 4.5, 0.0, 0.0, true),
            &lookup,
            inner.anticheat.elapsed_ms(),
            1,
        );
        assert!(
            !violations
                .iter()
                .any(|v| v.check == a05777mc_anticheat::CheckType::Phase),
            "set_block_in must pre-record block placement so overlapping movement never false-flags Phase: {violations:?}"
        );

        // 3. set_blocks_batch skips OOB entries and records valid placements
        let batch_pos = BlockPos::new(5, 64, 4);
        let applied = handle.set_blocks_batch(
            &world_name,
            &[
                (batch_pos, BlockState::new(1, 0)),
                (BlockPos::new(5, -10, 4), BlockState::new(1, 0)),
            ],
        );
        assert_eq!(applied, 1);
        assert_eq!(inner.default_world().get_block(batch_pos).block_id(), 1);
    }

    #[tokio::test]
    async fn wall_support_off_by_one_and_food20_and_consume_event_ordering() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world = inner.default_world();

        // 1. is_server_supported_on_ground: flush against -X / -Z wall must NOT count as grounded
        for by in 60..=66 {
            world.set_block(BlockPos::new(1, by, 0), BlockState::new(1, 0));
            world.set_block(BlockPos::new(0, by, 1), BlockState::new(1, 0));
            world.set_block(BlockPos::new(0, by, 0), BlockState::AIR);
        }
        assert!(
            !crate::play::handler::is_server_supported_on_ground(
                &world,
                Location::new(0.7, 65.0, 0.5, 0.0, 0.0, false),
                47,
            ),
            "flush against -X wall (x=0.7 -> x+0.3=1.0) must NOT report ground support"
        );
        assert!(
            !crate::play::handler::is_server_supported_on_ground(
                &world,
                Location::new(0.5, 65.0, 0.7, 0.0, 0.0, false),
                47,
            ),
            "flush against -Z wall (z=0.7 -> z+0.3=1.0) must NOT report ground support"
        );
        assert!(
            crate::play::handler::is_server_supported_on_ground(
                &world,
                Location::new(0.71, 65.0, 0.5, 0.0, 0.0, false),
                47,
            ),
            "actual footprint overlap onto bx=1 surface must still report ground support"
        );

        // 2. Food == 20 must NOT start consuming normal food (Bread = 297) or delete it
        let loc = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "Eater", loc, GameMode::Survival);
        let u1 = p1.profile.uuid;
        handle.set_health(u1, 20.0, 20);
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(297, 3, 0))));
        inner.tick_count.store(10, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(
            p1.active_item_use.lock().is_none(),
            "Bread must NOT start consuming when food == 20"
        );
        for t in 11..=50 {
            inner.tick_count.store(t, Ordering::Relaxed);
            tick_player_vitals(&inner, t);
        }
        assert_eq!(
            p1.state.read().inventory.held_item().as_ref().unwrap().count,
            3,
            "Bread count must remain intact when food == 20"
        );

        // 3. Cancelled PlayerItemConsumeEvent emits NO EntityStatus(9), NO sound, NO effect, NO decrement
        let cancel_gapple = Arc::new(AtomicBool::new(true));
        let cancel_cb = Arc::clone(&cancel_gapple);
        inner.events.register::<PlayerItemConsumeEvent, _>(
            "cancel_consume_test",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == u1 && cancel_cb.load(Ordering::Acquire) {
                    ev.cancelled = true;
                }
            },
        );
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(322, 2, 0))));
        inner.tick_count.store(100, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(
            p1.active_item_use.lock().is_some(),
            "Golden Apple MUST remain consumable at food == 20"
        );
        while rx1.try_recv().is_ok() {}
        for t in 101..=132 {
            inner.tick_count.store(t, Ordering::Relaxed);
            tick_player_vitals(&inner, t);
        }
        assert_eq!(
            p1.state.read().inventory.held_item().as_ref().unwrap().count,
            2
        );
        assert_eq!(*p1.absorption.lock(), 0.0);
        while let Ok(pkt) = rx1.try_recv() {
            assert!(
                !matches!(pkt, PlayClientbound::EntityStatus { status: 9, .. }),
                "cancelled PlayerItemConsumeEvent must NOT emit EntityStatus(9)"
            );
            assert!(
                !matches!(pkt, PlayClientbound::SoundEffect { ref sound_name, .. } if sound_name == "random.burp"),
                "cancelled PlayerItemConsumeEvent must NOT emit random.burp"
            );
        }

        // 4. Non-cancelled consume where listener empties slot aborts before applying effect
        cancel_gapple.store(false, Ordering::Release);
        let h_clear = Arc::clone(&handle);
        inner.events.register::<PlayerItemConsumeEvent, _>(
            "clear_slot_without_cancel",
            a05777mc_plugin::EventPriority::High,
            move |ev| {
                if ev.uuid == u1 && !ev.cancelled {
                    h_clear.set_player_slot(u1, ev.slot, None);
                }
            },
        );
        inner.tick_count.store(200, Ordering::Relaxed);
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert!(p1.active_item_use.lock().is_some());
        while rx1.try_recv().is_ok() {}
        for t in 201..=232 {
            inner.tick_count.store(t, Ordering::Relaxed);
            tick_player_vitals(&inner, t);
        }
        assert_eq!(
            *p1.absorption.lock(),
            0.0,
            "missing/swapped held slot after PlayerItemConsumeEvent must abort before applying effect"
        );
    }

    #[tokio::test]
    async fn kick_reason_ordering_potions_slots_gui_velocity_placement_digging_and_combat_fixes() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        let loc = Location::new(10.5, 64.0, 10.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "FixTester", loc, GameMode::Survival);
        let (p2, mut rx2) = insert_test_player(
            &inner,
            "FixTarget",
            Location::new(10.5, 64.0, 12.5, 180.0, 0.0, true),
            GameMode::Survival,
        );
        let u1 = p1.profile.uuid;
        let u2 = p2.profile.uuid;
        inner
            .anticheat
            .on_player_join(u1, &p1.profile.name, &world_name, loc, GameMode::Survival);
        inner.anticheat.on_player_join(
            u2,
            &p2.profile.name,
            &world_name,
            p2.state.read().location,
            GameMode::Survival,
        );

        // 1. ConnectedPlayer::kick writes disconnect_reason before disconnect_flag & preserves first reason
        let (kick_p, _kick_rx) = insert_test_player(&inner, "KickMe", loc, GameMode::Survival);
        kick_p.kick(ChatComponent::text("FirstReason"));
        assert!(kick_p.disconnect_flag.load(Ordering::Acquire));
        kick_p.kick(ChatComponent::text("SecondReason"));
        let stored_reason = kick_p.disconnect_reason.lock().clone().unwrap();
        assert_eq!(stored_reason.to_plain_text(), "FirstReason");

        // 2. Negative potion amplifiers clamp to 0 on wire for both add_potion_effect & add_potion_effect_if_stronger
        while rx1.try_recv().is_ok() {}
        handle.add_potion_effect(u1, 1, -5, 100);
        let mut saw_clamped_speed = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::EntityEffect {
                effect_id: 1,
                amplifier,
                ..
            } = pkt
            {
                assert_eq!(amplifier, 0, "negative amplifier must clamp to 0 on wire");
                saw_clamped_speed = true;
            }
        }
        assert!(saw_clamped_speed);
        assert!(handle.add_potion_effect_if_stronger(u1, 8, -3, 120));
        let mut saw_clamped_jump = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::EntityEffect {
                effect_id: 8,
                amplifier,
                ..
            } = pkt
            {
                assert_eq!(amplifier, 0);
                saw_clamped_jump = true;
            }
        }
        assert!(saw_clamped_jump);

        // 3. set_player_slot normalizes empty stacks & clears active_item_use; clear_inventory clears active_item_use
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(264, 0, 0))));
        assert!(handle.get_player_slot(u1, HOTBAR_START).is_none());
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(276, 1, 0))));
        inner.start_active_item_use(
            &p1,
            ActiveItemUse {
                kind: ActiveItemUseKind::SwordBlock,
                slot: HOTBAR_START,
                item: ItemStack::new(276, 1, 0),
                started_tick: 0,
            },
        );
        assert!(p1.active_item_use.lock().is_some());
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(35, 16, 0))));
        assert!(
            p1.active_item_use.lock().is_none(),
            "changing held slot via set_player_slot must clear active_item_use"
        );
        inner.start_active_item_use(
            &p1,
            ActiveItemUse {
                kind: ActiveItemUseKind::SwordBlock,
                slot: HOTBAR_START,
                item: ItemStack::new(35, 16, 0),
                started_tick: 0,
            },
        );
        handle.clear_inventory(u1);
        assert!(
            p1.active_item_use.lock().is_none(),
            "clear_inventory must clear active_item_use"
        );

        // 4. open_chest_gui rejects window_id == 0
        while rx1.try_recv().is_ok() {}
        assert!(!handle.open_chest_gui(u1, 0, ChatComponent::text("Invalid"), 3, vec![]));
        assert!(rx1.try_recv().is_err());

        // 5. apply_velocity_with_grace rejects non-finite velocity
        let vseq_before = p1.velocity_seq.load(Ordering::Acquire);
        handle.apply_velocity_with_grace(u1, f64::NAN, 0.4, 0.0, 5);
        handle.apply_velocity_with_grace(u1, 0.0, f64::INFINITY, 0.0, 5);
        assert_eq!(p1.velocity_seq.load(Ordering::Acquire), vseq_before);
        assert!(rx1.try_recv().is_err());

        // 6. Invalid placement face (!= -1 and not 0..=5) skips PlayerInteractEvent and records BadPackets
        let invalid_face_interact = Arc::new(AtomicUsize::new(0));
        let ifi_cb = Arc::clone(&invalid_face_interact);
        let door_lo = BlockPos::new(11, 64, 11);
        let door_hi = BlockPos::new(11, 65, 11);
        world.set_block(door_lo, BlockState::new(a05777mc_world::block::WOODEN_DOOR, 0));
        world.set_block(door_hi, BlockState::new(a05777mc_world::block::WOODEN_DOOR, 0x08));
        inner
            .events
            .register::<a05777mc_plugin::PlayerInteractEvent, _>(
            "invalid_face_and_door_cancel_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == u1 && ev.is_right_click {
                    if ev.clicked_block == Some(door_lo) {
                        ev.cancelled = true;
                        return;
                    }
                    ifi_cb.fetch_add(1, Ordering::SeqCst);
                }
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(10, 64, 11),
                face: 9,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            },
        );
        assert_eq!(
            invalid_face_interact.load(Ordering::SeqCst),
            0,
            "invalid face must return before PlayerInteractEvent"
        );
        assert!(
            inner
                .anticheat
                .get_violations(u1)
                .get(&a05777mc_anticheat::CheckType::BadPackets)
                .copied()
                .unwrap_or(0.0)
                > 0.0
        );

        // Cancelled PlayerInteractEvent on wooden door reverts BOTH door halves via BlockChange
        while rx1.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: door_lo,
                face: 4,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        let mut saw_door_lo_revert = false;
        let mut saw_door_hi_revert = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::BlockChange { location, .. } = pkt {
                if location == door_lo {
                    saw_door_lo_revert = true;
                } else if location == door_hi {
                    saw_door_hi_revert = true;
                }
            }
        }
        assert!(
            saw_door_lo_revert && saw_door_hi_revert,
            "cancelled PlayerInteractEvent on wooden door must revert both door halves"
        );

        // Right-clicking CHEST holding a non-empty item resyncs the held hotbar slot
        let chest_pos = BlockPos::new(10, 64, 9);
        world.set_block(chest_pos, BlockState::new(a05777mc_world::block::CHEST, 2));
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(35, 8, 0))));
        while rx1.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: chest_pos,
                face: 3,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        let mut saw_chest_held_resync = false;
        while let Ok(pkt) = rx1.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot,
                    ..
                } if slot == HOTBAR_START as i16
            ) {
                saw_chest_held_resync = true;
            }
        }
        assert!(
            saw_chest_held_resync,
            "right-clicking CHEST with non-empty hand must resync held slot"
        );

        // Item drop (status == 4) clears active_item_use
        inner.start_active_item_use(
            &p1,
            ActiveItemUse {
                kind: ActiveItemUseKind::SwordBlock,
                slot: HOTBAR_START,
                item: ItemStack::new(35, 8, 0),
                started_tick: 0,
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 4,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        assert!(
            p1.active_item_use.lock().is_none(),
            "dropping held item must clear active_item_use"
        );

        // 7. BlockBreakEvent must NEVER fire on AIR, and cancelled BlockBreakEvent sends live state
        let air_breaks = Arc::new(AtomicUsize::new(0));
        let ab_cb = Arc::clone(&air_breaks);
        let air_pos = BlockPos::new(11, 65, 10);
        world.set_block(air_pos, BlockState::AIR);
        let mut_pos = BlockPos::new(12, 64, 10);
        world.set_block(mut_pos, BlockState::new(1, 0));
        let w_mut = Arc::clone(&world);
        inner.events.register::<a05777mc_plugin::BlockBreakEvent, _>(
            "air_and_live_revert_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.pos == air_pos {
                    ab_cb.fetch_add(1, Ordering::SeqCst);
                }
                if ev.pos == mut_pos {
                    w_mut.set_block(mut_pos, BlockState::new(4, 0)); // Cobblestone
                    ev.cancelled = true;
                }
            },
        );
        handle.set_gamemode(u1, GameMode::Creative).unwrap();
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: air_pos,
                face: 1,
            },
        );
        assert_eq!(air_breaks.load(Ordering::SeqCst), 0);

        while rx1.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 0,
                location: mut_pos,
                face: 1,
            },
        );
        let mut saw_live_cobble = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::BlockChange {
                location,
                block_state,
            } = pkt
            {
                if location == mut_pos && block_state.block_id() == 4 {
                    saw_live_cobble = true;
                }
            }
        }
        assert!(
            saw_live_cobble,
            "cancelled BlockBreakEvent must send live world state instead of stale previous_state"
        );

        // 8. Hidden player cannot be melee-attacked; tick_arrows respects world.pvp == false
        handle.set_gamemode(u1, GameMode::Survival).unwrap();
        assert!(handle.set_player_hidden(u1, u2, true));
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::UseEntity {
                target_entity_id: p2.entity_id,
                action: a05777mc_protocol::UseEntityAction::Attack,
            },
        );
        assert_eq!(
            p2.state.read().health,
            20.0,
            "hidden player must not take melee damage"
        );
        assert!(handle.set_player_hidden(u1, u2, false));

        // Non-PvP world prevents arrow damage
        inner.runtime_config.write().world.pvp = false;
        let arrow_eid = inner.allocate_entity_id();
        inner.arrows.insert(
            arrow_eid,
            crate::entities::ArrowEntry {
                entity_id: arrow_eid,
                world: world_name.clone(),
                shooter_uuid: u1,
                shooter_entity_id: p1.entity_id,
                location: Location::new(10.5, 65.0, 12.2, 0.0, 0.0, false),
                vx: 0.0,
                vy: 0.0,
                vz: 0.5,
                is_crit: false,
                power_level: 0,
                punch_level: 0,
                in_ground: false,
                in_ground_block: None,
                age_ticks: 10,
                in_ground_ticks: 0,
            },
        );
        tick_arrows(&inner);
        assert_eq!(
            p2.state.read().health,
            20.0,
            "tick_arrows must not damage players when world.pvp == false"
        );
        inner.arrows.remove(&arrow_eid);
        inner.runtime_config.write().world.pvp = true;

        // 9. PerformRespawn keeps is_dead=true during PlayerRespawnEvent so nested hit cannot trigger death at 0 HP
        let nested_deaths = Arc::new(AtomicUsize::new(0));
        let nd_cb = Arc::clone(&nested_deaths);
        inner.events.register::<PlayerDeathEvent, _>(
            "nested_respawn_death_spy",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == u2 {
                    nd_cb.fetch_add(1, Ordering::SeqCst);
                }
            },
        );
        let h_resp = Arc::clone(&handle);
        inner.events.register::<PlayerRespawnEvent, _>(
            "nested_hit_in_respawn",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == u2 {
                    h_resp.damage_player(u2, 10.0, None, DamageCause::Custom);
                }
            },
        );
        handle.set_health(u2, 0.0, 20);
        assert!(p2.is_dead.load(Ordering::Acquire));
        assert!(p2.awaiting_client_respawn.load(Ordering::Acquire));
        while rx2.try_recv().is_ok() {}
        crate::play::handler::handle_play_packet(
            &inner,
            &p2,
            a05777mc_protocol::PlayServerbound::ClientStatus {
                action: a05777mc_protocol::ClientStatusAction::PerformRespawn,
            },
        );
        assert_eq!(
            nested_deaths.load(Ordering::SeqCst),
            0,
            "nested damage during PlayerRespawnEvent must NOT trigger death at 0 HP"
        );
        assert!(!p2.is_dead.load(Ordering::Acquire));
        assert_eq!(p2.state.read().health, 20.0);

        // 10. BlockPlaceEvent in Survival: if listener consumes held slot without cancelling, no free block placed!
        let support_pos = BlockPos::new(10, 63, 11);
        let target_pos = BlockPos::new(10, 64, 11);
        world.set_block(support_pos, BlockState::new(1, 0));
        world.set_block(target_pos, BlockState::AIR);
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(35, 1, 0))));
        let h_place = Arc::clone(&handle);
        inner.events.register::<a05777mc_plugin::BlockPlaceEvent, _>(
            "consume_in_place_event",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == u1 && ev.pos == target_pos {
                    h_place.set_player_slot(u1, HOTBAR_START, None);
                }
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                location: support_pos,
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
        );
        assert!(
            world.get_block(target_pos).is_air(),
            "if BlockPlaceEvent listener consumed held item without cancelling, no duplicate free block may be placed"
        );

        // 11. Bow release with NaN force must abort without spawning or consuming an arrow
        assert!(handle.set_player_slot(u1, HOTBAR_START, Some(ItemStack::new(261, 1, 0))));
        assert!(handle.set_player_slot(u1, HOTBAR_START + 1, Some(ItemStack::new(262, 4, 0))));
        inner
            .events
            .register::<a05777mc_plugin::PlayerShootBowEvent, _>(
            "nan_bow_force",
            a05777mc_plugin::EventPriority::Normal,
            move |ev| {
                if ev.uuid == u1 {
                    ev.force = f32::NAN;
                }
            },
        );
        inner.tick_count.store(500, Ordering::Relaxed);
        inner.start_active_item_use(
            &p1,
            ActiveItemUse {
                kind: ActiveItemUseKind::Bow,
                slot: HOTBAR_START,
                item: ItemStack::new(261, 1, 0),
                started_tick: 480,
            },
        );
        let arrows_before = inner.arrows.len();
        crate::play::handler::handle_play_packet(
            &inner,
            &p1,
            a05777mc_protocol::PlayServerbound::PlayerDigging {
                status: 5,
                location: BlockPos::new(0, 0, 0),
                face: 0,
            },
        );
        assert_eq!(inner.arrows.len(), arrows_before);
        assert_eq!(
            handle.get_player_slot(u1, HOTBAR_START + 1).unwrap().count,
            4,
            "NaN bow force must abort before consuming arrow"
        );
    }

    #[tokio::test]
    async fn player_skin_live_refresh_1_8_9_and_modern_respects_visibility_and_events() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.world.view_distance = 2;
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world_name = inner.default_world_name.clone();
        let addr: SocketAddr = "127.0.0.1:41000".parse().unwrap();

        let register = |eid: i32, name: &str, proto: i32, ver_name: &str, loc: Location| {
            let profile = GameProfile::offline(name);
            let mut st =
                PlayerState::new(EntityId(eid), profile.clone(), loc, GameMode::Survival, addr);
            st.view_distance = 2;
            st.xp_bar = 0.5;
            st.xp_level = 7;
            st.total_xp = 123;
            st.loaded_chunks.insert(loc.chunk_pos());
            let (raw, rx_raw) = ConnectedPlayer::new(
                EntityId(eid),
                profile.clone(),
                proto,
                ver_name.to_string(),
                world_name.clone(),
                st,
            );
            let rx = TestPacketReceiver::new(rx_raw, proto, -1);
            let arc = Arc::new(raw);
            inner.register_online_player(Arc::clone(&arc), name.to_ascii_lowercase());
            inner
                .anticheat
                .on_player_join(profile.uuid, name, &world_name, loc, GameMode::Survival);
            (profile.uuid, arc, rx)
        };

        let loc_a = Location::new(4.5, 65.0, 6.5, 45.0, -10.0, true);
        let loc_b = Location::new(6.0, 65.0, 6.0, 0.0, 0.0, true);
        let loc_c = Location::new(8.0, 65.0, 8.0, 0.0, 0.0, true);
        let (u_legacy, p_legacy, mut rx_legacy) = register(101, "Legacy189", 47, "1.8.9", loc_a);
        let (u_modern, p_modern, mut rx_modern) = register(102, "Modern1214", 769, "1.21.4", loc_b);
        let (u_hidden_viewer, p_hidden_viewer, mut rx_hidden_viewer) =
            register(103, "HiddenViewer", 47, "1.8.9", loc_c);

        // Track visibility & initial tab entries
        for viewer in [&p_legacy, &p_modern, &p_hidden_viewer] {
            for target in [&p_legacy, &p_modern, &p_hidden_viewer] {
                viewer.sent_tab_players.lock().insert(target.profile.uuid);
            }
            inner.sync_viewer_tracking(viewer);
        }
        // Hide Legacy189 from HiddenViewer
        assert!(handle.set_player_hidden(u_hidden_viewer, u_legacy, true));
        // Equip armor + sword and apply Speed potion on Legacy189, then mark invisible to check armor hiding
        assert!(handle.set_player_slot(u_legacy, 5, Some(ItemStack::new(310, 1, 0)))); // Diamond Helmet
        assert!(handle.set_player_slot(u_legacy, HOTBAR_START, Some(ItemStack::new(276, 1, 0)))); // Sword
        handle.add_potion_effect(u_legacy, 1, 1, 200);
        handle.set_invisible(u_legacy, true);

        // Drain setup packets
        while rx_legacy.try_recv().is_ok() {}
        while rx_modern.try_recv().is_ok() {}
        while rx_hidden_viewer.try_recv().is_ok() {}

        // Ensure neither PlayerWorldChangeEvent nor PlayerRespawnEvent fires on skin refresh
        let world_change_count = Arc::new(AtomicUsize::new(0));
        let respawn_event_count = Arc::new(AtomicUsize::new(0));
        let wc_ref = Arc::clone(&world_change_count);
        let re_ref = Arc::clone(&respawn_event_count);
        inner.events.register::<PlayerWorldChangeEvent, _>(
            "skin_no_world_change",
            a05777mc_plugin::EventPriority::Monitor,
            move |_| {
                wc_ref.fetch_add(1, Ordering::SeqCst);
            },
        );
        inner.events.register::<PlayerRespawnEvent, _>(
            "skin_no_respawn_ev",
            a05777mc_plugin::EventPriority::Monitor,
            move |_| {
                re_ref.fetch_add(1, Ordering::SeqCst);
            },
        );

        // 1. Set skin on 1.8.9 player
        assert!(handle.set_player_skin(
            u_legacy,
            "SKIN_VAL_1".to_string(),
            "SKIN_SIG_1".to_string()
        ));
        assert_eq!(
            handle.get_player_skin(u_legacy),
            Some(("SKIN_VAL_1".to_string(), Some("SKIN_SIG_1".to_string())))
        );
        // to_player_list_entry() must read live state profile
        let live_entry = p_legacy.to_player_list_entry();
        assert!(live_entry
            .profile
            .properties
            .iter()
            .any(|p| p.name == "textures"
                && p.value == "SKIN_VAL_1"
                && p.signature.as_deref() == Some("SKIN_SIG_1")));

        assert_eq!(world_change_count.load(Ordering::SeqCst), 0);
        assert_eq!(respawn_event_count.load(Ordering::SeqCst), 0);

        // Verify 1.8.9 self packets: RemovePlayer -> AddPlayer, double Respawn (Nether -> Overworld),
        // SetExperience, WindowItems, EntityEffect, PlayerPositionAndLook (exact original coords)
        let mut legacy_pkts = Vec::new();
        while let Ok(pkt) = rx_legacy.try_recv() {
            legacy_pkts.push(pkt);
        }
        let respawns: Vec<Dimension> = legacy_pkts
            .iter()
            .filter_map(|p| match p {
                PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
                _ => None,
            })
            .collect();
        assert_eq!(
            respawns,
            vec![Dimension::Nether, Dimension::Overworld],
            "1.8.9 self skin refresh must emit cross-dimension double Respawn"
        );
        assert!(legacy_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::SetExperience { level: 7, total_experience: 123, .. }
        )));
        assert!(legacy_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEffect { effect_id: 1, amplifier: 1, .. }
        )));
        assert!(legacy_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerPositionAndLook { x, y, z, yaw, pitch, .. }
                if (*x - 4.5).abs() < 1e-6 && (*y - 65.0).abs() < 1e-6 && (*z - 6.5).abs() < 1e-6
                && (*yaw - 45.0).abs() < 1e-5 && (*pitch - (-10.0)).abs() < 1e-5
        )));

        // Verify viewer (Modern1214) got RemovePlayer + AddPlayer(new skin) + DestroyEntities +
        // SpawnPlayer + EntityHeadLook + held sword EntityEquipment, and NO armor because invisible!
        let mut modern_pkts = Vec::new();
        while let Ok(pkt) = rx_modern.try_recv() {
            modern_pkts.push(pkt);
        }
        assert!(modern_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids))
                if uuids == &vec![u_legacy]
        )));
        assert!(modern_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
                if entries.iter().any(|e| e.profile.uuid == u_legacy
                    && e.profile.properties.iter().any(|prop| prop.name == "textures" && prop.value == "SKIN_VAL_1"))
        )));
        assert!(modern_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&EntityId(101))
        )));
        assert!(modern_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id == EntityId(101)
        )));
        assert!(modern_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { entity_id, slot: 0, item: Some(_) }
                if *entity_id == EntityId(101)
        )));
        assert!(
            !modern_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::EntityEquipment { entity_id, slot, item: Some(_) }
                    if *entity_id == EntityId(101) && (1..=4).contains(slot)
            )),
            "invisible player armor must stay hidden during skin refresh respawn"
        );

        // HiddenViewer must NOT receive any packet for hidden Legacy189
        assert!(
            rx_hidden_viewer.try_recv().is_err(),
            "hidden_players viewer must not receive skin refresh packets"
        );

        // 2. Set skin on 1.21.4 (protocol 769 >= 765) player -> single Respawn + ChangeGameState(13)
        while rx_modern.try_recv().is_ok() {}
        assert!(handle.set_player_skin(
            u_modern,
            "MODERN_VAL".to_string(),
            "MODERN_SIG".to_string()
        ));
        let mut modern_self_pkts = Vec::new();
        while let Ok(pkt) = rx_modern.try_recv() {
            modern_self_pkts.push(pkt);
        }
        let modern_respawns: Vec<Dimension> = modern_self_pkts
            .iter()
            .filter_map(|p| match p {
                PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
                _ => None,
            })
            .collect();
        assert_eq!(modern_respawns, vec![Dimension::Overworld]);
        assert!(modern_self_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::ChangeGameState { reason: 13, .. }
        )));

        // 3. Clear skin removes textures property
        assert!(handle.clear_player_skin(u_modern));
        assert_eq!(handle.get_player_skin(u_modern), None);
        assert!(p_modern
            .to_player_list_entry()
            .profile
            .properties
            .iter()
            .all(|p| p.name != "textures"));
    }

    #[tokio::test]
    async fn outbound_packet_size_and_chunk_wire_cache_hit_and_invalidation() {
        assert!(
            std::mem::size_of::<OutboundPacket>() <= 32,
            "OutboundPacket must stay compact (<= 32 bytes), got {}",
            std::mem::size_of::<OutboundPacket>()
        );

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        // 1. Populated flat world chunk: second call hits ChunkWireCache with identical Arc ptr,
        //    and modifying a block bumps chunk revision to invalidate & re-encode cleanly.
        let flat_world = inner.default_world();
        let cpos = ChunkPos::new(0, 0);
        let frames_a = inner
            .get_or_encode_chunk_wire_frames(&flat_world, cpos, ProtocolVersion::V1_8_9, 256)
            .expect("flat chunk frames");
        let frames_b = inner
            .get_or_encode_chunk_wire_frames(&flat_world, cpos, ProtocolVersion::V1_8_9, 256)
            .expect("cached flat chunk frames");
        assert!(
            Arc::ptr_eq(&frames_a, &frames_b),
            "identical chunk revision must hit ChunkWireCache without re-encoding"
        );

        flat_world.set_block(BlockPos::new(2, 5, 2), BlockState::new(1, 0));
        let frames_c = inner
            .get_or_encode_chunk_wire_frames(&flat_world, cpos, ProtocolVersion::V1_8_9, 256)
            .expect("re-encoded flat chunk frames");
        assert!(
            !Arc::ptr_eq(&frames_a, &frames_c),
            "block edit must bump chunk revision and invalidate ChunkWireCache"
        );

        // 2. Pure EmptyGenerator void world: empty-void fast path caches under sentinel rev=0
        //    without allocating a Chunk struct, produces valid non-unload 1.8.9 primary_bit_mask=1,
        //    and auto-invalidates when a block is later placed in that void chunk.
        let void_world = Arc::new(World::new(
            "pure_void_cache_test",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        ));
        inner
            .worlds
            .register_world("pure_void_cache_test", Arc::clone(&void_world));
        let vc = ChunkPos::new(3, -4);
        assert!(!void_world.is_chunk_loaded(vc));
        let void_189_a = inner
            .get_or_encode_chunk_wire_frames(&void_world, vc, ProtocolVersion::V1_8_9, -1)
            .expect("empty void 1.8.9 frame");
        assert!(
            !void_world.is_chunk_loaded(vc),
            "empty-void fast path must NOT allocate a Chunk in memory"
        );
        let void_189_b = inner
            .get_or_encode_chunk_wire_frames(&void_world, vc, ProtocolVersion::V1_8_9, -1)
            .expect("cached empty void 1.8.9 frame");
        assert!(Arc::ptr_eq(&void_189_a, &void_189_b));

        // Verify 1.8.9 frame decodes as non-unload ChunkData with primary_bit_mask = 0x0001.
        let mut codec = a05777mc_protocol::PacketCodec::new();
        let mut wire = bytes::BytesMut::from(&void_189_a[0][..]);
        let (pkt_id, payload) = codec.try_decode_frame(&mut wire).unwrap().unwrap();
        let mut reader = a05777mc_protocol::PacketReader::new(&payload);
        let decoded = <PlayClientbound as a05777mc_protocol::PacketDecode>::decode(pkt_id, &mut reader).unwrap();
        assert!(matches!(
            decoded,
            PlayClientbound::ChunkData {
                chunk_x: 3,
                chunk_z: -4,
                ground_up_continuous: true,
                primary_bit_mask: 0x0001,
                ..
            }
        ));

        // Also verify modern 1.21.4 void chunk encodes cleanly via fast path.
        let void_mod = inner
            .get_or_encode_chunk_wire_frames(&void_world, vc, ProtocolVersion::V1_21_4, 256)
            .expect("empty void 1.21.4 frame");
        assert_eq!(void_mod.len(), 1);
        assert!(!void_mod[0].is_empty());

        // Placing a block in the void chunk promotes it to revision >= 1 and invalidates rev=0 cache.
        void_world.set_block(BlockPos::new(48, 64, -64), BlockState::new(1, 0));
        assert!(void_world.get_chunk_revision(vc).is_some());
        let void_after_edit = inner
            .get_or_encode_chunk_wire_frames(&void_world, vc, ProtocolVersion::V1_8_9, -1)
            .expect("populated void chunk frame");
        assert!(!Arc::ptr_eq(&void_189_a, &void_after_edit));
    }

    #[tokio::test]
    async fn world_players_and_entity_id_indexes_and_unload_world_cleanup() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let default_w = inner.default_world_name.clone();

        inner.worlds.register_world(
            "temp_arena",
            Arc::new(World::new(
                "temp_arena",
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Overworld,
            )),
        );

        let loc = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "IdxA", loc, GameMode::Survival);
        let (p2, _rx2) = insert_test_player(&inner, "IdxB", loc, GameMode::Survival);
        let (p3, _rx3) = insert_test_player(&inner, "IdxC", loc, GameMode::Survival);

        assert_eq!(handle.online_player_count(), 3);
        assert_eq!(handle.online_players_in_world(&default_w).len(), 3);
        assert_eq!(inner.player_by_entity_id(p1.entity_id).unwrap().profile.uuid, p1.profile.uuid);
        assert_eq!(inner.player_by_entity_id(p2.entity_id).unwrap().profile.uuid, p2.profile.uuid);

        // set_players_hidden_batch sends ONE batched DestroyEntities containing both targets
        while rx1.try_recv().is_ok() {}
        handle
            .set_players_hidden_batch(p1.profile.uuid, &[p2.profile.uuid, p3.profile.uuid], true)
            .unwrap();
        let mut destroy_packets = Vec::new();
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::DestroyEntities { entity_ids } = pkt {
                destroy_packets.push(entity_ids);
            }
        }
        assert_eq!(destroy_packets.len(), 1, "batch hide must send 1 DestroyEntities packet");
        assert!(destroy_packets[0].contains(&p2.entity_id));
        assert!(destroy_packets[0].contains(&p3.entity_id));

        // Transfer p2 into temp_arena -> indexes update & unload_world refuses while occupied
        assert!(handle.transfer_player_world(p2.profile.uuid, "temp_arena", loc));
        assert_eq!(handle.online_players_in_world(&default_w).len(), 2);
        assert_eq!(handle.online_players_in_world("temp_arena").len(), 1);
        assert!(
            !handle.unload_world("temp_arena"),
            "unload_world must refuse while players are still in the world"
        );
        assert!(
            !handle.unload_world(&default_w),
            "unload_world must never unload the default world"
        );

        // Populate entities, chest, and chunk wire cache inside temp_arena
        let npc_id = handle.spawn_npc(NpcSpec::new("arena_npc", "Shop", "temp_arena", loc));
        let holo_ids = handle.spawn_hologram(HologramSpec {
            id: "arena_holo".to_string(),
            world: "temp_arena".to_string(),
            location: loc,
            lines: vec!["Line1".to_string()],
        });
        let drop_id = handle.spawn_dropped_item("temp_arena", loc, ItemStack::new(265, 4, 0));
        let mob_id = handle.spawn_mob("temp_arena", 54, loc, None);
        let obj_id = handle.spawn_object("temp_arena", 63, loc, (0.0, 0.0, 0.0), 0);
        let _ = handle.deposit_to_chest("temp_arena", BlockPos::new(1, 65, 1), ItemStack::new(1, 1, 0));
        let arena_w = inner.worlds.get_world("temp_arena").unwrap();
        let _ = inner.get_or_encode_chunk_wire_frames(&arena_w, ChunkPos::new(0, 0), ProtocolVersion::V1_8_9, -1);
        assert!(!inner.chunk_wire_cache.is_empty());
        assert_eq!(handle.count_dropped_items_near("temp_arena", loc, 4.0, 265), 4);

        // Move p2 back out of temp_arena, then unload_world succeeds & cleans every registry
        assert!(handle.transfer_player_world(p2.profile.uuid, &default_w, loc));
        assert_eq!(handle.online_players_in_world("temp_arena").len(), 0);
        assert!(handle.unload_world("temp_arena"));
        assert!(inner.worlds.get_world("temp_arena").is_none());
        assert!(!inner.npcs.contains_key(&npc_id));
        assert!(!inner.holograms.contains_key(&holo_ids[0]));
        assert!(!inner.dropped_items.contains_key(&drop_id));
        assert!(!inner.dropped_items_by_world.contains_key("temp_arena"));
        assert!(!inner.mobs.contains_key(&mob_id));
        assert!(!inner.objects.contains_key(&obj_id));
        assert!(!inner.world_chests.contains_key(&("temp_arena".to_string(), BlockPos::new(1, 65, 1))));
        assert!(!handle.unload_world("temp_arena"));

        // Unregister cleans all player indexes
        assert!(inner
            .unregister_online_player(p3.profile.uuid, p3.entity_id, "idxc")
            .is_some());
        assert_eq!(handle.online_player_count(), 2);
        assert!(inner.player_by_entity_id(p3.entity_id).is_none());
        assert_eq!(handle.online_players_in_world(&default_w).len(), 2);
    }

    #[tokio::test]
    async fn diffed_sidebar_scoreboard_tablist_team_npc_look_and_team_prune() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (viewer, mut rx) = insert_test_player(&inner, "DiffViewer", loc, GameMode::Survival);
        let (leaver, _rx_leave) = insert_test_player(&inner, "LeavingUser", loc, GameMode::Survival);

        // 1. set_sidebar_scoreboard diffing
        while rx.try_recv().is_ok() {}
        let lines1 = vec!["Line A".to_string(), "Line B".to_string(), "Line C".to_string()];
        handle.set_sidebar_scoreboard(viewer.profile.uuid, "§eTitle", &lines1);
        let mut init_count = 0;
        while rx.try_recv().is_ok() {
            init_count += 1;
        }
        assert!(init_count >= 5);

        // Identical title + lines -> 0 packets!
        handle.set_sidebar_scoreboard(viewer.profile.uuid, "§eTitle", &lines1);
        assert!(
            rx.try_recv().is_err(),
            "identical set_sidebar_scoreboard must emit 0 packets"
        );

        // Modify only Line B -> ONLY 1 Remove(Line B) + 1 CreateOrUpdate(Line B2), NOT Line A or C!
        let lines2 = vec!["Line A".to_string(), "Line B2".to_string(), "Line C".to_string()];
        handle.set_sidebar_scoreboard(viewer.profile.uuid, "§eTitle", &lines2);
        let mut diff_pkts = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            diff_pkts.push(pkt);
        }
        assert_eq!(diff_pkts.len(), 2, "expected exactly Remove + CreateOrUpdate, got {diff_pkts:?}");
        assert!(matches!(
            &diff_pkts[0],
            PlayClientbound::UpdateScore {
                score_name,
                action: UpdateScoreAction::Remove,
                ..
            } if score_name == "Line B"
        ));
        assert!(matches!(
            &diff_pkts[1],
            PlayClientbound::UpdateScore {
                score_name,
                action: UpdateScoreAction::CreateOrUpdate,
                value: Some(2),
                ..
            } if score_name == "Line B2"
        ));

        // 2. update_npc_look quantized diffing
        let npc_id = handle.spawn_npc(NpcSpec::new("look_npc", "Look", world_name, loc));
        while rx.try_recv().is_ok() {}
        handle.update_npc_look(npc_id, 90.0, 15.0);
        let mut first_look = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            first_look.push(pkt);
        }
        assert_eq!(first_look.len(), 2, "yaw+pitch change must send EntityLook + EntityHeadLook");

        // Sub-byte float jitter -> 0 packets!
        handle.update_npc_look(npc_id, 90.1, 15.1);
        assert!(
            rx.try_recv().is_err(),
            "unchanged quantized NPC look must emit 0 packets"
        );

        // Pitch-only change -> EntityLook WITHOUT redundant EntityHeadLook
        handle.update_npc_look(npc_id, 90.0, -30.0);
        let mut pitch_only = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            pitch_only.push(pkt);
        }
        assert_eq!(pitch_only.len(), 1);
        assert!(matches!(pitch_only[0], PlayClientbound::EntityLook { .. }));

        // 3. prune_disconnected_player_from_teams removes empty non-NPC team & emits TeamMode::Remove
        handle.set_tablist_team(viewer.profile.uuid, "solo_team", "LeavingUser", "§b", "", 11);
        while rx.try_recv().is_ok() {}
        // Duplicate set_tablist_team with identical metadata & member -> 0 packets!
        handle.set_tablist_team(viewer.profile.uuid, "solo_team", "LeavingUser", "§b", "", 11);
        assert!(rx.try_recv().is_err());

        inner.prune_disconnected_player_from_teams(leaver.profile.uuid, "LeavingUser");
        assert!(!viewer.created_teams.lock().contains_key("solo_team"));
        assert_eq!(
            rx.try_recv().unwrap(),
            PlayClientbound::Teams {
                team_name: "solo_team".to_string(),
                mode: TeamMode::Remove,
            }
        );
    }

    #[tokio::test]
    async fn coalesced_movement_batched_ping_and_single_pass_enchants() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (mover, _rx_m) = insert_test_player(&inner, "MoverCoal", loc, GameMode::Survival);
        let (_viewer, mut rx_v) = insert_test_player(&inner, "ViewerCoal", loc, GameMode::Survival);
        while rx_v.try_recv().is_ok() {}

        // Sub-quantized micro-jitter emits nothing even after tick flush
        crate::play::handler::handle_play_packet(
            &inner,
            &mover,
            a05777mc_protocol::PlayServerbound::PlayerPosition {
                x: 0.501,
                feet_y: 4.0,
                z: 0.5,
                on_ground: true,
            },
        );
        flush_dirty_player_movements(&inner);
        assert!(rx_v.try_recv().is_err());

        // Two rapid movement packets before tick flush coalesce into ONE single broadcast!
        crate::play::handler::handle_play_packet(
            &inner,
            &mover,
            a05777mc_protocol::PlayServerbound::PlayerPosition {
                x: 1.0,
                feet_y: 4.0,
                z: 0.5,
                on_ground: true,
            },
        );
        crate::play::handler::handle_play_packet(
            &inner,
            &mover,
            a05777mc_protocol::PlayServerbound::PlayerPosition {
                x: 1.5,
                feet_y: 4.0,
                z: 0.5,
                on_ground: true,
            },
        );
        assert!(
            rx_v.try_recv().is_err(),
            "movement must be coalesced until 20 Hz tick flush"
        );
        flush_dirty_player_movements(&inner);
        let mut move_pkts = Vec::new();
        while let Ok(pkt) = rx_v.try_recv() {
            move_pkts.push(pkt);
        }
        assert_eq!(move_pkts.len(), 1, "two rapid moves must coalesce into 1 packet");
        assert!(matches!(
            move_pkts[0],
            PlayClientbound::EntityRelativeMove {
                entity_id,
                delta_x: 32,
                delta_y: 0,
                delta_z: 0,
                ..
            } if entity_id == mover.entity_id
        ));

        // KeepAlive marks ping_dirty_players and flushes as ONE batched UpdateLatency
        mover
            .pending_keep_alives
            .write()
            .push_back((42, Instant::now()));
        crate::play::handler::handle_play_packet(
            &inner,
            &mover,
            a05777mc_protocol::PlayServerbound::KeepAlive { keep_alive_id: 42 },
        );
        assert!(inner.ping_dirty_players.contains(&mover.profile.uuid));
        let all = inner.all_players();
        flush_dirty_pings(&inner, &all);
        assert!(inner.ping_dirty_players.is_empty());
        assert!(matches!(
            rx_v.try_recv().unwrap(),
            PlayClientbound::PlayerListItem(PlayerListAction::UpdateLatency(ref entries))
                if entries.iter().any(|(u, _)| *u == mover.profile.uuid)
        ));

        // Single-pass melee & bow enchantment extraction matches individual lookups
        let sword = ItemStack::new(276, 1, 0).with_enchants(&[(16, 5), (19, 2)]);
        assert_eq!(combat::melee_weapon_enchants(Some(&sword)), (5, 2));

        let bow = ItemStack::new(261, 1, 0).with_enchants(&[(48, 4), (49, 2), (51, 1)]);
        assert_eq!(combat::bow_enchants(Some(&bow)), (4, 2, true));
    }

    #[tokio::test]
    async fn writable_disk_void_world_does_not_mask_saved_chunks_after_unload_reload() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let dir = tempfile::tempdir().unwrap();
        let void_world = Arc::new(World::new(
            "writable_void_disk",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        ));
        inner
            .worlds
            .register_world("writable_void_disk", Arc::clone(&void_world));

        let cpos = ChunkPos::new(2, -1);
        // 1. Before any blocks exist, chunk encodes as empty void and caches under rev == 0.
        let empty_frames = inner
            .get_or_encode_chunk_wire_frames(&void_world, cpos, ProtocolVersion::V1_8_9, -1)
            .expect("empty void frames");
        assert!(!void_world.is_chunk_loaded(cpos));

        // 2. Build an island block in this chunk, save to disk, and unload it from RAM!
        let bpos = BlockPos::new(cpos.x * 16 + 3, 64, cpos.z * 16 + 5);
        void_world.set_block(bpos, BlockState::new(1, 0));
        assert!(void_world.unload_chunk(cpos).unwrap());
        assert!(!void_world.is_chunk_loaded(cpos));

        // 3. Requesting the unloaded chunk again MUST probe disk FIRST and return the saved
        //    island chunk (NOT the stale rev == 0 empty-void cache entry!).
        let reloaded_frames = inner
            .get_or_encode_chunk_wire_frames(&void_world, cpos, ProtocolVersion::V1_8_9, -1)
            .expect("reloaded island frames");
        assert!(
            !Arc::ptr_eq(&empty_frames, &reloaded_frames),
            "writable disk-backed void world must NOT return stale rev=0 empty-void cache"
        );
        assert!(void_world.is_chunk_loaded(cpos));

        // Decode 1.8.9 frame and verify section 4 (Y=64..79) is present in primary_bit_mask!
        let mut codec = a05777mc_protocol::PacketCodec::new();
        let mut wire = BytesMut::from(&reloaded_frames[0][..]);
        let (pkt_id, payload) = codec.try_decode_frame(&mut wire).unwrap().unwrap();
        let mut reader = a05777mc_protocol::PacketReader::new(&payload);
        let decoded =
            <PlayClientbound as a05777mc_protocol::PacketDecode>::decode(pkt_id, &mut reader)
                .unwrap();
        match decoded {
            PlayClientbound::ChunkData {
                primary_bit_mask, ..
            } => {
                assert_ne!(
                    primary_bit_mask & (1 << 4),
                    0,
                    "reloaded chunk must include section 4 where stone block was saved"
                );
            }
            other => panic!("expected ChunkData, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn pending_resync_and_npc_tab_counters_preserve_concurrent_increments_and_clean_on_disconnect()
    {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p1, _rx1) = insert_test_player(&inner, "CntA", loc, GameMode::Survival);
        let (p2, _rx2) = insert_test_player(&inner, "CntB", loc, GameMode::Survival);

        // Simulate p1 due for chunk resync + a concurrent player (not in snapshot) incrementing counter!
        let now = Instant::now();
        *p1.chunk_resync_due.lock() = Some(now - Duration::from_millis(10));
        inner
            .pending_chunk_resync_count
            .fetch_add(1, Ordering::Release);
        // Simulate concurrent ClientSettings increment from p2 AFTER snapshot was taken.
        *p2.chunk_resync_due.lock() = Some(now + Duration::from_secs(5));
        inner
            .pending_chunk_resync_count
            .fetch_add(1, Ordering::Release);

        // Flush using snapshot containing ONLY p1 -> must subtract 1, leaving p2's 1 intact!
        flush_due_chunk_resyncs_with_snapshot(&inner, now, std::slice::from_ref(&p1));
        assert_eq!(
            inner.pending_chunk_resync_count.load(Ordering::Acquire),
            1,
            "flushing p1 must not clobber concurrent pending_chunk_resync_count increment from p2"
        );

        // Same for pending_npc_tab_removal_count (including duplicate UUID entries!).
        let npc_u1 = Uuid::new_v4();
        let npc_u2 = Uuid::new_v4();
        inner.schedule_legacy_npc_tab_removals(&p1, &[npc_u1, npc_u1]);
        inner.schedule_legacy_npc_tab_removals(&p2, &[npc_u2]);
        assert_eq!(
            inner.pending_npc_tab_removal_count.load(Ordering::Acquire),
            3
        );
        // Flush using snapshot containing ONLY p1 -> removes both entries (2), leaving p2's 1 intact!
        flush_pending_npc_tab_removals_with_snapshot(
            &inner,
            NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS + 1,
            std::slice::from_ref(&p1),
        );
        assert_eq!(
            inner.pending_npc_tab_removal_count.load(Ordering::Acquire),
            1,
            "flushing p1 must subtract exact removed count (2) without clobbering p2 (1)"
        );

        // Disconnecting p2 must decrement both remaining pending counters cleanly back to 0!
        assert!(inner
            .unregister_online_player(p2.profile.uuid, p2.entity_id, "cntb")
            .is_some());
        assert_eq!(inner.pending_chunk_resync_count.load(Ordering::Acquire), 0);
        assert_eq!(
            inner.pending_npc_tab_removal_count.load(Ordering::Acquire),
            0
        );
    }

    #[tokio::test]
    async fn tracked_by_stays_in_sync_across_spawn_hide_transfer_and_disconnect() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let default_w = inner.default_world_name.clone();

        inner.worlds.register_world(
            "track_world_b",
            Arc::new(World::new(
                "track_world_b",
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Overworld,
            )),
        );

        let assert_tracking_invariant = |players: &[Arc<ConnectedPlayer>]| {
            for viewer in players {
                let tracked_snap: HashMap<Uuid, EntityId> = viewer.tracked_players.lock().clone();
                for other in players {
                    let forward = tracked_snap.contains_key(&other.profile.uuid);
                    let reverse = other.tracked_by.lock().contains_key(&viewer.profile.uuid);
                    assert_eq!(
                        forward, reverse,
                        "tracked_players vs tracked_by mismatch between {} and {}",
                        viewer.profile.name, other.profile.name
                    );
                }
            }
        };

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (p1, _rx1) = insert_test_player(&inner, "TrkA", loc, GameMode::Survival);
        let (p2, _rx2) = insert_test_player(&inner, "TrkB", loc, GameMode::Survival);
        let (p3, _rx3) = insert_test_player(&inner, "TrkC", loc, GameMode::Survival);
        let all = vec![Arc::clone(&p1), Arc::clone(&p2), Arc::clone(&p3)];
        assert_tracking_invariant(&all);
        assert!(p2.tracked_by.lock().contains_key(&p1.profile.uuid));

        // Single hide & unhide
        assert!(handle.set_player_hidden(p1.profile.uuid, p2.profile.uuid, true));
        assert!(!p2.tracked_by.lock().contains_key(&p1.profile.uuid));
        assert_tracking_invariant(&all);

        assert!(handle.set_player_hidden(p1.profile.uuid, p2.profile.uuid, false));
        assert!(p2.tracked_by.lock().contains_key(&p1.profile.uuid));
        assert_tracking_invariant(&all);

        // Batch hide & batch unhide
        handle
            .set_players_hidden_batch(p1.profile.uuid, &[p2.profile.uuid, p3.profile.uuid], true)
            .unwrap();
        assert!(!p2.tracked_by.lock().contains_key(&p1.profile.uuid));
        assert!(!p3.tracked_by.lock().contains_key(&p1.profile.uuid));
        assert_tracking_invariant(&all);

        handle
            .set_players_hidden_batch(p1.profile.uuid, &[p2.profile.uuid, p3.profile.uuid], false)
            .unwrap();
        assert!(p2.tracked_by.lock().contains_key(&p1.profile.uuid));
        assert!(p3.tracked_by.lock().contains_key(&p1.profile.uuid));
        assert_tracking_invariant(&all);

        // World transfer out & back
        assert!(handle.transfer_player_world(p2.profile.uuid, "track_world_b", loc));
        assert!(p2.tracked_by.lock().is_empty());
        assert!(!p1.tracked_by.lock().contains_key(&p2.profile.uuid));
        assert_tracking_invariant(&all);

        assert!(handle.transfer_player_world(p2.profile.uuid, &default_w, loc));
        assert!(p2.tracked_by.lock().contains_key(&p1.profile.uuid));
        assert!(p1.tracked_by.lock().contains_key(&p2.profile.uuid));
        assert_tracking_invariant(&all);

        // Disconnect p3: both p3's forward tracked_players and reverse tracked_by must clear completely!
        assert!(inner
            .unregister_online_player(p3.profile.uuid, p3.entity_id, "trkc")
            .is_some());
        inner.clear_viewer_tracking_on_disconnect(&p3);
        inner.despawn_player_from_all_trackers(&p3, true);
        assert!(p3.tracked_players.lock().is_empty());
        assert!(p3.tracked_by.lock().is_empty());
        assert!(!p1.tracked_by.lock().contains_key(&p3.profile.uuid));
        assert!(!p2.tracked_by.lock().contains_key(&p3.profile.uuid));
        assert_tracking_invariant(&[Arc::clone(&p1), Arc::clone(&p2)]);

        // Calling move_player_world_index on already-disconnected p3 must NOT leak p3 into world_players!
        inner.move_player_world_index(&p3, &default_w, "track_world_b");
        assert_eq!(inner.world_player_count("track_world_b"), 0);
        assert!(handle.unload_world("track_world_b"));
    }

    #[tokio::test]
    async fn combined_movement_and_head_look_sent_as_single_preframed_slot_and_world_switch_not_clobbered()
    {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (mover, _rx_m) = insert_test_player(&inner, "BatchMover", loc, GameMode::Survival);

        // Create a compressed 1.8.9 viewer with direct raw mpsc::Receiver access so we can assert
        // that EntityLookAndRelativeMove + EntityHeadLook arrive in ONE single channel message!
        let v_profile = GameProfile::offline("BatchViewer");
        let v_eid = inner.entity_ids.allocate();
        let addr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
        let mut v_state = PlayerState::new(v_eid, v_profile.clone(), loc, GameMode::Survival, addr);
        for cpos in chunks_in_radius(loc.chunk_pos(), v_state.view_distance as i32) {
            v_state.loaded_chunks.insert(cpos);
        }
        let (mut viewer, mut raw_rx) = ConnectedPlayer::new(
            v_eid,
            v_profile.clone(),
            47,
            "1.8.9".to_string(),
            inner.default_world_name.clone(),
            v_state,
        );
        viewer.compression_threshold = 4; // low threshold so frames exercise zlib compression too!
        let viewer_arc = Arc::new(viewer);
        inner.register_online_player(Arc::clone(&viewer_arc), "batchviewer".to_string());
        assert!(ServerInner::track_player_link(&viewer_arc, &mover));
        while raw_rx.try_recv().is_ok() {}

        // Move AND rotate mover -> should coalesce into 1 PreFramedLowPriority containing 2 frames!
        crate::play::handler::handle_play_packet(
            &inner,
            &mover,
            a05777mc_protocol::PlayServerbound::PlayerPositionAndLook {
                x: 1.5,
                feet_y: 4.0,
                z: 0.5,
                yaw: 90.0,
                pitch: 15.0,
                on_ground: true,
            },
        );
        flush_dirty_player_movements(&inner);

        let outbound = raw_rx
            .try_recv()
            .expect("viewer must receive combined preframed movement packet");
        assert!(
            raw_rx.try_recv().is_err(),
            "EntityLookAndRelativeMove + EntityHeadLook must be combined into ONE channel send"
        );
        let frame_bytes = match outbound {
            OutboundPacket::PreFramedLowPriority(b) => b,
            other => panic!("expected PreFramedLowPriority, got {other:?}"),
        };

        let mut codec = a05777mc_protocol::PacketCodec::new();
        codec.set_compression(4);
        let mut wire = BytesMut::from(&frame_bytes[..]);
        let mut decoded = Vec::new();
        while let Some((pkt_id, payload)) = codec.try_decode_frame(&mut wire).unwrap() {
            let mut reader = a05777mc_protocol::PacketReader::new(&payload);
            decoded.push(
                <PlayClientbound as a05777mc_protocol::PacketDecode>::decode(pkt_id, &mut reader)
                    .unwrap(),
            );
        }
        assert!(wire.is_empty());
        assert_eq!(decoded.len(), 2);
        assert!(matches!(
            decoded[0],
            PlayClientbound::EntityLookAndRelativeMove {
                entity_id,
                delta_x: 32,
                ..
            } if entity_id == mover.entity_id
        ));
        assert!(matches!(
            decoded[1],
            PlayClientbound::EntityHeadLook { entity_id, .. } if entity_id == mover.entity_id
        ));

        // Verify stale world-switch does NOT clobber last_synced_move or broadcast cross-world deltas.
        {
            let mut synced = mover.last_synced_move.lock();
            synced.world = "other_world_anchor".to_string();
            synced.fx = 9999;
        }
        mover.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);
        assert!(raw_rx.try_recv().is_err());
        {
            let synced = mover.last_synced_move.lock();
            assert_eq!(synced.world, "other_world_anchor");
            assert_eq!(synced.fx, 9999);
        }
    }

    #[tokio::test]
    async fn high_density_refresh_discovers_approaching_player_when_viewer_capped_at_64() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let origin = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (viewer, _rx_v) = insert_test_player(&inner, "CapViewer", origin, GameMode::Survival);

        // Spawn 64 players at distance ~25 blocks so viewer hits the 64-player tracking cap.
        let mut distant_players = Vec::with_capacity(HIGH_DENSITY_MAX_TRACKED_PLAYERS);
        for i in 0..HIGH_DENSITY_MAX_TRACKED_PLAYERS {
            let loc = Location::new(25.0 + (i % 4) as f64 * 0.2, 4.0, (i / 4) as f64 * 0.2, 0.0, 0.0, true);
            let (p, _rx) = insert_test_player(&inner, &format!("Far{i}"), loc, GameMode::Survival);
            distant_players.push(p);
        }
        // Spawn one newcomer initially far away (45 blocks > 32 block activation range).
        let (approacher, _rx_a) = insert_test_player(
            &inner,
            "Approacher",
            Location::new(45.0, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );

        // Initial high-density sync tracks the 64 closer players, NOT the 45-block player.
        inner.sync_viewer_players_for_current_state(&viewer);
        assert_eq!(
            viewer.tracked_players.lock().len(),
            HIGH_DENSITY_MAX_TRACKED_PLAYERS
        );
        assert!(!viewer.is_tracking_player(approacher.profile.uuid));

        // Now approacher walks right next to the stationary viewer (distance 2 blocks).
        approacher.state.write().location = Location::new(2.5, 4.0, 0.5, 0.0, 0.0, true);

        // Periodic staggered refresh (`sync_viewer_players_for_current_state`) must evict the
        // farthest tracked player and start tracking the approaching player!
        inner.sync_viewer_players_for_current_state(&viewer);
        assert_eq!(
            viewer.tracked_players.lock().len(),
            HIGH_DENSITY_MAX_TRACKED_PLAYERS
        );
        assert!(
            viewer.is_tracking_player(approacher.profile.uuid),
            "high-density refresh must discover approaching player even while viewer is stationary"
        );
        assert!(approacher.tracked_by.lock().contains_key(&viewer.profile.uuid));
        let _ = distant_players;
    }

    #[tokio::test]
    async fn fast_same_uuid_reconnect_does_not_orphan_tracked_by_or_destroy_new_session() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let origin = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (viewer, mut rx_v) = insert_test_player(&inner, "ReconnectViewer", origin, GameMode::Survival);
        let (b_old, _rx_old) = insert_test_player(&inner, "FastRejoin", origin, GameMode::Survival);
        let shared_uuid = b_old.profile.uuid;
        assert!(viewer.tracked_players.lock().get(&shared_uuid) == Some(&b_old.entity_id));

        // Simulate `B_old` unregistering under login_lock while `despawn_player_from_all_trackers`
        // hasn't executed yet, and `B_new` (same UUID, new EntityId) logging in right away.
        inner.unregister_online_player(shared_uuid, b_old.entity_id, "fastrejoin");
        // Viewer's stale link to B_old is cleared first (or replaced once B_new tracks):
        assert!(inner.untrack_player_link(&viewer, shared_uuid, Some(&b_old)).is_some());

        let (b_new, _rx_new) = insert_test_player(&inner, "FastRejoin", origin, GameMode::Survival);
        assert_eq!(b_new.profile.uuid, shared_uuid);
        assert_ne!(b_new.entity_id, b_old.entity_id);
        assert_eq!(
            viewer.tracked_players.lock().get(&shared_uuid),
            Some(&b_new.entity_id)
        );
        assert!(b_new.tracked_by.lock().contains_key(&viewer.profile.uuid));
        while rx_v.try_recv().is_ok() {}

        // Now `B_old`'s delayed disconnect teardown runs `despawn_player_from_all_trackers(&b_old, true)`.
        // It must NOT destroy `B_new`, remove `B_new` from tablist, or orphan `tracked_by`.
        inner.despawn_player_from_all_trackers(&b_old, true);

        assert_eq!(
            viewer.tracked_players.lock().get(&shared_uuid),
            Some(&b_new.entity_id),
            "old session despawn must not remove live reconnected session"
        );
        assert!(
            b_new.tracked_by.lock().contains_key(&viewer.profile.uuid),
            "new session tracked_by must stay linked to viewer"
        );
        assert!(
            viewer.sent_tab_players.lock().contains(&shared_uuid),
            "old session despawn must not drop live reconnected player from viewer tablist"
        );
        assert!(
            rx_v.try_recv().is_err(),
            "old session despawn must not emit DestroyEntities or RemovePlayer for live reconnected player"
        );
    }

    #[tokio::test]
    async fn v04_1_unauth_conn_guard_per_ip_canonicalization_and_trusted_proxy_bypass() {
        use std::net::{Ipv4Addr, Ipv6Addr};

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.max_unauthenticated_conns_per_ip = 2;
        cfg.bungeecord.enabled = true;
        cfg.bungeecord.trusted_proxies = vec!["10.0.0.1/32".to_string()];
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let v4 = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10));
        let mapped_v6 = IpAddr::V6("::ffff:203.0.113.10".parse::<Ipv6Addr>().unwrap());
        let other_v4 = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 11));
        let trusted_proxy = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));

        // IPv4 and IPv4-mapped IPv6 share the exact same canonical per-IP quota.
        let g1 = inner
            .try_acquire_unauth_conn(v4)
            .expect("first slot for v4");
        let g2 = inner
            .try_acquire_unauth_conn(mapped_v6)
            .expect("second slot via IPv4-mapped IPv6");
        assert!(
            inner.try_acquire_unauth_conn(v4).is_none(),
            "third unauthenticated connection from same canonical IP must be rejected"
        );
        assert!(
            inner.try_acquire_unauth_conn(mapped_v6).is_none(),
            "mapped IPv6 must also see quota exhausted"
        );

        // Different IP is unaffected.
        let g_other = inner
            .try_acquire_unauth_conn(other_v4)
            .expect("different IP should have independent quota");

        // Trusted BungeeCord proxy bypasses per-IP limit (exceeds 2 easily).
        let mut proxy_guards = Vec::new();
        for _ in 0..5 {
            proxy_guards.push(
                inner
                    .try_acquire_unauth_conn(trusted_proxy)
                    .expect("trusted proxy should bypass per-IP limit"),
            );
        }
        assert!(!inner.unauth_conns_by_ip.contains_key(&trusted_proxy));

        // Releasing g1 frees a slot; releasing g2 removes the map key completely (no stale 0).
        g1.release();
        assert_eq!(inner.unauth_conns_by_ip.get(&v4).map(|e| *e.value()), Some(1));
        let g3 = inner
            .try_acquire_unauth_conn(v4)
            .expect("released slot must be reusable");
        drop(g2);
        drop(g3);
        assert!(
            !inner.unauth_conns_by_ip.contains_key(&v4),
            "dropping final guard for IP must remove map entry cleanly without leaving 0"
        );
        drop(g_other);
        drop(proxy_guards);
        assert!(inner.unauth_conns_by_ip.is_empty());
    }

    #[tokio::test]
    async fn v04_2_token_bucket_visual_coalescing_and_sustained_congestion_kick() {
        // 1. TokenBucket burst & refill behavior
        let mut bucket = TokenBucket::new(10.0, 3.0);
        let t0 = bucket.last_refill;
        for i in 0..10 {
            assert!(bucket.try_consume(t0), "burst token {i} must succeed");
        }
        assert!(!bucket.try_consume(t0), "11th rapid token must be rejected");
        let t1 = t0 + Duration::from_secs(1);
        for i in 0..3 {
            assert!(
                bucket.try_consume(t1),
                "refilled token {i} after 1s must succeed"
            );
        }
        assert!(
            !bucket.try_consume(t1),
            "4th token after 1s at 3/sec refill must be rejected"
        );

        // 2. Swing & metadata 20 Hz coalescing (immediate first, coalesced remainder, clean disconnect)
        let mut cfg = ServerConfig::default_for_language(ServerLanguage::En);
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (spammer, _rx_s) = insert_test_player(&inner, "Spammer", loc, GameMode::Survival);
        let (_viewer, mut rx_v) = insert_test_player(&inner, "Watcher", loc, GameMode::Survival);
        while rx_v.try_recv().is_ok() {}

        inner.tick_count.store(10, Ordering::Relaxed);
        for _ in 0..20 {
            inner.record_player_swing(&spammer, &world_name);
            inner.record_player_metadata_change(&spammer, &world_name);
        }
        let mut immediate_swings = 0usize;
        let mut immediate_metas = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            match pkt {
                PlayClientbound::Animation { entity_id, .. } if entity_id == spammer.entity_id => {
                    immediate_swings += 1;
                }
                PlayClientbound::EntityMetadata { entity_id, .. }
                    if entity_id == spammer.entity_id =>
                {
                    immediate_metas += 1;
                }
                _ => {}
            }
        }
        assert_eq!(immediate_swings, 1, "first swing must broadcast immediately");
        assert_eq!(
            immediate_metas, 1,
            "first metadata change must broadcast immediately"
        );
        assert_eq!(
            inner.pending_visual_dirty_count.load(Ordering::Acquire),
            2,
            "remaining swings and metadata toggles must coalesce into 2 dirty flags"
        );

        // Advance tick and flush -> emits exactly 1 Animation + 1 EntityMetadata and resets counter to 0.
        inner.tick_count.store(11, Ordering::Relaxed);
        let snap = inner.all_players();
        inner.flush_dirty_player_visuals_with_snapshot(&snap);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 0);
        let mut flushed_swings = 0usize;
        let mut flushed_metas = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            match pkt {
                PlayClientbound::Animation { entity_id, .. } if entity_id == spammer.entity_id => {
                    flushed_swings += 1;
                }
                PlayClientbound::EntityMetadata { entity_id, .. }
                    if entity_id == spammer.entity_id =>
                {
                    flushed_metas += 1;
                }
                _ => {}
            }
        }
        assert_eq!(flushed_swings, 1);
        assert_eq!(flushed_metas, 1);

        // Disconnect clears pending_visual_dirty_count cleanly without leaking.
        inner.record_player_swing(&spammer, &world_name);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 1);
        inner.unregister_online_player(spammer.profile.uuid, spammer.entity_id, "spammer");
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 0);

        // 3. Sustained non-critical congestion drop threshold + streak reset + critical preframed kick
        let make_stalled = |name: &str| {
            let prof = GameProfile::offline(name);
            let eid = inner.allocate_entity_id();
            let addr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
            let st = PlayerState::new(eid, prof.clone(), loc, GameMode::Survival, addr);
            let (mut p, rx) = ConnectedPlayer::new(
                eid,
                prof,
                47,
                "1.8.9".to_string(),
                world_name.clone(),
                st,
            );
            p.language = ServerLanguage::En;
            (Arc::new(p), rx)
        };

        let (stalled, mut stalled_rx) = make_stalled("StalledNonCrit");
        // Fill outbound channel completely.
        for _ in 0..PLAYER_OUTBOUND_CAPACITY {
            assert!(stalled
                .try_send(PlayClientbound::TimeUpdate {
                    world_age: 1,
                    time_of_day: 1,
                })
                .is_ok());
        }
        // 255 consecutive non-critical drops must NOT kick yet.
        for _ in 0..(OUTBOUND_CONGESTION_DROP_KICK_THRESHOLD - 1) {
            stalled.send(PlayClientbound::TimeUpdate {
                world_age: 2,
                time_of_day: 2,
            });
        }
        assert!(!stalled.is_disconnecting());
        // Draining 1 item and succeeding resets the drop streak back to 0.
        assert!(stalled_rx.try_recv().is_ok());
        assert!(stalled
            .try_send(PlayClientbound::TimeUpdate {
                world_age: 3,
                time_of_day: 3,
            })
            .is_ok());
        assert_eq!(stalled.outbound_drop_streak.load(Ordering::Relaxed), 0);
        // Now 256 consecutive drops MUST kick with pure-English message (zero CJK).
        for _ in 0..OUTBOUND_CONGESTION_DROP_KICK_THRESHOLD {
            stalled.send(PlayClientbound::TimeUpdate {
                world_age: 4,
                time_of_day: 4,
            });
        }
        assert!(stalled.is_disconnecting());
        let reason_txt = stalled
            .disconnect_reason
            .lock()
            .as_ref()
            .expect("kick reason")
            .to_plain_text();
        assert!(
            reason_txt.is_ascii(),
            "English congestion kick must contain zero CJK characters, got: {reason_txt}"
        );

        // Critical stateless packet on multi-viewer preframed fast path kicks stalled viewer immediately!
        let (stalled_crit, _rx_sc) = make_stalled("StalledCrit");
        let (healthy, _rx_h) = make_stalled("HealthyViewer");
        for _ in 0..PLAYER_OUTBOUND_CAPACITY {
            assert!(stalled_crit
                .try_send(PlayClientbound::TimeUpdate {
                    world_age: 1,
                    time_of_day: 1,
                })
                .is_ok());
        }
        ServerInner::send_packet_to_viewers(
            &[Arc::clone(&stalled_crit), Arc::clone(&healthy)],
            PlayClientbound::UpdateHealth {
                health: 20.0,
                food: 20,
                food_saturation: 5.0,
            },
            false,
        );
        assert!(
            stalled_crit.is_disconnecting(),
            "critical preframed broadcast overflow must kick stalled viewer immediately"
        );
        assert!(!healthy.is_disconnecting());
    }

    #[tokio::test]
    async fn v05_chunk_pool_streaming_idle_gc_and_generate_structures() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.performance.max_chunks_per_tick = 4;
        cfg.performance.chunk_load_threads = 2;
        cfg.world.generate_structures = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        // 1. `get_or_encode_chunks_async` preserves input order across cold misses and hot cache hits.
        let batch = vec![
            ChunkPos::new(20, 20),
            ChunkPos::new(21, 20),
            ChunkPos::new(22, 20),
        ];
        let encoded_a = inner
            .get_or_encode_chunks_async(&world_name, &world, &batch, ProtocolVersion::V1_8_9, -1)
            .await;
        assert_eq!(encoded_a.len(), 3);
        assert_eq!(encoded_a[0].0, batch[0]);
        assert_eq!(encoded_a[1].0, batch[1]);
        assert_eq!(encoded_a[2].0, batch[2]);

        let encoded_b = inner
            .get_or_encode_chunks_async(&world_name, &world, &batch, ProtocolVersion::V1_8_9, -1)
            .await;
        assert!(Arc::ptr_eq(&encoded_a[0].1, &encoded_b[0].1));

        // 2. Idle chunk GC unloads unreferenced chunks (outside view_distance + 2) and purges
        //    ChunkWireCache while protecting player-referenced chunks and dirty storage-less chunks.
        let dirty_cpos = ChunkPos::new(25, 25);
        world.set_block(
            BlockPos::new(dirty_cpos.x * 16 + 1, 5, dirty_cpos.z * 16 + 1),
            BlockState::new(1, 0),
        );
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (player, _rx) = insert_test_player(&inner, "ChunkStreamer", loc, GameMode::Survival);
        player.state.write().loaded_chunks.clear();
        player.state.write().loaded_chunks.insert(ChunkPos::new(0, 0));
        let _ = inner.get_or_encode_chunk_wire_frames(
            &world,
            ChunkPos::new(0, 0),
            ProtocolVersion::V1_8_9,
            -1,
        );

        let unloaded = inner.sweep_idle_chunks_sync(0);
        assert!(
            unloaded >= 3,
            "idle unreferenced chunks (10..=12, 10) must be unloaded, got {unloaded}"
        );
        for cpos in &batch {
            assert!(!world.is_chunk_loaded(*cpos));
            assert!(
                inner
                    .try_get_cached_chunk_wire_frames(
                        &world_name,
                        &world,
                        *cpos,
                        ProtocolVersion::V1_8_9,
                        -1
                    )
                    .is_none(),
                "ChunkWireCache must be purged for unloaded chunk {cpos:?}"
            );
        }
        assert!(
            world.is_chunk_loaded(ChunkPos::new(0, 0)),
            "player-referenced chunk (0, 0) must stay loaded"
        );
        assert!(
            world.is_chunk_loaded(dirty_cpos),
            "dirty chunk on storage-less world must NOT be discarded by idle GC"
        );

        // 3. `queue_player_chunk_stream` + `flush_pending_chunk_streams` enforces `max_chunks_per_tick = 4`.
        let to_stream: Vec<ChunkPos> = (1..=6).map(|dx| ChunkPos::new(dx, 0)).collect();
        // Pre-warm cache for deterministic synchronous tick flushing.
        let _ = inner
            .get_or_encode_chunks_async(
                &world_name,
                &world,
                &to_stream,
                ProtocolVersion::V1_8_9,
                -1,
            )
            .await;
        inner.queue_player_chunk_stream(&player, &world_name, &world, to_stream.clone(), true);
        assert_eq!(inner.pending_chunk_stream_count.load(Ordering::Acquire), 1);

        flush_pending_chunk_streams(&inner);
        let after_tick1 = player.state.read().loaded_chunks.len();
        assert_eq!(
            after_tick1, 5,
            "tick 1 must send at most max_chunks_per_tick=4 chunks (1 initial + 4 streamed)"
        );
        assert_eq!(inner.pending_chunk_stream_count.load(Ordering::Acquire), 1);

        flush_pending_chunk_streams(&inner);
        let after_tick2 = player.state.read().loaded_chunks.len();
        assert_eq!(after_tick2, 7, "tick 2 must finish remaining 2 chunks");
        assert_eq!(inner.pending_chunk_stream_count.load(Ordering::Acquire), 0);

        // 4. `build_world_generator` wires `generate_structures` flag cleanly.
        let flat_no_struct = build_world_generator("flat", 0, false);
        let flat_with_struct = build_world_generator("flat", 0, true);
        let mut saw_structure_diff = false;
        'search_struct: for cx in 3..=22 {
            for cz in 3..=22 {
                let c_off = flat_no_struct.generate_chunk(ChunkPos::new(cx, cz));
                let c_on = flat_with_struct.generate_chunk(ChunkPos::new(cx, cz));
                if c_off.sections[0] != c_on.sections[0] {
                    saw_structure_diff = true;
                    break 'search_struct;
                }
            }
        }
        assert!(
            saw_structure_diff,
            "generate_structures = true must emit deterministic flat-world structures"
        );
    }

    #[tokio::test]
    async fn v06_3_ops_and_bans_persistence_round_trip_and_write_protection() {
        let dir = tempfile::tempdir().unwrap();
        let op_uuid = Uuid::from_u128(0xAA01);
        let perm_uuid = Uuid::from_u128(0xAA02);
        let ban_uuid = Uuid::from_u128(0xBB01);

        // 1. Server #1 writes ops, per-player permissions, and bans to `data_dir`.
        {
            let mut cfg = ServerConfig::default();
            cfg.network.bind_address = "127.0.0.1:0".to_string();
            cfg.plugins.enabled = false;
            let server = ServerBuilder::new(cfg)
                .with_world_dir(dir.path().join("world"))
                .with_data_dir(dir.path())
                .build()
                .unwrap();
            let inner = Arc::clone(&server.inner);
            assert_eq!(inner.data_dir(), Some(dir.path()));

            inner.add_op_and_persist(op_uuid, Some("OwnerAlice".to_string()));
            inner
                .permissions
                .grant_permission(perm_uuid, "a05777mc.anticheat.alerts");
            inner.persist_permissions();

            // Ban by name first, then upgrade with UUID+name -> deduplicates into 1 record.
            inner.ban_player(None, Some("GrieferBob"), "Spam", "Mod");
            inner.ban_player(Some(ban_uuid), Some("GrieferBob"), "KillAura", "Anticheat");
            assert_eq!(inner.list_bans().len(), 1);
            assert_eq!(
                inner.banned_uuids.get(&ban_uuid).map(|e| e.value().clone()),
                Some("KillAura".to_string())
            );
            assert_eq!(
                inner
                    .banned_names
                    .get("grieferbob")
                    .map(|e| e.value().clone()),
                Some("KillAura".to_string())
            );
        }

        // 2. Server #2 reloads persisted ops, permissions, and bans on startup.
        {
            let mut cfg = ServerConfig::default();
            cfg.network.bind_address = "127.0.0.1:0".to_string();
            cfg.plugins.enabled = false;
            let server = ServerBuilder::new(cfg)
                .with_world_dir(dir.path().join("world"))
                .with_data_dir(dir.path())
                .build()
                .unwrap();
            let inner = Arc::clone(&server.inner);

            assert!(inner.permissions.is_op(op_uuid));
            assert!(inner
                .permissions
                .player_has_permission(perm_uuid, "a05777mc.anticheat.alerts"));
            assert_eq!(
                inner.banned_uuids.get(&ban_uuid).map(|e| e.value().clone()),
                Some("KillAura".to_string())
            );
            assert_eq!(
                inner
                    .banned_names
                    .get("grieferbob")
                    .map(|e| e.value().clone()),
                Some("KillAura".to_string())
            );

            // Unban by username must remove BOTH name and UUID entries and persist.
            let unbanned = inner
                .unban_player("GRIEFERBOB")
                .expect("expected ban record removed");
            assert_eq!(unbanned.uuid, Some(ban_uuid));
            assert!(inner.banned_uuids.is_empty());
            assert!(inner.banned_names.is_empty());
            assert!(inner.list_bans().is_empty());

            // Deop and verify persistence.
            assert!(inner.remove_op_and_persist(op_uuid));
            assert!(!inner.permissions.is_op(op_uuid));
        }

        // 3. Server #3 confirms removals persisted across restart.
        {
            let mut cfg = ServerConfig::default();
            cfg.network.bind_address = "127.0.0.1:0".to_string();
            cfg.plugins.enabled = false;
            let server = ServerBuilder::new(cfg)
                .with_world_dir(dir.path().join("world"))
                .with_data_dir(dir.path())
                .build()
                .unwrap();
            let inner = Arc::clone(&server.inner);
            assert!(!inner.permissions.is_op(op_uuid));
            assert!(inner.list_bans().is_empty());
        }

        // 4. `without_disk_persistence()` disables `data_dir` even when `.with_data_dir()` was called.
        {
            let mut cfg = ServerConfig::default();
            cfg.network.bind_address = "127.0.0.1:0".to_string();
            cfg.plugins.enabled = false;
            let server = ServerBuilder::new(cfg)
                .with_data_dir(dir.path())
                .without_disk_persistence()
                .build()
                .unwrap();
            assert!(server.inner.data_dir().is_none());
        }

        // 5. Write protection when `ops.json` / `banned-players.json` cannot be read (EISDIR).
        let bad_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(persistence::ops_file_path(bad_dir.path())).unwrap();
        std::fs::create_dir_all(persistence::bans_file_path(bad_dir.path())).unwrap();
        {
            let mut cfg = ServerConfig::default();
            cfg.network.bind_address = "127.0.0.1:0".to_string();
            cfg.plugins.enabled = false;
            let server = ServerBuilder::new(cfg)
                .with_world_dir(bad_dir.path().join("world"))
                .with_data_dir(bad_dir.path())
                .build()
                .unwrap();
            let inner = Arc::clone(&server.inner);
            assert!(inner.ops_load_failed.load(Ordering::Acquire));
            assert!(inner.bans_load_failed.load(Ordering::Acquire));
            inner.add_op_and_persist(op_uuid, Some("ShouldNotClobber".to_string()));
            inner.ban_player(Some(ban_uuid), Some("ShouldNotClobber"), "Test", "Console");
            assert!(persistence::ops_file_path(bad_dir.path()).is_dir());
            assert!(persistence::bans_file_path(bad_dir.path()).is_dir());
        }
    }

    #[tokio::test]
    async fn v06_ban_player_username_collision_and_unban_shared_name_index() {
        let mut cfg = ServerConfig::default_for_language(ServerLanguage::En);
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let uuid_a = Uuid::from_u128(0xA11C_E001);
        let uuid_b = Uuid::from_u128(0xA11C_E002);

        // Banning two distinct UUIDs that share the same username must NEVER overwrite/unban uuid_a.
        inner.ban_player(Some(uuid_a), Some("Alice"), "ReasonA", "Mod");
        inner.ban_player(Some(uuid_b), Some("Alice"), "ReasonB", "Mod");

        assert_eq!(inner.ban_records.len(), 2);
        assert_eq!(inner.list_bans().len(), 2);
        assert_eq!(
            inner.banned_uuids.get(&uuid_a).map(|e| e.value().clone()),
            Some("ReasonA".to_string())
        );
        assert_eq!(
            inner.banned_uuids.get(&uuid_b).map(|e| e.value().clone()),
            Some("ReasonB".to_string())
        );
        assert_eq!(
            inner.banned_names.get("alice").map(|e| e.value().clone()),
            Some("ReasonB".to_string())
        );

        // Unbanning uuid_a by UUID must keep BOTH uuid_b AND shared name "alice" banned.
        let removed = inner
            .unban_player(&uuid_a.to_string())
            .expect("uuid_a ban record must be removed");
        assert_eq!(removed.uuid, Some(uuid_a));
        assert!(!inner.banned_uuids.contains_key(&uuid_a));
        assert_eq!(
            inner.banned_uuids.get(&uuid_b).map(|e| e.value().clone()),
            Some("ReasonB".to_string())
        );
        assert_eq!(
            inner.banned_names.get("alice").map(|e| e.value().clone()),
            Some("ReasonB".to_string())
        );
        assert_eq!(inner.ban_records.len(), 1);

        // Re-banning uuid_a under "Alice" then under a new name "AliceNew" must preserve "alice"
        // in `banned_names` because uuid_b still references "alice".
        inner.ban_player(Some(uuid_a), Some("Alice"), "ReasonA2", "Mod");
        inner.ban_player(Some(uuid_a), Some("AliceNew"), "ReasonA3", "Mod");
        assert_eq!(
            inner.banned_names.get("alice").map(|e| e.value().clone()),
            Some("ReasonB".to_string())
        );
        assert_eq!(
            inner
                .banned_names
                .get("alicenew")
                .map(|e| e.value().clone()),
            Some("ReasonA3".to_string())
        );

        // Unbanning uuid_b removes "alice" once no remaining ban record references it.
        assert!(inner.unban_player(&uuid_b.to_string()).is_some());
        assert!(!inner.banned_uuids.contains_key(&uuid_b));
        assert!(!inner.banned_names.contains_key("alice"));
        assert!(inner.banned_uuids.contains_key(&uuid_a));
        assert!(inner.banned_names.contains_key("alicenew"));
    }

    #[tokio::test]
    async fn v04_2_equipment_and_active_item_use_coalescing_and_signed_counter() {
        let mut cfg = ServerConfig::default_for_language(ServerLanguage::En);
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (spammer, _rx_s) = insert_test_player(&inner, "EqSpammer", loc, GameMode::Survival);
        let (_viewer, mut rx_v) = insert_test_player(&inner, "EqWatcher", loc, GameMode::Survival);
        while rx_v.try_recv().is_ok() {}

        let sword_a = ItemStack::new(276, 1, 0);
        let sword_b = ItemStack::new(267, 1, 0);
        let helm_a = ItemStack::new(310, 1, 0);
        let helm_b = ItemStack::new(306, 1, 0);

        // 1. Per-slot 20 Hz EntityEquipment coalescing: first per slot broadcasts immediately,
        //    repeat updates in the same tick coalesce into 1 dirty player entry.
        inner.tick_count.store(20, Ordering::Relaxed);
        for _ in 0..10 {
            inner.record_player_equipment_change(
                &spammer,
                &world_name,
                0,
                Some(sword_a.clone()),
            );
            inner.record_player_equipment_change(
                &spammer,
                &world_name,
                4,
                Some(helm_a.clone()),
            );
        }
        let mut immediate_slot0 = 0usize;
        let mut immediate_slot4 = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            if let PlayClientbound::EntityEquipment {
                entity_id, slot, ..
            } = pkt
            {
                if entity_id == spammer.entity_id {
                    match slot {
                        0 => immediate_slot0 += 1,
                        4 => immediate_slot4 += 1,
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(immediate_slot0, 1);
        assert_eq!(immediate_slot4, 1);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 1);

        // Update live inventory slots and flush on next tick -> broadcasts live slots.
        {
            let mut st = spammer.state.write();
            st.inventory.set_slot(HOTBAR_START, Some(sword_b.clone()));
            st.inventory.set_slot(5, Some(helm_b.clone()));
        }
        inner.tick_count.store(21, Ordering::Relaxed);
        let snap = inner.all_players();
        inner.flush_dirty_player_visuals_with_snapshot(&snap);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 0);

        let mut flushed_slot0 = None;
        let mut flushed_slot4 = None;
        while let Ok(pkt) = rx_v.try_recv() {
            if let PlayClientbound::EntityEquipment {
                entity_id,
                slot,
                item,
            } = pkt
            {
                if entity_id == spammer.entity_id {
                    match slot {
                        0 => flushed_slot0 = item,
                        4 => flushed_slot4 = item,
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(flushed_slot0, Some(sword_b.clone()));
        assert_eq!(flushed_slot4, Some(helm_b.clone()));

        // 2. Invisible player suppresses armor slots (1..=4) on coalesced flush while keeping held slot 0.
        spammer.invisible.store(true, Ordering::Relaxed);
        inner.record_player_equipment_change(&spammer, &world_name, 0, Some(sword_b.clone()));
        inner.record_player_equipment_change(&spammer, &world_name, 4, Some(helm_b));
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 1);
        inner.tick_count.store(22, Ordering::Relaxed);
        inner.flush_dirty_player_visuals_with_snapshot(&snap);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 0);
        let mut invis_saw_slot0 = false;
        let mut invis_saw_armor = false;
        while let Ok(pkt) = rx_v.try_recv() {
            if let PlayClientbound::EntityEquipment {
                entity_id, slot, ..
            } = pkt
            {
                if entity_id == spammer.entity_id {
                    if slot == 0 {
                        invis_saw_slot0 = true;
                    } else if (1..=4).contains(&slot) {
                        invis_saw_armor = true;
                    }
                }
            }
        }
        assert!(invis_saw_slot0);
        assert!(!invis_saw_armor);

        // 3. start_active_item_use / clear_active_item_use coalesce observer EntityMetadata at 20 Hz.
        spammer.invisible.store(false, Ordering::Relaxed);
        inner.tick_count.store(30, Ordering::Relaxed);
        for _ in 0..10 {
            inner.start_active_item_use(
                &spammer,
                ActiveItemUse {
                    kind: ActiveItemUseKind::SwordBlock,
                    slot: HOTBAR_START,
                    item: sword_b.clone(),
                    started_tick: 30,
                },
            );
            let _ = inner.clear_active_item_use(&spammer);
        }
        let mut immediate_meta = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::EntityMetadata { entity_id, .. } if entity_id == spammer.entity_id
            ) {
                immediate_meta += 1;
            }
        }
        assert_eq!(
            immediate_meta, 1,
            "rapid start/clear active item use must broadcast at most once per tick to observers"
        );
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 1);
        inner.tick_count.store(31, Ordering::Relaxed);
        inner.flush_dirty_player_visuals_with_snapshot(&snap);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 0);
        let mut flushed_meta = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::EntityMetadata { entity_id, .. } if entity_id == spammer.entity_id
            ) {
                flushed_meta += 1;
            }
        }
        assert_eq!(flushed_meta, 1);

        // 4. Signed AtomicIsize counter pairs consumer-before-producer transitions without +1 drift.
        spammer.swing_dirty.store(true, Ordering::Release);
        inner.clear_player_visual_dirty(&spammer);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), -1);
        inner
            .pending_visual_dirty_count
            .fetch_add(1, Ordering::AcqRel);
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 0);

        // 5. Disconnect cleans pending equipment_dirty_mask cleanly.
        inner.tick_count.store(40, Ordering::Relaxed);
        inner.record_player_equipment_change(&spammer, &world_name, 0, Some(sword_b));
        inner.record_player_equipment_change(&spammer, &world_name, 0, Some(sword_a));
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 1);
        inner.unregister_online_player(spammer.profile.uuid, spammer.entity_id, "eqspammer");
        assert_eq!(inner.pending_visual_dirty_count.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn v05_wave4_chunk_transition_cold_defer_and_guard_zone_unload() {
        let mut cfg = ServerConfig::default_for_language(ServerLanguage::En);
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.view_distance = 2;
        cfg.performance.max_chunks_per_tick = 4;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        inner.worlds.register_world(
            "cold_arena",
            Arc::new(World::new(
                "cold_arena",
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Overworld,
            )),
        );

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (mover, _rx_mover) = insert_test_player(&inner, "ColdMover", loc, GameMode::Survival);
        mover.state.write().view_distance = 2;

        // 1. With max_chunks_per_tick > 0 and cold cache, transfer_player_world sync-encodes ONLY
        //    idx == 0 (destination chunk) and defers the remaining 24 cold chunks to chunk_stream_queue.
        assert!(inner.transfer_player_world(mover.profile.uuid, "cold_arena", loc));
        {
            let st = mover.state.read();
            assert_eq!(st.loaded_chunks.len(), 1);
            assert!(st.loaded_chunks.contains(&ChunkPos::new(0, 0)));
        }
        assert!(mover.has_pending_chunks.load(Ordering::Acquire));
        assert_eq!(mover.chunk_stream_queue.lock().pending.len(), 24);

        // 2. Optimized collect_idle_chunk_unload_plan protects guard-zone chunks AND explicit
        //    loaded_chunks outside guard zones while unloading truly idle unreferenced chunks.
        let default_world = inner.default_world();
        let (guard_player, _rx_guard) =
            insert_test_player(&inner, "GuardPlayer", loc, GameMode::Survival);
        {
            let mut st = guard_player.state.write();
            st.view_distance = 2;
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(ChunkPos::new(25, 25));
        }
        let in_guard = ChunkPos::new(1, 0);
        let unreferenced_far = ChunkPos::new(20, 20);
        let loaded_far = ChunkPos::new(25, 25);
        default_world.ensure_chunk_loaded(in_guard);
        default_world.ensure_chunk_loaded(unreferenced_far);
        default_world.ensure_chunk_loaded(loaded_far);

        let unloaded = inner.sweep_idle_chunks_sync(0);
        assert!(unloaded >= 1);
        assert!(
            !default_world.is_chunk_loaded(unreferenced_far),
            "unreferenced chunk outside guard zone must be unloaded"
        );
        assert!(
            default_world.is_chunk_loaded(in_guard),
            "chunk inside player guard zone must stay loaded"
        );
        assert!(
            default_world.is_chunk_loaded(loaded_far),
            "chunk explicitly in player.loaded_chunks outside guard zone must stay loaded"
        );
    }

    #[tokio::test]
    async fn v04_wave4_chest_lid_viewer_sync_coalescing_and_invisible_equipment_guard() {
        let mut cfg = ServerConfig::default_for_language(ServerLanguage::En);
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let world = inner.default_world();

        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (actor, _rx_a) = insert_test_player(&inner, "ChestSpammer", loc, GameMode::Survival);
        let (viewer, mut rx_v) = insert_test_player(&inner, "ChestObserver", loc, GameMode::Survival);
        let chest_pos = BlockPos::new(1, 4, 0);
        world.set_block(chest_pos, BlockState::new(a05777mc_world::block::CHEST, 2));
        while rx_v.try_recv().is_ok() {}

        // 1. [Major 2A] Repeatedly right-clicking/opening the exact same already-open chest
        //    emits ONLY the initial open BlockAction + chestopen sound (zero close/reopen flood!).
        for _ in 0..25 {
            assert!(inner.open_world_chest(actor.profile.uuid, &world_name, chest_pos));
        }
        let mut open_ba = 0usize;
        let mut close_ba = 0usize;
        let mut open_sound = 0usize;
        let mut close_sound = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            match pkt {
                PlayClientbound::BlockAction {
                    location,
                    byte1: 1,
                    byte2,
                    block_type: 54,
                } if location == chest_pos => {
                    if byte2 > 0 {
                        open_ba += 1;
                    } else {
                        close_ba += 1;
                    }
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "random.chestopen" =>
                {
                    open_sound += 1;
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "random.chestclosed" =>
                {
                    close_sound += 1;
                }
                _ => {}
            }
        }
        assert_eq!(open_ba, 1, "re-opening already-open chest must not re-broadcast open BlockAction");
        assert_eq!(close_ba, 0, "re-opening already-open chest must not emit spurious close BlockAction");
        assert_eq!(open_sound, 1, "re-opening already-open chest must emit chestopen only once");
        assert_eq!(close_sound, 0, "re-opening already-open chest must not emit spurious chestclosed");

        // Flush idle tick so lid coalescer starts fresh for the toggle-flood test.
        inner.flush_dirty_container_lids();
        assert!(!inner.has_dirty_container_lids.load(Ordering::Acquire));

        // 2. [Major 2A] 50 rapid close/open toggles in a single tick emit 1 immediate broadcast
        //    (close=0 + chestclosed) and 1 coalesced flush (open=1 + chestopen) instead of 100+.
        for _ in 0..50 {
            inner.close_window(actor.profile.uuid, WINDOW_ID_WORLD_CHEST);
            assert!(inner.open_world_chest(actor.profile.uuid, &world_name, chest_pos));
        }
        let mut immediate_ba = 0usize;
        let mut immediate_sounds = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            match pkt {
                PlayClientbound::BlockAction { location, .. } if location == chest_pos => {
                    immediate_ba += 1;
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "random.chestopen" || sound_name == "random.chestclosed" =>
                {
                    immediate_sounds += 1;
                }
                _ => {}
            }
        }
        assert_eq!(
            immediate_ba, 1,
            "50 rapid open/close toggles in one tick must emit at most 1 immediate BlockAction"
        );
        assert_eq!(
            immediate_sounds, 1,
            "50 rapid open/close toggles in one tick must emit at most 1 immediate chest sound"
        );

        inner.flush_dirty_container_lids();
        let mut flushed_open_ba = 0usize;
        let mut flushed_open_sound = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            match pkt {
                PlayClientbound::BlockAction {
                    location,
                    byte1: 1,
                    byte2: 1,
                    block_type: 54,
                } if location == chest_pos => {
                    flushed_open_ba += 1;
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "random.chestopen" =>
                {
                    flushed_open_sound += 1;
                }
                _ => {}
            }
        }
        assert_eq!(
            flushed_open_ba, 1,
            "coalesced lid flush must emit 1 final BlockAction matching live viewer count"
        );
        assert_eq!(
            flushed_open_sound, 1,
            "coalesced lid flush transitioning 0 -> 1 must emit 1 chestopen sound"
        );
        // Idle follow-up tick empties container_lid_sync so memory never grows unboundedly.
        inner.flush_dirty_container_lids();
        assert!(!inner.has_dirty_container_lids.load(Ordering::Acquire));
        {
            let sync = inner.container_lid_sync.lock();
            assert!(sync.emitted_this_tick.is_empty());
            assert!(sync.pending.is_empty());
        }

        // 3. [Major 2C] 50 rapid 1-item toggles in a shared WorldChest emit 1 immediate
        //    WindowItems + 1 coalesced authoritative WindowItems flush to the co-viewer.
        assert!(inner.open_world_chest(viewer.profile.uuid, &world_name, chest_pos));
        while rx_v.try_recv().is_ok() {}

        let diamond = ItemStack::new(264, 1, 0);
        *actor.cursor_item.lock() = Some(diamond.clone());
        // 51 clicks: click 1 deposits (immediate), clicks 2..=50 alternate withdraw/deposit,
        // click 51 leaves diamond deposited in slot 0 -> coalesced flush delivers diamond in slot 0!
        for action_number in 1i16..=51 {
            crate::play::handler::handle_play_packet(
                &inner,
                &actor,
                a05777mc_protocol::PlayServerbound::ClickWindow {
                    window_id: WINDOW_ID_WORLD_CHEST,
                    slot: 0,
                    button: 0,
                    action_number,
                    mode: 0,
                    clicked_item: None,
                },
            );
        }
        let mut immediate_win_items = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::WindowItems {
                    window_id: WINDOW_ID_WORLD_CHEST,
                    ..
                }
            ) {
                immediate_win_items += 1;
            }
        }
        assert_eq!(
            immediate_win_items, 1,
            "51 rapid shared chest toggles in one tick must emit only 1 immediate WindowItems to co-viewers"
        );

        inner.flush_dirty_chest_viewers();
        let mut flushed_win_items = 0usize;
        let mut flushed_has_diamond = false;
        while let Ok(pkt) = rx_v.try_recv() {
            if let PlayClientbound::WindowItems {
                window_id: WINDOW_ID_WORLD_CHEST,
                slots,
            } = pkt
            {
                flushed_win_items += 1;
                if slots.first().is_some_and(|s| s.as_ref() == Some(&diamond)) {
                    flushed_has_diamond = true;
                }
            }
        }
        assert_eq!(
            flushed_win_items, 1,
            "coalesced chest viewer flush must emit 1 authoritative WindowItems"
        );
        assert!(
            flushed_has_diamond,
            "coalesced chest viewer flush must reflect the final authoritative chest state"
        );
        // Idle follow-up tick clears chest_viewer_sync cleanly.
        inner.flush_dirty_chest_viewers();
        assert!(!inner.has_dirty_chest_viewers.load(Ordering::Acquire));
        {
            let sync = inner.chest_viewer_sync.lock();
            assert!(sync.emitted_this_tick.is_empty());
            assert!(sync.pending.is_empty());
        }

        // 4. [Minor 2F.1] record_player_equipment_change suppresses armor (eq_slot > 0) for
        //    invisible players directly on BOTH the immediate branch and coalesced branch.
        while rx_v.try_recv().is_ok() {}
        inner.tick_count.store(77, Ordering::Relaxed);
        actor.invisible.store(true, Ordering::Relaxed);
        let helm = ItemStack::new(310, 1, 0);
        inner.record_player_equipment_change(&actor, &world_name, 4, Some(helm));
        inner.record_player_equipment_change(&actor, &world_name, 0, Some(diamond.clone()));
        let mut saw_invis_armor = false;
        let mut saw_invis_hand = false;
        while let Ok(pkt) = rx_v.try_recv() {
            if let PlayClientbound::EntityEquipment {
                entity_id,
                slot,
                item,
            } = pkt
            {
                if entity_id == actor.entity_id {
                    if slot > 0 {
                        saw_invis_armor = true;
                    } else if slot == 0 && item.as_ref() == Some(&diamond) {
                        saw_invis_hand = true;
                    }
                }
            }
        }
        assert!(
            !saw_invis_armor,
            "record_player_equipment_change must never broadcast armor slots for an invisible player"
        );
        assert!(
            saw_invis_hand,
            "record_player_equipment_change must still broadcast held slot 0 for an invisible player"
        );

        // 5. [Wave-5 Final Audit] return_cursor_item must route held-slot changes through
        //    20 Hz coalesced record_player_equipment_change AND enforce can_player_drop_item
        //    on overflow cursor drops (preventing CloseWindow drop-cap & equipment-flood bypasses).
        actor.invisible.store(false, Ordering::Relaxed);
        while rx_v.try_recv().is_ok() {}
        inner.tick_count.store(90, Ordering::Relaxed);
        // 5a: 30 rapid pick-up + return_cursor_item cycles into active hotbar slot 0 within 1 tick
        //     must coalesce EntityEquipment(slot=0) instead of spraying 30 observer broadcasts.
        for _ in 0..30 {
            {
                let mut st = actor.state.write();
                st.inventory.set_slot(HOTBAR_START, None);
            }
            *actor.cursor_item.lock() = Some(ItemStack::new(264, 1, 0));
            inner.return_cursor_item(&actor);
        }
        let mut equip_spam_count = 0usize;
        while let Ok(pkt) = rx_v.try_recv() {
            if matches!(
                pkt,
                PlayClientbound::EntityEquipment {
                    entity_id,
                    slot: 0,
                    ..
                } if entity_id == actor.entity_id
            ) {
                equip_spam_count += 1;
            }
        }
        assert_eq!(
            equip_spam_count, 1,
            "30 rapid return_cursor_item hotbar updates in 1 tick must coalesce to 1 immediate EntityEquipment (got {equip_spam_count})"
        );
        // 5b: Fill inventory slots 9..45 with unstackable items (diamond helmets) and spam 40
        //     return_cursor_item overflow drops; can_player_drop_item must cap spawns to <= 16.
        {
            let mut st = actor.state.write();
            for idx in 9..45 {
                st.inventory.set_slot(idx, Some(ItemStack::new(310, 1, 0)));
            }
        }
        let dropped_before = inner.dropped_items.len();
        for _ in 0..40 {
            *actor.cursor_item.lock() = Some(ItemStack::new(310, 1, 0));
            inner.return_cursor_item(&actor);
        }
        let dropped_delta = inner.dropped_items.len() - dropped_before;
        assert!(
            (1..=16).contains(&dropped_delta),
            "40 rapid full-inventory return_cursor_item overflow drops must be bounded by drop_bucket burst <= 16 (got {dropped_delta})"
        );
    }

    #[tokio::test]
    async fn shield_and_active_item_use_synchronously_clear_anticheat_using_item() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (player, _rx) = insert_test_player(&inner, "ShieldTester", loc, GameMode::Survival);
        let uuid = player.profile.uuid;
        inner
            .anticheat
            .on_player_join(uuid, "ShieldTester", &world_name, loc, GameMode::Survival);
        inner.anticheat.set_player_protocol(uuid, 769);
        inner.anticheat.set_player_sprinting(uuid, true);

        // Helper: probes whether anticheat still considers `using_item == true` via NoSlow-SprintUse.
        let is_ac_using_item = |base_ms: &mut u64| -> bool {
            for t in 1..=60u64 {
                inner.anticheat.tick_decay(t);
            }
            inner.anticheat.reset_violations(uuid);
            let lookup =
                crate::anticheat_bridge::SingleWorldBlockLookup::new(&inner.worlds, &world_name);
            *base_ms += 250;
            for step in 0..5u64 {
                let res = inner.anticheat.check_movement_detailed(
                    uuid,
                    &world_name,
                    loc,
                    &lookup,
                    *base_ms + step * 50,
                    step + 1,
                    false,
                );
                if res
                    .violations
                    .iter()
                    .any(|v| v.check == a05777mc_anticheat::CheckType::Speed)
                {
                    *base_ms += 300;
                    return true;
                }
            }
            *base_ms += 300;
            false
        };

        let mut now_ms = inner.anticheat.elapsed_ms().saturating_add(1_000);
        let raise_shield = || {
            assert!(inner.set_player_slot(uuid, HOTBAR_START, Some(ItemStack::new(442, 1, 0))));
            crate::play::handler::handle_play_packet(
                &inner,
                &player,
                a05777mc_protocol::PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(-1, -1, -1),
                    face: -1,
                    held_item: None,
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_z: 0,
                },
            );
            assert_eq!(
                player.active_item_use.lock().as_ref().map(|u| u.kind),
                Some(ActiveItemUseKind::Shield),
                "right-clicking Shield (442) must track ActiveItemUseKind::Shield"
            );
        };

        // 1. Raising a shield sets active_item_use=Shield and anticheat using_item=true.
        raise_shield();
        assert!(
            is_ac_using_item(&mut now_ms),
            "raised Shield must set anticheat using_item=true"
        );

        // 2. clear_active_item_use clears BOTH active_item_use and anticheat using_item synchronously,
        //    EVEN when active_item_use was already None!
        let _ = inner.clear_active_item_use(&player);
        assert!(player.active_item_use.lock().is_none());
        assert!(
            !is_ac_using_item(&mut now_ms),
            "clear_active_item_use must clear anticheat using_item"
        );

        let _ = inner.anticheat.set_using_item(uuid, true, now_ms);
        assert!(player.active_item_use.lock().is_none());
        assert!(is_ac_using_item(&mut now_ms));
        let _ = inner.clear_active_item_use(&player);
        assert!(
            !is_ac_using_item(&mut now_ms),
            "clear_active_item_use must clear anticheat using_item even if active_item_use was None"
        );

        // 3. set_player_slot on held hotbar slot (even same item!) & offhand slot 45 clear using_item.
        raise_shield();
        assert!(inner.set_player_slot(uuid, HOTBAR_START, Some(ItemStack::new(442, 1, 0))));
        assert!(player.active_item_use.lock().is_none());
        assert!(
            !is_ac_using_item(&mut now_ms),
            "set_player_slot on held slot must synchronously clear using_item"
        );

        raise_shield();
        assert!(!inner.set_player_slot(uuid, 45, None));
        assert!(player.active_item_use.lock().is_none());
        assert!(
            !is_ac_using_item(&mut now_ms),
            "set_player_slot on offhand slot 45 must synchronously clear using_item"
        );

        // 4. clear_inventory clears both active_item_use and anticheat using_item.
        raise_shield();
        inner.clear_inventory(uuid);
        assert!(player.active_item_use.lock().is_none());
        assert!(
            !is_ac_using_item(&mut now_ms),
            "clear_inventory must synchronously clear using_item"
        );

        // 5. set_gamemode(Spectator) and set_gamemode(Creative) clear both.
        raise_shield();
        inner.set_gamemode(uuid, GameMode::Creative).unwrap();
        assert!(player.active_item_use.lock().is_none());
        inner.set_gamemode(uuid, GameMode::Survival).unwrap();
        assert!(
            !is_ac_using_item(&mut now_ms),
            "set_gamemode(Creative) must synchronously clear using_item"
        );

        raise_shield();
        inner.set_gamemode(uuid, GameMode::Spectator).unwrap();
        assert!(player.active_item_use.lock().is_none());
        inner.set_gamemode(uuid, GameMode::Survival).unwrap();
        assert!(
            !is_ac_using_item(&mut now_ms),
            "set_gamemode(Spectator) must synchronously clear using_item"
        );

        // 6. apply_player_skin_change clears both active_item_use and anticheat using_item.
        raise_shield();
        assert!(inner.apply_player_skin_change(uuid, None));
        assert!(player.active_item_use.lock().is_none());
        assert!(
            !is_ac_using_item(&mut now_ms),
            "apply_player_skin_change must synchronously clear using_item"
        );

        // 7. ClickWindow modifying held hotbar slot clears both active_item_use and using_item.
        raise_shield();
        crate::play::handler::handle_play_packet(
            &inner,
            &player,
            a05777mc_protocol::PlayServerbound::ClickWindow {
                window_id: 0,
                slot: HOTBAR_START as i16,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: None,
            },
        );
        assert!(player.active_item_use.lock().is_none());
        assert!(
            !is_ac_using_item(&mut now_ms),
            "ClickWindow modifying held slot must synchronously clear using_item"
        );
    }

    #[tokio::test]
    async fn has_nearby_push_entity_detects_players_npcs_and_mobs() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let p_loc = Location::new(10.5, 4.0, 10.5, 0.0, 0.0, true);
        let (p1, _rx1) = insert_test_player(&inner, "PusherOne", p_loc, GameMode::Survival);

        // Alone -> false
        assert!(!inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));

        // Another Survival player within 1.85 horiz & 1.95 vert -> true
        let (p2, _rx2) = insert_test_player(
            &inner,
            "PusherTwo",
            Location::new(11.4, 5.5, 10.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        assert!(inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
        // Still detected at 1.65 horizontal blocks (<= 1.85 widened PvP/cramming radius)
        let loc_165 = Location::new(12.15, 4.0, 10.5, 0.0, 0.0, true);
        p2.state.write().location = loc_165;
        p2.update_last_fixed_pos(loc_165);
        assert!(inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
        // Beyond 1.85 horizontal blocks -> false
        let loc_far = Location::new(12.5, 4.0, 10.5, 0.0, 0.0, true);
        p2.state.write().location = loc_far;
        p2.update_last_fixed_pos(loc_far);
        assert!(!inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
        let loc_near = Location::new(11.4, 5.5, 10.5, 0.0, 0.0, true);
        p2.state.write().location = loc_near;
        p2.update_last_fixed_pos(loc_near);

        // Spectator or hidden or dead -> false
        p2.state.write().gamemode = GameMode::Spectator;
        p2.is_spectator.store(true, Ordering::Release);
        assert!(!inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
        p2.state.write().gamemode = GameMode::Survival;
        p2.is_spectator.store(false, Ordering::Release);
        inner.hidden_players.insert((p1.profile.uuid, p2.profile.uuid));
        assert!(!inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
        inner.hidden_players.remove(&(p1.profile.uuid, p2.profile.uuid));
        p2.is_dead.store(true, Ordering::Release);
        assert!(!inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));

        // Nearby NPC in same world -> true; despawned -> false
        let npc_eid = inner.spawn_npc(NpcSpec {
            id: "push_npc".to_string(),
            name: "NPC".to_string(),
            world: world_name.clone(),
            location: Location::new(10.5, 4.0, 11.4, 0.0, 0.0, true),
            skin_value: None,
            skin_signature: None,
            hologram_lines: vec![],
            look_at_players: false,
        });
        assert!(inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
        inner.despawn_npc(npc_eid);
        assert!(!inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));

        // Nearby mob in same world -> true
        let mob_eid = inner.spawn_mob(&world_name, 120, Location::new(10.5, 4.0, 9.6, 0.0, 0.0, true), None);
        assert!(inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
        inner.despawn_entity(&world_name, mob_eid);
        assert!(!inner.has_nearby_push_entity(&world_name, p1.profile.uuid, p_loc));
    }

    #[test]
    fn npc_3d_track_radius_hysteresis_and_waiting_lobby_cutoff() {
        let origin = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);

        // Exact enter radius (48.0) and hysteresis band (48.0..=56.0)
        let at_48 = Location::new(48.5, 65.0, 0.5, 0.0, 0.0, true);
        assert!(npc_within_track_radius(origin, at_48, false));
        assert!(npc_within_track_radius(origin, at_48, true));

        let at_48_1 = Location::new(48.6, 65.0, 0.5, 0.0, 0.0, true);
        assert!(!npc_within_track_radius(origin, at_48_1, false));
        assert!(npc_within_track_radius(origin, at_48_1, true));

        let at_56 = Location::new(56.5, 65.0, 0.5, 0.0, 0.0, true);
        assert!(!npc_within_track_radius(origin, at_56, false));
        assert!(npc_within_track_radius(origin, at_56, true));

        let at_56_1 = Location::new(56.6, 65.0, 0.5, 0.0, 0.0, true);
        assert!(!npc_within_track_radius(origin, at_56_1, false));
        assert!(!npc_within_track_radius(origin, at_56_1, true));

        // 3D vertical waiting lobby cutoff: waiting_lobby (0.5, 116.0, 0.5) to BedWars NPCs (y=65)
        let waiting_lobby = Location::new(0.5, 116.0, 0.5, 0.0, 0.0, true);
        let vertical_71 = Location::new(50.5, 65.0, 0.5, 0.0, 0.0, true); // sqrt(50^2 + 51^2) = 71.4
        let sunspire_red_shop = Location::new(-24.5, 65.0, -67.5, 68.2, 0.0, true); // 88.6 blocks
        assert!(!npc_within_track_radius(waiting_lobby, vertical_71, false));
        assert!(!npc_within_track_radius(
            waiting_lobby,
            sunspire_red_shop,
            false
        ));
        // Even straight underneath at dy = 51 blocks (> 48.0 enter) is rejected!
        let directly_below = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        assert!(!npc_within_track_radius(
            waiting_lobby,
            directly_below,
            false
        ));
    }

    #[test]
    fn legacy_npc_skin_view_frustum_and_occlusion_checks() {
        // 1. All 7 bw_lobby NPCs (0 deg .. 42.3 deg from spawn yaw=180) pass immediately!
        let lobby_spawn = Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true);
        let lobby_npcs = [
            Location::new(0.5, 65.0, -5.5, 0.0, 0.0, true),    // bw_rush (0 deg)
            Location::new(-1.5, 66.0, -13.5, -8.0, 0.0, true), // bw_quads
            Location::new(2.5, 66.0, -13.5, 8.0, 0.0, true),   // bw_quick_join
            Location::new(-5.5, 66.0, -12.5, -23.0, 0.0, true),
            Location::new(6.5, 66.0, -12.5, 23.0, 0.0, true),
            Location::new(-9.5, 66.0, -10.5, -42.0, 0.0, true), // bw_solo (~42.3 deg)
            Location::new(10.5, 66.0, -10.5, 42.0, 0.0, true),  // bw_shop (~42.3 deg)
        ];
        for npc_loc in lobby_npcs {
            assert!(
                is_npc_in_legacy_skin_view(lobby_spawn, npc_loc, None),
                "expected bw_lobby NPC at {npc_loc:?} to be immediately sighted from lobby spawn"
            );
        }

        // 2. BedWars Sunspire team.spawn -> shop_npc / upgrade_npc sit 101.3 deg behind camera -> false!
        let red_spawn = Location::new(-29.5, 65.0, -66.5, 0.0, 0.0, true);
        let red_shop = Location::new(-24.5, 65.0, -67.5, 68.2, 0.0, true);
        let red_upgrade = Location::new(-34.5, 65.0, -67.5, -68.2, 0.0, true);
        assert!(!is_npc_in_legacy_skin_view(red_spawn, red_shop, None));
        assert!(!is_npc_in_legacy_skin_view(red_spawn, red_upgrade, None));

        // Looking straight at red_shop (dx=+5, dz=-1 -> yaw = atan2(-5, -1) ≈ -101.3 deg) -> true!
        let facing_shop = Location::new(-29.5, 65.0, -66.5, -101.3, 0.0, true);
        assert!(is_npc_in_legacy_skin_view(facing_shop, red_shop, None));
        assert!(!is_npc_in_legacy_skin_view(facing_shop, red_upgrade, None));

        // Looking straight down while speedbridging -> false!
        let bridging_down = Location::new(-29.5, 65.0, -66.5, -101.3, 78.0, true);
        assert!(!is_npc_in_legacy_skin_view(bridging_down, red_shop, None));

        // Beyond 32.0 blocks even when facing directly -> false!
        let far_npc = Location::new(0.5, 65.0, 35.5, 0.0, 0.0, true);
        assert!(!is_npc_in_legacy_skin_view(
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            far_npc,
            None
        ));

        // Point-blank (<= 2.5 blocks) passes even when facing away (covers co-located spawn/tests)
        let close_behind = Location::new(0.5, 65.0, -1.5, 0.0, 0.0, true);
        assert!(is_npc_in_legacy_skin_view(
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            close_behind,
            None
        ));

        // 3. Opaque stone wall occlusion vs transparent glass / half-wall
        let world = World::new(
            "los_test_world",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let _ = world.get_block(BlockPos::new(0, 65, 0));
        let viewer = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true); // looking +Z
        let npc = Location::new(0.5, 65.0, 6.5, 180.0, 0.0, true);
        assert!(is_npc_in_legacy_skin_view(viewer, npc, Some(&world)));

        // Solid 2-block-tall stone wall at z = 3 blocks BOTH body (y+1.0) and head (y+1.6) rays!
        world.set_block(
            BlockPos::new(0, 66, 3),
            BlockState::new(a05777mc_world::block::STONE, 0),
        );
        world.set_block(
            BlockPos::new(0, 67, 3),
            BlockState::new(a05777mc_world::block::STONE, 0),
        );
        assert!(
            !is_npc_in_legacy_skin_view(viewer, npc, Some(&world)),
            "solid stone wall occluding both body and head must suppress premature RemovePlayer"
        );

        // Replacing wall with transparent GLASS restores line of sight
        world.set_block(
            BlockPos::new(0, 66, 3),
            BlockState::new(a05777mc_world::block::GLASS, 0),
        );
        world.set_block(
            BlockPos::new(0, 67, 3),
            BlockState::new(a05777mc_world::block::GLASS, 0),
        );
        assert!(is_npc_in_legacy_skin_view(viewer, npc, Some(&world)));
    }

    #[tokio::test]
    async fn legacy_npc_tab_removal_waits_for_sighting_and_3d_tracking_hysteresis() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();

        // Place legacy 1.8.9 player in vertical waiting_lobby (y=116) with chunk (0, 0) loaded
        let waiting_loc = Location::new(0.5, 116.0, 0.5, 0.0, 0.0, true);
        let (p1, mut rx1) = insert_test_player(&inner, "Sight189", waiting_loc, GameMode::Survival);
        p1.state
            .write()
            .loaded_chunks
            .insert(ChunkPos::new(0, 0));
        p1.state
            .write()
            .loaded_chunks
            .insert(ChunkPos::new(3, 0));
        p1.state
            .write()
            .loaded_chunks
            .insert(ChunkPos::new(4, 0));

        // Spawn NPC directly below in the SAME loaded chunk at y=65 (dy=51 > 48.0 enter radius)
        let npc_loc = Location::new(5.5, 65.0, -0.5, 68.2, 0.0, true);
        let npc_id = inner.spawn_npc(NpcSpec::new("bw_shop", "Shop", world_name.clone(), npc_loc));
        let npc_uuid = inner.npcs.get(&npc_id).unwrap().profile.uuid;
        assert!(
            !p1.tracked_npcs.lock().contains_key(&npc_id),
            "NPC 51+ blocks vertically below waiting_lobby must NOT spawn prematurely"
        );
        assert_eq!(inner.pending_npc_tab_removal_count.load(Ordering::Acquire), 0);
        while rx1.try_recv().is_ok() {}

        // Same-chunk vertical teleport down to team spawn at (0.5, 65.0, 0.5, yaw=0.0 facing +Z),
        // leaving NPC at (5.5, 65.0, -0.5) 101.3 deg behind the player's camera!
        let team_spawn = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        inner.teleport_player(p1.profile.uuid, team_spawn).unwrap();
        assert!(
            p1.tracked_npcs.lock().contains_key(&npc_id),
            "same-chunk teleport into <= 48 blocks must immediately track NPC"
        );
        assert_eq!(inner.pending_npc_tab_removal_count.load(Ordering::Acquire), 1);

        let mut saw_add = false;
        let mut saw_spawn = false;
        while let Ok(pkt) = rx1.try_recv() {
            match pkt {
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
                    if entries.iter().any(|e| e.profile.uuid == npc_uuid) =>
                {
                    saw_add = true;
                }
                PlayClientbound::SpawnPlayer { entity_id, .. } if entity_id == npc_id => {
                    saw_spawn = true;
                }
                _ => {}
            }
        }
        assert!(saw_add && saw_spawn, "expected AddPlayer + SpawnPlayer after teleport");

        // Flush ticks 1..=200 while player has NOT turned around -> ZERO RemovePlayer!
        for tick in 1..=200 {
            flush_pending_npc_tab_removals(&inner, tick);
        }
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids)) = pkt {
                assert!(
                    !uuids.contains(&npc_uuid),
                    "RemovePlayer must stay held while NPC is behind 1.8.9 camera"
                );
            }
        }
        assert_eq!(inner.pending_npc_tab_removal_count.load(Ordering::Acquire), 1);

        // Player turns to face the NPC (dx=+5, dz=-1 -> yaw=-101.3) at sighting_tick = 250!
        let sighting_tick = 250u64;
        p1.state.write().location.yaw = -101.3;
        flush_pending_npc_tab_removals(&inner, sighting_tick);

        // Ticks 251..=269 must still NOT fire RemovePlayer
        for tick in (sighting_tick + 1)..(sighting_tick + NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS) {
            flush_pending_npc_tab_removals(&inner, tick);
        }
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids)) = pkt {
                assert!(
                    !uuids.contains(&npc_uuid),
                    "RemovePlayer must not fire before sighting_tick + 20"
                );
            }
        }

        // At exactly sighting_tick + 20 (= 270): RemovePlayer fires cleanly!
        flush_pending_npc_tab_removals(
            &inner,
            sighting_tick + NPC_LEGACY_TAB_CLEANUP_DELAY_TICKS,
        );
        let mut saw_remove = false;
        while let Ok(pkt) = rx1.try_recv() {
            if let PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids)) = pkt {
                if uuids.contains(&npc_uuid) {
                    saw_remove = true;
                }
            }
        }
        assert!(
            saw_remove,
            "expected RemovePlayer at exact sighting_tick + 20"
        );
        assert_eq!(inner.pending_npc_tab_removal_count.load(Ordering::Acquire), 0);

        // Verify sync_viewer_npcs 48/56 hysteresis:
        // Move to 52 blocks away (between 48 and 56) -> stays tracked!
        p1.state.write().location = Location::new(57.5, 65.0, -0.5, 0.0, 0.0, true);
        inner.sync_viewer_npcs(&p1);
        assert!(
            p1.tracked_npcs.lock().contains_key(&npc_id),
            "NPC at 52 blocks (<= 56 keep radius) must remain tracked"
        );

        // Move to 57 blocks away (> 56 keep radius) -> despawned!
        p1.state.write().location = Location::new(62.5, 65.0, -0.5, 0.0, 0.0, true);
        inner.sync_viewer_npcs(&p1);
        assert!(
            !p1.tracked_npcs.lock().contains_key(&npc_id),
            "NPC at 57 blocks (> 56 keep radius) must be despawned"
        );

        // Move back to 50 blocks (> 48 enter radius) -> NOT yet re-tracked!
        p1.state.write().location = Location::new(55.5, 65.0, -0.5, 0.0, 0.0, true);
        inner.sync_viewer_npcs(&p1);
        assert!(
            !p1.tracked_npcs.lock().contains_key(&npc_id),
            "NPC at 50 blocks (> 48 enter radius) must not re-enter yet"
        );

        // Move to 45 blocks (<= 48 enter radius) -> cleanly re-tracked with fresh AddPlayer+SpawnPlayer!
        while rx1.try_recv().is_ok() {}
        p1.state.write().location = Location::new(50.5, 65.0, -0.5, 0.0, 0.0, true);
        inner.sync_viewer_npcs(&p1);
        assert!(
            p1.tracked_npcs.lock().contains_key(&npc_id),
            "NPC at 45 blocks (<= 48 enter radius) must re-spawn cleanly"
        );
        let mut saw_readd = false;
        let mut saw_respawn = false;
        while let Ok(pkt) = rx1.try_recv() {
            match pkt {
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
                    if entries.iter().any(|e| e.profile.uuid == npc_uuid) =>
                {
                    saw_readd = true;
                }
                PlayClientbound::SpawnPlayer { entity_id, .. } if entity_id == npc_id => {
                    saw_respawn = true;
                }
                _ => {}
            }
        }
        assert!(saw_readd && saw_respawn, "expected fresh AddPlayer + SpawnPlayer on re-entry");
    }

    #[tokio::test]
    async fn legacy_same_dim_cross_world_transfer_bounces_respawn_and_resyncs_full_state() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.world.view_distance = 2;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        inner.worlds.register_world(
            "arena_overworld",
            Arc::new(World::new(
                "arena_overworld",
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Overworld,
            )),
        );
        let start = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        let (p189, mut rx189) = insert_test_player(&inner, "Legacy189", start, GameMode::Survival);

        // Configure non-default inventory, held slot, XP, health, and active potion effect
        assert!(inner.set_player_slot(p189.profile.uuid, 38, Some(ItemStack::new(276, 1, 0))));
        {
            let mut st = p189.state.write();
            st.inventory.set_held_slot(2);
            st.xp_bar = 0.5;
            st.xp_level = 7;
            st.total_xp = 100;
        }
        inner.set_health(p189.profile.uuid, 16.0, 18);
        inner.add_potion_effect(p189.profile.uuid, 1, 0, 200);
        while rx189.try_recv().is_ok() {}

        // 1. Distinct-world Overworld -> Overworld transfer on 1.8.9 (< 735):
        //    MUST bounce Respawn(Nether) -> Respawn(Overworld), skip 0x21(mask=0) unloads,
        //    and resend EVERY wiped EntityPlayerSP state packet AFTER the second Respawn!
        assert!(inner.transfer_player_world(p189.profile.uuid, "arena_overworld", start));
        let mut pkts = Vec::new();
        while let Ok(pkt) = rx189.try_recv() {
            pkts.push(pkt);
        }
        let respawns: Vec<Dimension> = pkts
            .iter()
            .filter_map(|p| match p {
                PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
                _ => None,
            })
            .collect();
        assert_eq!(
            respawns,
            vec![Dimension::Nether, Dimension::Overworld],
            "1.8.9 distinct-world same-dimension transfer must bounce Nether -> Overworld"
        );
        assert!(
            !pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::ChunkData {
                    ground_up_continuous: true,
                    primary_bit_mask: 0,
                    ..
                }
            )),
            "client_clears_world == true must skip redundant 0x21(mask=0) unloads"
        );
        let second_respawn_idx = pkts
            .iter()
            .rposition(|p| matches!(p, PlayClientbound::Respawn { .. }))
            .expect("second respawn");
        let after = &pkts[(second_respawn_idx + 1)..];
        assert!(after.iter().any(|p| matches!(p, PlayClientbound::ServerDifficulty { .. })));
        assert!(after.iter().any(|p| matches!(p, PlayClientbound::SpawnPosition { .. })));
        assert!(after.iter().any(|p| matches!(p, PlayClientbound::PlayerAbilities(_))));
        assert!(after.iter().any(|p| matches!(
            p,
            PlayClientbound::UpdateHealth { health, food: 18, .. } if (*health - 16.0).abs() < 1e-4
        )));
        assert!(after.iter().any(|p| matches!(
            p,
            PlayClientbound::SetExperience { experience_bar, level: 7, total_experience: 100 }
                if (*experience_bar - 0.5).abs() < 1e-4
        )));
        assert!(after.iter().any(|p| matches!(p, PlayClientbound::HeldItemChange { slot: 2 })));
        assert!(after.iter().any(|p| matches!(p, PlayClientbound::TimeUpdate { .. })));
        assert!(after.iter().any(|p| matches!(
            p,
            PlayClientbound::WindowItems { window_id: 0, slots }
                if slots.get(38).and_then(|s| s.as_ref()).is_some_and(|i| i.item_id == 276)
        )));
        assert!(after.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEffect { entity_id, effect_id: 1, .. } if *entity_id == p189.entity_id
        )));
        assert!(after.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityMetadata { entity_id, .. } if *entity_id == p189.entity_id
        )));
        assert!(after.iter().any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })));

        // 2. Same-world transfer (`arena_overworld` -> `arena_overworld`, force_respawn = false)
        //    must NOT emit a cross-dimension Respawn bounce!
        assert!(inner.transfer_player_world(p189.profile.uuid, "arena_overworld", start));
        let mut same_world_respawns = 0usize;
        while let Ok(pkt) = rx189.try_recv() {
            if matches!(pkt, PlayClientbound::Respawn { .. }) {
                same_world_respawns += 1;
            }
        }
        assert_eq!(
            same_world_respawns, 0,
            "same-world transfer with force_respawn=false must not emit Respawn"
        );

        // 3. Modern >= 735 (26.4.1 / protocol 776) distinct-world same-dimension transfer must NOT
        //    emit the legacy double-Respawn bounce!
        let modern_profile = GameProfile::offline("Modern2641");
        let modern_eid = inner.entity_ids.allocate();
        let addr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
        let mut modern_state = PlayerState::new(
            modern_eid,
            modern_profile.clone(),
            start,
            GameMode::Survival,
            addr,
        );
        modern_state.view_distance = 2;
        let (modern_player, modern_rx_raw) = ConnectedPlayer::new(
            modern_eid,
            modern_profile.clone(),
            776,
            "26.4.1".to_string(),
            inner.default_world_name.clone(),
            modern_state,
        );
        let modern_arc = Arc::new(modern_player);
        inner.register_online_player(Arc::clone(&modern_arc), "modern2641".to_string());
        let mut modern_rx = TestPacketReceiver::new(modern_rx_raw, 776, -1);

        assert!(inner.transfer_player_world(modern_arc.profile.uuid, "arena_overworld", start));
        let mut modern_respawns = 0usize;
        while let Ok(pkt) = modern_rx.try_recv() {
            if matches!(pkt, PlayClientbound::Respawn { .. }) {
                modern_respawns += 1;
            }
        }
        assert_eq!(
            modern_respawns, 0,
            "protocol >= 735 same-dimension transfer must keep non-Respawn path"
        );
    }

    #[tokio::test]
    async fn close_window_zero_avoids_spurious_packet_and_closes_active_container() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        let (player, mut rx) = insert_test_player(&inner, "CloseWinUser", loc, GameMode::Survival);
        let uuid = player.profile.uuid;
        while rx.try_recv().is_ok() {}

        // 1. open_window_id == 0 and no cursor item -> close_window(uuid, 0) emits 0 CloseWindow packets.
        assert_eq!(player.open_window_id.load(Ordering::Acquire), 0);
        assert!(player.cursor_item.lock().is_none());
        inner.close_window(uuid, 0);
        let mut close_pkts = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            if let PlayClientbound::CloseWindow { window_id } = pkt {
                close_pkts.push(window_id);
            }
        }
        assert!(
            close_pkts.is_empty(),
            "close_window(uuid, 0) with open_window_id == 0 and no cursor must emit 0 CloseWindow packets, got {close_pkts:?}"
        );

        // 2. open_window_id == 5 -> close_window(uuid, 0) emits CloseWindow { window_id: 5 } and resets open_window_id to 0.
        player.open_window_id.store(5, Ordering::Release);
        inner.close_window(uuid, 0);
        assert_eq!(player.open_window_id.load(Ordering::Acquire), 0);
        while let Ok(pkt) = rx.try_recv() {
            if let PlayClientbound::CloseWindow { window_id } = pkt {
                close_pkts.push(window_id);
            }
        }
        assert_eq!(
            close_pkts,
            vec![5],
            "close_window(uuid, 0) with open_window_id == 5 must close window_id 5"
        );
        close_pkts.clear();

        // 3. open_window_id == 0 with a cursor item -> returns cursor item and emits CloseWindow { window_id: 0 }.
        *player.cursor_item.lock() = Some(ItemStack::new(1, 1, 0));
        inner.close_window(uuid, 0);
        assert!(player.cursor_item.lock().is_none());
        while let Ok(pkt) = rx.try_recv() {
            if let PlayClientbound::CloseWindow { window_id } = pkt {
                close_pkts.push(window_id);
            }
        }
        assert_eq!(
            close_pkts,
            vec![0],
            "close_window(uuid, 0) with cursor item must emit CloseWindow {{ window_id: 0 }}"
        );
        close_pkts.clear();

        // 4. Explicit non-zero window_id preserves existing CloseWindow { window_id } behavior.
        player.open_window_id.store(7, Ordering::Release);
        inner.close_window(uuid, 7);
        assert_eq!(player.open_window_id.load(Ordering::Acquire), 0);
        while let Ok(pkt) = rx.try_recv() {
            if let PlayClientbound::CloseWindow { window_id } = pkt {
                close_pkts.push(window_id);
            }
        }
        assert_eq!(close_pkts, vec![7]);
    }

    #[tokio::test]
    async fn send_title_zero_none_emits_title_reset() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let loc = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true);
        let (player, mut rx) = insert_test_player(&inner, "TitleResetUser", loc, GameMode::Survival);
        let uuid = player.profile.uuid;
        while rx.try_recv().is_ok() {}

        inner.send_title(uuid, None, None, 0, 0, 0).unwrap();
        let mut pkts = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            pkts.push(pkt);
        }
        assert_eq!(
            pkts.len(),
            1,
            "send_title(uuid, None, None, 0, 0, 0) must emit exactly 1 packet, got {pkts:?}"
        );
        assert!(
            matches!(pkts[0], PlayClientbound::Title(TitleAction::Reset)),
            "expected PlayClientbound::Title(TitleAction::Reset), got {:?}",
            pkts[0]
        );
    }

    #[tokio::test]
    async fn teleport_player_sends_entity_teleport_only_to_kept_trackers() {
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let origin = Location::new(0.5, 65.0, 0.5, 10.0, 5.0, true);
        let dest = Location::new(160.5, 65.0, 0.5, 90.0, -15.0, true);
        let origin_chunk = origin.chunk_pos();
        let dest_chunk = dest.chunk_pos();
        let far_chunk = ChunkPos::new(30, 30);

        let (mover, _rx_mover) = insert_test_player(&inner, "TpMover", origin, GameMode::Survival);
        let (kept_viewer, mut rx_kept) =
            insert_test_player(&inner, "TpKept", origin, GameMode::Survival);
        let (new_viewer, mut rx_new) =
            insert_test_player(&inner, "TpNew", dest, GameMode::Survival);
        let (lost_viewer, mut rx_lost) =
            insert_test_player(&inner, "TpLost", origin, GameMode::Survival);
        let (far_viewer, mut rx_far) = insert_test_player(
            &inner,
            "TpFar",
            Location::new(480.5, 65.0, 480.5, 0.0, 0.0, true),
            GameMode::Survival,
        );

        // Configure exact loaded_chunks for each viewer role:
        // - kept_viewer: tracks origin AND dest -> stays tracked (VisAction::KeepTracked)
        // - new_viewer: tracks ONLY dest -> newly spawned (VisAction::Spawn)
        // - lost_viewer: tracks ONLY origin -> despawned (VisAction::Despawn)
        // - far_viewer: tracks ONLY far_chunk -> untracked before & after (VisAction::KeepUntracked)
        {
            let mut st = kept_viewer.state.write();
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(origin_chunk);
            st.loaded_chunks.insert(dest_chunk);
        }
        {
            let mut st = new_viewer.state.write();
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(dest_chunk);
        }
        {
            let mut st = lost_viewer.state.write();
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(origin_chunk);
        }
        {
            let mut st = far_viewer.state.write();
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(far_chunk);
        }

        // Sync initial pre-teleport visibility and drain setup packets.
        inner.sync_player_visibility_for_target(&mover);
        assert!(kept_viewer.is_tracking_player(mover.profile.uuid));
        assert!(lost_viewer.is_tracking_player(mover.profile.uuid));
        assert!(!new_viewer.is_tracking_player(mover.profile.uuid));
        assert!(!far_viewer.is_tracking_player(mover.profile.uuid));
        while rx_kept.try_recv().is_ok() {}
        while rx_new.try_recv().is_ok() {}
        while rx_lost.try_recv().is_ok() {}
        while rx_far.try_recv().is_ok() {}

        inner.teleport_player(mover.profile.uuid, dest).unwrap();

        let (dest_fx, dest_fy, dest_fz) = dest.fixed_point_xyz();
        let dest_yaw_b = dest.yaw_byte();
        let dest_pitch_b = dest.pitch_byte();

        // 1. Already-tracking viewer receives 1 EntityTeleport + 1 EntityHeadLook (no Spawn/Destroy).
        let mut kept_pkts = Vec::new();
        while let Ok(pkt) = rx_kept.try_recv() {
            kept_pkts.push(pkt);
        }
        let kept_tp_count = kept_pkts
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    PlayClientbound::EntityTeleport {
                        entity_id,
                        x,
                        y,
                        z,
                        yaw,
                        pitch,
                        on_ground,
                    } if *entity_id == mover.entity_id
                        && *x == dest_fx
                        && *y == dest_fy
                        && *z == dest_fz
                        && *yaw == dest_yaw_b
                        && *pitch == dest_pitch_b
                        && *on_ground == dest.on_ground
                )
            })
            .count();
        let kept_head_count = kept_pkts
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    PlayClientbound::EntityHeadLook {
                        entity_id,
                        head_yaw,
                    } if *entity_id == mover.entity_id && *head_yaw == dest_yaw_b
                )
            })
            .count();
        assert_eq!(
            kept_tp_count, 1,
            "already-tracking viewer must receive exactly 1 EntityTeleport, got {kept_pkts:?}"
        );
        assert_eq!(
            kept_head_count, 1,
            "already-tracking viewer must receive exactly 1 EntityHeadLook, got {kept_pkts:?}"
        );
        assert!(
            !kept_pkts
                .iter()
                .any(|p| matches!(p, PlayClientbound::SpawnPlayer { .. } | PlayClientbound::DestroyEntities { .. })),
            "already-tracking viewer must not receive SpawnPlayer or DestroyEntities, got {kept_pkts:?}"
        );

        // 2. Newly-tracking viewer receives SpawnPlayer + 1 EntityHeadLook and ZERO EntityTeleport.
        let mut new_pkts = Vec::new();
        while let Ok(pkt) = rx_new.try_recv() {
            new_pkts.push(pkt);
        }
        let new_spawn_count = new_pkts
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    PlayClientbound::SpawnPlayer {
                        entity_id,
                        x,
                        y,
                        z,
                        yaw,
                        pitch,
                        ..
                    } if *entity_id == mover.entity_id
                        && *x == dest_fx
                        && *y == dest_fy
                        && *z == dest_fz
                        && *yaw == dest_yaw_b
                        && *pitch == dest_pitch_b
                )
            })
            .count();
        let new_tp_count = new_pkts
            .iter()
            .filter(|p| matches!(p, PlayClientbound::EntityTeleport { .. }))
            .count();
        let new_head_count = new_pkts
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    PlayClientbound::EntityHeadLook {
                        entity_id,
                        head_yaw,
                    } if *entity_id == mover.entity_id && *head_yaw == dest_yaw_b
                )
            })
            .count();
        assert_eq!(
            new_spawn_count, 1,
            "newly-tracking viewer must receive SpawnPlayer at destination, got {new_pkts:?}"
        );
        assert_eq!(
            new_tp_count, 0,
            "newly-tracking viewer must NOT receive duplicate EntityTeleport after SpawnPlayer, got {new_pkts:?}"
        );
        assert_eq!(
            new_head_count, 1,
            "newly-tracking viewer must receive exactly 1 EntityHeadLook (no duplicate), got {new_pkts:?}"
        );

        // 3. Viewer who lost visibility receives DestroyEntities and ZERO EntityTeleport/EntityHeadLook.
        let mut lost_pkts = Vec::new();
        while let Ok(pkt) = rx_lost.try_recv() {
            lost_pkts.push(pkt);
        }
        assert!(
            lost_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&mover.entity_id)
            )),
            "viewer who lost visibility must receive DestroyEntities, got {lost_pkts:?}"
        );
        assert!(
            !lost_pkts.iter().any(|p| matches!(
                p,
                PlayClientbound::EntityTeleport { .. } | PlayClientbound::EntityHeadLook { .. }
            )),
            "viewer who lost visibility must NOT receive EntityTeleport/EntityHeadLook, got {lost_pkts:?}"
        );

        // 4. Out-of-range viewer receives zero packets.
        let mut far_pkts = Vec::new();
        while let Ok(pkt) = rx_far.try_recv() {
            far_pkts.push(pkt);
        }
        assert!(
            far_pkts.is_empty(),
            "out-of-range viewer must receive zero packets on teleport, got {far_pkts:?}"
        );

        // 5. Verify send_player_spawn_and_equipment_packets marks force_teleport when state.location
        //    is ahead of last_synced_move (even before movement_dirty flips) to prevent TOCTOU double-apply.
        let moved_loc = Location::new(dest.x + 0.5, dest.y, dest.z, dest.yaw, dest.pitch, true);
        mover.state.write().location = moved_loc;
        mover.movement_dirty.store(false, Ordering::Release);
        mover.last_synced_move.lock().force_teleport = false;
        inner.send_player_spawn_and_equipment(&far_viewer, &mover);
        assert!(
            mover.last_synced_move.lock().force_teleport,
            "spawn snapshot ahead of last_synced_move must arm force_teleport to prevent double relative-move delta"
        );
    }

    #[tokio::test]
    async fn wave4_enemy_health_and_equipment_spoofing() {
        use crate::network::connection::maybe_spoof_enemy_metadata_packet;
        use a05777mc_nbt::{NbtCompound, NbtTag};
        use a05777mc_protocol::MetadataValue;

        // 1. Direct `spoof_enemy_equipment_slot` matrix checks.
        assert_eq!(spoof_enemy_equipment_slot(&None), None);

        let mut sword = ItemStack::new(276, 1, 42)
            .with_display("§cGod Sword", ["§7Sharpness V", "§7Knockback II"])
            .with_enchants(&[(16, 5), (19, 2)])
            .with_unbreakable(true);
        sword.edit_nbt(|root| {
            root.insert("RepairCost", NbtTag::Int(7));
            root.insert("StoredEnchantments", NbtTag::List(vec![]));
            root.insert("AttributeModifiers", NbtTag::List(vec![]));
        });
        let spoofed_sword = spoof_enemy_equipment_slot(&Some(sword.clone()))
            .expect("spoofed sword must remain Some");
        assert_eq!(spoofed_sword.item_id, 276);
        assert_eq!(spoofed_sword.count, 1);
        assert_eq!(spoofed_sword.damage, 0, "damageable sword durability must zero");
        assert_eq!(
            spoofed_sword.enchants(),
            vec![(34, 1)],
            "enchanted enemy weapon must carry dummy Unbreaking I glint"
        );
        assert_eq!(spoofed_sword.display_name(), None);
        assert!(spoofed_sword.lore().is_empty());
        assert!(!spoofed_sword.is_unbreakable());
        let sword_nbt = spoofed_sword.nbt_compound().expect("glint NBT");
        assert!(!sword_nbt.contains_key("RepairCost"));
        assert!(!sword_nbt.contains_key("StoredEnchantments"));
        assert!(!sword_nbt.contains_key("AttributeModifiers"));
        assert!(!sword_nbt.contains_key("display"));

        // Dyed team leather helmet with enchant + display name -> preserve display.color + glint.
        let leather_helm = ItemStack::new(298, 1, 15)
            .with_display_name("§cRed Team Helmet")
            .with_leather_color(0xE53935)
            .with_enchants(&[(0, 4)]);
        let spoofed_helm = spoof_enemy_equipment_slot(&Some(leather_helm.clone()))
            .expect("spoofed leather helm");
        assert_eq!(spoofed_helm.damage, 0);
        assert_eq!(spoofed_helm.count, 1);
        assert_eq!(
            spoofed_helm.leather_color(),
            Some(0xE53935),
            "BedWars dyed leather display.color must be strictly preserved"
        );
        assert_eq!(spoofed_helm.display_name(), None);
        assert_eq!(spoofed_helm.enchants(), vec![(34, 1)]);

        // Unenchanted sword with ONLY display.Name + Unbreakable -> empty root collapses to None.
        let plain_named_sword = ItemStack::new(267, 1, 10)
            .with_display_name("§ePlain")
            .with_unbreakable(true);
        let spoofed_plain = spoof_enemy_equipment_slot(&Some(plain_named_sword)).unwrap();
        assert_eq!(spoofed_plain.damage, 0);
        assert_eq!(spoofed_plain.nbt_bytes, None);

        // Non-damageable wool (35, damage=14 red), enchanted gapple (322, damage=1), and skull (397, damage=3).
        let red_wool = ItemStack::new(35, 64, 14);
        let spoofed_wool = spoof_enemy_equipment_slot(&Some(red_wool)).unwrap();
        assert_eq!(spoofed_wool.damage, 14, "wool color damage 14 MUST be preserved");
        assert_eq!(spoofed_wool.count, 1, "stack count must clamp to 1");
        assert_eq!(spoofed_wool.nbt_bytes, None);

        let gapple = ItemStack::new(322, 12, 1);
        let spoofed_gapple = spoof_enemy_equipment_slot(&Some(gapple)).unwrap();
        assert_eq!(spoofed_gapple.damage, 1, "gapple variant damage MUST be preserved");
        assert_eq!(spoofed_gapple.count, 1);

        let mut skull = ItemStack::new(397, 3, 3).with_display_name("§6Hero Head");
        skull.edit_nbt(|root| {
            let mut owner = NbtCompound::new();
            owner.insert("Name", NbtTag::String("Notch".to_string()));
            root.insert("SkullOwner", NbtTag::Compound(owner));
        });
        let spoofed_skull = spoof_enemy_equipment_slot(&Some(skull)).unwrap();
        assert_eq!(spoofed_skull.damage, 3, "skull subtype damage MUST be preserved");
        assert_eq!(spoofed_skull.count, 1);
        assert_eq!(spoofed_skull.display_name(), None);
        assert!(
            spoofed_skull
                .nbt_compound()
                .and_then(|c| c.get_compound("SkullOwner").cloned())
                .is_some(),
            "SkullOwner must be preserved"
        );

        // Modern 1.13+ NBT keys (`Enchantments`, `Damage`, `HideFlags`) are stripped while
        // non-empty `Enchantments` still yields dummy Unbreaking I glint and `display.color` stays.
        let mut modern_helm = ItemStack::new(298, 1, 9)
            .with_display_name("§bBlue Helm")
            .with_leather_color(0x1E88E5);
        modern_helm.edit_nbt(|root| {
            let mut modern_ench = NbtCompound::new();
            modern_ench.insert("id", NbtTag::String("minecraft:protection".to_string()));
            modern_ench.insert("lvl", NbtTag::Short(4));
            root.insert(
                "Enchantments",
                NbtTag::List(vec![NbtTag::Compound(modern_ench)]),
            );
            root.insert("Damage", NbtTag::Int(12));
            root.insert("HideFlags", NbtTag::Int(127));
        });
        let spoofed_modern = spoof_enemy_equipment_slot(&Some(modern_helm))
            .expect("spoofed modern helm must remain Some");
        assert_eq!(spoofed_modern.damage, 0);
        assert_eq!(spoofed_modern.count, 1);
        assert_eq!(
            spoofed_modern.enchants(),
            vec![(34, 1)],
            "modern Enchantments list must produce dummy Unbreaking I glint"
        );
        assert_eq!(
            spoofed_modern.leather_color(),
            Some(0x1E88E5),
            "display.color must remain intact alongside modern NBT stripping"
        );
        let modern_nbt = spoofed_modern.nbt_compound().expect("modern glint+color NBT");
        assert!(!modern_nbt.contains_key("Enchantments"));
        assert!(!modern_nbt.contains_key("Damage"));
        assert!(!modern_nbt.contains_key("HideFlags"));

        // Carrot on a stick (398) is damageable and must zero durability.
        let carrot_stick = ItemStack::new(398, 1, 17);
        let spoofed_carrot = spoof_enemy_equipment_slot(&Some(carrot_stick)).unwrap();
        assert_eq!(spoofed_carrot.damage, 0, "carrot on a stick durability must zero");

        // 2. Server-level test: hide_enemy_health_and_enchants OFF (default) vs ON across
        //    self, cooperative BedWars teammate (friendly_fire & 0x02 != 0), cosmetic rank-team
        //    enemy (friendly_fire == 0), plain enemy, and non-player entity.
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        assert!(
            !cfg.anticheat.hide_enemy_health_and_enchants,
            "hide_enemy_health_and_enchants must default to false"
        );
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);
        let world_name = inner.default_world_name.clone();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);

        let (target, _rx_target) = insert_test_player(&inner, "RedRunner", loc, GameMode::Survival);
        let (teammate, mut rx_mate) = insert_test_player(&inner, "RedAlly", loc, GameMode::Survival);
        let (enemy_rank, mut rx_rank) =
            insert_test_player(&inner, "BlueVip", loc, GameMode::Survival);
        let (enemy_plain, mut rx_enemy) =
            insert_test_player(&inner, "BlueEnemy", loc, GameMode::Survival);

        assert!(teammate.is_tracking_player(target.profile.uuid));
        assert!(enemy_rank.is_tracking_player(target.profile.uuid));
        assert!(enemy_plain.is_tracking_player(target.profile.uuid));

        // Cooperative BedWars team (`friendly_fire = 0x02` = see_friendly_invisibles) on `teammate`.
        teammate.created_teams.lock().insert(
            "bw_red".to_string(),
            TrackedTeamState {
                meta: TrackedTeamMeta {
                    display_name: "Red".to_string(),
                    prefix: "§c".to_string(),
                    suffix: String::new(),
                    friendly_fire: 0x02,
                    name_tag_visibility: "always".to_string(),
                    color: 12,
                },
                members: HashSet::from([
                    teammate.profile.name.clone(),
                    target.profile.name.clone(),
                ]),
            },
        );
        // Cosmetic rank team (`friendly_fire = 0x00`) on `enemy_rank` -> NOT a cooperative teammate!
        enemy_rank.created_teams.lock().insert(
            "rank_vip".to_string(),
            TrackedTeamState {
                meta: TrackedTeamMeta {
                    display_name: "VIP".to_string(),
                    prefix: "§a[VIP] ".to_string(),
                    suffix: String::new(),
                    friendly_fire: 0x00,
                    name_tag_visibility: "always".to_string(),
                    color: 10,
                },
                members: HashSet::from([
                    enemy_rank.profile.name.clone(),
                    target.profile.name.clone(),
                ]),
            },
        );
        assert!(teammate.is_cooperative_teammate(&target.profile.name));
        assert!(!enemy_rank.is_cooperative_teammate(&target.profile.name));
        assert!(!enemy_plain.is_cooperative_teammate(&target.profile.name));

        {
            let mut st = target.state.write();
            st.inventory.set_slot(HOTBAR_START, Some(sword.clone()));
            st.inventory.set_slot(5, Some(leather_helm.clone()));
        }

        // 2a. Config OFF: enemies receive unspoofed equipment & metadata.
        inner.broadcast_world_except(
            &world_name,
            target.profile.uuid,
            PlayClientbound::EntityEquipment {
                entity_id: target.entity_id,
                slot: 0,
                item: Some(sword.clone()),
            },
        );
        let mut off_enemy_pkts = Vec::new();
        while let Ok(p) = rx_enemy.try_recv() {
            off_enemy_pkts.push(p);
        }
        while rx_mate.try_recv().is_ok() {}
        while rx_rank.try_recv().is_ok() {}
        assert!(off_enemy_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { slot: 0, item: Some(it), .. } if *it == sword
        )));

        let alive_meta = EntityMetadata::new()
            .with_entity_flags(0x02)
            .with_health(7.5)
            .with(7, MetadataValue::Int(0x123456))
            .with_skin_parts(0x7F)
            .with(17, MetadataValue::Float(4.0));
        let mut off_meta_pkt = PlayClientbound::EntityMetadata {
            entity_id: target.entity_id,
            metadata: alive_meta.clone(),
        };
        maybe_spoof_enemy_metadata_packet(&inner, &enemy_plain, &mut off_meta_pkt);
        if let PlayClientbound::EntityMetadata { metadata, .. } = off_meta_pkt {
            assert_eq!(metadata.get(6), Some(&MetadataValue::Float(7.5)));
            assert_eq!(metadata.get(17), Some(&MetadataValue::Float(4.0)));
        }

        // 2b. Flip `hide_enemy_health_and_enchants = true`!
        let mut ac_cfg = inner.anticheat.config();
        ac_cfg.hide_enemy_health_and_enchants = true;
        inner.anticheat.update_config(ac_cfg);
        assert!(inner.anticheat.hide_enemy_health_and_enchants());

        // Broadcast equipment -> teammate gets exact original, BOTH enemies get spoofed!
        inner.broadcast_world_except(
            &world_name,
            target.profile.uuid,
            PlayClientbound::EntityEquipment {
                entity_id: target.entity_id,
                slot: 0,
                item: Some(sword.clone()),
            },
        );
        let mut mate_eq = Vec::new();
        while let Ok(p) = rx_mate.try_recv() {
            mate_eq.push(p);
        }
        let mut rank_eq = Vec::new();
        while let Ok(p) = rx_rank.try_recv() {
            rank_eq.push(p);
        }
        let mut enemy_eq = Vec::new();
        while let Ok(p) = rx_enemy.try_recv() {
            enemy_eq.push(p);
        }
        assert!(
            mate_eq.iter().any(|p| matches!(
                p,
                PlayClientbound::EntityEquipment { slot: 0, item: Some(it), .. } if *it == sword
            )),
            "cooperative teammate must receive unspoofed equipment"
        );
        for (label, pkts) in [("rank_enemy", &rank_eq), ("plain_enemy", &enemy_eq)] {
            assert!(
                pkts.iter().any(|p| matches!(
                    p,
                    PlayClientbound::EntityEquipment { slot: 0, item: Some(it), .. }
                        if *it == spoofed_sword
                )),
                "{label} must receive spoofed equipment, got {pkts:?}"
            );
        }

        // Spawn equipment -> teammate gets original dyed helm + sword, enemy gets spoofed with display.color intact.
        inner.send_player_spawn_and_equipment(&teammate, &target);
        inner.send_player_spawn_and_equipment(&enemy_rank, &target);
        let mut mate_spawn = Vec::new();
        while let Ok(p) = rx_mate.try_recv() {
            mate_spawn.push(p);
        }
        let mut enemy_spawn = Vec::new();
        while let Ok(p) = rx_rank.try_recv() {
            enemy_spawn.push(p);
        }
        assert!(mate_spawn.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { slot: 4, item: Some(it), .. } if *it == leather_helm
        )));
        assert!(enemy_spawn.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEquipment { slot: 4, item: Some(it), .. } if *it == spoofed_helm
        )));

        // Metadata spoofing checks: alive enemy, dead enemy, SpawnPlayer enemy, self, teammate, non-player.
        let mut alive_enemy_pkt = PlayClientbound::EntityMetadata {
            entity_id: target.entity_id,
            metadata: alive_meta.clone(),
        };
        maybe_spoof_enemy_metadata_packet(&inner, &enemy_rank, &mut alive_enemy_pkt);
        if let PlayClientbound::EntityMetadata { metadata, .. } = alive_enemy_pkt {
            assert_eq!(metadata.get(6), Some(&MetadataValue::Float(20.0)));
            assert_eq!(metadata.get(17), Some(&MetadataValue::Float(0.0)));
            assert_eq!(metadata.get(0), Some(&MetadataValue::Byte(0x02)));
            assert_eq!(metadata.get(7), Some(&MetadataValue::Int(0x123456)));
            assert_eq!(metadata.get(10), Some(&MetadataValue::Byte(0x7F)));
        }

        let dead_meta = EntityMetadata::new()
            .with_health(0.0)
            .with(17, MetadataValue::Float(4.0));
        let mut dead_enemy_pkt = PlayClientbound::EntityMetadata {
            entity_id: target.entity_id,
            metadata: dead_meta,
        };
        maybe_spoof_enemy_metadata_packet(&inner, &enemy_plain, &mut dead_enemy_pkt);
        if let PlayClientbound::EntityMetadata { metadata, .. } = dead_enemy_pkt {
            assert_eq!(
                metadata.get(6),
                Some(&MetadataValue::Float(0.0)),
                "death animation health <= 0.0 must be preserved"
            );
            assert_eq!(metadata.get(17), Some(&MetadataValue::Float(0.0)));
        }

        let mut spawn_enemy_pkt = PlayClientbound::SpawnPlayer {
            entity_id: target.entity_id,
            player_uuid: target.profile.uuid,
            x: 16,
            y: 128,
            z: 16,
            yaw: 0,
            pitch: 0,
            current_item: 276,
            metadata: alive_meta.clone(),
        };
        maybe_spoof_enemy_metadata_packet(&inner, &enemy_plain, &mut spawn_enemy_pkt);
        if let PlayClientbound::SpawnPlayer { metadata, .. } = spawn_enemy_pkt {
            assert_eq!(metadata.get(6), Some(&MetadataValue::Float(20.0)));
            assert_eq!(metadata.get(17), Some(&MetadataValue::Float(0.0)));
        }

        // Self, cooperative teammate, and non-player entity remain 100% unspoofed.
        let mut self_pkt = PlayClientbound::EntityMetadata {
            entity_id: target.entity_id,
            metadata: alive_meta.clone(),
        };
        maybe_spoof_enemy_metadata_packet(&inner, &target, &mut self_pkt);
        if let PlayClientbound::EntityMetadata { metadata, .. } = self_pkt {
            assert_eq!(metadata.get(6), Some(&MetadataValue::Float(7.5)));
            assert_eq!(metadata.get(17), Some(&MetadataValue::Float(4.0)));
        }

        let mut mate_pkt = PlayClientbound::EntityMetadata {
            entity_id: target.entity_id,
            metadata: alive_meta.clone(),
        };
        maybe_spoof_enemy_metadata_packet(&inner, &teammate, &mut mate_pkt);
        if let PlayClientbound::EntityMetadata { metadata, .. } = mate_pkt {
            assert_eq!(metadata.get(6), Some(&MetadataValue::Float(7.5)));
            assert_eq!(metadata.get(17), Some(&MetadataValue::Float(4.0)));
        }

        let mob_eid = inner.entity_ids.allocate();
        let mut mob_pkt = PlayClientbound::EntityMetadata {
            entity_id: mob_eid,
            metadata: alive_meta,
        };
        maybe_spoof_enemy_metadata_packet(&inner, &enemy_plain, &mut mob_pkt);
        if let PlayClientbound::EntityMetadata { metadata, .. } = mob_pkt {
            assert_eq!(metadata.get(6), Some(&MetadataValue::Float(7.5)));
            assert_eq!(metadata.get(17), Some(&MetadataValue::Float(4.0)));
        }
    }

    #[tokio::test]
    async fn wave4_combat_scoped_tx_boundaries_20hz_and_events() {
        fn insert_raw_test_player(
            inner: &Arc<ServerInner>,
            name: &str,
            loc: Location,
        ) -> (Arc<ConnectedPlayer>, mpsc::Receiver<OutboundPacket>) {
            let profile = GameProfile::offline(name);
            let eid = inner.entity_ids.allocate();
            let addr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
            let mut state = PlayerState::new(eid, profile.clone(), loc, GameMode::Survival, addr);
            for cpos in chunks_in_radius(loc.chunk_pos(), state.view_distance as i32) {
                state.loaded_chunks.insert(cpos);
            }
            let (player, rx) = ConnectedPlayer::new(
                eid,
                profile.clone(),
                47,
                "1.8.9".to_string(),
                inner.default_world_name.clone(),
                state,
            );
            let arc = Arc::new(player);
            inner.register_online_player(Arc::clone(&arc), name.to_ascii_lowercase());
            (arc, rx)
        }

        // 1. Anticheat ENABLED: solo = 0 tx; nearby pair = PingMarker + move + EntityPosBatch;
        //    consecutive active tick reuses post-tx (no duplicate PingMarker); look-only & far = 0 tx.
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let origin = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let (mover, mut rx_mover) = insert_raw_test_player(&inner, "TxMover", origin);
        while rx_mover.try_recv().is_ok() {}

        // Solo player moves -> 0 TxBoundary emitted!
        inner.tick_count.store(10, Ordering::Relaxed);
        mover.state.write().location = Location::new(1.0, 4.0, 0.5, 0.0, 0.0, true);
        mover.update_last_fixed_pos(Location::new(1.0, 4.0, 0.5, 0.0, 0.0, true));
        mover.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);
        assert!(
            rx_mover.try_recv().is_err(),
            "solo player must receive ZERO tick transactions"
        );

        // Add nearby viewer (3 blocks away) and far viewer (25 blocks away).
        let (near_viewer, mut rx_near) = insert_raw_test_player(
            &inner,
            "NearViewer",
            Location::new(3.5, 4.0, 0.5, 0.0, 0.0, true),
        );
        let (far_viewer, mut rx_far) = insert_raw_test_player(
            &inner,
            "FarViewer",
            Location::new(25.5, 4.0, 0.5, 0.0, 0.0, true),
        );
        assert!(ServerInner::track_player_link(&near_viewer, &mover));
        assert!(ServerInner::track_player_link(&far_viewer, &mover));
        while rx_near.try_recv().is_ok() {}
        while rx_far.try_recv().is_ok() {}

        // Pure EntityLook (no position change) -> ZERO TxBoundary!
        inner.tick_count.store(11, Ordering::Relaxed);
        {
            let mut st = mover.state.write();
            st.location.yaw = 45.0;
            st.location.pitch = 10.0;
        }
        mover.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);
        let mut look_near = Vec::new();
        while let Ok(p) = rx_near.try_recv() {
            look_near.push(p);
        }
        assert!(
            !look_near
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "pure EntityLook must NOT emit TxBoundary, got {look_near:?}"
        );
        while rx_far.try_recv().is_ok() {}

        // Idle -> active tick 12: near viewer gets [TxBoundary(PingMarker), PreFramedLowPriority, TxBoundary(EntityPosBatch)];
        // far viewer gets movement frame with ZERO TxBoundary!
        inner.tick_count.store(12, Ordering::Relaxed);
        let loc12 = Location::new(1.5, 4.0, 0.5, 45.0, 10.0, true);
        mover.state.write().location = loc12;
        mover.update_last_fixed_pos(loc12);
        mover.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);

        let mut near_t12 = Vec::new();
        while let Ok(p) = rx_near.try_recv() {
            near_t12.push(p);
        }
        assert_eq!(
            near_t12.len(),
            3,
            "idle->active tick must emit [PingMarker, Move, EntityPosBatch], got {near_t12:?}"
        );
        assert!(matches!(
            near_t12[0],
            OutboundPacket::TxBoundary(ref ev) if matches!(**ev, TxEvent::PingMarker)
        ));
        assert!(matches!(near_t12[1], OutboundPacket::PreFramedLowPriority(_)));
        assert!(matches!(
            near_t12[2],
            OutboundPacket::TxBoundary(ref ev)
                if matches!(&**ev, TxEvent::EntityPosBatch(u) if u.len() == 1 && u[0].entity_id == mover.entity_id.0 && !u[0].is_teleport)
        ));

        let mut far_t12 = Vec::new();
        while let Ok(p) = rx_far.try_recv() {
            far_t12.push(p);
        }
        assert!(
            !far_t12
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "viewer > 12 blocks away must receive ZERO movement TxBoundary"
        );

        // Consecutive active tick 13: reuses tick 12's trailing tx -> NO PingMarker, only [Move, EntityPosBatch]!
        inner.tick_count.store(13, Ordering::Relaxed);
        let loc13 = Location::new(2.0, 4.0, 0.5, 45.0, 10.0, true);
        mover.state.write().location = loc13;
        mover.update_last_fixed_pos(loc13);
        mover.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);

        let mut near_t13 = Vec::new();
        while let Ok(p) = rx_near.try_recv() {
            near_t13.push(p);
        }
        assert_eq!(
            near_t13.len(),
            2,
            "consecutive active tick must emit ONLY [Move, EntityPosBatch] (<= 20 tx/s), got {near_t13:?}"
        );
        assert!(matches!(near_t13[0], OutboundPacket::PreFramedLowPriority(_)));
        assert!(matches!(
            near_t13[1],
            OutboundPacket::TxBoundary(ref ev) if matches!(&**ev, TxEvent::EntityPosBatch(_))
        ));

        // SpawnPlayer + nearby despawn emit EntityPosBatch(is_teleport=true) and EntityDestroy!
        inner.send_player_spawn_and_equipment(&near_viewer, &mover);
        let mut spawn_pkts = Vec::new();
        while let Ok(p) = rx_near.try_recv() {
            spawn_pkts.push(p);
        }
        assert!(
            spawn_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(&**ev, TxEvent::EntityPosBatch(u) if u.len() == 1 && u[0].entity_id == mover.entity_id.0 && u[0].is_teleport)
            )),
            "nearby SpawnPlayer must emit TxEvent::EntityPosBatch(is_teleport=true)"
        );

        inner.despawn_player_from_all_trackers(&mover, false);
        let mut despawn_pkts = Vec::new();
        while let Ok(p) = rx_near.try_recv() {
            despawn_pkts.push(p);
        }
        assert!(
            despawn_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(&**ev, TxEvent::EntityDestroy(ids) if ids == &vec![mover.entity_id.0])
            )),
            "nearby player despawn must emit TxEvent::EntityDestroy"
        );

        // 2. Anticheat DISABLED: nearby moving pair + spawn emit ZERO TxBoundary!
        let mut cfg_off = ServerConfig::default();
        cfg_off.network.bind_address = "127.0.0.1:0".to_string();
        cfg_off.plugins.enabled = false;
        cfg_off.anticheat.enabled = false;
        let server_off = ServerBuilder::new(cfg_off)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner_off = Arc::clone(&server_off.inner);
        let (m_off, _rx_m_off) = insert_raw_test_player(&inner_off, "OffMover", origin);
        let (v_off, mut rx_v_off) = insert_raw_test_player(
            &inner_off,
            "OffViewer",
            Location::new(2.5, 4.0, 0.5, 0.0, 0.0, true),
        );
        assert!(ServerInner::track_player_link(&v_off, &m_off));
        while rx_v_off.try_recv().is_ok() {}

        inner_off.tick_count.store(20, Ordering::Relaxed);
        let loc20 = Location::new(1.5, 4.0, 0.5, 0.0, 0.0, true);
        m_off.state.write().location = loc20;
        m_off.update_last_fixed_pos(loc20);
        m_off.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner_off);
        inner_off.send_player_spawn_and_equipment(&v_off, &m_off);

        let mut off_pkts = Vec::new();
        while let Ok(p) = rx_v_off.try_recv() {
            off_pkts.push(p);
        }
        assert!(
            !off_pkts
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "anticheat disabled must emit ZERO TxBoundary packets, got {off_pkts:?}"
        );
    }

    #[tokio::test]
    async fn combat_scoped_tx_boundary_emits_on_radius_exit_and_skips_dead_or_spectator_viewers() {
        fn insert_raw_test_player_with_gamemode(
            inner: &ServerInner,
            name: &str,
            loc: Location,
            gamemode: GameMode,
        ) -> (Arc<ConnectedPlayer>, mpsc::Receiver<OutboundPacket>) {
            let profile = GameProfile::offline(name);
            let eid = inner.entity_ids.allocate();
            let addr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);
            let mut state = PlayerState::new(eid, profile.clone(), loc, gamemode, addr);
            for cpos in chunks_in_radius(loc.chunk_pos(), state.view_distance as i32) {
                state.loaded_chunks.insert(cpos);
            }
            let (player, rx) = ConnectedPlayer::new(
                eid,
                profile,
                47,
                "1.8.9".to_string(),
                inner.default_world_name.clone(),
                state,
            );
            let arc = Arc::new(player);
            inner.register_online_player(Arc::clone(&arc), name.to_ascii_lowercase());
            (arc, rx)
        }

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner = Arc::clone(&server.inner);

        let origin = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        let dest = Location::new(20.5, 4.0, 0.5, 0.0, 0.0, true);
        let origin_chunk = origin.chunk_pos();
        let dest_chunk = dest.chunk_pos();

        // 1. Teleport OUT of 16-block radius: victim spawns at (0.5, 4.0, 0.5) next to kept_viewer,
        //    then teleports to (20.5, 4.0, 0.5) (> 16 blocks away). kept_viewer MUST still receive
        //    TxBoundary(EntityPosBatch([is_teleport: true, fx=656, fy=128, fz=16])) so Reach does
        //    not keep a frozen ghost at (0.5, 4.0, 0.5)!
        let (victim, _rx_victim) =
            insert_raw_test_player_with_gamemode(&inner, "TpTxVictim", origin, GameMode::Survival);
        let (kept_viewer, mut rx_kept) =
            insert_raw_test_player_with_gamemode(&inner, "TpTxKept", origin, GameMode::Survival);
        let (despawn_viewer, mut rx_despawn) =
            insert_raw_test_player_with_gamemode(&inner, "TpTxLost", origin, GameMode::Survival);
        let (far_viewer, mut rx_far) = insert_raw_test_player_with_gamemode(
            &inner,
            "TpTxFar",
            Location::new(40.5, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );

        {
            let mut st = kept_viewer.state.write();
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(origin_chunk);
            st.loaded_chunks.insert(dest_chunk);
        }
        {
            let mut st = despawn_viewer.state.write();
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(origin_chunk);
        }
        {
            let mut st = far_viewer.state.write();
            st.loaded_chunks.clear();
            st.loaded_chunks.insert(origin_chunk);
            st.loaded_chunks.insert(dest_chunk);
        }

        inner.sync_player_visibility_for_target(&victim);
        assert!(kept_viewer.is_tracking_player(victim.profile.uuid));
        assert!(despawn_viewer.is_tracking_player(victim.profile.uuid));
        assert!(far_viewer.is_tracking_player(victim.profile.uuid));
        while rx_kept.try_recv().is_ok() {}
        while rx_despawn.try_recv().is_ok() {}
        while rx_far.try_recv().is_ok() {}

        inner.teleport_player(victim.profile.uuid, dest).unwrap();

        let mut kept_pkts = Vec::new();
        while let Ok(p) = rx_kept.try_recv() {
            kept_pkts.push(p);
        }
        assert!(
            kept_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(
                        &**ev,
                        TxEvent::EntityPosBatch(u)
                            if u.len() == 1
                                && u[0].entity_id == victim.entity_id.0
                                && u[0].is_teleport
                                && u[0].fx == 656
                                && u[0].fy == 128
                                && u[0].fz == 16
                    )
            )),
            "teleporting out of 16-block radius must still emit TxBoundary(EntityPosBatch(is_teleport=true, fx=656)) to kept viewer, got {kept_pkts:?}"
        );

        let mut despawn_pkts = Vec::new();
        while let Ok(p) = rx_despawn.try_recv() {
            despawn_pkts.push(p);
        }
        assert!(
            despawn_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(&**ev, TxEvent::EntityDestroy(ids) if ids == &vec![victim.entity_id.0])
            )),
            "teleporting out of chunk visibility from within 16 blocks must emit TxBoundary(EntityDestroy), got {despawn_pkts:?}"
        );

        let mut far_pkts = Vec::new();
        while let Ok(p) = rx_far.try_recv() {
            far_pkts.push(p);
        }
        assert!(
            !far_pkts
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "viewer > 16 blocks from both old and new teleport positions must receive ZERO TxBoundary, got {far_pkts:?}"
        );

        // 2. Movement flush walking OUT of 12-block radius emits `TxEvent::EntityDestroy`
        //    (preventing a frozen boundary ghost), while subsequent movement fully outside
        //    12 blocks emits ZERO TxBoundary.
        let (walker, _rx_walker) = insert_raw_test_player_with_gamemode(
            &inner,
            "WalkTxMover",
            Location::new(11.5, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        assert!(ServerInner::track_player_link(&kept_viewer, &walker));
        while rx_kept.try_recv().is_ok() {}

        inner.tick_count.store(30, Ordering::Relaxed);
        let outside_12 = Location::new(13.0, 4.0, 0.5, 0.0, 0.0, true);
        walker.state.write().location = outside_12;
        walker.update_last_fixed_pos(outside_12);
        walker.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);

        let mut walk_cross_pkts = Vec::new();
        while let Ok(p) = rx_kept.try_recv() {
            walk_cross_pkts.push(p);
        }
        assert!(
            walk_cross_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(&**ev, TxEvent::EntityDestroy(ids) if ids == &vec![walker.entity_id.0])
            )),
            "walking out of 12-block radius must emit TxBoundary(EntityDestroy) to avoid frozen ghost, got {walk_cross_pkts:?}"
        );
        assert!(
            !walk_cross_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev) if matches!(&**ev, TxEvent::EntityPosBatch(_))
            )),
            "walking out of 12-block radius must NOT leave a frozen EntityPosBatch ghost, got {walk_cross_pkts:?}"
        );

        inner.tick_count.store(31, Ordering::Relaxed);
        let further_out = Location::new(14.0, 4.0, 0.5, 0.0, 0.0, true);
        walker.state.write().location = further_out;
        walker.update_last_fixed_pos(further_out);
        walker.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);

        let mut walk_far_pkts = Vec::new();
        while let Ok(p) = rx_kept.try_recv() {
            walk_far_pkts.push(p);
        }
        assert!(
            !walk_far_pkts
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "subsequent move with both prev and new > 12 blocks must emit ZERO TxBoundary, got {walk_far_pkts:?}"
        );

        // 3. Dead & Spectator viewers skip movement TxBoundary lock-free; leaving Spectator resyncs.
        let (close_mover, _rx_close_mover) = insert_raw_test_player_with_gamemode(
            &inner,
            "CloseTxMover",
            Location::new(1.5, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        let (dead_viewer, mut rx_dead) = insert_raw_test_player_with_gamemode(
            &inner,
            "DeadTxViewer",
            origin,
            GameMode::Survival,
        );
        dead_viewer.is_dead.store(true, Ordering::Release);
        let (spec_viewer, mut rx_spec) = insert_raw_test_player_with_gamemode(
            &inner,
            "SpecTxViewer",
            origin,
            GameMode::Spectator,
        );
        assert!(ServerInner::track_player_link(&dead_viewer, &close_mover));
        assert!(ServerInner::track_player_link(&spec_viewer, &close_mover));
        while rx_dead.try_recv().is_ok() {}
        while rx_spec.try_recv().is_ok() {}

        inner.tick_count.store(32, Ordering::Relaxed);
        let close_next = Location::new(2.0, 4.0, 0.5, 0.0, 0.0, true);
        close_mover.state.write().location = close_next;
        close_mover.update_last_fixed_pos(close_next);
        close_mover.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);

        let mut dead_pkts = Vec::new();
        while let Ok(p) = rx_dead.try_recv() {
            dead_pkts.push(p);
        }
        let mut spec_pkts = Vec::new();
        while let Ok(p) = rx_spec.try_recv() {
            spec_pkts.push(p);
        }
        assert!(
            !dead_pkts
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "dead viewer must receive ZERO movement TxBoundary, got {dead_pkts:?}"
        );
        assert!(
            !spec_pkts
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "spectator viewer must receive ZERO movement TxBoundary, got {spec_pkts:?}"
        );

        // Switching Spectator -> Survival resyncs tracked entity positions immediately and resumes TxBoundary.
        inner
            .set_gamemode(spec_viewer.profile.uuid, GameMode::Survival)
            .unwrap();
        let mut resync_pkts = Vec::new();
        while let Ok(p) = rx_spec.try_recv() {
            resync_pkts.push(p);
        }
        assert!(
            resync_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(
                        &**ev,
                        TxEvent::EntityPosBatch(u)
                            if u.iter().any(|e| e.entity_id == close_mover.entity_id.0 && e.is_teleport && e.fx == 64)
                    )
            )),
            "leaving Spectator must resync tracked entities via TxBoundary(EntityPosBatch), got {resync_pkts:?}"
        );

        inner.tick_count.store(33, Ordering::Relaxed);
        let close_next2 = Location::new(2.5, 4.0, 0.5, 0.0, 0.0, true);
        close_mover.state.write().location = close_next2;
        close_mover.update_last_fixed_pos(close_next2);
        close_mover.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner);

        let mut resumed_pkts = Vec::new();
        while let Ok(p) = rx_spec.try_recv() {
            resumed_pkts.push(p);
        }
        assert!(
            resumed_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(&**ev, TxEvent::EntityPosBatch(u) if u.iter().any(|e| e.entity_id == close_mover.entity_id.0 && e.fx == 80))
            )),
            "viewer returning from Spectator to Survival must resume movement TxBoundary, got {resumed_pkts:?}"
        );

        // 4. `clear_viewer_tracking` emits FIFO `TxEvent::ClearTrackedEntities`, and
        //    `despawn_entities_in_unloading_chunks` emits `TxEvent::EntityDestroy` for unloaded players.
        let mut unload_set = HashSet::new();
        unload_set.insert(close_next2.chunk_pos());
        while rx_spec.try_recv().is_ok() {}
        inner.despawn_entities_in_unloading_chunks(&spec_viewer, &inner.default_world_name, &unload_set);
        let mut unload_pkts = Vec::new();
        while let Ok(p) = rx_spec.try_recv() {
            unload_pkts.push(p);
        }
        assert!(
            unload_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev)
                    if matches!(&**ev, TxEvent::EntityDestroy(ids) if ids.contains(&close_mover.entity_id.0))
            )),
            "unloading chunk containing tracked player must emit TxBoundary(EntityDestroy), got {unload_pkts:?}"
        );

        while rx_kept.try_recv().is_ok() {}
        inner.clear_viewer_tracking(&kept_viewer, &inner.default_world_name, true);
        let mut clear_pkts = Vec::new();
        while let Ok(p) = rx_kept.try_recv() {
            clear_pkts.push(p);
        }
        assert!(
            clear_pkts.iter().any(|p| matches!(
                p,
                OutboundPacket::TxBoundary(ev) if matches!(**ev, TxEvent::ClearTrackedEntities)
            )),
            "clear_viewer_tracking must emit wire-ordered TxBoundary(ClearTrackedEntities), got {clear_pkts:?}"
        );

        // 5. `set_gamemode(Spectator -> Survival)` filters out >16-block tracked players and caps at 16 entries.
        let (cap_spec, mut rx_cap) = insert_raw_test_player_with_gamemode(
            &inner,
            "CapSpecViewer",
            origin,
            GameMode::Spectator,
        );
        let (far_tracked, _rx_far_tracked) = insert_raw_test_player_with_gamemode(
            &inner,
            "CapFarTarget",
            Location::new(30.5, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        assert!(ServerInner::track_player_link(&cap_spec, &far_tracked));
        let mut near_targets = Vec::new();
        for i in 0..20 {
            let (t, _rx_t) = insert_raw_test_player_with_gamemode(
                &inner,
                &format!("CapNear{i}"),
                Location::new(2.5 + (i as f64) * 0.25, 4.0, 0.5, 0.0, 0.0, true),
                GameMode::Survival,
            );
            assert!(ServerInner::track_player_link(&cap_spec, &t));
            near_targets.push(t);
        }
        while rx_cap.try_recv().is_ok() {}
        inner
            .set_gamemode(cap_spec.profile.uuid, GameMode::Survival)
            .unwrap();
        let mut cap_pkts = Vec::new();
        while let Ok(p) = rx_cap.try_recv() {
            cap_pkts.push(p);
        }
        let batch_updates = cap_pkts
            .iter()
            .find_map(|p| match p {
                OutboundPacket::TxBoundary(ev) => match &**ev {
                    TxEvent::EntityPosBatch(u) => Some(u),
                    _ => None,
                },
                _ => None,
            })
            .expect("Spectator -> Survival with nearby tracked players must emit EntityPosBatch");
        assert_eq!(
            batch_updates.len(),
            MAX_COMBAT_ENTITY_UPDATES_PER_TICK,
            "Spectator -> Survival resync must cap at MAX_COMBAT_ENTITY_UPDATES_PER_TICK (16)"
        );
        assert!(
            batch_updates
                .iter()
                .all(|u| u.entity_id != far_tracked.entity_id.0),
            "Spectator -> Survival resync must exclude >16-block tracked players"
        );

        // 6. Non-PvP / lobby_world / AC-disabled worlds skip 20 Hz combat movement TxBoundary.
        let mut cfg_lobby = ServerConfig::default();
        cfg_lobby.network.bind_address = "127.0.0.1:0".to_string();
        cfg_lobby.plugins.enabled = false;
        cfg_lobby.anticheat.enabled = true;
        cfg_lobby.world.pvp = true;
        cfg_lobby.world.lobby_world = Some("world".to_string());
        let srv_lobby = ServerBuilder::new(cfg_lobby)
            .without_disk_persistence()
            .build()
            .unwrap();
        let inner_lobby = Arc::clone(&srv_lobby.inner);
        let (lm, _rx_lm) = insert_raw_test_player_with_gamemode(
            &inner_lobby,
            "LobbyMover",
            Location::new(1.0, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        let (lv, mut rx_lv) = insert_raw_test_player_with_gamemode(
            &inner_lobby,
            "LobbyViewer",
            Location::new(2.5, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        assert!(ServerInner::track_player_link(&lv, &lm));
        while rx_lv.try_recv().is_ok() {}
        inner_lobby.tick_count.store(50, Ordering::Relaxed);
        let lnext = Location::new(1.5, 4.0, 0.5, 0.0, 0.0, true);
        lm.state.write().location = lnext;
        lm.update_last_fixed_pos(lnext);
        lm.movement_dirty.store(true, Ordering::Release);
        flush_dirty_player_movements(&inner_lobby);
        let mut lobby_pkts = Vec::new();
        while let Ok(p) = rx_lv.try_recv() {
            lobby_pkts.push(p);
        }
        assert!(
            !lobby_pkts
                .iter()
                .any(|p| matches!(p, OutboundPacket::TxBoundary(_))),
            "lobby_world must emit ZERO 20 Hz combat movement TxBoundary, got {lobby_pkts:?}"
        );
    }
}
