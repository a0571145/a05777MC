# 核心层多版本兼容指南（1.8.9 – 26.4.1+）

[English](../MULTIVERSION.md) | **简体中文**

传统跨版本服往往要在前面套一层 ViaVersion 代理；a05777MC 把双向协议翻译直接做进了协议层 [`a05777mc_protocol::multiversion`](../../crates/a05777mc-protocol/src/multiversion/mod.rs) 与连接循环里。服务端内部始终只维护 **Minecraft 1.8.9（Protocol 47）** 一套方块、物品与实体模型，但对外可从 **1.8.9（47）** 直连到 **26.4.1（779）**，开启 `allow_future_protocols` 后还能沿用最新纪元向前兼容更高协议号。

这样拆分的好处很直接：除多版本模块本身外，世界引擎、反作弊、插件 SDK 与起床战争都不用堆 `if protocol >= ...` 分支，版本差异被完全收拢在连接边缘。

## 1. 支持版本与 31 个协议纪元

版本枚举位于 [crates/a05777mc-protocol/src/multiversion/version.rs](../../crates/a05777mc-protocol/src/multiversion/version.rs)。登录阶段结合 `[multiversion]` 中的 `min_protocol`、`max_protocol` 和 `allow_future_protocols` 确定该连接使用的 `ProtocolEra`：

| Minecraft 版本 | 协议号 | `ProtocolEra` | 关键线格式演进 |
| :--- | :--- | :--- | :--- |
| `1.8.9` | `47` | `V1_8` | 服务端内部基准协议，走原生编解码，不做字段翻译 |
| `1.9`–`1.9.4` | `107`/`109`/`110` | `V1_9` | 攻击冷却（需注入攻速属性）、副手交互、Paletted 区块、`ConfirmTeleportation` |
| `1.10`–`1.10.2` | `210` | `V1_10` | 实体元数据与声音映射微调 |
| `1.11`–`1.11.2` | `315`/`316` | `V1_11` | 方块放置游标坐标改为浮点 |
| `1.12`–`1.12.2` | `335`/`338`/`340` | `V1_12` | `1.12.2 (340)` 起 `KeepAlive` ID 改为 64 位 `i64` |
| `1.13`–`1.13.2` | `393`/`401`/`404` | `V1_13` | 方块/物品扁平化、`Slot` 改用 `bool + VarInt`（404）、插件通道强制命名空间 |
| `1.14`–`1.14.4` | `477`..`498` | `V1_14` | 新 `Position` 位打包、区块附带 `MOTION_BLOCKING` Heightmaps NBT |
| `1.15`–`1.15.2` | `573`..`578` | `V1_15` | 3D 1024-int 生物群系数组 |
| `1.16`–`1.16.1` | `735`/`736` | `V1_16` | `LoginSuccess` UUID 改为 16 字节二进制、`JoinGame` 携带维度编解码器 NBT |
| `1.16.2`–`1.16.5` | `751`/`753`/`754` | `V1_16_2` | 维度编解码器调整、`MultiBlockChange` 改为截面内压缩格式 |
| `1.17`–`1.17.1` | `755`/`756` | `V1_17` | Title 拆分为独立包、`ChunkData` 改用 BitSet 掩码 |
| `1.18`–`1.18.2` | `757`/`758` | `V1_18` | 合并为 `ChunkDataAndUpdateLight`、世界高度扩展至 `y = -64..319` 共 24 截面 |
| `1.19` | `759` | `V1_19` | 聊天拆分为 `SystemChat` + `ChatCommand`、`LoginStart` 附带可选密钥 |
| `1.19.1`–`1.19.2` | `760` | `V1_19_1` | 签名聊天头与 `LoginStart` 可选 UUID 更新 |
| `1.19.3` | `761` | `V1_19_3` | `PlayerListItem` 拆分为 `PlayerInfoUpdate` + `PlayerInfoRemove` |
| `1.19.4` | `762` | `V1_19_4` | 伤害类型注册表调整 |
| `1.20`–`1.20.1` | `763` | `V1_20` | 区块光包移除 `trust_edges` 布尔位、物品 ID 表更新 |
| `1.20.2` | `764` | `V1_20_2` | 引入 `Configuration` 阶段、匿名网络 NBT、玩家改用 `SpawnEntity` 生成 |
| `1.20.3`–`1.20.4` | `765` | `V1_20_3` | 文本组件改用 Network NBT |
| `1.20.5`–`1.20.6` | `766` | `V1_20_5` | 物品 `Slot` 改用 Data Components、引入 `KnownPacks` 与逐注册表 `RegistryData` |
| `1.21`–`1.21.1` | `767` | `V1_21` | `LoginSuccess` 保留 `strict_error_handling` 标志 |
| `1.21.2`–`1.21.3` | `768` | `V1_21_2` | 移除 `strict_error_handling`、位置同步附带速度向量、移动包标志位扩展 |
| `1.21.4` | `769` | `V1_21_4` | 1.21.4 纪元数据表 |
| `1.21.5` | `770` | `V1_21_5` | 区块容器省略 `data_array_len`、Heightmaps 改前缀数组、新增动物变体注册表 |
| `1.21.6`–`1.21.8` | `771`/`772` | `V1_21_6` | 对话框与属性微调 |
| `1.21.9`–`1.21.10` | `773` | `V1_21_9` | `SpawnPosition` 新增维度名字段 |
| `1.21.11` | `774` | `V1_21_11` | 新增 `PlayerDigging` 刺击动作 `STAB = 7` |
| `26.1`–`26.1.2` | `775` | `V26_1` | Minecraft 26.1 年度版本纪元 |
| `26.2` | `776` | `V26_2` | Minecraft 26.2 协议纪元 |
| `26.3` | `777` | `V26_3` | 支持带坐标的 `ConfirmTeleportation`、`VarInt` 游戏模式、Configuration 包 ID 迁移 |
| `26.4` / `26.4.1` | `778`/`779` | `V26_4` | X25519+HKDF Login 加密与延迟压缩/选项、`26.4` 注册表/方块表、`26.4.1` KnownPack，当前 `LATEST_KNOWN_PROTOCOL = 779` |
| `> 779` | `780+` | `V26_4` | 开启 `allow_future_protocols` 时沿用最新纪元向前兼容 |

## 2. 连接级翻译管线

```text
  客户端 (1.8.9 .. 26.4.1+)
          │
          ▼  [TCP / MinecraftStream]
  VersionTranslator (每连接独立实例)
    ├─ 出站: 规范 PlayClientbound (1.8.9) ──► encode_play_clientbound() ──► 1..N 个目标版本帧
    └─ 入站: 目标版本帧 ────────────────────► decode_play_serverbound() ──► Option<PlayServerbound (1.8.9)>
          │
          ▼
  a05777mc-server 核心逻辑 (World / Anticheat / Plugin EventBus / BedWars / SkyWars / Duels / Lobby)
```

每条连接持有独立的 `VersionTranslator`。1.8.9 连接直接走原生编解码分支，几乎不引入额外分配。对于 1.9 及以上版本，翻译器在连接内维护待确认传送队列和窗口状态 ID，并处理一对多拆包——比如在 1.17+ 把单个 `Title` 拆成 `SetTitleText`、`SetSubtitleText` 和 `SetTitleTimes`。

现代客户端特有的确认包（如 `ConfirmTeleportation`、`ClientTickEnd`、`ChunkBatchReceived`）会在解码阶段就地消化并返回 `Ok(None)`，不透传给业务层。1.19+ 客户端发送指令时使用的是不带前导 `'/'` 的 `ChatCommand` 包，解码器会自动补回 `'/'` 归一化为普通指令聊天包。

## 3. `1.20.2+` Configuration 阶段

自 Minecraft 1.20.2（Protocol 764）起，客户端收到 `LoginSuccess` 后先切入 `Configuration` 阶段交换品牌与注册表，实现见 [config_phase.rs](../../crates/a05777mc-protocol/src/multiversion/config_phase.rs)：

```mermaid
sequenceDiagram
    participant C as Client (>= 1.20.2 / 764+)
    participant S as Server

    C->>S: LoginStart (name + 16-byte UUID)
    Note over C,S: 可选: EncryptionRequest/Response 与 SetCompression
    S->>C: LoginSuccess (0x02, UUID + name + properties)
    C->>S: LoginAcknowledged (0x03)
    Note over C,S: 进入 Configuration 状态
    S->>C: CustomPayload ("minecraft:brand")
    alt 1.20.2 - 1.20.4 (764..=765)
        S->>C: RegistryData (统一 CodecNbt)
    else 1.20.5 - 26.4.1+ (766+)
        S->>C: ClientboundKnownPacks (minecraft:core)
        S->>C: RegistryData (逐注册表下发维度/生物群系/伤害/聊天/动物变体表)
    end
    S->>C: FinishConfiguration
    C->>S: ClientInformation / CustomPayload / ServerboundKnownPacks
    C->>S: AcknowledgeFinishConfiguration
    Note over C,S: 切换至 Play 状态，开始下发 JoinGame 与区块
```

1.20.5+ 改为逐注册表下发后，每个小版本常会新增动物变体表（例如 1.21.5+ 的猪、牛、鸡、青蛙、猫和狼音效变体），少发任意一张客户端就会在配置阶段断线，`build_initial_config_packets` 已按协议号逐一补齐。

## 4. 核心转换细节

### 4.1 方块与物品扁平化映射

在 `blocks.rs` 中，低于 Protocol 393 的客户端沿用 `(block_id << 4) | (meta & 0x0F)`；1.13 及以上版本则将 16 色羊毛、硬化粘土、染色玻璃、床朝向与头尾位、末地石、黑曜石等 1.8.9 方块状态双向映射为现代扁平化状态 ID，确保挖掘、放置与反作弊查表一致。

物品槽位在 `items.rs` 中按四个历史格式分发：1.8.9–1.12.2 使用 `i16 id + i8 count + i16 damage + NBT`；1.13–1.13.1 去掉了 `damage`；1.13.2–1.20.4 改为 `bool present + VarInt id + i8 count + NBT`；1.20.5–26.4.1+ 改用 Data Components 格式。

### 4.2 区块转换与卸载

实现见 [chunk_translator.rs](../../crates/a05777mc-protocol/src/multiversion/chunk_translator.rs)：

1. **1.8.9**：直接透传非交错原始字节。
2. **1.9–1.12.2**：转为 16 个带调色板的截面，附带方块光、天空光与 256 字节生物群系。
3. **1.13–1.17.1**：扁平化方块后附加 `MOTION_BLOCKING` Heightmaps NBT 与对应生物群系，1.17+ 改用 BitSet 主掩码。
4. **1.18–26.4.1+**：封装为 24 截面的 `ChunkDataAndUpdateLight`，覆盖 `y = -64..319`——底部 4 层全空气、中间 16 层由 1.8.9 区块转换、顶部 4 层全空气，并附带 Heightmaps（1.21.5+ 用类型前缀数组）与 26 层光照截面。

跨世界切换时，服务端发出 1.8.9 风格的卸载空块（`primary_bit_mask == 0` 且数据为空）。翻译层会将其改写为目标版本的 `UnloadChunk`：1.9–1.20.1 发送 `(chunk_x: i32, chunk_z: i32)`，1.20.2 及以上版本则合并为单个 `i64`，高 32 位存 `chunk_z`、低 32 位存无符号 `chunk_x`。

### 4.3 Network NBT 文本组件与 `Position` 打包

自 1.20.2 的注册表和 1.20.3 的文本组件起，线格式改用匿名 Network NBT，根复合标签 `0x0A` 后不再写 2 字节名称长度和名称本体。`nbt_text.rs` 按协议号在 JSON 字符串与 Network NBT 之间自动切换，完整保留颜色、样式、点击事件和悬停提示。

64 位 `Position` 打包顺序在 1.14 发生过调整：1.8.9–1.13.2 为 `X(26) | Y(12) | Z(26)`，1.14+ 改为 `X(26) | Z(26) | Y(12)`，由 `write_versioned_position` / `read_versioned_position` 统一适配。

### 4.4 插件通道映射与 1.8.9 PvP 攻速兼容

1.13+ 要求插件通道名带命名空间，翻译层会自动双向映射 `MC|Brand` ↔ `minecraft:brand`、`BungeeCord` ↔ `bungeecord:main` 和 `MC|BOpen` ↔ `minecraft:book_open`。

若放任 1.9+ 客户端保留攻击蓄力冷却，和 1.8.9 玩家同场打起床战争会明显吃亏。开启 `legacy_pvp_1_8 = true` 后，每次向 1.9+ 客户端发送 `JoinGame` 时，翻译层会紧接着附发一条 `EntityProperties`，将玩家自身的攻击速度属性设为 `1024.0`——属性标识会按版本自动选为 `"generic.attackSpeed"`（1.9–1.15.2）、`"minecraft:generic.attack_speed"`（1.16–1.20.4）或注册表 ID `3`（1.20.5+）。

### 4.5 实体骑乘与潜行下马双向翻译

为保证全版本骑乘与下马行为一致，`VersionTranslator` 在连接内维护了 `passenger_to_vehicle` 映射：

- **出站挂载**：1.8.9 直接发 `0x1B AttachEntity`；1.9+ 将非拴绳挂载翻译为目标版本的 `SetPassengers`（绑定时发单乘客列表，解绑时按缓存记录发空乘客列表）。各纪元的 `SetPassengers` 数据包 ID 完整对照见 [packet_ids.rs](../../crates/a05777mc-protocol/src/multiversion/packet_ids.rs)。
- **入站下马**：1.8.9–1.21.1 直接解码 `SteerVehicle` 中的方向浮点与标志位；1.21.2+（Protocol `>= 768`）则解析单字节位掩码格式的新 `PlayerInput` 包，将移动、跳跃和潜行位（`0x20`）还原成 `PlayServerbound::SteerVehicle` 并触发 `EntityDismountEvent`。

### 4.6 原生跨版本工作台与局内机制

服务端在统一 1.8.9 内部核心上跨 `1.8.9`–`26.4.1` 原生处理以下交互机制：

- **2×2 背包合成与 3×3 工作台（`58`，`window_id = 52`）**：支持跨版本配方匹配、合成、Shift 批量合成与关闭窗口自动返还材料。
- **附魔台（`116`，`window_id = 53`）与可投掷附魔之瓶（`384`）**：扫描 `5×2×5` 书架计算附魔等级，跨版本下发附魔线索属性（`WindowProperty`），消耗青金石（`351:4`）与玩家等级，并支持投掷附魔之瓶获取经验。
- **铁砧（`145`，`window_id = 54`）**：支持附魔合并与升级、附魔书融合、材料修复以及跨版本过滤后的物品重命名。
- **雪球（`332`）、鸡蛋（`344`）与快捷栏护甲穿戴**：可投掷雪球与鸡蛋附带虚空击杀归属与反作弊击退同步；快捷栏右键护甲可在全版本直接穿戴空槽，并在 `1.19.4+` 支持与已穿戴护甲直接互换。

## 5. 配置与插件查询

在 `server.toml` 中调整范围与策略，关闭 `enabled` 后仅接受 1.8.9 客户端：

```toml
[multiversion]
enabled = true
min_protocol = 47
max_protocol = 779
allow_future_protocols = true
legacy_pvp_1_8 = true
```

插件中可直接通过 `ServerHandle` 或 `PlayerSnapshot` 查询玩家客户端版本：

```rust
if let Some(proto) = ctx.server.player_protocol_version(player_uuid) {
    let ver_name = ctx.server.player_version_name(player_uuid).unwrap_or_default();
    tracing::info!("玩家版本: {ver_name} (protocol={proto})");
}
```
