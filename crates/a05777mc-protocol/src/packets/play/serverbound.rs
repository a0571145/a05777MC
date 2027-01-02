//! Play state serverbound (C->S) packets for Minecraft 1.8.9 (Protocol 47).

use crate::error::ProtocolError;
use crate::packets::{PacketDecode, PacketEncode};
use crate::state::ConnectionState;
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::{BlockPos, Direction, EntityId, PlayerAbilities, Slot};
use uuid::Uuid;

/// Action inside `0x02 UseEntity`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum UseEntityAction {
    /// `0` — Right-click interact.
    Interact,
    /// `1` — Left-click attack.
    Attack,
    /// `2` — Right-click interact at specific hit vector.
    InteractAt {
        target_x: f32,
        target_y: f32,
        target_z: f32,
    },
}

/// Action kind inside `0x0B EntityAction`.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum EntityActionKind {
    StartSneaking = 0,
    StopSneaking = 1,
    LeaveBed = 2,
    StartSprinting = 3,
    StopSprinting = 4,
    HorseJump = 5,
    OpenInventory = 6,
}

impl EntityActionKind {
    pub const fn from_i32(val: i32) -> Option<Self> {
        match val {
            0 => Some(Self::StartSneaking),
            1 => Some(Self::StopSneaking),
            2 => Some(Self::LeaveBed),
            3 => Some(Self::StartSprinting),
            4 => Some(Self::StopSprinting),
            5 => Some(Self::HorseJump),
            6 => Some(Self::OpenInventory),
            _ => None,
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Action inside `0x16 ClientStatus`.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ClientStatusAction {
    PerformRespawn = 0,
    RequestStats = 1,
    OpenInventoryAchievement = 2,
}

impl ClientStatusAction {
    pub const fn from_i32(val: i32) -> Option<Self> {
        match val {
            0 => Some(Self::PerformRespawn),
            1 => Some(Self::RequestStats),
            2 => Some(Self::OpenInventoryAchievement),
            _ => None,
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Result status inside `0x19 ResourcePackStatus`.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ResourcePackResult {
    SuccessfullyLoaded = 0,
    Declined = 1,
    FailedDownload = 2,
    Accepted = 3,
}

impl ResourcePackResult {
    pub const fn from_i32(val: i32) -> Option<Self> {
        match val {
            0 => Some(Self::SuccessfullyLoaded),
            1 => Some(Self::Declined),
            2 => Some(Self::FailedDownload),
            3 => Some(Self::Accepted),
            _ => None,
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Flags byte inside `0x0C SteerVehicle`.
pub mod steer_flags {
    /// Player is pressing jump (e.g. horse jump).
    pub const JUMP: u8 = 0x01;
    /// Player is sneaking / dismounting from vehicle or entity.
    pub const UNMOUNT: u8 = 0x02;
}

/// Serverbound packets in the `Play` state (Minecraft 1.8.9, Protocol 47).
#[derive(Clone, Debug, PartialEq)]
pub enum PlayServerbound {
    /// `0x00` — Keep-alive response (`VarInt`, NOT `i64` in 1.8.9!).
    KeepAlive { keep_alive_id: i32 },
    /// `0x01` — Player chat message or command string.
    ChatMessage { message: String },
    /// `0x02` — Entity interaction or attack.
    UseEntity {
        target_entity_id: EntityId,
        action: UseEntityAction,
    },
    /// `0x03` — Grounded status tick packet.
    Player { on_ground: bool },
    /// `0x04` — Client position update.
    PlayerPosition {
        x: f64,
        feet_y: f64,
        z: f64,
        on_ground: bool,
    },
    /// `0x05` — Client look rotation update.
    PlayerLook {
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
    /// `0x06` — Client combined position & look update.
    PlayerPositionAndLook {
        x: f64,
        feet_y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
    /// `0x07` — Block digging / drop item / shoot bow action.
    PlayerDigging {
        status: u8,
        location: BlockPos,
        face: u8,
    },
    /// `0x08` — Block placement or item use.
    PlayerBlockPlacement {
        location: BlockPos,
        face: i8,
        held_item: Slot,
        cursor_x: u8,
        cursor_y: u8,
        cursor_z: u8,
    },
    /// `0x09` — Client changed selected hotbar slot (`0..=8`).
    HeldItemChange { slot: i16 },
    /// `0x0A` — Client swung arm (empty payload in 1.8.9).
    Animation,
    /// `0x0B` — Sneak, sprint, bed, or horse action.
    EntityAction {
        entity_id: EntityId,
        action: EntityActionKind,
        action_parameter: i32,
    },
    /// `0x0C` — Vehicle steering and dismount input.
    SteerVehicle {
        sideways: f32,
        forward: f32,
        flags: u8,
    },
    /// `0x0D` — Client closed an inventory window.
    CloseWindow { window_id: u8 },
    /// `0x0E` — Client clicked an inventory slot.
    ClickWindow {
        window_id: u8,
        slot: i16,
        button: i8,
        action_number: i16,
        mode: i8,
        clicked_item: Slot,
    },
    /// `0x0F` (`< 755` `ConfirmTransaction`) / `Pong` (`1.17+` / `>= 755`) — Grim-style transaction pong.
    ///
    /// `accepted` preserves the wire `accepted` bool on `< 755` (`ConfirmTransaction`), and is
    /// always `true` on `>= 755` (`Pong`).
    TransactionPong { id: i32, accepted: bool },
    /// `0x10` — Creative inventory slot assignment.
    CreativeInventoryAction { slot: i16, clicked_item: Slot },
    /// `0x11` — Client clicked a container button (e.g. enchanting table slot `0..=2`).
    EnchantItem { window_id: u8, enchantment: i8 },
    /// `0x13` — Client abilities update (e.g. toggling flight).
    PlayerAbilities(PlayerAbilities),
    /// `0x14` — Tab-completion request.
    TabComplete {
        text: String,
        looked_at_block: Option<BlockPos>,
    },
    /// `0x15` — Client locale, view distance, chat, and skin settings.
    ClientSettings {
        locale: String,
        view_distance: i8,
        chat_mode: i8,
        chat_colors: bool,
        displayed_skin_parts: u8,
    },
    /// `0x16` — Respawn or stats request.
    ClientStatus { action: ClientStatusAction },
    /// `0x17` — Custom plugin messaging channel (`data` is remaining packet bytes).
    PluginMessage { channel: String, data: Vec<u8> },
    /// `0x18` — Spectator teleport-to-player request.
    Spectate { target_player: Uuid },
    /// `0x19` — Server resource pack download/load status.
    ResourcePackStatus {
        hash: String,
        result: ResourcePackResult,
    },
    /// `1.21.2+` (`>= 768`) — Client tick boundary signal (empty payload; modern-only, no 1.8.9 wire ID).
    ClientTickEnd,
    /// Anvil item rename input (`1.8.9–1.12.2` via `0x17 PluginMessage` channel `"MC|ItemName"`;
    /// `1.13+` via dedicated `RenameItem` packet).
    RenameItem { name: String },
}

impl PlayServerbound {
    /// Returns the [`Direction`] corresponding to `face` for `PlayerDigging` or `PlayerBlockPlacement`, if any.
    pub fn block_face_direction(&self) -> Option<Direction> {
        match self {
            Self::PlayerDigging { face, .. } => Direction::from_u8(*face),
            Self::PlayerBlockPlacement { face, .. } => u8::try_from(*face).ok().and_then(Direction::from_u8),
            _ => None,
        }
    }
}

impl PacketEncode for PlayServerbound {
    fn packet_id(&self) -> i32 {
        match self {
            Self::KeepAlive { .. } => 0x00,
            Self::ChatMessage { .. } => 0x01,
            Self::UseEntity { .. } => 0x02,
            Self::Player { .. } => 0x03,
            Self::PlayerPosition { .. } => 0x04,
            Self::PlayerLook { .. } => 0x05,
            Self::PlayerPositionAndLook { .. } => 0x06,
            Self::PlayerDigging { .. } => 0x07,
            Self::PlayerBlockPlacement { .. } => 0x08,
            Self::HeldItemChange { .. } => 0x09,
            Self::Animation => 0x0A,
            Self::EntityAction { .. } => 0x0B,
            Self::SteerVehicle { .. } => 0x0C,
            Self::CloseWindow { .. } => 0x0D,
            Self::ClickWindow { .. } => 0x0E,
            Self::TransactionPong { .. } => 0x0F,
            Self::CreativeInventoryAction { .. } => 0x10,
            Self::EnchantItem { .. } => 0x11,
            Self::PlayerAbilities(_) => 0x13,
            Self::TabComplete { .. } => 0x14,
            Self::ClientSettings { .. } => 0x15,
            Self::ClientStatus { .. } => 0x16,
            Self::PluginMessage { .. } => 0x17,
            Self::Spectate { .. } => 0x18,
            Self::ResourcePackStatus { .. } => 0x19,
            // Modern-only variant; translated via `ServerboundPacketIds` on `1.21.2+` (`>= 768`).
            Self::ClientTickEnd => 0x00,
            // On 1.8.9 wire, anvil renames travel over `0x17 PluginMessage` channel `"MC|ItemName"`.
            Self::RenameItem { .. } => 0x17,
        }
    }

    fn encode(&self, writer: &mut PacketWriter) {
        match self {
            Self::KeepAlive { keep_alive_id } => writer.write_varint(*keep_alive_id),
            Self::ChatMessage { message } => writer.write_string(message),
            Self::UseEntity {
                target_entity_id,
                action,
            } => {
                writer.write_varint(target_entity_id.0);
                match action {
                    UseEntityAction::Interact => writer.write_varint(0),
                    UseEntityAction::Attack => writer.write_varint(1),
                    UseEntityAction::InteractAt {
                        target_x,
                        target_y,
                        target_z,
                    } => {
                        writer.write_varint(2);
                        writer.write_f32(*target_x);
                        writer.write_f32(*target_y);
                        writer.write_f32(*target_z);
                    }
                }
            }
            Self::Player { on_ground } => writer.write_bool(*on_ground),
            Self::PlayerPosition {
                x,
                feet_y,
                z,
                on_ground,
            } => {
                writer.write_f64(*x);
                writer.write_f64(*feet_y);
                writer.write_f64(*z);
                writer.write_bool(*on_ground);
            }
            Self::PlayerLook {
                yaw,
                pitch,
                on_ground,
            } => {
                writer.write_f32(*yaw);
                writer.write_f32(*pitch);
                writer.write_bool(*on_ground);
            }
            Self::PlayerPositionAndLook {
                x,
                feet_y,
                z,
                yaw,
                pitch,
                on_ground,
            } => {
                writer.write_f64(*x);
                writer.write_f64(*feet_y);
                writer.write_f64(*z);
                writer.write_f32(*yaw);
                writer.write_f32(*pitch);
                writer.write_bool(*on_ground);
            }
            Self::PlayerDigging {
                status,
                location,
                face,
            } => {
                writer.write_u8(*status);
                writer.write_position(*location);
                writer.write_u8(*face);
            }
            Self::PlayerBlockPlacement {
                location,
                face,
                held_item,
                cursor_x,
                cursor_y,
                cursor_z,
            } => {
                writer.write_position(*location);
                writer.write_i8(*face);
                writer.write_slot(held_item);
                writer.write_u8(*cursor_x);
                writer.write_u8(*cursor_y);
                writer.write_u8(*cursor_z);
            }
            Self::HeldItemChange { slot } => writer.write_i16(*slot),
            Self::Animation => {}
            Self::EntityAction {
                entity_id,
                action,
                action_parameter,
            } => {
                writer.write_varint(entity_id.0);
                writer.write_varint(action.as_i32());
                writer.write_varint(*action_parameter);
            }
            Self::SteerVehicle {
                sideways,
                forward,
                flags,
            } => {
                writer.write_f32(*sideways);
                writer.write_f32(*forward);
                writer.write_u8(*flags);
            }
            Self::CloseWindow { window_id } => writer.write_u8(*window_id),
            Self::ClickWindow {
                window_id,
                slot,
                button,
                action_number,
                mode,
                clicked_item,
            } => {
                writer.write_u8(*window_id);
                writer.write_i16(*slot);
                writer.write_i8(*button);
                writer.write_i16(*action_number);
                writer.write_i8(*mode);
                writer.write_slot(clicked_item);
            }
            Self::TransactionPong { id, accepted } => {
                writer.write_i8(0);
                writer.write_i16(*id as i16);
                writer.write_bool(*accepted);
            }
            Self::CreativeInventoryAction { slot, clicked_item } => {
                writer.write_i16(*slot);
                writer.write_slot(clicked_item);
            }
            Self::EnchantItem {
                window_id,
                enchantment,
            } => {
                writer.write_i8(*window_id as i8);
                writer.write_i8(*enchantment);
            }
            Self::PlayerAbilities(abilities) => {
                writer.write_u8(abilities.flags_byte());
                writer.write_f32(abilities.flying_speed);
                writer.write_f32(abilities.walking_speed);
            }
            Self::TabComplete {
                text,
                looked_at_block,
            } => {
                writer.write_string(text);
                match looked_at_block {
                    Some(pos) => {
                        writer.write_bool(true);
                        writer.write_position(*pos);
                    }
                    None => writer.write_bool(false),
                }
            }
            Self::ClientSettings {
                locale,
                view_distance,
                chat_mode,
                chat_colors,
                displayed_skin_parts,
            } => {
                writer.write_string(locale);
                writer.write_i8(*view_distance);
                writer.write_i8(*chat_mode);
                writer.write_bool(*chat_colors);
                writer.write_u8(*displayed_skin_parts);
            }
            Self::ClientStatus { action } => writer.write_varint(action.as_i32()),
            Self::PluginMessage { channel, data } => {
                writer.write_string(channel);
                // Protocol 47 invariant: data is remaining bytes without a VarInt length prefix.
                writer.write_bytes(data);
            }
            Self::Spectate { target_player } => writer.write_uuid(target_player),
            Self::ResourcePackStatus { hash, result } => {
                writer.write_string(hash);
                writer.write_varint(result.as_i32());
            }
            Self::ClientTickEnd => {}
            Self::RenameItem { name } => {
                // Vanilla 1.8.9 `GuiRepair.renameItem()` writes channel `"MC|ItemName"` followed
                // by a VarInt-prefixed UTF-8 string (`PacketBuffer.writeString`).
                writer.write_string("MC|ItemName");
                writer.write_string(name);
            }
        }
    }
}

impl PacketDecode for PlayServerbound {
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match packet_id {
            0x00 => Ok(Self::KeepAlive {
                keep_alive_id: reader.read_varint()?,
            }),
            0x01 => Ok(Self::ChatMessage {
                message: reader.read_string_bounded(256)?,
            }),
            0x02 => {
                let target_entity_id = EntityId(reader.read_varint()?);
                let action_id = reader.read_varint()?;
                let action = match action_id {
                    0 => UseEntityAction::Interact,
                    1 => UseEntityAction::Attack,
                    2 => UseEntityAction::InteractAt {
                        target_x: reader.read_f32()?,
                        target_y: reader.read_f32()?,
                        target_z: reader.read_f32()?,
                    },
                    other => {
                        return Err(ProtocolError::InvalidEnumValue {
                            name: "UseEntityAction",
                            value: other as i64,
                        });
                    }
                };
                Ok(Self::UseEntity {
                    target_entity_id,
                    action,
                })
            }
            0x03 => Ok(Self::Player {
                on_ground: reader.read_bool()?,
            }),
            0x04 => Ok(Self::PlayerPosition {
                x: reader.read_f64()?,
                feet_y: reader.read_f64()?,
                z: reader.read_f64()?,
                on_ground: reader.read_bool()?,
            }),
            0x05 => Ok(Self::PlayerLook {
                yaw: reader.read_f32()?,
                pitch: reader.read_f32()?,
                on_ground: reader.read_bool()?,
            }),
            0x06 => Ok(Self::PlayerPositionAndLook {
                x: reader.read_f64()?,
                feet_y: reader.read_f64()?,
                z: reader.read_f64()?,
                yaw: reader.read_f32()?,
                pitch: reader.read_f32()?,
                on_ground: reader.read_bool()?,
            }),
            0x07 => Ok(Self::PlayerDigging {
                status: reader.read_u8()?,
                location: reader.read_position()?,
                face: reader.read_u8()?,
            }),
            0x08 => Ok(Self::PlayerBlockPlacement {
                location: reader.read_position()?,
                face: reader.read_i8()?,
                held_item: reader.read_slot()?,
                cursor_x: reader.read_u8()?,
                cursor_y: reader.read_u8()?,
                cursor_z: reader.read_u8()?,
            }),
            0x09 => Ok(Self::HeldItemChange {
                slot: reader.read_i16()?,
            }),
            0x0A => Ok(Self::Animation),
            0x0B => {
                let entity_id = EntityId(reader.read_varint()?);
                let action_raw = reader.read_varint()?;
                let action = EntityActionKind::from_i32(action_raw).ok_or(
                    ProtocolError::InvalidEnumValue {
                        name: "EntityActionKind",
                        value: action_raw as i64,
                    },
                )?;
                let action_parameter = reader.read_varint()?;
                Ok(Self::EntityAction {
                    entity_id,
                    action,
                    action_parameter,
                })
            }
            0x0C => Ok(Self::SteerVehicle {
                sideways: reader.read_f32()?,
                forward: reader.read_f32()?,
                flags: reader.read_u8()?,
            }),
            0x0D => Ok(Self::CloseWindow {
                window_id: reader.read_u8()?,
            }),
            0x0E => Ok(Self::ClickWindow {
                window_id: reader.read_u8()?,
                slot: reader.read_i16()?,
                button: reader.read_i8()?,
                action_number: reader.read_i16()?,
                mode: reader.read_i8()?,
                clicked_item: reader.read_slot()?,
            }),
            0x0F => {
                let window_id = reader.read_i8()?;
                let action_number = reader.read_i16()?;
                let accepted = reader.read_bool()?;
                if window_id == 0 && action_number < 0 {
                    Ok(Self::TransactionPong {
                        id: i32::from(action_number),
                        accepted,
                    })
                } else {
                    Err(ProtocolError::UnknownPacketId {
                        state: ConnectionState::Play,
                        id: 0x0F,
                    })
                }
            }
            0x10 => Ok(Self::CreativeInventoryAction {
                slot: reader.read_i16()?,
                clicked_item: reader.read_slot()?,
            }),
            0x11 => Ok(Self::EnchantItem {
                window_id: reader.read_i8()? as u8,
                enchantment: reader.read_i8()?,
            }),
            0x13 => {
                let flags = reader.read_u8()?;
                let flying_speed = reader.read_f32()?;
                let walking_speed = reader.read_f32()?;
                Ok(Self::PlayerAbilities(PlayerAbilities::from_flags_byte(
                    flags,
                    flying_speed,
                    walking_speed,
                )))
            }
            0x14 => {
                let text = reader.read_string()?;
                let has_position = reader.read_bool()?;
                let looked_at_block = if has_position {
                    Some(reader.read_position()?)
                } else {
                    None
                };
                Ok(Self::TabComplete {
                    text,
                    looked_at_block,
                })
            }
            0x15 => Ok(Self::ClientSettings {
                locale: reader.read_string_bounded(16)?,
                view_distance: reader.read_i8()?,
                chat_mode: reader.read_i8()?,
                chat_colors: reader.read_bool()?,
                displayed_skin_parts: reader.read_u8()?,
            }),
            0x16 => {
                let raw = reader.read_varint()?;
                let action = ClientStatusAction::from_i32(raw).ok_or(
                    ProtocolError::InvalidEnumValue {
                        name: "ClientStatusAction",
                        value: raw as i64,
                    },
                )?;
                Ok(Self::ClientStatus { action })
            }
            0x17 => {
                let channel = reader.read_string_bounded(256)?;
                if reader.remaining() > 32_767 {
                    return Err(ProtocolError::PacketTooLarge {
                        size: reader.remaining(),
                        max: 32_767,
                    });
                }
                Ok(Self::PluginMessage {
                    channel,
                    data: reader.read_remaining_vec(),
                })
            }
            0x18 => Ok(Self::Spectate {
                target_player: reader.read_uuid()?,
            }),
            0x19 => {
                let hash = reader.read_string_bounded(40)?;
                let raw = reader.read_varint()?;
                let result = ResourcePackResult::from_i32(raw).ok_or(
                    ProtocolError::InvalidEnumValue {
                        name: "ResourcePackResult",
                        value: raw as i64,
                    },
                )?;
                Ok(Self::ResourcePackStatus { hash, result })
            }
            id => Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Play,
                id,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::{offline_uuid, GameMode, ItemStack};

    fn round_trip(pkt: &PlayServerbound) {
        let mut w = PacketWriter::new();
        pkt.encode(&mut w);
        let mut r = PacketReader::new(w.as_slice());
        let decoded = PlayServerbound::decode(pkt.packet_id(), &mut r)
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
    fn play_serverbound_all_variants_round_trip() {
        let item = Some(ItemStack::new(4, 64, 0));
        let packets = vec![
            PlayServerbound::KeepAlive {
                keep_alive_id: 42_000,
            },
            PlayServerbound::ChatMessage {
                message: "/hub lobby".to_string(),
            },
            PlayServerbound::UseEntity {
                target_entity_id: EntityId(99),
                action: UseEntityAction::Interact,
            },
            PlayServerbound::UseEntity {
                target_entity_id: EntityId(99),
                action: UseEntityAction::Attack,
            },
            PlayServerbound::UseEntity {
                target_entity_id: EntityId(99),
                action: UseEntityAction::InteractAt {
                    target_x: 0.25,
                    target_y: 1.5,
                    target_z: -0.5,
                },
            },
            PlayServerbound::Player { on_ground: true },
            PlayServerbound::PlayerPosition {
                x: 1.25,
                feet_y: 64.0,
                z: -3.5,
                on_ground: true,
            },
            PlayServerbound::PlayerLook {
                yaw: 180.0,
                pitch: 45.0,
                on_ground: false,
            },
            PlayServerbound::PlayerPositionAndLook {
                x: -10.5,
                feet_y: 70.0,
                z: 20.25,
                yaw: -90.0,
                pitch: 0.0,
                on_ground: true,
            },
            PlayServerbound::PlayerDigging {
                status: 2,
                location: BlockPos::new(5, 64, -5),
                face: Direction::Up.to_u8(),
            },
            PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(5, 63, -5),
                face: Direction::North.to_u8() as i8,
                held_item: item.clone(),
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            },
            PlayServerbound::HeldItemChange { slot: 5 },
            PlayServerbound::Animation,
            PlayServerbound::EntityAction {
                entity_id: EntityId(1),
                action: EntityActionKind::StartSneaking,
                action_parameter: 0,
            },
            PlayServerbound::SteerVehicle {
                sideways: 0.5,
                forward: -1.0,
                flags: steer_flags::JUMP | steer_flags::UNMOUNT,
            },
            PlayServerbound::CloseWindow { window_id: 1 },
            PlayServerbound::ClickWindow {
                window_id: 0,
                slot: 36,
                button: 0,
                action_number: 1,
                mode: 0,
                clicked_item: item.clone(),
            },
            PlayServerbound::TransactionPong {
                id: -42,
                accepted: true,
            },
            PlayServerbound::CreativeInventoryAction {
                slot: 36,
                clicked_item: item,
            },
            PlayServerbound::EnchantItem {
                window_id: 2,
                enchantment: 1,
            },
            PlayServerbound::PlayerAbilities(PlayerAbilities::from_gamemode(GameMode::Creative)),
            PlayServerbound::TabComplete {
                text: "/gamemode ".to_string(),
                looked_at_block: None,
            },
            PlayServerbound::TabComplete {
                text: "/setblock ".to_string(),
                looked_at_block: Some(BlockPos::new(10, 64, 10)),
            },
            PlayServerbound::ClientSettings {
                locale: "en_US".to_string(),
                view_distance: 8,
                chat_mode: 0,
                chat_colors: true,
                displayed_skin_parts: 0x7F,
            },
            PlayServerbound::ClientStatus {
                action: ClientStatusAction::PerformRespawn,
            },
            PlayServerbound::PluginMessage {
                channel: "BungeeCord".to_string(),
                data: vec![0x00, 0x07, b'C', b'o', b'n', b'n', b'e', b'c', b't'],
            },
            PlayServerbound::Spectate {
                target_player: offline_uuid("Notch"),
            },
            PlayServerbound::ResourcePackStatus {
                hash: "deadbeef".to_string(),
                result: ResourcePackResult::SuccessfullyLoaded,
            },
        ];

        for pkt in &packets {
            round_trip(pkt);
        }

        assert_eq!(packets[9].block_face_direction(), Some(Direction::Up));
        assert_eq!(packets[10].block_face_direction(), Some(Direction::North));
    }

    #[test]
    fn chat_and_plugin_message_enforce_wire_bounds() {
        // ChatMessage > 256 chars rejected
        let mut wc = PacketWriter::new();
        wc.write_string(&"a".repeat(257));
        assert!(matches!(
            PlayServerbound::decode(0x01, &mut PacketReader::new(wc.as_slice())),
            Err(ProtocolError::StringTooLong { len: 257, max: 256 })
        ));
        // ChatMessage == 256 chars accepted
        let mut wc_ok = PacketWriter::new();
        wc_ok.write_string(&"a".repeat(256));
        assert!(PlayServerbound::decode(0x01, &mut PacketReader::new(wc_ok.as_slice())).is_ok());

        // PluginMessage channel > 256 chars rejected
        let mut wp_ch = PacketWriter::new();
        wp_ch.write_string(&"c".repeat(257));
        assert!(matches!(
            PlayServerbound::decode(0x17, &mut PacketReader::new(wp_ch.as_slice())),
            Err(ProtocolError::StringTooLong { len: 257, max: 256 })
        ));

        // PluginMessage data > 32_767 bytes rejected
        let mut wp_data = PacketWriter::new();
        wp_data.write_string("MC|Brand");
        wp_data.write_bytes(&vec![0u8; 32_768]);
        assert!(matches!(
            PlayServerbound::decode(0x17, &mut PacketReader::new(wp_data.as_slice())),
            Err(ProtocolError::PacketTooLarge {
                size: 32_768,
                max: 32_767
            })
        ));
    }

    #[test]
    fn transaction_pong_wire_format_and_inventory_filter() {
        let pong = PlayServerbound::TransactionPong {
            id: -1234,
            accepted: true,
        };
        assert_eq!(pong.packet_id(), 0x0F);
        let [hi, lo] = (-1234i16).to_be_bytes();
        assert_eq!(pong.encode_payload(), vec![0, hi, lo, 1]);

        // Positive action_number or non-zero window_id are inventory acks, not TransactionPong
        assert!(PlayServerbound::decode(0x0F, &mut PacketReader::new(&[0, 0, 1, 1])).is_err());
        assert!(PlayServerbound::decode(0x0F, &mut PacketReader::new(&[2, hi, lo, 1])).is_err());
    }

    #[test]
    fn transaction_pong_unaccepted_round_trip() {
        let pong = PlayServerbound::TransactionPong {
            id: -42,
            accepted: false,
        };
        let [hi, lo] = (-42i16).to_be_bytes();
        assert_eq!(pong.encode_payload(), vec![0, hi, lo, 0]);
        round_trip(&pong);
    }

    #[test]
    fn client_tick_end_is_modern_only_and_preserves_1_8_9_packet_ids() {
        assert_eq!(PlayServerbound::ClientTickEnd.packet_id(), 0x00);
        assert!(PlayServerbound::ClientTickEnd.encode_payload().is_empty());

        // 1.8.9 0x00 still decodes strictly as KeepAlive (never ClientTickEnd).
        let mut w = PacketWriter::new();
        w.write_varint(12345);
        assert_eq!(
            PlayServerbound::decode(0x00, &mut PacketReader::new(w.as_slice())).unwrap(),
            PlayServerbound::KeepAlive {
                keep_alive_id: 12345
            }
        );
    }

    #[test]
    fn rename_item_encodes_as_1_8_9_mc_item_name_plugin_message() {
        let pkt = PlayServerbound::RenameItem {
            name: "Excalibur".to_string(),
        };
        assert_eq!(pkt.packet_id(), 0x17);
        let payload = pkt.encode_payload();

        // Raw 1.8.9 PacketDecode preserves 0x17 as PluginMessage; VersionTranslator lifts it to RenameItem.
        let decoded =
            PlayServerbound::decode(0x17, &mut PacketReader::new(&payload)).unwrap();
        let mut expected_data = PacketWriter::new();
        expected_data.write_string("Excalibur");
        assert_eq!(
            decoded,
            PlayServerbound::PluginMessage {
                channel: "MC|ItemName".to_string(),
                data: expected_data.into_inner(),
            }
        );
    }
}
