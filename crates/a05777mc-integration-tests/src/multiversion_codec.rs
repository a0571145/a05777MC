//! Spec-accurate client-side multi-version wire codec covering Minecraft 1.8.9 (47)
//! through Minecraft 26.4 (778) and forward protocols.

use anyhow::{bail, Context};
use a05777mc_protocol::multiversion::generated;
use a05777mc_protocol::multiversion::items::{
    decode_slot, encode_slot, reverse_item_id, translate_item_id,
};
use a05777mc_protocol::multiversion::nbt_text::{
    read_compound_entries, read_text_component, write_text_component, NbtValue,
};
use a05777mc_protocol::multiversion::translator::{
    read_lp_vec3, read_versioned_position, translate_channel_outbound, write_lp_vec3,
    write_versioned_position,
};
use a05777mc_protocol::multiversion::{
    reverse_block_state, ClientboundPacketIds, ProtocolVersion, ServerboundPacketIds, NO_PACKET_ID,
};
use a05777mc_protocol::{
    steer_flags, AttributeModifier, BlockChangeRecord, ChatPosition, ClientStatusAction,
    EntityActionKind, EntityMetadata, EntityProperty, MetadataValue, PacketDecode, PacketEncode,
    PacketReader, PacketWriter, PlayClientbound, PlayServerbound, PlayerListAction,
    PlayerListAddEntry, ResourcePackResult, ScoreboardObjectiveMode, TeamMode, TitleAction,
    UpdateScoreAction, UseEntityAction, METADATA_TERMINATOR,
};
use a05777mc_types::{
    ChatComponent, Difficulty, Dimension, EntityId, GameMode, GameProfile, PlayerAbilities,
    ProfileProperty,
};
use uuid::Uuid;

/// Decoded block entity entry carried inline inside a `1.9.4+` `ChunkData` packet.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedBlockEntity {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub type_id: Option<i32>,
    pub id: Option<String>,
    pub nbt_bytes: Vec<u8>,
}

/// Decoded clientbound Play packet together with version-specific metadata such as
/// `1.9+` `teleport_id`, `i64` keep-alive challenge IDs, `1.14–1.17.1` `UpdateLight`,
/// `1.13+` `TabComplete` transaction IDs, `26.1+` chunk section fluid counts, and
/// `1.9.4+` inline chunk block entities.
#[derive(Clone, Debug)]
pub struct DecodedClientbound {
    pub raw_packet_id: i32,
    pub packet: PlayClientbound,
    pub keep_alive_i64: Option<i64>,
    pub teleport_id: Option<i32>,
    pub spawned_player_entity_type: Option<i32>,
    pub entity_wire_pos: Option<(f64, f64, f64)>,
    pub entity_wire_delta_4096: Option<(i16, i16, i16)>,
    pub set_passengers: Option<(i32, Vec<i32>)>,
    pub update_light: Option<(i32, i32)>,
    pub tab_complete_tx_id: Option<i32>,
    pub tab_complete_span: Option<(i32, i32)>,
    pub update_view_distance: Option<i32>,
    pub hurt_animation_yaw: Option<f32>,
    pub chunk_section_fluid_counts: Option<Vec<i16>>,
    pub chunk_block_entities: Option<Vec<DecodedBlockEntity>>,
    pub player_list_listed: Option<Vec<(Uuid, bool)>>,
    pub player_list_actions: Option<u8>,
}

impl DecodedClientbound {
    fn plain(packet: PlayClientbound) -> Self {
        Self {
            raw_packet_id: NO_PACKET_ID,
            packet,
            keep_alive_i64: None,
            teleport_id: None,
            spawned_player_entity_type: None,
            entity_wire_pos: None,
            entity_wire_delta_4096: None,
            set_passengers: None,
            update_light: None,
            tab_complete_tx_id: None,
            tab_complete_span: None,
            update_view_distance: None,
            hurt_animation_yaw: None,
            chunk_section_fluid_counts: None,
            chunk_block_entities: None,
            player_list_listed: None,
            player_list_actions: None,
        }
    }
}

/// Encodes a `LoginStart` packet payload (`packet_id = 0x00`) for `version`.
pub fn encode_login_start(version: ProtocolVersion, username: &str, player_uuid: Uuid) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_string(username);
    if version.protocol == 759 {
        // 1.19.0: has_sig_data only (NO has_player_uuid!)
        w.write_bool(false);
    } else if version.protocol == 760 {
        // 1.19.1 - 1.19.2: has_sig_data + has_player_uuid + uuid
        w.write_bool(false);
        w.write_bool(true);
        w.write_uuid(&player_uuid);
    } else if (761..=763).contains(&version.protocol) {
        // 1.19.3 - 1.20.1: has_player_uuid + uuid
        w.write_bool(true);
        w.write_uuid(&player_uuid);
    } else if version.protocol >= 764 {
        // 1.20.2+: unconditional 16-byte UUID
        w.write_uuid(&player_uuid);
    }
    w.into_inner()
}

/// Result of decoding a Login-state clientbound packet for `version`.
#[derive(Clone, Debug)]
pub enum DecodedLoginPacket {
    Disconnect(ChatComponent),
    EncryptionRequest {
        server_id: String,
        public_key: Vec<u8>,
        verify_token: Vec<u8>,
        should_authenticate: bool,
    },
    /// `26.4+` (`>= 778`) `ClientboundKeyPacket (0x01)` for X25519 `SessionKeyExchange`.
    V26_4KeyRequest {
        salt: i64,
        server_id: String,
        server_key: Vec<u8>,
        should_authenticate: bool,
    },
    /// `26.4+` (`>= 778`) `ClientboundApplyOptionsPacket (0x06)`.
    ApplyOptions {
        options: u8,
    },
    LoginSuccess {
        uuid: Uuid,
        username: String,
        properties: Vec<ProfileProperty>,
        session_id: Option<Uuid>,
        options: Option<u8>,
    },
    SetCompression {
        threshold: i32,
    },
}

/// Decodes a Login-state clientbound packet for `version`.
pub fn decode_login_clientbound(
    version: ProtocolVersion,
    packet_id: i32,
    payload: &[u8],
) -> anyhow::Result<DecodedLoginPacket> {
    let mut r = PacketReader::new(payload);
    let pkt = match packet_id {
        0x00 => {
            let json = r.read_string()?;
            let reason = ChatComponent::from_json_str(&json)
                .unwrap_or_else(|_| ChatComponent::text(json));
            DecodedLoginPacket::Disconnect(reason)
        }
        0x01 => {
            if version.uses_26_4_deferred_connection_options() {
                let salt = r.read_i64()?;
                let server_id = r.read_string()?;
                let pk_len = r.read_varint()? as usize;
                let server_key = r.read_bytes(pk_len)?.to_vec();
                let should_authenticate = r.read_bool()?;
                DecodedLoginPacket::V26_4KeyRequest {
                    salt,
                    server_id,
                    server_key,
                    should_authenticate,
                }
            } else {
                let server_id = r.read_string()?;
                let pk_len = r.read_varint()? as usize;
                let public_key = r.read_bytes(pk_len)?.to_vec();
                let vt_len = r.read_varint()? as usize;
                let verify_token = r.read_bytes(vt_len)?.to_vec();
                let should_authenticate = if version.protocol >= 766 {
                    r.read_bool()?
                } else {
                    true
                };
                DecodedLoginPacket::EncryptionRequest {
                    server_id,
                    public_key,
                    verify_token,
                    should_authenticate,
                }
            }
        }
        0x02 => {
            let uuid = if version.uses_uuid_bytes_in_login_success() {
                r.read_uuid()?
            } else {
                let s = r.read_string()?;
                Uuid::parse_str(&s).with_context(|| format!("invalid LoginSuccess UUID '{s}'"))?
            };
            let username = r.read_string()?;
            let mut properties = Vec::new();
            if version.protocol >= 759 {
                let count = r.read_varint()?.max(0) as usize;
                for _ in 0..count {
                    let name = r.read_string()?;
                    let value = r.read_string()?;
                    let signed = r.read_bool()?;
                    let signature = if signed { Some(r.read_string()?) } else { None };
                    properties.push(ProfileProperty {
                        name,
                        value,
                        signature,
                    });
                }
            }
            if version.protocol == 766 || version.protocol == 767 {
                let _strict_error_handling = r.read_bool()?;
            }
            let session_id = if version.uses_26_2_session_id() {
                Some(r.read_uuid()?)
            } else {
                None
            };
            let options = if version.uses_26_4_deferred_connection_options() {
                Some(r.read_u8()?)
            } else {
                None
            };
            DecodedLoginPacket::LoginSuccess {
                uuid,
                username,
                properties,
                session_id,
                options,
            }
        }
        0x03 => {
            let threshold = r.read_varint()?;
            DecodedLoginPacket::SetCompression { threshold }
        }
        0x06 if version.uses_26_4_deferred_connection_options() => {
            let options = r.read_u8()?;
            DecodedLoginPacket::ApplyOptions { options }
        }
        other => bail!("unexpected Login clientbound packet ID 0x{other:02X}"),
    };
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in Login clientbound 0x{packet_id:02X} for {version}",
            r.remaining()
        );
    }
    Ok(pkt)
}

/// Encodes a canonical [`PlayServerbound`] packet into versioned `(packet_id, payload)` bytes.
pub fn encode_play_serverbound(
    version: ProtocolVersion,
    packet: &PlayServerbound,
    action_seq: i32,
) -> anyhow::Result<(i32, Vec<u8>)> {
    if version == ProtocolVersion::V1_8_9 {
        if matches!(packet, PlayServerbound::ClientTickEnd) {
            bail!(
                "PlayServerbound::ClientTickEnd is unsupported on {version} (protocol {} < 768)",
                version.protocol
            );
        }
        return Ok((packet.packet_id(), packet.encode_payload()));
    }

    let ids: ServerboundPacketIds = version.serverbound_ids();
    let mut w = PacketWriter::new();

    match packet {
        PlayServerbound::KeepAlive { keep_alive_id } => {
            if version.uses_i64_keep_alive() {
                w.write_i64(i64::from(*keep_alive_id));
            } else {
                w.write_varint(*keep_alive_id);
            }
            Ok((ids.keep_alive, w.into_inner()))
        }
        PlayServerbound::ChatMessage { message } => {
            if let Some(cmd) = message.strip_prefix('/') {
                if ids.chat_command != NO_PACKET_ID {
                    w.write_string(cmd);
                    if version.protocol >= 759 && version.protocol < 766 {
                        if version.protocol == 759 {
                            w.write_i64(0);
                            w.write_i64(0);
                            w.write_varint(0);
                            w.write_bool(false);
                        } else if version.protocol == 760 {
                            w.write_i64(0);
                            w.write_i64(0);
                            w.write_varint(0);
                            w.write_bool(false);
                            w.write_varint(0);
                            w.write_bool(false);
                        } else {
                            w.write_i64(0);
                            w.write_i64(0);
                            w.write_varint(0);
                            w.write_varint(0);
                            w.write_bytes(&[0u8; 3]);
                        }
                    }
                    return Ok((ids.chat_command, w.into_inner()));
                }
            }

            w.write_string(message);
            if version.protocol >= 759 {
                w.write_i64(0);
                w.write_i64(0);
                if version.protocol == 759 {
                    w.write_varint(0);
                    w.write_bool(false);
                } else if version.protocol == 760 {
                    w.write_varint(0);
                    w.write_bool(false);
                    w.write_varint(0);
                    w.write_bool(false);
                } else {
                    w.write_bool(false);
                    w.write_varint(0);
                    w.write_bytes(&[0u8; 3]);
                    if version.protocol >= 770 {
                        w.write_u8(0);
                    }
                }
            }
            Ok((ids.chat_message, w.into_inner()))
        }
        PlayServerbound::UseEntity {
            target_entity_id,
            action,
        } => {
            if version.uses_split_attack_packet() {
                // 26.1+ (>= 775): dedicated Attack (0x01) vs Interact (0x1A with LpVec3 location)
                match action {
                    UseEntityAction::Attack => {
                        w.write_varint(target_entity_id.0);
                        return Ok((ids.attack, w.into_inner()));
                    }
                    UseEntityAction::Interact => {
                        w.write_varint(target_entity_id.0);
                        w.write_varint(0); // main hand
                        write_lp_vec3(&mut w, 0.0, 0.0, 0.0);
                        w.write_bool(false); // secondary_action
                        return Ok((ids.use_entity, w.into_inner()));
                    }
                    UseEntityAction::InteractAt {
                        target_x,
                        target_y,
                        target_z,
                    } => {
                        w.write_varint(target_entity_id.0);
                        w.write_varint(0); // main hand
                        write_lp_vec3(
                            &mut w,
                            f64::from(*target_x),
                            f64::from(*target_y),
                            f64::from(*target_z),
                        );
                        w.write_bool(false); // secondary_action
                        return Ok((ids.use_entity, w.into_inner()));
                    }
                }
            }
            w.write_varint(target_entity_id.0);
            match action {
                UseEntityAction::Interact => {
                    w.write_varint(0);
                    if version.protocol >= 107 {
                        w.write_varint(0);
                    }
                }
                UseEntityAction::Attack => {
                    w.write_varint(1);
                }
                UseEntityAction::InteractAt {
                    target_x,
                    target_y,
                    target_z,
                } => {
                    w.write_varint(2);
                    w.write_f32(*target_x);
                    w.write_f32(*target_y);
                    w.write_f32(*target_z);
                    if version.protocol >= 107 {
                        w.write_varint(0);
                    }
                }
            }
            if version.protocol >= 735 {
                w.write_bool(false);
            }
            Ok((ids.use_entity, w.into_inner()))
        }
        PlayServerbound::Player { on_ground } => {
            write_ground_flag(&mut w, version, *on_ground);
            Ok((ids.player, w.into_inner()))
        }
        PlayServerbound::PlayerPosition {
            x,
            feet_y,
            z,
            on_ground,
        } => {
            w.write_f64(*x);
            w.write_f64(*feet_y);
            w.write_f64(*z);
            write_ground_flag(&mut w, version, *on_ground);
            Ok((ids.player_position, w.into_inner()))
        }
        PlayServerbound::PlayerLook {
            yaw,
            pitch,
            on_ground,
        } => {
            w.write_f32(*yaw);
            w.write_f32(*pitch);
            write_ground_flag(&mut w, version, *on_ground);
            Ok((ids.player_look, w.into_inner()))
        }
        PlayServerbound::PlayerPositionAndLook {
            x,
            feet_y,
            z,
            yaw,
            pitch,
            on_ground,
        } => {
            w.write_f64(*x);
            w.write_f64(*feet_y);
            w.write_f64(*z);
            w.write_f32(*yaw);
            w.write_f32(*pitch);
            write_ground_flag(&mut w, version, *on_ground);
            Ok((ids.player_position_and_look, w.into_inner()))
        }
        PlayServerbound::PlayerDigging {
            status,
            location,
            face,
        } => {
            // 1.9+ (>= 107): VarInt status; 26.3+ (>= 777) inserted CHANGE_DESTROY_DIRECTION at 1.
            let wire_status = if version.protocol >= 777 && *status >= 1 {
                i32::from(*status) + 1
            } else {
                i32::from(*status)
            };
            w.write_varint(wire_status);
            write_versioned_position(&mut w, *location, version);
            w.write_i8(*face as i8);
            if version.protocol >= 759 {
                w.write_varint(action_seq);
            }
            Ok((ids.player_digging, w.into_inner()))
        }
        PlayServerbound::PlayerBlockPlacement {
            location,
            face,
            held_item: _,
            cursor_x,
            cursor_y,
            cursor_z,
        } => {
            let cx = f32::from(*cursor_x) / 16.0;
            let cy = f32::from(*cursor_y) / 16.0;
            let cz = f32::from(*cursor_z) / 16.0;
            if version.protocol < 477 {
                write_versioned_position(&mut w, *location, version);
                w.write_varint(i32::from(*face));
                w.write_varint(0);
                if version.protocol >= 315 {
                    w.write_f32(cx);
                    w.write_f32(cy);
                    w.write_f32(cz);
                } else {
                    w.write_u8(*cursor_x);
                    w.write_u8(*cursor_y);
                    w.write_u8(*cursor_z);
                }
            } else {
                w.write_varint(0);
                write_versioned_position(&mut w, *location, version);
                w.write_varint(i32::from(*face));
                w.write_f32(cx);
                w.write_f32(cy);
                w.write_f32(cz);
                w.write_bool(false);
                if version.protocol >= 768 {
                    w.write_bool(false);
                }
                if version.protocol >= 759 {
                    w.write_varint(action_seq);
                }
            }
            Ok((ids.player_block_placement, w.into_inner()))
        }
        PlayServerbound::HeldItemChange { slot } => {
            w.write_i16(*slot);
            Ok((ids.held_item_change, w.into_inner()))
        }
        PlayServerbound::Animation => {
            if version.protocol >= 777 && ids.punch != NO_PACKET_ID {
                // 26.3+ (>= 777): SwingArm removed; Punch (0x2E) has 0-byte payload.
                return Ok((ids.punch, Vec::new()));
            }
            if version.protocol >= 107 {
                w.write_varint(0);
            }
            Ok((ids.animation, w.into_inner()))
        }
        PlayServerbound::EntityAction {
            entity_id,
            action,
            action_parameter,
        } => {
            if version.protocol >= 771 {
                // 1.21.6+ removed StartSneaking/StopSneaking from PlayerCommand (EntityAction);
                // sneak is communicated via PlayerInput (bit 0x20), NEVER raw 0/1 action IDs!
                match action {
                    EntityActionKind::StartSneaking => {
                        w.write_u8(0x20);
                        return Ok((ids.steer_vehicle, w.into_inner()));
                    }
                    EntityActionKind::StopSneaking => {
                        w.write_u8(0x00);
                        return Ok((ids.steer_vehicle, w.into_inner()));
                    }
                    EntityActionKind::LeaveBed => {
                        w.write_varint(entity_id.0);
                        w.write_varint(0);
                        w.write_varint(*action_parameter);
                        return Ok((ids.entity_action, w.into_inner()));
                    }
                    EntityActionKind::StartSprinting => {
                        w.write_varint(entity_id.0);
                        w.write_varint(1);
                        w.write_varint(*action_parameter);
                        return Ok((ids.entity_action, w.into_inner()));
                    }
                    EntityActionKind::StopSprinting => {
                        w.write_varint(entity_id.0);
                        w.write_varint(2);
                        w.write_varint(*action_parameter);
                        return Ok((ids.entity_action, w.into_inner()));
                    }
                    EntityActionKind::HorseJump => {
                        w.write_varint(entity_id.0);
                        w.write_varint(3);
                        w.write_varint(*action_parameter);
                        return Ok((ids.entity_action, w.into_inner()));
                    }
                    EntityActionKind::OpenInventory => {
                        w.write_varint(entity_id.0);
                        w.write_varint(5);
                        w.write_varint(*action_parameter);
                        return Ok((ids.entity_action, w.into_inner()));
                    }
                }
            }
            w.write_varint(entity_id.0);
            w.write_varint(action.as_i32());
            w.write_varint(*action_parameter);
            Ok((ids.entity_action, w.into_inner()))
        }
        PlayServerbound::SteerVehicle {
            sideways,
            forward,
            flags,
        } => {
            if version.protocol >= 768 {
                let mut input = 0u8;
                if *forward > 0.5 {
                    input |= 0x01;
                } else if *forward < -0.5 {
                    input |= 0x02;
                }
                if *sideways > 0.5 {
                    input |= 0x04;
                } else if *sideways < -0.5 {
                    input |= 0x08;
                }
                if (*flags & steer_flags::JUMP) != 0 {
                    input |= 0x10;
                }
                if (*flags & steer_flags::UNMOUNT) != 0 {
                    input |= 0x20;
                }
                w.write_u8(input);
            } else {
                w.write_f32(*sideways);
                w.write_f32(*forward);
                w.write_u8(*flags);
            }
            Ok((ids.steer_vehicle, w.into_inner()))
        }
        PlayServerbound::CloseWindow { window_id } => {
            if version.protocol >= 768 {
                w.write_varint(i32::from(*window_id));
            } else {
                w.write_u8(*window_id);
            }
            Ok((ids.close_window, w.into_inner()))
        }
        PlayServerbound::EnchantItem {
            window_id,
            enchantment,
        } => {
            if ids.enchant_item == NO_PACKET_ID {
                bail!(
                    "PlayServerbound::EnchantItem is unsupported on {version} (protocol {})",
                    version.protocol
                );
            }
            if version.protocol >= 768 {
                w.write_varint(i32::from(*window_id));
                w.write_varint(i32::from(*enchantment));
            } else {
                w.write_i8(*window_id as i8);
                w.write_i8(*enchantment);
            }
            Ok((ids.enchant_item, w.into_inner()))
        }
        PlayServerbound::ClickWindow {
            window_id,
            slot,
            button,
            action_number,
            mode,
            clicked_item,
        } => {
            if version.protocol < 755 {
                w.write_u8(*window_id);
                w.write_i16(*slot);
                w.write_i8(*button);
                w.write_i16(*action_number);
                w.write_varint(i32::from(*mode));
                encode_slot(&mut w, clicked_item, version);
            } else {
                if version.protocol >= 768 {
                    w.write_varint(i32::from(*window_id));
                } else {
                    w.write_u8(*window_id);
                }
                if version.protocol >= 756 {
                    w.write_varint(0); // state_id
                }
                w.write_i16(*slot);
                w.write_i8(*button);
                w.write_varint(i32::from(*mode));
                w.write_varint(0); // changed_slots count
                if version.protocol >= 770 {
                    encode_hashed_stack(&mut w, clicked_item, version);
                } else {
                    encode_slot(&mut w, clicked_item, version);
                }
            }
            Ok((ids.click_window, w.into_inner()))
        }
        PlayServerbound::TransactionPong { id, accepted } => {
            if version.protocol < 755 {
                w.write_i8(0);
                w.write_i16(*id as i16);
                w.write_bool(*accepted);
                Ok((ids.confirm_transaction, w.into_inner()))
            } else {
                w.write_i32(*id);
                Ok((ids.pong, w.into_inner()))
            }
        }
        PlayServerbound::CreativeInventoryAction { slot, clicked_item } => {
            w.write_i16(*slot);
            if version.protocol >= 770 {
                encode_untrusted_slot(&mut w, clicked_item, version);
            } else {
                encode_slot(&mut w, clicked_item, version);
            }
            Ok((ids.creative_inventory_action, w.into_inner()))
        }
        PlayServerbound::PlayerAbilities(ab) => {
            let flags = u8::from(ab.invulnerable)
                | (u8::from(ab.flying) << 1)
                | (u8::from(ab.allow_flying) << 2)
                | (u8::from(ab.creative_mode) << 3);
            w.write_u8(flags);
            if version.protocol < 735 {
                // 1.8 - 1.15.2 (< 735) include flying_speed & walking_speed; removed in 1.16 (735).
                w.write_f32(ab.flying_speed);
                w.write_f32(ab.walking_speed);
            }
            Ok((ids.player_abilities, w.into_inner()))
        }
        PlayServerbound::TabComplete {
            text,
            looked_at_block: _,
        } => {
            if version.protocol < 393 {
                w.write_string(text);
                w.write_bool(false);
                w.write_bool(false);
            } else {
                w.write_varint(action_seq);
                w.write_string(text);
            }
            Ok((ids.tab_complete, w.into_inner()))
        }
        PlayServerbound::ClientSettings {
            locale,
            view_distance,
            chat_mode,
            chat_colors,
            displayed_skin_parts,
        } => {
            w.write_string(locale);
            w.write_i8(*view_distance);
            w.write_varint(i32::from(*chat_mode));
            w.write_bool(*chat_colors);
            w.write_u8(*displayed_skin_parts);
            w.write_varint(1);
            if version.protocol >= 755 {
                w.write_bool(false);
            }
            if version.protocol >= 757 {
                w.write_bool(true);
            }
            if version.protocol >= 768 {
                w.write_varint(0);
            }
            Ok((ids.client_settings, w.into_inner()))
        }
        PlayServerbound::ClientStatus { action } => {
            w.write_varint(match action {
                ClientStatusAction::PerformRespawn => 0,
                ClientStatusAction::RequestStats => 1,
                ClientStatusAction::OpenInventoryAchievement => 2,
            });
            Ok((ids.client_status, w.into_inner()))
        }
        PlayServerbound::PluginMessage { channel, data } => {
            let wire_ch = translate_channel_outbound(channel, version);
            w.write_string(&wire_ch);
            w.write_bytes(data);
            Ok((ids.plugin_message, w.into_inner()))
        }
        PlayServerbound::Spectate { target_player } => {
            w.write_uuid(target_player);
            Ok((ids.spectate, w.into_inner()))
        }
        PlayServerbound::ResourcePackStatus { hash, result } => {
            if version.protocol >= 765 {
                w.write_uuid(&Uuid::nil());
            }
            if version.protocol < 210 {
                w.write_string(hash);
            }
            w.write_varint(match result {
                ResourcePackResult::SuccessfullyLoaded => 0,
                ResourcePackResult::Declined => 1,
                ResourcePackResult::FailedDownload => 2,
                ResourcePackResult::Accepted => 3,
            });
            Ok((ids.resource_pack_status, w.into_inner()))
        }
        PlayServerbound::ClientTickEnd => {
            if ids.client_tick_end == NO_PACKET_ID {
                bail!(
                    "PlayServerbound::ClientTickEnd is unsupported on {version} (protocol {} < 768)",
                    version.protocol
                );
            }
            Ok((ids.client_tick_end, Vec::new()))
        }
        PlayServerbound::RenameItem { name } => {
            if version.protocol < 393 {
                w.write_string("MC|ItemName");
                w.write_string(name);
                Ok((ids.plugin_message, w.into_inner()))
            } else {
                if ids.rename_item == NO_PACKET_ID {
                    bail!(
                        "PlayServerbound::RenameItem is unsupported on {version} (protocol {})",
                        version.protocol
                    );
                }
                w.write_string(name);
                Ok((ids.rename_item, w.into_inner()))
            }
        }
    }
}

fn encode_hashed_stack(
    w: &mut PacketWriter,
    slot: &a05777mc_types::Slot,
    version: ProtocolVersion,
) {
    match slot {
        Some(item) if item.item_id > 0 && item.count > 0 => {
            w.write_bool(true);
            w.write_varint(translate_item_id(item.item_id, item.damage, version));
            w.write_varint(i32::from(item.count));
            w.write_varint(0);
            w.write_varint(0);
        }
        _ => w.write_bool(false),
    }
}

/// Encodes a `1.21.5+` (`>= 770`) `UntrustedSlot` (`DELIMITED_STREAM_CODEC`), where every added
/// data component is prefixed with its `VarInt` byte length.
fn encode_untrusted_slot(
    w: &mut PacketWriter,
    slot: &a05777mc_types::Slot,
    version: ProtocolVersion,
) {
    match slot {
        Some(item) if item.item_id > 0 && item.count > 0 => {
            w.write_varint(i32::from(item.count));
            w.write_varint(translate_item_id(item.item_id, item.damage, version));

            let mut comps: Vec<(i32, Vec<u8>)> = Vec::new();
            if item.damage > 0 && is_damageable_item(item.item_id) {
                if let Some(id) = generated::data_component_name_to_id(version.protocol, "damage") {
                    let mut cw = PacketWriter::new();
                    cw.write_varint(i32::from(item.damage));
                    comps.push((id, cw.into_inner()));
                }
            }
            if let Some(raw_nbt) = item.nbt_bytes.as_deref() {
                if raw_nbt.len() >= 4 && raw_nbt[0] == 0x0A {
                    let name_len = u16::from_be_bytes([raw_nbt[1], raw_nbt[2]]) as usize;
                    if 3 + name_len < raw_nbt.len() {
                        if let Some(id) =
                            generated::data_component_name_to_id(version.protocol, "custom_data")
                        {
                            let mut net_nbt = Vec::with_capacity(1 + raw_nbt.len() - (3 + name_len));
                            net_nbt.push(0x0A);
                            net_nbt.extend_from_slice(&raw_nbt[3 + name_len..]);
                            comps.push((id, net_nbt));
                        }
                    }
                }
            }

            w.write_varint(comps.len() as i32);
            w.write_varint(0); // removed_count
            for (comp_id, payload) in comps {
                w.write_varint(comp_id);
                w.write_varint(payload.len() as i32); // DELIMITED_STREAM_CODEC byte length
                w.write_bytes(&payload);
            }
        }
        _ => w.write_varint(0),
    }
}

const fn is_damageable_item(item_id: i16) -> bool {
    matches!(
        item_id,
        256..=259
            | 261
            | 267..=279
            | 283..=286
            | 290..=294
            | 298..=317
            | 346
            | 359
            | 398
    )
}

/// Encodes a `1.9+` ConfirmTeleportation packet for `version`.
pub fn encode_confirm_teleportation(
    version: ProtocolVersion,
    teleport_id: i32,
) -> Option<(i32, Vec<u8>)> {
    let id = version.serverbound_ids().confirm_teleportation;
    if id == NO_PACKET_ID {
        return None;
    }
    let mut w = PacketWriter::new();
    w.write_varint(teleport_id);
    if version.protocol >= 777 {
        // 26.3+ (>= 777): trailing accepted position & look (x, y, z, yaw, pitch)
        w.write_f64(0.0);
        w.write_f64(0.0);
        w.write_f64(0.0);
        w.write_f32(0.0);
        w.write_f32(0.0);
    }
    Some((id, w.into_inner()))
}

/// Encodes a `1.9+` `UseItem` right-click packet for `version`.
pub fn encode_use_item(
    version: ProtocolVersion,
    hand: i32,
    sequence: i32,
) -> Option<(i32, Vec<u8>)> {
    encode_use_item_with_look(version, hand, sequence, 0.0, 0.0)
}

/// Encodes a `1.9+` `UseItem` right-click packet with explicit `1.21+` (`>= 767`) `yaw` and `pitch`.
pub fn encode_use_item_with_look(
    version: ProtocolVersion,
    hand: i32,
    sequence: i32,
    yaw: f32,
    pitch: f32,
) -> Option<(i32, Vec<u8>)> {
    let id = version.serverbound_ids().use_item;
    if id == NO_PACKET_ID {
        return None;
    }
    let mut w = PacketWriter::new();
    w.write_varint(hand);
    if version.protocol >= 759 {
        w.write_varint(sequence);
    }
    if version.protocol >= 767 {
        // 1.21+ (>= 767) appends yaw and pitch floats.
        w.write_f32(yaw);
        w.write_f32(pitch);
    }
    Some((id, w.into_inner()))
}

/// Encodes a `1.20.2+` (`>= 764`) `ChunkBatchReceived` packet for `version`.
pub fn encode_chunk_batch_received(
    version: ProtocolVersion,
    chunks_per_tick: f32,
) -> Option<(i32, Vec<u8>)> {
    let id = version.serverbound_ids().chunk_batch_received;
    if id == NO_PACKET_ID {
        return None;
    }
    let mut w = PacketWriter::new();
    w.write_f32(chunks_per_tick);
    Some((id, w.into_inner()))
}

/// Encodes a `1.20.2+` (`>= 764`) Play-state `PingRequest` packet for `version`.
pub fn encode_ping_request(version: ProtocolVersion, payload: i64) -> Option<(i32, Vec<u8>)> {
    let id = version.serverbound_ids().ping_request;
    if id == NO_PACKET_ID {
        return None;
    }
    let mut w = PacketWriter::new();
    w.write_i64(payload);
    Some((id, w.into_inner()))
}

fn write_ground_flag(w: &mut PacketWriter, version: ProtocolVersion, on_ground: bool) {
    if version.protocol >= 768 {
        w.write_u8(u8::from(on_ground));
    } else {
        w.write_bool(on_ground);
    }
}

/// Decodes a wire Play clientbound `(packet_id, payload)` into a canonical [`DecodedClientbound`].
pub fn decode_play_clientbound(
    version: ProtocolVersion,
    packet_id: i32,
    payload: &[u8],
) -> anyhow::Result<DecodedClientbound> {
    let mut decoded = decode_play_clientbound_inner(version, packet_id, payload)?;
    decoded.raw_packet_id = packet_id;
    Ok(decoded)
}

fn decode_play_clientbound_inner(
    version: ProtocolVersion,
    packet_id: i32,
    payload: &[u8],
) -> anyhow::Result<DecodedClientbound> {
    let mut r = PacketReader::new(payload);
    if version == ProtocolVersion::V1_8_9 {
        let packet = PlayClientbound::decode(packet_id, &mut r)?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in 1.8.9 Play clientbound 0x{packet_id:02X}",
                r.remaining()
            );
        }
        if let PlayClientbound::ConfirmTransaction {
            window_id: 0,
            action_number,
            accepted: false,
        } = packet
        {
            if action_number < 0 {
                return Ok(DecodedClientbound::plain(
                    PlayClientbound::TransactionPing {
                        id: i32::from(action_number),
                    },
                ));
            }
        }
        if let PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            ground_up_continuous,
            primary_bit_mask,
            ref data,
        } = packet
        {
            if primary_bit_mask == 0 {
                if !ground_up_continuous || !data.is_empty() {
                    bail!(
                        "invalid 1.8.9 ChunkData unload ({chunk_x}, {chunk_z}): ground_up={ground_up_continuous}, len={}",
                        data.len()
                    );
                }
            } else {
                let sec_count = primary_bit_mask.count_ones() as usize;
                let biome_bytes = if ground_up_continuous { 256 } else { 0 };
                let expected_no_sky = sec_count * (8192 + 2048) + biome_bytes;
                let expected_with_sky = sec_count * (8192 + 2048 + 2048) + biome_bytes;
                if data.len() != expected_with_sky && data.len() != expected_no_sky {
                    bail!(
                        "invalid 1.8.9 ChunkData ({chunk_x}, {chunk_z}) payload length {}: mask=0x{primary_bit_mask:04X} ({sec_count} sections, ground_up={ground_up_continuous}, expected {expected_with_sky} or {expected_no_sky})",
                        data.len()
                    );
                }
            }
        }
        return Ok(DecodedClientbound::plain(packet));
    }

    let ids: ClientboundPacketIds = version.clientbound_ids();

    if packet_id == ids.keep_alive {
        let id64 = if version.uses_i64_keep_alive() {
            r.read_i64()?
        } else {
            i64::from(r.read_varint()?)
        };
        let mut d = DecodedClientbound::plain(PlayClientbound::KeepAlive {
            keep_alive_id: id64 as i32,
        });
        d.keep_alive_i64 = Some(id64);
        return Ok(d);
    }

    if packet_id == ids.join_game {
        return decode_join_game(version, &mut r);
    }

    if packet_id == ids.chat || packet_id == ids.system_chat {
        let message = read_text_component(&mut r, version)?;
        let position = if packet_id == ids.system_chat {
            if version.protocol == 759 {
                let kind = r.read_varint()?;
                if kind == 2 {
                    ChatPosition::ActionBar
                } else {
                    ChatPosition::System
                }
            } else {
                let overlay = r.read_bool()?;
                if overlay {
                    ChatPosition::ActionBar
                } else {
                    ChatPosition::System
                }
            }
        } else {
            let pos = r.read_u8()?;
            if version.protocol >= 735 {
                let _sender = r.read_uuid()?;
            }
            ChatPosition::from_u8(pos).unwrap_or(ChatPosition::Chat)
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::ChatMessage {
            message,
            position,
        }));
    }

    if packet_id == ids.time_update {
        if version.uses_world_clocks() {
            // 26.1+ (>= 775): World Clocks (game_time: i64, count: VarInt, [clock_id: VarInt, total_ticks: VarLong, partial: f32, rate: f32])
            let world_age = r.read_i64()?;
            let clock_count = r.read_varint()?.max(0) as usize;
            let mut time_of_day = 0i64;
            for idx in 0..clock_count {
                let _clock_id = r.read_varint()?;
                let total_ticks = r.read_varlong()?;
                let _partial_tick = r.read_f32()?;
                let tick_rate = r.read_f32()?;
                if idx == 0 {
                    time_of_day = if tick_rate == 0.0 && total_ticks > 0 {
                        -total_ticks
                    } else {
                        total_ticks
                    };
                }
            }
            return Ok(DecodedClientbound::plain(PlayClientbound::TimeUpdate {
                world_age,
                time_of_day,
            }));
        }
        let world_age = r.read_i64()?;
        let raw_time = r.read_i64()?;
        let time_of_day = if version.protocol >= 768 {
            let tick_day_time = r.read_bool()?;
            if !tick_day_time && raw_time > 0 {
                -raw_time
            } else {
                raw_time
            }
        } else {
            raw_time
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::TimeUpdate {
            world_age,
            time_of_day,
        }));
    }

    if packet_id == ids.entity_equipment && ids.entity_equipment != NO_PACKET_ID {
        let entity_id = EntityId(r.read_varint()?);
        if version.protocol >= 735 {
            let (last_slot, last_item) = loop {
                let raw_byte = r.read_u8()?;
                let more = (raw_byte & 0x80) != 0;
                let raw_slot = i32::from(raw_byte & 0x7F);
                let slot = match raw_slot {
                    0 => 0,
                    2..=5 => (raw_slot - 1) as i16,
                    other => other as i16,
                };
                let item = decode_slot(&mut r, version)?;
                if !more {
                    break (slot, item);
                }
            };
            if !r.is_empty() {
                bail!(
                    "trailing {} bytes in EntityEquipment for {version}",
                    r.remaining()
                );
            }
            return Ok(DecodedClientbound::plain(PlayClientbound::EntityEquipment {
                entity_id,
                slot: last_slot,
                item: last_item,
            }));
        }
        let raw_slot = r.read_varint()?;
        let slot = match raw_slot {
            0 => 0,
            2..=5 => (raw_slot - 1) as i16,
            other => other as i16,
        };
        let item = decode_slot(&mut r, version)?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityEquipment for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::EntityEquipment {
            entity_id,
            slot,
            item,
        }));
    }

    if packet_id == ids.spawn_position {
        if version.protocol >= 773 {
            let _dim = r.read_string()?;
        }
        let pos = read_versioned_position(&mut r, version)?;
        if version.protocol >= 755 {
            let _yaw = r.read_f32()?;
        }
        if version.protocol >= 773 {
            let _pitch = r.read_f32()?;
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::SpawnPosition {
            location: pos,
        }));
    }

    if packet_id == ids.update_health {
        let health = r.read_f32()?;
        let food = r.read_varint()?;
        let food_saturation = r.read_f32()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::UpdateHealth {
            health,
            food,
            food_saturation,
        }));
    }

    if packet_id == ids.respawn {
        return decode_respawn(version, &mut r);
    }

    if packet_id == ids.player_position_and_look {
        return decode_player_pos_and_look(version, &mut r);
    }

    if packet_id == ids.held_item_change {
        let slot = if version.protocol >= 768 {
            r.read_varint()? as i8
        } else {
            r.read_i8()?
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::HeldItemChange {
            slot,
        }));
    }

    if ids.hurt_animation != NO_PACKET_ID && packet_id == ids.hurt_animation {
        let entity_id = EntityId(r.read_varint()?);
        let yaw = r.read_f32()?;
        let mut d = DecodedClientbound::plain(PlayClientbound::Animation {
            entity_id,
            animation: 1,
        });
        d.hurt_animation_yaw = Some(yaw);
        return Ok(d);
    }

    if ids.swing_animation != NO_PACKET_ID && packet_id == ids.swing_animation {
        // 26.3+ (>= 777): SWING_ANIMATION (0x7B) = entity_id, hand (0=main, 1=off), type, duration.
        let entity_id = EntityId(r.read_varint()?);
        let hand = r.read_varint()?;
        let _swing_type = r.read_varint()?;
        let _duration = r.read_varint()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in SwingAnimation for {version}",
                r.remaining()
            );
        }
        let animation = if hand == 0 { 0 } else { 3 };
        return Ok(DecodedClientbound::plain(PlayClientbound::Animation {
            entity_id,
            animation,
        }));
    }

    if packet_id == ids.animation {
        let entity_id = EntityId(r.read_varint()?);
        let raw_anim = r.read_u8()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in Animation for {version}",
                r.remaining()
            );
        }
        let animation = if version.protocol >= 777 {
            // 26.3+ (>= 777) shifted ANIMATE actions: 0->2 (wake up), 1->4 (crit), 2->5 (magic crit).
            match raw_anim {
                0 => 2,
                1 => 4,
                2 => 5,
                other => other,
            }
        } else {
            raw_anim
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::Animation {
            entity_id,
            animation,
        }));
    }

    if !version.uses_modern_spawn_entity_for_players()
        && packet_id == ids.spawn_player
        && ids.spawn_player != NO_PACKET_ID
    {
        let entity_id = EntityId(r.read_varint()?);
        let player_uuid = r.read_uuid()?;
        let fx = r.read_f64()?;
        let fy = r.read_f64()?;
        let fz = r.read_f64()?;
        let yaw = r.read_i8()?;
        let pitch = r.read_i8()?;
        let metadata = if version.protocol < 573 {
            read_modern_entity_metadata(version, &mut r)?
        } else {
            EntityMetadata::new()
        };
        let mut d = DecodedClientbound::plain(PlayClientbound::SpawnPlayer {
            entity_id,
            player_uuid,
            x: (fx * 32.0).round() as i32,
            y: (fy * 32.0).round() as i32,
            z: (fz * 32.0).round() as i32,
            yaw,
            pitch,
            current_item: 0,
            metadata,
        });
        d.entity_wire_pos = Some((fx, fy, fz));
        return Ok(d);
    }

    if packet_id == ids.collect_item && ids.collect_item != NO_PACKET_ID {
        let collected = EntityId(r.read_varint()?);
        let collector = EntityId(r.read_varint()?);
        let pickup_item_count = if version.protocol >= 315 {
            r.read_varint()?
        } else {
            1
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::CollectItem {
            collected_entity_id: collected,
            collector_entity_id: collector,
            pickup_item_count,
        }));
    }

    if packet_id == ids.spawn_object {
        return decode_spawn_entity(version, &mut r);
    }

    if packet_id == ids.spawn_mob {
        let entity_id = EntityId(r.read_varint()?);
        let _uuid = if version.protocol >= 107 {
            Some(r.read_uuid()?)
        } else {
            None
        };
        // 1.9+ (>= 107) writes SpawnMob entity type as VarInt!
        let mob_type = if version.protocol >= 107 {
            r.read_varint()? as u8
        } else {
            r.read_u8()?
        };
        let fx = r.read_f64()?;
        let fy = r.read_f64()?;
        let fz = r.read_f64()?;
        let (yaw, pitch, head_pitch, vx, vy, vz) = if version.uses_lp_vec3() {
            let (dvx, dvy, dvz) = read_lp_vec3(&mut r)?;
            let p = r.read_i8()?;
            let y = r.read_i8()?;
            let hp = r.read_i8()?;
            let _data = r.read_varint()?;
            (
                y,
                p,
                hp,
                (dvx * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
                (dvy * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
                (dvz * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
            )
        } else {
            let (y, p, hp) = if version.protocol >= 759 {
                let p = r.read_i8()?;
                let y = r.read_i8()?;
                let hp = r.read_i8()?;
                let _data = r.read_varint()?;
                (y, p, hp)
            } else {
                (r.read_i8()?, r.read_i8()?, r.read_i8()?)
            };
            let vx = r.read_i16()?;
            let vy = r.read_i16()?;
            let vz = r.read_i16()?;
            (y, p, hp, vx, vy, vz)
        };
        let metadata = if version.protocol < 573 {
            read_modern_entity_metadata(version, &mut r)?
        } else {
            EntityMetadata::new()
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::SpawnMob {
            entity_id,
            mob_type,
            x: (fx * 32.0).round() as i32,
            y: (fy * 32.0).round() as i32,
            z: (fz * 32.0).round() as i32,
            yaw,
            pitch,
            head_pitch,
            vx,
            vy,
            vz,
            metadata,
        }));
    }

    if packet_id == ids.entity_velocity
        || (ids.add_entity_motion != NO_PACKET_ID && packet_id == ids.add_entity_motion)
    {
        let entity_id = EntityId(r.read_varint()?);
        let (velocity_x, velocity_y, velocity_z) = if version.uses_lp_vec3() {
            // 1.21.9+ (>= 773): compact LpVec3 in blocks/tick (old short / 8000.0)
            let (vx, vy, vz) = read_lp_vec3(&mut r)?;
            (
                (vx * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
                (vy * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
                (vz * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
            )
        } else {
            (r.read_i16()?, r.read_i16()?, r.read_i16()?)
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityVelocity/AddEntityMotion for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::EntityVelocity {
            entity_id,
            velocity_x,
            velocity_y,
            velocity_z,
        }));
    }

    if packet_id == ids.destroy_entities {
        let count = if version.protocol == 755 {
            1
        } else {
            r.read_varint()?.max(0) as usize
        };
        let mut entity_ids = Vec::with_capacity(count);
        for _ in 0..count {
            entity_ids.push(EntityId(r.read_varint()?));
        }
        return Ok(DecodedClientbound::plain(
            PlayClientbound::DestroyEntities { entity_ids },
        ));
    }

    if packet_id == ids.entity_relative_move {
        let entity_id = EntityId(r.read_varint()?);
        let (dx, dy, dz, on_ground) = if version.protocol >= 777 {
            // 26.3+ (>= 777): flags (bit0=on_ground, bit1=SINGLE_STEP),
            // 26.4+ (>= 778) inserts start_immediately: bool before interpolation_steps, dx, dy, dz.
            let flags = r.read_varint()?;
            if version.uses_26_4_entity_movement() {
                let _start_immediately = r.read_bool()?;
            }
            let _interp_steps = r.read_varint()?;
            (r.read_i16()?, r.read_i16()?, r.read_i16()?, (flags & 1) != 0)
        } else {
            (r.read_i16()?, r.read_i16()?, r.read_i16()?, r.read_bool()?)
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityRelativeMove for {version}",
                r.remaining()
            );
        }
        let mut d = DecodedClientbound::plain(PlayClientbound::EntityRelativeMove {
            entity_id,
            delta_x: (dx / 128) as i8,
            delta_y: (dy / 128) as i8,
            delta_z: (dz / 128) as i8,
            on_ground,
        });
        d.entity_wire_delta_4096 = Some((dx, dy, dz));
        return Ok(d);
    }

    if packet_id == ids.entity_look {
        let entity_id = EntityId(r.read_varint()?);
        let (yaw, pitch, on_ground) = if version.protocol >= 777 {
            // 26.3+ (>= 777): on_ground moved before yaw and pitch.
            let og = r.read_bool()?;
            (r.read_i8()?, r.read_i8()?, og)
        } else {
            (r.read_i8()?, r.read_i8()?, r.read_bool()?)
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityLook for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::EntityLook {
            entity_id,
            yaw,
            pitch,
            on_ground,
        }));
    }

    if packet_id == ids.entity_look_and_relative_move {
        let entity_id = EntityId(r.read_varint()?);
        let (dx, dy, dz, yaw, pitch, on_ground) = if version.protocol >= 777 {
            // 26.3+ (>= 777): flags (bit0=on_ground, bit1=SINGLE_STEP),
            // 26.4+ (>= 778) inserts start_immediately: bool before interpolation_steps, dx, dy, dz, yaw, pitch.
            let flags = r.read_varint()?;
            if version.uses_26_4_entity_movement() {
                let _start_immediately = r.read_bool()?;
            }
            let _interp_steps = r.read_varint()?;
            (
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i8()?,
                r.read_i8()?,
                (flags & 1) != 0,
            )
        } else {
            (
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i8()?,
                r.read_i8()?,
                r.read_bool()?,
            )
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityLookAndRelativeMove for {version}",
                r.remaining()
            );
        }
        let mut d = DecodedClientbound::plain(PlayClientbound::EntityLookAndRelativeMove {
            entity_id,
            delta_x: (dx / 128) as i8,
            delta_y: (dy / 128) as i8,
            delta_z: (dz / 128) as i8,
            yaw,
            pitch,
            on_ground,
        });
        d.entity_wire_delta_4096 = Some((dx, dy, dz));
        return Ok(d);
    }

    if packet_id == ids.entity_teleport {
        let entity_id = EntityId(r.read_varint()?);
        let (fx, fy, fz, yaw, pitch, on_ground) = if version.protocol >= 768 {
            // 1.21.2+ (>= 768): ClientboundTeleportEntityPacket = PositionMoveRotation + i32 relatives + bool on_ground
            let fx = r.read_f64()?;
            let fy = r.read_f64()?;
            let fz = r.read_f64()?;
            let _vx = r.read_f64()?;
            let _vy = r.read_f64()?;
            let _vz = r.read_f64()?;
            let yaw_deg = r.read_f32()?;
            let pitch_deg = r.read_f32()?;
            let _relatives = r.read_i32()?;
            let on_ground = r.read_bool()?;
            (
                fx,
                fy,
                fz,
                ((yaw_deg / 360.0) * 256.0).round() as i8,
                ((pitch_deg / 360.0) * 256.0).round() as i8,
                on_ground,
            )
        } else {
            (
                r.read_f64()?,
                r.read_f64()?,
                r.read_f64()?,
                r.read_i8()?,
                r.read_i8()?,
                r.read_bool()?,
            )
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityTeleport for {version}",
                r.remaining()
            );
        }
        let mut d = DecodedClientbound::plain(PlayClientbound::EntityTeleport {
            entity_id,
            x: (fx * 32.0).round() as i32,
            y: (fy * 32.0).round() as i32,
            z: (fz * 32.0).round() as i32,
            yaw,
            pitch,
            on_ground,
        });
        d.entity_wire_pos = Some((fx, fy, fz));
        return Ok(d);
    }

    if packet_id == ids.entity_position_sync && ids.entity_position_sync != NO_PACKET_ID {
        let entity_id = EntityId(r.read_varint()?);
        let (fx, fy, fz, yaw_deg, pitch_deg, on_ground) = if version.protocol >= 777 {
            // 26.3+ (>= 777): stepped EntityPositionSync (no delta velocity).
            // 26.4+ (>= 778): adds `start_immediately: bool` in Stepped path and `y_head_rot: f32`.
            let mode = r.read_varint()?;
            let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
            if mode == 1 {
                let steps = r.read_varint()?.max(0) as usize;
                for _ in 0..steps {
                    x = r.read_f64()?;
                    y = r.read_f64()?;
                    z = r.read_f64()?;
                    let _interp_steps = r.read_varint()?;
                }
                if version.uses_26_4_entity_movement() {
                    let _start_immediately = r.read_bool()?;
                }
            } else {
                x = r.read_f64()?;
                y = r.read_f64()?;
                z = r.read_f64()?;
            }
            let y_rot = r.read_f32()?;
            let x_rot = r.read_f32()?;
            if version.uses_26_4_entity_movement() {
                let _y_head_rot = r.read_f32()?;
            }
            (x, y, z, y_rot, x_rot, r.read_bool()?)
        } else {
            let fx = r.read_f64()?;
            let fy = r.read_f64()?;
            let fz = r.read_f64()?;
            let _vx = r.read_f64()?;
            let _vy = r.read_f64()?;
            let _vz = r.read_f64()?;
            (fx, fy, fz, r.read_f32()?, r.read_f32()?, r.read_bool()?)
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityPositionSync for {version}",
                r.remaining()
            );
        }
        let mut d = DecodedClientbound::plain(PlayClientbound::EntityTeleport {
            entity_id,
            x: (fx * 32.0).round() as i32,
            y: (fy * 32.0).round() as i32,
            z: (fz * 32.0).round() as i32,
            yaw: ((yaw_deg / 360.0) * 256.0).round() as i8,
            pitch: ((pitch_deg / 360.0) * 256.0).round() as i8,
            on_ground,
        });
        d.entity_wire_pos = Some((fx, fy, fz));
        return Ok(d);
    }

    if packet_id == ids.entity_head_look {
        let entity_id = EntityId(r.read_varint()?);
        let head_yaw = r.read_i8()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::EntityHeadLook {
            entity_id,
            head_yaw,
        }));
    }

    if packet_id == ids.entity_event && ids.entity_event != NO_PACKET_ID {
        let entity_id = EntityId(r.read_i32()?);
        let status = r.read_i8()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityStatus for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::EntityStatus {
            entity_id,
            status,
        }));
    }

    if packet_id == ids.attach_entity && ids.attach_entity != NO_PACKET_ID {
        let entity_id = r.read_i32()?;
        let vehicle_id = r.read_i32()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::AttachEntity {
            entity_id,
            vehicle_id,
            leash: true,
        }));
    }

    if packet_id == ids.set_passengers && ids.set_passengers != NO_PACKET_ID {
        let vehicle_id = r.read_varint()?;
        let count = r.read_varint()?.max(0) as usize;
        let mut passengers = Vec::with_capacity(count);
        for _ in 0..count {
            passengers.push(r.read_varint()?);
        }
        let mut d = DecodedClientbound::plain(PlayClientbound::AttachEntity {
            entity_id: passengers.first().copied().unwrap_or(-1),
            vehicle_id: if passengers.is_empty() { -1 } else { vehicle_id },
            leash: false,
        });
        d.set_passengers = Some((vehicle_id, passengers));
        return Ok(d);
    }

    if packet_id == ids.entity_metadata {
        let entity_id = EntityId(r.read_varint()?);
        let metadata = read_modern_entity_metadata(version, &mut r)?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in EntityMetadata for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::EntityMetadata {
            entity_id,
            metadata,
        }));
    }

    if packet_id == ids.entity_effect {
        let entity_id = EntityId(r.read_varint()?);
        let effect_id = if version.protocol >= 764 {
            (r.read_varint()? + 1) as i8
        } else if version.protocol >= 758 {
            r.read_varint()? as i8
        } else {
            r.read_i8()?
        };
        let amplifier = if version.protocol >= 766 {
            r.read_varint()? as i8
        } else {
            r.read_i8()?
        };
        let duration = r.read_varint()?;
        let flags = r.read_u8()?;
        if (759..=765).contains(&version.protocol) && r.read_bool()? {
            skip_nbt_compound(&mut r, version.uses_network_nbt())?;
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::EntityEffect {
            entity_id,
            effect_id,
            amplifier,
            duration,
            hide_particles: (flags & 0x02) == 0,
        }));
    }

    if packet_id == ids.remove_entity_effect {
        let entity_id = EntityId(r.read_varint()?);
        let effect_id = if version.protocol >= 764 {
            (r.read_varint()? + 1) as i8
        } else if version.protocol >= 758 {
            r.read_varint()? as i8
        } else {
            r.read_i8()?
        };
        return Ok(DecodedClientbound::plain(
            PlayClientbound::RemoveEntityEffect {
                entity_id,
                effect_id,
            },
        ));
    }

    if packet_id == ids.entity_properties {
        return decode_entity_properties(version, &mut r);
    }

    if packet_id == ids.set_center_chunk && ids.set_center_chunk != NO_PACKET_ID {
        let chunk_x = r.read_varint()?;
        let chunk_z = r.read_varint()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::SetCenterChunk {
            chunk_x,
            chunk_z,
        }));
    }

    if packet_id == ids.update_view_distance && ids.update_view_distance != NO_PACKET_ID {
        let vd = r.read_varint()?;
        let mut d = DecodedClientbound::plain(PlayClientbound::PluginMessage {
            channel: "__update_view_distance".to_string(),
            data: vd.to_be_bytes().to_vec(),
        });
        d.update_view_distance = Some(vd);
        return Ok(d);
    }

    if packet_id == ids.chunk_batch_start && ids.chunk_batch_start != NO_PACKET_ID {
        return Ok(DecodedClientbound::plain(PlayClientbound::ChunkBatchStart));
    }

    if packet_id == ids.chunk_batch_finished && ids.chunk_batch_finished != NO_PACKET_ID {
        let batch_size = r.read_varint()?;
        return Ok(DecodedClientbound::plain(
            PlayClientbound::ChunkBatchFinished { batch_size },
        ));
    }

    if packet_id == ids.ping && ids.ping != NO_PACKET_ID {
        let id = r.read_i32()?;
        if !r.is_empty() {
            bail!("trailing {} bytes in Ping for {version}", r.remaining());
        }
        return Ok(DecodedClientbound::plain(
            PlayClientbound::TransactionPing { id },
        ));
    }

    if packet_id == ids.pong_response && ids.pong_response != NO_PACKET_ID {
        let payload = r.read_i64()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::PongResponse {
            payload,
        }));
    }

    if packet_id == ids.update_light && ids.update_light != NO_PACKET_ID {
        let chunk_x = r.read_varint()?;
        let chunk_z = r.read_varint()?;
        let rest = r.read_remaining_vec();
        let mut d = DecodedClientbound::plain(PlayClientbound::PluginMessage {
            channel: "__update_light".to_string(),
            data: rest,
        });
        d.update_light = Some((chunk_x, chunk_z));
        return Ok(d);
    }

    if packet_id == ids.unload_chunk && ids.unload_chunk != NO_PACKET_ID {
        let (chunk_x, chunk_z) = if version.protocol >= 764 {
            let packed = r.read_i64()?;
            (packed as i32, (packed >> 32) as i32)
        } else {
            (r.read_i32()?, r.read_i32()?)
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            ground_up_continuous: true,
            primary_bit_mask: 0,
            data: Vec::new(),
        }));
    }

    if packet_id == ids.chunk_data {
        return decode_chunk_data(version, &mut r);
    }

    if packet_id == ids.block_changed_ack && ids.block_changed_ack != NO_PACKET_ID {
        let sequence = r.read_varint()?;
        return Ok(DecodedClientbound::plain(
            PlayClientbound::BlockChangedAck { sequence },
        ));
    }

    if packet_id == ids.update_block_entity && ids.update_block_entity != NO_PACKET_ID {
        let location = read_versioned_position(&mut r, version)?;
        let action = if version.protocol >= 757 {
            let type_id = r.read_varint()?;
            (1u8..=11u8)
                .find(|&a| {
                    generated::block_entity_action_to_name(a)
                        .and_then(|name| generated::block_entity_type_id(version.protocol, name))
                        == Some(type_id)
                })
                .unwrap_or(0)
        } else {
            r.read_u8()?
        };
        let (_, _, nbt) = read_nbt_compound_entry(&mut r, version.uses_network_nbt())?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in UpdateBlockEntity for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(
            PlayClientbound::UpdateBlockEntity {
                location,
                action,
                nbt,
            },
        ));
    }

    if packet_id == ids.block_action && ids.block_action != NO_PACKET_ID {
        let location = read_versioned_position(&mut r, version)?;
        let byte1 = r.read_u8()?;
        let byte2 = r.read_u8()?;
        let block_type = r.read_varint()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in BlockAction for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::BlockAction {
            location,
            byte1,
            byte2,
            block_type,
        }));
    }

    if packet_id == ids.update_sign && ids.update_sign != NO_PACKET_ID {
        let location = read_versioned_position(&mut r, version)?;
        let lines = [
            read_text_component(&mut r, version)?,
            read_text_component(&mut r, version)?,
            read_text_component(&mut r, version)?,
            read_text_component(&mut r, version)?,
        ];
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in UpdateSign for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::UpdateSign {
            location,
            lines,
        }));
    }

    if packet_id == ids.block_change {
        let location = read_versioned_position(&mut r, version)?;
        let raw_state = r.read_varint()?;
        let block_state = reverse_block_state(raw_state, version);
        return Ok(DecodedClientbound::plain(PlayClientbound::BlockChange {
            location,
            block_state,
        }));
    }

    if packet_id == ids.multi_block_change {
        let mut records = Vec::new();
        if version.protocol < 751 {
            let chunk_x = r.read_i32()?;
            let chunk_z = r.read_i32()?;
            let count = r.read_varint()?.max(0) as usize;
            for _ in 0..count {
                let horiz = r.read_u8()?;
                let y = r.read_u8()?;
                let state = reverse_block_state(r.read_varint()?, version);
                records.push(BlockChangeRecord::new(horiz >> 4, y, horiz & 0x0F, state));
            }
            return Ok(DecodedClientbound::plain(
                PlayClientbound::MultiBlockChange {
                    chunk_x,
                    chunk_z,
                    records,
                },
            ));
        }
        let section_pos = r.read_i64()?;
        let chunk_x = (section_pos >> 42) as i32;
        let section_y = ((section_pos << 44) >> 44) as i32;
        let chunk_z = ((section_pos << 22) >> 42) as i32;
        if version.protocol < 763 {
            // suppress_light_updates existed in 1.16.2 - 1.19.4 (751..=762); removed in 1.20 (763)!
            let _suppress_light = r.read_bool()?;
        }
        let count = r.read_varint()?.max(0) as usize;
        for _ in 0..count {
            let packed = r.read_varlong()? as u64;
            let state_raw = (packed >> 12) as i32;
            let lx = ((packed >> 8) & 0xF) as u8;
            let lz = ((packed >> 4) & 0xF) as u8;
            let ly = ((section_y << 4) + ((packed & 0xF) as i32)).clamp(0, 255) as u8;
            records.push(BlockChangeRecord::new(
                lx,
                ly,
                lz,
                reverse_block_state(state_raw, version),
            ));
        }
        return Ok(DecodedClientbound::plain(
            PlayClientbound::MultiBlockChange {
                chunk_x,
                chunk_z,
                records,
            },
        ));
    }

    if packet_id == ids.open_window {
        if version.protocol < 477 {
            let window_id = r.read_u8()?;
            let window_type = r.read_string()?;
            let window_title = read_text_component(&mut r, version)?;
            let slot_count = r.read_u8()?;
            let entity_id = if window_type == "EntityHorse" {
                Some(r.read_i32()?)
            } else {
                None
            };
            if !r.is_empty() {
                bail!(
                    "trailing {} bytes in OpenWindow for {version}",
                    r.remaining()
                );
            }
            return Ok(DecodedClientbound::plain(PlayClientbound::OpenWindow {
                window_id,
                window_type,
                window_title,
                slot_count,
                entity_id,
            }));
        }
        let window_id = r.read_varint()? as u8;
        let type_id = r.read_varint()?;
        let window_title = read_text_component(&mut r, version)?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in OpenWindow for {version}",
                r.remaining()
            );
        }
        let (window_type, slot_count) =
            if generated::menu_by_name(version.protocol, "crafting") == Some(type_id) {
                ("minecraft:crafting_table".to_string(), 10)
            } else if generated::menu_by_name(version.protocol, "enchantment") == Some(type_id) {
                ("minecraft:enchanting_table".to_string(), 2)
            } else if generated::menu_by_name(version.protocol, "anvil") == Some(type_id) {
                ("minecraft:anvil".to_string(), 3)
            } else {
                (
                    "minecraft:chest".to_string(),
                    ((type_id + 1).clamp(1, 6) * 9) as u8,
                )
            };
        return Ok(DecodedClientbound::plain(PlayClientbound::OpenWindow {
            window_id,
            window_type,
            window_title,
            slot_count,
            entity_id: None,
        }));
    }

    if packet_id == ids.close_window {
        let window_id = if version.protocol >= 768 {
            r.read_varint()? as u8
        } else {
            r.read_u8()?
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in CloseWindow for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::CloseWindow {
            window_id,
        }));
    }

    if packet_id == ids.set_cursor_item && ids.set_cursor_item != NO_PACKET_ID {
        let item = decode_slot(&mut r, version)?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in SetCursorItem for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::SetSlot {
            window_id: -1,
            slot: -1,
            item,
        }));
    }

    if packet_id == ids.set_player_inventory && ids.set_player_inventory != NO_PACKET_ID {
        let slot = r.read_varint()? as i16;
        let item = decode_slot(&mut r, version)?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in SetPlayerInventory for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::SetSlot {
            window_id: -2,
            slot,
            item,
        }));
    }

    if packet_id == ids.set_slot {
        let window_id = if version.protocol >= 768 {
            r.read_varint()? as i8
        } else {
            r.read_i8()?
        };
        let _state_id = if version.protocol >= 756 {
            Some(r.read_varint()?)
        } else {
            None
        };
        let slot = r.read_i16()?;
        let item = decode_slot(&mut r, version)?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in SetSlot for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::SetSlot {
            window_id,
            slot,
            item,
        }));
    }

    if packet_id == ids.window_items {
        let window_id = if version.protocol >= 768 {
            r.read_varint()? as u8
        } else {
            r.read_u8()?
        };
        if version.protocol >= 756 {
            let _state_id = r.read_varint()?;
            let count = r.read_varint()?.max(0) as usize;
            let mut slots = Vec::with_capacity(count);
            for _ in 0..count {
                slots.push(decode_slot(&mut r, version)?);
            }
            let _carried = decode_slot(&mut r, version)?;
            if !r.is_empty() {
                bail!(
                    "trailing {} bytes in WindowItems for {version}",
                    r.remaining()
                );
            }
            return Ok(DecodedClientbound::plain(PlayClientbound::WindowItems {
                window_id,
                slots,
            }));
        }
        let count = r.read_i16()?.max(0) as usize;
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(decode_slot(&mut r, version)?);
        }
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in WindowItems for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::WindowItems {
            window_id,
            slots,
        }));
    }

    if packet_id == ids.window_property && ids.window_property != NO_PACKET_ID {
        let window_id = if version.protocol >= 768 {
            r.read_varint()? as u8
        } else {
            r.read_u8()?
        };
        let property = r.read_i16()?;
        let value = r.read_i16()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in WindowProperty for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::WindowProperty {
            window_id,
            property,
            value,
        }));
    }

    if packet_id == ids.confirm_transaction && ids.confirm_transaction != NO_PACKET_ID {
        let window_id = r.read_i8()?;
        let action_number = r.read_i16()?;
        let accepted = r.read_bool()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in ConfirmTransaction for {version}",
                r.remaining()
            );
        }
        if window_id == 0 && action_number < 0 && !accepted {
            return Ok(DecodedClientbound::plain(
                PlayClientbound::TransactionPing {
                    id: i32::from(action_number),
                },
            ));
        }
        return Ok(DecodedClientbound::plain(
            PlayClientbound::ConfirmTransaction {
                window_id,
                action_number,
                accepted,
            },
        ));
    }

    if packet_id == ids.player_list_item {
        return decode_player_list(version, &mut r);
    }

    if packet_id == ids.player_info_remove && ids.player_info_remove != NO_PACKET_ID {
        let count = r.read_varint()?.max(0) as usize;
        let mut uuids = Vec::with_capacity(count);
        for _ in 0..count {
            uuids.push(r.read_uuid()?);
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::PlayerListItem(
            PlayerListAction::RemovePlayer(uuids),
        )));
    }

    if packet_id == ids.player_abilities {
        let flags = r.read_u8()?;
        let flying_speed = r.read_f32()?;
        let walking_speed = r.read_f32()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::PlayerAbilities(
            PlayerAbilities::from_flags_byte(flags, flying_speed, walking_speed),
        )));
    }

    if packet_id == ids.tab_complete {
        if version.protocol >= 393 {
            let tx_id = r.read_varint()?;
            let start = r.read_varint()?;
            let length = r.read_varint()?;
            let count = r.read_varint()?.max(0) as usize;
            let mut matches = Vec::with_capacity(count);
            for _ in 0..count {
                matches.push(r.read_string()?);
                if r.read_bool()? {
                    let _tooltip = read_text_component(&mut r, version)?;
                }
            }
            let mut d = DecodedClientbound::plain(PlayClientbound::TabComplete { matches });
            d.tab_complete_tx_id = Some(tx_id);
            d.tab_complete_span = Some((start, length));
            return Ok(d);
        }
        let count = r.read_varint()?.max(0) as usize;
        let mut matches = Vec::with_capacity(count);
        for _ in 0..count {
            matches.push(r.read_string()?);
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::TabComplete {
            matches,
        }));
    }

    if packet_id == ids.scoreboard_objective {
        let name = r.read_string()?;
        let mode_raw = r.read_i8()?;
        let mode = match mode_raw {
            0 => ScoreboardObjectiveMode::Create,
            1 => ScoreboardObjectiveMode::Remove,
            _ => ScoreboardObjectiveMode::Update,
        };
        let (value, kind) = if mode_raw == 0 || mode_raw == 2 {
            let val = if version.protocol >= 393 {
                Some(read_text_component(&mut r, version)?.to_plain_text())
            } else {
                Some(r.read_string()?)
            };
            let kind_str = if version.protocol >= 393 {
                match r.read_varint()? {
                    1 => "hearts",
                    _ => "integer",
                }
                .to_string()
            } else {
                r.read_string()?
            };
            if version.protocol >= 765 && r.read_bool()? {
                skip_number_format(&mut r, version)?;
            }
            (val, Some(kind_str))
        } else {
            (None, None)
        };
        return Ok(DecodedClientbound::plain(
            PlayClientbound::ScoreboardObjective {
                name,
                mode,
                value,
                kind,
            },
        ));
    }

    if packet_id == ids.update_score {
        let score_name = r.read_string()?;
        if version.protocol >= 765 {
            let objective_name = r.read_string()?;
            let value = r.read_varint()?;
            if r.read_bool()? {
                let _display = read_text_component(&mut r, version)?;
            }
            if r.read_bool()? {
                skip_number_format(&mut r, version)?;
            }
            return Ok(DecodedClientbound::plain(PlayClientbound::UpdateScore {
                score_name,
                action: UpdateScoreAction::CreateOrUpdate,
                objective_name,
                value: Some(value),
            }));
        }
        let action_raw = r.read_i8()?;
        let objective_name = r.read_string()?;
        let (action, value) = if action_raw == 1 {
            (UpdateScoreAction::Remove, None)
        } else {
            (UpdateScoreAction::CreateOrUpdate, Some(r.read_varint()?))
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::UpdateScore {
            score_name,
            action,
            objective_name,
            value,
        }));
    }

    if packet_id == ids.reset_score && ids.reset_score != NO_PACKET_ID {
        let score_name = r.read_string()?;
        let has_obj = r.read_bool()?;
        let objective_name = if has_obj {
            r.read_string()?
        } else {
            String::new()
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::UpdateScore {
            score_name,
            action: UpdateScoreAction::Remove,
            objective_name,
            value: None,
        }));
    }

    if packet_id == ids.display_scoreboard {
        // 1.20.2+ (>= 764) uses VarInt position; < 764 uses i8.
        let position = if version.protocol >= 764 {
            r.read_varint()? as i8
        } else {
            r.read_i8()?
        };
        let score_name = r.read_string()?;
        return Ok(DecodedClientbound::plain(
            PlayClientbound::DisplayScoreboard {
                position,
                score_name,
            },
        ));
    }

    if packet_id == ids.teams {
        return decode_teams(version, &mut r);
    }

    if packet_id == ids.plugin_message {
        let channel = r.read_string()?;
        let data = r.read_remaining_vec();
        return Ok(DecodedClientbound::plain(PlayClientbound::PluginMessage {
            channel,
            data,
        }));
    }

    if packet_id == ids.disconnect {
        let reason = read_text_component(&mut r, version)?;
        return Ok(DecodedClientbound::plain(PlayClientbound::Disconnect {
            reason,
        }));
    }

    if packet_id == ids.server_difficulty {
        let diff = Difficulty::from_u8(r.read_u8()?).unwrap_or(Difficulty::Normal);
        if version.protocol >= 477 {
            let _locked = r.read_bool()?;
        }
        return Ok(DecodedClientbound::plain(
            PlayClientbound::ServerDifficulty { difficulty: diff },
        ));
    }

    if packet_id == ids.title && ids.title != NO_PACKET_ID {
        let action_id = r.read_varint()?;
        let action = match action_id {
            0 => TitleAction::SetTitle(read_text_component(&mut r, version)?),
            1 => TitleAction::SetSubtitle(read_text_component(&mut r, version)?),
            2 if version.protocol >= 315 => {
                return Ok(DecodedClientbound::plain(PlayClientbound::ChatMessage {
                    message: read_text_component(&mut r, version)?,
                    position: ChatPosition::ActionBar,
                }));
            }
            id if (version.protocol < 315 && id == 2) || (version.protocol >= 315 && id == 3) => {
                TitleAction::SetTimes {
                    fade_in: r.read_i32()?,
                    stay: r.read_i32()?,
                    fade_out: r.read_i32()?,
                }
            }
            id if (version.protocol < 315 && id == 3) || (version.protocol >= 315 && id == 4) => {
                TitleAction::Hide
            }
            _ => TitleAction::Reset,
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::Title(action)));
    }

    if packet_id == ids.set_title_text && ids.set_title_text != NO_PACKET_ID {
        let text = read_text_component(&mut r, version)?;
        return Ok(DecodedClientbound::plain(PlayClientbound::Title(
            TitleAction::SetTitle(text),
        )));
    }
    if packet_id == ids.set_subtitle_text && ids.set_subtitle_text != NO_PACKET_ID {
        let text = read_text_component(&mut r, version)?;
        return Ok(DecodedClientbound::plain(PlayClientbound::Title(
            TitleAction::SetSubtitle(text),
        )));
    }
    if packet_id == ids.set_action_bar_text && ids.set_action_bar_text != NO_PACKET_ID {
        let text = read_text_component(&mut r, version)?;
        return Ok(DecodedClientbound::plain(PlayClientbound::ChatMessage {
            message: text,
            position: ChatPosition::ActionBar,
        }));
    }
    if packet_id == ids.set_title_times && ids.set_title_times != NO_PACKET_ID {
        let fade_in = r.read_i32()?;
        let stay = r.read_i32()?;
        let fade_out = r.read_i32()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::Title(
            TitleAction::SetTimes {
                fade_in,
                stay,
                fade_out,
            },
        )));
    }
    if packet_id == ids.clear_titles && ids.clear_titles != NO_PACKET_ID {
        let reset = r.read_bool()?;
        let act = if reset {
            TitleAction::Reset
        } else {
            TitleAction::Hide
        };
        return Ok(DecodedClientbound::plain(PlayClientbound::Title(act)));
    }

    if packet_id == ids.player_list_header_footer {
        let header = read_text_component(&mut r, version)?;
        let footer = read_text_component(&mut r, version)?;
        return Ok(DecodedClientbound::plain(
            PlayClientbound::PlayerListHeaderAndFooter { header, footer },
        ));
    }

    if packet_id == ids.explosion {
        return decode_explosion(version, &mut r);
    }

    if ids.effect != NO_PACKET_ID && packet_id == ids.effect {
        let effect_id = r.read_i32()?;
        let location = read_versioned_position(&mut r, version)?;
        let data = r.read_i32()?;
        let disable_relative_volume = r.read_bool()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in Effect for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::Effect {
            effect_id,
            location,
            data,
            disable_relative_volume,
        }));
    }

    if packet_id == ids.sound_effect {
        let sound_name = if version.protocol >= 761 {
            read_inline_sound_event(&mut r)?
        } else {
            r.read_string()?
        };
        if version.protocol >= 107 {
            let _category = r.read_varint()?;
        }
        let effect_x = r.read_i32()?;
        let effect_y = r.read_i32()?;
        let effect_z = r.read_i32()?;
        let volume = r.read_f32()?;
        let pitch = if version.protocol >= 210 {
            (r.read_f32()? * 63.0).round().clamp(0.0, 255.0) as u8
        } else {
            r.read_u8()?
        };
        if version.protocol >= 759 {
            let _seed = r.read_i64()?;
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::SoundEffect {
            sound_name,
            effect_x,
            effect_y,
            effect_z,
            volume,
            pitch,
        }));
    }

    if packet_id == ids.particle {
        return decode_particle(version, &mut r);
    }

    if packet_id == ids.set_experience {
        let experience_bar = r.read_f32()?;
        let level = r.read_varint()?;
        let total_experience = r.read_varint()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::SetExperience {
            experience_bar,
            level,
            total_experience,
        }));
    }

    if packet_id == ids.change_game_state {
        let reason = r.read_u8()?;
        let value = r.read_f32()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::ChangeGameState {
            reason,
            value,
        }));
    }

    if ids.update_tags != NO_PACKET_ID && packet_id == ids.update_tags {
        return decode_update_tags(version, &mut r);
    }

    Ok(DecodedClientbound::plain(PlayClientbound::PluginMessage {
        channel: format!("__raw_pkt_{packet_id:#x}"),
        data: payload.to_vec(),
    }))
}

fn dimension_from_str(name: &str) -> Dimension {
    match name {
        "minecraft:the_nether" => Dimension::Nether,
        "minecraft:the_end" => Dimension::End,
        _ => Dimension::Overworld,
    }
}

fn read_inline_sound_event(r: &mut PacketReader<'_>) -> anyhow::Result<String> {
    let sid = r.read_varint()?;
    if sid == 0 {
        let name = r.read_string()?;
        let has_fixed_range = r.read_bool()?;
        if has_fixed_range {
            let _ = r.read_f32()?;
        }
        Ok(name)
    } else {
        Ok(format!("registry_sound:{sid}"))
    }
}

fn skip_bitset(r: &mut PacketReader<'_>) -> anyhow::Result<()> {
    let len = r.read_varint()?.max(0) as usize;
    let _ = r.read_bytes(len * 8)?;
    Ok(())
}

/// Skips a `26.3+` (`>= 777`) `Types.BIT_SET` (`VarInt` byte length + minimal LE byte array).
fn skip_byte_bitset(r: &mut PacketReader<'_>) -> anyhow::Result<()> {
    let byte_len = r.read_varint()?.max(0) as usize;
    let _ = r.read_bytes(byte_len)?;
    Ok(())
}

fn read_tag_list(r: &mut PacketReader<'_>) -> anyhow::Result<()> {
    let tag_count = r.read_varint()?.max(0) as usize;
    for _ in 0..tag_count {
        let _tag_name = r.read_string()?;
        let entry_count = r.read_varint()?.max(0) as usize;
        for _ in 0..entry_count {
            let _entry_id = r.read_varint()?;
        }
    }
    Ok(())
}

fn decode_update_tags(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    if version.protocol <= 404 {
        // 1.13 - 1.13.2: 3 unnamed tag lists (blocks, items, fluids).
        for _ in 0..3 {
            read_tag_list(r)?;
        }
    } else if version.protocol <= 754 {
        // 1.14 - 1.16.5: 4 unnamed tag lists (blocks, items, fluids, entity_types).
        for _ in 0..4 {
            read_tag_list(r)?;
        }
    } else {
        // 1.17+: generic registry-keyed format.
        let reg_count = r.read_varint()?.max(0) as usize;
        for _ in 0..reg_count {
            let _registry_id = r.read_string()?;
            read_tag_list(r)?;
        }
    }
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in UpdateTags for {version}",
            r.remaining()
        );
    }
    Ok(DecodedClientbound::plain(PlayClientbound::UpdateTags))
}

fn skip_number_format(r: &mut PacketReader<'_>, version: ProtocolVersion) -> anyhow::Result<()> {
    match r.read_varint()? {
        0 => Ok(()),                                      // blank
        1 => skip_nbt_compound(r, version.uses_network_nbt()), // styled
        2 => {
            let _ = read_text_component(r, version)?; // fixed
            Ok(())
        }
        other => bail!("unknown scoreboard NumberFormat type {other}"),
    }
}

fn decode_respawn(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    if version.protocol < 573 {
        let dimension = Dimension::from_i8(r.read_i32()? as i8).unwrap_or(Dimension::Overworld);
        let difficulty = if version.protocol < 477 {
            Difficulty::from_u8(r.read_u8()?).unwrap_or(Difficulty::Normal)
        } else {
            Difficulty::Normal
        };
        let gamemode = GameMode::from_u8(r.read_u8()?).unwrap_or(GameMode::Survival);
        let level_type = r.read_string()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::Respawn {
            dimension,
            difficulty,
            gamemode,
            level_type,
        }));
    }
    if version.protocol < 735 {
        let dimension = Dimension::from_i8(r.read_i32()? as i8).unwrap_or(Dimension::Overworld);
        let _hashed_seed = r.read_i64()?;
        let gamemode = GameMode::from_u8(r.read_u8()?).unwrap_or(GameMode::Survival);
        let level_type = r.read_string()?;
        return Ok(DecodedClientbound::plain(PlayClientbound::Respawn {
            dimension,
            difficulty: Difficulty::Normal,
            gamemode,
            level_type,
        }));
    }
    if version.protocol < 764 {
        if version.protocol >= 759 || version.protocol < 751 {
            let _dim_type = r.read_string()?;
        } else {
            skip_nbt_compound(r, false)?;
        }
        let world_name = r.read_string()?;
        let _hashed_seed = r.read_i64()?;
        let gamemode = GameMode::from_u8(r.read_u8()?).unwrap_or(GameMode::Survival);
        let _prev_gm = r.read_i8()?;
        let _is_debug = r.read_bool()?;
        let is_flat = r.read_bool()?;
        if version.protocol >= 761 {
            let _data_kept = r.read_u8()?;
        } else {
            let _copy_meta = r.read_bool()?;
        }
        if version.protocol >= 759 && r.read_bool()? {
            let _ = r.read_string()?;
            let _ = r.read_i64()?;
        }
        if version.protocol >= 763 {
            let _portal_cooldown = r.read_varint()?;
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::Respawn {
            dimension: dimension_from_str(&world_name),
            difficulty: Difficulty::Normal,
            gamemode,
            level_type: if is_flat { "flat" } else { "default" }.to_string(),
        }));
    }

    let dimension = if version.protocol >= 766 {
        match r.read_varint()? {
            1 => Dimension::Nether,
            2 => Dimension::End,
            _ => Dimension::Overworld,
        }
    } else {
        dimension_from_str(&r.read_string()?)
    };
    let world_name = r.read_string()?;
    if !version.uses_26_4_spawn_info_format() {
        let _hashed_seed = r.read_i64()?;
    }
    let gamemode = if version.uses_26_3_varint_gamemode() {
        // 26.3+ (>= 777): gamemode is VarInt, previous_gamemode is OptionalVarInt (0=None, mode+1)
        let gm = r.read_varint()?;
        let _prev_gm_opt = r.read_varint()?;
        GameMode::from_u8(gm as u8).unwrap_or(GameMode::Survival)
    } else {
        let gm = GameMode::from_u8(r.read_u8()?).unwrap_or(GameMode::Survival);
        let _prev_gm = r.read_i8()?;
        gm
    };
    if !version.uses_26_4_spawn_info_format() {
        let _is_debug = r.read_bool()?;
    }
    let is_flat = r.read_bool()?;
    if r.read_bool()? {
        let _ = r.read_string()?;
        let _ = r.read_i64()?;
    }
    let _portal_cooldown = r.read_varint()?;
    if version.protocol >= 768 {
        let _sea_level = r.read_varint()?;
    }
    let _data_kept = r.read_u8()?;
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in Respawn for {version}",
            r.remaining()
        );
    }
    Ok(DecodedClientbound::plain(PlayClientbound::Respawn {
        dimension: if version.protocol >= 766 {
            dimension
        } else {
            dimension_from_str(&world_name)
        },
        difficulty: Difficulty::Normal,
        gamemode,
        level_type: if is_flat { "flat" } else { "default" }.to_string(),
    }))
}

#[allow(clippy::type_complexity)]
fn read_nbt_compound_entry(
    r: &mut PacketReader<'_>,
    network: bool,
) -> anyhow::Result<(Option<String>, Option<(i32, i32, i32)>, Vec<u8>)> {
    let tag_type = r.read_u8()?;
    if tag_type == 0 {
        return Ok((None, None, Vec::new()));
    }
    if tag_type != 0x0A {
        bail!("expected TAG_Compound (0x0A) or TAG_End (0x00) in block entity NBT, got 0x{tag_type:02X}");
    }
    let root_name = if !network {
        let name_len = r.read_u16()? as usize;
        String::from_utf8_lossy(r.read_bytes(name_len)?).into_owned()
    } else {
        String::new()
    };
    let entries = read_compound_entries(r, 0)?;
    let mut id: Option<String> = None;
    let mut x: Option<i32> = None;
    let mut y: Option<i32> = None;
    let mut z: Option<i32> = None;
    for (k, v) in &entries {
        match (k.as_str(), v) {
            ("id", NbtValue::String(s)) => id = Some(s.clone()),
            ("x", &NbtValue::Int(v)) => x = Some(v),
            ("y", &NbtValue::Int(v)) => y = Some(v),
            ("z", &NbtValue::Int(v)) => z = Some(v),
            _ => {}
        }
    }
    let bytes = if network {
        NbtValue::encode_network_compound(&entries)
    } else {
        NbtValue::encode_named_compound(&root_name, &entries)
    };
    let coords = x.and_then(|xv| y.and_then(|yv| z.map(|zv| (xv, yv, zv))));
    Ok((id, coords, bytes))
}

fn decode_chunk_data(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    let chunk_x = r.read_i32()?;
    let chunk_z = r.read_i32()?;

    if version.protocol < 477 {
        let ground_up_continuous = r.read_bool()?;
        let primary_bit_mask = r.read_varint()? as u16;
        let data_len = r.read_varint()?.max(0) as usize;
        let data = r.read_bytes(data_len)?.to_vec();
        // 1.9 - 1.9.2 (107..=109) have NO trailing block_entities array; added in 1.9.3/1.9.4 (110).
        let block_entities = if version.protocol >= 110 {
            let be_count = r.read_varint()?.max(0) as usize;
            let mut bes = Vec::with_capacity(be_count);
            for _ in 0..be_count {
                let (id, coords, nbt_bytes) = read_nbt_compound_entry(r, false)?;
                let (x, y, z) = coords.unwrap_or((chunk_x * 16, 0, chunk_z * 16));
                bes.push(DecodedBlockEntity {
                    x,
                    y,
                    z,
                    type_id: None,
                    id,
                    nbt_bytes,
                });
            }
            Some(bes)
        } else {
            None
        };
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in ChunkData for {version}",
                r.remaining()
            );
        }
        let mut d = DecodedClientbound::plain(PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            ground_up_continuous,
            primary_bit_mask,
            data,
        });
        d.chunk_block_entities = block_entities;
        return Ok(d);
    }

    if version.protocol < 757 {
        let ground_up_continuous = if version.protocol < 755 {
            r.read_bool()?
        } else {
            true
        };
        if (735..=736).contains(&version.protocol) {
            // 1.16 - 1.16.1 only: ignore_old_data boolean immediately after full_chunk.
            let _ignore_old_data = r.read_bool()?;
        }
        let primary_bit_mask = if version.protocol >= 755 {
            let bitset_len = r.read_varint()?.max(0) as usize;
            let mut mask = 0u16;
            for idx in 0..bitset_len {
                let bits = r.read_i64()?;
                if idx == 0 {
                    mask = bits as u16;
                }
            }
            mask
        } else {
            r.read_varint()? as u16
        };
        skip_nbt_compound(r, false)?;
        if version.protocol >= 755 || (version.protocol >= 573 && ground_up_continuous) {
            if version.protocol >= 751 {
                let biome_len = r.read_varint()?.max(0) as usize;
                for _ in 0..biome_len {
                    let _ = r.read_varint()?;
                }
            } else {
                for _ in 0..1024 {
                    let _ = r.read_i32()?;
                }
            }
        }
        let data_len = r.read_varint()?.max(0) as usize;
        let data = r.read_bytes(data_len)?.to_vec();
        let be_count = r.read_varint()?.max(0) as usize;
        let mut block_entities = Vec::with_capacity(be_count);
        for _ in 0..be_count {
            let (id, coords, nbt_bytes) = read_nbt_compound_entry(r, false)?;
            let (x, y, z) = coords.unwrap_or((chunk_x * 16, 0, chunk_z * 16));
            block_entities.push(DecodedBlockEntity {
                x,
                y,
                z,
                type_id: None,
                id,
                nbt_bytes,
            });
        }
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in ChunkData for {version}",
                r.remaining()
            );
        }
        let mut d = DecodedClientbound::plain(PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            ground_up_continuous,
            primary_bit_mask,
            data,
        });
        d.chunk_block_entities = Some(block_entities);
        return Ok(d);
    }

    // 1.18+ ChunkDataAndUpdateLight
    if version.uses_1_21_5_chunk_format() {
        let hm_count = r.read_varint()?.max(0) as usize;
        for _ in 0..hm_count {
            let _type_id = r.read_varint()?;
            let long_count = r.read_varint()?.max(0) as usize;
            let _ = r.read_bytes(long_count * 8)?;
        }
    } else {
        skip_nbt_compound(r, version.uses_network_nbt())?;
    }
    let data_len = r.read_varint()?.max(0) as usize;
    let data = r.read_bytes(data_len)?.to_vec();
    let fluid_counts = if version.uses_chunk_fluid_count() && !data.is_empty() {
        Some(parse_26_1_chunk_section_fluid_counts(&data, version)?)
    } else {
        None
    };

    let be_count = r.read_varint()?.max(0) as usize;
    let mut block_entities = Vec::with_capacity(be_count);
    for _ in 0..be_count {
        let packed_xz = r.read_u8()?;
        let y = i32::from(r.read_i16()?);
        let type_id = r.read_varint()?;
        let (id, _coords, nbt_bytes) = read_nbt_compound_entry(r, version.uses_network_nbt())?;
        let lx = i32::from((packed_xz >> 4) & 0x0F);
        let lz = i32::from(packed_xz & 0x0F);
        block_entities.push(DecodedBlockEntity {
            x: chunk_x * 16 + lx,
            y,
            z: chunk_z * 16 + lz,
            type_id: Some(type_id),
            id,
            nbt_bytes,
        });
    }

    if version.protocol <= 762 {
        let _trust_edges = r.read_bool()?;
    }
    for _ in 0..4 {
        if version.protocol >= 777 {
            skip_byte_bitset(r)?;
        } else {
            skip_bitset(r)?;
        }
    }
    let sky_count = r.read_varint()?.max(0) as usize;
    for _ in 0..sky_count {
        let len = r.read_varint()?.max(0) as usize;
        let _ = r.read_bytes(len)?;
    }
    let block_count = r.read_varint()?.max(0) as usize;
    for _ in 0..block_count {
        let len = r.read_varint()?.max(0) as usize;
        let _ = r.read_bytes(len)?;
    }
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in ChunkDataAndUpdateLight for {version}",
            r.remaining()
        );
    }

    let mut d = DecodedClientbound::plain(PlayClientbound::ChunkData {
        chunk_x,
        chunk_z,
        ground_up_continuous: true,
        primary_bit_mask: if data.is_empty() { 0 } else { 0xFFFF },
        data,
    });
    d.chunk_section_fluid_counts = fluid_counts;
    d.chunk_block_entities = Some(block_entities);
    Ok(d)
}

fn parse_26_1_chunk_section_fluid_counts(
    data: &[u8],
    version: ProtocolVersion,
) -> anyhow::Result<Vec<i16>> {
    let mut sr = PacketReader::new(data);
    let mut counts = Vec::new();
    let max_id = generated::max_block_state_id(version.protocol);
    let direct_block_bits = (32 - max_id.leading_zeros()) as usize;
    while sr.remaining() > 0 {
        let _non_air_count = sr.read_i16()?;
        let non_empty_fluid_count = sr.read_i16()?;
        counts.push(non_empty_fluid_count);
        skip_1_21_5_paletted_container(&mut sr, 4096, 8, direct_block_bits)?;
        skip_1_21_5_paletted_container(&mut sr, 64, 3, 4)?;
    }
    Ok(counts)
}

fn skip_1_21_5_paletted_container(
    r: &mut PacketReader<'_>,
    entries: usize,
    max_indirect: usize,
    direct_bits: usize,
) -> anyhow::Result<()> {
    let bpe = r.read_u8()? as usize;
    if bpe == 0 {
        let _single_val = r.read_varint()?;
        return Ok(());
    }
    let effective_bpe = if bpe <= max_indirect {
        let palette_len = r.read_varint()?.max(0) as usize;
        for _ in 0..palette_len {
            let _ = r.read_varint()?;
        }
        bpe
    } else {
        bpe.max(direct_bits)
    };
    let values_per_long = 64 / effective_bpe.max(1);
    let longs = entries.div_ceil(values_per_long);
    let _ = r.read_bytes(longs * 8)?;
    Ok(())
}

fn decode_explosion(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    if version.protocol >= 768 {
        let x = r.read_f64()? as f32;
        let y = r.read_f64()? as f32;
        let z = r.read_f64()? as f32;
        let radius = if version.protocol >= 773 {
            let rad = r.read_f32()?;
            let _block_count = r.read_i32()?;
            rad
        } else {
            0.0
        };
        let (player_vx, player_vy, player_vz) = if version.uses_26_4_explosion_format() {
            (0.0, 0.0, 0.0)
        } else if r.read_bool()? {
            (
                r.read_f64()? as f32,
                r.read_f64()? as f32,
                r.read_f64()? as f32,
            )
        } else {
            (0.0, 0.0, 0.0)
        };
        if version.uses_26_4_explosion_format() {
            if r.read_bool()? {
                let _particle = r.read_varint()?;
            }
            if r.read_bool()? {
                let _sound = read_inline_sound_event(r)?;
            }
        } else {
            let _particle = r.read_varint()?;
            let _sound = read_inline_sound_event(r)?;
        }
        if version.protocol >= 773 {
            let bp_count = r.read_varint()?.max(0) as usize;
            for _ in 0..bp_count {
                let _p_id = r.read_varint()?;
                let _scaling = r.read_f32()?;
                let _speed = r.read_f32()?;
                let _weight = r.read_varint()?;
            }
        }
        if version.protocol == 777 {
            // 26.3 (777) appends trailing play_sound: bool (removed in 26.4 / 778).
            let _play_sound = r.read_bool()?;
        }
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in Explosion for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::Explosion {
            x,
            y,
            z,
            radius,
            records: Vec::new(),
            player_vx,
            player_vy,
            player_vz,
        }));
    }

    let (x, y, z) = if version.protocol >= 761 {
        (r.read_f64()? as f32, r.read_f64()? as f32, r.read_f64()? as f32)
    } else {
        (r.read_f32()?, r.read_f32()?, r.read_f32()?)
    };
    let radius = r.read_f32()?;
    let count = if version.protocol >= 755 {
        r.read_varint()?.max(0) as usize
    } else {
        r.read_i32()?.max(0) as usize
    };
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        records.push((r.read_i8()?, r.read_i8()?, r.read_i8()?));
    }
    let player_vx = r.read_f32()?;
    let player_vy = r.read_f32()?;
    let player_vz = r.read_f32()?;
    if version.protocol >= 765 {
        let _block_interaction = r.read_varint()?;
        let _small_particle = r.read_varint()?;
        let _large_particle = r.read_varint()?;
        if version.protocol == 765 {
            // 1.20.3 - 1.20.4 (765): direct SoundEvent (String + Option<f32>), NO leading Holder VarInt!
            let _sound_id = r.read_string()?;
            if r.read_bool()? {
                let _fixed_range = r.read_f32()?;
            }
        } else {
            // 1.20.5 - 1.21.1 (766..=767): Holder<SoundEvent>
            let _sound = read_inline_sound_event(r)?;
        }
    }
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in Explosion for {version}",
            r.remaining()
        );
    }
    Ok(DecodedClientbound::plain(PlayClientbound::Explosion {
        x,
        y,
        z,
        radius,
        records,
        player_vx,
        player_vy,
        player_vz,
    }))
}

fn reverse_particle_id(wire_id: i32, version: ProtocolVersion) -> i32 {
    let p = version.protocol;
    for legacy in 0..=41 {
        if matches!(legacy, 28 | 40) {
            continue;
        }
        if generated::particle_to_wire(p, legacy) == wire_id {
            return legacy;
        }
    }
    wire_id
}

fn read_particle_options(
    r: &mut PacketReader<'_>,
    legacy_id: i32,
    version: ProtocolVersion,
) -> anyhow::Result<Vec<i32>> {
    let mut data = Vec::new();
    match legacy_id {
        13 | 14 if version.protocol >= 773 => {
            // 1.21.9+ (>= 773): SpellParticleOption { color: i32, power: f32 }
            let _color = r.read_i32()?;
            let _power = r.read_f32()?;
        }
        15 | 16 if version.protocol >= 766 => {
            // 1.20.5+ (>= 766): ColorParticleOption { argb: i32 }
            let _argb = r.read_i32()?;
        }
        30 => {
            if version.protocol >= 768 {
                let _color = r.read_i32()?;
                let _scale = r.read_f32()?;
            } else {
                let _ = (r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?);
            }
        }
        35 if version.protocol >= 757 => {
            let state = r.read_varint()?;
            data.push(reverse_block_state(state, version).0 as i32);
        }
        36 => {
            if version.protocol >= 775 {
                // 26.1+ (>= 775): ItemTemplate { item_id, count, added_count, removed_count, ... }
                let wire_item = r.read_varint()?;
                let _cnt = r.read_varint()?;
                let added = r.read_varint()?.max(0) as usize;
                let removed = r.read_varint()?.max(0) as usize;
                if added > 0 {
                    bail!(
                        "unexpected non-zero added components ({added}) in ItemTemplate particle for {version}"
                    );
                }
                for _ in 0..removed {
                    let _ = r.read_varint()?;
                }
                let (item_id, dmg) = reverse_item_id(wire_item, version);
                data.push(i32::from(item_id));
                data.push(i32::from(dmg));
            } else if let Some(item) = decode_slot(r, version)? {
                data.push(i32::from(item.item_id));
                data.push(i32::from(item.damage));
            }
        }
        37 | 38 => {
            let state = r.read_varint()?;
            data.push(reverse_block_state(state, version).0 as i32);
        }
        _ => {}
    }
    Ok(data)
}

fn decode_particle(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    if version.protocol >= 777 {
        // 26.3+ (>= 777): particle (id + options) FIRST, then override_limiter, always_show,
        // x/y/z(f64), offset_x/y/z(f32), max_x/y/z_speed(3xf32), count(VarInt), randomization_type(VarInt).
        let wire_id = r.read_varint()?;
        let legacy_id = reverse_particle_id(wire_id, version);
        let data = read_particle_options(r, legacy_id, version)?;
        let long_distance = r.read_bool()?;
        let _always_show = r.read_bool()?;
        let x = r.read_f64()? as f32;
        let y = r.read_f64()? as f32;
        let z = r.read_f64()? as f32;
        let offset_x = r.read_f32()?;
        let offset_y = r.read_f32()?;
        let offset_z = r.read_f32()?;
        let particle_data = r.read_f32()?;
        let _max_y_speed = r.read_f32()?;
        let _max_z_speed = r.read_f32()?;
        let count = r.read_varint()?;
        let _randomization_type = r.read_varint()?;
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in Particle (wire={wire_id}, legacy={legacy_id}) for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::Particle {
            particle_id: legacy_id,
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
        }));
    }

    let mut wire_id = if version.protocol < 759 {
        r.read_i32()?
    } else if version.protocol < 766 {
        r.read_varint()?
    } else {
        0
    };
    let long_distance = r.read_bool()?;
    if version.protocol >= 769 {
        // always_show was added in 1.21.4 (769), NOT 1.21.2 (768).
        let _always_show = r.read_bool()?;
    }
    let (x, y, z) = if version.protocol >= 573 {
        // 1.15+ (>= 573) uses f64 particle coordinates (NOT 1.16.2 / 751).
        (r.read_f64()? as f32, r.read_f64()? as f32, r.read_f64()? as f32)
    } else {
        (r.read_f32()?, r.read_f32()?, r.read_f32()?)
    };
    let offset_x = r.read_f32()?;
    let offset_y = r.read_f32()?;
    let offset_z = r.read_f32()?;
    let particle_data = r.read_f32()?;
    let count = r.read_i32()?;
    if version.protocol >= 766 {
        wire_id = r.read_varint()?;
    }

    if !version.uses_flattened_blocks() {
        let mut data = Vec::new();
        while r.remaining() > 0 {
            data.push(r.read_varint()?);
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::Particle {
            particle_id: wire_id,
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
        }));
    }

    let legacy_id = reverse_particle_id(wire_id, version);
    let data = read_particle_options(r, legacy_id, version)?;

    if !r.is_empty() {
        bail!(
            "trailing {} bytes in Particle (wire={wire_id}, legacy={legacy_id}) for {version}",
            r.remaining()
        );
    }

    Ok(DecodedClientbound::plain(PlayClientbound::Particle {
        particle_id: legacy_id,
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
    }))
}

fn decode_join_game(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    let entity_id = EntityId(r.read_i32()?);
    if version.protocol < 735 {
        let gm_byte = r.read_u8()?;
        let hardcore = (gm_byte & 0x08) != 0;
        let gamemode = GameMode::from_u8(gm_byte & 0x07).unwrap_or(GameMode::Survival);
        let dimension = if version.protocol <= 107 {
            // 1.8.9 (47) and 1.9 (107) use i8 dimension; i32 started in 1.9.1 (108).
            Dimension::from_i8(r.read_i8()?).unwrap_or(Dimension::Overworld)
        } else {
            Dimension::from_i8(r.read_i32()? as i8).unwrap_or(Dimension::Overworld)
        };
        if version.protocol >= 573 {
            // 1.15 - 1.15.2 (573..=578): hashed_seed: i64 immediately after dimension!
            let _hashed_seed = r.read_i64()?;
        }
        let difficulty = if version.protocol < 477 {
            Difficulty::from_u8(r.read_u8()?).unwrap_or(Difficulty::Normal)
        } else {
            Difficulty::Normal
        };
        let max_players = r.read_u8()?;
        let level_type = r.read_string()?;
        if version.protocol >= 477 {
            let _view_distance = r.read_varint()?;
        }
        let reduced_debug_info = r.read_bool()?;
        if version.protocol >= 573 {
            let _enable_respawn = r.read_bool()?;
        }
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in JoinGame for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::JoinGame {
            entity_id,
            gamemode,
            hardcore,
            dimension,
            difficulty,
            max_players,
            level_type,
            reduced_debug_info,
        }));
    }

    if version.protocol < 764 {
        let mut hardcore = if version.protocol >= 751 {
            r.read_bool()?
        } else {
            false
        };
        let gm_byte = r.read_u8()?;
        if version.protocol < 751 {
            hardcore = (gm_byte & 0x08) != 0;
        }
        let gamemode = GameMode::from_u8(gm_byte & 0x07).unwrap_or(GameMode::Survival);
        let _prev_gamemode = r.read_i8()?;
        let world_count = r.read_varint()?.max(0) as usize;
        for _ in 0..world_count {
            let _ = r.read_string()?;
        }
        skip_nbt_compound(r, false)?;
        if version.protocol >= 759 || version.protocol < 751 {
            let _dim_type = r.read_string()?;
        } else {
            skip_nbt_compound(r, false)?;
        }
        let world_name = r.read_string()?;
        let _hashed_seed = r.read_i64()?;
        let max_players = if version.protocol < 751 {
            r.read_u8()?
        } else {
            r.read_varint()?.clamp(0, 255) as u8
        };
        let _view_distance = r.read_varint()?;
        if version.protocol >= 757 {
            let _sim_distance = r.read_varint()?;
        }
        let reduced_debug_info = r.read_bool()?;
        let _enable_respawn_screen = r.read_bool()?;
        let _is_debug = r.read_bool()?;
        let is_flat = r.read_bool()?;
        if version.protocol >= 759 && r.read_bool()? {
            let _ = r.read_string()?;
            let _ = r.read_i64()?;
        }
        if version.protocol >= 763 {
            let _portal_cooldown = r.read_varint()?;
        }
        if !r.is_empty() {
            bail!(
                "trailing {} bytes in JoinGame for {version}",
                r.remaining()
            );
        }
        return Ok(DecodedClientbound::plain(PlayClientbound::JoinGame {
            entity_id,
            gamemode,
            hardcore,
            dimension: dimension_from_str(&world_name),
            difficulty: Difficulty::Normal,
            max_players,
            level_type: if is_flat { "flat" } else { "default" }.to_string(),
            reduced_debug_info,
        }));
    }

    let hardcore = r.read_bool()?;
    let world_count = r.read_varint()?.max(0) as usize;
    for _ in 0..world_count {
        let _ = r.read_string()?;
    }
    let max_players = r.read_varint()?.clamp(0, 255) as u8;
    let _view_distance = r.read_varint()?;
    let _sim_distance = r.read_varint()?;
    let reduced_debug_info = r.read_bool()?;
    let _enable_respawn = r.read_bool()?;
    let _limited_crafting = r.read_bool()?;
    let dimension = if version.protocol >= 766 {
        match r.read_varint()? {
            1 => Dimension::Nether,
            2 => Dimension::End,
            _ => Dimension::Overworld,
        }
    } else {
        dimension_from_str(&r.read_string()?)
    };
    let world_name = r.read_string()?;
    if !version.uses_26_4_spawn_info_format() {
        let _hashed_seed = r.read_i64()?;
    }
    let gamemode = if version.uses_26_3_varint_gamemode() {
        // 26.3+ (>= 777): gamemode is VarInt, previous_gamemode is OptionalVarInt (0=None, mode+1)
        let gm = r.read_varint()?;
        let _prev_gm_opt = r.read_varint()?;
        GameMode::from_u8(gm as u8).unwrap_or(GameMode::Survival)
    } else {
        let gm = GameMode::from_u8(r.read_u8()?).unwrap_or(GameMode::Survival);
        let _prev_gm = r.read_i8()?;
        gm
    };
    if !version.uses_26_4_spawn_info_format() {
        let _is_debug = r.read_bool()?;
    }
    let is_flat = r.read_bool()?;
    if r.read_bool()? {
        let _ = r.read_string()?;
        let _ = r.read_i64()?;
    }
    let _portal_cooldown = r.read_varint()?;
    if version.protocol >= 768 {
        let _sea_level = r.read_varint()?;
    }
    if version.protocol >= 776 {
        // 26.2+ (>= 776): online_mode bool inserted BEFORE enforces_secure_chat
        let _online_mode = r.read_bool()?;
    }
    if version.protocol >= 766 {
        let _enforces_secure_chat = r.read_bool()?;
    }
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in JoinGame for {version}",
            r.remaining()
        );
    }

    Ok(DecodedClientbound::plain(PlayClientbound::JoinGame {
        entity_id,
        gamemode,
        hardcore,
        dimension: if version.protocol >= 766 {
            dimension
        } else {
            dimension_from_str(&world_name)
        },
        difficulty: Difficulty::Normal,
        max_players,
        level_type: if is_flat { "flat" } else { "default" }.to_string(),
        reduced_debug_info,
    }))
}

fn decode_player_pos_and_look(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    if version.protocol >= 768 {
        let teleport_id = r.read_varint()?;
        let x = r.read_f64()?;
        let y = r.read_f64()?;
        let z = r.read_f64()?;
        let _vx = r.read_f64()?;
        let _vy = r.read_f64()?;
        let _vz = r.read_f64()?;
        let yaw = r.read_f32()?;
        let pitch = r.read_f32()?;
        let flags = r.read_i32()? as u8;
        let mut d = DecodedClientbound::plain(PlayClientbound::PlayerPositionAndLook {
            x,
            y,
            z,
            yaw,
            pitch,
            flags,
        });
        d.teleport_id = Some(teleport_id);
        return Ok(d);
    }

    let x = r.read_f64()?;
    let y = r.read_f64()?;
    let z = r.read_f64()?;
    let yaw = r.read_f32()?;
    let pitch = r.read_f32()?;
    let flags = r.read_u8()?;
    let teleport_id = r.read_varint()?;
    if (755..=761).contains(&version.protocol) {
        let _dismount = r.read_bool()?;
    }
    let mut d = DecodedClientbound::plain(PlayClientbound::PlayerPositionAndLook {
        x,
        y,
        z,
        yaw,
        pitch,
        flags,
    });
    d.teleport_id = Some(teleport_id);
    Ok(d)
}

fn decode_spawn_entity(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    let entity_id = EntityId(r.read_varint()?);
    let uuid = r.read_uuid()?;
    let entity_type = if version.protocol >= 477 {
        r.read_varint()?
    } else {
        i32::from(r.read_i8()?)
    };
    let fx = r.read_f64()?;
    let fy = r.read_f64()?;
    let fz = r.read_f64()?;
    let (pitch, yaw, _head_yaw, data, velocity) = if version.uses_lp_vec3() {
        // 1.21.9+ (>= 773): LpVec3 movement is immediately AFTER (x, y, z) and BEFORE (pitch, yaw, head_yaw, data)!
        let (vx, vy, vz) = read_lp_vec3(r)?;
        let pitch = r.read_i8()?;
        let yaw = r.read_i8()?;
        let head_yaw = Some(r.read_i8()?);
        let data = r.read_varint()?;
        let vel = (
            (vx * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
            (vy * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
            (vz * 8000.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16,
        );
        (pitch, yaw, head_yaw, data, Some(vel))
    } else {
        let pitch = r.read_i8()?;
        let yaw = r.read_i8()?;
        let head_yaw = if version.protocol >= 759 {
            Some(r.read_i8()?)
        } else {
            None
        };
        let data = if version.protocol >= 759 {
            r.read_varint()?
        } else {
            r.read_i32()?
        };
        let velocity = if version.protocol >= 107 || data > 0 {
            Some((r.read_i16()?, r.read_i16()?, r.read_i16()?))
        } else {
            None
        };
        (pitch, yaw, head_yaw, data, velocity)
    };
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in SpawnEntity for {version}",
            r.remaining()
        );
    }

    let ix = (fx * 32.0).round() as i32;
    let iy = (fy * 32.0).round() as i32;
    let iz = (fz * 32.0).round() as i32;

    if version.uses_modern_spawn_entity_for_players() && is_player_entity_type(version, entity_type)
    {
        let mut d = DecodedClientbound::plain(PlayClientbound::SpawnPlayer {
            entity_id,
            player_uuid: uuid,
            x: ix,
            y: iy,
            z: iz,
            yaw,
            pitch,
            current_item: 0,
            metadata: EntityMetadata::new(),
        });
        d.spawned_player_entity_type = Some(entity_type);
        d.entity_wire_pos = Some((fx, fy, fz));
        return Ok(d);
    }

    let mut d = DecodedClientbound::plain(PlayClientbound::SpawnObject {
        entity_id,
        kind: entity_type as i8,
        x: ix,
        y: iy,
        z: iz,
        pitch,
        yaw,
        data,
        velocity,
    });
    d.spawned_player_entity_type = Some(entity_type);
    d.entity_wire_pos = Some((fx, fy, fz));
    Ok(d)
}

fn is_player_entity_type(version: ProtocolVersion, entity_type: i32) -> bool {
    entity_type == generated::player_entity_type_id(version.protocol)
}

fn decode_entity_properties(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    let entity_id = EntityId(r.read_varint()?);
    let count = if version.protocol >= 755 {
        r.read_varint()?.max(0) as usize
    } else {
        r.read_i32()?.max(0) as usize
    };
    let mut properties = Vec::with_capacity(count);
    for _ in 0..count {
        let key = if version.protocol >= 766 {
            let attr_id = r.read_varint()?;
            let p = version.protocol;
            // Exact Mojang per-version attribute registry lookup (attack_speed = 4 on 766..=775, 5 on >= 776!).
            if Some(attr_id) == generated::attribute_name_to_id(p, "attack_speed") {
                "minecraft:generic.attack_speed".to_string()
            } else if Some(attr_id) == generated::attribute_name_to_id(p, "max_health") {
                "minecraft:generic.max_health".to_string()
            } else if Some(attr_id) == generated::attribute_name_to_id(p, "movement_speed") {
                "minecraft:generic.movement_speed".to_string()
            } else if Some(attr_id) == generated::attribute_name_to_id(p, "attack_damage") {
                "minecraft:generic.attack_damage".to_string()
            } else if Some(attr_id) == generated::attribute_name_to_id(p, "knockback_resistance") {
                "minecraft:generic.knockback_resistance".to_string()
            } else if Some(attr_id) == generated::attribute_name_to_id(p, "armor") {
                "minecraft:generic.armor".to_string()
            } else {
                format!("attribute:{attr_id}")
            }
        } else {
            r.read_string()?
        };
        let value = r.read_f64()?;
        let mod_count = r.read_varint()?.max(0) as usize;
        let mut modifiers = Vec::with_capacity(mod_count);
        for _ in 0..mod_count {
            let uuid = if version.protocol >= 767 {
                let _id = r.read_string()?;
                Uuid::nil()
            } else {
                r.read_uuid()?
            };
            let amount = r.read_f64()?;
            let operation = r.read_i8()?;
            modifiers.push(AttributeModifier {
                uuid,
                amount,
                operation,
            });
        }
        properties.push(EntityProperty {
            key,
            value,
            modifiers,
        });
    }
    Ok(DecodedClientbound::plain(PlayClientbound::EntityProperties {
        entity_id,
        properties,
    }))
}

fn decode_player_list(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    if !version.uses_player_info_update() {
        let action = r.read_varint()?;
        let count = r.read_varint()?.max(0) as usize;
        match action {
            0 => {
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    let uuid = r.read_uuid()?;
                    let name = r.read_string()?;
                    let prop_count = r.read_varint()?.max(0) as usize;
                    let mut properties = Vec::with_capacity(prop_count);
                    for _ in 0..prop_count {
                        let pname = r.read_string()?;
                        let value = r.read_string()?;
                        let signed = r.read_bool()?;
                        let signature = if signed { Some(r.read_string()?) } else { None };
                        properties.push(ProfileProperty {
                            name: pname,
                            value,
                            signature,
                        });
                    }
                    let gamemode =
                        GameMode::from_u8(r.read_varint()? as u8).unwrap_or(GameMode::Survival);
                    let ping = r.read_varint()?;
                    let has_disp = r.read_bool()?;
                    let display_name = if has_disp {
                        Some(read_text_component(r, version)?)
                    } else {
                        None
                    };
                    if version.protocol == 759 || version.protocol == 760 {
                        let has_sig = r.read_bool()?;
                        if has_sig {
                            let _ = r.read_i64()?;
                            let pk_len = r.read_varint()?.max(0) as usize;
                            let _ = r.read_bytes(pk_len)?;
                            let sig_len = r.read_varint()?.max(0) as usize;
                            let _ = r.read_bytes(sig_len)?;
                        }
                    }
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
                if !r.is_empty() {
                    bail!(
                        "trailing {} bytes in PlayerListItem(AddPlayer) for {version}",
                        r.remaining()
                    );
                }
                return Ok(DecodedClientbound::plain(PlayClientbound::PlayerListItem(
                    PlayerListAction::AddPlayer(entries),
                )));
            }
            4 => {
                let mut uuids = Vec::with_capacity(count);
                for _ in 0..count {
                    uuids.push(r.read_uuid()?);
                }
                if !r.is_empty() {
                    bail!(
                        "trailing {} bytes in PlayerListItem(RemovePlayer) for {version}",
                        r.remaining()
                    );
                }
                return Ok(DecodedClientbound::plain(PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(uuids),
                )));
            }
            _ => {
                let _ = r.read_remaining_vec();
                return Ok(DecodedClientbound::plain(PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(Vec::new()),
                )));
            }
        }
    }

    let actions = r.read_u8()?;
    let count = r.read_varint()?.max(0) as usize;
    let mut entries = Vec::with_capacity(count);
    let mut listed_flags = (actions & 0x08 != 0).then(|| Vec::with_capacity(count));
    for _ in 0..count {
        let uuid = r.read_uuid()?;
        let mut name = String::new();
        let mut properties = Vec::new();
        let mut gamemode = GameMode::Survival;
        let mut ping = 0;
        let mut display_name = None;

        if actions & 0x01 != 0 {
            name = r.read_string()?;
            let prop_count = r.read_varint()?.max(0) as usize;
            for _ in 0..prop_count {
                let pname = r.read_string()?;
                let value = r.read_string()?;
                let signed = r.read_bool()?;
                let signature = if signed { Some(r.read_string()?) } else { None };
                properties.push(ProfileProperty {
                    name: pname,
                    value,
                    signature,
                });
            }
        }
        if actions & 0x02 != 0 && r.read_bool()? {
            let _ = r.read_uuid()?;
            let _ = r.read_i64()?;
            let pk_len = r.read_varint()?.max(0) as usize;
            let _ = r.read_bytes(pk_len)?;
            let sig_len = r.read_varint()?.max(0) as usize;
            let _ = r.read_bytes(sig_len)?;
        }
        if actions & 0x04 != 0 {
            gamemode = GameMode::from_u8(r.read_varint()? as u8).unwrap_or(GameMode::Survival);
        }
        if actions & 0x08 != 0 {
            let listed = r.read_bool()?;
            if let Some(ref mut flags) = listed_flags {
                flags.push((uuid, listed));
            }
        }
        if actions & 0x10 != 0 {
            ping = r.read_varint()?;
        }
        if actions & 0x20 != 0 && r.read_bool()? {
            display_name = Some(read_text_component(r, version)?);
        }
        if actions & 0x40 != 0 && version.protocol >= 768 {
            let _list_order = r.read_varint()?;
        }
        if actions & 0x80 != 0 && version.protocol >= 769 {
            // UPDATE_HAT (0x80) was added in 1.21.4 (769), NOT 1.21.5 (770).
            let _show_hat = r.read_bool()?;
        }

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
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in PlayerInfoUpdate (actions=0x{actions:02X}) for {version}",
            r.remaining()
        );
    }
    let mut d = DecodedClientbound::plain(PlayClientbound::PlayerListItem(
        PlayerListAction::AddPlayer(entries),
    ));
    d.player_list_listed = listed_flags;
    d.player_list_actions = Some(actions);
    Ok(d)
}

fn decode_teams(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<DecodedClientbound> {
    let team_name = r.read_string()?;
    let mode_id = r.read_i8()?;
    let read_team_props =
        |r: &mut PacketReader<'_>| -> anyhow::Result<(String, String, String, i8, String, i8)> {
            if version.protocol >= 776 {
                // 26.2+ (>= 776): display_name, prefix, suffix, name_tag_visibility(VarInt),
                // collision_rule(VarInt), color(BOOL_OPTIONAL_VAR_INT), friendly_flags(i8).
                let display = read_text_component(r, version)?.to_plain_text();
                let prefix = read_text_component(r, version)?.to_plain_text();
                let suffix = read_text_component(r, version)?.to_plain_text();
                let vis = match r.read_varint()? {
                    0 => "always",
                    1 => "never",
                    2 => "hideForOtherTeams",
                    3 => "hideForOwnTeam",
                    _ => "always",
                }
                .to_string();
                let _collision = r.read_varint()?;
                let color = if r.read_bool()? {
                    r.read_varint()? as i8
                } else {
                    21
                };
                let ff = r.read_i8()?;
                Ok((display, prefix, suffix, ff, vis, color))
            } else if version.protocol >= 393 {
                let display = read_text_component(r, version)?.to_plain_text();
                let ff = r.read_i8()?;
                let vis = if version.protocol >= 770 {
                    match r.read_varint()? {
                        0 => "always",
                        1 => "never",
                        2 => "hideForOtherTeams",
                        3 => "hideForOwnTeam",
                        _ => "always",
                    }
                    .to_string()
                } else {
                    r.read_string()?
                };
                if version.protocol >= 770 {
                    let _ = r.read_varint()?;
                } else if version.protocol >= 107 {
                    let _ = r.read_string()?;
                }
                let color = r.read_varint()? as i8;
                let prefix = read_text_component(r, version)?.to_plain_text();
                let suffix = read_text_component(r, version)?.to_plain_text();
                Ok((display, prefix, suffix, ff, vis, color))
            } else {
                let display = r.read_string()?;
                let prefix = r.read_string()?;
                let suffix = r.read_string()?;
                let ff = r.read_i8()?;
                let vis = r.read_string()?;
                if version.protocol >= 107 {
                    let _ = r.read_string()?;
                }
                let color = r.read_i8()?;
                Ok((display, prefix, suffix, ff, vis, color))
            }
        };

    let mode = match mode_id {
        0 => {
            let (display_name, prefix, suffix, friendly_fire, name_tag_visibility, color) =
                read_team_props(r)?;
            let count = r.read_varint()?.max(0) as usize;
            let mut players = Vec::with_capacity(count);
            for _ in 0..count {
                players.push(r.read_string()?);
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
        2 => {
            let (display_name, prefix, suffix, friendly_fire, name_tag_visibility, color) =
                read_team_props(r)?;
            TeamMode::UpdateInfo {
                display_name,
                prefix,
                suffix,
                friendly_fire,
                name_tag_visibility,
                color,
            }
        }
        3 => {
            let count = r.read_varint()?.max(0) as usize;
            let mut players = Vec::with_capacity(count);
            for _ in 0..count {
                players.push(r.read_string()?);
            }
            TeamMode::AddPlayers(players)
        }
        _ => {
            let count = r.read_varint()?.max(0) as usize;
            let mut players = Vec::with_capacity(count);
            for _ in 0..count {
                players.push(r.read_string()?);
            }
            TeamMode::RemovePlayers(players)
        }
    };
    if !r.is_empty() {
        bail!(
            "trailing {} bytes in Teams (mode={mode_id}) for {version}",
            r.remaining()
        );
    }
    Ok(DecodedClientbound::plain(PlayClientbound::Teams {
        team_name,
        mode,
    }))
}

const fn expected_pose_serializer_id(version: ProtocolVersion) -> i32 {
    match version.protocol {
        773.. => 20,     // 1.21.9+: CompoundTag (16) removed
        766..=772 => 21, // 1.20.5 - 1.21.8: Particles (18) added
        762..=765 => 20, // 1.19.4 - 1.20.4: BlockState (14) added
        761 => 19,       // 1.19.3: VarLong (2) added
        _ => 18,         // 1.14 - 1.19.2: Pose = 18
    }
}

fn read_modern_entity_metadata(
    version: ProtocolVersion,
    r: &mut PacketReader<'_>,
) -> anyhow::Result<EntityMetadata> {
    let mut meta = EntityMetadata::new();
    let pose_type = expected_pose_serializer_id(version);
    while r.remaining() > 0 {
        let index = r.read_u8()?;
        if index == 0xFF || index == METADATA_TERMINATOR {
            break;
        }
        let type_id = r.read_varint()?;
        let val = if version.protocol < 393 {
            match type_id {
                0 => MetadataValue::Byte(r.read_i8()?),
                1 => MetadataValue::Int(r.read_varint()?),
                2 => MetadataValue::Float(r.read_f32()?),
                3 => MetadataValue::String(r.read_string()?),
                4 => MetadataValue::String(read_text_component(r, version)?.to_plain_text()),
                5 => MetadataValue::Slot(decode_slot(r, version)?),
                6 => MetadataValue::Byte(i8::from(r.read_bool()?)),
                7 => MetadataValue::Rotation(r.read_f32()?, r.read_f32()?, r.read_f32()?),
                8 => {
                    let p = read_versioned_position(r, version)?;
                    MetadataValue::Vector3i(p.x, p.y, p.z)
                }
                9 => {
                    if r.read_bool()? {
                        let p = read_versioned_position(r, version)?;
                        MetadataValue::Vector3i(p.x, p.y, p.z)
                    } else {
                        continue;
                    }
                }
                10 | 12 => MetadataValue::Int(r.read_varint()?),
                11 => {
                    if r.read_bool()? {
                        let _ = r.read_uuid()?;
                    }
                    continue;
                }
                13 if version.protocol >= 335 => {
                    skip_nbt_compound(r, false)?;
                    continue;
                }
                _ => {
                    let _ = r.read_remaining_vec();
                    break;
                }
            }
        } else if version.protocol < 761 {
            match type_id {
                0 => MetadataValue::Byte(r.read_i8()?),
                1 => MetadataValue::Int(r.read_varint()?),
                2 => MetadataValue::Float(r.read_f32()?),
                3 => MetadataValue::String(r.read_string()?),
                4 => MetadataValue::String(read_text_component(r, version)?.to_plain_text()),
                5 => {
                    if r.read_bool()? {
                        MetadataValue::String(read_text_component(r, version)?.to_plain_text())
                    } else {
                        MetadataValue::String(String::new())
                    }
                }
                6 => MetadataValue::Slot(decode_slot(r, version)?),
                7 => MetadataValue::Byte(i8::from(r.read_bool()?)),
                8 => MetadataValue::Rotation(r.read_f32()?, r.read_f32()?, r.read_f32()?),
                9 => {
                    let p = read_versioned_position(r, version)?;
                    MetadataValue::Vector3i(p.x, p.y, p.z)
                }
                10 => {
                    if r.read_bool()? {
                        let p = read_versioned_position(r, version)?;
                        MetadataValue::Vector3i(p.x, p.y, p.z)
                    } else {
                        continue;
                    }
                }
                11 | 13 | 17 => MetadataValue::Int(r.read_varint()?),
                12 => {
                    if r.read_bool()? {
                        let _ = r.read_uuid()?;
                    }
                    continue;
                }
                14 => {
                    skip_nbt_compound(r, false)?;
                    continue;
                }
                16 => {
                    let _ = (r.read_varint()?, r.read_varint()?, r.read_varint()?);
                    continue;
                }
                t if t == pose_type => MetadataValue::Int(r.read_varint()?),
                _ => {
                    let _ = r.read_remaining_vec();
                    break;
                }
            }
        } else {
            match type_id {
                0 => MetadataValue::Byte(r.read_i8()?),
                1 => MetadataValue::Int(r.read_varint()?),
                2 => {
                    let _ = r.read_varlong()?;
                    continue;
                }
                3 => MetadataValue::Float(r.read_f32()?),
                4 => MetadataValue::String(r.read_string()?),
                5 => MetadataValue::String(read_text_component(r, version)?.to_plain_text()),
                6 => {
                    if r.read_bool()? {
                        MetadataValue::String(read_text_component(r, version)?.to_plain_text())
                    } else {
                        MetadataValue::String(String::new())
                    }
                }
                7 => MetadataValue::Slot(decode_slot(r, version)?),
                8 => MetadataValue::Byte(i8::from(r.read_bool()?)),
                9 => MetadataValue::Rotation(r.read_f32()?, r.read_f32()?, r.read_f32()?),
                10 => {
                    let p = read_versioned_position(r, version)?;
                    MetadataValue::Vector3i(p.x, p.y, p.z)
                }
                11 => {
                    if r.read_bool()? {
                        let p = read_versioned_position(r, version)?;
                        MetadataValue::Vector3i(p.x, p.y, p.z)
                    } else {
                        continue;
                    }
                }
                12 | 14 | 15 => MetadataValue::Int(r.read_varint()?),
                13 => {
                    if r.read_bool()? {
                        let _ = r.read_uuid()?;
                    }
                    continue;
                }
                16 if version.protocol < 773 => {
                    skip_nbt_compound(r, version.uses_network_nbt())?;
                    continue;
                }
                t if t == pose_type - 2 => {
                    // VillagerData (type, profession, level)
                    let _ = (r.read_varint()?, r.read_varint()?, r.read_varint()?);
                    continue;
                }
                t if t == pose_type => MetadataValue::Int(r.read_varint()?),
                19 if version.protocol >= 773 => MetadataValue::Int(r.read_varint()?), // OptionalVarInt
                20 if version.protocol >= 766 && version.protocol < 773 => {
                    MetadataValue::Int(r.read_varint()?) // OptionalVarInt
                }
                38 if version.protocol == 774 => MetadataValue::Int(r.read_varint()?), // HumanoidArm
                42 if version.protocol >= 775 => MetadataValue::Int(r.read_varint()?), // HumanoidArm
                _ => {
                    let _ = r.read_remaining_vec();
                    break;
                }
            }
        };
        meta.set(index, val);
    }
    Ok(meta)
}

fn skip_nbt_compound(r: &mut PacketReader<'_>, network: bool) -> anyhow::Result<()> {
    let tag_type = r.read_u8()?;
    if tag_type == 0 {
        return Ok(());
    }
    if !network {
        let name_len = r.read_u16()? as usize;
        let _ = r.read_bytes(name_len)?;
    }
    skip_nbt_payload(r, tag_type)
}

fn skip_nbt_payload(r: &mut PacketReader<'_>, tag_type: u8) -> anyhow::Result<()> {
    match tag_type {
        0 => Ok(()),
        1 => {
            let _ = r.read_i8()?;
            Ok(())
        }
        2 => {
            let _ = r.read_i16()?;
            Ok(())
        }
        3 | 5 => {
            let _ = r.read_i32()?;
            Ok(())
        }
        4 | 6 => {
            let _ = r.read_i64()?;
            Ok(())
        }
        7 => {
            let len = r.read_i32()?.max(0) as usize;
            let _ = r.read_bytes(len)?;
            Ok(())
        }
        8 => {
            let len = r.read_u16()? as usize;
            let _ = r.read_bytes(len)?;
            Ok(())
        }
        9 => {
            let elem_type = r.read_u8()?;
            let len = r.read_i32()?.max(0) as usize;
            for _ in 0..len {
                skip_nbt_payload(r, elem_type)?;
            }
            Ok(())
        }
        10 => loop {
            let child = r.read_u8()?;
            if child == 0 {
                return Ok(());
            }
            let nlen = r.read_u16()? as usize;
            let _ = r.read_bytes(nlen)?;
            skip_nbt_payload(r, child)?;
        },
        11 => {
            let len = r.read_i32()?.max(0) as usize;
            let _ = r.read_bytes(len * 4)?;
            Ok(())
        }
        12 => {
            let len = r.read_i32()?.max(0) as usize;
            let _ = r.read_bytes(len * 8)?;
            Ok(())
        }
        other => bail!("unknown NBT tag type {other}"),
    }
}

/// All 10 representative protocol versions verified in core multi-version integration suites.
pub const REPRESENTATIVE_VERSIONS: [ProtocolVersion; 10] = [
    ProtocolVersion::V1_8_9,
    ProtocolVersion::V1_12_2,
    ProtocolVersion::V1_16_4,
    ProtocolVersion::V1_19_4,
    ProtocolVersion::V1_20_4,
    ProtocolVersion::V1_21_4,
    ProtocolVersion::V1_21_11,
    ProtocolVersion::V26_1,
    ProtocolVersion::V26_4,
    ProtocolVersion::V26_4_1,
];

/// All 33 critical protocol era boundaries from Minecraft `1.8.9 (47)` through `26.4.1 (779)`.
pub const ALL_CRITICAL_ERA_VERSIONS: [ProtocolVersion; 33] = [
    ProtocolVersion::V1_8_9,   // 47
    ProtocolVersion::V1_9,     // 107
    ProtocolVersion::V1_9_4,   // 110
    ProtocolVersion::V1_12,    // 335
    ProtocolVersion::V1_12_2,  // 340
    ProtocolVersion::V1_13_2,  // 404
    ProtocolVersion::V1_14_4,  // 498
    ProtocolVersion::V1_15_2,  // 578
    ProtocolVersion::V1_16_1,  // 736
    ProtocolVersion::V1_16_4,  // 754 (1.16.5)
    ProtocolVersion::V1_17_1,  // 756
    ProtocolVersion::V1_18_2,  // 758
    ProtocolVersion::V1_19,    // 759
    ProtocolVersion::V1_19_2,  // 760
    ProtocolVersion::V1_19_3,  // 761
    ProtocolVersion::V1_19_4,  // 762
    ProtocolVersion::V1_20,    // 763 (1.20.1)
    ProtocolVersion::V1_20_2,  // 764
    ProtocolVersion::V1_20_4,  // 765
    ProtocolVersion::V1_20_6,  // 766
    ProtocolVersion::V1_21_1,  // 767
    ProtocolVersion::V1_21_3,  // 768
    ProtocolVersion::V1_21_4,  // 769
    ProtocolVersion::V1_21_5,  // 770
    ProtocolVersion::V1_21_6,  // 771
    ProtocolVersion::V1_21_8,  // 772
    ProtocolVersion::V1_21_10, // 773
    ProtocolVersion::V1_21_11, // 774
    ProtocolVersion::V26_1,    // 775
    ProtocolVersion::V26_2,    // 776
    ProtocolVersion::V26_3,    // 777
    ProtocolVersion::V26_4,    // 778
    ProtocolVersion::V26_4_1,  // 779
];

#[allow(dead_code)]
fn _write_text_helper(w: &mut PacketWriter, c: &ChatComponent, v: ProtocolVersion) {
    write_text_component(w, c, v);
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_protocol::multiversion::VersionTranslator;
    use a05777mc_types::{hide_flags, BlockPos, BlockState, CustomPotionEffect, ItemStack};

    #[test]
    fn login_codecs_match_mojang_wire_specs_all_eras() {
        let uuid = Uuid::new_v4();
        for ver in ALL_CRITICAL_ERA_VERSIONS {
            let tr = VersionTranslator::new(ver);

            // LoginStart round-trip (especially 759 without has_player_uuid vs 760..=763 with bool vs >=764 direct UUID)
            let start_bytes = encode_login_start(ver, "Alice", uuid);
            let (name, decoded_uuid) = tr
                .decode_login_start(0x00, &start_bytes)
                .unwrap_or_else(|e| panic!("LoginStart decode failed for {ver}: {e}"));
            assert_eq!(name, "Alice", "username mismatch for {ver}");
            if ver.protocol >= 760 {
                assert_eq!(decoded_uuid, Some(uuid), "uuid mismatch for {ver}");
            } else {
                assert_eq!(decoded_uuid, None, "unexpected uuid on pre-1.19.1 {ver}");
            }

            // EncryptionRequest / 26.4+ KeyRequest + ApplyOptions round-trip
            if ver.uses_26_4_deferred_connection_options() {
                let kp = a05777mc_protocol::X25519KeyPair::from_private_bytes([0x22u8; 32]);
                let (kr_id, kr_payload) = tr.encode_v26_4_key_request(
                    0x1234_5678_9ABC_DEF0,
                    a05777mc_protocol::DEFAULT_SERVER_NAME,
                    kp.public_key_spki(),
                    true,
                );
                match decode_login_clientbound(ver, kr_id, &kr_payload)
                    .unwrap_or_else(|e| panic!("V26_4KeyRequest decode failed for {ver}: {e}"))
                {
                    DecodedLoginPacket::V26_4KeyRequest {
                        salt,
                        server_id,
                        server_key,
                        should_authenticate,
                    } => {
                        assert_eq!(salt, 0x1234_5678_9ABC_DEF0);
                        assert_eq!(server_id, "server");
                        assert_eq!(server_key.as_slice(), kp.public_key_spki());
                        assert!(should_authenticate);
                    }
                    other => panic!("unexpected V26_4KeyRequest decode for {ver}: {other:?}"),
                }
                let (ao_id, ao_payload) =
                    tr.encode_v26_4_apply_options(a05777mc_protocol::LOGIN_OPTION_ENCRYPTION);
                match decode_login_clientbound(ver, ao_id, &ao_payload)
                    .unwrap_or_else(|e| panic!("ApplyOptions decode failed for {ver}: {e}"))
                {
                    DecodedLoginPacket::ApplyOptions { options } => {
                        assert_eq!(options, a05777mc_protocol::LOGIN_OPTION_ENCRYPTION);
                    }
                    other => panic!("unexpected ApplyOptions decode for {ver}: {other:?}"),
                }
            } else {
                let (er_id, er_payload) =
                    tr.encode_encryption_request("", &[1, 2, 3], &[4, 5, 6, 7], false);
                match decode_login_clientbound(ver, er_id, &er_payload)
                    .unwrap_or_else(|e| panic!("EncryptionRequest decode failed for {ver}: {e}"))
                {
                    DecodedLoginPacket::EncryptionRequest {
                        public_key,
                        verify_token,
                        should_authenticate,
                        ..
                    } => {
                        assert_eq!(public_key, vec![1, 2, 3]);
                        assert_eq!(verify_token, vec![4, 5, 6, 7]);
                        if ver.protocol >= 766 {
                            assert!(!should_authenticate);
                        }
                    }
                    other => panic!("unexpected EncryptionRequest decode for {ver}: {other:?}"),
                }
            }

            // LoginSuccess round-trip (766..=767 strict_error_handling, >= 776 session_id UUID, >= 778 options)
            let props = vec![ProfileProperty {
                name: "textures".to_string(),
                value: "abc".to_string(),
                signature: Some("sig".to_string()),
            }];
            let (ls_id, ls_payload) = tr.encode_login_success(uuid, "Alice", &props);
            match decode_login_clientbound(ver, ls_id, &ls_payload)
                .unwrap_or_else(|e| panic!("LoginSuccess decode failed for {ver}: {e}"))
            {
                DecodedLoginPacket::LoginSuccess {
                    uuid: got_uuid,
                    username,
                    properties,
                    session_id,
                    options,
                } => {
                    assert_eq!(got_uuid, uuid);
                    assert_eq!(username, "Alice");
                    if ver.protocol >= 759 {
                        assert_eq!(properties.len(), 1);
                    }
                    if ver.uses_26_2_session_id() {
                        assert_eq!(session_id, Some(uuid), "missing 26.2+ session_id on {ver}");
                    } else {
                        assert_eq!(session_id, None, "unexpected session_id on {ver}");
                    }
                    if ver.uses_26_4_deferred_connection_options() {
                        assert_eq!(options, Some(0x00));
                    } else {
                        assert_eq!(options, None);
                    }
                }
                other => panic!("unexpected LoginSuccess decode for {ver}: {other:?}"),
            }
        }
    }

    #[test]
    fn client_codec_matches_version_translator_all_versions() {
        let uuid = Uuid::new_v4();
        let npc_uuid = Uuid::new_v4();
        let all_versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_9_1,
            ProtocolVersion::V1_9_4,
            ProtocolVersion::V1_10,
            ProtocolVersion::V1_12,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_14,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_15,
            ProtocolVersion::V1_15_2,
            ProtocolVersion::V1_16,
            ProtocolVersion::V1_16_1,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_17,
            ProtocolVersion::V1_17_1,
            ProtocolVersion::V1_18,
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_19,
            ProtocolVersion::V1_19_2,
            ProtocolVersion::V1_19_3,
            ProtocolVersion::V1_19_4,
            ProtocolVersion::V1_20,
            ProtocolVersion::V1_20_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_1,
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V1_21_6,
            ProtocolVersion::V1_21_8,
            ProtocolVersion::V1_21_10,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_2,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ];
        let mut chunk_payload = vec![0u8; 8192 + 2048 + 2048 + 256];
        chunk_payload[0..2].copy_from_slice(&(1u16 << 4).to_le_bytes()); // Stone at (0,0,0)
        chunk_payload[2..4].copy_from_slice(&(9u16 << 4).to_le_bytes()); // Stationary water at (1,0,0)

        let rich_set_slot_helmet = ItemStack::new(298, 1, 0)
            .with_display("§c§l红队头盔", ["§7团队护甲", "§e死亡不掉落"])
            .with_leather_color(0xE53935)
            .with_enchants(&[(0, 2)])
            .with_unbreakable(true)
            .with_hide_flags(hide_flags::ALL);

        let mut populated_chest_slots: Vec<a05777mc_types::Slot> = vec![None; 54];
        populated_chest_slots[0] = Some(
            ItemStack::new(345, 1, 0)
                .with_display("§a§l快速购买 §7(当前)", ["§a▶ 当前正在浏览该分类"])
                .with_hide_flags(hide_flags::ALL),
        );
        populated_chest_slots[1] = Some(
            ItemStack::new(399, 1, 0)
                .with_display("§6§l快速加入对局", ["§7自动为你匹配最快开局的房间", "§e点击快速匹配！"])
                .with_hide_flags(hide_flags::ALL),
        );
        populated_chest_slots[9] = Some(
            ItemStack::new(160, 1, 5)
                .with_display("§a▲ 当前分类", ["§7下方展示当前分类商品"]),
        );
        for slot in populated_chest_slots.iter_mut().take(18).skip(10) {
            *slot = Some(
                ItemStack::new(160, 1, 7)
                    .with_display("§8 ", ["§7▲ 上方选择分类  §7▼ 下方购买商品"]),
            );
        }
        populated_chest_slots[19] = Some(
            ItemStack::new(276, 1, 0)
                .with_display("§b§l钻石剑", ["§7价格：§24 绿宝石", "§e点击购买！"])
                .with_enchants(&[(16, 1), (19, 2)])
                .with_unbreakable(true)
                .with_hide_flags(hide_flags::ATTRIBUTES | hide_flags::UNBREAKABLE),
        );
        populated_chest_slots[20] = Some(
            ItemStack::new(298, 1, 0)
                .with_display("§9§l蓝队头盔", ["§7团队护甲", "§e无法破坏"])
                .with_leather_color(0x1E88E5)
                .with_enchants(&[(0, 1)])
                .with_unbreakable(true)
                .with_hide_flags(hide_flags::DYE | hide_flags::ATTRIBUTES),
        );
        populated_chest_slots[21] = Some(
            ItemStack::new(373, 1, 8206)
                .with_display(
                    "§f隐身药水 §7(30秒)",
                    ["§7饮用后完全隐身 30 秒", "§e点击购买！"],
                )
                .with_custom_potion_effects(&[CustomPotionEffect::new(14, 0, 600)])
                .with_hide_flags(hide_flags::POTION_EFFECTS),
        );
        populated_chest_slots[22] = Some(
            ItemStack::new(373, 1, 8226)
                .with_display(
                    "§b速度 II 药水 §7(45秒)",
                    ["§7饮用后获得 45 秒速度 II 效果", "§e点击购买！"],
                )
                .with_custom_potion_effects(&[CustomPotionEffect::new(1, 1, 900)])
                .with_hide_flags(hide_flags::POTION_EFFECTS),
        );

        let canonical_cb = vec![
            PlayClientbound::KeepAlive { keep_alive_id: 42 },
            PlayClientbound::JoinGame {
                entity_id: EntityId(7),
                gamemode: GameMode::Survival,
                hardcore: false,
                dimension: Dimension::Overworld,
                difficulty: Difficulty::Normal,
                max_players: 50,
                level_type: "default".to_string(),
                reduced_debug_info: false,
            },
            PlayClientbound::Respawn {
                dimension: Dimension::Overworld,
                difficulty: Difficulty::Normal,
                gamemode: GameMode::Survival,
                level_type: "flat".to_string(),
            },
            PlayClientbound::SpawnPosition {
                location: BlockPos::new(0, 65, 0),
            },
            PlayClientbound::TimeUpdate {
                world_age: 100,
                time_of_day: 6000,
            },
            PlayClientbound::TimeUpdate {
                world_age: 200,
                time_of_day: -12000,
            },
            PlayClientbound::ServerDifficulty {
                difficulty: Difficulty::Normal,
            },
            PlayClientbound::ChatMessage {
                message: ChatComponent::text("hello multiversion"),
                position: ChatPosition::Chat,
            },
            PlayClientbound::PlayerPositionAndLook {
                x: 0.5,
                y: 65.0,
                z: 0.5,
                yaw: 180.0,
                pitch: 0.0,
                flags: 0,
            },
            PlayClientbound::Animation {
                entity_id: EntityId(7),
                animation: 0, // Main-hand swing -> SWING_ANIMATION (0x7B) on >= 777
            },
            PlayClientbound::Animation {
                entity_id: EntityId(7),
                animation: 1, // HurtAnimation on >= 762
            },
            PlayClientbound::Animation {
                entity_id: EntityId(7),
                animation: 2, // Wake up -> shifted action 0 on >= 777
            },
            PlayClientbound::Animation {
                entity_id: EntityId(7),
                animation: 3, // Off-hand swing -> SWING_ANIMATION (0x7B, hand=1) on >= 777
            },
            PlayClientbound::Animation {
                entity_id: EntityId(7),
                animation: 4, // Crit -> shifted action 1 on >= 777
            },
            PlayClientbound::Animation {
                entity_id: EntityId(7),
                animation: 5, // Magic crit -> shifted action 2 on >= 777
            },
            PlayClientbound::EntityRelativeMove {
                entity_id: EntityId(8),
                delta_x: 4,
                delta_y: -2,
                delta_z: 8,
                on_ground: true,
            },
            PlayClientbound::EntityLook {
                entity_id: EntityId(8),
                yaw: 30,
                pitch: -15,
                on_ground: true,
            },
            PlayClientbound::EntityLookAndRelativeMove {
                entity_id: EntityId(8),
                delta_x: 1,
                delta_y: 2,
                delta_z: 3,
                yaw: 64,
                pitch: -32,
                on_ground: false,
            },
            PlayClientbound::EntityTeleport {
                entity_id: EntityId(8),
                x: 320,
                y: 2048,
                z: -640,
                yaw: 64,
                pitch: 32,
                on_ground: true,
            },
            PlayClientbound::EntityStatus {
                entity_id: EntityId(8),
                status: 2, // hurt flash (+ HurtAnimation on >= 762)
            },
            PlayClientbound::EntityStatus {
                entity_id: EntityId(8),
                status: 4, // iron golem attack
            },
            PlayClientbound::BlockChange {
                location: BlockPos::new(10, 64, -10),
                block_state: BlockState::new(35, 14),
            },
            PlayClientbound::MultiBlockChange {
                chunk_x: 1,
                chunk_z: -1,
                records: vec![
                    BlockChangeRecord::new(1, 64, 2, BlockState::new(1, 0)),
                    BlockChangeRecord::new(3, 65, 4, BlockState::new(35, 14)),
                ],
            },
            PlayClientbound::EntityProperties {
                entity_id: EntityId(7),
                properties: vec![EntityProperty {
                    key: "generic.attackSpeed".to_string(),
                    value: 1024.0,
                    modifiers: vec![AttributeModifier {
                        uuid,
                        amount: 1.0,
                        operation: 0,
                    }],
                }],
            },
            PlayClientbound::OpenWindow {
                window_id: 2,
                window_type: "minecraft:chest".to_string(),
                window_title: ChatComponent::text("Item Shop"),
                slot_count: 54,
                entity_id: None,
            },
            PlayClientbound::SetSlot {
                window_id: 2,
                slot: 10,
                item: Some(ItemStack::new(35, 16, 14)),
            },
            PlayClientbound::SetSlot {
                window_id: 2,
                slot: 11,
                item: Some(rich_set_slot_helmet.clone()),
            },
            PlayClientbound::CloseWindow { window_id: 2 },
            PlayClientbound::EntityEquipment {
                entity_id: EntityId(8),
                slot: 4,
                item: Some(ItemStack::new(310, 1, 0)),
            },
            PlayClientbound::PluginMessage {
                channel: "BungeeCord".to_string(),
                data: b"test".to_vec(),
            },
            PlayClientbound::SpawnPlayer {
                entity_id: EntityId(8),
                player_uuid: uuid,
                x: 16,
                y: 2048,
                z: -32,
                yaw: 0,
                pitch: 0,
                current_item: 0,
                metadata: EntityMetadata::new()
                    .with_entity_flags(0x02) // triggers Pose emission on 1.14+!
                    .with_custom_name("Player8")
                    .with_skin_parts(0x7F),
            },
            PlayClientbound::EntityMetadata {
                entity_id: EntityId(8),
                metadata: {
                    let mut m = EntityMetadata::new()
                        .with_entity_flags(0x02)
                        .with_skin_parts(0x7F);
                    m.set(4, MetadataValue::Byte(1)); // Silent
                    m
                },
            },
            PlayClientbound::SpawnMob {
                entity_id: EntityId(9),
                mob_type: 30,
                x: 32,
                y: 2080,
                z: 0,
                yaw: 0,
                pitch: 0,
                head_pitch: 0,
                vx: 0,
                vy: 0,
                vz: 0,
                metadata: EntityMetadata::new()
                    .with_custom_name("§eHolo Line")
                    .with_custom_name_visible(true),
            },
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(vec![
                PlayerListAddEntry {
                    profile: GameProfile {
                        uuid,
                        name: "Tester".to_string(),
                        properties: vec![],
                    },
                    gamemode: GameMode::Survival,
                    ping: 20,
                    display_name: None,
                },
                PlayerListAddEntry {
                    profile: GameProfile {
                        uuid: npc_uuid,
                        name: "NPC_42".to_string(),
                        properties: vec![],
                    },
                    gamemode: GameMode::Survival,
                    ping: 0,
                    display_name: Some(ChatComponent::from_legacy_str("§e§l物品商店")),
                },
            ])),
            PlayClientbound::TabComplete {
                matches: vec!["version".to_string(), "ver".to_string()],
            },
            PlayClientbound::ScoreboardObjective {
                name: "bw".to_string(),
                mode: ScoreboardObjectiveMode::Create,
                value: Some("§e§lBED WARS".to_string()),
                kind: Some("integer".to_string()),
            },
            PlayClientbound::UpdateScore {
                score_name: "Red: OK".to_string(),
                action: UpdateScoreAction::CreateOrUpdate,
                objective_name: "bw".to_string(),
                value: Some(10),
            },
            PlayClientbound::DisplayScoreboard {
                position: 1,
                score_name: "bw".to_string(),
            },
            PlayClientbound::Teams {
                team_name: "red".to_string(),
                mode: TeamMode::Create {
                    display_name: "Red".to_string(),
                    prefix: "§c[R] ".to_string(),
                    suffix: String::new(),
                    friendly_fire: 0,
                    name_tag_visibility: "hideForOtherTeams".to_string(),
                    color: 12,
                    players: vec!["Tester".to_string()],
                },
            },
            PlayClientbound::Teams {
                team_name: "plain".to_string(),
                mode: TeamMode::UpdateInfo {
                    display_name: "Plain".to_string(),
                    prefix: String::new(),
                    suffix: String::new(),
                    friendly_fire: 1,
                    name_tag_visibility: "always".to_string(),
                    color: 21, // reset -> has_color=false on >= 776
                },
            },
            PlayClientbound::Teams {
                team_name: "kt_04_newbie".to_string(),
                mode: TeamMode::RemovePlayers(vec!["Tester".to_string()]),
            },
            PlayClientbound::AttachEntity {
                entity_id: 9,
                vehicle_id: 7,
                leash: false,
            },
            PlayClientbound::AttachEntity {
                entity_id: 9,
                vehicle_id: -1,
                leash: false,
            },
            PlayClientbound::EntityEffect {
                entity_id: EntityId(7),
                effect_id: 2,
                amplifier: 0,
                duration: 200,
                hide_particles: false,
            },
            PlayClientbound::RemoveEntityEffect {
                entity_id: EntityId(7),
                effect_id: 2,
            },
            PlayClientbound::EntityVelocity {
                entity_id: EntityId(9),
                velocity_x: 1200,
                velocity_y: 4000,
                velocity_z: -800,
            },
            PlayClientbound::Explosion {
                x: 10.0,
                y: 65.0,
                z: 10.0,
                radius: 3.0,
                records: vec![(0, 1, 0)],
                player_vx: 0.4,
                player_vy: 0.6,
                player_vz: -0.2,
            },
            PlayClientbound::Particle {
                particle_id: 30,
                long_distance: true,
                x: 1.0,
                y: 65.0,
                z: 2.0,
                offset_x: 0.1,
                offset_y: 0.2,
                offset_z: 0.1,
                particle_data: 1.0,
                count: 5,
                data: vec![],
            },
            PlayClientbound::Particle {
                particle_id: 13, // effect (SpellParticleOption on >= 773)
                long_distance: false,
                x: 2.0,
                y: 65.0,
                z: 3.0,
                offset_x: 0.0,
                offset_y: 0.0,
                offset_z: 0.0,
                particle_data: 1.0,
                count: 1,
                data: vec![],
            },
            PlayClientbound::Particle {
                particle_id: 36, // item (ItemTemplate on >= 775)
                long_distance: false,
                x: 2.0,
                y: 65.0,
                z: 3.0,
                offset_x: 0.0,
                offset_y: 0.0,
                offset_z: 0.0,
                particle_data: 0.0,
                count: 1,
                data: vec![264, 0],
            },
            PlayClientbound::SoundEffect {
                sound_name: "fireworks.launch".to_string(),
                effect_x: 80,
                effect_y: 512,
                effect_z: 80,
                volume: 1.0,
                pitch: 63,
            },
            PlayClientbound::Title(TitleAction::SetTitle(ChatComponent::text("VICTORY"))),
            PlayClientbound::ChunkData {
                chunk_x: 1,
                chunk_z: -2,
                ground_up_continuous: true,
                primary_bit_mask: 0x0001,
                data: chunk_payload,
            },
            PlayClientbound::ChunkData {
                chunk_x: -3,
                chunk_z: 5,
                ground_up_continuous: true,
                primary_bit_mask: 0,
                data: Vec::new(),
            },
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 36,
                item: Some(ItemStack::new(345, 1, 0)),
            },
            PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: None,
            },
            PlayClientbound::SetSlot {
                window_id: -2,
                slot: 3,
                item: Some(ItemStack::new(265, 8, 0)),
            },
            PlayClientbound::WindowItems {
                window_id: 0,
                slots: vec![None; 45],
            },
            PlayClientbound::WindowItems {
                window_id: 1,
                slots: populated_chest_slots.clone(),
            },
            PlayClientbound::DestroyEntities {
                entity_ids: vec![EntityId(9)],
            },
            PlayClientbound::CollectItem {
                collected_entity_id: EntityId(100),
                collector_entity_id: EntityId(7),
                pickup_item_count: 3,
            },
            PlayClientbound::SpawnObject {
                entity_id: EntityId(200),
                kind: 70,
                x: 32,
                y: 2048,
                z: 32,
                pitch: 0,
                yaw: 0,
                data: 12,
                velocity: None,
            },
            PlayClientbound::SpawnObject {
                entity_id: EntityId(201),
                kind: 2,
                x: 64,
                y: 2080,
                z: -16,
                pitch: 0,
                yaw: 0,
                data: 0,
                velocity: Some((10, 20, -10)),
            },
        ];

        for ver in all_versions {
            let mut vt = VersionTranslator::new(ver);
            for pkt in &canonical_cb {
                let encoded = vt.encode_play_clientbound(pkt).unwrap();
                assert!(
                    !encoded.is_empty(),
                    "version {:?} dropped packet {:?}",
                    ver,
                    pkt.packet_id()
                );
                let mut decoded_batch = Vec::with_capacity(encoded.len());
                for (wire_id, wire_payload) in encoded {
                    let decoded = decode_play_clientbound(ver, wire_id, &wire_payload)
                        .unwrap_or_else(|e| {
                            panic!(
                                "failed decoding clientbound pkt 0x{wire_id:02X} for {:?}: {e}",
                                ver
                            )
                        });
                    assert!(
                        !matches!(
                            &decoded.packet,
                            PlayClientbound::PluginMessage { channel, .. } if channel.starts_with("__raw_pkt_")
                        ),
                        "unhandled clientbound packet 0x{wire_id:02X} for {:?}",
                        ver
                    );
                    decoded_batch.push(decoded);
                }
                if let PlayClientbound::JoinGame { entity_id, .. } = pkt {
                    assert!(
                        decoded_batch.iter().any(|d| matches!(
                            d.packet,
                            PlayClientbound::JoinGame { entity_id: eid, .. } if eid == *entity_id
                        )),
                        "missing JoinGame in translated batch for {:?}",
                        ver
                    );
                    if ver.requires_legacy_attack_speed_attr() {
                        assert!(
                            decoded_batch.iter().any(|d| matches!(
                                &d.packet,
                                PlayClientbound::EntityProperties { properties, .. }
                                if properties.iter().any(|p| p.key.contains("attack") && (p.value - 1024.0).abs() < 0.01)
                            )),
                            "expected attack_speed EntityProperties alongside JoinGame for {:?}",
                            ver
                        );
                    }
                }
                if let PlayClientbound::EntityProperties { .. } = pkt {
                    assert!(decoded_batch.iter().any(|d| matches!(
                        &d.packet,
                        PlayClientbound::EntityProperties { properties, .. }
                        if !properties.is_empty()
                            && properties[0].key.contains("attack")
                            && (properties[0].value - 1024.0).abs() < 0.01
                    )));
                }
                if let PlayClientbound::TimeUpdate {
                    world_age,
                    time_of_day,
                } = pkt
                {
                    assert!(
                        decoded_batch.iter().any(|d| matches!(
                            d.packet,
                            PlayClientbound::TimeUpdate {
                                world_age: wa,
                                time_of_day: tod,
                            } if wa == *world_age && tod == *time_of_day
                        )),
                        "TimeUpdate mismatch on {ver:?}"
                    );
                }
                if let PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_x,
                    velocity_y,
                    velocity_z,
                } = pkt
                {
                    assert!(
                        decoded_batch.iter().any(|d| match d.packet {
                            PlayClientbound::EntityVelocity {
                                entity_id: eid,
                                velocity_x: vx,
                                velocity_y: vy,
                                velocity_z: vz,
                            } => {
                                eid == *entity_id
                                    && (vx - *velocity_x).abs() <= 2
                                    && (vy - *velocity_y).abs() <= 2
                                    && (vz - *velocity_z).abs() <= 2
                            }
                            _ => false,
                        }),
                        "EntityVelocity mismatch on {ver:?}"
                    );
                }
                if let PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(_)) = pkt {
                    if ver.uses_player_info_update() {
                        let listed = decoded_batch
                            .iter()
                            .find_map(|d| d.player_list_listed.as_ref())
                            .unwrap_or_else(|| {
                                panic!("missing player_list_listed metadata on {ver:?}")
                            });
                        assert_eq!(
                            listed,
                            &vec![(uuid, true), (npc_uuid, false)],
                            "PlayerInfoUpdate listed mismatch on {ver:?}"
                        );
                    }
                }
                if let PlayClientbound::SetSlot {
                    window_id: 2,
                    slot: 11,
                    ..
                } = pkt
                {
                    let dec = decoded_batch
                        .iter()
                        .find_map(|d| match &d.packet {
                            PlayClientbound::SetSlot {
                                window_id: 2,
                                slot: 11,
                                item: Some(it),
                            } => Some(it),
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("missing decoded rich SetSlot on {ver:?}"));
                    assert_eq!(dec.item_id, 298, "rich SetSlot item_id on {ver:?}");
                    assert!(
                        dec.display_name().is_some_and(|n| n.contains("红队头盔")),
                        "rich SetSlot display_name lost on {ver:?}: {:?}",
                        dec.display_name()
                    );
                    let lore = dec.lore();
                    assert_eq!(lore.len(), 2, "rich SetSlot lore len on {ver:?}: {lore:?}");
                    assert!(lore[0].contains("团队护甲") && lore[1].contains("死亡不掉落"));
                    assert_eq!(
                        dec.leather_color(),
                        Some(0xE53935),
                        "rich SetSlot leather_color on {ver:?}"
                    );
                    assert_eq!(
                        dec.enchants(),
                        vec![(0, 2)],
                        "rich SetSlot enchants on {ver:?}"
                    );
                    assert!(dec.is_unbreakable(), "rich SetSlot unbreakable on {ver:?}");
                    if !(766..=769).contains(&ver.protocol) {
                        assert!(
                            dec.hide_flags().unwrap_or(0) & hide_flags::ATTRIBUTES != 0,
                            "rich SetSlot hide_flags on {ver:?}: {:?}",
                            dec.hide_flags()
                        );
                    } else {
                        assert!(
                            dec.hide_flags().unwrap_or(0) & hide_flags::UNBREAKABLE != 0,
                            "rich SetSlot hide_flags unbreakable on {ver:?}: {:?}",
                            dec.hide_flags()
                        );
                    }
                }
                if let PlayClientbound::WindowItems { window_id: 1, .. } = pkt {
                    let dec_slots = decoded_batch
                        .iter()
                        .find_map(|d| match &d.packet {
                            PlayClientbound::WindowItems {
                                window_id: 1,
                                slots,
                            } => Some(slots),
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("missing populated WindowItems(1) on {ver:?}"));
                    assert_eq!(
                        dec_slots.len(),
                        54,
                        "populated WindowItems(1) slot count on {ver:?}"
                    );

                    // Slot 0: named & lored compass
                    let s0 = dec_slots[0].as_ref().expect("slot 0 compass");
                    assert_eq!(s0.item_id, 345, "slot 0 item_id on {ver:?}");
                    assert!(s0.display_name().is_some_and(|n| n.contains("快速购买")));
                    assert!(s0.lore().iter().any(|l| l.contains("当前正在浏览该分类")));

                    // Slot 1: named & lored nether star
                    let s1 = dec_slots[1].as_ref().expect("slot 1 nether star");
                    assert_eq!(s1.item_id, 399, "slot 1 item_id on {ver:?}");
                    assert!(s1.display_name().is_some_and(|n| n.contains("快速加入对局")));
                    assert_eq!(s1.lore().len(), 2);

                    // Slots 9..18: lime & gray glass panes
                    let s9 = dec_slots[9].as_ref().expect("slot 9 lime pane");
                    assert_eq!((s9.item_id, s9.damage), (160, 5), "slot 9 lime pane on {ver:?}");
                    assert!(s9.display_name().is_some_and(|n| n.contains("当前分类")));
                    for (idx, slot) in dec_slots.iter().enumerate().take(18).skip(10) {
                        let pane = slot
                            .as_ref()
                            .unwrap_or_else(|| panic!("slot {idx} gray pane missing on {ver:?}"));
                        assert_eq!((pane.item_id, pane.damage), (160, 7));
                        assert!(pane.display_name().is_some_and(|n| !n.is_empty()));
                        assert!(pane.lore().iter().any(|l| l.contains("上方选择分类")));
                    }

                    // Slot 19: enchanted unbreakable diamond sword
                    let s19 = dec_slots[19].as_ref().expect("slot 19 sword");
                    assert_eq!(s19.item_id, 276, "slot 19 item_id on {ver:?}");
                    assert!(s19.display_name().is_some_and(|n| n.contains("钻石剑")));
                    assert_eq!(s19.lore().len(), 2);
                    assert_eq!(
                        s19.enchants(),
                        vec![(16, 1), (19, 2)],
                        "slot 19 enchants on {ver:?}"
                    );
                    assert!(s19.is_unbreakable(), "slot 19 unbreakable on {ver:?}");
                    if !(766..=769).contains(&ver.protocol) {
                        assert!(
                            s19.hide_flags().unwrap_or(0) & hide_flags::ATTRIBUTES != 0,
                            "slot 19 hide_flags on {ver:?}"
                        );
                    } else {
                        assert!(
                            s19.hide_flags().unwrap_or(0) & hide_flags::UNBREAKABLE != 0,
                            "slot 19 hide_flags unbreakable on {ver:?}"
                        );
                    }

                    // Slot 20: dyed unbreakable leather helmet
                    let s20 = dec_slots[20].as_ref().expect("slot 20 leather helmet");
                    assert_eq!(s20.item_id, 298, "slot 20 item_id on {ver:?}");
                    assert!(s20.display_name().is_some_and(|n| n.contains("蓝队头盔")));
                    assert_eq!(s20.lore().len(), 2);
                    assert_eq!(
                        s20.leather_color(),
                        Some(0x1E88E5),
                        "slot 20 leather_color on {ver:?}"
                    );
                    assert_eq!(s20.enchants(), vec![(0, 1)], "slot 20 enchants on {ver:?}");
                    assert!(s20.is_unbreakable(), "slot 20 unbreakable on {ver:?}");

                    // Slot 21: custom Invisibility potion
                    let s21 = dec_slots[21].as_ref().expect("slot 21 invis potion");
                    assert_eq!((s21.item_id, s21.damage), (373, 8206), "slot 21 invis potion on {ver:?}");
                    assert!(s21.display_name().is_some_and(|n| n.contains("隐身药水")));
                    assert_eq!(s21.lore().len(), 2);
                    assert!(
                        s21.hide_flags().unwrap_or(0) & hide_flags::POTION_EFFECTS != 0,
                        "slot 21 hide_flags on {ver:?}"
                    );
                    let eff21 = s21
                        .nbt_compound()
                        .and_then(|c| c.get_list("CustomPotionEffects").map(<[_]>::to_vec))
                        .unwrap_or_else(|| panic!("slot 21 CustomPotionEffects missing on {ver:?}"));
                    assert_eq!(eff21.len(), 1);
                    let e21 = eff21[0].as_compound().expect("effect compound");
                    assert_eq!(e21.get_byte("Id"), Some(14));
                    assert_eq!(e21.get_byte("Amplifier"), Some(0));
                    assert_eq!(e21.get_int("Duration"), Some(600));

                    // Slot 22: custom Speed II potion
                    let s22 = dec_slots[22].as_ref().expect("slot 22 speed potion");
                    assert_eq!((s22.item_id, s22.damage), (373, 8226), "slot 22 speed potion on {ver:?}");
                    assert!(s22.display_name().is_some_and(|n| n.contains("速度 II 药水")));
                    assert_eq!(s22.lore().len(), 2);
                    assert!(
                        s22.hide_flags().unwrap_or(0) & hide_flags::POTION_EFFECTS != 0,
                        "slot 22 hide_flags on {ver:?}"
                    );
                    let eff22 = s22
                        .nbt_compound()
                        .and_then(|c| c.get_list("CustomPotionEffects").map(<[_]>::to_vec))
                        .unwrap_or_else(|| panic!("slot 22 CustomPotionEffects missing on {ver:?}"));
                    assert_eq!(eff22.len(), 1);
                    let e22 = eff22[0].as_compound().expect("effect compound");
                    assert_eq!(e22.get_byte("Id"), Some(1));
                    assert_eq!(e22.get_byte("Amplifier"), Some(1));
                    assert_eq!(e22.get_int("Duration"), Some(900));
                }
                if let PlayClientbound::Teams {
                    mode: TeamMode::Create { name_tag_visibility, .. },
                    ..
                } = pkt
                {
                    assert!(decoded_batch.iter().any(|d| matches!(
                        &d.packet,
                        PlayClientbound::Teams {
                            mode: TeamMode::Create { name_tag_visibility: vis, .. },
                            ..
                        } if vis == name_tag_visibility
                    )));
                }
                if let PlayClientbound::EntityEffect { effect_id, .. } = pkt {
                    assert!(decoded_batch.iter().any(|d| matches!(
                        &d.packet,
                        PlayClientbound::EntityEffect { effect_id: dec_id, .. } if dec_id == effect_id
                    )));
                }
                if let PlayClientbound::EntityMetadata {
                    entity_id: EntityId(8),
                    ..
                } = pkt
                {
                    let expected_skin_idx = if ver.protocol >= 773 {
                        16
                    } else if ver.protocol >= 755 {
                        17
                    } else if ver.protocol >= 573 {
                        16
                    } else if ver.protocol >= 477 {
                        15
                    } else if ver.protocol >= 210 {
                        13
                    } else if ver.protocol >= 107 {
                        12
                    } else {
                        10
                    };
                    let meta = decoded_batch
                        .iter()
                        .find_map(|d| match &d.packet {
                            PlayClientbound::EntityMetadata { metadata, .. } => Some(metadata),
                            _ => None,
                        })
                        .expect("expected decoded EntityMetadata");
                    assert_eq!(meta.get(0), Some(&MetadataValue::Byte(0x02)), "flags on {ver:?}");
                    assert_eq!(meta.get(4), Some(&MetadataValue::Byte(1)), "silent on {ver:?}");
                    if ver.protocol >= 477 {
                        assert_eq!(meta.get(6), Some(&MetadataValue::Int(5)), "crouching pose on {ver:?}");
                    }
                    assert_eq!(
                        meta.get(expected_skin_idx),
                        Some(&MetadataValue::Byte(0x7F)),
                        "skin_parts at index {expected_skin_idx} on {ver:?}"
                    );
                }
                if let PlayClientbound::ChunkData {
                    chunk_x,
                    chunk_z,
                    primary_bit_mask,
                    data,
                    ..
                } = pkt
                {
                    if *primary_bit_mask == 0 && data.is_empty() {
                        assert!(decoded_batch.iter().any(|d| matches!(
                            &d.packet,
                            PlayClientbound::ChunkData {
                                chunk_x: dx,
                                chunk_z: dz,
                                primary_bit_mask: 0,
                                data: ddata,
                                ..
                            } if dx == chunk_x && dz == chunk_z && ddata.is_empty()
                        )));
                    } else {
                        if (477..=756).contains(&ver.protocol) {
                            assert!(
                                decoded_batch.iter().any(|d| d.update_light == Some((*chunk_x, *chunk_z))),
                                "expected UpdateLight alongside ChunkData for {:?}",
                                ver
                            );
                        }
                        if ver.uses_chunk_fluid_count() {
                            let fluid_counts = decoded_batch
                                .iter()
                                .find_map(|d| d.chunk_section_fluid_counts.as_ref())
                                .expect("expected 26.1+ parsed chunk_section_fluid_counts");
                            assert_eq!(fluid_counts.len(), 24);
                            assert_eq!(
                                fluid_counts[4], 1,
                                "expected fluid_count == 1 in y=0..15 section on {ver:?}"
                            );
                        }
                    }
                }
                if let PlayClientbound::CollectItem {
                    collected_entity_id,
                    collector_entity_id,
                    pickup_item_count,
                } = pkt
                {
                    let expected_count = if ver.protocol >= 315 {
                        *pickup_item_count
                    } else {
                        1
                    };
                    assert!(decoded_batch.iter().any(|d| matches!(
                        &d.packet,
                        PlayClientbound::CollectItem {
                            collected_entity_id: c_ed,
                            collector_entity_id: c_or,
                            pickup_item_count: cnt,
                        } if c_ed == collected_entity_id
                            && c_or == collector_entity_id
                            && *cnt == expected_count
                    )));
                }
                if let PlayClientbound::SpawnObject {
                    entity_id,
                    kind,
                    velocity,
                    ..
                } = pkt
                {
                    assert!(decoded_batch.iter().any(|d| match &d.packet {
                        PlayClientbound::SpawnObject {
                            entity_id: eid,
                            kind: d_kind,
                            velocity: d_vel,
                            ..
                        } if eid == entity_id => {
                            if ver.protocol < 477 {
                                assert_eq!(d_kind, kind);
                            }
                            if ver.protocol >= 107 {
                                if let Some((vx, vy, vz)) = velocity {
                                    let (dvx, dvy, dvz) = d_vel.expect("decoded velocity");
                                    assert!((dvx - *vx).abs() <= 2);
                                    assert!((dvy - *vy).abs() <= 2);
                                    assert!((dvz - *vz).abs() <= 2);
                                }
                            }
                            true
                        }
                        _ => false,
                    }));
                }
            }

            // Modern-only PlayClientbound packets (BlockChangedAck, SetCenterChunk, ChunkBatch*, PongResponse)
            let modern_only = [
                (759, PlayClientbound::BlockChangedAck { sequence: 42 }),
                (
                    477,
                    PlayClientbound::SetCenterChunk {
                        chunk_x: -3,
                        chunk_z: 7,
                    },
                ),
                (764, PlayClientbound::ChunkBatchStart),
                (764, PlayClientbound::ChunkBatchFinished { batch_size: 25 }),
                (
                    764,
                    PlayClientbound::PongResponse {
                        payload: 0x0123_4567_89AB_CDEF,
                    },
                ),
            ];
            for (min_proto, pkt) in &modern_only {
                let encoded = vt.encode_play_clientbound(pkt).unwrap();
                if ver.protocol < *min_proto {
                    assert!(
                        encoded.is_empty(),
                        "did not expect {pkt:?} on {ver:?} (< {min_proto})"
                    );
                } else {
                    assert_eq!(encoded.len(), 1);
                    let (wire_id, wire_payload) = &encoded[0];
                    let decoded = decode_play_clientbound(ver, *wire_id, wire_payload)
                        .unwrap_or_else(|e| panic!("failed decoding {pkt:?} for {ver:?}: {e}"));
                    assert_eq!(&decoded.packet, pkt);
                }
            }

            // ConfirmTransaction: emitted & decoded on < 755 (1.8.9–1.16.5); no-op on >= 755 (1.17+).
            let tx_pkt = PlayClientbound::ConfirmTransaction {
                window_id: 2,
                action_number: 17,
                accepted: true,
            };
            let tx_encoded = vt.encode_play_clientbound(&tx_pkt).unwrap();
            if ver.protocol < 755 {
                assert_eq!(tx_encoded.len(), 1, "expected 1 ConfirmTransaction on {ver:?}");
                let (wire_id, wire_payload) = &tx_encoded[0];
                assert_eq!(*wire_id, ver.clientbound_ids().confirm_transaction);
                let decoded = decode_play_clientbound(ver, *wire_id, wire_payload)
                    .unwrap_or_else(|e| panic!("failed decoding ConfirmTransaction for {ver:?}: {e}"));
                assert_eq!(decoded.packet, tx_pkt);
            } else {
                assert!(
                    tx_encoded.is_empty(),
                    "did not expect ConfirmTransaction on {ver:?} (>= 755)"
                );
            }

            // TransactionPing: emitted & decoded across ALL versions (ConfirmTransaction on < 755, CommonPing on >= 755).
            let tx_ping_id = if ver.protocol < 755 { -42 } else { -123_456 };
            let tx_ping = PlayClientbound::TransactionPing { id: tx_ping_id };
            let tx_ping_encoded = vt.encode_play_clientbound(&tx_ping).unwrap();
            assert_eq!(tx_ping_encoded.len(), 1, "expected 1 TransactionPing on {ver:?}");
            let (ping_wire_id, ping_wire_payload) = &tx_ping_encoded[0];
            let expected_ping_wire_id = if ver.protocol < 755 {
                ver.clientbound_ids().confirm_transaction
            } else {
                ver.clientbound_ids().ping
            };
            assert_eq!(*ping_wire_id, expected_ping_wire_id, "wrong TransactionPing wire ID on {ver:?}");
            let ping_decoded = decode_play_clientbound(ver, *ping_wire_id, ping_wire_payload)
                .unwrap_or_else(|e| panic!("failed decoding TransactionPing for {ver:?}: {e}"));
            assert_eq!(ping_decoded.packet, tx_ping, "TransactionPing round-trip mismatch on {ver:?}");
            // Trailing byte must be rejected.
            let mut bad_ping_payload = ping_wire_payload.clone();
            bad_ping_payload.push(0xAA);
            assert!(
                decode_play_clientbound(ver, *ping_wire_id, &bad_ping_payload).is_err(),
                "trailing byte in TransactionPing must fail on {ver:?}"
            );

            // EntityStatus(2) emits EntityEvent + HurtAnimation on >= 762, and EntityEvent only on < 762.
            let hurt_status = PlayClientbound::EntityStatus {
                entity_id: EntityId(8),
                status: 2,
            };
            let status_encoded = vt.encode_play_clientbound(&hurt_status).unwrap();
            if ver.protocol >= 762 {
                assert_eq!(status_encoded.len(), 2, "expected EntityEvent + HurtAnimation on {ver:?}");
                let d0 = decode_play_clientbound(ver, status_encoded[0].0, &status_encoded[0].1).unwrap();
                let d1 = decode_play_clientbound(ver, status_encoded[1].0, &status_encoded[1].1).unwrap();
                assert_eq!(d0.packet, hurt_status);
                assert_eq!(d1.hurt_animation_yaw, Some(0.0));
            } else {
                assert_eq!(status_encoded.len(), 1, "expected 1 EntityEvent on {ver:?}");
                let d0 = decode_play_clientbound(ver, status_encoded[0].0, &status_encoded[0].1).unwrap();
                assert_eq!(d0.packet, hurt_status);
            }

            // Play-state UpdateTags: emitted ONLY on 1.13–1.20.1 (393..=763); no-op otherwise.
            let tags_encoded = vt.encode_play_clientbound(&PlayClientbound::UpdateTags).unwrap();
            if (393..=763).contains(&ver.protocol) {
                assert_eq!(tags_encoded.len(), 1, "expected 1 UpdateTags frame on {ver:?}");
                let (wire_id, wire_payload) = &tags_encoded[0];
                assert_eq!(*wire_id, ver.clientbound_ids().update_tags);
                let decoded = decode_play_clientbound(ver, *wire_id, wire_payload)
                    .unwrap_or_else(|e| panic!("failed decoding UpdateTags for {ver:?}: {e}"));
                assert_eq!(decoded.packet, PlayClientbound::UpdateTags);
            } else {
                assert!(
                    tags_encoded.is_empty(),
                    "did not expect Play UpdateTags on {ver:?}"
                );
            }

            // Custom-NBT sword for CreativeInventoryAction UntrustedSlot verification on >= 770
            let custom_nbt = vec![
                0x0A, 0x00, 0x00, // root named compound
                0x01, 0x00, 0x04, b't', b'e', b's', b't', 0x01, // Byte "test" = 1
                0x00, // TAG_End
            ];
            let canonical_sb = vec![
                PlayServerbound::KeepAlive { keep_alive_id: 42 },
                PlayServerbound::ChatMessage {
                    message: "/version".to_string(),
                },
                PlayServerbound::PlayerPositionAndLook {
                    x: 1.5,
                    feet_y: 65.0,
                    z: -2.5,
                    yaw: 90.0,
                    pitch: 15.0,
                    on_ground: true,
                },
                PlayServerbound::PlayerDigging {
                    status: 0,
                    location: BlockPos::new(1, 64, 1),
                    face: 1,
                },
                PlayServerbound::PlayerDigging {
                    status: 2, // STOP_DESTROY_BLOCK (wire 3 on >= 777!)
                    location: BlockPos::new(1, 64, 1),
                    face: 1,
                },
                PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(1, 63, 1),
                    face: 1,
                    held_item: None,
                    cursor_x: 8,
                    cursor_y: 8,
                    cursor_z: 8,
                },
                PlayServerbound::UseEntity {
                    target_entity_id: EntityId(9),
                    action: UseEntityAction::Interact,
                },
                PlayServerbound::UseEntity {
                    target_entity_id: EntityId(9),
                    action: UseEntityAction::Attack,
                },
                PlayServerbound::CloseWindow { window_id: 130 },
                PlayServerbound::EnchantItem {
                    window_id: 53,
                    enchantment: 1,
                },
                PlayServerbound::RenameItem {
                    name: "Sky Blade".to_string(),
                },
                PlayServerbound::ClickWindow {
                    window_id: 2,
                    slot: 10,
                    button: 0,
                    action_number: 1,
                    mode: 0,
                    clicked_item: Some(ItemStack::new(35, 16, 14)),
                },
                PlayServerbound::TransactionPong {
                    id: if ver.protocol < 755 { -42 } else { -123_456 },
                    accepted: true,
                },
                PlayServerbound::CreativeInventoryAction {
                    slot: 36,
                    clicked_item: Some(ItemStack::new(276, 1, 5).with_nbt(custom_nbt)),
                },
                PlayServerbound::PlayerAbilities(PlayerAbilities::from_gamemode(
                    GameMode::Creative,
                )),
                PlayServerbound::TabComplete {
                    text: "/ver".to_string(),
                    looked_at_block: None,
                },
                PlayServerbound::HeldItemChange { slot: 3 },
                PlayServerbound::PluginMessage {
                    channel: "BungeeCord".to_string(),
                    data: b"Connect".to_vec(),
                },
                PlayServerbound::Animation,
                PlayServerbound::EntityAction {
                    entity_id: EntityId(7),
                    action: EntityActionKind::StartSprinting,
                    action_parameter: 0,
                },
                PlayServerbound::SteerVehicle {
                    sideways: 0.0,
                    forward: 0.0,
                    flags: steer_flags::UNMOUNT,
                },
                PlayServerbound::Spectate {
                    target_player: uuid,
                },
                PlayServerbound::ResourcePackStatus {
                    hash: "abc".to_string(),
                    result: ResourcePackResult::Accepted,
                },
            ];

            for sb in &canonical_sb {
                let (wire_id, wire_payload) = encode_play_serverbound(ver, sb, 1).unwrap();
                if matches!(
                    sb,
                    PlayServerbound::UseEntity {
                        action: UseEntityAction::Attack,
                        ..
                    }
                ) && ver.uses_split_attack_packet()
                {
                    assert_eq!(wire_id, ver.serverbound_ids().attack);
                }
                if matches!(sb, PlayServerbound::Animation) && ver.protocol >= 777 {
                    assert_eq!(wire_id, ver.serverbound_ids().punch);
                    assert!(wire_payload.is_empty());
                }
                if let PlayServerbound::TransactionPong { id, accepted } = sb {
                    let expected_sb_id = if ver.protocol < 755 {
                        ver.serverbound_ids().confirm_transaction
                    } else {
                        ver.serverbound_ids().pong
                    };
                    assert_eq!(wire_id, expected_sb_id, "TransactionPong wire ID on {ver:?}");
                    assert_eq!(wire_payload.len(), 4, "TransactionPong payload len on {ver:?}");
                    let decoded_back = vt.decode_play_serverbound(wire_id, &wire_payload).unwrap();
                    assert_eq!(
                        decoded_back,
                        Some(PlayServerbound::TransactionPong {
                            id: *id,
                            accepted: *accepted,
                        }),
                        "TransactionPong round-trip mismatch on {ver:?}"
                    );
                    if ver == ProtocolVersion::V1_8_9 {
                        let (unacc_id, unacc_payload) = encode_play_serverbound(
                            ver,
                            &PlayServerbound::TransactionPong {
                                id: *id,
                                accepted: false,
                            },
                            1,
                        )
                        .unwrap();
                        assert_eq!(unacc_id, expected_sb_id);
                        assert_eq!(unacc_payload.len(), 4);
                        assert_eq!(unacc_payload[3], 0, "1.8.9 accepted=false must encode trailing 0 byte");
                        let unacc_back = vt
                            .decode_play_serverbound(unacc_id, &unacc_payload)
                            .unwrap();
                        assert_eq!(
                            unacc_back,
                            Some(PlayServerbound::TransactionPong {
                                id: *id,
                                accepted: false,
                            }),
                            "1.8.9 TransactionPong(accepted=false) round-trip mismatch"
                        );
                    }
                    continue;
                }
                let back = vt
                    .decode_play_serverbound(wire_id, &wire_payload)
                    .unwrap_or_else(|e| {
                        panic!(
                            "VersionTranslator failed decoding serverbound {:?} (id 0x{wire_id:02X}) for {:?}: {e}",
                            sb.packet_id(),
                            ver
                        )
                    });
                if matches!(sb, PlayServerbound::SteerVehicle { .. })
                    && (768..=770).contains(&ver.protocol)
                {
                    // 1.21.2 - 1.21.5: on-foot PlayerInput is intentionally ignored (EntityAction still handles sneak).
                    assert_eq!(back, None, "expected on-foot PlayerInput to return None on {ver:?}");
                    continue;
                }
                assert!(back.is_some(), "dropped serverbound {:?} on {:?}", sb, ver);
                if matches!(sb, PlayServerbound::SteerVehicle { .. }) && ver.protocol >= 771 {
                    assert!(
                        matches!(
                            back,
                            Some(PlayServerbound::EntityAction {
                                action: EntityActionKind::StartSneaking,
                                ..
                            })
                        ),
                        "expected on-foot PlayerInput(0x20) to synthesize StartSneaking on {ver:?}, got {back:?}"
                    );
                }
                if let PlayServerbound::PlayerDigging { status: 2, .. } = sb {
                    assert!(
                        matches!(back, Some(PlayServerbound::PlayerDigging { status: 2, .. })),
                        "STOP_DESTROY_BLOCK status mismatch on {ver:?}: {back:?}"
                    );
                }
                if let PlayServerbound::CloseWindow { window_id } = sb {
                    assert_eq!(
                        back,
                        Some(PlayServerbound::CloseWindow {
                            window_id: *window_id
                        }),
                        "CloseWindow window_id={window_id} mismatch on {ver:?}"
                    );
                }
                if let PlayServerbound::EnchantItem {
                    window_id,
                    enchantment,
                } = sb
                {
                    assert_eq!(
                        back,
                        Some(PlayServerbound::EnchantItem {
                            window_id: *window_id,
                            enchantment: *enchantment,
                        }),
                        "EnchantItem ({window_id}, {enchantment}) mismatch on {ver:?}"
                    );
                }
                if let PlayServerbound::RenameItem { name } = sb {
                    assert_eq!(
                        back,
                        Some(PlayServerbound::RenameItem { name: name.clone() }),
                        "RenameItem ({name:?}) mismatch on {ver:?}"
                    );
                }
                if let PlayServerbound::CreativeInventoryAction {
                    slot,
                    clicked_item: Some(orig),
                } = sb
                {
                    match &back {
                        Some(PlayServerbound::CreativeInventoryAction {
                            slot: d_slot,
                            clicked_item: Some(dec),
                        }) => {
                            assert_eq!(d_slot, slot);
                            assert_eq!(dec.item_id, orig.item_id);
                            assert_eq!(dec.damage, orig.damage);
                            assert!(dec.nbt_bytes.is_some(), "lost NBT on CreativeInventoryAction {ver:?}");
                        }
                        other => panic!("unexpected CreativeInventoryAction decode for {ver:?}: {other:?}"),
                    }
                }
                if let PlayServerbound::EntityAction {
                    action: EntityActionKind::StartSprinting,
                    ..
                } = sb
                {
                    assert!(matches!(
                        back,
                        Some(PlayServerbound::EntityAction {
                            action: EntityActionKind::StartSprinting,
                            ..
                        })
                    ));
                }
                if let PlayServerbound::ClickWindow {
                    clicked_item: Some(orig),
                    ..
                } = sb
                {
                    match back {
                        Some(PlayServerbound::ClickWindow {
                            clicked_item: Some(dec),
                            ..
                        }) => {
                            assert_eq!(dec.item_id, orig.item_id);
                            assert_eq!(dec.count, orig.count);
                        }
                        other => panic!("unexpected ClickWindow decode for {:?}: {other:?}", ver),
                    }
                }
            }

            // ConfirmTeleportation (including >= 777 trailing position & look) and UseItem (>= 767 yaw/pitch)
            if let Some((tp_id, tp_payload)) = encode_confirm_teleportation(ver, 1) {
                assert_eq!(vt.decode_play_serverbound(tp_id, &tp_payload).unwrap(), None);
                assert_eq!(vt.take_confirmed_teleport_id(), Some(1));
            }
            if let Some((ui_id, ui_payload)) = encode_use_item(ver, 0, 77) {
                let ui_back = vt.decode_play_serverbound(ui_id, &ui_payload).unwrap();
                assert!(matches!(
                    ui_back,
                    Some(PlayServerbound::PlayerBlockPlacement { face: -1, .. })
                ));
                if ver.protocol >= 759 {
                    assert_eq!(vt.take_action_sequence(), Some(77));
                }
            }
            // Verify >= 771 EntityAction(StartSneaking/StopSneaking) NEVER emits raw 0/1 on ids.entity_action
            if ver.protocol >= 771 {
                let (stop_id, stop_payload) = encode_play_serverbound(
                    ver,
                    &PlayServerbound::EntityAction {
                        entity_id: EntityId(7),
                        action: EntityActionKind::StopSneaking,
                        action_parameter: 0,
                    },
                    2,
                )
                .unwrap();
                assert_eq!(stop_id, ver.serverbound_ids().steer_vehicle);
                assert_eq!(stop_payload, vec![0x00]);
                assert!(matches!(
                    vt.decode_play_serverbound(stop_id, &stop_payload).unwrap(),
                    Some(PlayServerbound::EntityAction {
                        action: EntityActionKind::StopSneaking,
                        ..
                    })
                ));
            }
        }
    }

    #[test]
    fn decode_play_clientbound_rejects_trailing_bytes_on_hardened_packets() {
        let versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ];
        let packets = vec![
            PlayClientbound::OpenWindow {
                window_id: 1,
                window_type: "minecraft:chest".to_string(),
                window_title: ChatComponent::text("Shop"),
                slot_count: 54,
                entity_id: None,
            },
            PlayClientbound::CloseWindow { window_id: 1 },
            PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: None,
            },
            PlayClientbound::SetSlot {
                window_id: -2,
                slot: 0,
                item: Some(ItemStack::new(345, 1, 0).with_display_name("§a指南针")),
            },
            PlayClientbound::SetSlot {
                window_id: 1,
                slot: 0,
                item: Some(ItemStack::new(298, 1, 0).with_leather_color(0xFF0000)),
            },
            PlayClientbound::WindowItems {
                window_id: 1,
                slots: vec![Some(ItemStack::new(160, 1, 7).with_display_name("§8 ")); 27],
            },
            PlayClientbound::WindowProperty {
                window_id: 53,
                property: 0,
                value: 7,
            },
            PlayClientbound::EntityEquipment {
                entity_id: EntityId(5),
                slot: 0,
                item: Some(ItemStack::new(276, 1, 0).with_display_name("§b剑")),
            },
            PlayClientbound::EntityMetadata {
                entity_id: EntityId(5),
                metadata: EntityMetadata::new().with_entity_flags(0x20),
            },
            PlayClientbound::Teams {
                team_name: "_a05777mc_npcs".to_string(),
                mode: TeamMode::Create {
                    display_name: String::new(),
                    prefix: String::new(),
                    suffix: String::new(),
                    friendly_fire: 0,
                    name_tag_visibility: "never".to_string(),
                    color: 21,
                    players: vec!["NPC_1".to_string()],
                },
            },
        ];

        for ver in versions {
            let mut vt = VersionTranslator::new(ver);
            for pkt in &packets {
                let encoded = vt.encode_play_clientbound(pkt).unwrap();
                for (wire_id, mut payload) in encoded {
                    // Valid payload decodes cleanly
                    decode_play_clientbound(ver, wire_id, &payload).unwrap_or_else(|e| {
                        panic!("clean decode failed for 0x{wire_id:02X} on {ver}: {e}")
                    });
                    // Appending 1 trailing byte MUST be rejected!
                    payload.push(0xAB);
                    let err = decode_play_clientbound(ver, wire_id, &payload)
                        .expect_err(&format!(
                            "expected trailing byte rejection for 0x{wire_id:02X} ({:?}) on {ver}",
                            pkt.packet_id()
                        ));
                    assert!(
                        err.to_string().contains("trailing"),
                        "expected 'trailing' error for 0x{wire_id:02X} on {ver}, got: {err}"
                    );
                }
            }
        }
    }

    #[test]
    fn decode_chunk_block_entities_and_block_entity_packets_across_eras() {
        let mut raw = Vec::new();
        let mut blocks = vec![0u16; 4096];
        blocks[(5 << 8) | (2 << 4) | 3] = 26u16 << 4; // bed foot (meta 0)
        blocks[(5 << 8) | (3 << 4) | 3] = (26u16 << 4) | 8; // bed head
        blocks[(5 << 8) | (2 << 4) | 4] = (54u16 << 4) | 2; // chest
        blocks[(5 << 8) | (2 << 4) | 5] = (130u16 << 4) | 3; // ender_chest
        for &b in &blocks {
            raw.extend_from_slice(&b.to_le_bytes());
        }
        raw.extend_from_slice(&[0u8; 2048]);
        raw.extend_from_slice(&[0xFFu8; 2048]);
        raw.extend_from_slice(&[1u8; 256]);

        let chunk_pkt = PlayClientbound::ChunkDataWithBlockEntities {
            chunk_x: 1,
            chunk_z: -2,
            ground_up_continuous: true,
            primary_bit_mask: 0x0001,
            data: raw,
            block_entities: Vec::new(),
        };

        for (ver, expected_be_count) in [
            (ProtocolVersion::V1_12_2, 2usize),
            (ProtocolVersion::V1_13, 4),
            (ProtocolVersion::V1_18_2, 4),
            (ProtocolVersion::V1_21_4, 4),
            (ProtocolVersion::V26_1, 4),
            (ProtocolVersion::V26_2, 2),
            (ProtocolVersion::V26_3, 2),
        ] {
            let mut vt = VersionTranslator::new(ver);
            let frames = vt.encode_play_clientbound(&chunk_pkt).unwrap();
            let chunk_frame = frames
                .iter()
                .find(|(id, _)| *id == ver.clientbound_ids().chunk_data)
                .unwrap();
            let decoded = decode_play_clientbound(ver, chunk_frame.0, &chunk_frame.1)
                .unwrap_or_else(|e| panic!("failed decoding ChunkData BEs on {ver}: {e}"));
            let bes = decoded
                .chunk_block_entities
                .expect("expected decoded chunk_block_entities");
            assert_eq!(bes.len(), expected_be_count, "BE count mismatch on {ver}");
        }

        // Verify UpdateBlockEntity, BlockAction, and UpdateSign round-trip cleanly with zero trailing bytes
        let extra_pkts = vec![
            PlayClientbound::UpdateBlockEntity {
                location: BlockPos::new(10, 64, -5),
                action: 4, // skull
                nbt: NbtValue::encode_named_compound(
                    "",
                    &[
                        ("id".to_string(), NbtValue::String("Skull".to_string())),
                        ("x".to_string(), NbtValue::Int(10)),
                        ("y".to_string(), NbtValue::Int(64)),
                        ("z".to_string(), NbtValue::Int(-5)),
                        ("SkullType".to_string(), NbtValue::Byte(3)),
                    ],
                ),
            },
            PlayClientbound::BlockAction {
                location: BlockPos::new(10, 64, -5),
                byte1: 1,
                byte2: 1,
                block_type: 54,
            },
            PlayClientbound::UpdateSign {
                location: BlockPos::new(10, 65, -5),
                lines: [
                    ChatComponent::text("Shop"),
                    ChatComponent::text("Click"),
                    ChatComponent::text(""),
                    ChatComponent::text(""),
                ],
            },
        ];
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_3,
        ] {
            let mut vt = VersionTranslator::new(ver);
            for pkt in &extra_pkts {
                let frames = vt.encode_play_clientbound(pkt).unwrap();
                assert_eq!(frames.len(), 1);
                let (wire_id, mut payload) = frames.into_iter().next().unwrap();
                decode_play_clientbound(ver, wire_id, &payload).unwrap_or_else(|e| {
                    panic!("clean decode failed for 0x{wire_id:02X} on {ver}: {e}")
                });
                payload.push(0xCD);
                assert!(decode_play_clientbound(ver, wire_id, &payload).is_err());
            }
        }
    }

    #[test]
    fn client_tick_end_encode_guard_and_decoded_wire_entity_fields() {
        // < 768 (including 1.8.9 fast path) MUST return an explicit error instead of emitting 0x00.
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_1,
        ] {
            let err = encode_play_serverbound(ver, &PlayServerbound::ClientTickEnd, 0)
                .expect_err(&format!("ClientTickEnd must fail on {ver}"));
            assert!(
                err.to_string().contains("ClientTickEnd"),
                "expected clear ClientTickEnd error on {ver}, got: {err}"
            );
        }

        // >= 768 emits (ids.client_tick_end, vec![]) and round-trips through VersionTranslator.
        for ver in [
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_4_1,
        ] {
            let (id, payload) =
                encode_play_serverbound(ver, &PlayServerbound::ClientTickEnd, 0).unwrap();
            assert_eq!(id, ver.serverbound_ids().client_tick_end);
            assert!(payload.is_empty());
            let mut vt = VersionTranslator::new(ver);
            assert_eq!(
                vt.decode_play_serverbound(id, &payload).unwrap(),
                Some(PlayServerbound::ClientTickEnd)
            );
        }

        // Verify 1.21.4 EntityTeleport translates to EntityPositionSync (0x20), NOT TeleportEntity (0x77),
        // and DecodedClientbound preserves raw_packet_id, exact entity_wire_pos, and entity_wire_delta_4096.
        let mut vt = VersionTranslator::new(ProtocolVersion::V1_21_4);
        let tp_frames = vt
            .encode_play_clientbound(&PlayClientbound::EntityTeleport {
                entity_id: EntityId(42),
                x: (-29.5 * 32.0) as i32,
                y: (65.0 * 32.0) as i32,
                z: (-66.5 * 32.0) as i32,
                yaw: 0,
                pitch: 0,
                on_ground: true,
            })
            .unwrap();
        assert_eq!(tp_frames.len(), 1);
        let (wire_id, wire_payload) = &tp_frames[0];
        assert_eq!(*wire_id, 0x20, "1.21.4 EntityTeleport must emit EntityPositionSync (0x20)");
        let decoded =
            decode_play_clientbound(ProtocolVersion::V1_21_4, *wire_id, wire_payload).unwrap();
        assert_eq!(decoded.raw_packet_id, 0x20);
        assert_eq!(decoded.entity_wire_pos, Some((-29.5, 65.0, -66.5)));

        let rel_frames = vt
            .encode_play_clientbound(&PlayClientbound::EntityRelativeMove {
                entity_id: EntityId(42),
                delta_x: 4,
                delta_y: -2,
                delta_z: 8,
                on_ground: false,
            })
            .unwrap();
        assert_eq!(rel_frames.len(), 1);
        let (rel_id, rel_payload) = &rel_frames[0];
        assert_eq!(*rel_id, 0x2F);
        let rel_dec =
            decode_play_clientbound(ProtocolVersion::V1_21_4, *rel_id, rel_payload).unwrap();
        assert_eq!(rel_dec.raw_packet_id, 0x2F);
        assert_eq!(rel_dec.entity_wire_delta_4096, Some((512, -256, 1024)));
    }

    #[test]
    fn effect_and_splash_potion_wire_decode_across_1_8_9_1_21_4_and_26_4_1() {
        let loc = BlockPos::new(12, 65, -8);
        let splash_effect = PlayClientbound::Effect {
            effect_id: 2002,
            location: loc,
            data: 16421,
            disable_relative_volume: false,
        };

        // 1.8.9 keeps 2002 + legacy potion damage 16421
        {
            let mut vt = VersionTranslator::new(ProtocolVersion::V1_8_9);
            let frames = vt.encode_play_clientbound(&splash_effect).unwrap();
            assert_eq!(frames.len(), 1);
            let dec =
                decode_play_clientbound(ProtocolVersion::V1_8_9, frames[0].0, &frames[0].1)
                    .unwrap();
            assert_eq!(dec.packet, splash_effect);
        }

        // 1.21.4 and 26.4.1 translate instant splash heal to 2007 + RGB 0xF82423
        for ver in [ProtocolVersion::V1_21_4, ProtocolVersion::V26_4_1] {
            let mut vt = VersionTranslator::new(ver);
            let frames = vt.encode_play_clientbound(&splash_effect).unwrap();
            assert_eq!(frames.len(), 1);
            let dec = decode_play_clientbound(ver, frames[0].0, &frames[0].1).unwrap();
            assert_eq!(
                dec.packet,
                PlayClientbound::Effect {
                    effect_id: 2007,
                    location: loc,
                    data: 0xF82423,
                    disable_relative_volume: false,
                }
            );

            // SpawnObject(kind=73, data=16421) emits SpawnObject + synthesized EntityMetadata
            let sp = PlayClientbound::SpawnObject {
                entity_id: EntityId(77),
                kind: 73,
                x: 32,
                y: 2080,
                z: -32,
                pitch: 0,
                yaw: 0,
                data: 16421,
                velocity: Some((0, -2000, 0)),
            };
            let sp_frames = vt.encode_play_clientbound(&sp).unwrap();
            assert_eq!(
                sp_frames.len(),
                2,
                "{ver} splash potion SpawnObject must also emit synthesized EntityMetadata"
            );
            let dec_sp = decode_play_clientbound(ver, sp_frames[0].0, &sp_frames[0].1).unwrap();
            assert_eq!(
                dec_sp.spawned_player_entity_type,
                Some(generated::object_type_to_wire(ver.protocol, 73))
            );
            let dec_meta = decode_play_clientbound(ver, sp_frames[1].0, &sp_frames[1].1).unwrap();
            assert!(matches!(
                dec_meta.packet,
                PlayClientbound::EntityMetadata {
                    entity_id: EntityId(77),
                    ..
                }
            ));
        }
    }

    #[test]
    fn enchanting_table_open_window_property_and_enchant_item_codec_round_trip() {
        let versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4_1,
        ];
        for ver in versions {
            let mut vt = VersionTranslator::new(ver);

            // 1. OpenWindow("minecraft:enchanting_table") decodes cleanly on all versions
            let open_pkt = PlayClientbound::OpenWindow {
                window_id: 53,
                window_type: "minecraft:enchanting_table".to_string(),
                window_title: ChatComponent::text("Enchant"),
                slot_count: 0,
                entity_id: None,
            };
            let open_frames = vt.encode_play_clientbound(&open_pkt).unwrap();
            assert_eq!(open_frames.len(), 1);
            let dec_open =
                decode_play_clientbound(ver, open_frames[0].0, &open_frames[0].1).unwrap();
            match dec_open.packet {
                PlayClientbound::OpenWindow {
                    window_id,
                    window_type,
                    slot_count,
                    ..
                } => {
                    assert_eq!(window_id, 53, "window_id mismatch on {ver}");
                    assert_eq!(
                        window_type, "minecraft:enchanting_table",
                        "window_type mismatch on {ver}"
                    );
                    if ver.protocol >= 477 {
                        assert_eq!(slot_count, 2, "enchantment slot_count on {ver}");
                    }
                }
                other => panic!("expected OpenWindow on {ver}, got {other:?}"),
            }

            // 2. WindowProperty cost (property 0) & bit-packed clue (property 4 -> split 4 & 7 on >= 107)
            let cost_frames = vt
                .encode_play_clientbound(&PlayClientbound::WindowProperty {
                    window_id: 53,
                    property: 0,
                    value: 6,
                })
                .unwrap();
            assert_eq!(cost_frames.len(), 1);
            let dec_cost =
                decode_play_clientbound(ver, cost_frames[0].0, &cost_frames[0].1).unwrap();
            assert_eq!(
                dec_cost.packet,
                PlayClientbound::WindowProperty {
                    window_id: 53,
                    property: 0,
                    value: 6,
                }
            );

            // Sharpness (16) level 2 bit-packed as 16 | (2 << 8)
            let clue_frames = vt
                .encode_play_clientbound(&PlayClientbound::WindowProperty {
                    window_id: 53,
                    property: 4,
                    value: 16 | (2 << 8),
                })
                .unwrap();
            if ver == ProtocolVersion::V1_8_9 {
                assert_eq!(clue_frames.len(), 1);
                let dec =
                    decode_play_clientbound(ver, clue_frames[0].0, &clue_frames[0].1).unwrap();
                assert_eq!(
                    dec.packet,
                    PlayClientbound::WindowProperty {
                        window_id: 53,
                        property: 4,
                        value: 16 | (2 << 8),
                    }
                );
            } else {
                assert_eq!(clue_frames.len(), 2);
                let dec_id =
                    decode_play_clientbound(ver, clue_frames[0].0, &clue_frames[0].1).unwrap();
                let dec_lvl =
                    decode_play_clientbound(ver, clue_frames[1].0, &clue_frames[1].1).unwrap();
                let expected_ench_id = if ver.protocol >= 393 {
                    generated::enchantment_id_for_protocol(ver.protocol, 16).unwrap() as i16
                } else {
                    16
                };
                assert_eq!(
                    dec_id.packet,
                    PlayClientbound::WindowProperty {
                        window_id: 53,
                        property: 4,
                        value: expected_ench_id,
                    }
                );
                assert_eq!(
                    dec_lvl.packet,
                    PlayClientbound::WindowProperty {
                        window_id: 53,
                        property: 7,
                        value: 2,
                    }
                );
            }

            // 3. PlayServerbound::EnchantItem round-trip (including high window_id 130 on >= 768)
            for (wid, btn) in [(53u8, 0i8), (130u8, 2i8)] {
                let (sb_id, sb_payload) = encode_play_serverbound(
                    ver,
                    &PlayServerbound::EnchantItem {
                        window_id: wid,
                        enchantment: btn,
                    },
                    1,
                )
                .unwrap();
                assert_eq!(
                    vt.decode_play_serverbound(sb_id, &sb_payload).unwrap(),
                    Some(PlayServerbound::EnchantItem {
                        window_id: wid,
                        enchantment: btn,
                    }),
                    "EnchantItem({wid}, {btn}) round-trip mismatch on {ver}"
                );
            }
        }
    }

    #[test]
    fn anvil_open_window_and_rename_item_codec_round_trip() {
        let versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4_1,
        ];
        for ver in versions {
            let mut vt = VersionTranslator::new(ver);

            // 1. OpenWindow("minecraft:anvil") decodes cleanly on all versions (`slot_count == 3` on >= 477)
            let open_pkt = PlayClientbound::OpenWindow {
                window_id: 54,
                window_type: "minecraft:anvil".to_string(),
                window_title: ChatComponent::text("Repair & Name"),
                slot_count: 0,
                entity_id: None,
            };
            let open_frames = vt.encode_play_clientbound(&open_pkt).unwrap();
            assert_eq!(open_frames.len(), 1);
            let dec_open =
                decode_play_clientbound(ver, open_frames[0].0, &open_frames[0].1).unwrap();
            match dec_open.packet {
                PlayClientbound::OpenWindow {
                    window_id,
                    window_type,
                    slot_count,
                    ..
                } => {
                    assert_eq!(window_id, 54, "anvil window_id mismatch on {ver}");
                    assert_eq!(
                        window_type, "minecraft:anvil",
                        "anvil window_type mismatch on {ver}"
                    );
                    if ver.protocol >= 477 {
                        assert_eq!(slot_count, 3, "anvil slot_count on {ver}");
                    } else {
                        assert_eq!(slot_count, 0, "legacy anvil slot_count on {ver}");
                    }
                }
                other => panic!("expected OpenWindow on {ver}, got {other:?}"),
            }

            // 2. WindowProperty(54, 0, cost) round-trips cleanly
            let cost_frames = vt
                .encode_play_clientbound(&PlayClientbound::WindowProperty {
                    window_id: 54,
                    property: 0,
                    value: 3,
                })
                .unwrap();
            assert_eq!(cost_frames.len(), 1);
            let dec_cost =
                decode_play_clientbound(ver, cost_frames[0].0, &cost_frames[0].1).unwrap();
            assert_eq!(
                dec_cost.packet,
                PlayClientbound::WindowProperty {
                    window_id: 54,
                    property: 0,
                    value: 3,
                }
            );

            // 3. PlayServerbound::RenameItem round-trips via `"MC|ItemName"` (< 393) and `rename_item` (>= 393)
            let ids = ver.serverbound_ids();
            for sample in ["§cSky Blade", "Reforged Sword", ""] {
                let (sb_id, sb_payload) = encode_play_serverbound(
                    ver,
                    &PlayServerbound::RenameItem {
                        name: sample.to_string(),
                    },
                    1,
                )
                .unwrap();
                if ver.protocol < 393 {
                    assert_eq!(
                        sb_id, ids.plugin_message,
                        "RenameItem must use plugin_message on {ver}"
                    );
                } else {
                    assert_eq!(
                        sb_id, ids.rename_item,
                        "RenameItem must use dedicated rename_item packet on {ver}"
                    );
                }
                assert_eq!(
                    vt.decode_play_serverbound(sb_id, &sb_payload).unwrap(),
                    Some(PlayServerbound::RenameItem {
                        name: sample.to_string(),
                    }),
                    "RenameItem({sample:?}) round-trip mismatch on {ver}"
                );
            }
        }
    }
}
