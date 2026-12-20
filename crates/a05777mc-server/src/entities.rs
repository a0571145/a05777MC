//! Registries and Protocol 47 packet builders for fake entities: NPCs, ArmorStand holograms,
//! dropped items, and spawned mobs.

use a05777mc_protocol::{
    armor_stand_flags, entity_flags, EntityMetadata, EntityProperty, MetadataValue,
    PlayClientbound, PlayerListAction, PlayerListAddEntry,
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

    /// Builds the spawn packet sequence (`PlayerListItem(AddPlayer)`, `SpawnPlayer`, `EntityHeadLook`,
    /// plus `EntityProperties(minecraft:scale)` when `spec.scale != 1.0`).
    pub fn spawn_packets(&self) -> Vec<PlayClientbound> {
        let (fx, fy, fz) = self.spec.location.fixed_point_xyz();
        let yaw_b = self.spec.location.yaw_byte();
        let pitch_b = self.spec.location.pitch_byte();
        let metadata = EntityMetadata::new()
            .with_entity_flags(0)
            .with_health(20.0)
            .with_skin_parts(0x7F);
        let has_scale = self.spec.scale.is_finite() && (self.spec.scale - 1.0).abs() > 1e-4;

        let mut packets = Vec::with_capacity(if has_scale { 4 } else { 3 });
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
            current_item: 0,
            metadata,
        });
        packets.push(PlayClientbound::EntityHeadLook {
            entity_id: self.entity_id,
            head_yaw: yaw_b,
        });
        if has_scale {
            packets.push(PlayClientbound::EntityProperties {
                entity_id: self.entity_id,
                properties: vec![EntityProperty {
                    key: "minecraft:scale".to_string(),
                    value: f64::from(self.spec.scale.clamp(0.0625, 16.0)),
                    modifiers: Vec::new(),
                }],
            });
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
    fn npc_entry_spawn_packets_emit_clamped_scale_property_only_when_non_unit() {
        // Default scale = 1.0 -> 3 packets (no EntityProperties).
        let unit_entry = NpcEntry::new(EntityId(100), test_npc_spec("unit_npc"));
        let unit_packets = unit_entry.spawn_packets();
        assert_eq!(unit_packets.len(), 3);
        assert!(
            !unit_packets
                .iter()
                .any(|p| matches!(p, PlayClientbound::EntityProperties { .. })),
            "scale=1.0 NPC must not emit EntityProperties"
        );

        // Non-finite scales -> 3 packets (no EntityProperties).
        for bad_scale in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut spec = test_npc_spec("nan_npc");
            spec.scale = bad_scale;
            let entry = NpcEntry::new(EntityId(101), spec);
            assert_eq!(entry.spawn_packets().len(), 3);
        }

        // Scaled NPC (8.0) and out-of-range clamping (0.0625..=16.0).
        for (eid, raw_scale, expected_value) in [
            (200, 8.0_f32, 8.0_f64),
            (201, 42.0_f32, 16.0_f64),
            (202, 0.001_f32, 0.0625_f64),
            (203, -5.0_f32, 0.0625_f64),
        ] {
            let mut spec = test_npc_spec("scaled_npc");
            spec.scale = raw_scale;
            let entry = NpcEntry::new(EntityId(eid), spec);
            let packets = entry.spawn_packets();
            assert_eq!(packets.len(), 4, "expected 4 packets for scale={raw_scale}");
            match &packets[3] {
                PlayClientbound::EntityProperties {
                    entity_id,
                    properties,
                } => {
                    assert_eq!(*entity_id, EntityId(eid));
                    assert_eq!(
                        properties,
                        &vec![EntityProperty {
                            key: "minecraft:scale".to_string(),
                            value: expected_value,
                            modifiers: Vec::new(),
                        }]
                    );
                }
                other => panic!("expected EntityProperties at index 3, got {other:?}"),
            }
        }
    }
}
