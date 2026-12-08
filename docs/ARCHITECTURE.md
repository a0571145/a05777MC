# RustMC 系统架构设计

RustMC 是基于 Rust 与 Tokio 异步运行时构建的 Minecraft 服务端。整个核心围绕一个很直接的架构取舍展开：**内部状态模型统一锁定在 Minecraft 1.8.9（Protocol 47）**，而把 `1.8.9`–`26.4+`（Protocol `47`–`778+`）的全部协议变迁封装在连接边界的翻译层里。

这样做的好处是显而易见的——世界区块、方块元数据、反作弊碰撞盒、插件事件和起床战争逻辑都不必随着每个 Minecraft 大版本来回改动，所有新旧客户端只要进了 `VersionTranslator` 之后，对服务端内部来说看起来都是同一套结构。

整个工作区拆分为 **16 个职责独立的 Cargo Crate**。

---

## 1. 工作区 16 Crate 依赖结构

### 1.1 Crate 职责概览

| Crate | 路径 | 核心职责 |
| :--- | :--- | :--- |
| `rustmc-types` | [crates/rustmc-types](../crates/rustmc-types/Cargo.toml) | 基础值类型与配置结构体：`BlockPos`、`ChunkPos`、`Location`、`Direction`、`BlockState`、`ItemStack`/`Slot`、`ChatComponent`、`GameProfile`、`NpcSpec`/`HologramSpec` 与 `ServerConfig`（含 `MultiVersionConfig`、`AnticheatConfig`、`BungeeCordConfig`）。 |
| `rustmc-nbt` | [crates/rustmc-nbt](../crates/rustmc-nbt/Cargo.toml) | 二进制 NBT 编解码（支持 Modified UTF-8、Gzip/Zlib 封装、最大递归深度 512 防护）与 SNBT 格式化。 |
| `rustmc-protocol` | [crates/rustmc-protocol](../crates/rustmc-protocol/Cargo.toml) | Protocol 47 线协议与 `multiversion/` 跨版本转换引擎：`VarInt`/`VarLong`、`PacketCodec`（Zlib + AES-128/CFB8）、`MinecraftStream`、`EntityMetadata`、`VersionTranslator`（47..=778+，含 `AttachEntity`↔`SetPassengers`、`SteerVehicle`↔`PlayerInput`）、Configuration 阶段（1.20.2+）、1.20.3+ Network NBT 与 BungeeCord 协议。 |
| `rustmc-world` | [crates/rustmc-world](../crates/rustmc-world/Cargo.toml) | 方块注册表、区块截面（`ChunkSection`/`NibbleArray`）、1.8.9 非交错序列化、天空光/方块光传播、`WorldManager` 多世界调度、`ArenaChangeTracker`、`AnvilStorage`（`.mca`）、`Schematic`（`.schematic`/`.schem`）、`hypixel_importer` 与 `map_builder`。 |
| `rustmc-plugin` | [crates/rustmc-plugin](../crates/rustmc-plugin/Cargo.toml) | 插件 SDK：`Plugin` trait、`PluginManager`（拓扑依赖排序 + `libloading` 动态加载 + `declare_plugin!`）、跨 `cdylib` `EventBus`（`EventKey`）与 `ServiceRegistry`（`ServiceKey`）、`CommandRegistry`、`TaskScheduler`、`DefaultPermissionManager`、`ServerHandle`（含骑乘、持久箱子/末影箱、皮肤刷新与 `MockServerHandle`）及 `BungeeApi`。 |
| `rustmc-anticheat` | [crates/rustmc-anticheat](../crates/rustmc-anticheat/Cargo.toml) | 内核反作弊引擎（`AnticheatEngine`）：14 项移动/战斗/交互检测、1000ms 历史位置 AABB 回溯延迟补偿、`BlockLookup` 方块硬度与水梯穿透查询、中文员工警报（`CheckType::display_name_zh` / `format_staff_alert`）与 VL 衰减惩罚阶梯。 |
| `rustmc-server` | [crates/rustmc-server](../crates/rustmc-server/Cargo.toml) | 异步 TCP 服务端核心（`ServerBuilder`/`Server`/`RunningServer`）、20 TPS 主循环、跨版本接入与 Play 分发、RSA/Mojang 认证、`anticheat_bridge`、虚拟实体注册表（`entities.rs`）、内置指令与 `rustmc-server` CLI 入口（内置兜底注册全部 7 个官方插件）。 |
| `rustmc-example-plugin` | [crates/rustmc-example-plugin](../crates/rustmc-example-plugin/Cargo.toml) | `rlib` + `cdylib` 双模式示例插件，演示事件监听、富文本指令、调度器与 BungeeCord API。 |
| `rustmc-bedwars-api` | [crates/rustmc-bedwars-api](../crates/rustmc-bedwars-api/Cargo.toml) | 纯接口契约 Crate：定义 `BedwarsApi` trait、17 类 `Bedwars*Event`、10 组扩展钩子与统计/配置模型，供外部插件通过 `ServiceRegistry` 对接。 |
| `rustmc-bedwars` | [crates/rustmc-bedwars](../crates/rustmc-bedwars/Cargo.toml) | 多竞技场起床战争引擎（`rlib` + `cdylib`）：支持 139 份房间配置按需惰性加载与空闲跳过、队伍熔炉、8 分类中文商店与快捷购买、队伍升级与 FIFO 陷阱、10 种战术道具、$O(\Delta)$ 回滚及 `FileStatsStorage`。 |
| `rustmc-lobby` | [crates/rustmc-lobby](../crates/rustmc-lobby/Cargo.toml) | 主大厅插件（`rlib` + `cdylib`）：加载 `config/lobby.toml`、管理 7 个 NPC 与实时在线人数全息图、视线追踪、防破坏保护、模式选择器 GUI 与动态大厅计分板。 |
| `rustmc-bwaddons` | [crates/rustmc-bwaddons](../crates/rustmc-bwaddons/Cargo.toml) | 起床战争玩法扩展（`rlib` + `cdylib`）：左键快速存箱、极速起床（三层自动包床 / 4 级熔炉 / 极速搭桥）。 |
| `rustmc-killtitle` | [crates/rustmc-killtitle](../crates/rustmc-killtitle/Cargo.toml) | 持久化击杀称号插件（`rlib` + `cdylib`）：4 阶击杀段位（`[新兵]`/`[悍将]`/`[精锐]`/`[战神]`）、聊天前缀、Tablist 排序团队、防重复 BedWars 统计与 `data/kill_titles.json` 持久化。 |
| `rustmc-owner-announcer` | [crates/rustmc-owner-announcer](../crates/rustmc-owner-announcer/Cargo.toml) | 服主与特邀玩家进服全服横幅播报插件（`rlib` + `cdylib`），配置驱动且支持 UUID 优先与大小写不敏感匹配。 |
| `rustmc-skins` | [crates/rustmc-skins](../crates/rustmc-skins/Cargo.toml) | SkinsRestorer 风格皮肤修复与实时 `/skin` 换肤插件（`rlib` + `cdylib`），纯 Rust TLS（`ureq` + `rustls`）、登录前缓存注入、后台异步去重拉取与全版本无副作用视觉刷新。 |
| `rustmc-integration-tests` | [crates/rustmc-integration-tests](../crates/rustmc-integration-tests/Cargo.toml) | 真实 TCP 端到端集成测试套件：内置多版本协议客户端 `MockMcClient`，覆盖 Protocol 47 握手、多玩家同步、BungeeCord、跨版本客户端、反作弊、起床战争+大厅、皮肤修复以及特色玩法插件。 |

### 1.2 依赖关系图

```mermaid
flowchart TD
    types["rustmc-types"]
    nbt["rustmc-nbt"]
    protocol["rustmc-protocol"]
    world["rustmc-world"]
    plugin["rustmc-plugin"]
    anticheat["rustmc-anticheat"]
    example["rustmc-example-plugin"]
    bwapi["rustmc-bedwars-api"]
    bedwars["rustmc-bedwars"]
    lobby["rustmc-lobby"]
    bwaddons["rustmc-bwaddons"]
    killtitle["rustmc-killtitle"]
    owner["rustmc-owner-announcer"]
    skins["rustmc-skins"]
    server["rustmc-server"]
    tests["rustmc-integration-tests"]

    types --> nbt
    protocol --> types
    protocol --> nbt
    world --> types
    world --> nbt
    plugin --> types
    anticheat --> types
    anticheat --> world
    example --> types
    example --> plugin
    bwapi --> types
    bwapi --> plugin
    bedwars --> types
    bedwars --> plugin
    bedwars --> bwapi
    lobby --> types
    lobby --> plugin
    lobby --> bwapi
    bwaddons --> types
    bwaddons --> plugin
    bwaddons --> bwapi
    killtitle --> types
    killtitle --> plugin
    killtitle --> bwapi
    owner --> types
    owner --> plugin
    skins --> types
    skins --> plugin

    server --> types
    server --> nbt
    server --> protocol
    server --> world
    server --> plugin
    server --> anticheat
    server --> example
    server --> bedwars
    server --> lobby
    server --> bwaddons
    server --> killtitle
    server --> owner
    server --> skins

    tests --> types
    tests --> protocol
    tests -. "dev-dependencies" .-> world
    tests -. "dev-dependencies" .-> plugin
    tests -. "dev-dependencies" .-> server
    tests -. "dev-dependencies" .-> anticheat
    tests -. "dev-dependencies" .-> example
    tests -. "dev-dependencies" .-> bwapi
    tests -. "dev-dependencies" .-> bedwars
    tests -. "dev-dependencies" .-> lobby
    tests -. "dev-dependencies" .-> bwaddons
    tests -. "dev-dependencies" .-> killtitle
    tests -. "dev-dependencies" .-> owner
    tests -. "dev-dependencies" .-> skins
```

---

## 2. Tokio 异步网络 I/O 与 20 TPS 游戏主循环

`Server::start`（[crates/rustmc-server/src/server.rs](../crates/rustmc-server/src/server.rs)）启动三个常驻异步任务，通过 `tokio::sync::watch` 通道协调停机顺序：

```mermaid
flowchart LR
    Listener["run_accept_loop (TcpListener + TCP_NODELAY)"] -->|"tokio::spawn"| Conn["connection::handle_connection (每连接独立任务)"]
    Conn <-->|"读写玩家/多世界/反作弊状态"| Inner["Arc<ServerInner>"]
    Tick["run_tick_loop (50ms / 20 TPS)"] -->|"worlds.tick_all / KeepAlive / AC Decay / Scheduler / Save"| Inner
    Lifecycle["lifecycle_handle (监听 shutdown_rx)"] -->|"踢出玩家 -> 等待循环结束 -> disable_all -> worlds.save_all"| Inner
```

### 2.1 连接接收循环（`run_accept_loop`）

监听端将 `std::net::TcpListener` 转为非阻塞 `tokio::net::TcpListener`。每个新接入的 TCP 连接都会立刻设置 `TCP_NODELAY = true`（禁用 Nagle 算法，减少 PvP 攻击包和移动包凑包引入的延迟抖动），随后交给独立的 `connection::handle_connection` 任务处理。

### 2.2 20 TPS 主循环（`run_tick_loop`）

主循环按 `1000 / performance.tps.max(1)` 毫秒（默认 `50 ms`）的周期推进，并配置 `MissedTickBehavior::Skip`，避免偶发抖动后连环补跑导致雪崩。每个 Tick 依次执行 6 个步骤：

1. **实时 TPS 计算**：用最近 20 个 Tick 的滑动窗口统计当前实际 TPS，写入 `ServerInner::tps`。
2. **多世界时间推进**：调用 `server.worlds.tick_all()`，原子递增各已加载世界的 `world_age` 以及对 `24_000` 取模的 `time_of_day`。
3. **周期性时间与保活同步**：
   - 每 `20` ticks（1 秒）：按每位玩家**当前所在世界**推送对应的 `TimeUpdate`。
   - 每 `200` ticks（10 秒）：核对上次 `KeepAlive` 回包时间，超过 `read_timeout_secs.max(30)` 秒则以 `"Timed out"` 断开；正常在线连接则发送新 `KeepAlive` 并记录发送时间戳，收到回包后刷新 Tab 列表延迟（`PlayerListAction::UpdateLatency`）。
4. **反作弊 VL 衰减**：调用 `server.anticheat.tick_decay(tick_count)`，按配置周期扣减在线玩家的违例分（VL），同时递减临时豁免 Tick（如火球跳、TNT 击飞后的宽限期）。
5. **插件调度与 Tick 事件**：调用 `server.scheduler.tick(tick_count, ...)` 执行延迟与周期任务（例如 `BedwarsManager::tick` 和 `LobbyRuntime` 定时刷新），接着在 `EventBus` 上派发 `ServerTickEvent { tick }`。
6. **定时存盘**：当 `server.persist_disk == true` 且 `auto_save_interval_secs > 0` 时，按周期调用 `server.worlds.save_all()` 将脏区块写回磁盘。

---

## 3. 跨版本接入与数据包生命周期（1.8.9–26.4+）

为了不让 30 个协议纪元的字段差异渗透到业务代码里，服务端内部一律操作规范化的 1.8.9 数据结构，所有版本适配都由每个连接独占的 `VersionTranslator` 在 I/O 边缘完成（参见 [crates/rustmc-protocol/src/multiversion/mod.rs](../crates/rustmc-protocol/src/multiversion/mod.rs) 与 [crates/rustmc-server/src/network/connection.rs](../crates/rustmc-server/src/network/connection.rs)）：

```mermaid
flowchart LR
    Client["Minecraft 客户端 (1.8.9 - 26.4+ / Proto 47..778+)"] <-->|"目标版本线格式 (扁平ID / 24段区块 / Network NBT)"| Trans["VersionTranslator + Config 阶段"]
    Trans <-->|"规范 Protocol 47 结构 (PlayServerbound / PlayClientbound)"| Core["rustmc-server Handler & ServerInner"]
    Core <-->|"AABB / BlockLookup / Tick"| AC["rustmc-anticheat (AnticheatEngine)"]
    Core <-->|"多世界 / 事件 / 服务"| Plugins["插件层 (BedWars / Lobby / Skins / Addons)"]
```

一条连接从建连到进入游戏大致走完 4 个阶段：

1. **Handshaking (`0x00 Handshake`)**：读取客户端协议号、服务器地址与 `next_state`。
   - **`Status`**：开启 `multiversion` 时，回应包会镜像客户端的协议号与版本名，避免多人列表里显示红叉（未开启则固定返回 `47 / "1.8.9"`）；随后触发 `ServerPingEvent` 并返回 `StatusResponse` / `Pong`。
   - **`Login`**：调用 `resolve_login_protocol` 结合 `[multiversion]` 中的 `min_protocol..=max_protocol` 和 `allow_future_protocols` 确定 `ProtocolVersion`，再创建 `VersionTranslator::with_legacy_pvp(version, cfg.multiversion.legacy_pvp_1_8)`。
   - **代理、认证与压缩**：先检验 BungeeCord 转发头和 `trusted_proxies` CIDR 白名单；若直连且 `online_mode = true`，执行 RSA-1024 + AES-128/CFB8 + Mojang SHA-1 会话校验；接着查重与检查在线人数上限，派发 `PlayerPreLoginEvent`（`rustmc-skins` 缓存命中时就在这一步直接把皮肤塞进 `profile.properties`，省去一次进服后刷新），按需启用 Zlib 压缩，最后按版本格式下发 `LoginSuccess`。
2. **`1.20.2+`（`>= 764`）Configuration 阶段**：等待客户端发来 `LoginAcknowledged` (`0x03`)，发送 `build_initial_config_packets` 构造的品牌、注册表（`RegistryData` / `KnownPacks`）与 `FinishConfiguration`，循环消费 `ClientInformation` 与 `minecraft:brand`，收到 `AcknowledgeFinishConfiguration` 后切入 `Play`。
3. **Play 入服序列与世界隔离**：
   - 依次下发 `JoinGame`（对 `1.9+` 客户端，当 `legacy_pvp_1_8 = true` 时由 `VersionTranslator` 附带 `generic.attack_speed = 1024.0` 关闭挥刀冷却）、`MC|Brand`、难度、出生点、能力、快捷栏、时间、血量、初始物品栏、所在世界的初始区块、全局 `PlayerListItem`、位置同步与 Tab 页眉页脚。
   - 只与**同一世界（`*other.world.read() == initial_world_name`）**内的在线玩家互发 `SpawnPlayer`，并通过 `send_world_entities_to` 推送当前世界里的 NPC、全息图、掉落物和怪物。
4. **Play 双向 `tokio::select!` 循环**：
   - 使用 `biased;` 优先监听 `disconnect_notify`，确保踢人或关服信号能及时冲刷缓冲并退出；
   - 将 `outbound_rx` 队列中的 `PlayClientbound` 经 `write_translated` 编码成目标版本帧批量写出；
   - 读取上行原始帧后交给 `translator.decode_play_serverbound` 归一化为 `PlayServerbound`，送入 `play::handler::handle_play_packet`。

---

## 4. 内核反作弊流水线

反作弊引擎（[crates/rustmc-anticheat/src/lib.rs](../crates/rustmc-anticheat/src/lib.rs)）通过 [crates/rustmc-server/src/anticheat_bridge.rs](../crates/rustmc-server/src/anticheat_bridge.rs) 直接嵌入在包分发链路里，不用额外序列化或发事件拦截：

- **直读世界视图**：`WorldManagerBlockLookup` 直接实现 `rustmc_anticheat::BlockLookup`，按玩家所在世界名查询 `WorldManager` 中的区块数据，获取地面碰撞顶面高度、液体（水/岩浆）、梯子/藤蔓和方块硬度，不需要额外拷贝区块。
- **包级挂载点**：
  - 移动包（`Player*`）→ `anticheat.check_movement(...)`
  - 攻击交互（`UseEntity::Attack`）→ `anticheat.check_attack(...)`（基于 1000ms `AabbSample` 历史环形缓冲做延迟补偿射线判定）
  - 挖掘包（`PlayerDigging`）→ `anticheat.check_dig(...)`
  - 放置包（`PlayerBlockPlacement`）→ `anticheat.check_block_place(...)`
  - 切槽包（`HeldItemChange`）→ `anticheat.check_held_slot(...)`
- **裁决流程（`process_violations`）**：先触发可取消的 `AnticheatViolationEvent` → 向有权限且未静音的管理员推送 `[反作弊]` 中文警报 → 根据 VL 阈值执行 `Cancel`（撤销挖掘/放置或攻击）、`Setback`（推送 `PlayerPositionAndLook` 拉回并调用 `anticheat.on_player_teleport` 同步状态），或在达到上限时触发 `AnticheatPunishEvent` 执行踢出/封禁。全部 14 项检测的细节见 [ANTICHEAT.md](./ANTICHEAT.md)。

---

## 5. 多世界、虚拟实体与跨 `cdylib` 插件架构

### 5.1 多世界隔离与差异回滚（`WorldManager` & `ArenaChangeTracker`）

- **`WorldManager`**：以世界名为键，在 `DashMap<String, Arc<World>>` 中管理多个独立世界（例如主大厅 `bw_lobby` 和多张并发运行的起床战争地图）。方块变更广播（`broadcast_world`）、实体可见性、声音和粒子都严格按世界隔离。
- **单连接切世界（`transfer_player_world`）**：玩家从大厅进入竞技场或赛后返回大厅时，`ServerInner` 在当前 TCP 连接内直接完成切换——先发旧世界玩家与虚拟实体的 `DestroyEntities` 和旧区块卸载包（`primary_bit_mask = 0`），更新玩家所在世界名与反作弊状态，再流式下发新世界区块与 `PlayerPositionAndLook`，最后同步新世界内的玩家与虚拟实体并触发 `PlayerWorldChangeEvent`。
- **轻量虚拟实体注册表（`entities.rs`）**：NPC（`NpcEntry`：`PlayerListItem` + `SpawnPlayer` + `EntityHeadLook`）、多行全息字（`HologramLineEntry`：隐身/小体型/Marker 标志的 `ArmorStand` 堆叠，垂直行距 `HOLOGRAM_LINE_SPACING = 0.28`）、掉落物（`DroppedItemEntry`）与召唤生物（`MobEntry`）都只维护在并发字典里，在数据包层同步给同世界玩家，避免为展示型实体跑完整生物 AI 循环。

### 5.2 跨动态库双总线与卸载安全（`EventBus` & `ServiceRegistry`）

Rust 本身没有稳定的跨编译单元 ABI，即使使用同一个 `rustc` 版本，Cargo 的 feature unification 也可能让宿主机和外部 `.so`/`.dylib`/`.dll` 对同一个结构体算出不同的 `std::any::TypeId`（SVH 哈希不同）。因此 `rustmc-plugin` 没有把 `TypeId` 当作跨库唯一键：

- **`EventBus`（`EventKey`）与 `ServiceRegistry`（`ServiceKey`）**：结合 `(dso_id, TypeId)` 与 `(type_name, size, align, abi_fingerprint)` 在同库与跨动态库间解析类型，保证宿主机和外部 `cdylib` 插件能够共享全部 **26 类**系统事件、**17 类** BedWars 事件以及 `Arc<dyn BedwarsApi>` 服务对象。
- **ABI 指纹与 `PINNED_LIBRARIES`**：加载外部共享库前，先核对 `rustmc_plugin_api_version` 与 `rustmc_plugin_abi_fingerprint`（覆盖编译器版本、编译参数和 SDK 源码哈希）。卸载时，`PluginManager::disable_all` 按启用逆序调用 `on_disable`，清理事件、指令、定时任务和服务并经 `DrainGate` 等待在途回调退出，再销毁插件实例；至于底层 `libloading::Library` 句柄，则刻意留在进程级 `PINNED_LIBRARIES` 中直到进程退出而不执行 `dlclose`——一旦某个跨库 `Arc` 或线程局部析构器稍晚释放，提前 `dlclose` 会直接把代码段映射卸掉导致崩溃，保持常驻反而是最稳妥的做法。

---

## 6. 线程安全、非阻塞广播与 Anvil `.mca` 持久化

### 6.1 并发与慢连接隔离

- **非阻塞有界出站通道（`mpsc::channel(4096)`）**：每个 `ConnectedPlayer` 持有一个容量为 `PLAYER_OUTBOUND_CAPACITY = 4096` 的异步有界队列。`ConnectedPlayer::send` 只调用非阻塞的 `try_send`，任何卡顿客户端或拥塞链路都不会反压拖慢 20 TPS 主循环或广播调用方。
- **细粒度并发结构**：`ServerInner::players`、`players_by_name`、`npcs`、`holograms`、`dropped_items`、`mobs`、`alerts_muted` 与 `World::chunks` 均采用 `DashMap` / `DashSet` 分片锁；`AnvilStorage` 为每个 `(region_x, region_z)` 维护独立文件锁；`EventBus::fire` 与 `TaskScheduler::tick` 在执行回调前都会先释放内部锁，避免回调里再次注册或触发事件引发重入死锁。

### 6.2 Anvil `.mca` 存储模型

[crates/rustmc-world/src/anvil.rs](../crates/rustmc-world/src/anvil.rs) 实现了与原版 Minecraft 1.8.9 兼容的 Anvil 区域文件读写：

1. **区域坐标映射**：每个 `.mca` 文件覆盖 `32 × 32 = 1024` 个区块，路径为 `<world_dir>/region/r.<rx>.<rz>.mca`，其中 `(rx, rz) = (chunk_x >> 5, chunk_z >> 5)`。
2. **8 KiB 文件头与 4 KiB 扇区对齐**：前 `4096` 字节为偏移/扇区数表，后 `4096` 字节为时间戳表；数据体以 Zlib（压缩类型 `2`，读取同时兼容 Gzip `1`）封装完整 `"Level"` 复合 NBT，覆写时支持就地复用空闲扇区。
3. **只读地图与测试隔离**：启用 `ServerBuilder::without_disk_persistence()` 或通过 `load_world_readonly` 加载地图时，服务端仍会从磁盘读取预制 `.mca` 地形，但在自动保存与停机阶段跳过写回，避免把大厅或竞技场模板地图改脏。
