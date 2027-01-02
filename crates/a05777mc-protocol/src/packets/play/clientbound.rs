//! Play state clientbound (S->C) packets for Minecraft 1.8.9 (Protocol 47).

use crate::error::ProtocolError;
use crate::metadata::EntityMetadata;
use crate::packets::{PacketDecode, PacketEncode};
use crate::state::ConnectionState;
use crate::varint::{clamp_utf16_no_trailing_section, PacketReader, PacketWriter};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, Difficulty, Dimension, EntityId, GameMode, GameProfile,
    PlayerAbilities, ProfileProperty, Slot,
};
use uuid::Uuid;

/// Relative position/rotation flag bits for `0x08 PlayerPositionAndLook`.
pub mod pos_flags {
    pub const X: u8 = 0x01;
    pub const Y: u8 = 0x02;
    pub const Z: u8 = 0x04;
    pub const Y_ROT: u8 = 0x08;
    pub const X_ROT: u8 = 0x10;
}

/// Entity object type IDs for `0x0E SpawnObject` (Protocol 47).
pub mod object_type {
    pub const ITEM: i8 = 2;
    pub const PRIMED_TNT: i8 = 50;
    pub const ARROW: i8 = 60;
    pub const SNOWBALL: i8 = 61;
    pub const EGG: i8 = 62;
    pub const FIREBALL: i8 = 63;
    pub const SMALL_FIREBALL: i8 = 64;
    pub const ENDER_PEARL: i8 = 65;
    pub const WITHER_SKULL: i8 = 66;
    pub const FALLING_BLOCK: i8 = 70;
    pub const SPLASH_POTION: i8 = 73;
    pub const FISHING_HOOK: i8 = 90;
}

/// Living mob type IDs for `0x0F SpawnMob` (Protocol 47).
pub mod mob_type {
    pub const ARMOR_STAND: u8 = 30;
    pub const CREEPER: u8 = 50;
    pub const SKELETON: u8 = 51;
    pub const SPIDER: u8 = 52;
    pub const ZOMBIE: u8 = 54;
    pub const SILVERFISH: u8 = 60;
    pub const BLAZE: u8 = 61;
    pub const IRON_GOLEM: u8 = 99;
    pub const VILLAGER: u8 = 120;
}

/// Chat display position in `0x02 ChatMessage`.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ChatPosition {
    Chat = 0,
    System = 1,
    ActionBar = 2,
}

impl ChatPosition {
    pub const fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Chat),
            1 => Some(Self::System),
            2 => Some(Self::ActionBar),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// A single block update entry inside `0x22 MultiBlockChange`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct BlockChangeRecord {
    /// Packed `(local_x << 4) | (local_z & 0x0F)`.
    pub horizontal_pos: u8,
    /// Block Y coordinate (`0..=255`).
    pub y: u8,
    /// New block state.
    pub block_state: BlockState,
}

impl BlockChangeRecord {
    /// Creates a [`BlockChangeRecord`] from chunk-local coordinates `(0..16, 0..256, 0..16)`.
    pub const fn new(local_x: u8, y: u8, local_z: u8, block_state: BlockState) -> Self {
        Self {
            horizontal_pos: ((local_x & 0x0F) << 4) | (local_z & 0x0F),
            y,
            block_state,
        }
    }

    /// Returns the chunk-local X coordinate (`0..16`).
    pub const fn local_x(self) -> u8 {
        (self.horizontal_pos >> 4) & 0x0F
    }

    /// Returns the chunk-local Z coordinate (`0..16`).
    pub const fn local_z(self) -> u8 {
        self.horizontal_pos & 0x0F
    }
}

/// A single chunk column entry inside `0x26 MapChunkBulk`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MapChunkColumn {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub primary_bit_mask: u16,
    pub data: Vec<u8>,
}

/// Wire representation of a block entity attached to a chunk column or standalone update.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WireBlockEntity {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub id: String,
    /// Standard Named NBT root compound bytes (`0x0A ... 0x00`), or empty if none.
    pub nbt: Vec<u8>,
}

/// Player entry for `PlayerListAction::AddPlayer`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerListAddEntry {
    pub profile: GameProfile,
    pub gamemode: GameMode,
    pub ping: i32,
    pub display_name: Option<ChatComponent>,
}

/// Action payload for `0x38 PlayerListItem`.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerListAction {
    /// Action `0`: add player(s) to the tab list.
    AddPlayer(Vec<PlayerListAddEntry>),
    /// Action `1`: update player gamemode(s).
    UpdateGamemode(Vec<(Uuid, GameMode)>),
    /// Action `2`: update player ping latency(s).
    UpdateLatency(Vec<(Uuid, i32)>),
    /// Action `3`: update player tab display name(s).
    UpdateDisplayName(Vec<(Uuid, Option<ChatComponent>)>),
    /// Action `4`: remove player(s) from the tab list.
    RemovePlayer(Vec<Uuid>),
}

/// Action payload for `0x45 Title`.
#[derive(Clone, Debug, PartialEq)]
pub enum TitleAction {
    /// Action `0`: set main title text.
    SetTitle(ChatComponent),
    /// Action `1`: set subtitle text.
    SetSubtitle(ChatComponent),
    /// Action `2`: set fade-in, stay, and fade-out durations in ticks.
    SetTimes {
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    },
    /// Action `3`: hide title without resetting text.
    Hide,
    /// Action `4`: reset title text and timings.
    Reset,
}

/// Attribute modifier entry inside [`EntityProperty`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AttributeModifier {
    pub uuid: Uuid,
    pub amount: f64,
    pub operation: i8,
}

/// Entity attribute property inside `0x20 EntityProperties`.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityProperty {
    pub key: String,
    pub value: f64,
    pub modifiers: Vec<AttributeModifier>,
}

/// Mode for `0x3B ScoreboardObjective`.
#[repr(i8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ScoreboardObjectiveMode {
    Create = 0,
    Remove = 1,
    Update = 2,
}

impl ScoreboardObjectiveMode {
    pub const fn from_i8(val: i8) -> Option<Self> {
        match val {
            0 => Some(Self::Create),
            1 => Some(Self::Remove),
            2 => Some(Self::Update),
            _ => None,
        }
    }

    pub const fn as_i8(self) -> i8 {
        self as i8
    }
}

/// Action for `0x3C UpdateScore`.
#[repr(i8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum UpdateScoreAction {
    CreateOrUpdate = 0,
    Remove = 1,
}

impl UpdateScoreAction {
    pub const fn from_i8(val: i8) -> Option<Self> {
        match val {
            0 => Some(Self::CreateOrUpdate),
            1 => Some(Self::Remove),
            _ => None,
        }
    }

    pub const fn as_i8(self) -> i8 {
        self as i8
    }
}

/// Mode payload for `0x3E Teams` (Protocol 47).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TeamMode {
    /// Mode `0`: create team and add initial players.
    Create {
        display_name: String,
        prefix: String,
        suffix: String,
        friendly_fire: i8,
        name_tag_visibility: String,
        color: i8,
        players: Vec<String>,
    },
    /// Mode `1`: remove team.
    Remove,
    /// Mode `2`: update team display/prefix/suffix/flags.
    UpdateInfo {
        display_name: String,
        prefix: String,
        suffix: String,
        friendly_fire: i8,
        name_tag_visibility: String,
        color: i8,
    },
    /// Mode `3`: add players to existing team.
    AddPlayers(Vec<String>),
    /// Mode `4`: remove players from existing team.
    RemovePlayers(Vec<String>),
}

/// Returns the expected `VarInt` extra-data count for Protocol 47 `0x2A Particle`.
pub const fn particle_extra_data_len(particle_id: i32) -> usize {
    match particle_id {
        36 => 2,      // iconcrack
        37 | 38 => 1, // blockcrack, blockdust
        _ => 0,
    }
}

/// Clientbound packets in the `Play` state (Minecraft 1.8.9, Protocol 47).
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum PlayClientbound {
    /// `0x00` — Keep-alive challenge (`VarInt`, NOT `i64` in 1.8.9!).
    KeepAlive { keep_alive_id: i32 },
    /// `0x01` — Initial world join packet (`dimension` is `i8`).
    JoinGame {
        entity_id: EntityId,
        gamemode: GameMode,
        hardcore: bool,
        dimension: Dimension,
        difficulty: Difficulty,
        max_players: u8,
        level_type: String,
        reduced_debug_info: bool,
    },
    /// `0x02` — Chat / system / action-bar message.
    ChatMessage {
        message: ChatComponent,
        position: ChatPosition,
    },
    /// `0x03` — World age and time of day.
    TimeUpdate { world_age: i64, time_of_day: i64 },
    /// `0x04` — Entity held/armor equipment slot update.
    EntityEquipment {
        entity_id: EntityId,
        slot: i16,
        item: Slot,
    },
    /// `0x05` — World compass spawn position.
    SpawnPosition { location: BlockPos },
    /// `0x06` — Player health, food, and saturation.
    UpdateHealth {
        health: f32,
        food: i32,
        food_saturation: f32,
    },
    /// `0x07` — Dimension/gamemode respawn (`dimension` is `i32`, unlike `JoinGame`!).
    Respawn {
        dimension: Dimension,
        difficulty: Difficulty,
        gamemode: GameMode,
        level_type: String,
    },
    /// `0x08` — Teleports/synchronizes client position & look (NO `teleport_id` in 1.8.9!).
    PlayerPositionAndLook {
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        flags: u8,
    },
    /// `0x09` — Updates client's selected hotbar slot (`0..=8`).
    HeldItemChange { slot: i8 },
    /// `0x0B` — Plays an entity animation (`0`=swing arm, `1`=damage, `2`=leave bed, etc.).
    Animation { entity_id: EntityId, animation: u8 },
    /// `0x0C` — Spawns another player entity (`x/y/z` in fixed-point `coord * 32`).
    SpawnPlayer {
        entity_id: EntityId,
        player_uuid: Uuid,
        x: i32,
        y: i32,
        z: i32,
        yaw: i8,
        pitch: i8,
        current_item: i16,
        metadata: EntityMetadata,
    },
    /// `0x0D` Collect Item (`TakeItemEntity`).
    CollectItem {
        collected_entity_id: EntityId,
        collector_entity_id: EntityId,
        pickup_item_count: i32,
    },
    /// `0x0E` — Spawns a non-mob object/projectile/item entity (`velocity` written when `data > 0`).
    SpawnObject {
        entity_id: EntityId,
        kind: i8,
        x: i32,
        y: i32,
        z: i32,
        pitch: i8,
        yaw: i8,
        data: i32,
        velocity: Option<(i16, i16, i16)>,
    },
    /// `0x0F` — Spawns a mob / ArmorStand entity.
    SpawnMob {
        entity_id: EntityId,
        mob_type: u8,
        x: i32,
        y: i32,
        z: i32,
        yaw: i8,
        pitch: i8,
        head_pitch: i8,
        vx: i16,
        vy: i16,
        vz: i16,
        metadata: EntityMetadata,
    },
    /// `0x12` — Sets entity velocity in units of `1/8000` block/tick.
    EntityVelocity {
        entity_id: EntityId,
        velocity_x: i16,
        velocity_y: i16,
        velocity_z: i16,
    },
    /// `0x13` — Destroys one or more entities on the client.
    DestroyEntities { entity_ids: Vec<EntityId> },
    /// `0x15` — Relative entity movement (`i8` fixed-point deltas `delta * 32`).
    EntityRelativeMove {
        entity_id: EntityId,
        delta_x: i8,
        delta_y: i8,
        delta_z: i8,
        on_ground: bool,
    },
    /// `0x16` — Entity look rotation update.
    EntityLook {
        entity_id: EntityId,
        yaw: i8,
        pitch: i8,
        on_ground: bool,
    },
    /// `0x17` — Combined entity relative move and look rotation update.
    EntityLookAndRelativeMove {
        entity_id: EntityId,
        delta_x: i8,
        delta_y: i8,
        delta_z: i8,
        yaw: i8,
        pitch: i8,
        on_ground: bool,
    },
    /// `0x18` — Absolute entity teleport (`x/y/z` in fixed-point `coord * 32`).
    EntityTeleport {
        entity_id: EntityId,
        x: i32,
        y: i32,
        z: i32,
        yaw: i8,
        pitch: i8,
        on_ground: bool,
    },
    /// `0x19` — Updates an entity's head yaw angle.
    EntityHeadLook { entity_id: EntityId, head_yaw: i8 },
    /// `0x1A` — Triggers an entity status/event (hurt, death, iron golem attack, etc.).
    EntityStatus { entity_id: EntityId, status: i8 },
    /// `0x1B` — Attaches `entity_id` to `vehicle_id` (`-1` to detach; `leash = true` for lead).
    AttachEntity {
        entity_id: i32,
        vehicle_id: i32,
        leash: bool,
    },
    /// `0x1C` — Updates an entity's `DataWatcher` metadata.
    EntityMetadata {
        entity_id: EntityId,
        metadata: EntityMetadata,
    },
    /// `0x1D` — Applies a status/potion effect to an entity.
    EntityEffect {
        entity_id: EntityId,
        effect_id: i8,
        amplifier: i8,
        duration: i32,
        hide_particles: bool,
    },
    /// `0x1E` — Removes a status/potion effect from an entity.
    RemoveEntityEffect {
        entity_id: EntityId,
        effect_id: i8,
    },
    /// `0x1F` — Updates player experience bar, level, and total XP.
    SetExperience {
        experience_bar: f32,
        level: i32,
        total_experience: i32,
    },
    /// `0x20` — Sets entity attribute properties and modifiers.
    EntityProperties {
        entity_id: EntityId,
        properties: Vec<EntityProperty>,
    },
    /// `0x21` — Sends a single chunk column or chunk unload (`primary_bit_mask == 0`).
    ChunkData {
        chunk_x: i32,
        chunk_z: i32,
        ground_up_continuous: bool,
        primary_bit_mask: u16,
        data: Vec<u8>,
    },
    /// `0x22` — Batch block changes within a single chunk column.
    MultiBlockChange {
        chunk_x: i32,
        chunk_z: i32,
        records: Vec<BlockChangeRecord>,
    },
    /// `0x23` — Single block state change.
    BlockChange {
        location: BlockPos,
        block_state: BlockState,
    },
    /// `0x26` — Bulk chunk column transmission.
    MapChunkBulk {
        sky_light_sent: bool,
        columns: Vec<MapChunkColumn>,
    },
    /// `0x27` — Explosion effect, affected block offsets, and player knockback velocity.
    Explosion {
        x: f32,
        y: f32,
        z: f32,
        radius: f32,
        records: Vec<(i8, i8, i8)>,
        player_vx: f32,
        player_vy: f32,
        player_vz: f32,
    },
    /// `0x28` — World / Level event (e.g. `2002` splash potion / `2007` instant splash potion).
    Effect {
        effect_id: i32,
        location: BlockPos,
        data: i32,
        disable_relative_volume: bool,
    },
    /// `0x29` — Plays a named sound effect (`effect_*` are `coord * 8`).
    SoundEffect {
        sound_name: String,
        effect_x: i32,
        effect_y: i32,
        effect_z: i32,
        volume: f32,
        pitch: u8,
    },
    /// `0x2A` — Spawns particle effects.
    Particle {
        particle_id: i32,
        long_distance: bool,
        x: f32,
        y: f32,
        z: f32,
        offset_x: f32,
        offset_y: f32,
        offset_z: f32,
        particle_data: f32,
        count: i32,
        data: Vec<i32>,
    },
    /// `0x2B` — Game state notification (rain, gamemode change, demo, etc.).
    ChangeGameState { reason: u8, value: f32 },
    /// `0x2D` — Opens an inventory/chest GUI window (`entity_id` only for `"EntityHorse"`).
    OpenWindow {
        window_id: u8,
        window_type: String,
        window_title: ChatComponent,
        slot_count: u8,
        entity_id: Option<i32>,
    },
    /// `0x2E` — Forces an open inventory/GUI window to close.
    CloseWindow { window_id: u8 },
    /// `0x2F` — Updates a single inventory slot.
    SetSlot {
        window_id: i8,
        slot: i16,
        item: Slot,
    },
    /// `0x30` — Updates all slots in a window.
    WindowItems { window_id: u8, slots: Vec<Slot> },
    /// `0x31` — Updates a container/window property (enchanting table levels/clues/seed, furnace progress, etc.).
    WindowProperty {
        window_id: u8,
        property: i16,
        value: i16,
    },
    /// `0x32` — Confirms or rejects an inventory transaction (`1.8.9–1.16.5`; no-op on `1.17+`).
    ConfirmTransaction {
        window_id: i8,
        action_number: i16,
        accepted: bool,
    },
    /// Grim-style transaction ping (`ConfirmTransaction(0, id as i16, false)` on `< 755`,
    /// `CommonPing(id: i32)` on `1.17+` / `>= 755`).
    TransactionPing { id: i32 },
    /// `0x38` — Updates the player tab list.
    PlayerListItem(PlayerListAction),
    /// `0x39` — Synchronizes player abilities and speeds.
    PlayerAbilities(PlayerAbilities),
    /// `0x3A` — Sends tab-completion matches to the client.
    TabComplete { matches: Vec<String> },
    /// `0x3B` — Creates, updates, or removes a scoreboard objective.
    ScoreboardObjective {
        name: String,
        mode: ScoreboardObjectiveMode,
        value: Option<String>,
        kind: Option<String>,
    },
    /// `0x3C` — Updates or removes a score entry in a scoreboard objective.
    UpdateScore {
        score_name: String,
        action: UpdateScoreAction,
        objective_name: String,
        value: Option<i32>,
    },
    /// `0x3D` — Displays a scoreboard objective in a slot (`0=List, 1=Sidebar, 2=BelowName`).
    DisplayScoreboard { position: i8, score_name: String },
    /// `0x3E` — Creates, updates, removes, or modifies players in a scoreboard team.
    Teams { team_name: String, mode: TeamMode },
    /// `0x3F` — Custom plugin messaging channel (`data` is remaining packet bytes).
    PluginMessage { channel: String, data: Vec<u8> },
    /// `0x40` — Disconnects the client during Play with a JSON chat reason.
    Disconnect { reason: ChatComponent },
    /// `0x41` — Updates world difficulty display.
    ServerDifficulty { difficulty: Difficulty },
    /// `0x45` — Displays, configures, hides, or resets screen titles.
    Title(TitleAction),
    /// `0x47` — Sets the player tab list header and footer.
    PlayerListHeaderAndFooter {
        header: ChatComponent,
        footer: ChatComponent,
    },
    /// Acknowledge block change (`1.19+` only; no Protocol 47 wire ID).
    BlockChangedAck { sequence: i32 },
    /// Sets the client's chunk cache center (`1.14+` / `>= 477` only; no Protocol 47 wire ID).
    SetCenterChunk { chunk_x: i32, chunk_z: i32 },
    /// Sets the client's chunk cache view distance (`1.14+` / `>= 477` only; no Protocol 47 wire ID).
    UpdateViewDistance { view_distance: i32 },
    /// Marks the start of a chunk batch (`1.20.2+` / `>= 764` only; no Protocol 47 wire ID).
    ChunkBatchStart,
    /// Marks the end of a chunk batch (`1.20.2+` / `>= 764` only; no Protocol 47 wire ID).
    ChunkBatchFinished { batch_size: i32 },
    /// Echoes a Play-state `PingRequest` payload (`1.20.2+` / `>= 764` only; no Protocol 47 wire ID).
    PongResponse { payload: i64 },
    /// Sends Play-state registry tags (`1.13–1.20.1` / `393..=763` only; no-op on 1.8.9 and `1.20.2+`).
    UpdateTags,
    /// `0x21` — Chunk column data paired with parsed `.mca`/runtime block entities.
    ///
    /// On Protocol 47 `PacketEncode`, encodes the `0x21 ChunkData` payload; `VersionTranslator`
    /// emits follow-up `UpdateBlockEntity`/`UpdateSign` on `< 110` and inline chunk block entities on `>= 110`.
    ChunkDataWithBlockEntities {
        chunk_x: i32,
        chunk_z: i32,
        ground_up_continuous: bool,
        primary_bit_mask: u16,
        data: Vec<u8>,
        block_entities: Vec<WireBlockEntity>,
    },
    /// `0x35` — Updates block entity NBT data at `location` (Protocol 47 `action` `1..=11`).
    UpdateBlockEntity {
        location: BlockPos,
        action: u8,
        /// Standard Named NBT root compound bytes (`0x0A ... 0x00`), or empty (`0x00` null tag).
        nbt: Vec<u8>,
    },
    /// `0x24` — Triggers a block animation/action (chest lid, note block, piston, beacon, etc.).
    BlockAction {
        location: BlockPos,
        byte1: u8,
        byte2: u8,
        block_type: i32,
    },
    /// `0x33` — Updates the four chat lines of a sign block (`1.8.9–1.9.2`; converted to `UpdateBlockEntity` on `>= 110`).
    UpdateSign {
        location: BlockPos,
        lines: [ChatComponent; 4],
    },
}

impl PacketEncode for PlayClientbound {
    fn packet_id(&self) -> i32 {
        match self {
            Self::KeepAlive { .. } => 0x00,
            Self::JoinGame { .. } => 0x01,
            Self::ChatMessage { .. } => 0x02,
            Self::TimeUpdate { .. } => 0x03,
            Self::EntityEquipment { .. } => 0x04,
            Self::SpawnPosition { .. } => 0x05,
            Self::UpdateHealth { .. } => 0x06,
            Self::Respawn { .. } => 0x07,
            Self::PlayerPositionAndLook { .. } => 0x08,
            Self::HeldItemChange { .. } => 0x09,
            Self::Animation { .. } => 0x0B,
            Self::SpawnPlayer { .. } => 0x0C,
            Self::CollectItem { .. } => 0x0D,
            Self::SpawnObject { .. } => 0x0E,
            Self::SpawnMob { .. } => 0x0F,
            Self::EntityVelocity { .. } => 0x12,
            Self::DestroyEntities { .. } => 0x13,
            Self::EntityRelativeMove { .. } => 0x15,
            Self::EntityLook { .. } => 0x16,
            Self::EntityLookAndRelativeMove { .. } => 0x17,
            Self::EntityTeleport { .. } => 0x18,
            Self::EntityHeadLook { .. } => 0x19,
            Self::EntityStatus { .. } => 0x1A,
            Self::AttachEntity { .. } => 0x1B,
            Self::EntityMetadata { .. } => 0x1C,
            Self::EntityEffect { .. } => 0x1D,
            Self::RemoveEntityEffect { .. } => 0x1E,
            Self::SetExperience { .. } => 0x1F,
            Self::EntityProperties { .. } => 0x20,
            Self::ChunkData { .. } | Self::ChunkDataWithBlockEntities { .. } => 0x21,
            Self::MultiBlockChange { .. } => 0x22,
            Self::BlockChange { .. } => 0x23,
            Self::BlockAction { .. } => 0x24,
            Self::MapChunkBulk { .. } => 0x26,
            Self::Explosion { .. } => 0x27,
            Self::Effect { .. } => 0x28,
            Self::SoundEffect { .. } => 0x29,
            Self::Particle { .. } => 0x2A,
            Self::ChangeGameState { .. } => 0x2B,
            Self::OpenWindow { .. } => 0x2D,
            Self::CloseWindow { .. } => 0x2E,
            Self::SetSlot { .. } => 0x2F,
            Self::WindowItems { .. } => 0x30,
            Self::WindowProperty { .. } => 0x31,
            Self::ConfirmTransaction { .. } | Self::TransactionPing { .. } => 0x32,
            Self::UpdateSign { .. } => 0x33,
            Self::UpdateBlockEntity { .. } => 0x35,
            Self::PlayerListItem(_) => 0x38,
            Self::PlayerAbilities(_) => 0x39,
            Self::TabComplete { .. } => 0x3A,
            Self::ScoreboardObjective { .. } => 0x3B,
            Self::UpdateScore { .. } => 0x3C,
            Self::DisplayScoreboard { .. } => 0x3D,
            Self::Teams { .. } => 0x3E,
            Self::PluginMessage { .. } => 0x3F,
            Self::Disconnect { .. } => 0x40,
            Self::ServerDifficulty { .. } => 0x41,
            Self::Title(_) => 0x45,
            Self::PlayerListHeaderAndFooter { .. } => 0x47,
            // Modern-only variants; translated via `ClientboundPacketIds` on newer protocols.
            Self::BlockChangedAck { .. }
            | Self::SetCenterChunk { .. }
            | Self::UpdateViewDistance { .. }
            | Self::ChunkBatchStart
            | Self::ChunkBatchFinished { .. }
            | Self::PongResponse { .. }
            | Self::UpdateTags => 0x00,
        }
    }

    fn encode(&self, writer: &mut PacketWriter) {
        match self {
            Self::KeepAlive { keep_alive_id } => {
                writer.write_varint(*keep_alive_id);
            }
            Self::JoinGame {
                entity_id,
                gamemode,
                hardcore,
                dimension,
                difficulty,
                max_players,
                level_type,
                reduced_debug_info,
            } => {
                writer.write_i32(entity_id.0);
                let gm_byte = gamemode.as_u8() | if *hardcore { 0x08 } else { 0x00 };
                writer.write_u8(gm_byte);
                writer.write_i8(dimension.as_i8());
                writer.write_u8(difficulty.as_u8());
                writer.write_u8(*max_players);
                writer.write_string(level_type);
                writer.write_bool(*reduced_debug_info);
            }
            Self::ChatMessage { message, position } => {
                if *position == ChatPosition::ActionBar {
                    // MC-119145: Vanilla 1.8.9 ignores JSON style fields on ActionBar (position 2)
                    // and only renders legacy `§` formatting codes inside `{"text":"§..."}`.
                    let legacy = crate::multiversion::items::chat_component_to_legacy_str(message);
                    writer.write_string(&ChatComponent::text(legacy).to_json_string_legacy());
                } else {
                    writer.write_string(&message.to_json_string_legacy());
                }
                writer.write_u8(position.as_u8());
            }
            Self::TimeUpdate {
                world_age,
                time_of_day,
            } => {
                writer.write_i64(*world_age);
                writer.write_i64(*time_of_day);
            }
            Self::EntityEquipment {
                entity_id,
                slot,
                item,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i16(*slot);
                writer.write_slot(item);
            }
            Self::SpawnPosition { location } => {
                writer.write_position(*location);
            }
            Self::UpdateHealth {
                health,
                food,
                food_saturation,
            } => {
                writer.write_f32(*health);
                writer.write_varint(*food);
                writer.write_f32(*food_saturation);
            }
            Self::Respawn {
                dimension,
                difficulty,
                gamemode,
                level_type,
            } => {
                writer.write_i32(dimension.as_i8() as i32);
                writer.write_u8(difficulty.as_u8());
                writer.write_u8(gamemode.as_u8());
                writer.write_string(level_type);
            }
            Self::PlayerPositionAndLook {
                x,
                y,
                z,
                yaw,
                pitch,
                flags,
            } => {
                writer.write_f64(*x);
                writer.write_f64(*y);
                writer.write_f64(*z);
                writer.write_f32(*yaw);
                writer.write_f32(*pitch);
                writer.write_u8(*flags);
            }
            Self::HeldItemChange { slot } => {
                writer.write_i8(*slot);
            }
            Self::Animation {
                entity_id,
                animation,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_u8(*animation);
            }
            Self::SpawnPlayer {
                entity_id,
                player_uuid,
                x,
                y,
                z,
                yaw,
                pitch,
                current_item,
                metadata,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_uuid(player_uuid);
                writer.write_i32(*x);
                writer.write_i32(*y);
                writer.write_i32(*z);
                writer.write_i8(*yaw);
                writer.write_i8(*pitch);
                writer.write_i16(*current_item);
                metadata.encode(writer);
            }
            Self::CollectItem {
                collected_entity_id,
                collector_entity_id,
                pickup_item_count: _,
            } => {
                writer.write_varint(collected_entity_id.0);
                writer.write_varint(collector_entity_id.0);
            }
            Self::SpawnObject {
                entity_id,
                kind,
                x,
                y,
                z,
                pitch,
                yaw,
                data,
                velocity,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i8(*kind);
                writer.write_i32(*x);
                writer.write_i32(*y);
                writer.write_i32(*z);
                writer.write_i8(*pitch);
                writer.write_i8(*yaw);
                writer.write_i32(*data);
                if *data > 0 {
                    let (vx, vy, vz) = velocity.unwrap_or((0, 0, 0));
                    writer.write_i16(vx);
                    writer.write_i16(vy);
                    writer.write_i16(vz);
                }
            }
            Self::SpawnMob {
                entity_id,
                mob_type,
                x,
                y,
                z,
                yaw,
                pitch,
                head_pitch,
                vx,
                vy,
                vz,
                metadata,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_u8(*mob_type);
                writer.write_i32(*x);
                writer.write_i32(*y);
                writer.write_i32(*z);
                writer.write_i8(*yaw);
                writer.write_i8(*pitch);
                writer.write_i8(*head_pitch);
                writer.write_i16(*vx);
                writer.write_i16(*vy);
                writer.write_i16(*vz);
                metadata.encode(writer);
            }
            Self::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_y,
                velocity_z,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i16(*velocity_x);
                writer.write_i16(*velocity_y);
                writer.write_i16(*velocity_z);
            }
            Self::DestroyEntities { entity_ids } => {
                writer.write_varint(entity_ids.len() as i32);
                for id in entity_ids {
                    writer.write_varint(id.0);
                }
            }
            Self::EntityRelativeMove {
                entity_id,
                delta_x,
                delta_y,
                delta_z,
                on_ground,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i8(*delta_x);
                writer.write_i8(*delta_y);
                writer.write_i8(*delta_z);
                writer.write_bool(*on_ground);
            }
            Self::EntityLook {
                entity_id,
                yaw,
                pitch,
                on_ground,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i8(*yaw);
                writer.write_i8(*pitch);
                writer.write_bool(*on_ground);
            }
            Self::EntityLookAndRelativeMove {
                entity_id,
                delta_x,
                delta_y,
                delta_z,
                yaw,
                pitch,
                on_ground,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i8(*delta_x);
                writer.write_i8(*delta_y);
                writer.write_i8(*delta_z);
                writer.write_i8(*yaw);
                writer.write_i8(*pitch);
                writer.write_bool(*on_ground);
            }
            Self::EntityTeleport {
                entity_id,
                x,
                y,
                z,
                yaw,
                pitch,
                on_ground,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i32(*x);
                writer.write_i32(*y);
                writer.write_i32(*z);
                writer.write_i8(*yaw);
                writer.write_i8(*pitch);
                writer.write_bool(*on_ground);
            }
            Self::EntityHeadLook {
                entity_id,
                head_yaw,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i8(*head_yaw);
            }
            Self::EntityStatus { entity_id, status } => {
                writer.write_i32(entity_id.0);
                writer.write_i8(*status);
            }
            Self::AttachEntity {
                entity_id,
                vehicle_id,
                leash,
            } => {
                writer.write_i32(*entity_id);
                writer.write_i32(*vehicle_id);
                writer.write_bool(*leash);
            }
            Self::EntityMetadata {
                entity_id,
                metadata,
            } => {
                writer.write_varint(entity_id.0);
                metadata.encode(writer);
            }
            Self::EntityEffect {
                entity_id,
                effect_id,
                amplifier,
                duration,
                hide_particles,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i8(*effect_id);
                writer.write_i8(*amplifier);
                writer.write_varint(*duration);
                // MC 1.8.9 (`S1DPacketEntityEffect`): wire byte `1` = show particles, `0` = hide particles.
                writer.write_bool(!*hide_particles);
            }
            Self::RemoveEntityEffect {
                entity_id,
                effect_id,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i8(*effect_id);
            }
            Self::SetExperience {
                experience_bar,
                level,
                total_experience,
            } => {
                writer.write_f32(*experience_bar);
                writer.write_varint(*level);
                writer.write_varint(*total_experience);
            }
            Self::EntityProperties {
                entity_id,
                properties,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_i32(properties.len() as i32);
                for prop in properties {
                    writer.write_string(&prop.key);
                    writer.write_f64(prop.value);
                    writer.write_varint(prop.modifiers.len() as i32);
                    for m in &prop.modifiers {
                        writer.write_uuid(&m.uuid);
                        writer.write_f64(m.amount);
                        writer.write_i8(m.operation);
                    }
                }
            }
            Self::ChunkData {
                chunk_x,
                chunk_z,
                ground_up_continuous,
                primary_bit_mask,
                data,
            }
            | Self::ChunkDataWithBlockEntities {
                chunk_x,
                chunk_z,
                ground_up_continuous,
                primary_bit_mask,
                data,
                block_entities: _,
            } => {
                writer.write_i32(*chunk_x);
                writer.write_i32(*chunk_z);
                writer.write_bool(*ground_up_continuous);
                writer.write_u16(*primary_bit_mask);
                writer.write_byte_array(data);
            }
            Self::MultiBlockChange {
                chunk_x,
                chunk_z,
                records,
            } => {
                writer.write_i32(*chunk_x);
                writer.write_i32(*chunk_z);
                writer.write_varint(records.len() as i32);
                for rec in records {
                    writer.write_u8(rec.horizontal_pos);
                    writer.write_u8(rec.y);
                    writer.write_varint(rec.block_state.0 as i32);
                }
            }
            Self::BlockChange {
                location,
                block_state,
            } => {
                writer.write_position(*location);
                writer.write_varint(block_state.0 as i32);
            }
            Self::MapChunkBulk {
                sky_light_sent,
                columns,
            } => {
                writer.write_bool(*sky_light_sent);
                writer.write_varint(columns.len() as i32);
                for col in columns {
                    writer.write_i32(col.chunk_x);
                    writer.write_i32(col.chunk_z);
                    writer.write_u16(col.primary_bit_mask);
                }
                for col in columns {
                    writer.write_bytes(&col.data);
                }
            }
            Self::Explosion {
                x,
                y,
                z,
                radius,
                records,
                player_vx,
                player_vy,
                player_vz,
            } => {
                writer.write_f32(*x);
                writer.write_f32(*y);
                writer.write_f32(*z);
                writer.write_f32(*radius);
                writer.write_i32(records.len() as i32);
                for &(dx, dy, dz) in records {
                    writer.write_i8(dx);
                    writer.write_i8(dy);
                    writer.write_i8(dz);
                }
                writer.write_f32(*player_vx);
                writer.write_f32(*player_vy);
                writer.write_f32(*player_vz);
            }
            Self::Effect {
                effect_id,
                location,
                data,
                disable_relative_volume,
            } => {
                writer.write_i32(*effect_id);
                writer.write_position(*location);
                writer.write_i32(*data);
                writer.write_bool(*disable_relative_volume);
            }
            Self::SoundEffect {
                sound_name,
                effect_x,
                effect_y,
                effect_z,
                volume,
                pitch,
            } => {
                writer.write_string(sound_name);
                writer.write_i32(*effect_x);
                writer.write_i32(*effect_y);
                writer.write_i32(*effect_z);
                writer.write_f32(*volume);
                writer.write_u8(*pitch);
            }
            Self::Particle {
                particle_id,
                long_distance,
                x,
                y,
                z,
                offset_x,
                offset_y,
                offset_z,
                particle_data,
                count,
                data,
            } => {
                writer.write_i32(*particle_id);
                writer.write_bool(*long_distance);
                writer.write_f32(*x);
                writer.write_f32(*y);
                writer.write_f32(*z);
                writer.write_f32(*offset_x);
                writer.write_f32(*offset_y);
                writer.write_f32(*offset_z);
                writer.write_f32(*particle_data);
                writer.write_i32(*count);
                let expected = particle_extra_data_len(*particle_id);
                for i in 0..expected {
                    let val = match (*particle_id, i) {
                        (36, 0) => match data.first().copied() {
                            Some(id) if id > 0 => id,
                            _ => 1,
                        },
                        (37 | 38, 0) => data.first().copied().unwrap_or(1),
                        _ => data.get(i).copied().unwrap_or(0),
                    };
                    writer.write_varint(val);
                }
            }
            Self::ChangeGameState { reason, value } => {
                writer.write_u8(*reason);
                writer.write_f32(*value);
            }
            Self::OpenWindow {
                window_id,
                window_type,
                window_title,
                slot_count,
                entity_id,
            } => {
                writer.write_u8(*window_id);
                writer.write_string(window_type);
                writer.write_string(&window_title.to_json_string_legacy());
                writer.write_u8(*slot_count);
                if window_type == "EntityHorse" {
                    writer.write_i32(entity_id.unwrap_or(0));
                }
            }
            Self::CloseWindow { window_id } => {
                writer.write_u8(*window_id);
            }
            Self::SetSlot {
                window_id,
                slot,
                item,
            } => {
                writer.write_i8(*window_id);
                writer.write_i16(*slot);
                writer.write_slot(item);
            }
            Self::WindowItems { window_id, slots } => {
                writer.write_u8(*window_id);
                writer.write_i16(slots.len() as i16);
                for slot in slots {
                    writer.write_slot(slot);
                }
            }
            Self::WindowProperty {
                window_id,
                property,
                value,
            } => {
                writer.write_u8(*window_id);
                writer.write_i16(*property);
                writer.write_i16(*value);
            }
            Self::ConfirmTransaction {
                window_id,
                action_number,
                accepted,
            } => {
                writer.write_i8(*window_id);
                writer.write_i16(*action_number);
                writer.write_bool(*accepted);
            }
            Self::TransactionPing { id } => {
                writer.write_i8(0);
                writer.write_i16(*id as i16);
                writer.write_bool(false);
            }
            Self::PlayerListItem(action) => encode_player_list_item(writer, action),
            Self::PlayerAbilities(abilities) => {
                writer.write_u8(abilities.flags_byte());
                writer.write_f32(abilities.flying_speed);
                writer.write_f32(abilities.walking_speed);
            }
            Self::TabComplete { matches } => {
                writer.write_varint(matches.len() as i32);
                for m in matches {
                    writer.write_string(m);
                }
            }
            Self::ScoreboardObjective {
                name,
                mode,
                value,
                kind,
            } => {
                writer.write_string(clamp_utf16_no_trailing_section(name, 16));
                writer.write_i8(mode.as_i8());
                if *mode != ScoreboardObjectiveMode::Remove {
                    writer.write_string(clamp_utf16_no_trailing_section(
                        value.as_deref().unwrap_or(""),
                        32,
                    ));
                    writer.write_string(clamp_utf16_no_trailing_section(
                        kind.as_deref().unwrap_or("integer"),
                        16,
                    ));
                }
            }
            Self::UpdateScore {
                score_name,
                action,
                objective_name,
                value,
            } => {
                writer.write_string(clamp_utf16_no_trailing_section(score_name, 40));
                writer.write_i8(action.as_i8());
                writer.write_string(clamp_utf16_no_trailing_section(objective_name, 16));
                if *action == UpdateScoreAction::CreateOrUpdate {
                    writer.write_varint(value.unwrap_or(0));
                }
            }
            Self::DisplayScoreboard {
                position,
                score_name,
            } => {
                writer.write_i8(*position);
                writer.write_string(clamp_utf16_no_trailing_section(score_name, 16));
            }
            Self::Teams { team_name, mode } => encode_teams(writer, team_name, mode),
            Self::PluginMessage { channel, data } => {
                writer.write_string(channel);
                // Protocol 47 invariant: data is remaining bytes without a VarInt length prefix.
                writer.write_bytes(data);
            }
            Self::Disconnect { reason } => {
                writer.write_string(&reason.to_json_string_legacy());
            }
            Self::ServerDifficulty { difficulty } => {
                writer.write_u8(difficulty.as_u8());
            }
            Self::Title(action) => match action {
                TitleAction::SetTitle(text) => {
                    writer.write_varint(0);
                    writer.write_string(&text.to_json_string_legacy());
                }
                TitleAction::SetSubtitle(text) => {
                    writer.write_varint(1);
                    writer.write_string(&text.to_json_string_legacy());
                }
                TitleAction::SetTimes {
                    fade_in,
                    stay,
                    fade_out,
                } => {
                    writer.write_varint(2);
                    writer.write_i32(*fade_in);
                    writer.write_i32(*stay);
                    writer.write_i32(*fade_out);
                }
                TitleAction::Hide => {
                    writer.write_varint(3);
                }
                TitleAction::Reset => {
                    writer.write_varint(4);
                }
            },
            Self::PlayerListHeaderAndFooter { header, footer } => {
                writer.write_string(&header.to_json_string_legacy());
                writer.write_string(&footer.to_json_string_legacy());
            }
            Self::BlockChangedAck { sequence } => {
                writer.write_varint(*sequence);
            }
            Self::SetCenterChunk { chunk_x, chunk_z } => {
                writer.write_varint(*chunk_x);
                writer.write_varint(*chunk_z);
            }
            Self::UpdateViewDistance { view_distance } => {
                writer.write_varint(*view_distance);
            }
            Self::ChunkBatchStart => {}
            Self::ChunkBatchFinished { batch_size } => {
                writer.write_varint(*batch_size);
            }
            Self::PongResponse { payload } => {
                writer.write_i64(*payload);
            }
            Self::UpdateTags => {}
            Self::UpdateBlockEntity {
                location,
                action,
                nbt,
            } => {
                writer.write_position(*location);
                writer.write_u8(*action);
                if nbt.is_empty() {
                    writer.write_u8(0x00);
                } else {
                    writer.write_bytes(nbt);
                }
            }
            Self::BlockAction {
                location,
                byte1,
                byte2,
                block_type,
            } => {
                writer.write_position(*location);
                writer.write_u8(*byte1);
                writer.write_u8(*byte2);
                writer.write_varint(*block_type);
            }
            Self::UpdateSign { location, lines } => {
                writer.write_position(*location);
                for line in lines {
                    writer.write_string(&line.to_json_string_legacy());
                }
            }
        }
    }
}

impl PacketDecode for PlayClientbound {
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match packet_id {
            0x00 => Ok(Self::KeepAlive {
                keep_alive_id: reader.read_varint()?,
            }),
            0x01 => {
                let entity_id = EntityId(reader.read_i32()?);
                let raw_gm = reader.read_u8()?;
                let hardcore = (raw_gm & 0x08) != 0;
                let gamemode = GameMode::from_u8(raw_gm & 0x03).ok_or(
                    ProtocolError::InvalidEnumValue {
                        name: "GameMode",
                        value: raw_gm as i64,
                    },
                )?;
                let raw_dim = reader.read_i8()?;
                let dimension =
                    Dimension::from_i8(raw_dim).ok_or(ProtocolError::InvalidEnumValue {
                        name: "Dimension",
                        value: raw_dim as i64,
                    })?;
                let raw_diff = reader.read_u8()?;
                let difficulty =
                    Difficulty::from_u8(raw_diff).ok_or(ProtocolError::InvalidEnumValue {
                        name: "Difficulty",
                        value: raw_diff as i64,
                    })?;
                let max_players = reader.read_u8()?;
                let level_type = reader.read_string()?;
                let reduced_debug_info = reader.read_bool()?;
                Ok(Self::JoinGame {
                    entity_id,
                    gamemode,
                    hardcore,
                    dimension,
                    difficulty,
                    max_players,
                    level_type,
                    reduced_debug_info,
                })
            }
            0x02 => {
                let mut message = ChatComponent::from_json_str(&reader.read_string()?)?;
                let raw_pos = reader.read_u8()?;
                let position =
                    ChatPosition::from_u8(raw_pos).ok_or(ProtocolError::InvalidEnumValue {
                        name: "ChatPosition",
                        value: raw_pos as i64,
                    })?;
                if position == ChatPosition::ActionBar
                    && message.translate.is_none()
                    && message.color.is_none()
                    && message.hex_color.is_none()
                    && message.bold.is_none()
                    && message.italic.is_none()
                    && message.underlined.is_none()
                    && message.strikethrough.is_none()
                    && message.obfuscated.is_none()
                    && message.insertion.is_none()
                    && message.click_event.is_none()
                    && message.hover_event.is_none()
                    && message.extra.is_empty()
                {
                    if let Some(ref text) = message.text {
                        if text.contains('§') {
                            message = ChatComponent::from_legacy_str(text);
                        }
                    }
                }
                Ok(Self::ChatMessage { message, position })
            }
            0x03 => Ok(Self::TimeUpdate {
                world_age: reader.read_i64()?,
                time_of_day: reader.read_i64()?,
            }),
            0x04 => Ok(Self::EntityEquipment {
                entity_id: EntityId(reader.read_varint()?),
                slot: reader.read_i16()?,
                item: reader.read_slot()?,
            }),
            0x05 => Ok(Self::SpawnPosition {
                location: reader.read_position()?,
            }),
            0x06 => Ok(Self::UpdateHealth {
                health: reader.read_f32()?,
                food: reader.read_varint()?,
                food_saturation: reader.read_f32()?,
            }),
            0x07 => {
                let raw_dim = reader.read_i32()?;
                let dimension = i8::try_from(raw_dim)
                    .ok()
                    .and_then(Dimension::from_i8)
                    .ok_or(ProtocolError::InvalidEnumValue {
                        name: "Dimension",
                        value: raw_dim as i64,
                    })?;
                let raw_diff = reader.read_u8()?;
                let difficulty =
                    Difficulty::from_u8(raw_diff).ok_or(ProtocolError::InvalidEnumValue {
                        name: "Difficulty",
                        value: raw_diff as i64,
                    })?;
                let raw_gm = reader.read_u8()?;
                let gamemode =
                    GameMode::from_u8(raw_gm & 0x03).ok_or(ProtocolError::InvalidEnumValue {
                        name: "GameMode",
                        value: raw_gm as i64,
                    })?;
                let level_type = reader.read_string()?;
                Ok(Self::Respawn {
                    dimension,
                    difficulty,
                    gamemode,
                    level_type,
                })
            }
            0x08 => Ok(Self::PlayerPositionAndLook {
                x: reader.read_f64()?,
                y: reader.read_f64()?,
                z: reader.read_f64()?,
                yaw: reader.read_f32()?,
                pitch: reader.read_f32()?,
                flags: reader.read_u8()?,
            }),
            0x09 => Ok(Self::HeldItemChange {
                slot: reader.read_i8()?,
            }),
            0x0B => Ok(Self::Animation {
                entity_id: EntityId(reader.read_varint()?),
                animation: reader.read_u8()?,
            }),
            0x0C => Ok(Self::SpawnPlayer {
                entity_id: EntityId(reader.read_varint()?),
                player_uuid: reader.read_uuid()?,
                x: reader.read_i32()?,
                y: reader.read_i32()?,
                z: reader.read_i32()?,
                yaw: reader.read_i8()?,
                pitch: reader.read_i8()?,
                current_item: reader.read_i16()?,
                metadata: EntityMetadata::decode(reader)?,
            }),
            0x0D => Ok(Self::CollectItem {
                collected_entity_id: EntityId(reader.read_varint()?),
                collector_entity_id: EntityId(reader.read_varint()?),
                pickup_item_count: 1,
            }),
            0x0E => {
                let entity_id = EntityId(reader.read_varint()?);
                let kind = reader.read_i8()?;
                let x = reader.read_i32()?;
                let y = reader.read_i32()?;
                let z = reader.read_i32()?;
                let pitch = reader.read_i8()?;
                let yaw = reader.read_i8()?;
                let data = reader.read_i32()?;
                let velocity = if data > 0 {
                    Some((reader.read_i16()?, reader.read_i16()?, reader.read_i16()?))
                } else {
                    None
                };
                Ok(Self::SpawnObject {
                    entity_id,
                    kind,
                    x,
                    y,
                    z,
                    pitch,
                    yaw,
                    data,
                    velocity,
                })
            }
            0x0F => Ok(Self::SpawnMob {
                entity_id: EntityId(reader.read_varint()?),
                mob_type: reader.read_u8()?,
                x: reader.read_i32()?,
                y: reader.read_i32()?,
                z: reader.read_i32()?,
                yaw: reader.read_i8()?,
                pitch: reader.read_i8()?,
                head_pitch: reader.read_i8()?,
                vx: reader.read_i16()?,
                vy: reader.read_i16()?,
                vz: reader.read_i16()?,
                metadata: EntityMetadata::decode(reader)?,
            }),
            0x12 => Ok(Self::EntityVelocity {
                entity_id: EntityId(reader.read_varint()?),
                velocity_x: reader.read_i16()?,
                velocity_y: reader.read_i16()?,
                velocity_z: reader.read_i16()?,
            }),
            0x13 => {
                let count = read_count(reader)?;
                let mut entity_ids = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    entity_ids.push(EntityId(reader.read_varint()?));
                }
                Ok(Self::DestroyEntities { entity_ids })
            }
            0x15 => Ok(Self::EntityRelativeMove {
                entity_id: EntityId(reader.read_varint()?),
                delta_x: reader.read_i8()?,
                delta_y: reader.read_i8()?,
                delta_z: reader.read_i8()?,
                on_ground: reader.read_bool()?,
            }),
            0x16 => Ok(Self::EntityLook {
                entity_id: EntityId(reader.read_varint()?),
                yaw: reader.read_i8()?,
                pitch: reader.read_i8()?,
                on_ground: reader.read_bool()?,
            }),
            0x17 => Ok(Self::EntityLookAndRelativeMove {
                entity_id: EntityId(reader.read_varint()?),
                delta_x: reader.read_i8()?,
                delta_y: reader.read_i8()?,
                delta_z: reader.read_i8()?,
                yaw: reader.read_i8()?,
                pitch: reader.read_i8()?,
                on_ground: reader.read_bool()?,
            }),
            0x18 => Ok(Self::EntityTeleport {
                entity_id: EntityId(reader.read_varint()?),
                x: reader.read_i32()?,
                y: reader.read_i32()?,
                z: reader.read_i32()?,
                yaw: reader.read_i8()?,
                pitch: reader.read_i8()?,
                on_ground: reader.read_bool()?,
            }),
            0x19 => Ok(Self::EntityHeadLook {
                entity_id: EntityId(reader.read_varint()?),
                head_yaw: reader.read_i8()?,
            }),
            0x1A => Ok(Self::EntityStatus {
                entity_id: EntityId(reader.read_i32()?),
                status: reader.read_i8()?,
            }),
            0x1B => Ok(Self::AttachEntity {
                entity_id: reader.read_i32()?,
                vehicle_id: reader.read_i32()?,
                leash: reader.read_bool()?,
            }),
            0x1C => Ok(Self::EntityMetadata {
                entity_id: EntityId(reader.read_varint()?),
                metadata: EntityMetadata::decode(reader)?,
            }),
            0x1D => Ok(Self::EntityEffect {
                entity_id: EntityId(reader.read_varint()?),
                effect_id: reader.read_i8()?,
                amplifier: reader.read_i8()?,
                duration: reader.read_varint()?,
                // MC 1.8.9 wire byte `1` = show particles, `0` = hide particles.
                hide_particles: !reader.read_bool()?,
            }),
            0x1E => Ok(Self::RemoveEntityEffect {
                entity_id: EntityId(reader.read_varint()?),
                effect_id: reader.read_i8()?,
            }),
            0x1F => Ok(Self::SetExperience {
                experience_bar: reader.read_f32()?,
                level: reader.read_varint()?,
                total_experience: reader.read_varint()?,
            }),
            0x20 => {
                let entity_id = EntityId(reader.read_varint()?);
                let prop_count = reader.read_i32()?;
                if prop_count < 0 {
                    return Err(ProtocolError::NegativeLength(prop_count));
                }
                let mut properties = Vec::with_capacity((prop_count as usize).min(256));
                for _ in 0..prop_count {
                    let key = reader.read_string()?;
                    let value = reader.read_f64()?;
                    let mod_count = read_count(reader)?;
                    let mut modifiers = Vec::with_capacity(mod_count.min(256));
                    for _ in 0..mod_count {
                        modifiers.push(AttributeModifier {
                            uuid: reader.read_uuid()?,
                            amount: reader.read_f64()?,
                            operation: reader.read_i8()?,
                        });
                    }
                    properties.push(EntityProperty {
                        key,
                        value,
                        modifiers,
                    });
                }
                Ok(Self::EntityProperties {
                    entity_id,
                    properties,
                })
            }
            0x21 => Ok(Self::ChunkData {
                chunk_x: reader.read_i32()?,
                chunk_z: reader.read_i32()?,
                ground_up_continuous: reader.read_bool()?,
                primary_bit_mask: reader.read_u16()?,
                data: reader.read_byte_array()?,
            }),
            0x22 => {
                let chunk_x = reader.read_i32()?;
                let chunk_z = reader.read_i32()?;
                let count = read_count(reader)?;
                let mut records = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    let horizontal_pos = reader.read_u8()?;
                    let y = reader.read_u8()?;
                    let state_raw = reader.read_varint()?;
                    let state_u16 =
                        u16::try_from(state_raw).map_err(|_| ProtocolError::InvalidEnumValue {
                            name: "BlockState",
                            value: state_raw as i64,
                        })?;
                    records.push(BlockChangeRecord {
                        horizontal_pos,
                        y,
                        block_state: BlockState(state_u16),
                    });
                }
                Ok(Self::MultiBlockChange {
                    chunk_x,
                    chunk_z,
                    records,
                })
            }
            0x23 => {
                let location = reader.read_position()?;
                let state_raw = reader.read_varint()?;
                let state_u16 =
                    u16::try_from(state_raw).map_err(|_| ProtocolError::InvalidEnumValue {
                        name: "BlockState",
                        value: state_raw as i64,
                    })?;
                Ok(Self::BlockChange {
                    location,
                    block_state: BlockState(state_u16),
                })
            }
            0x26 => {
                let sky_light_sent = reader.read_bool()?;
                let count = read_count(reader)?;
                let mut metas = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    let chunk_x = reader.read_i32()?;
                    let chunk_z = reader.read_i32()?;
                    let primary_bit_mask = reader.read_u16()?;
                    metas.push((chunk_x, chunk_z, primary_bit_mask));
                }
                let bytes_per_section = 8192 + 2048 + if sky_light_sent { 2048 } else { 0 };
                let mut columns = Vec::with_capacity(metas.len());
                for (chunk_x, chunk_z, primary_bit_mask) in metas {
                    let sections = primary_bit_mask.count_ones() as usize;
                    let data_len = sections * bytes_per_section + 256;
                    let data = reader.read_vec(data_len)?;
                    columns.push(MapChunkColumn {
                        chunk_x,
                        chunk_z,
                        primary_bit_mask,
                        data,
                    });
                }
                Ok(Self::MapChunkBulk {
                    sky_light_sent,
                    columns,
                })
            }
            0x24 => Ok(Self::BlockAction {
                location: reader.read_position()?,
                byte1: reader.read_u8()?,
                byte2: reader.read_u8()?,
                block_type: reader.read_varint()?,
            }),
            0x27 => {
                let x = reader.read_f32()?;
                let y = reader.read_f32()?;
                let z = reader.read_f32()?;
                let radius = reader.read_f32()?;
                let count = reader.read_i32()?;
                if count < 0 {
                    return Err(ProtocolError::NegativeLength(count));
                }
                let mut records = Vec::with_capacity((count as usize).min(65536));
                for _ in 0..count {
                    records.push((reader.read_i8()?, reader.read_i8()?, reader.read_i8()?));
                }
                let player_vx = reader.read_f32()?;
                let player_vy = reader.read_f32()?;
                let player_vz = reader.read_f32()?;
                Ok(Self::Explosion {
                    x,
                    y,
                    z,
                    radius,
                    records,
                    player_vx,
                    player_vy,
                    player_vz,
                })
            }
            0x28 => Ok(Self::Effect {
                effect_id: reader.read_i32()?,
                location: reader.read_position()?,
                data: reader.read_i32()?,
                disable_relative_volume: reader.read_bool()?,
            }),
            0x29 => Ok(Self::SoundEffect {
                sound_name: reader.read_string()?,
                effect_x: reader.read_i32()?,
                effect_y: reader.read_i32()?,
                effect_z: reader.read_i32()?,
                volume: reader.read_f32()?,
                pitch: reader.read_u8()?,
            }),
            0x2A => {
                let particle_id = reader.read_i32()?;
                let long_distance = reader.read_bool()?;
                let x = reader.read_f32()?;
                let y = reader.read_f32()?;
                let z = reader.read_f32()?;
                let offset_x = reader.read_f32()?;
                let offset_y = reader.read_f32()?;
                let offset_z = reader.read_f32()?;
                let particle_data = reader.read_f32()?;
                let count = reader.read_i32()?;
                let extra_len = particle_extra_data_len(particle_id);
                let mut data = Vec::with_capacity(extra_len);
                for _ in 0..extra_len {
                    data.push(reader.read_varint()?);
                }
                Ok(Self::Particle {
                    particle_id,
                    long_distance,
                    x,
                    y,
                    z,
                    offset_x,
                    offset_y,
                    offset_z,
                    particle_data,
                    count,
                    data,
                })
            }
            0x2B => Ok(Self::ChangeGameState {
                reason: reader.read_u8()?,
                value: reader.read_f32()?,
            }),
            0x2D => {
                let window_id = reader.read_u8()?;
                let window_type = reader.read_string()?;
                let window_title = ChatComponent::from_json_str(&reader.read_string()?)?;
                let slot_count = reader.read_u8()?;
                let entity_id = if window_type == "EntityHorse" {
                    Some(reader.read_i32()?)
                } else {
                    None
                };
                Ok(Self::OpenWindow {
                    window_id,
                    window_type,
                    window_title,
                    slot_count,
                    entity_id,
                })
            }
            0x2E => Ok(Self::CloseWindow {
                window_id: reader.read_u8()?,
            }),
            0x2F => Ok(Self::SetSlot {
                window_id: reader.read_i8()?,
                slot: reader.read_i16()?,
                item: reader.read_slot()?,
            }),
            0x30 => {
                let window_id = reader.read_u8()?;
                let count = reader.read_i16()?;
                if count < 0 {
                    return Err(ProtocolError::NegativeLength(count as i32));
                }
                let mut slots = Vec::with_capacity((count as usize).min(256));
                for _ in 0..count {
                    slots.push(reader.read_slot()?);
                }
                Ok(Self::WindowItems { window_id, slots })
            }
            0x31 => Ok(Self::WindowProperty {
                window_id: reader.read_u8()?,
                property: reader.read_i16()?,
                value: reader.read_i16()?,
            }),
            0x32 => Ok(Self::ConfirmTransaction {
                window_id: reader.read_i8()?,
                action_number: reader.read_i16()?,
                accepted: reader.read_bool()?,
            }),
            0x33 => {
                let location = reader.read_position()?;
                let l0 = ChatComponent::from_json_str(&reader.read_string()?)?;
                let l1 = ChatComponent::from_json_str(&reader.read_string()?)?;
                let l2 = ChatComponent::from_json_str(&reader.read_string()?)?;
                let l3 = ChatComponent::from_json_str(&reader.read_string()?)?;
                Ok(Self::UpdateSign {
                    location,
                    lines: [l0, l1, l2, l3],
                })
            }
            0x35 => {
                let location = reader.read_position()?;
                let action = reader.read_u8()?;
                let tag = reader.read_u8()?;
                let nbt = if tag == 0x00 {
                    Vec::new()
                } else if tag == 0x0A {
                    let name_len = reader.read_u16()? as usize;
                    let name_bytes = reader.read_bytes(name_len)?;
                    let name = crate::varint::decode_modified_utf8(name_bytes)
                        .map_err(ProtocolError::InvalidNbt)?;
                    let entries =
                        crate::multiversion::nbt_text::read_compound_entries(reader, 0)?;
                    crate::multiversion::nbt_text::NbtValue::encode_named_compound(&name, &entries)
                } else {
                    return Err(ProtocolError::InvalidNbt(format!(
                        "expected TAG_Compound (0x0A) or TAG_End (0x00) in UpdateBlockEntity, got 0x{tag:02X}"
                    )));
                };
                Ok(Self::UpdateBlockEntity {
                    location,
                    action,
                    nbt,
                })
            }
            0x38 => Ok(Self::PlayerListItem(decode_player_list_item(reader)?)),
            0x39 => {
                let flags = reader.read_u8()?;
                let flying_speed = reader.read_f32()?;
                let walking_speed = reader.read_f32()?;
                Ok(Self::PlayerAbilities(PlayerAbilities::from_flags_byte(
                    flags,
                    flying_speed,
                    walking_speed,
                )))
            }
            0x3A => {
                let count = read_count(reader)?;
                let mut matches = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    matches.push(reader.read_string()?);
                }
                Ok(Self::TabComplete { matches })
            }
            0x3B => {
                let name = reader.read_string()?;
                let raw_mode = reader.read_i8()?;
                let mode = ScoreboardObjectiveMode::from_i8(raw_mode).ok_or(
                    ProtocolError::InvalidEnumValue {
                        name: "ScoreboardObjectiveMode",
                        value: raw_mode as i64,
                    },
                )?;
                let (value, kind) = if mode != ScoreboardObjectiveMode::Remove {
                    (Some(reader.read_string()?), Some(reader.read_string()?))
                } else {
                    (None, None)
                };
                Ok(Self::ScoreboardObjective {
                    name,
                    mode,
                    value,
                    kind,
                })
            }
            0x3C => {
                let score_name = reader.read_string()?;
                let raw_action = reader.read_i8()?;
                let action = UpdateScoreAction::from_i8(raw_action).ok_or(
                    ProtocolError::InvalidEnumValue {
                        name: "UpdateScoreAction",
                        value: raw_action as i64,
                    },
                )?;
                let objective_name = reader.read_string()?;
                let value = if action == UpdateScoreAction::CreateOrUpdate {
                    Some(reader.read_varint()?)
                } else {
                    None
                };
                Ok(Self::UpdateScore {
                    score_name,
                    action,
                    objective_name,
                    value,
                })
            }
            0x3D => Ok(Self::DisplayScoreboard {
                position: reader.read_i8()?,
                score_name: reader.read_string()?,
            }),
            0x3E => decode_teams(reader),
            0x3F => Ok(Self::PluginMessage {
                channel: reader.read_string()?,
                data: reader.read_remaining_vec(),
            }),
            0x40 => Ok(Self::Disconnect {
                reason: ChatComponent::from_json_str(&reader.read_string()?)?,
            }),
            0x41 => {
                let raw_diff = reader.read_u8()?;
                let difficulty =
                    Difficulty::from_u8(raw_diff).ok_or(ProtocolError::InvalidEnumValue {
                        name: "Difficulty",
                        value: raw_diff as i64,
                    })?;
                Ok(Self::ServerDifficulty { difficulty })
            }
            0x45 => {
                let action_id = reader.read_varint()?;
                let action = match action_id {
                    0 => TitleAction::SetTitle(ChatComponent::from_json_str(&reader.read_string()?)?),
                    1 => {
                        TitleAction::SetSubtitle(ChatComponent::from_json_str(&reader.read_string()?)?)
                    }
                    2 => TitleAction::SetTimes {
                        fade_in: reader.read_i32()?,
                        stay: reader.read_i32()?,
                        fade_out: reader.read_i32()?,
                    },
                    3 => TitleAction::Hide,
                    4 => TitleAction::Reset,
                    other => {
                        return Err(ProtocolError::InvalidEnumValue {
                            name: "TitleAction",
                            value: other as i64,
                        });
                    }
                };
                Ok(Self::Title(action))
            }
            0x47 => Ok(Self::PlayerListHeaderAndFooter {
                header: ChatComponent::from_json_str(&reader.read_string()?)?,
                footer: ChatComponent::from_json_str(&reader.read_string()?)?,
            }),
            id => Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Play,
                id,
            }),
        }
    }
}

fn read_count(reader: &mut PacketReader<'_>) -> Result<usize, ProtocolError> {
    let raw = reader.read_varint()?;
    if raw < 0 {
        return Err(ProtocolError::NegativeLength(raw));
    }
    Ok(raw as usize)
}

fn encode_player_list_item(writer: &mut PacketWriter, action: &PlayerListAction) {
    match action {
        PlayerListAction::AddPlayer(entries) => {
            writer.write_varint(0);
            writer.write_varint(entries.len() as i32);
            for e in entries {
                writer.write_uuid(&e.profile.uuid);
                writer.write_string(&e.profile.name);
                writer.write_varint(e.profile.properties.len() as i32);
                for prop in &e.profile.properties {
                    writer.write_string(&prop.name);
                    writer.write_string(&prop.value);
                    match &prop.signature {
                        Some(sig) => {
                            writer.write_bool(true);
                            writer.write_string(sig);
                        }
                        None => writer.write_bool(false),
                    }
                }
                writer.write_varint(e.gamemode.as_u8() as i32);
                writer.write_varint(e.ping);
                match &e.display_name {
                    Some(name) => {
                        writer.write_bool(true);
                        writer.write_string(&name.to_json_string_legacy());
                    }
                    None => writer.write_bool(false),
                }
            }
        }
        PlayerListAction::UpdateGamemode(entries) => {
            writer.write_varint(1);
            writer.write_varint(entries.len() as i32);
            for (uuid, gm) in entries {
                writer.write_uuid(uuid);
                writer.write_varint(gm.as_u8() as i32);
            }
        }
        PlayerListAction::UpdateLatency(entries) => {
            writer.write_varint(2);
            writer.write_varint(entries.len() as i32);
            for (uuid, ping) in entries {
                writer.write_uuid(uuid);
                writer.write_varint(*ping);
            }
        }
        PlayerListAction::UpdateDisplayName(entries) => {
            writer.write_varint(3);
            writer.write_varint(entries.len() as i32);
            for (uuid, name) in entries {
                writer.write_uuid(uuid);
                match name {
                    Some(comp) => {
                        writer.write_bool(true);
                        writer.write_string(&comp.to_json_string_legacy());
                    }
                    None => writer.write_bool(false),
                }
            }
        }
        PlayerListAction::RemovePlayer(uuids) => {
            writer.write_varint(4);
            writer.write_varint(uuids.len() as i32);
            for uuid in uuids {
                writer.write_uuid(uuid);
            }
        }
    }
}

fn decode_player_list_item(reader: &mut PacketReader<'_>) -> Result<PlayerListAction, ProtocolError> {
    let action_id = reader.read_varint()?;
    let count = read_count(reader)?;
    match action_id {
        0 => {
            let mut entries = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                let uuid = reader.read_uuid()?;
                let name = reader.read_string_bounded(16)?;
                let prop_count = read_count(reader)?;
                let mut properties = Vec::with_capacity(prop_count.min(64));
                for _ in 0..prop_count {
                    let pname = reader.read_string()?;
                    let value = reader.read_string()?;
                    let is_signed = reader.read_bool()?;
                    let signature = if is_signed {
                        Some(reader.read_string()?)
                    } else {
                        None
                    };
                    properties.push(ProfileProperty {
                        name: pname,
                        value,
                        signature,
                    });
                }
                let gm_raw = reader.read_varint()?;
                let gamemode = u8::try_from(gm_raw)
                    .ok()
                    .and_then(GameMode::from_u8)
                    .ok_or(ProtocolError::InvalidEnumValue {
                        name: "GameMode",
                        value: gm_raw as i64,
                    })?;
                let ping = reader.read_varint()?;
                let has_display_name = reader.read_bool()?;
                let display_name = if has_display_name {
                    Some(ChatComponent::from_json_str(&reader.read_string()?)?)
                } else {
                    None
                };
                entries.push(PlayerListAddEntry {
                    profile: GameProfile {
                        uuid,
                        name,
                        properties,
                    },
                    gamemode,
                    ping,
                    display_name,
                });
            }
            Ok(PlayerListAction::AddPlayer(entries))
        }
        1 => {
            let mut entries = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                let uuid = reader.read_uuid()?;
                let gm_raw = reader.read_varint()?;
                let gamemode = u8::try_from(gm_raw)
                    .ok()
                    .and_then(GameMode::from_u8)
                    .ok_or(ProtocolError::InvalidEnumValue {
                        name: "GameMode",
                        value: gm_raw as i64,
                    })?;
                entries.push((uuid, gamemode));
            }
            Ok(PlayerListAction::UpdateGamemode(entries))
        }
        2 => {
            let mut entries = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                let uuid = reader.read_uuid()?;
                let ping = reader.read_varint()?;
                entries.push((uuid, ping));
            }
            Ok(PlayerListAction::UpdateLatency(entries))
        }
        3 => {
            let mut entries = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                let uuid = reader.read_uuid()?;
                let has_display = reader.read_bool()?;
                let display = if has_display {
                    Some(ChatComponent::from_json_str(&reader.read_string()?)?)
                } else {
                    None
                };
                entries.push((uuid, display));
            }
            Ok(PlayerListAction::UpdateDisplayName(entries))
        }
        4 => {
            let mut uuids = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                uuids.push(reader.read_uuid()?);
            }
            Ok(PlayerListAction::RemovePlayer(uuids))
        }
        other => Err(ProtocolError::InvalidEnumValue {
            name: "PlayerListAction",
            value: other as i64,
        }),
    }
}

fn encode_teams(writer: &mut PacketWriter, team_name: &str, mode: &TeamMode) {
    writer.write_string(clamp_utf16_no_trailing_section(team_name, 16));
    match mode {
        TeamMode::Create {
            display_name,
            prefix,
            suffix,
            friendly_fire,
            name_tag_visibility,
            color,
            players,
        } => {
            writer.write_i8(0);
            writer.write_string(clamp_utf16_no_trailing_section(display_name, 32));
            writer.write_string(clamp_utf16_no_trailing_section(prefix, 16));
            writer.write_string(clamp_utf16_no_trailing_section(suffix, 16));
            writer.write_i8(*friendly_fire);
            writer.write_string(clamp_utf16_no_trailing_section(name_tag_visibility, 32));
            writer.write_i8(*color);
            writer.write_varint(players.len() as i32);
            for p in players {
                writer.write_string(clamp_utf16_no_trailing_section(p, 40));
            }
        }
        TeamMode::Remove => {
            writer.write_i8(1);
        }
        TeamMode::UpdateInfo {
            display_name,
            prefix,
            suffix,
            friendly_fire,
            name_tag_visibility,
            color,
        } => {
            writer.write_i8(2);
            writer.write_string(clamp_utf16_no_trailing_section(display_name, 32));
            writer.write_string(clamp_utf16_no_trailing_section(prefix, 16));
            writer.write_string(clamp_utf16_no_trailing_section(suffix, 16));
            writer.write_i8(*friendly_fire);
            writer.write_string(clamp_utf16_no_trailing_section(name_tag_visibility, 32));
            writer.write_i8(*color);
        }
        TeamMode::AddPlayers(players) => {
            writer.write_i8(3);
            writer.write_varint(players.len() as i32);
            for p in players {
                writer.write_string(clamp_utf16_no_trailing_section(p, 40));
            }
        }
        TeamMode::RemovePlayers(players) => {
            writer.write_i8(4);
            writer.write_varint(players.len() as i32);
            for p in players {
                writer.write_string(clamp_utf16_no_trailing_section(p, 40));
            }
        }
    }
}

fn decode_teams(reader: &mut PacketReader<'_>) -> Result<PlayClientbound, ProtocolError> {
    let team_name = reader.read_string()?;
    let raw_mode = reader.read_i8()?;
    let mode = match raw_mode {
        0 => {
            let display_name = reader.read_string()?;
            let prefix = reader.read_string()?;
            let suffix = reader.read_string()?;
            let friendly_fire = reader.read_i8()?;
            let name_tag_visibility = reader.read_string()?;
            let color = reader.read_i8()?;
            let count = read_count(reader)?;
            let mut players = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                players.push(reader.read_string()?);
            }
            TeamMode::Create {
                display_name,
                prefix,
                suffix,
                friendly_fire,
                name_tag_visibility,
                color,
                players,
            }
        }
        1 => TeamMode::Remove,
        2 => TeamMode::UpdateInfo {
            display_name: reader.read_string()?,
            prefix: reader.read_string()?,
            suffix: reader.read_string()?,
            friendly_fire: reader.read_i8()?,
            name_tag_visibility: reader.read_string()?,
            color: reader.read_i8()?,
        },
        3 => {
            let count = read_count(reader)?;
            let mut players = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                players.push(reader.read_string()?);
            }
            TeamMode::AddPlayers(players)
        }
        4 => {
            let count = read_count(reader)?;
            let mut players = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                players.push(reader.read_string()?);
            }
            TeamMode::RemovePlayers(players)
        }
        other => {
            return Err(ProtocolError::InvalidEnumValue {
                name: "TeamMode",
                value: other as i64,
            });
        }
    };
    Ok(PlayClientbound::Teams { team_name, mode })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{entity_flags, MetadataValue};
    use a05777mc_types::{offline_uuid, ChatColor, ItemStack};

    fn round_trip(pkt: &PlayClientbound) {
        let mut w = PacketWriter::new();
        pkt.encode(&mut w);
        let mut r = PacketReader::new(w.as_slice());
        let decoded = PlayClientbound::decode(pkt.packet_id(), &mut r)
            .unwrap_or_else(|e| panic!("failed to decode 0x{:02X}: {e}", pkt.packet_id()));
        assert!(
            r.is_empty(),
            "trailing bytes for 0x{:02X}: {}",
            pkt.packet_id(),
            r.remaining()
        );
        assert_eq!(&decoded, pkt);
    }

    #[test]
    fn play_clientbound_all_variants_round_trip() {
        let uuid = offline_uuid("Notch");
        let sword = Some(ItemStack::new(276, 1, 0).with_nbt(vec![0x0A, 0x00, 0x00, 0x00]));
        let meta = EntityMetadata::new()
            .with_entity_flags(entity_flags::SPRINTING)
            .with_health(20.0)
            .with_skin_parts(0x7F)
            .with(2, MetadataValue::String("Notch".to_string()));

        // MapChunkBulk: 1 section with sky_light = 8192 + 2048 + 2048 + 256 = 12544 bytes
        let col1_data = vec![0x11u8; 8192 + 2048 + 2048 + 256];
        // 0 sections (empty chunk) with sky_light = 256 bytes biomes
        let col2_data = vec![0x01u8; 256];

        let packets = vec![
            PlayClientbound::KeepAlive {
                keep_alive_id: 123_456,
            },
            PlayClientbound::JoinGame {
                entity_id: EntityId(1),
                gamemode: GameMode::Survival,
                hardcore: true,
                dimension: Dimension::Nether,
                difficulty: Difficulty::Hard,
                max_players: 100,
                level_type: "flat".to_string(),
                reduced_debug_info: false,
            },
            PlayClientbound::ChatMessage {
                message: ChatComponent::text("Hello!").color(ChatColor::Green),
                position: ChatPosition::ActionBar,
            },
            PlayClientbound::TimeUpdate {
                world_age: 100_000,
                time_of_day: 6000,
            },
            PlayClientbound::EntityEquipment {
                entity_id: EntityId(2),
                slot: 0,
                item: sword.clone(),
            },
            PlayClientbound::SpawnPosition {
                location: BlockPos::new(-10, 64, 25),
            },
            PlayClientbound::UpdateHealth {
                health: 18.5,
                food: 17,
                food_saturation: 4.5,
            },
            PlayClientbound::Respawn {
                dimension: Dimension::End,
                difficulty: Difficulty::Normal,
                gamemode: GameMode::Creative,
                level_type: "default".to_string(),
            },
            PlayClientbound::PlayerPositionAndLook {
                x: 10.5,
                y: 64.0,
                z: -20.25,
                yaw: 90.0,
                pitch: -15.0,
                flags: pos_flags::X | pos_flags::Z,
            },
            PlayClientbound::HeldItemChange { slot: 3 },
            PlayClientbound::Animation {
                entity_id: EntityId(7),
                animation: 0,
            },
            PlayClientbound::SpawnPlayer {
                entity_id: EntityId(7),
                player_uuid: uuid,
                x: 320,
                y: 2048,
                z: -640,
                yaw: 64,
                pitch: -32,
                current_item: 276,
                metadata: meta.clone(),
            },
            PlayClientbound::EntityVelocity {
                entity_id: EntityId(7),
                velocity_x: 100,
                velocity_y: 4000,
                velocity_z: -250,
            },
            PlayClientbound::DestroyEntities {
                entity_ids: vec![EntityId(7), EntityId(8), EntityId(9)],
            },
            PlayClientbound::EntityRelativeMove {
                entity_id: EntityId(7),
                delta_x: 16,
                delta_y: -8,
                delta_z: 4,
                on_ground: true,
            },
            PlayClientbound::EntityLook {
                entity_id: EntityId(7),
                yaw: -64,
                pitch: 16,
                on_ground: false,
            },
            PlayClientbound::EntityLookAndRelativeMove {
                entity_id: EntityId(7),
                delta_x: 4,
                delta_y: 0,
                delta_z: -4,
                yaw: 32,
                pitch: 0,
                on_ground: true,
            },
            PlayClientbound::EntityTeleport {
                entity_id: EntityId(7),
                x: 1024,
                y: 2048,
                z: -512,
                yaw: 0,
                pitch: 0,
                on_ground: true,
            },
            PlayClientbound::EntityHeadLook {
                entity_id: EntityId(7),
                head_yaw: 96,
            },
            PlayClientbound::EntityStatus {
                entity_id: EntityId(7),
                status: 2,
            },
            PlayClientbound::ConfirmTransaction {
                window_id: 2,
                action_number: 42,
                accepted: true,
            },
            PlayClientbound::ConfirmTransaction {
                window_id: 0,
                action_number: -7,
                accepted: false,
            },
            PlayClientbound::AttachEntity {
                entity_id: 7,
                vehicle_id: 99,
                leash: false,
            },
            PlayClientbound::AttachEntity {
                entity_id: 7,
                vehicle_id: -1,
                leash: false,
            },
            PlayClientbound::AttachEntity {
                entity_id: 12,
                vehicle_id: 1,
                leash: true,
            },
            PlayClientbound::EntityMetadata {
                entity_id: EntityId(7),
                metadata: meta,
            },
            PlayClientbound::SetExperience {
                experience_bar: 0.75,
                level: 30,
                total_experience: 1395,
            },
            PlayClientbound::ChunkData {
                chunk_x: -2,
                chunk_z: 5,
                ground_up_continuous: true,
                primary_bit_mask: 0x0001,
                data: vec![1, 2, 3, 4],
            },
            PlayClientbound::MultiBlockChange {
                chunk_x: 0,
                chunk_z: -1,
                records: vec![
                    BlockChangeRecord::new(1, 64, 2, BlockState::new(1, 0)),
                    BlockChangeRecord::new(15, 255, 14, BlockState::new(35, 14)),
                ],
            },
            PlayClientbound::BlockChange {
                location: BlockPos::new(100, 70, -50),
                block_state: BlockState::new(57, 0),
            },
            PlayClientbound::MapChunkBulk {
                sky_light_sent: true,
                columns: vec![
                    MapChunkColumn {
                        chunk_x: 0,
                        chunk_z: 0,
                        primary_bit_mask: 0x0001,
                        data: col1_data,
                    },
                    MapChunkColumn {
                        chunk_x: 1,
                        chunk_z: 0,
                        primary_bit_mask: 0x0000,
                        data: col2_data,
                    },
                ],
            },
            PlayClientbound::ChangeGameState {
                reason: 3,
                value: 1.0,
            },
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 36,
                item: sword.clone(),
            },
            PlayClientbound::WindowItems {
                window_id: 0,
                slots: vec![None, sword],
            },
            PlayClientbound::WindowProperty {
                window_id: 3,
                property: 4,
                value: 16,
            },
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(vec![
                PlayerListAddEntry {
                    profile: GameProfile {
                        uuid,
                        name: "Notch".to_string(),
                        properties: vec![ProfileProperty {
                            name: "textures".to_string(),
                            value: "abc".to_string(),
                            signature: Some("sig".to_string()),
                        }],
                    },
                    gamemode: GameMode::Survival,
                    ping: 25,
                    display_name: Some(ChatComponent::text("[Admin] Notch")),
                },
            ])),
            PlayClientbound::PlayerListItem(PlayerListAction::UpdateGamemode(vec![(
                uuid,
                GameMode::Creative,
            )])),
            PlayClientbound::PlayerListItem(PlayerListAction::UpdateLatency(vec![(uuid, 12)])),
            PlayClientbound::PlayerListItem(PlayerListAction::UpdateDisplayName(vec![
                (uuid, None),
                (offline_uuid("Steve"), Some(ChatComponent::text("Steve"))),
            ])),
            PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(vec![uuid])),
            PlayClientbound::PlayerAbilities(PlayerAbilities::from_gamemode(GameMode::Creative)),
            PlayClientbound::TabComplete {
                matches: vec!["/help".to_string(), "/hub".to_string()],
            },
            PlayClientbound::PluginMessage {
                channel: "MC|Brand".to_string(),
                data: b"\x08a05777MC".to_vec(),
            },
            PlayClientbound::Disconnect {
                reason: ChatComponent::text("Server closed"),
            },
            PlayClientbound::ServerDifficulty {
                difficulty: Difficulty::Peaceful,
            },
            PlayClientbound::Title(TitleAction::SetTitle(ChatComponent::text("Welcome"))),
            PlayClientbound::Title(TitleAction::SetSubtitle(ChatComponent::text("To a05777MC"))),
            PlayClientbound::Title(TitleAction::SetTimes {
                fade_in: 10,
                stay: 60,
                fade_out: 20,
            }),
            PlayClientbound::Title(TitleAction::Hide),
            PlayClientbound::Title(TitleAction::Reset),
            PlayClientbound::PlayerListHeaderAndFooter {
                header: ChatComponent::text("Header"),
                footer: ChatComponent::text("Footer"),
            },
            PlayClientbound::SpawnObject {
                entity_id: EntityId(100),
                kind: object_type::PRIMED_TNT,
                x: 320,
                y: 2048,
                z: -320,
                pitch: 0,
                yaw: 0,
                data: 0,
                velocity: None,
            },
            PlayClientbound::SpawnObject {
                entity_id: EntityId(101),
                kind: object_type::FIREBALL,
                x: 320,
                y: 2100,
                z: -320,
                pitch: 12,
                yaw: -64,
                data: 1,
                velocity: Some((100, -200, 300)),
            },
            PlayClientbound::SpawnObject {
                entity_id: EntityId(103),
                kind: object_type::SPLASH_POTION,
                x: 640,
                y: 2112,
                z: -640,
                pitch: 8,
                yaw: 32,
                data: 16421,
                velocity: Some((400, 200, -300)),
            },
            PlayClientbound::SpawnMob {
                entity_id: EntityId(102),
                mob_type: mob_type::ARMOR_STAND,
                x: 16,
                y: 2080,
                z: 16,
                yaw: 0,
                pitch: 0,
                head_pitch: 0,
                vx: 0,
                vy: 0,
                vz: 0,
                metadata: EntityMetadata::new()
                    .with_custom_name("§e§lSOLO")
                    .with_custom_name_visible(true),
            },
            PlayClientbound::EntityEffect {
                entity_id: EntityId(1),
                effect_id: 1,
                amplifier: 1,
                duration: 600,
                hide_particles: false,
            },
            PlayClientbound::RemoveEntityEffect {
                entity_id: EntityId(1),
                effect_id: 1,
            },
            PlayClientbound::EntityProperties {
                entity_id: EntityId(1),
                properties: vec![EntityProperty {
                    key: "generic.attackSpeed".to_string(),
                    value: 1024.0,
                    modifiers: vec![AttributeModifier {
                        uuid,
                        amount: 0.25,
                        operation: 1,
                    }],
                }],
            },
            PlayClientbound::Explosion {
                x: 10.5,
                y: 64.0,
                z: -5.5,
                radius: 3.0,
                records: vec![(0, 0, 0), (1, 0, -1)],
                player_vx: 0.5,
                player_vy: 1.2,
                player_vz: -0.3,
            },
            PlayClientbound::Effect {
                effect_id: 2002,
                location: BlockPos::new(10, 64, -5),
                data: 16421,
                disable_relative_volume: false,
            },
            PlayClientbound::Effect {
                effect_id: 1013,
                location: BlockPos::new(-128, 120, 256),
                data: 0,
                disable_relative_volume: true,
            },
            PlayClientbound::SoundEffect {
                sound_name: "mob.enderdragon.growl".to_string(),
                effect_x: 80,
                effect_y: 512,
                effect_z: -40,
                volume: 1.0,
                pitch: 63,
            },
            PlayClientbound::Particle {
                particle_id: 10,
                long_distance: true,
                x: 0.0,
                y: 65.0,
                z: 0.0,
                offset_x: 0.2,
                offset_y: 0.3,
                offset_z: 0.2,
                particle_data: 0.01,
                count: 5,
                data: vec![],
            },
            PlayClientbound::Particle {
                particle_id: 36,
                long_distance: false,
                x: 1.0,
                y: 65.0,
                z: 1.0,
                offset_x: 0.1,
                offset_y: 0.1,
                offset_z: 0.1,
                particle_data: 0.1,
                count: 8,
                data: vec![264, 0],
            },
            PlayClientbound::Particle {
                particle_id: 37,
                long_distance: false,
                x: 2.0,
                y: 65.0,
                z: 2.0,
                offset_x: 0.1,
                offset_y: 0.1,
                offset_z: 0.1,
                particle_data: 0.1,
                count: 8,
                data: vec![1],
            },
            PlayClientbound::OpenWindow {
                window_id: 2,
                window_type: "minecraft:chest".to_string(),
                window_title: ChatComponent::text("Item Shop"),
                slot_count: 54,
                entity_id: None,
            },
            PlayClientbound::OpenWindow {
                window_id: 3,
                window_type: "EntityHorse".to_string(),
                window_title: ChatComponent::text("Horse"),
                slot_count: 2,
                entity_id: Some(77),
            },
            PlayClientbound::CloseWindow { window_id: 2 },
            PlayClientbound::ScoreboardObjective {
                name: "bw_board".to_string(),
                mode: ScoreboardObjectiveMode::Create,
                value: Some("§e§lBED WARS".to_string()),
                kind: Some("integer".to_string()),
            },
            PlayClientbound::ScoreboardObjective {
                name: "bw_board".to_string(),
                mode: ScoreboardObjectiveMode::Update,
                value: Some("§6§lBED WARS".to_string()),
                kind: Some("hearts".to_string()),
            },
            PlayClientbound::ScoreboardObjective {
                name: "bw_board".to_string(),
                mode: ScoreboardObjectiveMode::Remove,
                value: None,
                kind: None,
            },
            PlayClientbound::UpdateScore {
                score_name: "§cR §fRed: §a✓".to_string(),
                action: UpdateScoreAction::CreateOrUpdate,
                objective_name: "bw_board".to_string(),
                value: Some(12),
            },
            PlayClientbound::UpdateScore {
                score_name: "§cR §fRed: §a✓".to_string(),
                action: UpdateScoreAction::Remove,
                objective_name: "bw_board".to_string(),
                value: None,
            },
            PlayClientbound::DisplayScoreboard {
                position: 1,
                score_name: "bw_board".to_string(),
            },
            PlayClientbound::Teams {
                team_name: "red".to_string(),
                mode: TeamMode::Create {
                    display_name: "Red".to_string(),
                    prefix: "§c[R] ".to_string(),
                    suffix: String::new(),
                    friendly_fire: 0,
                    name_tag_visibility: "always".to_string(),
                    color: 12,
                    players: vec!["Notch".to_string()],
                },
            },
            PlayClientbound::Teams {
                team_name: "red".to_string(),
                mode: TeamMode::UpdateInfo {
                    display_name: "Red Team".to_string(),
                    prefix: "§c§lR ".to_string(),
                    suffix: " §7[1]".to_string(),
                    friendly_fire: 1,
                    name_tag_visibility: "hideForOtherTeams".to_string(),
                    color: 12,
                },
            },
            PlayClientbound::Teams {
                team_name: "red".to_string(),
                mode: TeamMode::AddPlayers(vec!["Steve".to_string()]),
            },
            PlayClientbound::Teams {
                team_name: "red".to_string(),
                mode: TeamMode::RemovePlayers(vec!["Steve".to_string()]),
            },
            PlayClientbound::Teams {
                team_name: "red".to_string(),
                mode: TeamMode::Remove,
            },
            PlayClientbound::CollectItem {
                collected_entity_id: EntityId(42),
                collector_entity_id: EntityId(7),
                pickup_item_count: 1,
            },
        ];

        for pkt in &packets {
            round_trip(pkt);
        }
    }

    #[test]
    fn protocol_47_wire_invariants() {
        // JoinGame dimension is i8; Respawn dimension is i32
        let jg = PlayClientbound::JoinGame {
            entity_id: EntityId(1),
            gamemode: GameMode::Survival,
            hardcore: false,
            dimension: Dimension::Nether,
            difficulty: Difficulty::Normal,
            max_players: 20,
            level_type: "default".to_string(),
            reduced_debug_info: false,
        };
        let jg_bytes = jg.encode_payload();
        assert_eq!(jg_bytes[5] as i8, -1); // 4 bytes entity_id + 1 byte gamemode -> i8 dimension

        let resp = PlayClientbound::Respawn {
            dimension: Dimension::Nether,
            difficulty: Difficulty::Normal,
            gamemode: GameMode::Survival,
            level_type: "default".to_string(),
        };
        let resp_bytes = resp.encode_payload();
        assert_eq!(&resp_bytes[0..4], &(-1i32).to_be_bytes());

        // Respawn::decode masks hardcore bit 0x08 (raw_gm & 0x03)
        let mut resp_hc = resp_bytes.clone();
        resp_hc[5] = 0x08 | GameMode::Creative.as_u8();
        let mut rr = PacketReader::new(&resp_hc);
        assert_eq!(
            PlayClientbound::decode(0x07, &mut rr).unwrap(),
            PlayClientbound::Respawn {
                dimension: Dimension::Nether,
                difficulty: Difficulty::Normal,
                gamemode: GameMode::Creative,
                level_type: "default".to_string(),
            }
        );

        // BlockChangedAck payload is VarInt(sequence)
        let ack = PlayClientbound::BlockChangedAck { sequence: 129 };
        assert_eq!(ack.packet_id(), 0x00);
        assert_eq!(ack.encode_payload(), vec![0x81, 0x01]);

        // Modern-only chunk & pong variants encode cleanly
        let center = PlayClientbound::SetCenterChunk {
            chunk_x: 3,
            chunk_z: -2,
        };
        assert_eq!(center.packet_id(), 0x00);
        let center_bytes = center.encode_payload();
        let mut cr = PacketReader::new(&center_bytes);
        assert_eq!(cr.read_varint().unwrap(), 3);
        assert_eq!(cr.read_varint().unwrap(), -2);
        assert!(cr.is_empty());

        let view_dist = PlayClientbound::UpdateViewDistance { view_distance: 10 };
        assert_eq!(view_dist.packet_id(), 0x00);
        assert_eq!(view_dist.encode_payload(), vec![10]);

        assert_eq!(PlayClientbound::ChunkBatchStart.packet_id(), 0x00);
        assert!(PlayClientbound::ChunkBatchStart.encode_payload().is_empty());
        assert_eq!(PlayClientbound::UpdateTags.packet_id(), 0x00);
        assert!(PlayClientbound::UpdateTags.encode_payload().is_empty());

        let finished = PlayClientbound::ChunkBatchFinished { batch_size: 25 };
        assert_eq!(finished.packet_id(), 0x00);
        assert_eq!(finished.encode_payload(), vec![25]);

        let pong = PlayClientbound::PongResponse {
            payload: 0x0102_0304_0506_0708,
        };
        assert_eq!(pong.packet_id(), 0x00);
        assert_eq!(
            pong.encode_payload(),
            0x0102_0304_0506_0708i64.to_be_bytes().to_vec()
        );

        // PlayerPositionAndLook has NO teleport_id: 8+8+8+4+4+1 = 33 bytes
        let pos_look = PlayClientbound::PlayerPositionAndLook {
            x: 0.0,
            y: 64.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
        };
        assert_eq!(pos_look.encode_payload().len(), 33);

        // PluginMessage has NO length prefix on data
        let pm = PlayClientbound::PluginMessage {
            channel: "Test".to_string(),
            data: vec![0xAA, 0xBB, 0xCC],
        };
        assert_eq!(pm.encode_payload(), vec![4, b'T', b'e', b's', b't', 0xAA, 0xBB, 0xCC]);

        // EntityStatus (0x1A): raw i32 entity_id + i8 status (5 bytes)
        let status = PlayClientbound::EntityStatus {
            entity_id: EntityId(42),
            status: 2,
        };
        assert_eq!(status.packet_id(), 0x1A);
        let status_bytes = status.encode_payload();
        assert_eq!(status_bytes, vec![0, 0, 0, 42, 2]);

        // ConfirmTransaction (0x32): i8 window_id + i16 action_number + bool accepted (4 bytes)
        let tx = PlayClientbound::ConfirmTransaction {
            window_id: 3,
            action_number: 0x0102,
            accepted: false,
        };
        assert_eq!(tx.packet_id(), 0x32);
        assert_eq!(tx.encode_payload(), vec![3, 0x01, 0x02, 0]);

        // TransactionPing (0x32 on 1.8.9): window_id=0, action_number=id as i16, accepted=false
        let tx_ping = PlayClientbound::TransactionPing { id: -42 };
        assert_eq!(tx_ping.packet_id(), 0x32);
        let [hi, lo] = (-42i16).to_be_bytes();
        assert_eq!(tx_ping.encode_payload(), vec![0, hi, lo, 0]);

        // SpawnObject: negative data (<= 0) omits velocity matching vanilla 1.8.9 `data > 0`
        let neg_obj = PlayClientbound::SpawnObject {
            entity_id: EntityId(99),
            kind: object_type::ARROW,
            x: 0,
            y: 0,
            z: 0,
            pitch: 0,
            yaw: 0,
            data: -1,
            velocity: None,
        };
        round_trip(&neg_obj);

        // Effect (0x28): i32 effect_id + i64 packed pos + i32 data + bool disable_relative_volume (17 bytes)
        let eff = PlayClientbound::Effect {
            effect_id: 2002,
            location: BlockPos::new(12, 65, -34),
            data: 16421,
            disable_relative_volume: false,
        };
        assert_eq!(eff.packet_id(), 0x28);
        assert_eq!(eff.encode_payload().len(), 17);
        assert_eq!(object_type::SPLASH_POTION, 73);

        // Particle extra-data underflow & item ID 0 guard: 36 -> [1, 0], 37/38 -> [1]
        for (pid, raw_data, expected) in [
            (36, vec![], vec![1, 0]),
            (36, vec![0, 0], vec![1, 0]),
            (36, vec![264], vec![264, 0]),
            (37, vec![], vec![1]),
            (38, vec![], vec![1]),
        ] {
            let p = PlayClientbound::Particle {
                particle_id: pid,
                long_distance: false,
                x: 0.0,
                y: 64.0,
                z: 0.0,
                offset_x: 0.0,
                offset_y: 0.0,
                offset_z: 0.0,
                particle_data: 0.0,
                count: 1,
                data: raw_data,
            };
            let bytes = p.encode_payload();
            let mut r = PacketReader::new(&bytes);
            let dec = PlayClientbound::decode(0x2A, &mut r).unwrap();
            assert!(r.is_empty());
            match dec {
                PlayClientbound::Particle { data, .. } => assert_eq!(data, expected),
                other => panic!("unexpected: {other:?}"),
            }
        }
    }

    #[test]
    fn protocol_47_clamps_scoreboard_and_teams_and_downgrades_hex_colors() {
        // 1. ScoreboardObjective clamps name <= 16, value <= 32 (without trailing §), kind <= 16
        let obj = PlayClientbound::ScoreboardObjective {
            name: "123456789012345§aEXTRA".to_string(), // index 15 is '§' -> must strip trailing §!
            mode: ScoreboardObjectiveMode::Create,
            value: Some(format!("{}§eTRUNC", "A".repeat(31))), // index 31 is '§' -> must strip trailing §!
            kind: Some("integer_extra_long_kind".to_string()),
        };
        let obj_bytes = obj.encode_payload();
        let dec_obj = PlayClientbound::decode(0x3B, &mut PacketReader::new(&obj_bytes)).unwrap();
        match dec_obj {
            PlayClientbound::ScoreboardObjective {
                name, value, kind, ..
            } => {
                assert_eq!(name, "123456789012345");
                assert_eq!(value.as_deref(), Some("A".repeat(31).as_str()));
                assert_eq!(kind.as_deref(), Some("integer_extra_lo"));
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 2. UpdateScore clamps score_name <= 40 (no trailing §) & objective_name <= 16
        let score = PlayClientbound::UpdateScore {
            score_name: format!("{}§bMORE", "B".repeat(39)),
            action: UpdateScoreAction::CreateOrUpdate,
            objective_name: "objective_longer_than_16".to_string(),
            value: Some(5),
        };
        let score_bytes = score.encode_payload();
        let dec_score =
            PlayClientbound::decode(0x3C, &mut PacketReader::new(&score_bytes)).unwrap();
        match dec_score {
            PlayClientbound::UpdateScore {
                score_name,
                objective_name,
                ..
            } => {
                assert_eq!(score_name, "B".repeat(39));
                assert_eq!(objective_name, "objective_longer");
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 3. Teams clamps team_name <= 16, display_name <= 32, prefix/suffix <= 16 (no trailing §)
        let team = PlayClientbound::Teams {
            team_name: "team_name_exceeding_16".to_string(),
            mode: TeamMode::Create {
                display_name: format!("{}§cX", "D".repeat(31)),
                prefix: format!("{}§aY", "P".repeat(15)),
                suffix: format!("{}§9Z", "S".repeat(15)),
                friendly_fire: 1,
                name_tag_visibility: "always".to_string(),
                color: 15,
                players: vec![format!("{}§fQ", "U".repeat(39))],
            },
        };
        let team_bytes = team.encode_payload();
        let dec_team = PlayClientbound::decode(0x3E, &mut PacketReader::new(&team_bytes)).unwrap();
        match dec_team {
            PlayClientbound::Teams {
                team_name,
                mode:
                    TeamMode::Create {
                        display_name,
                        prefix,
                        suffix,
                        players,
                        ..
                    },
            } => {
                assert_eq!(team_name, "team_name_exceed");
                assert_eq!(display_name, "D".repeat(31));
                assert_eq!(prefix, "P".repeat(15));
                assert_eq!(suffix, "S".repeat(15));
                assert_eq!(players, vec!["U".repeat(39)]);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 4. Protocol 47 chat/title/tablist/disconnect downgrade hex colors to nearest 16-color
        let hex_msg = ChatComponent::text("Hi").with_hex_color("#FFAA00");
        for pkt in [
            PlayClientbound::ChatMessage {
                message: hex_msg.clone(),
                position: ChatPosition::Chat,
            },
            PlayClientbound::Disconnect {
                reason: hex_msg.clone(),
            },
            PlayClientbound::Title(TitleAction::SetTitle(hex_msg.clone())),
            PlayClientbound::PlayerListHeaderAndFooter {
                header: hex_msg.clone(),
                footer: hex_msg,
            },
        ] {
            let bytes = pkt.encode_payload();
            let raw = String::from_utf8_lossy(&bytes);
            assert!(!raw.contains("#ffaa00"), "unexpected hex in 1.8.9 pkt: {raw}");
            assert!(raw.contains(r#""color":"gold""#), "expected gold in 1.8.9 pkt: {raw}");
        }
    }
}
