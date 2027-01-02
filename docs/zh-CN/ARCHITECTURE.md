# a05777MC 系统架构设计

[English](../ARCHITECTURE.md) | **简体中文**

a05777MC（工作区 Cargo Crate 统一采用 `a05777mc-*` 命名）基于 Rust 和 Tokio 异步运行时构建。整个核心围绕一个直接的工程取舍展开：**内部状态模型统一锁定在 Minecraft 1.8.9（Protocol 47）**，把 1.8.9 到 26.4.1+ 的协议演进全部封装在连接边界的翻译层里。

这样做省掉了大量跨版本维护成本——世界区块、方块元数据、反作弊碰撞盒、插件事件和起床战争引擎都只面对同一套 1.8.9 结构，新旧客户端经过 `VersionTranslator` 后对上层完全透明。

## 1. 工作区分层与依赖关系

工作区共包含 22 个 Crate，逐一职责清单见 [README.zh-CN.md](../../README.zh-CN.md#工作区架构22-个-crate)。按依赖方向从底向上分为四层。

**基础与协议世界层**由 `a05777mc-types`、`a05777mc-nbt`、`a05777mc-protocol` 和 `a05777mc-world` 组成。前两个提供基础值类型、配置结构体与二进制 NBT；`a05777mc-protocol` 负责 Protocol 47 线协议、跨版本 `VersionTranslator` 及 BungeeCord 协议；`a05777mc-world` 承担 1.8.9 区块序列化、光照、多世界隔离、Anvil `.mca` 读写与四层大厅、18 张起床地图、4 张空岛战争地图和 5 张决斗竞技场的确定性生成。

**服务端核心与内置反作弊**包含 `a05777mc-anticheat` 与 `a05777mc-server`。`a05777mc-anticheat` 直接查询 `a05777mc-world` 方块数据做进程内物理预测检测；`a05777mc-server` 组合异步网络、20 TPS 主循环、`MojangSessionVerifier`、原生跨版本工作台（工作台/附魔台/铁砧）、反作弊桥接、虚拟实体注册表以及 CLI 入口。

**插件 SDK 与官方插件层**以 `a05777mc-plugin` 和 `a05777mc-bedwars-api` 为契约核心，前者定义跨 `cdylib` 的 `Plugin`、`EventBus`、`ServiceRegistry`、`ServerHandle` 与跨插件服务接口（`AuthApi`、`LobbyApi`、`DuelsApi`、`SkywarsApi`、`SocialApi`、`ModerationApi`、`ReplayApi`），后者抽离起床战争对外接口以避免扩展依赖引擎本体。13 个官方双模式插件支持静态注册兜底（其中 12 个默认启用、示例插件按需开启），也能编成动态库外部加载。

**端到端测试层**为 `a05777mc-integration-tests`，通过多版本 `MockMcClient` 对真实本地 TCP 端口运行协议、反作弊、玩法、登录验证、双语与动态库回归。

```mermaid
flowchart TD
    types["a05777mc-types"]
    nbt["a05777mc-nbt"]
    protocol["a05777mc-protocol"]
    world["a05777mc-world"]
    plugin["a05777mc-plugin"]
    anticheat["a05777mc-anticheat"]
    example["a05777mc-example-plugin"]
    bwapi["a05777mc-bedwars-api"]
    bedwars["a05777mc-bedwars"]
    skywars["a05777mc-skywars"]
    duels["a05777mc-duels"]
    lobby["a05777mc-lobby"]
    bwaddons["a05777mc-bwaddons"]
    killtitle["a05777mc-killtitle"]
    owner["a05777mc-owner-announcer"]
    skins["a05777mc-skins"]
    auth["a05777mc-auth"]
    social["a05777mc-social"]
    replay["a05777mc-replay"]
    moderation["a05777mc-moderation"]
    server["a05777mc-server"]
    tests["a05777mc-integration-tests"]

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
    skywars --> types
    skywars --> plugin
    skywars --> bwapi
    duels --> types
    duels --> plugin
    duels --> bwapi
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
    auth --> types
    auth --> plugin
    auth --> bwapi
    social --> types
    social --> plugin
    social --> bwapi
    replay --> types
    replay --> plugin
    replay --> bwapi
    moderation --> types
    moderation --> plugin

    server --> types
    server --> nbt
    server --> protocol
    server --> world
    server --> plugin
    server --> anticheat
    server --> example
    server --> bedwars
    server --> skywars
    server --> duels
    server --> lobby
    server --> bwaddons
    server --> killtitle
    server --> owner
    server --> skins
    server --> auth
    server --> social
    server --> replay
    server --> moderation

    tests --> types
    tests --> protocol
    tests -. "dev-dependencies" .-> world
    tests -. "dev-dependencies" .-> plugin
    tests -. "dev-dependencies" .-> server
    tests -. "dev-dependencies" .-> anticheat
    tests -. "dev-dependencies" .-> example
    tests -. "dev-dependencies" .-> bwapi
    tests -. "dev-dependencies" .-> bedwars
    tests -. "dev-dependencies" .-> skywars
    tests -. "dev-dependencies" .-> duels
    tests -. "dev-dependencies" .-> lobby
    tests -. "dev-dependencies" .-> bwaddons
    tests -. "dev-dependencies" .-> killtitle
    tests -. "dev-dependencies" .-> owner
    tests -. "dev-dependencies" .-> skins
    tests -. "dev-dependencies" .-> auth
    tests -. "dev-dependencies" .-> social
    tests -. "dev-dependencies" .-> replay
    tests -. "dev-dependencies" .-> moderation
```

## 2. Tokio 异步网络与 20 TPS 主循环

`Server::start`（[crates/a05777mc-server/src/server.rs](../../crates/a05777mc-server/src/server.rs)）启动三个常驻任务，并通过 `tokio::sync::watch` 协调停机顺序：

```mermaid
flowchart LR
    Listener["run_accept_loop (TcpListener + TCP_NODELAY)"] -->|"tokio::spawn"| Conn["connection::handle_connection (每连接独立任务)"]
    Conn <-->|"读写玩家/多世界/反作弊状态"| Inner["Arc<ServerInner>"]
    Tick["run_tick_loop (50ms / 20 TPS)"] -->|"worlds.tick_all / KeepAlive / AC Decay / Scheduler / Save"| Inner
    Lifecycle["lifecycle_handle (监听 shutdown_rx)"] -->|"踢出玩家 -> 等待循环结束 -> disable_all -> worlds.save_all"| Inner
```

### 2.1 连接接收循环

`run_accept_loop` 将 `std::net::TcpListener` 包装为异步监听端。每个新接入的 TCP 连接会立刻开启 `TCP_NODELAY = true`，关闭 Nagle 凑包以降低 PvP 攻击与移动包的延迟抖动，随后交给独立的 `connection::handle_connection` 任务处理。

### 2.2 20 TPS 主循环

`run_tick_loop` 按 `1000 / performance.tps.max(1)` 毫秒周期推进，默认 50 ms，并设置 `MissedTickBehavior::Skip` 防止抖动后连环追帧导致雪崩。每个 Tick 依次完成六项工作：

1. **计算实时 TPS**：按最近 20 个 Tick 的滑动窗口更新 `ServerInner::tps`。
2. **推进多世界时间**：调用 `worlds.tick_all()` 递增各已加载世界的 `world_age` 和对 `24_000` 取模的 `time_of_day`。
3. **周期性时间与保活同步**：每 20 ticks 按玩家当前所在世界推送 `TimeUpdate`；每 200 ticks 核对 `KeepAlive` 回包超时并发送新心跳，收到回包后刷新 Tab 列表延迟。
4. **反作弊 VL 衰减**：调用 `anticheat.tick_decay(tick_count)` 按周期扣减在线玩家违例分，同时递减火球/TNT 击飞后的临时豁免计数。
5. **插件调度与 Tick 事件**：驱动 `scheduler.tick(...)` 执行延迟与周期任务，并在 `EventBus` 上派发 `ServerTickEvent`。
6. **定时存盘**：开启磁盘持久化且 `auto_save_interval_secs > 0` 时，周期性调用 `worlds.save_all()` 将脏区块写回磁盘。

## 3. 跨版本接入、认证与数据包生命周期

每条连接独占一个 `VersionTranslator`（[crates/a05777mc-protocol/src/multiversion/mod.rs](../../crates/a05777mc-protocol/src/multiversion/mod.rs)），在 I/O 边缘完成与 1.8.9 内部结构的双向转换：

```mermaid
flowchart LR
    Client["Minecraft 客户端 (1.8.9 - 26.4.1+ / Proto 47..779+)"] <-->|"目标版本线格式 (扁平ID / 24段区块 / Network NBT)"| Trans["VersionTranslator + Config 阶段"]
    Trans <-->|"规范 Protocol 47 结构 (PlayServerbound / PlayClientbound)"| Core["a05777mc-server Handler & ServerInner"]
    Core <-->|"AABB / BlockLookup / Tick"| AC["a05777mc-anticheat (AnticheatEngine)"]
    Core <-->|"多世界 / 事件 / 服务"| Plugins["插件层 (BedWars / SkyWars / Duels / Lobby / Social / Replay / Moderation / Auth / Skins / Addons)"]
```

单条连接从建连到进入游戏的生命周期分为四个阶段，实现见 [crates/a05777mc-server/src/network/connection.rs](../../crates/a05777mc-server/src/network/connection.rs)。

### 3.1 Handshaking 与 Status

服务端先解析 `0x00 Handshake` 中的协议号与 `next_state`。遇到 `Status` 查询且开启多版本时，回应包会镜像客户端协议号与版本名，避免多人列表出现红叉，随后派发 `ServerPingEvent` 并返回响应。

### 3.2 Login、代理校验与正版认证

进入登录态后，连接层结合 `[multiversion]` 范围确定 `ProtocolVersion` 并构造 `VersionTranslator`。开启 BungeeCord 时校验来源 IP 是否命中 `trusted_proxies` CIDR 白名单；直连且 `online_mode = true` 时执行 RSA-1024 与 AES-128/CFB8 加密握手，并交由 `SessionVerifier` 验证会话。

CLI 启动默认装配内置的 [`MojangSessionVerifier`](../../crates/a05777mc-server/src/auth.rs)，通过纯 Rust TLS 请求 Mojang `hasJoined` 接口，支持 `prevent_proxy_connections` 和自定义 `session_server_url`。若以库方式调用 `ServerBuilder` 开启 `online_mode = true` 却未显式注入验证器，服务端会默认 fail-closed 拒绝未验证登录。校验通过后再检查在线人数上限、派发 `PlayerPreLoginEvent`（离线模式下 `a05777mc-auth` 在此阶段执行防爆破锁定与用户名大小写校验，`a05777mc-skins` 命中缓存时直接注入皮肤）、按需开启 Zlib 压缩并发送 `LoginSuccess`。

### 3.3 1.20.2+ Configuration 阶段

Protocol 764 及以上版本在收到 `LoginAcknowledged` 后进入配置态，下发品牌、`KnownPacks`、各版本所需 `RegistryData` 和 `FinishConfiguration`，收到客户端 `AcknowledgeFinishConfiguration` 后切入 Play。

### 3.4 Play 同步与双向 `select!` 循环

进入 Play 后依次下发 `JoinGame`（1.9+ 客户端按需附带 `generic.attack_speed = 1024.0`）、出生点、能力、初始背包、所在世界区块和同世界玩家/虚拟实体。随后进入带 `biased;` 的 `tokio::select!` 循环，优先响应停机或踢出通知，同时异步收发经 `VersionTranslator` 编码与解码的 Play 帧。

## 4. 内置反作弊流水线

基础内置反作弊（[crates/a05777mc-anticheat/src/lib.rs](../../crates/a05777mc-anticheat/src/lib.rs)）经由 [crates/a05777mc-server/src/anticheat_bridge.rs](../../crates/a05777mc-server/src/anticheat_bridge.rs) 直接挂接在服务端数据包处理路径上，不引入额外序列化开销。

`WorldManagerBlockLookup` 直接按玩家所在世界名查询 `WorldManager` 区块数据，读取方块碰撞高度、液体、梯子和硬度，无需复制区块。Play 分发器在移动、攻击、挖掘、放置与切槽五个入口分别调用 `AnticheatEngine` 对应检测。

一旦检出违例，`process_violations` 先派发可取消的 `AnticheatViolationEvent`，随后按 `ServerConfig.language` 通过 `CheckType::localized_name` 与 `CheckViolation::format_staff_alert_localized` 向有权限且未静音的管理员发送中/英文警报，再按 VL 区间决定 `Cancel`、`Setback` 或触发 `AnticheatPunishEvent` 执行踢出/封禁。详细局限性与检测项见 [ANTICHEAT.md](./ANTICHEAT.md)。

## 5. 多世界、虚拟实体与跨 `cdylib` 架构

### 5.1 多世界隔离与轻量虚拟实体

`WorldManager` 用 `DashMap<String, Arc<World>>` 按世界名管理多个独立世界，方块广播、实体可见性、音效与粒子均严格限定在同一世界内。玩家从主大厅进入竞技场或赛后返回时，`transfer_player_world` 直接在原 TCP 连接内卸载旧世界实体和区块，更新世界名与反作弊状态，再下发新世界区块与实体并触发 `PlayerWorldChangeEvent`。

展示型与轻量交互实体不跑完整生物 AI，而是在 [crates/a05777mc-server/src/entities.rs](../../crates/a05777mc-server/src/entities.rs) 中由并发字典管理并直接在发包层同步：包括 NPC、多行 `ArmorStand` 全息字（行距 `0.28`）、掉落物与召唤生物。赛后地图恢复借助 `ArenaChangeTracker` 按变动表增量回滚，无需重读 `.mca` 文件。

### 5.2 跨动态库总线与卸载安全

宿主机与外部 `.so`/`.dylib`/`.dll` 之间可能因 Cargo feature unification 算出不同的 `TypeId`，因此 `EventBus` 与 `ServiceRegistry` 改用类型名、内存布局与 ABI 指纹做跨库解析，支持共享全部 27 类系统事件、17 类 BedWars 事件及跨插件服务接口（`BedwarsApi`、`AuthApi`、`LobbyApi`、`DuelsApi`、`SkywarsApi`、`SocialApi`、`ModerationApi`、`ReplayApi`）。动态库加载时的 ABI 指纹校验以及卸载阶段将 `libloading::Library` 保留在 `PINNED_LIBRARIES` 中不调用 `dlclose` 的原因，完整见 [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-动态插件的-abi-与卸载安全)。

## 6. 并发模型与 Anvil `.mca` 持久化

### 6.1 慢连接隔离与细粒度锁

每个 `ConnectedPlayer` 持有容量为 `4096` 的有界出站通道 `mpsc::channel(4096)`，写包路径仅执行非阻塞 `try_send`，单个卡顿客户端不会反压拖慢 20 TPS 主循环。

玩家表、虚拟实体表、静音列表与区块映射均采用 `DashMap` / `DashSet` 分片锁；`AnvilStorage` 按 `(region_x, region_z)` 维护独立文件锁；`EventBus::fire` 和 `TaskScheduler::tick` 在调用插件回调前都会先释放内部锁，避免回调重入造成死锁。

### 6.2 Anvil `.mca` 存储模型

[crates/a05777mc-world/src/anvil.rs](../../crates/a05777mc-world/src/anvil.rs) 实现了与原版 1.8.9 兼容的 Anvil 区域文件格式：

1. **区域坐标映射**：每个 `.mca` 文件覆盖 32 × 32 共 1024 个区块，路径为 `<world_dir>/region/r.<rx>.<rz>.mca`，其中 `rx = chunk_x >> 5`、`rz = chunk_z >> 5`。
2. **文件头与扇区对齐**：前 4096 字节存偏移与扇区数表，后 4096 字节存时间戳表；区块体使用 Zlib 压缩（读取同时兼容 Gzip）封装完整 `"Level"` 复合 NBT，按 4 KiB 扇区对齐并支持复用空闲扇区。
3. **只读地图模式**：使用 `ServerBuilder::without_disk_persistence()` 或 `load_world_readonly` 加载预制地图时，服务端只读取磁盘 `.mca` 而在自动保存和停机时跳过写回，防止模板地图被写脏。
