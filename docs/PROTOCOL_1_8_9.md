# Minecraft 1.8.9 (Protocol 47) 线协议规范

因为 RustMC 内部统一以 **Minecraft 1.8.9（Protocol Version 47）** 作为规范数据模型，不管是直接读 1.8.9 客户端的数据包，还是维护 `VersionTranslator` 的跨版本翻译规则，都绕不开 Protocol 47 的二进制细节。本文档把 `rustmc-types`、`rustmc-protocol`、`rustmc-nbt` 与 `rustmc-world` 中实现的线协议约定整理在一处，方便查阅和对照。

Minecraft 1.8.9 的协议里有不少历史遗留的特殊之处——比如 `JoinGame` 里的维度是 `i8` 而 `Respawn` 却是 `i32`、`KeepAlive` 用的是 `VarInt` 而不是后来的 `i64`、`LoginSuccess` 传的是带连字符的 36 字符 UUID 字符串、`EntityMetadata` 的终止字节恰好会和 `(type=3, index=31)` 撞车——下文都会顺带标出。

> 参考实现路径：
> - 基础类型与位打包：[crates/rustmc-types/src/position.rs](../crates/rustmc-types/src/position.rs)、[crates/rustmc-types/src/game.rs](../crates/rustmc-types/src/game.rs)、[crates/rustmc-types/src/item.rs](../crates/rustmc-types/src/item.rs)
> - 帧编解码、压缩与加密：[crates/rustmc-protocol/src/frame.rs](../crates/rustmc-protocol/src/frame.rs)
> - 原始数据类型与 Slot NBT：[crates/rustmc-protocol/src/varint.rs](../crates/rustmc-protocol/src/varint.rs)
> - 实体元数据：[crates/rustmc-protocol/src/metadata.rs](../crates/rustmc-protocol/src/metadata.rs)
> - 数据包定义：[crates/rustmc-protocol/src/packets/](../crates/rustmc-protocol/src/packets/mod.rs)
> - 区块二进制序列化：[crates/rustmc-world/src/chunk.rs](../crates/rustmc-world/src/chunk.rs)

---

## 1. 连接状态机（`ConnectionState`）

Minecraft 1.8.9 的 TCP 连接分为 4 个状态，对应 `rustmc_protocol::ConnectionState`：

| 状态枚举 | 数值 | 说明 |
| --- | --- | --- |
| `ConnectionState::Handshaking` | `0` | 初始状态。客户端发来 `0x00 Handshake`，由 `next_state`（`NextState::Status = 1` 或 `NextState::Login = 2`）决定下一步去向。 |
| `ConnectionState::Status` | `1` | Server List Ping，用于服务器列表的 MOTD 查询与延迟测算。 |
| `ConnectionState::Login` | `2` | 身份验证、开启压缩（`0x03 SetCompression`）与加密（`0x01 EncryptionRequest` / `EncryptionResponse`），最终经 `0x02 LoginSuccess` 进入 `Play`。 |
| `ConnectionState::Play` | `3` | 游戏主循环状态，承载区块、实体、移动、聊天、方块、物品栏和插件消息。 |

```mermaid
stateDiagram-v2
    [*] --> Handshaking
    Handshaking --> Status: "0x00 Handshake (next_state = 1)"
    Handshaking --> Login: "0x00 Handshake (next_state = 2)"
    Status --> [*]: "0x01 Ping -> 0x01 Pong 后断开"
    Login --> Play: "0x02 LoginSuccess"
    Login --> [*]: "0x00 Disconnect"
    Play --> [*]: "0x40 Disconnect 或连接关闭"
```

---

## 2. 基础数据类型编码

### 2.1 `VarInt` 与 `VarLong`

线格式采用小端 LEB128 变长编码：每字节低 7 位存放数据，最高位 `0x80` 作为延续位。注意编码时是按无符号二进制补码移位的，因此负数会直接占满最大字节数：

- **`VarInt`（32 位有符号整数 `i32`）**：最多 **5 字节**（`varint_len` 返回 `1..=5`），超出返回 `ProtocolError::VarIntTooBig`。
  - 示例：`0` -> `[0x00]`，`127` -> `[0x7F]`，`128` -> `[0x80, 0x01]`，`25565` -> `[0xDD, 0xC7, 0x01]`，`-1` -> `[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]`。
- **`VarLong`（64 位有符号整数 `i64`）**：最多 **10 字节**（`varlong_len` 返回 `1..=10`），超出返回 `ProtocolError::VarLongTooBig`。
- **`String`**：`VarInt` 字节长度前缀 + UTF-8 字节流。`PacketReader::read_string()` 默认限制最大字符数为 `DEFAULT_MAX_STRING_LEN`（`32_767` UTF-16 码元，字节上限为 `max_chars * 4`）。
- **`Uuid`**：在常规二进制流中固定为 **16 字节大端序**（`uuid.as_bytes()`）。唯一的例外是 `LoginClientbound::LoginSuccess`，在 1.8.9 中它仍使用 **36 字符带连字符的 UTF-8 字符串**。

### 2.2 1.8.9 `Position`（64 位位打包坐标）

Protocol 47 将 `BlockPos` 压缩成一个大端序 `i64`。注意 `1.14+` 调换了 Y 和 Z 的位段顺序，RustMC 内部遵循 **1.8.9** 的 `X | Y | Z` 布局：

```text
 63                  38 37        26 25                   0
+----------------------+------------+----------------------+
|     X (26 bits)      | Y (12 bits)|      Z (26 bits)     |
|  signed: -33554432   | -2048..2047|  signed: -33554432   |
|       .. 33554431    |            |       .. 33554431    |
+----------------------+------------+----------------------+
```

对应 `BlockPos::to_packed_i64` 与 `BlockPos::from_packed_i64`：

```rust
// 编码
((self.x as i64 & 0x3FFFFFF) << 38)
    | ((self.y as i64 & 0xFFF) << 26)
    | (self.z as i64 & 0x3FFFFFF)

// 解码（利用有符号算术右移完成符号扩展）
let x = (val >> 38) as i32;
let y = ((val << 26) >> 52) as i32;
let z = ((val << 38) >> 38) as i32;
```

### 2.3 固定点坐标与角度字节

在实体生成和相对移动数据包中，1.8.9 不传浮点坐标，而是使用固定点整数与字节角度：
- `Location::fixed_point_xyz()`：`floor(coord * 32.0) as i32`，精度为 `1/32` 格。
- `Location::yaw_byte()` / `pitch_byte()`：`((angle * 256.0 / 360.0).floor().rem_euclid(256.0) as u8) as i8`，每 1 单位代表 `1/256` 圆周。

### 2.4 `Slot` 与内嵌二进制 NBT

`Slot`（即 `Option<ItemStack>`）在 `PacketReader::read_slot` 与 `PacketWriter::write_slot` 中的编码顺序如下：

1. `item_id: i16`（大端序）：若 `item_id < 0`（通常写作 `-1`，即 `[0xFF, 0xFF]`），表示空槽位（`None`），后面不再有任何字段。
2. `count: i8`（1 字节）：堆叠数量。
3. `damage: i16`（大端序）：耐久值或子元数据。
4. **NBT 负载**：
   - 首字节 `0x00`（`TAG_End`）：无附加 NBT（`nbt_bytes: None`）。
   - 首字节 `0x0A`（命名 `TAG_Compound`）：2 字节大端名称长度 + 名称字节 + 复合标签内容（最大递归深度 `MAX_NBT_DEPTH = 512`）。RustMC 会原样保留 `nbt_bytes`，便于转发或落盘。

### 2.5 `EntityMetadata`（`DataWatcher`，`0x7F` 终止符）

`EntityMetadata`（[crates/rustmc-protocol/src/metadata.rs](../crates/rustmc-protocol/src/metadata.rs)）由若干 `(header, value)` 条目串接而成，最后以单字节 **`METADATA_TERMINATOR = 0x7F`** 结束：

- `header: u8` = `((type_id & 0x07) << 5) | (index & 0x1F)`
  - 高 3 位为 `type_id`（`0..=7`）
  - 低 5 位为 `index`（`0..=31`）
  - 注意：`(type_id == 3, index == 31)` 拼出来的 header 正好等于 `0x7F`，和终止符冲突；解码时会被当成列表结束，编码时会直接跳过该条目。

支持的 8 种 `MetadataValue` 类型：

| `type_id` | `MetadataValue` 变体 | 线格式 |
| --- | --- | --- |
| `0` | `Byte(i8)` | 1 字节有符号整数 |
| `1` | `Short(i16)` | 2 字节大端有符号整数 |
| `2` | `Int(i32)` | 4 字节大端有符号整数 |
| `3` | `Float(f32)` | 4 字节大端 IEEE 754 浮点 |
| `4` | `String(String)` | `VarInt` 长度 + UTF-8 字符串 |
| `5` | `Slot(Slot)` | `Slot` 格式（见 2.4 节） |
| `6` | `Vector3i(i32, i32, i32)` | 3 × 4 字节大端 `i32` |
| `7` | `Rotation(f32, f32, f32)` | 3 × 4 字节大端 `f32`（`pitch, yaw, roll`） |

常用索引与标志位（`entity_flags`）：
- 索引 `0`（`Byte`）：实体状态位掩码：`ON_FIRE = 0x01`、`CROUCHED = 0x02`、`SPRINTING = 0x08`、`EATING_DRINKING_BLOCKING = 0x10`、`INVISIBLE = 0x20`。
- 索引 `6`（`Float`）：生物生命值。
- 索引 `10`（`Byte`）：玩家皮肤部件显示掩码（全开为 `0x7F`）。

---

## 3. 1.8.9 非交错（Non-Interleaved）区块二进制布局

Protocol 47 的 `0x21 ChunkData` 与 `0x26 MapChunkBulk` 使用**非交错（Non-Interleaved）**截面排列，和 1.9+ 的 PalettedContainer 截面逐段拼接的格式完全不同。实现见 `Chunk::encode_1_8_9_chunk_data`（[crates/rustmc-world/src/chunk.rs](../crates/rustmc-world/src/chunk.rs)）。

对于 `primary_bit_mask` 中置位（`non_air_count > 0`）的 $N$ 个 `16×16×16` 截面（`SECTION_VOLUME = 4096`），`data` 字段按**全部方块 → 全部方块光 → 全部天空光 → 生物群系**的顺序拼接：

```text
+------------------------------------------------------------------+
| 1. 所有非空截面的方块数据 (N × 8192 bytes)                        |
|    每个方块 2 字节小端 u16: (block_id << 4) | (metadata & 0x0F)   |
|    截面内索引: (y << 8) | (z << 4) | x                             |
+------------------------------------------------------------------+
| 2. 所有非空截面的 BlockLight (N × 2048 bytes)                     |
|    4-bit NibbleArray: 偶数索引占低 4 位，奇数索引占高 4 位          |
+------------------------------------------------------------------+
| 3. [可选, sky_light = true] 所有非空截面的 SkyLight (N × 2048 B)  |
|    主世界发送 (true)，下界/末地通常不发送 (false)                   |
+------------------------------------------------------------------+
| 4. [可选, ground_up_continuous = true] 生物群系数组 (256 bytes)   |
|    索引: z * 16 + x (默认 1 = Plains)                             |
+------------------------------------------------------------------+
```

- **卸载区块**：1.8.9 没有专门的 `UnloadChunk` 包；向客户端发送 `PlayClientbound::ChunkData` 且满足 `ground_up_continuous = true`、`primary_bit_mask = 0`、`data = []`（`Chunk::encode_1_8_9_unload()`）即表示卸载该区块列。
- **方块状态打包**：`BlockState(u16)` 高 12 位是方块 ID、低 4 位是元数据：`BlockState::new(id, meta) => (id << 4) | (meta & 0x0F)`。

---

## 4. 数据包成帧、Zlib 压缩与 AES-128/CFB8 加密

帧处理集中在 `PacketCodec` 与 `MinecraftStream`（[crates/rustmc-protocol/src/frame.rs](../crates/rustmc-protocol/src/frame.rs)）。单包大小上限 `MAX_PACKET_SIZE = 2 * 1024 * 1024`（2 MiB）。

### 4.1 未压缩帧格式（建连初始状态）

```text
+--------------------+--------------------+--------------------+
| Length (VarInt)    | Packet ID (VarInt) | Payload (Bytes)    |
| = len(ID)+len(Data)|                    |                    |
+--------------------+--------------------+--------------------+
```

### 4.2 Zlib 阈值压缩（`0x03 SetCompression` 之后）

服务端在 `Login` 状态发出 `LoginClientbound::SetCompression { threshold }`（`threshold >= 0`）后，**从紧接着的下一个包起**双方切换为压缩帧格式：

```text
+--------------------+--------------------+----------------------------------+
| Packet Length      | Data Length        | Payload                          |
| (VarInt)           | (VarInt)           |                                  |
|                    | = 0 (未压缩) 或     | 若 Data Length == 0:             |
|                    |   未压缩数据总长    |   [Packet ID (VarInt) + Data]    |
|                    |   (>= threshold)   | 若 Data Length > 0:              |
|                    |                    |   Zlib(Packet ID + Data)         |
+--------------------+--------------------+----------------------------------+
```

- **压缩条件**：`raw_len = varint_len(packet_id) + payload.len()`。当 `raw_len >= threshold` 时压缩并把 `Data Length` 设为 `raw_len`；否则置 `Data Length = 0` 直接附加原始 `Packet ID + Payload`。
- **Zip-bomb 防护**：`PacketCodec::try_decode_frame` 会先校验 `Data Length <= max_packet_size`，再用 `ZlibDecoder::take((max_packet_size + 1) as u64)` 限制解压后的实际读取量；超限返回 `ProtocolError::DecompressedTooLarge`，解压长度和声明不符返回 `ProtocolError::InvalidFrame`。

### 4.3 AES-128/CFB8 流加密与 Mojang SHA-1 会话校验

开启 `online_mode = true` 且未启用 BungeeCord 转发时，Login 阶段会进行加密握手：

1. 服务端下发 `0x01 EncryptionRequest`，携带空字符串 `server_id`（`""`）、RSA 公钥 DER 字节（`public_key`）和 4 字节随机 `verify_token`。
2. 客户端生成 16 字节随机 `shared_secret`，用服务端 RSA 公钥（PKCS#1 v1.5）分别加密 `shared_secret` 与 `verify_token` 后回传 `0x01 EncryptionResponse`。
3. 服务端用私钥解密并核对 `verify_token`，然后计算 Mojang 风格的**带符号十六进制 SHA-1 哈希**：
   - 输入顺序：`server_id.as_bytes()` + `shared_secret (16 bytes)` + `public_key_der`。
   - 将 20 字节摘要视作有符号大端整数：若最高位为 1，先求二进制补码并在前面补 `'-'`，再去掉前导 `'0'`，作为 `serverId` 请求 Mojang Session Server（`hasJoined`）。
4. 双方在 `EncryptionResponse` 之后立即调用 `enable_encryption(&secret)` 启用 **AES-128/CFB8** 流加密，其中 **`shared_secret` 同时充当 Key 和 IV**（`Aes128Cfb8Enc::new(secret.into(), secret.into())`）。加密覆盖整个帧，包括长度前缀与压缩数据。

> `MinecraftStream::enable_encryption` 在启用流密码时会顺手把 `read_buf` 中已预读的剩余字节就地解密，避免客户端紧跟着 `EncryptionResponse` 流水线发过来的后续加密包解码错位。

---

## 5. 完整数据包 ID 映射表（Protocol 47）

### 5.1 Handshaking 状态

#### Serverbound（C → S，`HandshakingServerbound`）

| Packet ID | 枚举变体 | 字段 |
| --- | --- | --- |
| `0x00` | `Handshake` | `protocol_version: VarInt`, `server_address: String`, `server_port: u16`, `next_state: NextState (VarInt: 1=Status, 2=Login)` |

---

### 5.2 Status 状态

#### Serverbound（C → S，`StatusServerbound`）

| Packet ID | 枚举变体 | 字段 |
| --- | --- | --- |
| `0x00` | `Request` | 无负载 |
| `0x01` | `Ping` | `payload: i64` |

#### Clientbound（S → C，`StatusClientbound`）

| Packet ID | 枚举变体 | 字段 |
| --- | --- | --- |
| `0x00` | `Response` | `json_response: String`（对应 `StatusResponse` JSON：`version`, `players`, `description`, `favicon?`） |
| `0x01` | `Pong` | `payload: i64` |

---

### 5.3 Login 状态

#### Serverbound（C → S，`LoginServerbound`）

| Packet ID | 枚举变体 | 字段 |
| --- | --- | --- |
| `0x00` | `LoginStart` | `name: String` |
| `0x01` | `EncryptionResponse` | `shared_secret: ByteArray`, `verify_token: ByteArray` |

#### Clientbound（S → C，`LoginClientbound`）

| Packet ID | 枚举变体 | 字段 |
| --- | --- | --- |
| `0x00` | `Disconnect` | `reason: ChatComponent (JSON String)` |
| `0x01` | `EncryptionRequest` | `server_id: String(<=20)`, `public_key: ByteArray`, `verify_token: ByteArray` |
| `0x02` | `LoginSuccess` | `uuid: String(36, hyphenated)`, `username: String` |
| `0x03` | `SetCompression` | `threshold: VarInt` |

---

### 5.4 Play 状态

#### Serverbound（C → S，`PlayServerbound`）

| Packet ID | 枚举变体 | 字段 |
| --- | --- | --- |
| `0x00` | `KeepAlive` | `keep_alive_id: VarInt`（注意：1.8.9 是 `VarInt` 而非 `i64`） |
| `0x01` | `ChatMessage` | `message: String` |
| `0x02` | `UseEntity` | `target_entity_id: VarInt`, `action: UseEntityAction`（`0`=Interact, `1`=Attack, `2`=InteractAt(`f32, f32, f32`)） |
| `0x03` | `Player` | `on_ground: bool` |
| `0x04` | `PlayerPosition` | `x: f64`, `feet_y: f64`, `z: f64`, `on_ground: bool` |
| `0x05` | `PlayerLook` | `yaw: f32`, `pitch: f32`, `on_ground: bool` |
| `0x06` | `PlayerPositionAndLook` | `x: f64`, `feet_y: f64`, `z: f64`, `yaw: f32`, `pitch: f32`, `on_ground: bool` |
| `0x07` | `PlayerDigging` | `status: u8`, `location: BlockPos (Position)`, `face: u8` |
| `0x08` | `PlayerBlockPlacement` | `location: BlockPos`, `face: i8`, `held_item: Slot`, `cursor_x: u8`, `cursor_y: u8`, `cursor_z: u8` |
| `0x09` | `HeldItemChange` | `slot: i16` |
| `0x0A` | `Animation` | 无负载（1.8.9 挥手动画没有手部参数） |
| `0x0B` | `EntityAction` | `entity_id: VarInt`, `action: EntityActionKind (VarInt 0..=6)`, `action_parameter: VarInt` |
| `0x0C` | `SteerVehicle` | `sideways: f32`, `forward: f32`, `flags: u8`（`steer_flags`: `JUMP=0x01`, `UNMOUNT=0x02`） |
| `0x0D` | `CloseWindow` | `window_id: u8` |
| `0x0E` | `ClickWindow` | `window_id: u8`, `slot: i16`, `button: i8`, `action_number: i16`, `mode: i8`, `clicked_item: Slot` |
| `0x10` | `CreativeInventoryAction` | `slot: i16`, `clicked_item: Slot` |
| `0x13` | `PlayerAbilities` | `flags: u8`, `flying_speed: f32`, `walking_speed: f32` |
| `0x14` | `TabComplete` | `text: String`, `has_position: bool`, `[looked_at_block: Position]` |
| `0x15` | `ClientSettings` | `locale: String(<=16)`, `view_distance: i8`, `chat_mode: i8`, `chat_colors: bool`, `displayed_skin_parts: u8` |
| `0x16` | `ClientStatus` | `action: ClientStatusAction (VarInt: 0=PerformRespawn, 1=RequestStats, 2=OpenInventoryAchievement)` |
| `0x17` | `PluginMessage` | `channel: String`, `data: 剩余全部字节`（无独立长度前缀） |
| `0x18` | `Spectate` | `target_player: Uuid (16 bytes)` |
| `0x19` | `ResourcePackStatus` | `hash: String(<=40)`, `result: ResourcePackResult (VarInt 0..=3)` |

#### Clientbound（S → C，`PlayClientbound`）

| Packet ID | 枚举变体 | 字段 |
| --- | --- | --- |
| `0x00` | `KeepAlive` | `keep_alive_id: VarInt` |
| `0x01` | `JoinGame` | `entity_id: i32`, `gamemode\|hardcore(0x08): u8`, `dimension: i8`, `difficulty: u8`, `max_players: u8`, `level_type: String`, `reduced_debug_info: bool` |
| `0x02` | `ChatMessage` | `message: ChatComponent (JSON String)`, `position: ChatPosition (u8: 0=Chat, 1=System, 2=ActionBar)` |
| `0x03` | `TimeUpdate` | `world_age: i64`, `time_of_day: i64` |
| `0x04` | `EntityEquipment` | `entity_id: VarInt`, `slot: i16`, `item: Slot` |
| `0x05` | `SpawnPosition` | `location: BlockPos (Position)` |
| `0x06` | `UpdateHealth` | `health: f32`, `food: VarInt`, `food_saturation: f32` |
| `0x07` | `Respawn` | `dimension: i32`（注意：这里是 `i32`，不是 `JoinGame` 的 `i8`）, `difficulty: u8`, `gamemode: u8`, `level_type: String` |
| `0x08` | `PlayerPositionAndLook` | `x: f64`, `y: f64`, `z: f64`, `yaw: f32`, `pitch: f32`, `flags: u8`（`pos_flags`: `X=0x01, Y=0x02, Z=0x04, Y_ROT=0x08, X_ROT=0x10`；1.8.9 没有 `teleport_id`） |
| `0x09` | `HeldItemChange` | `slot: i8` |
| `0x0B` | `Animation` | `entity_id: VarInt`, `animation: u8` |
| `0x0C` | `SpawnPlayer` | `entity_id: VarInt`, `player_uuid: Uuid`, `x/y/z: i32 (fixed-point)`, `yaw/pitch: i8`, `current_item: i16`, `metadata: EntityMetadata` |
| `0x0D` | `CollectItem` | `collected_entity_id: VarInt`, `collector_entity_id: VarInt`（现代版本额外携带 `pickup_item_count`） |
| `0x0E` | `SpawnObject` | `entity_id: VarInt`, `kind: i8`, `x/y/z: i32 (fixed-point)`, `pitch/yaw: i8`, `data: i32`, `[velocity: (i16, i16, i16)]`（当 `data > 0`） |
| `0x0F` | `SpawnMob` | `entity_id: VarInt`, `mob_type: u8`, `x/y/z: i32 (fixed-point)`, `yaw/pitch/head_pitch: i8`, `vx/vy/vz: i16`, `metadata: EntityMetadata` |
| `0x12` | `EntityVelocity` | `entity_id: VarInt`, `velocity_x/y/z: i16`（单位 `1/8000` block/tick） |
| `0x13` | `DestroyEntities` | `count: VarInt`, `entity_ids: [VarInt]` |
| `0x15` | `EntityRelativeMove` | `entity_id: VarInt`, `delta_x/y/z: i8`, `on_ground: bool` |
| `0x16` | `EntityLook` | `entity_id: VarInt`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x17` | `EntityLookAndRelativeMove` | `entity_id: VarInt`, `delta_x/y/z: i8`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x18` | `EntityTeleport` | `entity_id: VarInt`, `x/y/z: i32 (fixed-point)`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x19` | `EntityHeadLook` | `entity_id: VarInt`, `head_yaw: i8` |
| `0x1A` | `EntityStatus` | `entity_id: i32`, `status: i8`（如 `2`=受击、`3`=死亡） |
| `0x1B` | `AttachEntity` | `entity_id: i32`, `vehicle_id: i32`（`-1` 解除挂载）, `leash: bool` |
| `0x1C` | `EntityMetadata` | `entity_id: VarInt`, `metadata: EntityMetadata` |
| `0x1D` | `EntityEffect` | `entity_id: VarInt`, `effect_id: i8`, `amplifier: i8`, `duration: VarInt`, `hide_particles: bool`（线字节 `1 = showParticles`） |
| `0x1E` | `RemoveEntityEffect` | `entity_id: VarInt`, `effect_id: i8` |
| `0x1F` | `SetExperience` | `experience_bar: f32`, `level: VarInt`, `total_experience: VarInt` |
| `0x20` | `EntityProperties` | `entity_id: VarInt`, `count: i32`, `properties: [EntityProperty]` |
| `0x21` | `ChunkData` / `ChunkDataWithBlockEntities` | `chunk_x: i32`, `chunk_z: i32`, `ground_up_continuous: bool`, `primary_bit_mask: u16`, `data: ByteArray`（`ChunkDataWithBlockEntities` 额外附带方块实体列表） |
| `0x22` | `MultiBlockChange` | `chunk_x: i32`, `chunk_z: i32`, `count: VarInt`, `[horizontal_pos: u8, y: u8, block_state: VarInt]` |
| `0x23` | `BlockChange` | `location: BlockPos (Position)`, `block_state: VarInt` |
| `0x24` | `BlockAction` | `location: BlockPos (Position)`, `byte1: u8`, `byte2: u8`, `block_type: VarInt` |
| `0x26` | `MapChunkBulk` | `sky_light_sent: bool`, `count: VarInt`, `[chunk_x: i32, chunk_z: i32, mask: u16]`, `[chunk_data_bytes]` |
| `0x27` | `Explosion` | `x/y/z: f32`, `radius: f32`, `records: [(i8, i8, i8)]`, `player_vx/vy/vz: f32` |
| `0x29` | `SoundEffect` | `sound_name: String`, `effect_x/y/z: i32 (coord * 8)`, `volume: f32`, `pitch: u8` |
| `0x2A` | `Particle` | `particle_id: i32`, `long_distance: bool`, `x/y/z: f32`, `offset_x/y/z: f32`, `particle_data: f32`, `count: i32`, `data: [VarInt]` |
| `0x2B` | `ChangeGameState` | `reason: u8`, `value: f32` |
| `0x2D` | `OpenWindow` | `window_id: u8`, `window_type: String`, `window_title: ChatComponent`, `slot_count: u8`, `[entity_id: i32]` |
| `0x2E` | `CloseWindow` | `window_id: u8` |
| `0x2F` | `SetSlot` | `window_id: i8`, `slot: i16`, `item: Slot` |
| `0x30` | `WindowItems` | `window_id: u8`, `count: i16`, `slots: [Slot]` |
| `0x32` | `ConfirmTransaction` | `window_id: i8`, `action_number: i16`, `accepted: bool` |
| `0x33` | `UpdateSign` | `location: BlockPos (Position)`, `lines: [ChatComponent; 4]`（`>= 1.9.4` 自动转为 `UpdateBlockEntity`） |
| `0x35` | `UpdateBlockEntity` | `location: BlockPos (Position)`, `action: u8 (1..=11)`, `nbt: Named NBT` |
| `0x38` | `PlayerListItem` | `action: VarInt (0..=4)`, `count: VarInt`，按 `PlayerListAction` 编码（`AddPlayer`/`UpdateGamemode`/`UpdateLatency`/`UpdateDisplayName`/`RemovePlayer`） |
| `0x39` | `PlayerAbilities` | `flags: u8`, `flying_speed: f32`, `walking_speed: f32` |
| `0x3A` | `TabComplete` | `count: VarInt`, `matches: [String]` |
| `0x3B` | `ScoreboardObjective` | `name: String`, `mode: ScoreboardObjectiveMode`, `[value: String]`, `[kind: String]` |
| `0x3C` | `UpdateScore` | `score_name: String`, `action: UpdateScoreAction`, `objective_name: String`, `[value: VarInt]` |
| `0x3D` | `DisplayScoreboard` | `position: i8 (0=List, 1=Sidebar, 2=BelowName)`, `score_name: String` |
| `0x3E` | `Teams` | `team_name: String`, `mode: TeamMode`（`Create`/`Remove`/`UpdateInfo`/`AddPlayers`/`RemovePlayers`） |
| `0x3F` | `PluginMessage` | `channel: String`, `data: 剩余全部字节`（无独立长度前缀） |
| `0x40` | `Disconnect` | `reason: ChatComponent (JSON String)` |
| `0x41` | `ServerDifficulty` | `difficulty: u8` |
| `0x45` | `Title` | `action: VarInt (0..=4)`，按 `TitleAction` 编码（`SetTitle`/`SetSubtitle`/`SetTimes(3×i32)`/`Hide`/`Reset`） |
| `0x47` | `PlayerListHeaderAndFooter` | `header: ChatComponent (JSON String)`, `footer: ChatComponent (JSON String)` |

> 除上述 Protocol 47 原生数据包外，`PlayClientbound` 还定义了若干仅在现代版本翻译中生效的虚拟变体：`BlockChangedAck`（`1.19+`）、`SetCenterChunk`（`1.14+`）、`ChunkBatchStart`/`ChunkBatchFinished`/`PongResponse`（`1.20.2+`）和 `UpdateTags`（`1.13–1.20.1`），面对 1.8.9 客户端时会自动跳过。
