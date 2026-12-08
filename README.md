# RustMC

[![License: AGPL v3](https://img.shields.io/badge/License-AGPLv3-blue.svg)](https://www.gnu.org/licenses/agpl-3.0)

RustMC 是一个用 Rust 和 Tokio 编写的 Minecraft 服务端与起床战争引擎。

服务端内部统一按照 **Minecraft 1.8.9（Protocol 47）** 的方块、物品和实体状态模型运行，但并不局限于旧版客户端——我们在网络层直接内置了 **1.8.9–26.4+（Protocol 47–778+）** 的双向协议转换器，不需要架设 ViaVersion 代理即可同时接入各版本 Java 客户端。在此基础上，仓库还包含嵌入式反作弊、多世界 Anvil `.mca` 存储、BungeeCord/Waterfall 代理转发、支持动态库（`cdylib`）的插件 SDK，以及一套可以直接跑起来的大厅、70+ 实景地图和起床战争玩法插件。

之所以把内核锚定在 1.8.9，是出于实用考虑：竞技类小游戏（尤其是起床战争）的战斗与方块手感以 1.8.9 为事实标准，把所有版本差异收敛到连接边界的翻译层里，世界存储、反作弊和插件逻辑只需要面对一套稳定的模型，维护成本低得多。

---

## 主要能力

- **跨版本直连（`1.8.9`–`26.4+` / Protocol `47`–`778+`）**
  `rustmc-protocol` 中的 `VersionTranslator` 覆盖了 30 个协议纪元并支持前瞻兼容更高协议号。对于 1.8.9 客户端直接走原生帧编解码；对于新版本客户端则自动处理 `1.20.2+`（`>= 764`）Configuration 阶段、24 截面 `ChunkDataAndUpdateLight`（`y = -64..319`）、`1.20.3+` 匿名 Network NBT 文本组件、`1.20.5+` Data Components 物品格式以及方块/物品扁平化映射。给 `1.9+` 客户端发 `JoinGame` 时，会自动附带 `generic.attack_speed = 1024.0`，还原 1.8.9 的无冷却挥刀节奏。

- **内核级反作弊（`rustmc-anticheat`）**
  直接挂在服务端数据包解码与 Tick 管线里，包含 14 项可独立开关与调参的检测：`Fly`、`Speed`、`NoFall`、`Phase`、`Timer`、`Step`、`Velocity`、`Reach`、`KillAura`、`AutoClicker`、`Scaffold`、`FastBreak`、`BedFucker` 和 [`BadPackets`](./docs/ANTICHEAT.md)（已兼容 `1.21.11` / `774` 新增的 `dig_status::STAB = 7`）。内置 1000ms 历史位置 AABB 延迟补偿、3D DDA 隔墙挖床射线校验、中文 `[反作弊]` 实时警报以及 `/ac` 管理指令。

- **多竞技场起床战争与主大厅（`rustmc-bedwars` + `rustmc-lobby`）**
  - 仓库收录并校准了 **70 张真实 Hypixel 1.8.9 BedWars `.mca` 地图**（36 张单/双人图、30 张三/四人图、4 张 Dreams 4v4 / Capture 图）与原创 `Invasion`，总计 **71 个竞技场世界、139 份房间配置**（含 2 份极速起床配置）；另带 [bw_lobby](maps/bw_lobby) 主大厅，内设 **7 个中文实时人数 NPC** 与东侧 11 阶螺旋跑酷（`y = 65..=75` + 顶层 3×3 观景台）。
  - 支持 `Solo`、`Doubles`、`Trios`、`Quads`、`4v4` 以及特殊玩法 `rush`（极速起床）。所有竞技场世界均在首个玩家进入时按需惰性加载，空闲房间跳过完整 Tick，赛后通过差异表执行 $O(\Delta)$ 方块回滚，不需要重载 `.mca` 文件。
  - 局内完整提供 8 分类中文商店与可持久化快捷购买、4 阶可降级工具与永久护甲、团队升级与 3 槽 FIFO 陷阱队列，以及火球、TNT、搭路蛋、紧凑防御塔、床虱、梦境守护者、魔法牛奶、海绵、隐身药水、金苹果等 10 种战术道具。

- **四个内置特色与运营插件**
  - **[`rustmc-bwaddons`](docs/SPECIAL_PLUGINS.md)**：提供局内左键箱子/末影箱的**快速存箱**，以及**极速起床**（开局三层自动包床、4 级满熔炉、左键空气开关极速搭桥）。相比常见的 Java 同类插件，这里刻意砍掉了 QQ 群机器人提醒，避免服务端引入外部 IM 协议和阻塞风险。
  - **[`rustmc-killtitle`](docs/SPECIAL_PLUGINS.md)**：持久化 4 阶击杀段位称号（`[新兵]` / `[悍将]` / `[精锐]` / `[战神]`）、防重复聊天前缀、Tablist 排序团队（进入起床战争对局时自动让位给队伍前缀）与升级全服播报。
  - **[`rustmc-owner-announcer`](docs/SPECIAL_PLUGINS.md)**：按配置为服主或特邀玩家定制进服全服横幅。
  - **[`rustmc-skins`](docs/SPECIAL_PLUGINS.md)**：SkinsRestorer 风格的离线皮肤修复与实时 `/skin` 换肤，使用纯 Rust TLS（`ureq` + `rustls`），缓存命中直接在登录前注入，未命中走后台异步拉取并支持 `1.8.9–26.4+` 实时刷新。

- **跨 `cdylib` 插件系统与 `BedwarsApi`**
  Rust 跨动态库加载时，`TypeId` 会受 Cargo feature unification 影响而失配。`rustmc-plugin` 中的 `EventBus` 与 `ServiceRegistry` 改用 `(type_name, size, align)` 结合 ABI 指纹解析类型，因此外部编译的 `.so`/`.dylib`/`.dll` 也能与主程序安全共享 26 类系统事件、17 类 BedWars 事件，以及 `Arc<dyn BedwarsApi>` 扩展接口。

- **异步网络与 BungeeCord 支持**
  每个连接运行在独立的 Tokio 任务中，出站经由有界通道 `mpsc::channel(4096)` 非阻塞投递，单个慢连接不会拖慢 20 TPS 主循环。BungeeCord 侧支持 3 段、4 段（含皮肤属性）及 `\0FML\0` 握手、`trusted_proxies` CIDR 白名单，以及全部 `"BungeeCord"`（`1.13+` 自动转 `"bungeecord:main"`）子通道。

---

## 工作区结构（16 个 Crate）

| Crate | 说明 | 路径 |
| :--- | :--- | :--- |
| `rustmc-types` | 坐标、方块状态、物品槽位、聊天组件、玩家档案、`NpcSpec`/`HologramSpec` 与 `ServerConfig`。 | [crates/rustmc-types](crates/rustmc-types) |
| `rustmc-nbt` | 二进制 NBT（Modified UTF-8、Gzip/Zlib、递归深度保护）与 SNBT 格式化。 | [crates/rustmc-nbt](crates/rustmc-nbt) |
| `rustmc-protocol` | Protocol 47 编解码、`PacketCodec`、`MinecraftStream`、`VersionTranslator`（1.8.9–26.4+，含骑乘/下马翻译）、Configuration 阶段与 BungeeCord 协议。 | [crates/rustmc-protocol](crates/rustmc-protocol) |
| `rustmc-world` | 区块截面、1.8.9 非交错序列化、光照传播、`WorldManager`、`ArenaChangeTracker`、`Schematic`、`hypixel_importer`、`map_builder` 与 `.mca` 存储。 | [crates/rustmc-world](crates/rustmc-world) |
| `rustmc-anticheat` | 内核反作弊引擎（14 项物理/战斗/交互/BedFucker 检测、AABB 延迟补偿、DDA 射线、击退豁免与中文警报）。 | [crates/rustmc-anticheat](crates/rustmc-anticheat) |
| `rustmc-plugin` | 插件 SDK：`Plugin`、`PluginManager`、`declare_plugin!`、`EventBus`、`ServiceRegistry`、`CommandRegistry`、`TaskScheduler`、`BungeeApi`、`ServerHandle` 与 `MockServerHandle`。 | [crates/rustmc-plugin](crates/rustmc-plugin) |
| `rustmc-example-plugin` | `rlib` + `cdylib` 双模式示例插件（基岩保护、入服标题、`/hub`、`/bcinfo`、`/welcome` 与定时心跳）。 | [crates/rustmc-example-plugin](crates/rustmc-example-plugin) |
| `rustmc-bedwars-api` | 起床战争对外契约（`BedwarsApi`、17 类 `Bedwars*Event`、10 组扩展钩子与统计模型）。 | [crates/rustmc-bedwars-api](crates/rustmc-bedwars-api) |
| `rustmc-bedwars` | 多竞技场起床战争引擎（`rlib` + `cdylib`），支持 139 份房间配置按需加载与全中文界面。 | [crates/rustmc-bedwars](crates/rustmc-bedwars) |
| `rustmc-lobby` | 主大厅插件（`rlib` + `cdylib`），负责 7 个中文 NPC、全息图、模式选择器 GUI、计分板与大厅保护。 | [crates/rustmc-lobby](crates/rustmc-lobby) |
| `rustmc-bwaddons` | 起床战争玩法扩展（`rlib` + `cdylib`：快速存箱与极速起床）。 | [crates/rustmc-bwaddons](crates/rustmc-bwaddons) |
| `rustmc-killtitle` | 持久化击杀称号插件（`rlib` + `cdylib`：`[新兵]`..`[战神]` 4 阶称号、聊天前缀与 Tablist 排序）。 | [crates/rustmc-killtitle](crates/rustmc-killtitle) |
| `rustmc-owner-announcer` | 服主与特邀玩家进服横幅播报插件（`rlib` + `cdylib`）。 | [crates/rustmc-owner-announcer](crates/rustmc-owner-announcer) |
| `rustmc-skins` | 正版皮肤修复与实时 `/skin` 换肤插件（`rlib` + `cdylib`，纯 Rust TLS、磁盘缓存与后台去重拉取）。 | [crates/rustmc-skins](crates/rustmc-skins) |
| `rustmc-server` | 异步服务端核心库（`ServerBuilder`/`Server`/`RunningServer`）、20 TPS 主循环、`anticheat_bridge`、虚拟实体注册表与 `rustmc-server` 可执行入口。 | [crates/rustmc-server](crates/rustmc-server) |
| `rustmc-integration-tests` | 基于多版本 `MockMcClient` 的真实 TCP 端到端测试套件，覆盖 Protocol 47、跨版本、反作弊、BedWars+大厅、139 房间、皮肤与特色插件。 | [crates/rustmc-integration-tests](crates/rustmc-integration-tests) |

---

## 快速开始

### 1. 构建工作区

```bash
cargo build --workspace
```

### 2. 启动服务端

首次运行如果找不到配置文件，服务端会自动按默认值生成一份 `server.toml`；更建议先复制带完整中文注释的 [server.toml.example](server.toml.example) 再按需调整。如果只是在本地用离线客户端测试，记得先把 `[network]` 下的 `online_mode` 改为 `false`，否则会尝试走 Mojang 正版校验。

在工作区根目录直接启动时，只要对应的配置文件（[config/lobby.toml](config/lobby.toml)、[config/bedwars/bedwars.toml](config/bedwars/bedwars.toml)、[config/bwaddons.toml](config/bwaddons.toml)、[config/owner_announcer.toml](config/owner_announcer.toml)、[config/skins.toml](config/skins.toml)）和 [maps/bw_lobby](maps/bw_lobby) 存在，`rustmc-server` 会自动启用全部 7 个内置兜底插件。如果 `plugins/` 目录下已经放了同 ID 的 `.so`/`.dylib`/`.dll`，服务端会优先加载外部动态库并跳过内置版本。

```bash
cp server.toml.example server.toml
cargo run -p rustmc-server -- --config server.toml
```

全部 21 个 CLI 启动参数（定义见 [crates/rustmc-server/src/main.rs](crates/rustmc-server/src/main.rs)）：

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--config <PATH>` | `server.toml` | 服务端主配置文件路径（不存在时自动生成默认配置）。 |
| `--bind <ADDR>` | 配置文件值 | 覆盖 TCP 监听地址（例如 `0.0.0.0:25565`）。 |
| `--bungeecord` | `false` | 启用 BungeeCord IP 转发，并自动把 `network.online_mode` 设为 `false`。 |
| `--world-gen <TYPE>` | 配置文件值 | 覆盖默认世界生成器类型（`flat`、`void`、`empty`、`default`）。 |
| `--world-dir <PATH>` | 配置文件值 | 覆盖默认主世界的 Anvil 存储目录。 |
| `--plugins-dir <DIR>` | 配置文件值 | 覆盖动态插件目录路径。 |
| `--log-level <LEVEL>` | `info` | 日志过滤级别（`error`、`warn`、`info`、`debug`、`trace`）。 |
| `--no-example-plugin` | `false` | 禁用内置的兜底 `ExamplePlugin`。 |
| `--no-bedwars` | `false` | 禁用内置的兜底 `BedwarsPlugin`。 |
| `--no-bwaddons` | `false` | 禁用内置的兜底 `BwAddonsPlugin`。 |
| `--no-lobby` | `false` | 禁用内置的兜底 `LobbyPlugin`。 |
| `--bedwars-config <PATH>` | `config/bedwars/bedwars.toml` | 指定起床战争全局配置文件路径（同时用于定位 `config/bedwars/` 目录）。 |
| `--bwaddons-config <PATH>` | `config/bwaddons.toml` | 指定 `BwAddonsPlugin` 配置文件路径。 |
| `--lobby-config <PATH>` | `config/lobby.toml` | 指定主大厅配置文件路径。 |
| `--no-killtitle` | `false` | 禁用内置的兜底 `KillTitlePlugin`。 |
| `--no-owner-announcer` | `false` | 禁用内置的兜底 `OwnerAnnouncerPlugin`。 |
| `--killtitle-data <PATH>` | `data/kill_titles.json` | 指定 `KillTitlePlugin` 持久化击杀数据的 JSON 路径。 |
| `--owner-announcer-config <PATH>` | `config/owner_announcer.toml` | 指定 `OwnerAnnouncerPlugin` 配置文件路径。 |
| `--no-skins` | `false` | 禁用内置的兜底 `SkinsPlugin`。 |
| `--skins-config <PATH>` | `config/skins.toml` | 指定 `SkinsPlugin` 配置文件路径。 |
| `--skins-data <PATH>` | `data/skins_cache.json` | 指定 `SkinsPlugin` 皮肤缓存与玩家绑定的 JSON 路径。 |

> 如果只想开一个干净的基础世界做协议或地形测试，加上 `--no-bedwars --no-lobby`（按需再加上 `--no-killtitle --no-owner-announcer --no-skins`）即可。

### 3. 在 BungeeCord / Waterfall 后运行

1. 在 BungeeCord `config.yml` 中开启 `ip_forward: true` 和 `online_mode: true`。
2. 在 RustMC 的 `server.toml` 中设置 `network.online_mode = false`、`bungeecord.enabled = true`，并收紧 `bungeecord.trusted_proxies`；或者直接通过 CLI 启动：
   ```bash
   cargo run -p rustmc-server -- --bind 127.0.0.1:25566 --bungeecord
   ```
3. 生产环境一定不要把开启了 `online_mode = false` 的后端端口暴露到公网，务必结合系统防火墙只放行代理机 IP。详细配置见 [BungeeCord 部署与开发者指南](docs/BUNGEECORD.md)。

### 4. 编译并加载全部 7 个动态 `cdylib` 插件

```bash
# 编译全部 7 个动态库插件（macOS 扩展名为 .dylib，Windows 为 .dll）
cargo build --release --lib -p rustmc-example-plugin -p rustmc-bedwars -p rustmc-lobby -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins

mkdir -p plugins
cp target/release/librustmc_{example_plugin,bedwars,lobby,bwaddons,killtitle,owner_announcer,skins}.so plugins/

# 关掉所有内置兜底插件，确认服务端纯靠 plugins/ 下的动态库完成加载与跨库协作
cargo run -p rustmc-server -- --no-example-plugin --no-bedwars --no-bwaddons --no-lobby --no-killtitle --no-owner-announcer --no-skins
```

### 5. 运行测试与 Clippy 检查

动态加载相关的测试会直接去 `target/debug/` 找编译好的共享库，所以跑全量测试前需要先编译全部 7 个插件库：

```bash
cargo build --lib -p rustmc-example-plugin -p rustmc-bedwars -p rustmc-lobby -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

---

## 指令列表

### 服务端核心指令（19 条，[crates/rustmc-server/src/commands.rs](crates/rustmc-server/src/commands.rs)）

控制台与 OP 默认拥有全部权限：

| 指令 | 别名 | 用法 | 权限节点 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `/help` | `?` | `/help [command]` | 无 | 列出可用指令或查看单条指令用法。 |
| `/list` | `who`, `online` | `/list` | 无 | 显示在线人数及每位玩家的客户端版本号。 |
| `/plugins` | `pl` | `/plugins` | 无 | 列出已加载插件名称与版本。 |
| `/version` | `ver`, `about` | `/version` | 无 | 显示 RustMC 版本、支持的协议区间与当前客户端协议号。 |
| `/say` | — | `/say <message>` | `rustmc.command.say` | 向全服广播服务端消息。 |
| `/tell` | `msg`, `w` | `/tell <player> <message>` | 无 | 向指定在线玩家发私聊。 |
| `/gamemode` | `gm` | `/gamemode <mode> [player]` | `rustmc.command.gamemode` | 切换自身或指定玩家的游戏模式。 |
| `/tp` | `teleport` | `/tp [target] <dest \| x y z>` | `rustmc.command.tp` | 将玩家传送到目标玩家或坐标。 |
| `/time` | — | `/time <set\|add\|query> [value]` | `rustmc.command.time` | 查询或修改当前世界时间。 |
| `/setblock` | — | `/setblock <x> <y> <z> <block> [meta]` | `rustmc.command.setblock` | 在指定坐标放置方块。 |
| `/give` | — | `/give <player> <item_id> [count] [damage]` | `rustmc.command.give` | 给予玩家指定物品堆叠。 |
| `/kick` | — | `/kick <player> [reason]` | `rustmc.command.kick` | 踢出指定在线玩家。 |
| `/op` | — | `/op <player>` | `rustmc.command.op` | 授予玩家 OP 权限。 |
| `/deop` | — | `/deop <player>` | `rustmc.command.deop` | 撤销玩家 OP 权限。 |
| `/stop` | `shutdown` | `/stop` | `rustmc.command.stop` | 保存全部已加载世界、卸载插件并退出服务端。 |
| `/tps` | — | `/tps` | 无 | 查看当前实时 TPS。 |
| `/save-all` | `save` | `/save-all` | `rustmc.command.save` | 立即将所有已加载世界的脏区块写入 `.mca` 文件。 |
| `/bungee` | — | `/bungee <connect <server> [player] \| servers \| server \| count <server>>` | `rustmc.command.bungee` | 借由在线玩家连接发送 BungeeCord 代理插件消息。 |
| `/ac` | `anticheat` | `/ac <status \| alerts \| violations <player> \| exempt <player> [on\|off] \| reset <player> \| toggle <check> \| reload>` | `rustmc.anticheat.admin` | 查看反作弊状态、开关实时警报、查删 VL、豁免与热重载配置。 |

### 内置插件指令

| 指令 | 别名 | 所属插件 | 权限节点 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `/bw` | `bedwars` | `rustmc-bedwars` | 玩家子命令无 / 管理需 `rustmc.bedwars.admin` | 起床战争命令：`join [mode\|arena]`（支持 139 个房间、`4v4`/`rush` 与前缀匹配）、`leave`、`rejoin`、`stats`、`quickbuy`、`shop`、`upgrades`、`shout`、`list [页码\|模式]`（12 条分页）、`forcestart`、`forcestop`、`admin <reload\|enable\|disable\|setlobby>`（详见 [BEDWARS.md](docs/BEDWARS.md)）。 |
| `/lobby` | `l` | `rustmc-lobby` | 无 | 退出当前竞技场并返回主大厅，重置快捷栏与计分板；同插件另单独注册了 `/hub` 主指令（覆盖 `ExamplePlugin` 的同名指令）。 |
| `/npc` | — | `rustmc-lobby` | `rustmc.lobby.admin` | 大厅 NPC 管理：`/npc <list \| reload \| tp <id>>`。 |
| `/setlobby` | — | `rustmc-lobby` | `rustmc.lobby.admin` | 将执行者当前坐标写回 [config/lobby.toml](config/lobby.toml) 作为主大厅出生点。 |
| `/bcinfo` | `bungeeinfo` | `rustmc-example-plugin` | `rustmc.command.bungee` | 查询 BungeeCord 当前子服名与代理服务器列表。 |
| `/welcome` | — | `rustmc-example-plugin` | 无 | 发送一条带点击建议与悬停提示的富文本消息。 |
| `/skin` | `sr`, `skins` | `rustmc-skins` | 玩家子命令无 / 管理需 `rustmc.skins.admin` | 皮肤修复与换肤：`/skin <玩家名 \| update \| clear [玩家] \| set <玩家> <皮肤名> \| reload>`。 |

---

## 文档索引

- [系统架构设计](docs/ARCHITECTURE.md) — 16 个 Crate 的依赖关系、Tokio 网络与 20 TPS 主循环、跨版本与反作弊管线、多世界与虚拟实体、跨 `cdylib` 总线和 Anvil `.mca` 持久化。
- [Minecraft 1.8.9 (Protocol 47) 线协议规范](docs/PROTOCOL_1_8_9.md) — 状态机、VarInt/Position 打包、非交错 ChunkData、Zlib/AES-CFB8 与完整数据包表。
- [核心层多版本兼容指南（`1.8.9`–`26.4+`）](docs/MULTIVERSION.md) — 30 个协议纪元、`VersionTranslator`、`1.20.2+` Configuration 阶段、24 截面区块转换、Network NBT、1.8.9 PvP 攻速与骑乘/下马双向翻译。
- [内核反作弊指南（`rustmc-anticheat`）](docs/ANTICHEAT.md) — 14 项检测原理与阈值、1000ms 延迟补偿、VL 处罚阶梯、`/ac` 指令与插件豁免接口。
- [起床战争引擎指南（`rustmc-bedwars`）](docs/BEDWARS.md) — 139 份房间配置惰性加载与空闲跳过、对局阶段、熔炉、8 分类商店与快捷购买、团队升级与 FIFO 陷阱、10 种战术道具、$O(\Delta)$ 回滚及 `/bw` 命令参考。
- [特色玩法与运营插件指南](docs/SPECIAL_PLUGINS.md) — `rustmc-bwaddons`、`rustmc-killtitle`、`rustmc-owner-announcer` 与 `rustmc-skins` 的实现细节、配置项与动态库部署方式。
- [BedWars 扩展开发指南（`rustmc-bedwars-api`）](docs/BEDWARS_API.md) — 通过 `ServiceRegistry` 获取 `Arc<dyn BedwarsApi>`、17 类事件、10 组扩展钩子、特殊玩法辅助方法与完整 Addon 示例。
- [主大厅与 70+ Hypixel 地图资产指南](docs/LOBBY_AND_MAPS.md) — 70 张真实 Hypixel 1.8.9 地图、`import_hypixel_maps` 导入器、`bw_lobby`（7 NPC 与东侧 11 阶螺旋跑酷）、模式选择器 GUI 及 139 房间完整性校验。
- [BungeeCord / Waterfall 部署与开发者指南](docs/BUNGEECORD.md) — 代理配置、CIDR 与防火墙安全清单、`\0` 握手格式、`"BungeeCord"` 子通道表与 `BungeeApi` 示例。
- [插件开发教程（Plugin SDK）](docs/PLUGIN_DEVELOPMENT.md) — `Plugin` trait、静态与动态 `cdylib` 插件、`ServiceRegistry`、`EventBus`（26 类系统事件）、指令与权限、调度器、`ServerHandle` 接口、`MockServerHandle` 与 ABI 安全注意事项。
- [配置参考指南](docs/CONFIGURATION.md) — `server.toml`、`lobby.toml`、`bedwars.toml`、`bwaddons.toml`、`owner_announcer.toml` 与 `skins.toml` 完整字段说明，以及 `server.properties` 迁移方法。
- [测试与验证指南](docs/TESTING.md) — 16 个 Crate 与 7 个动态库的单元/资产/TCP 端到端测试矩阵，以及真实 `1.8.9–26.4+` 客户端和 BungeeCord 联调步骤。

---

## 许可证

RustMC 源代码采用 **GNU Affero General Public License v3.0（`AGPL-3.0-only`）** 发布，完整条款见根目录 [LICENSE](LICENSE)。

> **第三方地图资产说明**：`maps/` 目录下收录的第三方地图遵循各自原作者的许可协议与出处声明（例如 NetherGames 资产采用 CC BY 4.0，详见 [maps/SOURCES.md](maps/SOURCES.md)），不自动并入本项目的 AGPL-3.0 源码授权范围。
