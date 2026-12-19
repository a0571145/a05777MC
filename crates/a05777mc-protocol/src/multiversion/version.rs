//! Minecraft Java Edition protocol version registry and feature-flag helpers
//! spanning `1.8.9` (Protocol 47) through `26.4.1` (Protocol 779+) with forward compatibility.

use crate::multiversion::packet_ids::{
    clientbound_ids_for, clientbound_ids_ref, serverbound_ids_for, serverbound_ids_ref,
    ClientboundPacketIds, ServerboundPacketIds,
};
use std::fmt;

/// Protocol era grouping versions that share core wire-format semantics.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum ProtocolEra {
    V1_8,
    V1_9,
    V1_10,
    V1_11,
    V1_12,
    V1_13,
    V1_14,
    V1_15,
    V1_16,
    V1_16_2,
    V1_17,
    V1_18,
    V1_19,
    V1_19_1,
    V1_19_3,
    V1_19_4,
    V1_20,
    V1_20_2,
    V1_20_3,
    V1_20_5,
    V1_21,
    V1_21_2,
    V1_21_4,
    V1_21_5,
    V1_21_6,
    V1_21_9,
    V1_21_11,
    V26_1,
    V26_2,
    V26_3,
    V26_4,
}

/// Supported Minecraft Java Edition protocol version (`47` = 1.8.9 through `779+` = 26.4.1+).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ProtocolVersion {
    pub protocol: i32,
}

impl ProtocolVersion {
    pub const V1_8_9: Self = Self { protocol: 47 };
    pub const V1_9: Self = Self { protocol: 107 };
    pub const V1_9_1: Self = Self { protocol: 108 };
    pub const V1_9_2: Self = Self { protocol: 109 };
    pub const V1_9_4: Self = Self { protocol: 110 };
    pub const V1_10: Self = Self { protocol: 210 };
    pub const V1_11: Self = Self { protocol: 315 };
    pub const V1_11_2: Self = Self { protocol: 316 };
    pub const V1_12: Self = Self { protocol: 335 };
    pub const V1_12_1: Self = Self { protocol: 338 };
    pub const V1_12_2: Self = Self { protocol: 340 };
    pub const V1_13: Self = Self { protocol: 393 };
    pub const V1_13_1: Self = Self { protocol: 401 };
    pub const V1_13_2: Self = Self { protocol: 404 };
    pub const V1_14: Self = Self { protocol: 477 };
    pub const V1_14_1: Self = Self { protocol: 480 };
    pub const V1_14_2: Self = Self { protocol: 485 };
    pub const V1_14_3: Self = Self { protocol: 490 };
    pub const V1_14_4: Self = Self { protocol: 498 };
    pub const V1_15: Self = Self { protocol: 573 };
    pub const V1_15_1: Self = Self { protocol: 575 };
    pub const V1_15_2: Self = Self { protocol: 578 };
    pub const V1_16: Self = Self { protocol: 735 };
    pub const V1_16_1: Self = Self { protocol: 736 };
    pub const V1_16_2: Self = Self { protocol: 751 };
    pub const V1_16_3: Self = Self { protocol: 753 };
    pub const V1_16_4: Self = Self { protocol: 754 };
    pub const V1_17: Self = Self { protocol: 755 };
    pub const V1_17_1: Self = Self { protocol: 756 };
    pub const V1_18: Self = Self { protocol: 757 };
    pub const V1_18_2: Self = Self { protocol: 758 };
    pub const V1_19: Self = Self { protocol: 759 };
    pub const V1_19_2: Self = Self { protocol: 760 };
    pub const V1_19_3: Self = Self { protocol: 761 };
    pub const V1_19_4: Self = Self { protocol: 762 };
    pub const V1_20: Self = Self { protocol: 763 };
    pub const V1_20_2: Self = Self { protocol: 764 };
    pub const V1_20_4: Self = Self { protocol: 765 };
    pub const V1_20_6: Self = Self { protocol: 766 };
    pub const V1_21_1: Self = Self { protocol: 767 };
    pub const V1_21_3: Self = Self { protocol: 768 };
    pub const V1_21_4: Self = Self { protocol: 769 };
    pub const V1_21_5: Self = Self { protocol: 770 };
    pub const V1_21_6: Self = Self { protocol: 771 };
    pub const V1_21_8: Self = Self { protocol: 772 };
    pub const V1_21_10: Self = Self { protocol: 773 };
    pub const V1_21_11: Self = Self { protocol: 774 };
    pub const V26_1: Self = Self { protocol: 775 };
    pub const V26_2: Self = Self { protocol: 776 };
    pub const V26_3: Self = Self { protocol: 777 };
    pub const V26_4: Self = Self { protocol: 778 };
    pub const V26_4_1: Self = Self { protocol: 779 };

    /// Highest explicitly cataloged protocol number (`26.4.1`).
    pub const LATEST_KNOWN_PROTOCOL: i32 = 779;

    /// Returns `true` if `protocol` is an exact known Minecraft release protocol in `47..=779`.
    pub const fn is_known_protocol(protocol: i32) -> bool {
        matches!(
            protocol,
            47 | 107
                | 108
                | 109
                | 110
                | 210
                | 315
                | 316
                | 335
                | 338
                | 340
                | 393
                | 401
                | 404
                | 477
                | 480
                | 485
                | 490
                | 498
                | 573
                | 575
                | 578
                | 735
                | 736
                | 751
                | 753
                | 754
                | 755
                | 756
                | 757
                | 758
                | 759
                | 760
                | 761
                | 762
                | 763
                | 764
                | 765
                | 766
                | 767
                | 768
                | 769
                | 770
                | 771
                | 772
                | 773
                | 774
                | 775
                | 776
                | 777
                | 778
                | 779
        )
    }

    /// Resolves a protocol number into a [`ProtocolVersion`].
    ///
    /// Accepts all known releases (`47..=779`) and future release protocols (`> 779`) mapped
    /// via the latest era. Rejects pre-1.8 protocols (`< 47`), unrecognized snapshot gaps, and
    /// modern Minecraft snapshot protocols (`(protocol & 0x4000_0000) != 0`).
    pub const fn from_protocol(protocol: i32) -> Option<Self> {
        if (protocol & 0x4000_0000) != 0 {
            return None;
        }
        if protocol > Self::LATEST_KNOWN_PROTOCOL || Self::is_known_protocol(protocol) {
            Some(Self { protocol })
        } else {
            None
        }
    }

    /// Resolves a protocol number enforcing configured `[min_protocol, max_protocol]` and `allow_future_protocols`.
    pub const fn from_protocol_with_policy(
        protocol: i32,
        min_protocol: i32,
        max_protocol: i32,
        allow_future_protocols: bool,
    ) -> Option<Self> {
        if protocol < min_protocol || protocol < 47 || (protocol & 0x4000_0000) != 0 {
            return None;
        }
        if protocol > max_protocol {
            if allow_future_protocols && max_protocol >= Self::LATEST_KNOWN_PROTOCOL {
                return Some(Self { protocol });
            }
            return None;
        }
        if protocol <= Self::LATEST_KNOWN_PROTOCOL {
            if Self::is_known_protocol(protocol) {
                Some(Self { protocol })
            } else {
                None
            }
        } else if allow_future_protocols {
            Some(Self { protocol })
        } else {
            None
        }
    }

    /// Returns the human-readable Minecraft version string.
    pub const fn name(self) -> &'static str {
        match self.protocol {
            47 => "1.8.9",
            107 => "1.9",
            108 => "1.9.1",
            109 => "1.9.2",
            110 => "1.9.4",
            210 => "1.10.2",
            315 => "1.11",
            316 => "1.11.2",
            335 => "1.12",
            338 => "1.12.1",
            340 => "1.12.2",
            393 => "1.13",
            401 => "1.13.1",
            404 => "1.13.2",
            477 => "1.14",
            480 => "1.14.1",
            485 => "1.14.2",
            490 => "1.14.3",
            498 => "1.14.4",
            573 => "1.15",
            575 => "1.15.1",
            578 => "1.15.2",
            735 => "1.16",
            736 => "1.16.1",
            751 => "1.16.2",
            753 => "1.16.3",
            754 => "1.16.5",
            755 => "1.17",
            756 => "1.17.1",
            757 => "1.18.1",
            758 => "1.18.2",
            759 => "1.19",
            760 => "1.19.2",
            761 => "1.19.3",
            762 => "1.19.4",
            763 => "1.20.1",
            764 => "1.20.2",
            765 => "1.20.4",
            766 => "1.20.6",
            767 => "1.21.1",
            768 => "1.21.3",
            769 => "1.21.4",
            770 => "1.21.5",
            771 => "1.21.6",
            772 => "1.21.8",
            773 => "1.21.10",
            774 => "1.21.11",
            775 => "26.1.2",
            776 => "26.2",
            777 => "26.3",
            778 => "26.4",
            779 => "26.4.1",
            p if p > Self::LATEST_KNOWN_PROTOCOL => "26.4.1+",
            _ => "1.8.9+",
        }
    }

    /// Returns all valid vanilla `minecraft:core` known-pack version strings for this protocol (`1.20.5+`).
    pub const fn known_pack_versions(self) -> &'static [&'static str] {
        match self.protocol {
            766 => &["1.20.6", "1.20.5"],
            767 => &["1.21.1", "1.21"],
            768 => &["1.21.3", "1.21.2"],
            769 => &["1.21.4"],
            770 => &["1.21.5"],
            771 => &["1.21.6"],
            772 => &["1.21.8", "1.21.7"],
            773 => &["1.21.10", "1.21.9"],
            774 => &["1.21.11"],
            775 => &["26.1.2", "26.1.1", "26.1"],
            776 => &["26.2"],
            777 => &["26.3"],
            778 => &["26.4"],
            779 => &["26.4.1"],
            _ => &[],
        }
    }

    /// Returns the coarse [`ProtocolEra`] for this version.
    pub const fn era(self) -> ProtocolEra {
        match self.protocol {
            ..=106 => ProtocolEra::V1_8,
            107..=209 => ProtocolEra::V1_9,
            210..=314 => ProtocolEra::V1_10,
            315..=334 => ProtocolEra::V1_11,
            335..=392 => ProtocolEra::V1_12,
            393..=476 => ProtocolEra::V1_13,
            477..=572 => ProtocolEra::V1_14,
            573..=734 => ProtocolEra::V1_15,
            735..=750 => ProtocolEra::V1_16,
            751..=754 => ProtocolEra::V1_16_2,
            755..=756 => ProtocolEra::V1_17,
            757..=758 => ProtocolEra::V1_18,
            759 => ProtocolEra::V1_19,
            760 => ProtocolEra::V1_19_1,
            761 => ProtocolEra::V1_19_3,
            762 => ProtocolEra::V1_19_4,
            763 => ProtocolEra::V1_20,
            764 => ProtocolEra::V1_20_2,
            765 => ProtocolEra::V1_20_3,
            766 => ProtocolEra::V1_20_5,
            767 => ProtocolEra::V1_21,
            768 => ProtocolEra::V1_21_2,
            769 => ProtocolEra::V1_21_4,
            770 => ProtocolEra::V1_21_5,
            771..=772 => ProtocolEra::V1_21_6,
            773 => ProtocolEra::V1_21_9,
            774 => ProtocolEra::V1_21_11,
            775 => ProtocolEra::V26_1,
            776 => ProtocolEra::V26_2,
            777 => ProtocolEra::V26_3,
            778.. => ProtocolEra::V26_4,
        }
    }

    /// Returns `true` if this is the canonical native 1.8.9 (Protocol 47) version.
    pub const fn is_native_1_8_9(self) -> bool {
        self.protocol == 47
    }

    /// Returns `true` if this protocol is newer than the latest explicitly cataloged version (`779`).
    pub const fn is_future_protocol(self) -> bool {
        self.protocol > Self::LATEST_KNOWN_PROTOCOL
    }

    /// `1.20.2+` (`>= 764`) uses the Configuration state between Login and Play.
    pub const fn uses_configuration_state(self) -> bool {
        self.protocol >= 764
    }

    /// `1.14+` (`>= 477`) packs `BlockPos` as `(x << 38) | (z << 12) | y`.
    pub const fn uses_new_position_packing(self) -> bool {
        self.protocol >= 477
    }

    /// `1.12.2+` (`>= 340`) encodes `KeepAlive` IDs as 64-bit `i64` instead of `VarInt`.
    pub const fn uses_i64_keep_alive(self) -> bool {
        self.protocol >= 340
    }

    /// `1.13+` (`>= 393`) uses flattened numeric block state IDs instead of `(id << 4) | meta`.
    pub const fn uses_flattened_blocks(self) -> bool {
        self.protocol >= 393
    }

    /// `1.16+` (`>= 735`) encodes `LoginSuccess` UUID as 16 raw bytes instead of a string.
    pub const fn uses_uuid_bytes_in_login_success(self) -> bool {
        self.protocol >= 735
    }

    /// `1.19.3+` (`>= 761`) splits `PlayerListItem` into `PlayerInfoUpdate` + `PlayerInfoRemove`.
    pub const fn uses_player_info_update(self) -> bool {
        self.protocol >= 761
    }

    /// `1.20.3+` (`>= 765`) encodes text components in Play/Config as network NBT instead of JSON strings.
    pub const fn uses_nbt_text_component(self) -> bool {
        self.protocol >= 765
    }

    /// `1.20.5+` (`>= 766`) replaces Slot NBT with structured Data Components.
    pub const fn uses_data_components(self) -> bool {
        self.protocol >= 766
    }

    /// `1.17+` (`>= 755`) splits `Title` into separate title/subtitle/actionbar/times/clear packets.
    pub const fn uses_split_titles(self) -> bool {
        self.protocol >= 755
    }

    /// `1.13+` (`>= 393`) requires namespaced plugin channels (e.g. `minecraft:brand`, `bungeecord:main`).
    pub const fn uses_namespaced_plugin_channels(self) -> bool {
        self.protocol >= 393
    }

    /// `1.20.2+` (`>= 764`) spawns players via `SpawnEntity` instead of a dedicated `SpawnPlayer` packet.
    pub const fn uses_modern_spawn_entity_for_players(self) -> bool {
        self.protocol >= 764
    }

    /// `1.9+` (`>= 107`) applies attack cooldown unless `generic.attack_speed` attribute is raised.
    pub const fn requires_legacy_attack_speed_attr(self) -> bool {
        self.protocol >= 107
    }

    /// `1.20.2+` (`>= 764`) uses anonymous network NBT (no root empty name prefix).
    pub const fn uses_network_nbt(self) -> bool {
        self.protocol >= 764
    }

    /// `1.21.2+` (`>= 768`) uses `SynchronizePlayerPosition` with velocity vector and `i32` flags.
    pub const fn uses_new_player_pos_sync(self) -> bool {
        self.protocol >= 768
    }

    /// `1.21.5+` (`>= 770`) omits PalettedContainer `data_array_len` and uses prefixed Heightmap arrays.
    pub const fn uses_1_21_5_chunk_format(self) -> bool {
        self.protocol >= 770
    }

    /// `1.20.2+` (`>= 764`) uses 0-based `MobEffect` registry IDs instead of 1-based legacy IDs.
    pub const fn uses_0_based_mob_effects(self) -> bool {
        self.protocol >= 764
    }

    /// `1.21.9+` (`>= 773`) encodes entity velocity using compact `LpVec3`.
    pub const fn uses_lp_vec3(self) -> bool {
        self.protocol >= 773
    }

    /// `26.1+` (`>= 775`) replaces legacy time-of-day updates with world clocks.
    pub const fn uses_world_clocks(self) -> bool {
        self.protocol >= 775
    }

    /// `26.1+` (`>= 775`) writes a per-section fluid count field in chunk sections.
    pub const fn uses_chunk_fluid_count(self) -> bool {
        self.protocol >= 775
    }

    /// `26.1+` (`>= 775`) splits entity attack out of `Interact` into a dedicated `Attack` packet.
    pub const fn uses_split_attack_packet(self) -> bool {
        self.protocol >= 775
    }

    /// `26.2+` (`>= 776`) carries the `26.2` session identifier.
    pub const fn uses_26_2_session_id(self) -> bool {
        self.protocol >= 776
    }

    /// `26.3+` (`>= 777`) encodes gamemode fields as VarInt.
    pub const fn uses_26_3_varint_gamemode(self) -> bool {
        self.protocol >= 777
    }

    /// `26.4+` (`>= 778`) defers compression/encryption activation until `LoginFinished` / `ApplyOptions`
    /// and appends an `options: u8` bitmask (`0x01` encryption, `0x02` compression) to `LoginFinished`.
    pub const fn uses_26_4_deferred_connection_options(self) -> bool {
        self.protocol >= 778
    }

    /// `26.4+` (`>= 778`) removes `hashed_seed` and `is_debug` from `CommonPlayerSpawnInfo` (`JoinGame` & `Respawn`).
    pub const fn uses_26_4_spawn_info_format(self) -> bool {
        self.protocol >= 778
    }

    /// `26.4+` (`>= 778`) adds `start_immediately` to stepped `VecDelta` / `PositionPath` and `y_head_rot` to `EntityPositionSync`.
    pub const fn uses_26_4_entity_movement(self) -> bool {
        self.protocol >= 778
    }

    /// `26.4+` (`>= 778`) replaces `Explosion` knockback + trailing `play_sound` with `Optional<ParticleOptions>` + `Optional<Holder<SoundEvent>>`.
    pub const fn uses_26_4_explosion_format(self) -> bool {
        self.protocol >= 778
    }

    /// `26.4+` (`>= 778`) prepends `split_lines: bool` to `minecraft:tooltip_display`.
    pub const fn uses_26_4_tooltip_display_split_lines(self) -> bool {
        self.protocol >= 778
    }

    /// Returns the Play clientbound packet ID table for this version.
    pub const fn clientbound_ids(self) -> ClientboundPacketIds {
        clientbound_ids_for(self)
    }

    /// Returns a zero-copy `'static` reference to the Play clientbound packet ID table for this version.
    #[inline]
    pub const fn clientbound_ids_ref(self) -> &'static ClientboundPacketIds {
        clientbound_ids_ref(self)
    }

    /// Returns the Play serverbound packet ID table for this version.
    pub const fn serverbound_ids(self) -> ServerboundPacketIds {
        serverbound_ids_for(self)
    }

    /// Returns a zero-copy `'static` reference to the Play serverbound packet ID table for this version.
    #[inline]
    pub const fn serverbound_ids_ref(self) -> &'static ServerboundPacketIds {
        serverbound_ids_ref(self)
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.protocol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_enforces_max_cap_and_rejects_invalid_gaps_and_snapshots() {
        // Admin caps at 1.20.1 (763): neither 764 nor 779 should bypass max_protocol.
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(763, 47, 763, true),
            Some(ProtocolVersion::V1_20)
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(764, 47, 763, true),
            None
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(779, 47, 763, true),
            None
        );

        // With max_protocol >= LATEST_KNOWN_PROTOCOL (779), 779 is V26_4_1 and allow_future_protocols unlocks > 779.
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(779, 47, 779, true),
            Some(ProtocolVersion::V26_4_1)
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(779, 47, 779, false),
            Some(ProtocolVersion::V26_4_1)
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(779, 47, 778, true),
            None
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(780, 47, 779, true).map(|v| v.protocol),
            Some(780)
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(790, 47, 779, true).map(|v| v.protocol),
            Some(790)
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(780, 47, 779, false),
            None
        );

        // Known 1.9.1 (108) must be accepted.
        assert_eq!(
            ProtocolVersion::from_protocol(108),
            Some(ProtocolVersion::V1_9_1)
        );
        assert_eq!(ProtocolVersion::V1_9_1.name(), "1.9.1");
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(108, 47, 779, true),
            Some(ProtocolVersion::V1_9_1)
        );

        // Snapshot gaps (48..=106, 350, 700) must be rejected.
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(47, 47, 779, true),
            Some(ProtocolVersion::V1_8_9)
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(50, 47, 779, true),
            None
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(106, 47, 779, true),
            None
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(350, 47, 779, true),
            None
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(700, 47, 779, true),
            None
        );

        // Snapshot protocols with bit 30 set (0x4000_0000) must ALWAYS be rejected.
        let snap = 0x4000_0100;
        assert_eq!(ProtocolVersion::from_protocol(snap), None);
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(snap, 47, 779, true),
            None
        );
    }

    #[test]
    fn eras_known_packs_and_feature_flags() {
        assert_eq!(ProtocolVersion::V1_16.era(), ProtocolEra::V1_16);
        assert_eq!(ProtocolVersion::V1_16_1.era(), ProtocolEra::V1_16);
        assert_eq!(ProtocolVersion::V1_16_2.era(), ProtocolEra::V1_16_2);
        assert_eq!(ProtocolVersion::V1_16_4.era(), ProtocolEra::V1_16_2);
        assert_eq!(ProtocolVersion::V1_19.era(), ProtocolEra::V1_19);
        assert_eq!(ProtocolVersion::V1_19_2.era(), ProtocolEra::V1_19_1);
        assert_eq!(ProtocolVersion::V1_21_10.era(), ProtocolEra::V1_21_9);
        assert_eq!(ProtocolVersion::V1_21_11.era(), ProtocolEra::V1_21_11);
        assert_eq!(ProtocolVersion::V26_1.era(), ProtocolEra::V26_1);
        assert_eq!(ProtocolVersion::V26_2.era(), ProtocolEra::V26_2);
        assert_eq!(ProtocolVersion::V26_3.era(), ProtocolEra::V26_3);
        assert_eq!(ProtocolVersion::V26_4.era(), ProtocolEra::V26_4);
        assert_eq!(ProtocolVersion::V26_4_1.era(), ProtocolEra::V26_4);
        assert_eq!(ProtocolVersion::V26_4_1.name(), "26.4.1");
        assert_eq!(ProtocolVersion { protocol: 780 }.name(), "26.4.1+");

        assert_eq!(ProtocolVersion::V1_20_6.known_pack_versions(), &["1.20.6", "1.20.5"]);
        assert_eq!(
            ProtocolVersion::V26_1.known_pack_versions(),
            &["26.1.2", "26.1.1", "26.1"]
        );
        assert_eq!(ProtocolVersion::V26_3.known_pack_versions(), &["26.3"]);
        assert_eq!(ProtocolVersion::V26_4.known_pack_versions(), &["26.4"]);
        assert_eq!(ProtocolVersion::V26_4_1.known_pack_versions(), &["26.4.1"]);
        assert_eq!(ProtocolVersion::V1_20_4.known_pack_versions(), &[] as &[&str]);

        assert!(!ProtocolVersion::V1_20.uses_0_based_mob_effects());
        assert!(ProtocolVersion::V1_20_2.uses_0_based_mob_effects());
        assert!(!ProtocolVersion::V1_21_8.uses_lp_vec3());
        assert!(ProtocolVersion::V1_21_10.uses_lp_vec3());
        assert!(!ProtocolVersion::V1_21_11.uses_world_clocks());
        assert!(ProtocolVersion::V26_1.uses_world_clocks());
        assert!(ProtocolVersion::V26_1.uses_chunk_fluid_count());
        assert!(ProtocolVersion::V26_1.uses_split_attack_packet());
        assert!(!ProtocolVersion::V26_1.uses_26_2_session_id());
        assert!(ProtocolVersion::V26_2.uses_26_2_session_id());
        assert!(!ProtocolVersion::V26_2.uses_26_3_varint_gamemode());
        assert!(ProtocolVersion::V26_3.uses_26_3_varint_gamemode());
        assert!(!ProtocolVersion::V26_3.uses_26_4_deferred_connection_options());
        assert!(ProtocolVersion::V26_4.uses_26_4_deferred_connection_options());
        assert!(ProtocolVersion::V26_4_1.uses_26_4_deferred_connection_options());
        assert!(!ProtocolVersion::V26_3.uses_26_4_spawn_info_format());
        assert!(ProtocolVersion::V26_4.uses_26_4_spawn_info_format());
        assert!(ProtocolVersion::V26_4_1.uses_26_4_spawn_info_format());
        assert!(!ProtocolVersion::V26_3.uses_26_4_entity_movement());
        assert!(ProtocolVersion::V26_4.uses_26_4_entity_movement());
        assert!(ProtocolVersion::V26_4_1.uses_26_4_entity_movement());
        assert!(!ProtocolVersion::V26_3.uses_26_4_explosion_format());
        assert!(ProtocolVersion::V26_4.uses_26_4_explosion_format());
        assert!(ProtocolVersion::V26_4_1.uses_26_4_explosion_format());
        assert!(!ProtocolVersion::V26_3.uses_26_4_tooltip_display_split_lines());
        assert!(ProtocolVersion::V26_4.uses_26_4_tooltip_display_split_lines());
        assert!(ProtocolVersion::V26_4_1.uses_26_4_tooltip_display_split_lines());
    }

    #[test]
    fn future_protocol_rejected_when_allow_future_is_false_even_below_max_protocol() {
        let future = ProtocolVersion::LATEST_KNOWN_PROTOCOL + 1;
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(future, 47, future + 20, false),
            None
        );
        assert_eq!(
            ProtocolVersion::from_protocol_with_policy(future, 47, future + 20, true),
            Some(ProtocolVersion { protocol: future })
        );
    }
}
