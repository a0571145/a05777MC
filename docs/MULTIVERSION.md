# RustMC 核心层多版本兼容指南（Minecraft 1.8.9 – 26.4+）

很多跨版本服习惯在服务端前面套一层 ViaVersion 代理；RustMC 换了一种思路，直接把双向协议翻译做进了协议层（[`rustmc_protocol::multiversion`](../crates/rustmc-protocol/src/multiversion/mod.rs)）和 `rustmc-server` 的连接循环里。服务端内部依然只维护 **Minecraft 1.8.9（Protocol 47）** 这一套方块、物品和实体模型，但外部可以从 **1.8.9（Protocol 47）** 一路直连到 **26.4（Protocol 778）**，甚至在开启 `allow_future_protocols = true` 后向前兼容更新的客户端版本。

这么拆分的直接好处是：除了多版本翻译模块本身，世界引擎、反作弊、插件 SDK 和起床战争都不需要写 `if protocol >= ...` 的分支代码，维护压力被集中锁死在连接边缘。

---

## 1. 支持版本与 30 个协议纪元（`ProtocolVersion` / `ProtocolEra`）

版本定义位于 [crates/rustmc-protocol/src/multiversion/version.rs](../crates/rustmc-protocol/src/multiversion/version.rs)。登录阶段由 `ProtocolVersion::from_protocol_with_policy` 结合 `[multiversion]` 中的 `min_protocol`、`max_protocol` 和 `allow_future_protocols` 决定当前连接使用的协议纪元：

| Minecraft 版本 | 协议号 (`protocol`) | `ProtocolEra` | 关键线格式演进节点 |
| --- | --- | --- | --- |
| `1.8.9` | `47` | `V1_8` | 服务端内部基准协议，直接走原生编解码，不做字段翻译 |
| `1.9` / `1.9.2` / `1.9.4` | `107` / `109` / `110` | `V1_9` | 引入攻击冷却（需注入 `generic.attack_speed = 1024.0`）、副手交互、Paletted 区块、`ConfirmTeleportation` |
| `1.10`–`1.10.2` | `210` | `V1_10` | 实体元数据与声音映射微调 |
| `1.11` / `1.11.2` | `315` / `316` | `V1_11` | 方块放置游标坐标改为浮点 |
| `1.12` / `1.12.1` / `1.12.2` | `335` / `338` / `340` | `V1_12` | `1.12.2 (340)` 起 `KeepAlive` ID 改为 64 位 `i64`（`uses_i64_keep_alive`） |
| `1.13` / `1.13.1` / `1.13.2` | `393` / `401` / `404` | `V1_13` | 方块/物品扁平化（`uses_flattened_blocks`）、`Slot` 改用 `bool present + VarInt id`（`404`）、插件通道强制命名空间（`uses_namespaced_plugin_channels`） |
| `1.14`–`1.14.4` | `477`..`498` | `V1_14` | 新 `Position` 位打包（`uses_new_position_packing`）、区块携带 `MOTION_BLOCKING` Heightmaps NBT |
| `1.15`–`1.15.2` | `573`..`578` | `V1_15` | 3D 1024-int 生物群系数组 |
| `1.16`–`1.16.1` | `735` / `736` | `V1_16` | `LoginSuccess` UUID 改为 16 字节二进制（`uses_uuid_bytes_in_login_success`）、`JoinGame` 携带维度与世界编解码器 NBT |
| `1.16.2`–`1.16.5` | `751` / `753` / `754` | `V1_16_2` | 区块与维度编解码器结构调整、`MultiBlockChange` 改用截面内压缩格式 |
| `1.17` / `1.17.1` | `755` / `756` | `V1_17` | Title 拆分为独立数据包（`uses_split_titles`）、`ChunkData` 改用 BitSet 掩码 |
| `1.18`–`1.18.2` | `757` / `758` | `V1_18` | 合并为 `ChunkDataAndUpdateLight`、世界高度扩展至 `y = -64..319`（24 截面） |
| `1.19` | `759` | `V1_19` | `ChatMessage` 拆分为 `SystemChat` + `ChatCommand` 指令包、`LoginStart` 附加可选密钥 |
| `1.19.1`–`1.19.2` | `760` | `V1_19_1` | 签名聊天头与 `LoginStart` 可选 UUID 字段更新 |
| `1.19.3` | `761` | `V1_19_3` | `PlayerListItem` 拆分为 `PlayerInfoUpdate` + `PlayerInfoRemove`（`uses_player_info_update`） |
| `1.19.4` | `762` | `V1_19_4` | 伤害类型注册表调整 |
| `1.20`–`1.20.1` | `763` | `V1_20` | 区块光包移除 `trust_edges` 布尔位、物品 ID 表更新 |
| `1.20.2` | `764` | `V1_20_2` | 引入 `Configuration` 阶段（`uses_configuration_state`）、匿名网络 NBT（`uses_network_nbt`）、玩家改用 `SpawnEntity` 生成 |
| `1.20.3`–`1.20.4` | `765` | `V1_20_3` | Play/Config 文本组件改用 Network NBT（`uses_nbt_text_component`） |
| `1.20.5`–`1.20.6` | `766` | `V1_20_5` | 物品 `Slot` 改用 Data Components（`uses_data_components`）、引入 `KnownPacks` 与逐注册表 `RegistryData` |
| `1.21`–`1.21.1` | `767` | `V1_21` | `LoginSuccess` 保留 `strict_error_handling` 标志 |
| `1.21.2`–`1.21.3` | `768` | `V1_21_2` | 移除 `strict_error_handling`、位置同步改用带速度向量的 `SynchronizePlayerPosition`（`uses_new_player_pos_sync`）、移动包标志位扩展 |
| `1.21.4` | `769` | `V1_21_4` | 1.21.4 纪元数据表 |
| `1.21.5` | `770` | `V1_21_5` | 区块容器省略 `data_array_len` 且 Heightmaps 改用前缀数组（`uses_1_21_5_chunk_format`）、新增动物变体注册表 |
| `1.21.6`–`1.21.8` | `771` / `772` | `V1_21_6` | 对话框与属性微调 |
| `1.21.9`–`1.21.10` | `773` | `V1_21_9` | `SpawnPosition` 新增维度名字段 |
| `1.21.11` | `774` | `V1_21_11` | 新增 `PlayerDigging` 刺击动作（`STAB = 7`）及 1.21.11 数据包映射 |
| `26.1`–`26.1.2` | `775` | `V26_1` | Minecraft 26.1 年度版本纪元 |
| `26.2` | `776` | `V26_2` | Minecraft 26.2 协议纪元 |
| `26.3` / `26.4` | `777` / `778` | `V26_3` | Minecraft 26.3 / 26.4 协议纪元（`LATEST_KNOWN_PROTOCOL = 778`，支持带坐标 `ConfirmTeleportation`） |
| `> 778` | `779+` | `V26_3` | 开启 `allow_future_protocols = true` 时按最新 `V26_3` 纪元转换器向前兼容 |

---

## 2. 连接级翻译管线

```text
  客户端 (1.8.9 .. 26.4+)
          │
          ▼  [TCP / MinecraftStream]
  VersionTranslator (按连接独立实例)
    ├─ 出站: 规范 PlayClientbound (1.8.9) ──► encode_play_clientbound() ──► 1..N 个目标版本 Wire 帧
    └─ 入站: 目标版本 Wire 帧 ──────────────► decode_play_serverbound() ──► Option<PlayServerbound (1.8.9)>
          │
          ▼
  rustmc-server 核心逻辑 (World / Anticheat / Plugin EventBus / BedWars / Lobby)
```

每条连接持有一份独立的 `VersionTranslator`：
- 遇到 **1.8.9（Protocol 47）** 客户端时，直接走原生编解码分支，基本不引入额外内存分配。
- 遇到 **1.9–26.4+** 客户端时，连接内会维护 `next_teleport_id` / `pending_teleports`（匹配客户端回传的 `ConfirmTeleportation`）、`window_state_id`，以及一对多拆包逻辑——例如把 `JoinGame` 拆成 `JoinGame + EntityProperties`，或者在 `1.17+` 把单个 `Title` 拆成 `SetTitleText`、`SetSubtitleText`、`SetTitleTimes`。
- 对于现代客户端特有的确认包（`ConfirmTeleportation`、`ClientTickEnd`、`ChunkBatchReceived` 等），`decode_play_serverbound` 会在内部消费并返回 `Ok(None)`，不打扰上层逻辑。
- `1.19+` 客户端执行指令时发的是 `ChatCommand` / `ChatCommandSigned` 而非普通聊天包，且不含开头的 `'/'`；解码器会自动补回 `'/'` 并归一化成 `PlayServerbound::ChatMessage { message: "/..." }`，让所有内置和插件指令在新版本客户端上表现一致。

---

## 3. `1.20.2+` Configuration 阶段握手（Protocol `>= 764`）

自 Minecraft 1.20.2（`764`）起，客户端收到 `LoginSuccess` 后不再直接进 `Play`，而是多了一段 `Configuration` 状态，用来交换品牌、数据包版本与各类注册表（实现见 [crates/rustmc-protocol/src/multiversion/config_phase.rs](../crates/rustmc-protocol/src/multiversion/config_phase.rs)）：

```mermaid
sequenceDiagram
    participant C as Client (>= 1.20.2 / 764+)
    participant S as RustMC Server

    C->>S: LoginStart (name + 16-byte UUID)
    Note over C,S: 可选: EncryptionRequest/Response 与 SetCompression
    S->>C: LoginSuccess (0x02, UUID + name + properties)
    C->>S: LoginAcknowledged (0x03)
    Note over C,S: 切换至 Configuration 状态
    S->>C: CustomPayload ("minecraft:brand")
    alt 1.20.2 - 1.20.4 (764..=765)
        S->>C: RegistryData (统一 CodecNbt)
    else 1.20.5 - 26.4+ (766+)
        S->>C: ClientboundKnownPacks (minecraft:core)
        S->>C: RegistryData (逐注册表下发 dimension_type / biome / damage_type / chat_type / 变体表)
    end
    S->>C: FinishConfiguration
    C->>S: ClientInformation / CustomPayload / ServerboundKnownPacks
    C->>S: AcknowledgeFinishConfiguration
    Note over C,S: 切换至 Play 状态，开始发送 JoinGame 与区块
```

`1.20.5+`（`>= 766`）拆成逐注册表发送后，每升级一个小版本往往会多出几张变体表（例如 `1.21.5+` 新增的 `pig_variant`、`cow_variant`、`chicken_variant`、`frog_variant`、`cat_variant`、`wolf_sound_variant`），漏掉任意一张客户端都会在配置阶段直接断线。`build_initial_config_packets` 已按协议号把这些注册表补齐。

---

## 4. 核心转换细节

### 4.1 方块与物品扁平化映射（`blocks.rs` & `items.rs`）

- **方块状态（`translate_block_state` / `reverse_block_state`）**：
  - `< 393`（1.8.9–1.12.2）：沿用旧的 `(block_id << 4) | (meta & 0x0F)`。
  - `>= 393`（1.13–26.4+）：将 1.8.9 方块与元数据（如 16 色羊毛 `35:0..15`、16 色硬化粘土 `159:0..15`、16 色染色玻璃 `95:0..15`、双格床 `26` 的朝向与头尾位、末地石 `121`、黑曜石 `49`、海晶灯 `169`、石英块 `155` 等）双向映射到现代扁平化状态 ID，确保挖掘、放置和反作弊查表结果一致。
- **物品槽位（`encode_slot` / `decode_slot`）**：
  - `1.8.9–1.12.2`：`i16 id + i8 count + i16 damage + NBT`。
  - `1.13–1.13.1`：去掉 `damage` 字段。
  - `1.13.2–1.20.4`：`bool present + VarInt id + i8 count + NBT`。
  - `1.20.5–26.4+`：Data Components 格式（`VarInt count`、`VarInt id`、`VarInt components_to_add`、`VarInt components_to_remove`）。

### 4.2 区块转换：`1.8.9` → `1.18–26.4+` 24 截面 `ChunkDataAndUpdateLight`

实现见 [crates/rustmc-protocol/src/multiversion/chunk_translator.rs](../crates/rustmc-protocol/src/multiversion/chunk_translator.rs)：

1. **1.8.9（`47`）**：直接透传非交错原始字节。
2. **1.9–1.12.2（`107..=340`）**：转为带调色板（PalettedContainer）的 16 截面，附带方块光、天空光与 256 字节生物群系。
3. **1.13–1.17.1（`393..=756`）**：先用 `translate_block_state` 扁平化方块，再附加 `MOTION_BLOCKING` Heightmaps NBT 与对应格式的生物群系（`1.17+` 改用 BitSet 主掩码）。
4. **1.18–26.4+（`757+`）**：封装为 `ChunkDataAndUpdateLight`（`MODERN_SECTION_COUNT = 24`，对应世界高度 `y = -64..319`）：
   - 底部 `4` 个全空气截面（`y = -64..-1`，单值调色板 `0`）；
   - 中间 `16` 个由 1.8.9 原区块转换而来的截面（`y = 0..255`，单值生物群系 `plains`）；
   - 顶部 `4` 个全空气截面（`y = 256..319`）；
   - Heightmaps（`1.21.5+` 使用带类型前缀 `type_id = 4` 的长整型数组，`1.18–1.21.4` 使用 NBT）；
   - 26 个光照截面（含上下各 1 层边界）的天空光与方块光 BitSet 及字节数组。
5. **跨世界切换区块卸载（`UnloadChunk`）**：服务端发出的 1.8.9 卸载空块（`primary_bit_mask == 0 && data.is_empty()`）在 `>= 107` 客户端会被改写为专门的 `ClientboundPacketIds::unload_chunk`——`107..764` 发送 `(chunk_x: i32, chunk_z: i32)`，`>= 764` 发送压缩后的单个 `i64`：`((chunk_z as i64) << 32) | ((chunk_x as u32) as i64)`。

### 4.3 `1.20.3+` Network NBT 文本组件与 `Position` 位打包

- **匿名 Network NBT（`nbt_text.rs`）**：从 `1.20.2` 的注册表和 `1.20.3`（`>= 765`）的文本组件开始，根复合标签去掉了 2 字节名称长度和名称本体（`0x0A` 后直接跟子标签直到 `0x00`）。`write_text_component` / `read_text_component` 按协议号自动在 JSON 字符串与 Network NBT 之间切换，完整保留 `text`、`translate`、`color`、样式、`clickEvent`、`hoverEvent` 与 `extra`。
- **`Position` 位打包（`write_versioned_position` / `read_versioned_position`）**：
  - `1.8.9–1.13.2`：`X(26) | Y(12) | Z(26)`。
  - `1.14+`（`>= 477`）：`X(26) | Z(26) | Y(12)`，即 `((x & 0x3FFFFFF) << 38) | ((z & 0x3FFFFFF) << 12) | (y & 0xFFF)`。

### 4.4 插件通道映射与 1.8.9 PvP 攻速兼容

- **插件通道映射（`translate_channel_outbound` / `translate_channel_inbound`）**：`1.13+`（`>= 393`）要求通道名必须带命名空间，因此翻译层自动双向转换 `MC|Brand` ↔ `minecraft:brand`、`BungeeCord` ↔ `bungeecord:main` 与 `MC|BOpen` ↔ `minecraft:book_open`。
- **1.8.9 PvP 手感（`legacy_pvp_1_8 = true`）**：如果放任 `1.9+` 客户端保留攻击蓄力条，和 1.8.9 玩家同场打起床战争会明显吃亏。开启该选项后，每当向 `>= 107` 客户端下发 `JoinGame` 时，`VersionTranslator::encode_play_clientbound` 会顺带发一条 `EntityProperties`，把玩家自身的 `generic.attack_speed`（`1.20.5+` 为注册表 ID `3`，`1.16–1.20.4` 为 `"minecraft:generic.attack_speed"`，`1.9–1.15.2` 为 `"generic.attackSpeed"`）设成 `1024.0`，消除挥刀冷却。

### 4.5 实体骑乘与潜行下马双向翻译

为让插件在全版本上都能稳定使用实体骑乘和下马逻辑，`VersionTranslator` 对挂载和下马做了双向翻译：

- **出站挂载（`AttachEntity (0x1B)` → `SetPassengers`）**：
  - `1.8.9` 直接发 `0x1B AttachEntity { entity_id: i32, vehicle_id: i32, leash: bool }`（`vehicle_id = -1` 表示解绑）。
  - `1.9–26.4+` 由连接内的 `passenger_to_vehicle: HashMap<i32, i32>` 跟踪绑定关系：
    - `!leash && vehicle_id >= 0`：记录绑定并发出目标版本的 `SetPassengers(vehicle_id, count=1, [entity_id])`；
    - `!leash && vehicle_id < 0`：查出之前的 `old_vehicle` 并发出空乘客表 `SetPassengers(old_vehicle, count=0)`（没追踪到记录或 `leash = true` 时不发冗余包）。
  - `SetPassengers` Packet ID（`packet_ids.rs`）跨版本对照：`1.9.4 = 0x40`、`1.12 = 0x42`、`1.12.2 = 0x43`、`1.13.2 = 0x46`、`1.14.4 = 0x4A`、`1.16.4 = 0x4B`、`1.17–1.19 = 0x54`、`1.19.1–1.19.2 = 0x57`、`1.19.3 = 0x55`、`1.19.4–1.20.4 = 0x59/0x5B`、`1.20.5–1.21.1 = 0x5F`、`1.21.2–1.21.5 = 0x65`、`1.21.6–1.21.8 = 0x66`、`1.21.9–26.4+ = 0x69`。
- **入站下马（`SteerVehicle` / `PlayerInput` → `PlayServerbound::SteerVehicle`）**：
  - `1.8.9–1.21.1`（`steer_vehicle` ID 从 `0x0C` 演进到 `0x26`）：直接读取 `sideways: f32, forward: f32, flags: u8`（`steer_flags::JUMP = 0x01`、`steer_flags::UNMOUNT = 0x02`）。
  - `1.21.2–26.4+`（`protocol >= 768`，`steer_vehicle = 0x29` `PlayerInput`）：按单字节输入位掩码解码，`0x01`/`0x02` 映射为 `forward (±1.0)`、`0x04`/`0x08` 映射为 `sideways (±1.0)`、`0x10` 映射为 `steer_flags::JUMP`、`0x20`（潜行键）映射为 `steer_flags::UNMOUNT`，随后在服务端触发 `EntityDismountEvent`。

---

## 5. 配置与插件查询

### 5.1 `server.toml` `[multiversion]` 段

```toml
[multiversion]
enabled = true
min_protocol = 47
max_protocol = 778
allow_future_protocols = true
legacy_pvp_1_8 = true
```

把 `enabled` 设为 `false` 时，服务端只接受 Protocol `47`（1.8.9）。

### 5.2 在插件中读取玩家客户端版本

`ServerHandle` 与 `PlayerSnapshot` 直接暴露了连接版本信息：

```rust
if let Some(proto) = ctx.server.player_protocol_version(player_uuid) {
    let ver_name = ctx.server.player_version_name(player_uuid).unwrap_or_default();
    tracing::info!("玩家版本: {ver_name} (protocol={proto})");
}
```
