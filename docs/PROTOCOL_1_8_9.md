# Minecraft 1.8.9 (Protocol 47) Wire Protocol Reference

**English** | [简体中文](zh-CN/PROTOCOL_1_8_9.md)

This reference documents the **Minecraft 1.8.9 (Protocol 47)** wire formats implemented across `a05777mc-types`, `a05777mc-protocol`, `a05777mc-nbt`, and `a05777mc-world`. Both native 1.8.9 packet handling and `VersionTranslator` target these definitions.

Protocol 47 carries a handful of well-known quirks: `JoinGame` sends dimension as `i8` while `Respawn` uses `i32`, `KeepAlive` uses a `VarInt` rather than `i64`, `LoginSuccess` encodes UUIDs as 36-character hyphenated strings, and `EntityMetadata`'s `0x7F` terminator collides with `(type = 3, index = 31)`. Each one is flagged in the sections below.

> Source files:
> - Base types and bit-packing: [position.rs](../crates/a05777mc-types/src/position.rs), [game.rs](../crates/a05777mc-types/src/game.rs), [item.rs](../crates/a05777mc-types/src/item.rs)
> - Framing, compression, and encryption: [frame.rs](../crates/a05777mc-protocol/src/frame.rs)
> - Primitives and Slot NBT: [varint.rs](../crates/a05777mc-protocol/src/varint.rs)
> - Entity metadata: [metadata.rs](../crates/a05777mc-protocol/src/metadata.rs)
> - Packet definitions: [packets/mod.rs](../crates/a05777mc-protocol/src/packets/mod.rs)
> - Chunk serialization: [chunk.rs](../crates/a05777mc-world/src/chunk.rs)

## 1. Connection State Machine (`ConnectionState`)

A Protocol 47 TCP connection transitions through four states defined by `a05777mc_protocol::ConnectionState`:

| Enum Variant | Value | Purpose |
| :--- | :---: | :--- |
| `ConnectionState::Handshaking` | `0` | Initial state. Client sends `0x00 Handshake` with `next_state = 1` (`Status`) or `2` (`Login`). |
| `ConnectionState::Status` | `1` | Server List Ping for MOTD, player counts, and latency checks. |
| `ConnectionState::Login` | `2` | Authentication, optional `0x03 SetCompression`, optional `0x01 EncryptionRequest`/`EncryptionResponse`, ending with `0x02 LoginSuccess`. |
| `ConnectionState::Play` | `3` | Main gameplay loop carrying chunks, entities, movement, chat, blocks, inventories, and plugin messages. |

```mermaid
stateDiagram-v2
    [*] --> Handshaking
    Handshaking --> Status: "0x00 Handshake (next_state = 1)"
    Handshaking --> Login: "0x00 Handshake (next_state = 2)"
    Status --> [*]: "0x01 Ping -> 0x01 Pong then close"
    Login --> Play: "0x02 LoginSuccess"
    Login --> [*]: "0x00 Disconnect"
    Play --> [*]: "0x40 Disconnect or socket close"
```

## 2. Primitive Wire Encodings

### 2.1 `VarInt`, `VarLong`, `String`, and `Uuid`

`VarInt` and `VarLong` use little-endian LEB128 encoding: the low 7 bits hold payload and bit `0x80` marks continuation. Shifting operates on unsigned two's-complement bit patterns, so negative numbers always take the maximum byte length.

- `VarInt` (`i32`): 1 to 5 bytes (`varint_len`); exceeding 5 bytes returns `ProtocolError::VarIntTooBig`. Examples: `0` → `[0x00]`, `127` → `[0x7F]`, `128` → `[0x80, 0x01]`, `25565` → `[0xDD, 0xC7, 0x01]`, `-1` → `[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]`.
- `VarLong` (`i64`): 1 to 10 bytes (`varlong_len`); exceeding 10 bytes returns `ProtocolError::VarLongTooBig`.
- `String`: `VarInt` byte length followed by UTF-8 bytes. `PacketReader::read_string` enforces `DEFAULT_MAX_STRING_LEN` (`32_767` UTF-16 code units, capped at `max_chars * 4` bytes).
- `Uuid`: 16 big-endian bytes everywhere except `LoginClientbound::LoginSuccess`, which sends a 36-character hyphenated UTF-8 string in 1.8.9.

### 2.2 1.8.9 `Position` (64-Bit Packed Coordinates)

Protocol 47 packs `BlockPos` into a big-endian `i64` in `X | Y | Z` order. Note that `1.14+` swaps `Y` and `Z`.

```text
 63                  38 37        26 25                   0
+----------------------+------------+----------------------+
|     X (26 bits)      | Y (12 bits)|      Z (26 bits)     |
|  signed: -33554432   | -2048..2047|  signed: -33554432   |
|       .. 33554431    |            |       .. 33554431    |
+----------------------+------------+----------------------+
```

Implemented in `BlockPos::to_packed_i64` and `BlockPos::from_packed_i64`:

```rust
// Encode
((self.x as i64 & 0x3FFFFFF) << 38)
    | ((self.y as i64 & 0xFFF) << 26)
    | (self.z as i64 & 0x3FFFFFF)

// Decode (arithmetic right shifts handle sign extension)
let x = (val >> 38) as i32;
let y = ((val << 26) >> 52) as i32;
let z = ((val << 38) >> 38) as i32;
```

### 2.3 Fixed-Point Coordinates and Byte Angles

Entity spawns and relative moves in 1.8.9 encode positions as fixed-point integers and angles as signed bytes:

- `Location::fixed_point_xyz`: `floor(coord * 32.0) as i32`, giving `1/32`-block resolution.
- `Location::yaw_byte` / `pitch_byte`: `((angle * 256.0 / 360.0).floor().rem_euclid(256.0) as u8) as i8`, where 1 step is `1/256` of a full turn.

### 2.4 `Slot` and Embedded Binary NBT

`PacketReader::read_slot` and `PacketWriter::write_slot` serialize `Slot` (`Option<ItemStack>`) as:

1. `item_id: i16` (big-endian). Any value `< 0` (conventionally `-1`, `[0xFF, 0xFF]`) denotes an empty slot and stops immediately.
2. `count: i8` — stack size.
3. `damage: i16` (big-endian) — durability or item subtype.
4. Optional NBT payload: a leading `0x00` (`TAG_End`) means no NBT; `0x0A` begins a named `TAG_Compound` (2-byte big-endian name length, name bytes, compound body, capped at `MAX_NBT_DEPTH = 512`). Raw `nbt_bytes` stay intact for forwarding and persistence.

### 2.5 `EntityMetadata` (`DataWatcher`, `0x7F` Terminator)

`EntityMetadata` ([metadata.rs](../crates/a05777mc-protocol/src/metadata.rs)) is a flat stream of `(header, value)` entries ending with **`METADATA_TERMINATOR = 0x7F`**. Each `header: u8` packs `((type_id & 0x07) << 5) | (index & 0x1F)` — high 3 bits for `type_id` (`0..=7`), low 5 bits for `index` (`0..=31`). Because `(type_id == 3, index == 31)` produces `0x7F`, the decoder stops there and the encoder skips that combination rather than corrupting the stream.

| `type_id` | `MetadataValue` Variant | Wire Format |
| :---: | :--- | :--- |
| `0` | `Byte(i8)` | 1-byte signed integer |
| `1` | `Short(i16)` | 2-byte big-endian signed integer |
| `2` | `Int(i32)` | 4-byte big-endian signed integer |
| `3` | `Float(f32)` | 4-byte big-endian IEEE 754 float |
| `4` | `String(String)` | `VarInt` length + UTF-8 bytes |
| `5` | `Slot(Slot)` | `Slot` format (Section 2.4) |
| `6` | `Vector3i(i32, i32, i32)` | Three 4-byte big-endian `i32` values |
| `7` | `Rotation(f32, f32, f32)` | Three 4-byte big-endian `f32` values (`pitch, yaw, roll`) |

Common indices: index `0` (`Byte`) holds `entity_flags` (`ON_FIRE = 0x01`, `CROUCHED = 0x02`, `SPRINTING = 0x08`, `EATING_DRINKING_BLOCKING = 0x10`, `INVISIBLE = 0x20`), index `6` (`Float`) is living entity health, and index `10` (`Byte`) is the visible player skin mask (`0x7F` = all layers shown).

## 3. Non-Interleaved 1.8.9 Chunk Layout

Unlike `1.9+` section-by-section paletted chunks, Protocol 47 `0x21 ChunkData` and `0x26 MapChunkBulk` group each array across all `N` non-empty `16×16×16` sections present in `primary_bit_mask`. Implemented in `Chunk::encode_1_8_9_chunk_data` ([chunk.rs](../crates/a05777mc-world/src/chunk.rs)):

```text
+------------------------------------------------------------------+
| 1. Block states for all N non-empty sections (N x 8192 bytes)    |
|    2-byte little-endian u16: (block_id << 4) | (metadata & 0x0F) |
|    Section index: (y << 8) | (z << 4) | x                        |
+------------------------------------------------------------------+
| 2. BlockLight for all N sections (N x 2048 bytes)                |
|    4-bit NibbleArray: even index = low nibble, odd = high nibble |
+------------------------------------------------------------------+
| 3. [Optional, sky_light = true] SkyLight (N x 2048 bytes)        |
|    Sent for Overworld (true); omitted for Nether/End (false)     |
+------------------------------------------------------------------+
| 4. [Optional, ground_up_continuous = true] Biomes (256 bytes)    |
|    Index: z * 16 + x (default 1 = Plains)                        |
+------------------------------------------------------------------+
```

1.8.9 has no dedicated `UnloadChunk` packet. Sending `PlayClientbound::ChunkData` with `ground_up_continuous = true`, `primary_bit_mask = 0`, and an empty `data` buffer (`Chunk::encode_1_8_9_unload`) tells the client to unload the chunk. Each `BlockState(u16)` packs a 12-bit block ID above 4-bit metadata: `(id << 4) | (meta & 0x0F)`.

## 4. Packet Framing, Zlib Compression, and AES-128/CFB8

Framing lives in `PacketCodec` and `MinecraftStream` ([frame.rs](../crates/a05777mc-protocol/src/frame.rs)), enforcing `MAX_PACKET_SIZE = 2 * 1024 * 1024` (2 MiB).

### 4.1 Uncompressed Frame (Initial State)

```text
+--------------------+--------------------+--------------------+
| Length (VarInt)    | Packet ID (VarInt) | Payload (Bytes)    |
| = len(ID)+len(Data)|                    |                    |
+--------------------+--------------------+--------------------+
```

### 4.2 Threshold Zlib Frame (After `0x03 SetCompression`)

Once the server sends `LoginClientbound::SetCompression { threshold }` with `threshold >= 0`, every subsequent packet in both directions uses the compressed layout:

```text
+--------------------+--------------------+----------------------------------+
| Packet Length      | Data Length        | Payload                          |
| (VarInt)           | (VarInt)           |                                  |
|                    | = 0 (uncompressed) | If Data Length == 0:             |
|                    | or raw total len   |   [Packet ID (VarInt) + Data]    |
|                    | (>= threshold)     | If Data Length > 0:              |
|                    |                    |   Zlib(Packet ID + Data)         |
+--------------------+--------------------+----------------------------------+
```

Let `raw_len = varint_len(packet_id) + payload.len()`. When `raw_len >= threshold`, the encoder compresses the body and sets `Data Length = raw_len`; otherwise it sets `Data Length = 0` and writes raw `Packet ID + Payload`.

To prevent zip bombs, `PacketCodec::try_decode_frame` rejects declared `Data Length > max_packet_size` upfront and bounds decompression with `ZlibDecoder::take((max_packet_size + 1) as u64)`. Exceeding the cap returns `ProtocolError::DecompressedTooLarge`; a mismatch between declared and actual inflated length returns `ProtocolError::InvalidFrame`.

### 4.3 AES-128/CFB8 Encryption and Mojang Session Auth

When `online_mode = true` and BungeeCord forwarding is off, `Login` runs the standard encryption handshake:

1. Server sends `0x01 EncryptionRequest` with empty `server_id` (`""`), DER-encoded RSA-1024 `public_key`, and a random 4-byte `verify_token`.
2. Client generates a 16-byte `shared_secret`, RSA-encrypts (PKCS#1 v1.5) both `shared_secret` and `verify_token`, and returns `0x01 EncryptionResponse`.
3. Server decrypts both with its private key, checks `verify_token`, and computes Mojang's signed hexadecimal SHA-1 hash over `server_id` + `shared_secret` + `public_key_der`. Treating the 20-byte digest as a signed big-endian integer, negative values take two's complement with a leading `'-'` and stripped leading zeros before querying `MojangSessionVerifier` (`hasJoined`).
4. Right after `EncryptionResponse`, both peers switch the TCP stream to **AES-128/CFB8** using `shared_secret` as both Key and IV (the server calls `MinecraftStream::enable_encryption(&secret)`). Encryption wraps every byte on the wire, including frame lengths and compressed payloads.

> `MinecraftStream::enable_encryption` decrypts any bytes already buffered in `read_buf` in place so packets pipelined right after `EncryptionResponse` do not desync the cipher.

## 5. Complete Packet ID Tables (Protocol 47)

### 5.1 Handshaking

#### Serverbound (C → S, `HandshakingServerbound`)

| Packet ID | Variant | Fields |
| :---: | :--- | :--- |
| `0x00` | `Handshake` | `protocol_version: VarInt`, `server_address: String`, `server_port: u16`, `next_state: NextState (1=Status, 2=Login)` |

### 5.2 Status

#### Serverbound (C → S, `StatusServerbound`)

| Packet ID | Variant | Fields |
| :---: | :--- | :--- |
| `0x00` | `Request` | Empty |
| `0x01` | `Ping` | `payload: i64` |

#### Clientbound (S → C, `StatusClientbound`)

| Packet ID | Variant | Fields |
| :---: | :--- | :--- |
| `0x00` | `Response` | `json_response: String` (`version`, `players`, `description`, `favicon?`) |
| `0x01` | `Pong` | `payload: i64` |

### 5.3 Login

#### Serverbound (C → S, `LoginServerbound`)

| Packet ID | Variant | Fields |
| :---: | :--- | :--- |
| `0x00` | `LoginStart` | `name: String` |
| `0x01` | `EncryptionResponse` | `shared_secret: ByteArray`, `verify_token: ByteArray` |

#### Clientbound (S → C, `LoginClientbound`)

| Packet ID | Variant | Fields |
| :---: | :--- | :--- |
| `0x00` | `Disconnect` | `reason: ChatComponent` (JSON String) |
| `0x01` | `EncryptionRequest` | `server_id: String(<=20)`, `public_key: ByteArray`, `verify_token: ByteArray` |
| `0x02` | `LoginSuccess` | `uuid: String` (36 chars, hyphenated), `username: String` |
| `0x03` | `SetCompression` | `threshold: VarInt` |

### 5.4 Play

#### Serverbound (C → S, `PlayServerbound`)

| Packet ID | Variant | Fields |
| :---: | :--- | :--- |
| `0x00` | `KeepAlive` | `keep_alive_id: VarInt` (`VarInt` in 1.8.9, not `i64`) |
| `0x01` | `ChatMessage` | `message: String` |
| `0x02` | `UseEntity` | `target_entity_id: VarInt`, `action: UseEntityAction` (`0`=Interact, `1`=Attack, `2`=InteractAt `f32, f32, f32`) |
| `0x03` | `Player` | `on_ground: bool` |
| `0x04` | `PlayerPosition` | `x: f64`, `feet_y: f64`, `z: f64`, `on_ground: bool` |
| `0x05` | `PlayerLook` | `yaw: f32`, `pitch: f32`, `on_ground: bool` |
| `0x06` | `PlayerPositionAndLook` | `x: f64`, `feet_y: f64`, `z: f64`, `yaw: f32`, `pitch: f32`, `on_ground: bool` |
| `0x07` | `PlayerDigging` | `status: u8`, `location: Position`, `face: u8` |
| `0x08` | `PlayerBlockPlacement` | `location: BlockPos`, `face: i8`, `held_item: Slot`, `cursor_x/y/z: u8` |
| `0x09` | `HeldItemChange` | `slot: i16` |
| `0x0A` | `Animation` | Empty (no hand field in 1.8.9) |
| `0x0B` | `EntityAction` | `entity_id: VarInt`, `action: EntityActionKind (0..=6)`, `action_parameter: VarInt` |
| `0x0C` | `SteerVehicle` | `sideways: f32`, `forward: f32`, `flags: u8` (`JUMP=0x01`, `UNMOUNT=0x02`) |
| `0x0D` | `CloseWindow` | `window_id: u8` |
| `0x0E` | `ClickWindow` | `window_id: u8`, `slot: i16`, `button: i8`, `action_number: i16`, `mode: i8`, `clicked_item: Slot` |
| `0x10` | `CreativeInventoryAction` | `slot: i16`, `clicked_item: Slot` |
| `0x13` | `PlayerAbilities` | `flags: u8`, `flying_speed: f32`, `walking_speed: f32` |
| `0x14` | `TabComplete` | `text: String`, `has_position: bool`, `[looked_at_block: Position]` |
| `0x15` | `ClientSettings` | `locale: String(<=16)`, `view_distance: i8`, `chat_mode: i8`, `chat_colors: bool`, `displayed_skin_parts: u8` |
| `0x16` | `ClientStatus` | `action: ClientStatusAction` (`0`=PerformRespawn, `1`=RequestStats, `2`=OpenInventoryAchievement) |
| `0x17` | `PluginMessage` | `channel: String`, `data: remaining bytes` (no separate length prefix) |
| `0x18` | `Spectate` | `target_player: Uuid` (16 bytes) |
| `0x19` | `ResourcePackStatus` | `hash: String(<=40)`, `result: ResourcePackResult (0..=3)` |

#### Clientbound (S → C, `PlayClientbound`)

| Packet ID | Variant | Fields |
| :---: | :--- | :--- |
| `0x00` | `KeepAlive` | `keep_alive_id: VarInt` |
| `0x01` | `JoinGame` | `entity_id: i32`, `gamemode\|hardcore(0x08): u8`, `dimension: i8`, `difficulty: u8`, `max_players: u8`, `level_type: String`, `reduced_debug_info: bool` |
| `0x02` | `ChatMessage` | `message: ChatComponent`, `position: u8` (`0`=Chat, `1`=System, `2`=ActionBar) |
| `0x03` | `TimeUpdate` | `world_age: i64`, `time_of_day: i64` |
| `0x04` | `EntityEquipment` | `entity_id: VarInt`, `slot: i16`, `item: Slot` |
| `0x05` | `SpawnPosition` | `location: Position` |
| `0x06` | `UpdateHealth` | `health: f32`, `food: VarInt`, `food_saturation: f32` |
| `0x07` | `Respawn` | `dimension: i32` (`i32` here, unlike `JoinGame`'s `i8`), `difficulty: u8`, `gamemode: u8`, `level_type: String` |
| `0x08` | `PlayerPositionAndLook` | `x/y/z: f64`, `yaw/pitch: f32`, `flags: u8` (`X=0x01, Y=0x02, Z=0x04, Y_ROT=0x08, X_ROT=0x10`; no `teleport_id`) |
| `0x09` | `HeldItemChange` | `slot: i8` |
| `0x0B` | `Animation` | `entity_id: VarInt`, `animation: u8` |
| `0x0C` | `SpawnPlayer` | `entity_id: VarInt`, `player_uuid: Uuid`, `x/y/z: i32` (fixed-point), `yaw/pitch: i8`, `current_item: i16`, `metadata: EntityMetadata` |
| `0x0D` | `CollectItem` | `collected_entity_id: VarInt`, `collector_entity_id: VarInt` (newer versions append `pickup_item_count`) |
| `0x0E` | `SpawnObject` | `entity_id: VarInt`, `kind: i8`, `x/y/z: i32`, `pitch/yaw: i8`, `data: i32`, `[velocity: i16 x 3]` (if `data > 0`) |
| `0x0F` | `SpawnMob` | `entity_id: VarInt`, `mob_type: u8`, `x/y/z: i32`, `yaw/pitch/head_pitch: i8`, `vx/vy/vz: i16`, `metadata: EntityMetadata` |
| `0x12` | `EntityVelocity` | `entity_id: VarInt`, `velocity_x/y/z: i16` (units of `1/8000` block/tick) |
| `0x13` | `DestroyEntities` | `count: VarInt`, `entity_ids: [VarInt]` |
| `0x15` | `EntityRelativeMove` | `entity_id: VarInt`, `delta_x/y/z: i8`, `on_ground: bool` |
| `0x16` | `EntityLook` | `entity_id: VarInt`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x17` | `EntityLookAndRelativeMove` | `entity_id: VarInt`, `delta_x/y/z: i8`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x18` | `EntityTeleport` | `entity_id: VarInt`, `x/y/z: i32`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x19` | `EntityHeadLook` | `entity_id: VarInt`, `head_yaw: i8` |
| `0x1A` | `EntityStatus` | `entity_id: i32`, `status: i8` (e.g. `2`=hurt, `3`=death) |
| `0x1B` | `AttachEntity` | `entity_id: i32`, `vehicle_id: i32` (`-1` detaches), `leash: bool` |
| `0x1C` | `EntityMetadata` | `entity_id: VarInt`, `metadata: EntityMetadata` |
| `0x1D` | `EntityEffect` | `entity_id: VarInt`, `effect_id: i8`, `amplifier: i8`, `duration: VarInt`, `hide_particles: bool` (wire `1 = showParticles`) |
| `0x1E` | `RemoveEntityEffect` | `entity_id: VarInt`, `effect_id: i8` |
| `0x1F` | `SetExperience` | `experience_bar: f32`, `level: VarInt`, `total_experience: VarInt` |
| `0x20` | `EntityProperties` | `entity_id: VarInt`, `count: i32`, `properties: [EntityProperty]` |
| `0x21` | `ChunkData` / `ChunkDataWithBlockEntities` | `chunk_x/z: i32`, `ground_up_continuous: bool`, `primary_bit_mask: u16`, `data: ByteArray` (plus optional block entities) |
| `0x22` | `MultiBlockChange` | `chunk_x/z: i32`, `count: VarInt`, `[horizontal_pos: u8, y: u8, block_state: VarInt]` |
| `0x23` | `BlockChange` | `location: Position`, `block_state: VarInt` |
| `0x24` | `BlockAction` | `location: Position`, `byte1: u8`, `byte2: u8`, `block_type: VarInt` |
| `0x26` | `MapChunkBulk` | `sky_light_sent: bool`, `count: VarInt`, `[chunk_x: i32, chunk_z: i32, mask: u16]`, `[chunk_data_bytes]` |
| `0x27` | `Explosion` | `x/y/z: f32`, `radius: f32`, `records: [(i8, i8, i8)]`, `player_vx/vy/vz: f32` |
| `0x29` | `SoundEffect` | `sound_name: String`, `effect_x/y/z: i32` (`coord * 8`), `volume: f32`, `pitch: u8` |
| `0x2A` | `Particle` | `particle_id: i32`, `long_distance: bool`, `x/y/z: f32`, `offset_x/y/z: f32`, `particle_data: f32`, `count: i32`, `data: [VarInt]` |
| `0x2B` | `ChangeGameState` | `reason: u8`, `value: f32` |
| `0x2D` | `OpenWindow` | `window_id: u8`, `window_type: String`, `window_title: ChatComponent`, `slot_count: u8`, `[entity_id: i32]` |
| `0x2E` | `CloseWindow` | `window_id: u8` |
| `0x2F` | `SetSlot` | `window_id: i8`, `slot: i16`, `item: Slot` |
| `0x30` | `WindowItems` | `window_id: u8`, `count: i16`, `slots: [Slot]` |
| `0x32` | `ConfirmTransaction` | `window_id: i8`, `action_number: i16`, `accepted: bool` |
| `0x33` | `UpdateSign` | `location: Position`, `lines: [ChatComponent; 4]` (emitted as `UpdateBlockEntity` on `>= 1.9.4`) |
| `0x35` | `UpdateBlockEntity` | `location: Position`, `action: u8 (1..=11)`, `nbt: Named NBT` |
| `0x38` | `PlayerListItem` | `action: VarInt (0..=4)`, `count: VarInt`, per-action entries (`AddPlayer`/`UpdateGamemode`/`UpdateLatency`/`UpdateDisplayName`/`RemovePlayer`) |
| `0x39` | `PlayerAbilities` | `flags: u8`, `flying_speed: f32`, `walking_speed: f32` |
| `0x3A` | `TabComplete` | `count: VarInt`, `matches: [String]` |
| `0x3B` | `ScoreboardObjective` | `name: String`, `mode: ScoreboardObjectiveMode`, `[value: String]`, `[kind: String]` |
| `0x3C` | `UpdateScore` | `score_name: String`, `action: UpdateScoreAction`, `objective_name: String`, `[value: VarInt]` |
| `0x3D` | `DisplayScoreboard` | `position: i8` (`0`=List, `1`=Sidebar, `2`=BelowName), `score_name: String` |
| `0x3E` | `Teams` | `team_name: String`, `mode: TeamMode` (`Create`/`Remove`/`UpdateInfo`/`AddPlayers`/`RemovePlayers`) |
| `0x3F` | `PluginMessage` | `channel: String`, `data: remaining bytes` (no separate length prefix) |
| `0x40` | `Disconnect` | `reason: ChatComponent` |
| `0x41` | `ServerDifficulty` | `difficulty: u8` |
| `0x45` | `Title` | `action: VarInt (0..=4)` (`SetTitle`/`SetSubtitle`/`SetTimes`/`Hide`/`Reset`) |
| `0x47` | `PlayerListHeaderAndFooter` | `header: ChatComponent`, `footer: ChatComponent` |

> `PlayClientbound` also defines virtual variants emitted only for modern versions: `BlockChangedAck` (`1.19+`), `SetCenterChunk` (`1.14+`), `ChunkBatchStart` / `ChunkBatchFinished` / `PongResponse` (`1.20.2+`), and `UpdateTags` (`1.13–1.20.1`). The 1.8.9 encoder drops them silently.
