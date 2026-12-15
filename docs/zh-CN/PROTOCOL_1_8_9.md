# Minecraft 1.8.9 (Protocol 47) 线协议规范

[English](../PROTOCOL_1_8_9.md) | **简体中文**

a05777MC 内部统一以 **Minecraft 1.8.9（Protocol 47）** 作为规范数据模型，无论是直连 1.8.9 客户端还是维护 `VersionTranslator` 跨版本转换，都绕不开 Protocol 47 的二进制细节。这里把 `a05777mc-types`、`a05777mc-protocol`、`a05777mc-nbt` 与 `a05777mc-world` 实现的线协议约定集中整理，方便查阅。

1.8.9 协议中有不少历史特例：例如 `JoinGame` 的维度是 `i8` 而 `Respawn` 是 `i32`、`KeepAlive` 用的是 `VarInt` 而非后来的 `i64`、`LoginSuccess` 传的是 36 字符带连字符的 UUID 字符串、`EntityMetadata` 的终止字节 `0x7F` 恰好与 `(type=3, index=31)` 撞车——下文都会标出。

> 参考实现：
> - 基础类型与位打包：[position.rs](../../crates/a05777mc-types/src/position.rs)、[game.rs](../../crates/a05777mc-types/src/game.rs)、[item.rs](../../crates/a05777mc-types/src/item.rs)
> - 帧编解码、压缩与加密：[frame.rs](../../crates/a05777mc-protocol/src/frame.rs)
> - 原始数据类型与 Slot NBT：[varint.rs](../../crates/a05777mc-protocol/src/varint.rs)
> - 实体元数据：[metadata.rs](../../crates/a05777mc-protocol/src/metadata.rs)
> - 数据包定义：[packets/mod.rs](../../crates/a05777mc-protocol/src/packets/mod.rs)
> - 正版认证与会话校验：[auth.rs](../../crates/a05777mc-server/src/auth.rs)
> - 区块二进制序列化：[chunk.rs](../../crates/a05777mc-world/src/chunk.rs)

## 1. 连接状态机

Minecraft 1.8.9 的 TCP 连接分为 4 个状态，对应 `a05777mc_protocol::ConnectionState`：

| 状态枚举 | 数值 | 说明 |
| :--- | :--- | :--- |
| `Handshaking` | `0` | 初始状态，客户端发送 `0x00 Handshake`，由 `next_state`（`1=Status`、`2=Login`）决定下一步。 |
| `Status` | `1` | Server List Ping，用于服务器列表 MOTD 与延迟测算。 |
| `Login` | `2` | 身份验证、开启压缩 `0x03 SetCompression` 与加密握手，成功后经 `0x02 LoginSuccess` 进入 `Play`。 |
| `Play` | `3` | 游戏主循环状态，承载区块、实体、移动、聊天、方块、物品栏和插件消息。 |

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

## 2. 基础数据类型编码

### 2.1 `VarInt`、`VarLong`、`String` 与 `Uuid`

`VarInt` 与 `VarLong` 采用小端 LEB128 变长编码，每字节低 7 位存数据、最高位 `0x80` 为延续位。编码按无符号补码移位，因此负数会占满最大字节数：

- **`VarInt` (`i32`)**：最多 5 字节，超出返回 `ProtocolError::VarIntTooBig`。示例：`0` → `[0x00]`，`128` → `[0x80, 0x01]`，`25565` → `[0xDD, 0xC7, 0x01]`，`-1` → `[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]`。
- **`VarLong` (`i64`)**：最多 10 字节，超出返回 `ProtocolError::VarLongTooBig`。
- **`String`**：`VarInt` 字节长度前缀加 UTF-8 内容，默认上限为 `32_767` UTF-16 码元。
- **`Uuid`**：常规二进制流固定 16 字节大端序；唯一例外是 1.8.9 `LoginSuccess`，它传的是 36 字符带连字符的 UTF-8 字符串。

### 2.2 1.8.9 `Position` 位打包坐标

Protocol 47 将 `BlockPos` 压缩为单个大端 `i64`，布局为 `X(26) | Y(12) | Z(26)`（注意 1.14+ 互换了 Y 和 Z 的位段）：

```text
 63                  38 37        26 25                   0
+----------------------+------------+----------------------+
|     X (26 bits)      | Y (12 bits)|      Z (26 bits)     |
|  signed: -33554432   | -2048..2047|  signed: -33554432   |
|       .. 33554431    |            |       .. 33554431    |
+----------------------+------------+----------------------+
```

```rust
// 编码
((self.x as i64 & 0x3FFFFFF) << 38)
    | ((self.y as i64 & 0xFFF) << 26)
    | (self.z as i64 & 0x3FFFFFF)

// 解码（借助有符号算术右移完成符号扩展）
let x = (val >> 38) as i32;
let y = ((val << 26) >> 52) as i32;
let z = ((val << 38) >> 38) as i32;
```

### 2.3 固定点坐标与角度字节

实体生成与相对移动数据包中，1.8.9 采用整数固定点与单字节角度：坐标按 `floor(coord * 32.0) as i32` 编码，精度 `1/32` 格；偏航角与俯仰角按 `((angle * 256.0 / 360.0).floor().rem_euclid(256.0) as u8) as i8` 编码，每单位代表 `1/256` 圆周。

### 2.4 `Slot` 与内嵌二进制 NBT

`Slot` 即 `Option<ItemStack>`，编码顺序如下：

1. `item_id: i16` 大端整数：小于 `0`（通常为 `-1`）表示空槽位，后面不再跟其他字段。
2. `count: i8`：堆叠数量。
3. `damage: i16`：耐久值或子元数据。
4. **NBT 负载**：首字节 `0x00` 表示无 NBT；首字节 `0x0A` 表示命名复合标签（2 字节大端名称长度 + 名称 + 标签体，递归深度上限 `512`）。服务端会原样保留原始 `nbt_bytes` 便于转发或落盘。

### 2.5 `EntityMetadata`

`EntityMetadata` 由若干 `(header, value)` 串接并以 `0x7F` 结束。`header` 高 3 位为 `type_id`（`0..=7`），低 5 位为 `index`（`0..=31`）；`(type_id == 3, index == 31)` 拼出的字节恰好等于 `0x7F`，解码时视为结束，编码时跳过。

| `type_id` | 变体 | 线格式 |
| :--- | :--- | :--- |
| `0` | `Byte(i8)` | 1 字节有符号整数 |
| `1` | `Short(i16)` | 2 字节大端有符号整数 |
| `2` | `Int(i32)` | 4 字节大端有符号整数 |
| `3` | `Float(f32)` | 4 字节大端 IEEE 754 浮点 |
| `4` | `String(String)` | `VarInt` 长度 + UTF-8 字符串 |
| `5` | `Slot(Slot)` | `Slot` 格式，见 2.4 节 |
| `6` | `Vector3i(i32, i32, i32)` | 3 × 4 字节大端 `i32` |
| `7` | `Rotation(f32, f32, f32)` | 3 × 4 字节大端 `f32` (`pitch, yaw, roll`) |

常用索引：索引 `0` (`Byte`) 为状态位掩码（着火 `0x01`、潜行 `0x02`、疾跑 `0x08`、进食格挡 `0x10`、隐身 `0x20`）；索引 `6` (`Float`) 为生物生命值；索引 `10` (`Byte`) 为玩家皮肤部件显示掩码，全开为 `0x7F`。

## 3. 1.8.9 非交错区块二进制布局

Protocol 47 的 `0x21 ChunkData` 与 `0x26 MapChunkBulk` 使用非交错排列，与 1.9+ 逐截面拼接完全不同。对于 `primary_bit_mask` 中置位的 `N` 个 `16×16×16` 非空截面，`data` 按**全部方块 → 全部方块光 → 全部天空光 → 生物群系**顺序拼接：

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

1.8.9 没有专门的 `UnloadChunk` 包；发送 `ChunkData` 且设 `ground_up_continuous = true`、`primary_bit_mask = 0`、`data = []` 即卸载该区块列。

## 4. 数据包成帧、压缩、加密与 Mojang 会话校验

帧编解码位于 `PacketCodec` 与 `MinecraftStream`，单包上限 `2 MiB`。

### 4.1 未压缩帧格式

```text
+--------------------+--------------------+--------------------+
| Length (VarInt)    | Packet ID (VarInt) | Payload (Bytes)    |
| = len(ID)+len(Data)|                    |                    |
+--------------------+--------------------+--------------------+
```

### 4.2 Zlib 阈值压缩

服务端在 `Login` 状态发出 `0x03 SetCompression`（`threshold >= 0`）后，从紧接着的下一个包起双方切为压缩帧：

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

当 `varint_len(packet_id) + payload.len() >= threshold` 时压缩并填入真实解压长度，否则将 `Data Length` 置 `0` 原样传输。解码端会先检查 `Data Length <= max_packet_size`，并用 `ZlibDecoder::take` 限制实际解压字节数防止 Zip-bomb，超限或解压长度与声明不符均直接报错断开。

### 4.3 AES-128/CFB8 加密与 `MojangSessionVerifier`

开启 `online_mode = true` 且未启用 BungeeCord 转发时，Login 阶段执行加密握手与正版会话验证：

1. 服务端下发 `0x01 EncryptionRequest`，携带空 `server_id`、RSA-1024 公钥 DER 字节与 4 字节随机 `verify_token`。
2. 客户端生成 16 字节随机 `shared_secret`，用 RSA 公钥（PKCS#1 v1.5）分别加密 `shared_secret` 与 `verify_token` 后回传 `0x01 EncryptionResponse`。
3. 服务端用私钥解密并核对 `verify_token`，按 `server_id + shared_secret + public_key_der` 计算 Mojang 风格的带符号十六进制 SHA-1 哈希（最高位为 1 时对 20 字节摘要取补码并加负号，去掉前导 `'0'`）。
4. 调用 `SessionVerifier` 验证该 `serverId` 与玩家档案是否合法。
5. 双方紧接着启用 AES-128/CFB8 流加密，`shared_secret` 同时作为 Key 与 IV，覆盖后续整帧字节。`MinecraftStream::enable_encryption` 会就地解密 `read_buf` 中已预读的流水线字节，避免后续帧解码错位。

内置的 [`MojangSessionVerifier`](../../crates/a05777mc-server/src/auth.rs) 通过纯 Rust TLS 请求 Mojang `hasJoined` 接口，支持 `prevent_proxy_connections` 附带客户端 IP，也可通过 `session_server_url` 指向自定义 Yggdrasil 外置登录，并校验 1.19–1.19.2 聊天公钥证书。通过 `a05777mc-server` CLI 启动时会自动装配该验证器；以库方式调用 `ServerBuilder` 时若开启 `online_mode = true` 却未调用 `.with_auth_provider(...)`，服务端将默认 fail-closed 拒绝所有未验证登录。

## 5. 完整数据包 ID 映射表（Protocol 47）

### 5.1 Handshaking 状态

#### Serverbound (`HandshakingServerbound`)

| Packet ID | 变体 | 字段 |
| :--- | :--- | :--- |
| `0x00` | `Handshake` | `protocol_version: VarInt`, `server_address: String`, `server_port: u16`, `next_state: VarInt (1=Status, 2=Login)` |

### 5.2 Status 状态

#### Serverbound (`StatusServerbound`)

| Packet ID | 变体 | 字段 |
| :--- | :--- | :--- |
| `0x00` | `Request` | 无负载 |
| `0x01` | `Ping` | `payload: i64` |

#### Clientbound (`StatusClientbound`)

| Packet ID | 变体 | 字段 |
| :--- | :--- | :--- |
| `0x00` | `Response` | `json_response: String` (`version`, `players`, `description`, `favicon?`) |
| `0x01` | `Pong` | `payload: i64` |

### 5.3 Login 状态

#### Serverbound (`LoginServerbound`)

| Packet ID | 变体 | 字段 |
| :--- | :--- | :--- |
| `0x00` | `LoginStart` | `name: String` |
| `0x01` | `EncryptionResponse` | `shared_secret: ByteArray`, `verify_token: ByteArray` |

#### Clientbound (`LoginClientbound`)

| Packet ID | 变体 | 字段 |
| :--- | :--- | :--- |
| `0x00` | `Disconnect` | `reason: ChatComponent (JSON String)` |
| `0x01` | `EncryptionRequest` | `server_id: String(<=20)`, `public_key: ByteArray`, `verify_token: ByteArray` |
| `0x02` | `LoginSuccess` | `uuid: String(36, hyphenated)`, `username: String` |
| `0x03` | `SetCompression` | `threshold: VarInt` |

### 5.4 Play 状态

#### Serverbound (`PlayServerbound`)

| Packet ID | 变体 | 字段 |
| :--- | :--- | :--- |
| `0x00` | `KeepAlive` | `keep_alive_id: VarInt`（1.8.9 非 `i64`） |
| `0x01` | `ChatMessage` | `message: String` |
| `0x02` | `UseEntity` | `target_entity_id: VarInt`, `action: 0=Interact / 1=Attack / 2=InteractAt(f32×3)` |
| `0x03` | `Player` | `on_ground: bool` |
| `0x04` | `PlayerPosition` | `x: f64`, `feet_y: f64`, `z: f64`, `on_ground: bool` |
| `0x05` | `PlayerLook` | `yaw: f32`, `pitch: f32`, `on_ground: bool` |
| `0x06` | `PlayerPositionAndLook` | `x/feet_y/z: f64`, `yaw/pitch: f32`, `on_ground: bool` |
| `0x07` | `PlayerDigging` | `status: u8`, `location: Position`, `face: u8` |
| `0x08` | `PlayerBlockPlacement` | `location: Position`, `face: i8`, `held_item: Slot`, `cursor_x/y/z: u8` |
| `0x09` | `HeldItemChange` | `slot: i16` |
| `0x0A` | `Animation` | 无负载，1.8.9 无手部字段 |
| `0x0B` | `EntityAction` | `entity_id: VarInt`, `action: VarInt (0..=6)`, `action_parameter: VarInt` |
| `0x0C` | `SteerVehicle` | `sideways: f32`, `forward: f32`, `flags: u8` (`JUMP=0x01`, `UNMOUNT=0x02`) |
| `0x0D` | `CloseWindow` | `window_id: u8` |
| `0x0E` | `ClickWindow` | `window_id: u8`, `slot: i16`, `button: i8`, `action_number: i16`, `mode: i8`, `clicked_item: Slot` |
| `0x10` | `CreativeInventoryAction` | `slot: i16`, `clicked_item: Slot` |
| `0x13` | `PlayerAbilities` | `flags: u8`, `flying_speed: f32`, `walking_speed: f32` |
| `0x14` | `TabComplete` | `text: String`, `has_position: bool`, `[looked_at_block: Position]` |
| `0x15` | `ClientSettings` | `locale: String(<=16)`, `view_distance: i8`, `chat_mode: i8`, `chat_colors: bool`, `displayed_skin_parts: u8` |
| `0x16` | `ClientStatus` | `action: VarInt (0=Respawn, 1=Stats, 2=OpenInventory)` |
| `0x17` | `PluginMessage` | `channel: String`, `data: 剩余全部字节` |
| `0x18` | `Spectate` | `target_player: Uuid (16 bytes)` |
| `0x19` | `ResourcePackStatus` | `hash: String(<=40)`, `result: VarInt (0..=3)` |

#### Clientbound (`PlayClientbound`)

| Packet ID | 变体 | 字段 |
| :--- | :--- | :--- |
| `0x00` | `KeepAlive` | `keep_alive_id: VarInt` |
| `0x01` | `JoinGame` | `entity_id: i32`, `gamemode\|hardcore(0x08): u8`, `dimension: i8`, `difficulty: u8`, `max_players: u8`, `level_type: String`, `reduced_debug_info: bool` |
| `0x02` | `ChatMessage` | `message: ChatComponent`, `position: u8 (0=Chat, 1=System, 2=ActionBar)` |
| `0x03` | `TimeUpdate` | `world_age: i64`, `time_of_day: i64` |
| `0x04` | `EntityEquipment` | `entity_id: VarInt`, `slot: i16`, `item: Slot` |
| `0x05` | `SpawnPosition` | `location: Position` |
| `0x06` | `UpdateHealth` | `health: f32`, `food: VarInt`, `food_saturation: f32` |
| `0x07` | `Respawn` | `dimension: i32`（非 `JoinGame` 的 `i8`）, `difficulty: u8`, `gamemode: u8`, `level_type: String` |
| `0x08` | `PlayerPositionAndLook` | `x/y/z: f64`, `yaw/pitch: f32`, `flags: u8`（1.8.9 无 `teleport_id`） |
| `0x09` | `HeldItemChange` | `slot: i8` |
| `0x0B` | `Animation` | `entity_id: VarInt`, `animation: u8` |
| `0x0C` | `SpawnPlayer` | `entity_id: VarInt`, `player_uuid: Uuid`, `x/y/z: i32 (fixed)`, `yaw/pitch: i8`, `current_item: i16`, `metadata: EntityMetadata` |
| `0x0D` | `CollectItem` | `collected_entity_id: VarInt`, `collector_entity_id: VarInt` |
| `0x0E` | `SpawnObject` | `entity_id: VarInt`, `kind: i8`, `x/y/z: i32 (fixed)`, `pitch/yaw: i8`, `data: i32`, `[velocity: i16×3]` |
| `0x0F` | `SpawnMob` | `entity_id: VarInt`, `mob_type: u8`, `x/y/z: i32 (fixed)`, `yaw/pitch/head_pitch: i8`, `vx/vy/vz: i16`, `metadata: EntityMetadata` |
| `0x12` | `EntityVelocity` | `entity_id: VarInt`, `velocity_x/y/z: i16`（单位 `1/8000` block/tick） |
| `0x13` | `DestroyEntities` | `count: VarInt`, `entity_ids: [VarInt]` |
| `0x15` | `EntityRelativeMove` | `entity_id: VarInt`, `delta_x/y/z: i8`, `on_ground: bool` |
| `0x16` | `EntityLook` | `entity_id: VarInt`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x17` | `EntityLookAndRelativeMove` | `entity_id: VarInt`, `delta_x/y/z: i8`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x18` | `EntityTeleport` | `entity_id: VarInt`, `x/y/z: i32 (fixed)`, `yaw/pitch: i8`, `on_ground: bool` |
| `0x19` | `EntityHeadLook` | `entity_id: VarInt`, `head_yaw: i8` |
| `0x1A` | `EntityStatus` | `entity_id: i32`, `status: i8` (`2`=受击, `3`=死亡) |
| `0x1B` | `AttachEntity` | `entity_id: i32`, `vehicle_id: i32` (`-1` 解除), `leash: bool` |
| `0x1C` | `EntityMetadata` | `entity_id: VarInt`, `metadata: EntityMetadata` |
| `0x1D` | `EntityEffect` | `entity_id: VarInt`, `effect_id: i8`, `amplifier: i8`, `duration: VarInt`, `hide_particles: bool` |
| `0x1E` | `RemoveEntityEffect` | `entity_id: VarInt`, `effect_id: i8` |
| `0x1F` | `SetExperience` | `experience_bar: f32`, `level: VarInt`, `total_experience: VarInt` |
| `0x20` | `EntityProperties` | `entity_id: VarInt`, `count: i32`, `properties: [EntityProperty]` |
| `0x21` | `ChunkData` / `ChunkDataWithBlockEntities` | `chunk_x/z: i32`, `ground_up_continuous: bool`, `primary_bit_mask: u16`, `data: ByteArray`, `[block_entities]` |
| `0x22` | `MultiBlockChange` | `chunk_x/z: i32`, `count: VarInt`, `[horizontal_pos: u8, y: u8, block_state: VarInt]` |
| `0x23` | `BlockChange` | `location: Position`, `block_state: VarInt` |
| `0x24` | `BlockAction` | `location: Position`, `byte1: u8`, `byte2: u8`, `block_type: VarInt` |
| `0x26` | `MapChunkBulk` | `sky_light_sent: bool`, `count: VarInt`, `[chunk_x/z/mask]`, `[chunk_data_bytes]` |
| `0x27` | `Explosion` | `x/y/z: f32`, `radius: f32`, `records: [(i8, i8, i8)]`, `player_vx/vy/vz: f32` |
| `0x29` | `SoundEffect` | `sound_name: String`, `effect_x/y/z: i32 (coord * 8)`, `volume: f32`, `pitch: u8` |
| `0x2A` | `Particle` | `particle_id: i32`, `long_distance: bool`, `x/y/z: f32`, `offset_x/y/z: f32`, `particle_data: f32`, `count: i32`, `data: [VarInt]` |
| `0x2B` | `ChangeGameState` | `reason: u8`, `value: f32` |
| `0x2D` | `OpenWindow` | `window_id: u8`, `window_type: String`, `window_title: ChatComponent`, `slot_count: u8`, `[entity_id: i32]` |
| `0x2E` | `CloseWindow` | `window_id: u8` |
| `0x2F` | `SetSlot` | `window_id: i8`, `slot: i16`, `item: Slot` |
| `0x30` | `WindowItems` | `window_id: u8`, `count: i16`, `slots: [Slot]` |
| `0x32` | `ConfirmTransaction` | `window_id: i8`, `action_number: i16`, `accepted: bool` |
| `0x33` | `UpdateSign` | `location: Position`, `lines: [ChatComponent; 4]`（1.9.4+ 转 `UpdateBlockEntity`） |
| `0x35` | `UpdateBlockEntity` | `location: Position`, `action: u8 (1..=11)`, `nbt: Named NBT` |
| `0x38` | `PlayerListItem` | `action: VarInt (0..=4)`, `count: VarInt`, `PlayerListAction` 负载 |
| `0x39` | `PlayerAbilities` | `flags: u8`, `flying_speed: f32`, `walking_speed: f32` |
| `0x3A` | `TabComplete` | `count: VarInt`, `matches: [String]` |
| `0x3B` | `ScoreboardObjective` | `name: String`, `mode: u8`, `[value: String]`, `[kind: String]` |
| `0x3C` | `UpdateScore` | `score_name: String`, `action: u8`, `objective_name: String`, `[value: VarInt]` |
| `0x3D` | `DisplayScoreboard` | `position: i8 (0=List, 1=Sidebar, 2=BelowName)`, `score_name: String` |
| `0x3E` | `Teams` | `team_name: String`, `mode: TeamMode` |
| `0x3F` | `PluginMessage` | `channel: String`, `data: 剩余全部字节` |
| `0x40` | `Disconnect` | `reason: ChatComponent` |
| `0x41` | `ServerDifficulty` | `difficulty: u8` |
| `0x45` | `Title` | `action: VarInt (0..=4)`, `TitleAction` 负载 |
| `0x47` | `PlayerListHeaderAndFooter` | `header: ChatComponent`, `footer: ChatComponent` |

> 除 Protocol 47 原生数据包外，`PlayClientbound` 还定义了仅供现代版本翻译使用的虚拟变体：`BlockChangedAck`、`SetCenterChunk`、`ChunkBatchStart`/`ChunkBatchFinished`/`PongResponse` 与 `UpdateTags`，向 1.8.9 客户端编码时会自动忽略。
