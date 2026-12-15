//! Registries and Protocol 47 packet builders for fake entities: NPCs, ArmorStand holograms,
//! dropped items, and spawned mobs.

use a05777mc_protocol::{
    armor_stand_flags, entity_flags, EntityMetadata, MetadataValue, PlayClientbound,
    PlayerListAction, PlayerListAddEntry,
};
use a05777mc_types::{
    offline_uuid, BlockPos, ChatComponent, EntityId, GameMode, GameProfile, ItemStack, Location,
    NpcSpec, ProfileProperty,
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
    pub spec: NpcSpec,
    pub profile: GameProfile,
    pub last_yaw_byte: i8,
    pub last_pitch_byte: i8,
}

impl NpcEntry {
    /// Builds a new [`NpcEntry`] with deterministic offline UUID, strict ASCII `NPC_<id>` profile
    /// name (`<= 16` chars, `[A-Za-z0-9_]`), and skin properties.
    pub fn new(entity_id: EntityId, spec: NpcSpec) -> Self {
        let uuid = offline_uuid(&format!("a05777mc_npc:{}:{}", spec.id, entity_id.0));
        // Always use a strict ASCII `[A-Za-z0-9_]` profile name (<= 16 chars) with no `§`, spaces,
        // or CJK so modded/strict clients (Fabric/Lunar/Badlion/NeoForge) never reject NPCs.
        // Overhead `"NPC_<id>"` nametags are hidden via the `NPC_HIDE_NAMETAG_TEAM` scoreboard team,
        // while colored display names remain in `display_name` and ArmorStand holograms.
        let profile_name = format!("NPC_{}", entity_id.0);

        let mut properties = Vec::new();
        if let Some(ref value) = spec.skin_value {
            properties.push(ProfileProperty {
                name: "textures".to_string(),
                value: value.clone(),
                signature: spec.skin_signature.clone(),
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
            spec,
            profile,
            last_yaw_byte,
            last_pitch_byte,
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

    /// Builds the spawn packet sequence (`PlayerListItem(AddPlayer)`, `SpawnPlayer`, `EntityHeadLook`).
    pub fn spawn_packets(&self) -> [PlayClientbound; 3] {
        let (fx, fy, fz) = self.spec.location.fixed_point_xyz();
        let yaw_b = self.spec.location.yaw_byte();
        let pitch_b = self.spec.location.pitch_byte();
        let metadata = EntityMetadata::new()
            .with_entity_flags(0)
            .with_health(20.0)
            .with_skin_parts(0x7F);

        [
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(vec![
                self.player_list_entry(),
            ])),
            PlayClientbound::SpawnPlayer {
                entity_id: self.entity_id,
                player_uuid: self.profile.uuid,
                x: fx,
                y: fy,
                z: fz,
                yaw: yaw_b,
                pitch: pitch_b,
                current_item: 0,
                metadata,
            },
            PlayClientbound::EntityHeadLook {
                entity_id: self.entity_id,
                head_yaw: yaw_b,
            },
        ]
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
    pub in_ground: bool,
    pub in_ground_block: Option<BlockPos>,
    pub age_ticks: u32,
    pub in_ground_ticks: u32,
}

impl ArrowEntry {
    /// Builds `SpawnObject(kind=60, data=shooter_eid)` plus optional critical flag metadata (`index 16 = 1`).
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
        if self.is_crit {
            pkts.push(PlayClientbound::EntityMetadata {
                entity_id: self.entity_id,
                metadata: EntityMetadata::new().with(16, MetadataValue::Byte(1)),
            });
        }
        pkts
    }
}
