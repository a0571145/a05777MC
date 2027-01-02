//! Registries and Protocol 47 packet builders for fake entities: NPCs, ArmorStand holograms,
//! dropped items, and spawned mobs.

use a05777mc_protocol::{
    armor_stand_flags, entity_flags, EntityMetadata, MetadataValue, PlayClientbound,
    PlayerListAction, PlayerListAddEntry,
};
use a05777mc_types::{
    offline_uuid, BlockPos, ChatComponent, EntityId, GameMode, GameProfile, ItemStack, Location,
    NpcSpec, ProfileProperty, Slot,
};
use uuid::Uuid;

/// Vertical spacing (in blocks) between stacked ArmorStand hologram lines.
pub const HOLOGRAM_LINE_SPACING: f64 = 0.28;

/// Scoreboard team name (`<= 16` chars) used with `nameTagVisibility = "never"` to hide raw
/// `"NPC_<id>"` fake-player nametags so only the floating ArmorStand holograms are displayed.
pub const NPC_HIDE_NAMETAG_TEAM: &str = "_a05777mc_npcs";

/// Live fake-player NPC tracked by the server.
#[derive(Clone, Debug)]
pub struct NpcEntry {
    pub entity_id: EntityId,
    /// Optional invisible small marker ArmorStand entity ID displaying a moving overhead nametag
    /// for Replay NPCs (`spec.id.starts_with("replay_")`) while keeping the raw `"NPC_<id>"`
    /// fake-player profile hidden via [`NPC_HIDE_NAMETAG_TEAM`].
    pub nametag_entity_id: Option<EntityId>,
    pub spec: NpcSpec,
    pub profile: GameProfile,
    pub last_yaw_byte: i8,
    pub last_pitch_byte: i8,
    /// Equipment slots: `0` = held item, `1` = boots, `2` = leggings, `3` = chestplate, `4` = helmet.
    pub equipment: [Slot; 5],
    /// Entity metadata byte `0` flags (`0x01` fire, `0x02` sneak, `0x08` sprint, `0x10` use-item, `0x20` invisible).
    pub entity_flags: u8,
}

impl NpcEntry {
    /// Returns `true` when `spec` represents a Replay NPC that needs a moving visible ArmorStand
    /// nametag (`spec.id.starts_with("replay_")` and non-empty display name).
    #[inline]
    pub fn needs_replay_nametag(spec: &NpcSpec) -> bool {
        spec.id.starts_with("replay_") && !spec.name.trim().is_empty()
    }

    /// Vertical offset for a Replay NPC's invisible marker small ArmorStand nametag above
    /// `spec.location.y` (`1.95` standing / `1.65` sneaking). Matches [`HologramLineEntry`]'s
    /// marker ArmorStand coordinate convention cleanly across `1.8.9–26.4`.
    #[inline]
    pub const fn nametag_y_offset(flags: u8) -> f64 {
        if (flags & entity_flags::CROUCHED) != 0 {
            1.65
        } else {
            1.95
        }
    }

    /// Builds a new [`NpcEntry`] with deterministic offline UUID, strict ASCII `NPC_<id>` profile
    /// name (`<= 16` chars, `[A-Za-z0-9_]`), and skin properties.
    pub fn new(entity_id: EntityId, spec: NpcSpec) -> Self {
        Self::with_nametag(entity_id, None, spec)
    }

    /// Builds a new [`NpcEntry`] with an optional moving overhead nametag ArmorStand entity ID.
    pub fn with_nametag(
        entity_id: EntityId,
        nametag_entity_id: Option<EntityId>,
        spec: NpcSpec,
    ) -> Self {
        let uuid = offline_uuid(&format!("a05777mc_npc:{}:{}", spec.id, entity_id.0));
        // Always use a strict ASCII `[A-Za-z0-9_]` profile name (<= 16 chars) with no `§`, spaces,
        // or CJK so modded/strict clients (Fabric/Lunar/Badlion/NeoForge) never reject NPCs.
        // Overhead `"NPC_<id>"` nametags are hidden via the `NPC_HIDE_NAMETAG_TEAM` scoreboard team,
        // while colored display names remain in `display_name` and ArmorStand holograms.
        let profile_name = format!("NPC_{}", entity_id.0);

        let mut properties = Vec::new();
        if let Some(value) = spec.skin_value.as_ref().filter(|v| !v.trim().is_empty()) {
            let signature = spec
                .skin_signature
                .as_ref()
                .filter(|s| !s.trim().is_empty())
                .cloned();
            properties.push(ProfileProperty {
                name: "textures".to_string(),
                value: value.clone(),
                signature,
            });
        }

        let profile = GameProfile {
            uuid,
            name: profile_name,
            properties,
        };
        let last_yaw_byte = spec.location.yaw_byte();
        let last_pitch_byte = spec.location.pitch_byte();

        Self {
            entity_id,
            nametag_entity_id,
            spec,
            profile,
            last_yaw_byte,
            last_pitch_byte,
            equipment: [None, None, None, None, None],
            entity_flags: 0,
        }
    }

    /// Returns the world [`Location`] for the replay nametag ArmorStand, adjusted for sneaking.
    #[inline]
    pub fn nametag_location(&self) -> Location {
        Location::new(
            self.spec.location.x,
            self.spec.location.y + Self::nametag_y_offset(self.entity_flags),
            self.spec.location.z,
            0.0,
            0.0,
            false,
        )
    }

    /// Builds invisible small marker ArmorStand metadata for the replay nametag.
    /// Automatically hides `custom_name_visible` while the NPC has `entity_flags::INVISIBLE` (`0x20`).
    pub fn nametag_metadata(&self) -> EntityMetadata {
        let visible =
            !self.spec.name.trim().is_empty() && (self.entity_flags & entity_flags::INVISIBLE) == 0;
        EntityMetadata::new()
            .with_entity_flags(entity_flags::INVISIBLE)
            .with_custom_name(&self.spec.name)
            .with_custom_name_visible(visible)
            .with_armor_stand_flags(
                armor_stand_flags::SMALL
                    | armor_stand_flags::NO_BASE_PLATE
                    | armor_stand_flags::MARKER,
            )
    }

    /// Builds the `SpawnMob` packet for the optional replay nametag ArmorStand (mob type `30`).
    pub fn nametag_spawn_packet(&self) -> Option<PlayClientbound> {
        let nametag_eid = self.nametag_entity_id?;
        let (fx, fy, fz) = self.nametag_location().fixed_point_xyz();
        Some(PlayClientbound::SpawnMob {
            entity_id: nametag_eid,
            mob_type: 30,
            x: fx,
            y: fy,
            z: fz,
            yaw: 0,
            pitch: 0,
            head_pitch: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            metadata: self.nametag_metadata(),
        })
    }

    /// Builds an `EntityTeleport` packet placing the optional replay nametag ArmorStand at its
    /// current height-adjusted position above `self.spec.location`.
    pub fn nametag_teleport_packet(&self) -> Option<PlayClientbound> {
        let nametag_eid = self.nametag_entity_id?;
        let (fx, fy, fz) = self.nametag_location().fixed_point_xyz();
        Some(PlayClientbound::EntityTeleport {
            entity_id: nametag_eid,
            x: fx,
            y: fy,
            z: fz,
            yaw: 0,
            pitch: 0,
            on_ground: false,
        })
    }

    /// Returns all entity IDs owned by this NPC (`[entity_id]` or `[entity_id, nametag_entity_id]`).
    pub fn entity_ids(&self) -> Vec<EntityId> {
        match self.nametag_entity_id {
            Some(nametag_eid) => vec![self.entity_id, nametag_eid],
            None => vec![self.entity_id],
        }
    }

    /// Builds the `DestroyEntities` packet tearing down both the NPC and its optional nametag ArmorStand.
    pub fn despawn_packet(&self) -> PlayClientbound {
        PlayClientbound::DestroyEntities {
            entity_ids: self.entity_ids(),
        }
    }

    /// Returns the `PlayerListAddEntry` for this NPC.
    pub fn player_list_entry(&self) -> PlayerListAddEntry {
        PlayerListAddEntry {
            profile: self.profile.clone(),
            gamemode: GameMode::Survival,
            ping: 0,
            display_name: Some(ChatComponent::from_legacy_str(&self.spec.name)),
        }
    }

    /// Builds the spawn packet sequence (`PlayerListItem(AddPlayer)`, `SpawnPlayer`, `EntityHeadLook`,
    /// `EntityEquipment` for every non-empty equipped slot, plus the optional replay nametag
    /// ArmorStand `SpawnMob` so late viewers see live state).
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let (fx, fy, fz) = self.spec.location.fixed_point_xyz();
        let yaw_b = self.spec.location.yaw_byte();
        let pitch_b = self.spec.location.pitch_byte();
        let metadata = EntityMetadata::new()
            .with_entity_flags(self.entity_flags)
            .with_health(20.0)
            .with_skin_parts(0x7F);
        let current_item = self.equipment[0]
            .as_ref()
            .filter(|s| !s.is_empty())
            .map_or(0, |s| s.item_id);

        let mut packets = Vec::with_capacity(9);
        packets.push(PlayClientbound::PlayerListItem(
            PlayerListAction::AddPlayer(vec![self.player_list_entry()]),
        ));
        packets.push(PlayClientbound::SpawnPlayer {
            entity_id: self.entity_id,
            player_uuid: self.profile.uuid,
            x: fx,
            y: fy,
            z: fz,
            yaw: yaw_b,
            pitch: pitch_b,
            current_item,
            metadata,
        });
        packets.push(PlayClientbound::EntityHeadLook {
            entity_id: self.entity_id,
            head_yaw: yaw_b,
        });
        for (slot_idx, slot) in self.equipment.iter().enumerate() {
            if let Some(item) = slot.as_ref().filter(|s| !s.is_empty()) {
                packets.push(PlayClientbound::EntityEquipment {
                    entity_id: self.entity_id,
                    slot: slot_idx as i16,
                    item: Some(item.clone()),
                });
            }
        }
        if let Some(nametag_pkt) = self.nametag_spawn_packet() {
            packets.push(nametag_pkt);
        }
        packets
    }
}

/// Live floating ArmorStand hologram line tracked by the server.
#[derive(Clone, Debug)]
pub struct HologramLineEntry {
    pub entity_id: EntityId,
    pub world: String,
    pub location: Location,
    pub text: String,
}

impl HologramLineEntry {
    /// Builds ArmorStand metadata with invisible, small, no-baseplate, marker, and custom name.
    pub fn metadata(&self) -> EntityMetadata {
        EntityMetadata::new()
            .with_entity_flags(entity_flags::INVISIBLE)
            .with_custom_name(&self.text)
            .with_custom_name_visible(!self.text.is_empty())
            .with_armor_stand_flags(
                armor_stand_flags::SMALL
                    | armor_stand_flags::NO_BASE_PLATE
                    | armor_stand_flags::MARKER,
            )
    }

    /// Builds the `SpawnMob` packet for ArmorStand (mob type `30`).
    pub fn spawn_packet(&self) -> PlayClientbound {
        let (fx, fy, fz) = self.location.fixed_point_xyz();
        PlayClientbound::SpawnMob {
            entity_id: self.entity_id,
            mob_type: 30,
            x: fx,
            y: fy,
            z: fz,
            yaw: 0,
            pitch: 0,
            head_pitch: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            metadata: self.metadata(),
        }
    }
}

/// Live dropped item entity tracked by the server.
#[derive(Clone, Debug)]
pub struct DroppedItemEntry {
    pub entity_id: EntityId,
    pub world: String,
    pub location: Location,
    pub item: ItemStack,
    pub pickup_delay_ticks: u16,
    pub age_ticks: u32,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub on_ground: bool,
}

impl DroppedItemEntry {
    /// Builds `SpawnObject(kind=2)` and `EntityMetadata(item_slot)`.
    pub fn spawn_packets(&self) -> [PlayClientbound; 2] {
        let (fx, fy, fz) = self.location.fixed_point_xyz();
        let to_vel = |v: f64| -> i16 {
            (v * 8000.0).clamp(i16::MIN as f64, i16::MAX as f64) as i16
        };
        [
            PlayClientbound::SpawnObject {
                entity_id: self.entity_id,
                kind: 2,
                x: fx,
                y: fy,
                z: fz,
                pitch: 0,
                yaw: 0,
                data: 1,
                velocity: Some((to_vel(self.vx), to_vel(self.vy), to_vel(self.vz))),
            },
            PlayClientbound::EntityMetadata {
                entity_id: self.entity_id,
                metadata: EntityMetadata::new().with_item_slot(Some(self.item.clone())),
            },
        ]
    }
}

/// Live spawned mob entity tracked by the server.
#[derive(Clone, Debug)]
pub struct MobEntry {
    pub entity_id: EntityId,
    pub world: String,
    pub mob_type: u8,
    pub location: Location,
    pub custom_name: Option<String>,
}

impl MobEntry {
    /// Builds the `SpawnMob` packet with optional custom nametag metadata.
    pub fn spawn_packet(&self) -> PlayClientbound {
        let (fx, fy, fz) = self.location.fixed_point_xyz();
        let yaw_b = self.location.yaw_byte();
        let pitch_b = self.location.pitch_byte();
        let mut metadata = EntityMetadata::new().with_entity_flags(0);
        if let Some(ref name) = self.custom_name {
            metadata.set_custom_name(name);
            metadata.set_custom_name_visible(true);
        }
        PlayClientbound::SpawnMob {
            entity_id: self.entity_id,
            mob_type: self.mob_type,
            x: fx,
            y: fy,
            z: fz,
            yaw: yaw_b,
            pitch: pitch_b,
            head_pitch: yaw_b,
            vx: 0,
            vy: 0,
            vz: 0,
            metadata,
        }
    }
}

/// Converts a block/tick velocity component to Protocol 47 `i16` (`v * 8000`).
pub fn velocity_to_proto(v: f64) -> i16 {
    (v * 8000.0).clamp(i16::MIN as f64, i16::MAX as f64) as i16
}

/// Live non-living object entity tracked by the server (Fireball, PrimedTNT, EnderPearl,
/// Egg, Snowball, FallingBlock, etc.).
#[derive(Clone, Debug)]
pub struct ObjectEntityEntry {
    pub entity_id: EntityId,
    pub world: String,
    pub kind: i8,
    pub location: Location,
    pub velocity: (f64, f64, f64),
    pub data: i32,
}

impl ObjectEntityEntry {
    /// Builds `SpawnObject` (plus a follow-up `EntityVelocity` for Protocol 47 when `data == 0`
    /// and velocity is non-zero).
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let (fx, fy, fz) = self.location.fixed_point_xyz();
        let vx = velocity_to_proto(self.velocity.0);
        let vy = velocity_to_proto(self.velocity.1);
        let vz = velocity_to_proto(self.velocity.2);
        let mut pkts = Vec::with_capacity(2);
        pkts.push(PlayClientbound::SpawnObject {
            entity_id: self.entity_id,
            kind: self.kind,
            x: fx,
            y: fy,
            z: fz,
            pitch: self.location.pitch_byte(),
            yaw: self.location.yaw_byte(),
            data: self.data,
            velocity: Some((vx, vy, vz)),
        });
        if self.data <= 0 && (vx != 0 || vy != 0 || vz != 0) {
            pkts.push(PlayClientbound::EntityVelocity {
                entity_id: self.entity_id,
                velocity_x: vx,
                velocity_y: vy,
                velocity_z: vz,
            });
        }
        pkts
    }
}

/// Live server-simulated Arrow (`SpawnObject kind=60`) tracked at 20 Hz.
#[derive(Clone, Debug)]
pub struct ArrowEntry {
    pub entity_id: EntityId,
    pub world: String,
    pub shooter_uuid: Uuid,
    pub shooter_entity_id: EntityId,
    pub location: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub is_crit: bool,
    pub power_level: u8,
    pub punch_level: u8,
    pub flame: bool,
    pub in_ground: bool,
    pub in_ground_block: Option<BlockPos>,
    pub age_ticks: u32,
    pub in_ground_ticks: u32,
}

impl ArrowEntry {
    /// Builds `SpawnObject(kind=60, data=shooter_eid)` plus optional `ON_FIRE` / critical flag metadata.
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let (fx, fy, fz) = self.location.fixed_point_xyz();
        let vx = velocity_to_proto(self.vx);
        let vy = velocity_to_proto(self.vy);
        let vz = velocity_to_proto(self.vz);
        let mut pkts = Vec::with_capacity(2);
        pkts.push(PlayClientbound::SpawnObject {
            entity_id: self.entity_id,
            kind: 60,
            x: fx,
            y: fy,
            z: fz,
            pitch: self.location.pitch_byte(),
            yaw: self.location.yaw_byte(),
            data: self.shooter_entity_id.0.max(1),
            velocity: Some((vx, vy, vz)),
        });
        if self.is_crit || self.flame {
            let mut metadata = EntityMetadata::new();
            if self.flame {
                metadata = metadata.with_entity_flags(entity_flags::ON_FIRE);
            }
            if self.is_crit {
                metadata = metadata.with(16, MetadataValue::Byte(1));
            }
            pkts.push(PlayClientbound::EntityMetadata {
                entity_id: self.entity_id,
                metadata,
            });
        }
        pkts
    }
}

/// Live server-simulated Fishing Bobber (`SpawnObject kind=90`, `data=owner_eid`) tracked at 20 Hz.
#[derive(Clone, Debug)]
pub struct ActiveFishingBobber {
    pub entity_id: EntityId,
    pub owner_uuid: Uuid,
    pub owner_eid: EntityId,
    pub world_name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_lived: u32,
    pub stuck_in_ground: bool,
}

impl ActiveFishingBobber {
    /// Returns the bobber's current world [`Location`] with velocity-aligned yaw/pitch.
    pub fn location(&self) -> Location {
        let horiz = (self.vx * self.vx + self.vz * self.vz).sqrt();
        let yaw = ((-self.vx).atan2(self.vz).to_degrees()) as f32;
        let pitch = ((-self.vy).atan2(horiz).to_degrees()) as f32;
        Location::new(self.x, self.y, self.z, yaw, pitch, self.stuck_in_ground)
    }

    /// Builds `SpawnObject(kind=FISHING_HOOK (90), data=owner_eid)` with exact `owner_eid` (no `+1`).
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let loc = self.location();
        let (fx, fy, fz) = loc.fixed_point_xyz();
        let vx = velocity_to_proto(self.vx);
        let vy = velocity_to_proto(self.vy);
        let vz = velocity_to_proto(self.vz);
        vec![PlayClientbound::SpawnObject {
            entity_id: self.entity_id,
            kind: a05777mc_protocol::packets::play::clientbound::object_type::FISHING_HOOK,
            x: fx,
            y: fy,
            z: fz,
            pitch: loc.pitch_byte(),
            yaw: loc.yaw_byte(),
            data: self.owner_eid.0,
            velocity: Some((vx, vy, vz)),
        }]
    }
}

/// Live server-simulated thrown Splash Potion (`SpawnObject kind=73`, `data=potion_damage`) tracked at 20 Hz.
#[derive(Clone, Debug)]
pub struct ActiveSplashPotion {
    pub entity_id: EntityId,
    pub thrower_uuid: Uuid,
    pub world_name: String,
    pub potion_damage: i16,
    pub custom_effects: Vec<(i8, i8, i32)>,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_lived: u32,
}

impl ActiveSplashPotion {
    /// Returns the potion's current world [`Location`] with velocity-aligned yaw/pitch.
    pub fn location(&self) -> Location {
        let horiz = (self.vx * self.vx + self.vz * self.vz).sqrt();
        let yaw = ((-self.vx).atan2(self.vz).to_degrees()) as f32;
        let pitch = ((-self.vy).atan2(horiz).to_degrees()) as f32;
        Location::new(self.x, self.y, self.z, yaw, pitch, false)
    }

    /// Builds `SpawnObject(kind=SPLASH_POTION (73), data=potion_damage)` which automatically
    /// synthesizes modern `EntityMetadata` on `1.9–26.4.1+` via `VersionTranslator`.
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let loc = self.location();
        let (fx, fy, fz) = loc.fixed_point_xyz();
        let vx = velocity_to_proto(self.vx);
        let vy = velocity_to_proto(self.vy);
        let vz = velocity_to_proto(self.vz);
        vec![PlayClientbound::SpawnObject {
            entity_id: self.entity_id,
            kind: a05777mc_protocol::packets::play::clientbound::object_type::SPLASH_POTION,
            x: fx,
            y: fy,
            z: fz,
            pitch: loc.pitch_byte(),
            yaw: loc.yaw_byte(),
            data: i32::from(self.potion_damage as u16),
            velocity: Some((vx, vy, vz)),
        }]
    }
}

/// Legacy 1.8.9 item ID for Snowball.
pub const ITEM_SNOWBALL: i16 = 332;
/// Legacy 1.8.9 item ID for Egg.
pub const ITEM_EGG: i16 = 344;
/// Legacy 1.8.9 item ID for Bottle o' Enchanting (`experience_bottle`).
pub const ITEM_EXP_BOTTLE: i16 = 384;
/// Legacy 1.8.9 `SpawnObject` entity kind for thrown Bottle o' Enchanting (`experience_bottle`).
pub const OBJECT_TYPE_EXP_BOTTLE: i8 = 75;

/// Native throwable projectile type backed by `SpawnObject` (`61` = Snowball, `62` = Egg).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThrowableKind {
    /// Snowball (`ITEM_SNOWBALL = 332`, `SpawnObject kind = 61`).
    Snowball,
    /// Egg (`ITEM_EGG = 344`, `SpawnObject kind = 62`).
    Egg,
}

impl ThrowableKind {
    /// Maps a legacy 1.8.9 item ID (`332` or `344`) to its [`ThrowableKind`].
    #[inline]
    pub const fn from_item_id(item_id: i16) -> Option<Self> {
        match item_id {
            ITEM_SNOWBALL => Some(Self::Snowball),
            ITEM_EGG => Some(Self::Egg),
            _ => None,
        }
    }

    /// Returns the legacy 1.8.9 `SpawnObject` object kind (`61` = Snowball, `62` = Egg).
    #[inline]
    pub const fn object_kind(self) -> i8 {
        match self {
            Self::Snowball => a05777mc_protocol::packets::play::clientbound::object_type::SNOWBALL,
            Self::Egg => a05777mc_protocol::packets::play::clientbound::object_type::EGG,
        }
    }
}

/// Live server-simulated Snowball (`SpawnObject kind=61`) or Egg (`SpawnObject kind=62`)
/// tracked at 20 Hz.
#[derive(Clone, Debug)]
pub struct ActiveThrowable {
    pub entity_id: EntityId,
    pub kind: ThrowableKind,
    pub shooter_uuid: Uuid,
    pub world_name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_lived: u32,
}

impl ActiveThrowable {
    /// Returns the throwable's current world [`Location`] with velocity-aligned yaw/pitch.
    pub fn location(&self) -> Location {
        let horiz = (self.vx * self.vx + self.vz * self.vz).sqrt();
        let yaw = ((-self.vx).atan2(self.vz).to_degrees()) as f32;
        let pitch = ((-self.vy).atan2(horiz).to_degrees()) as f32;
        Location::new(self.x, self.y, self.z, yaw, pitch, false)
    }

    /// Builds `SpawnObject(kind=61|62, data=0, velocity=Some(...))` plus a follow-up
    /// `EntityVelocity` for Protocol 47 (where `data == 0` omits inline velocity on the wire).
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let loc = self.location();
        let (fx, fy, fz) = loc.fixed_point_xyz();
        let vx = velocity_to_proto(self.vx);
        let vy = velocity_to_proto(self.vy);
        let vz = velocity_to_proto(self.vz);
        let mut pkts = Vec::with_capacity(2);
        pkts.push(PlayClientbound::SpawnObject {
            entity_id: self.entity_id,
            kind: self.kind.object_kind(),
            x: fx,
            y: fy,
            z: fz,
            pitch: loc.pitch_byte(),
            yaw: loc.yaw_byte(),
            data: 0,
            velocity: Some((vx, vy, vz)),
        });
        if vx != 0 || vy != 0 || vz != 0 {
            pkts.push(PlayClientbound::EntityVelocity {
                entity_id: self.entity_id,
                velocity_x: vx,
                velocity_y: vy,
                velocity_z: vz,
            });
        }
        pkts
    }
}

/// Live server-simulated thrown Bottle o' Enchanting (`SpawnObject kind=75`) tracked at 20 Hz.
#[derive(Clone, Debug)]
pub struct ActiveExpBottle {
    pub entity_id: EntityId,
    pub owner_uuid: Uuid,
    pub world_name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_lived: u32,
}

impl ActiveExpBottle {
    /// Returns the bottle's current world [`Location`] with velocity-aligned yaw/pitch.
    pub fn location(&self) -> Location {
        let horiz = (self.vx * self.vx + self.vz * self.vz).sqrt();
        let yaw = ((-self.vx).atan2(self.vz).to_degrees()) as f32;
        let pitch = ((-self.vy).atan2(horiz).to_degrees()) as f32;
        Location::new(self.x, self.y, self.z, yaw, pitch, false)
    }

    /// Builds `SpawnObject(kind=75, data=0, velocity=Some(...))` plus a follow-up `EntityVelocity`
    /// for Protocol 47 (where `data == 0` omits inline velocity on the wire).
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let loc = self.location();
        let (fx, fy, fz) = loc.fixed_point_xyz();
        let vx = velocity_to_proto(self.vx);
        let vy = velocity_to_proto(self.vy);
        let vz = velocity_to_proto(self.vz);
        let mut pkts = Vec::with_capacity(2);
        pkts.push(PlayClientbound::SpawnObject {
            entity_id: self.entity_id,
            kind: OBJECT_TYPE_EXP_BOTTLE,
            x: fx,
            y: fy,
            z: fz,
            pitch: loc.pitch_byte(),
            yaw: loc.yaw_byte(),
            data: 0,
            velocity: Some((vx, vy, vz)),
        });
        if vx != 0 || vy != 0 || vz != 0 {
            pkts.push(PlayClientbound::EntityVelocity {
                entity_id: self.entity_id,
                velocity_x: vx,
                velocity_y: vy,
                velocity_z: vz,
            });
        }
        pkts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_npc_spec(id: &str) -> NpcSpec {
        NpcSpec::new(
            id,
            "§e§lBedWars Solo",
            "lobby",
            Location::new(10.5, 64.0, -4.5, 90.0, 0.0, true),
        )
    }

    #[test]
    fn npc_entry_with_valid_skin_emits_textures_property_and_spawn_packets() {
        let skin_value = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvYWJjIn19fQ==";
        let skin_signature = "mock-mojang-signature==";

        let mut spec = test_npc_spec("bw_solo");
        spec.skin_value = Some(skin_value.to_string());
        spec.skin_signature = Some(skin_signature.to_string());

        let entry = NpcEntry::new(EntityId(42), spec);
        assert_eq!(entry.profile.name, "NPC_42");

        let expected_prop = ProfileProperty {
            name: "textures".to_string(),
            value: skin_value.to_string(),
            signature: Some(skin_signature.to_string()),
        };
        assert_eq!(entry.profile.properties, vec![expected_prop.clone()]);

        let packets = entry.spawn_packets();

        match &packets[0] {
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].profile.uuid, entry.profile.uuid);
                assert_eq!(entries[0].profile.name, "NPC_42");
                assert_eq!(entries[0].profile.properties, vec![expected_prop]);
            }
            other => panic!("expected PlayerListItem(AddPlayer), got {other:?}"),
        }

        match &packets[1] {
            PlayClientbound::SpawnPlayer {
                entity_id,
                player_uuid,
                metadata,
                ..
            } => {
                assert_eq!(*entity_id, EntityId(42));
                assert_eq!(*player_uuid, entry.profile.uuid);
                assert_eq!(metadata.get(0), Some(&MetadataValue::Byte(0)));
                assert_eq!(metadata.get(6), Some(&MetadataValue::Float(20.0)));
                assert_eq!(metadata.get(10), Some(&MetadataValue::Byte(0x7F)));
            }
            other => panic!("expected SpawnPlayer, got {other:?}"),
        }

        match &packets[2] {
            PlayClientbound::EntityHeadLook { entity_id, .. } => {
                assert_eq!(*entity_id, EntityId(42));
            }
            other => panic!("expected EntityHeadLook, got {other:?}"),
        }
    }

    #[test]
    fn npc_entry_with_empty_or_whitespace_skin_value_omits_textures_property() {
        for (eid, raw_value) in [(7, Some(String::new())), (8, Some("  \t\n ".to_string())), (9, None)] {
            let mut spec = test_npc_spec("empty_skin");
            spec.skin_value = raw_value;
            spec.skin_signature = Some("unused-signature".to_string());

            let entry = NpcEntry::new(EntityId(eid), spec);
            assert_eq!(entry.profile.name, format!("NPC_{eid}"));
            assert!(
                entry.profile.properties.is_empty(),
                "empty/whitespace skin_value must never emit a textures property"
            );

            let packets = entry.spawn_packets();
            match &packets[0] {
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                    assert_eq!(entries.len(), 1);
                    assert!(entries[0].profile.properties.is_empty());
                }
                other => panic!("expected PlayerListItem(AddPlayer), got {other:?}"),
            }
        }
    }

    #[test]
    fn npc_entry_normalizes_empty_or_whitespace_skin_signature_to_none() {
        let skin_value = "eyJ0ZXh0dXJlcyI6e319";
        for (eid, raw_sig) in [
            (10, Some(String::new())),
            (11, Some(" \r\n\t ".to_string())),
            (12, None),
        ] {
            let mut spec = test_npc_spec("unsigned_skin");
            spec.skin_value = Some(skin_value.to_string());
            spec.skin_signature = raw_sig;

            let entry = NpcEntry::new(EntityId(eid), spec);
            let expected_prop = ProfileProperty {
                name: "textures".to_string(),
                value: skin_value.to_string(),
                signature: None,
            };
            assert_eq!(entry.profile.properties, vec![expected_prop.clone()]);

            let packets = entry.spawn_packets();
            match &packets[0] {
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                    assert_eq!(entries.len(), 1);
                    assert_eq!(entries[0].profile.properties, vec![expected_prop]);
                }
                other => panic!("expected PlayerListItem(AddPlayer), got {other:?}"),
            }
        }
    }

    #[test]
    fn npc_entry_spawn_packets_include_live_equipment_and_entity_flags() {
        let mut entry = NpcEntry::new(EntityId(77), test_npc_spec("replay_npc"));
        entry.entity_flags = entity_flags::CROUCHED | entity_flags::SPRINTING;
        entry.equipment[0] = Some(ItemStack::new(276, 1, 0)); // diamond sword
        entry.equipment[4] = Some(ItemStack::new(310, 1, 0)); // diamond helmet

        let packets = entry.spawn_packets();
        assert_eq!(packets.len(), 5);
        match &packets[1] {
            PlayClientbound::SpawnPlayer {
                current_item,
                metadata,
                ..
            } => {
                assert_eq!(*current_item, 276);
                assert_eq!(
                    metadata.get(0),
                    Some(&MetadataValue::Byte(
                        (entity_flags::CROUCHED | entity_flags::SPRINTING) as i8
                    ))
                );
            }
            other => panic!("expected SpawnPlayer, got {other:?}"),
        }
        assert!(matches!(
            &packets[3],
            PlayClientbound::EntityEquipment {
                entity_id: EntityId(77),
                slot: 0,
                item: Some(item),
            } if item.item_id == 276
        ));
        assert!(matches!(
            &packets[4],
            PlayClientbound::EntityEquipment {
                entity_id: EntityId(77),
                slot: 4,
                item: Some(item),
            } if item.item_id == 310
        ));
    }

    #[test]
    fn arrow_entry_spawn_packets_emit_on_fire_metadata_when_flame() {
        let arrow = ArrowEntry {
            entity_id: EntityId(99),
            world: "world".to_string(),
            shooter_uuid: Uuid::new_v4(),
            shooter_entity_id: EntityId(1),
            location: Location::new(0.0, 65.0, 0.0, 0.0, 0.0, false),
            vx: 0.0,
            vy: 0.0,
            vz: 2.0,
            is_crit: true,
            power_level: 2,
            punch_level: 0,
            flame: true,
            in_ground: false,
            in_ground_block: None,
            age_ticks: 0,
            in_ground_ticks: 0,
        };
        let packets = arrow.spawn_packets();
        assert_eq!(packets.len(), 2);
        match &packets[1] {
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } => {
                assert_eq!(*entity_id, EntityId(99));
                assert_eq!(
                    metadata.get(0),
                    Some(&MetadataValue::Byte(entity_flags::ON_FIRE as i8))
                );
                assert_eq!(metadata.get(16), Some(&MetadataValue::Byte(1)));
            }
            other => panic!("expected EntityMetadata, got {other:?}"),
        }
    }

    #[test]
    fn replay_npc_entry_emits_moving_nametag_armor_stand_spawn_teleport_and_despawn_packets() {
        let mut spec = NpcSpec::new(
            "replay_1_p_0",
            "StevePlayer",
            "replay_world",
            Location::new(10.5, 64.0, -4.5, 90.0, 0.0, true),
        );
        assert!(NpcEntry::needs_replay_nametag(&spec));
        assert!(!NpcEntry::needs_replay_nametag(&test_npc_spec("bw_solo")));
        let blank_replay = NpcSpec::new(
            "replay_1_p_1",
            "   ",
            "replay_world",
            Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
        );
        assert!(!NpcEntry::needs_replay_nametag(&blank_replay));

        let mut entry = NpcEntry::with_nametag(EntityId(100), Some(EntityId(101)), spec.clone());
        assert_eq!(entry.profile.name, "NPC_100");
        assert_eq!(entry.entity_ids(), vec![EntityId(100), EntityId(101)]);

        // Standing spawn packets include SpawnMob(30) for nametag ArmorStand at y + 1.95.
        let packets = entry.spawn_packets();
        assert_eq!(packets.len(), 4);
        match &packets[3] {
            PlayClientbound::SpawnMob {
                entity_id,
                mob_type,
                x,
                y,
                z,
                metadata,
                ..
            } => {
                assert_eq!(*entity_id, EntityId(101));
                assert_eq!(*mob_type, 30);
                let (ex, ey, ez) =
                    Location::new(10.5, 64.0 + 1.95, -4.5, 0.0, 0.0, false).fixed_point_xyz();
                assert_eq!((*x, *y, *z), (ex, ey, ez));
                assert_eq!(
                    metadata.get(0),
                    Some(&MetadataValue::Byte(entity_flags::INVISIBLE as i8))
                );
                assert_eq!(
                    metadata.get(2),
                    Some(&MetadataValue::String("StevePlayer".to_string()))
                );
                assert_eq!(metadata.get(3), Some(&MetadataValue::Byte(1)));
                assert_eq!(
                    metadata.get(10),
                    Some(&MetadataValue::Byte(
                        (armor_stand_flags::SMALL
                            | armor_stand_flags::NO_BASE_PLATE
                            | armor_stand_flags::MARKER) as i8
                    ))
                );
            }
            other => panic!("expected nametag SpawnMob, got {other:?}"),
        }

        // Sneaking lowers nametag y offset to 1.65; INVISIBLE hides custom_name_visible.
        entry.entity_flags = entity_flags::CROUCHED | entity_flags::INVISIBLE;
        assert_eq!(NpcEntry::nametag_y_offset(entry.entity_flags), 1.65);
        assert_eq!(
            entry.nametag_metadata().get(3),
            Some(&MetadataValue::Byte(0))
        );
        match entry.nametag_teleport_packet() {
            Some(PlayClientbound::EntityTeleport {
                entity_id,
                x,
                y,
                z,
                ..
            }) => {
                assert_eq!(entity_id, EntityId(101));
                let (ex, ey, ez) =
                    Location::new(10.5, 64.0 + 1.65, -4.5, 0.0, 0.0, false).fixed_point_xyz();
                assert_eq!((x, y, z), (ex, ey, ez));
            }
            other => panic!("expected nametag EntityTeleport, got {other:?}"),
        }

        // Despawn packet destroys both NPC and nametag ArmorStand.
        match entry.despawn_packet() {
            PlayClientbound::DestroyEntities { entity_ids } => {
                assert_eq!(entity_ids, vec![EntityId(100), EntityId(101)]);
            }
            other => panic!("expected DestroyEntities, got {other:?}"),
        }

        // Regular (non-nametag) NPC despawns only its own entity ID.
        spec.id = "lobby_npc".to_string();
        let plain = NpcEntry::new(EntityId(200), spec);
        assert_eq!(plain.entity_ids(), vec![EntityId(200)]);
        assert!(plain.nametag_spawn_packet().is_none());
        assert!(plain.nametag_teleport_packet().is_none());
    }
}
