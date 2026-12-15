# a05777MC

[![License: AGPL v3](https://img.shields.io/badge/License-AGPLv3-blue.svg)](https://www.gnu.org/licenses/agpl-3.0)
[![Release](https://img.shields.io/github/v/release/a0571145/a05777MC)](https://github.com/a0571145/a05777MC/releases/latest)
[![Website](https://img.shields.io/badge/Website-rustmc.dev-blue)](https://rustmc.dev)

[English](README.md) | **简体中文**

- **在线测试服**（Java `1.8.9`–`26.4+` 直连）：`test.rustmc.dev`
- **项目官网**：[rustmc.dev](https://rustmc.dev)
- **预编译发行包**：[GitHub Releases](https://github.com/a0571145/a05777MC/releases/latest)（Linux & Windows x86_64）

a05777MC 是一个用 Rust 和 Tokio 编写的 Minecraft 服务端与起床战争引擎。仓库内所有工作区 Cargo Crate、可执行文件与内置插件均统一使用 `a05777mc-*` 前缀（导出的插件 FFI 符号使用 `a05777mc_*` 前缀）。

服务端内部统一按 **Minecraft 1.8.9（Protocol 47）** 的方块、物品和实体模型运行，同时在网络边缘内置了 **1.8.9–26.4+（Protocol 47–778+）** 双向协议翻译器，不需要额外架设 ViaVersion 代理即可直接接入各版本 Java 客户端。在此之上，仓库自带正版会话校验（含零外部依赖的纯 Rust 26.4 Login 加密）、基础内置反作弊、多世界 Anvil `.mca` 存储、BungeeCord/Waterfall 转发、`cdylib`/`rlib` 双模式插件 SDK，以及一套开箱可跑的主大厅、**18 张 100% 原创程序化构建的起床战争地图（36 份模式配置）**与完整起床战争引擎。

把内核锚定在 1.8.9 主要是出于实用考量：起床战争这类竞技小游戏的战斗与方块手感以 1.8.9 为事实标准，把版本差异全部收敛在连接层的翻译器里，世界存储、反作弊和插件逻辑就只需维护一套稳定的数据结构。

## 主要能力

**跨版本直连（1.8.9–26.4+）**
`a05777mc-protocol` 中的 `VersionTranslator` 覆盖 30 个协议纪元，并在开启 `allow_future_protocols` 后向前兼容更高协议号。1.8.9 客户端直接走原生帧编解码；新版本客户端由连接层自动处理 1.20.2+ Configuration 阶段、24 截面区块与光照包、1.20.3+ 匿名 Network NBT 文本、1.20.5+ Data Components 物品格式，以及方块/物品扁平化映射。向 1.9+ 客户端发送 `JoinGame` 时会自动下发 `generic.attack_speed = 1024.0`，还原 1.8.9 无冷却挥刀手感。已通过官方 Minecraft 26.4 正式客户端实机联调，内置纯 Rust 零外部依赖的 26.4 正版加密（`X25519` + `HKDF-SHA256` + `HMAC-SHA256` + `AES-128-CFB8`）与延迟 Login 压缩。

**基础内置反作弊**
自带一个很基础的反作弊，即使抓作弊者的性能不太好。详见 [ANTICHEAT.md](docs/zh-CN/ANTICHEAT.md)。

**多竞技场起床战争与主大厅**
仓库内置 **18 张 100% 原创程序化构建（零第三方版权资产、统一 AGPL-3.0）的主题起床战争 1.8.9 世界与 36 份模式配置**（8 张单人、8 张双人、6 张三人、6 张四人、4 张 4v4、4 张 Rush 极速），由 `cargo run --release -p a05777mc-world --bin build_maps` 确定性生成并通过 0.0 格对称性、反换皮 3D IoU（`<= 0.45`）、全图光照（`>= 8`）与 Rush 3 层自动包床门禁校验，完整清单见 [maps/SOURCES.md](maps/SOURCES.md)；配套含 7 个实时人数 NPC 与东侧 11 阶螺旋跑酷的 [bw_lobby](maps/bw_lobby) 主大厅。引擎支持 Solo、Doubles、Trios、Quads、`4v4` 与 `rush` 极速起床；竞技场在首位玩家进入时按需加载，空闲房间跳过完整 Tick 并自动卸载，赛后按变动表增量回滚（**diff rollback**）而无需重载 `.mca` 文件。局内提供 8 分类商店、持久化快捷购买、4 阶可降级工具、永久护甲、团队升级、3 槽 FIFO 陷阱与 10 种战术道具。

**跨 `cdylib` 插件系统与 `BedwarsApi`**
`EventBus` 与 `ServiceRegistry` 不依赖跨库易失配的 `TypeId`，而是基于类型名、尺寸对齐与 ABI 指纹解析类型，因此外部编译的 `.so`/`.dylib`/`.dll` 也能与宿主机共享 26 类系统事件、17 类 BedWars 事件及 `Arc<dyn BedwarsApi>` 服务，原理见 [PLUGIN_DEVELOPMENT.md](docs/zh-CN/PLUGIN_DEVELOPMENT.md#8-动态插件的-abi-与卸载安全)。

**异步网络、正版校验与 BungeeCord**
每个连接运行在独立 Tokio 任务中，出站经有界通道 `mpsc::channel(4096)` 非阻塞投递，慢连接不会拖慢 20 TPS 主循环。直连正版模式由内置 `MojangSessionVerifier` 完成 RSA-1024 / AES-128-CFB8 与 Mojang `hasJoined` 会话校验，支持 `prevent_proxy_connections` 及自定义 Yggdrasil 接口地址；代理部署支持 BungeeCord 3/4 段及 `\0FML\0` 握手、`trusted_proxies` CIDR 白名单与全部 14 个 `"BungeeCord"` 子通道。

**中英双语服务端**
在 `server.toml` 顶层设置 `language = "en"` 或启动时传入 `--lang en`，即可将全部 19 条核心指令、起床战争全部 36 份竞技场配置名称与商店/升级/计分板/全息、大厅界面、反作弊警报，以及全部 6 个交互式内置插件切换为英文；只有 `config/owner_announcer.toml` 的横幅文案保持服主自定义。仓库已附带英文预设 [server.en.toml](server.en.toml) 与 [config/lobby.en.toml](config/lobby.en.toml)。

## 性能基准（`v0.0.4`，`--release`）

| 压测场景 | TPS | Tick 耗时（均值 / P95） | 进程总 RSS 内存 | 关键指标 |
| :--- | :---: | :---: | :---: | :--- |
| **200 人单大厅压测** | `20.00` | `9.86 ms` / `12.47 ms` | `59.24 MiB`（`~0.115 MiB/人`） | `521k+ pkt/s`，多波次 `0.00 MiB` 内存漂移 |
| **160 人 10 局并发起床战争** | `19.98` | `5.08 ms` / `10.30 ms` | `69.74 MiB` | `0` 次主循环 `fsync` 卡顿，空闲竞技场自动卸载 |

核心优化包括：SIMD `zlib-rs` 线程局部复用压缩器、`<= 32 B` 紧凑 `OutboundPacket` 通道、带空虚空快路径的有界 `ChunkWireCache`、反向 `tracked_by` 索引与 20 Hz 合并移动预封包、物品/箭矢空间分桶、写时复制 `EventBus` + `BinaryHeap` 调度器、异步合并落盘 `FileStatsStorage`。工作区 **688 / 688** 项测试全部通过，Clippy（`-D warnings`）**0** 警告。

## 工作区结构

整个工作区拆分为 16 个 Crate：

| Crate | 说明 | 路径 |
| :--- | :--- | :--- |
| `a05777mc-types` | 坐标、方块状态、物品槽位、聊天组件、玩家档案、`NpcSpec`/`HologramSpec` 与 `ServerConfig`。 | [crates/a05777mc-types](crates/a05777mc-types) |
| `a05777mc-nbt` | 二进制 NBT 编解码，支持 Modified UTF-8、Gzip/Zlib、递归深度保护与 SNBT 格式化。 | [crates/a05777mc-nbt](crates/a05777mc-nbt) |
| `a05777mc-protocol` | Protocol 47 编解码、`PacketCodec`、`MinecraftStream`、`VersionTranslator`、Configuration 阶段与 BungeeCord 协议。 | [crates/a05777mc-protocol](crates/a05777mc-protocol) |
| `a05777mc-world` | 区块截面、1.8.9 非交错序列化、光照传播、`WorldManager`、差异回滚、确定性原创地图生成器（`build_maps`）与 `.mca` 存储。 | [crates/a05777mc-world](crates/a05777mc-world) |
| `a05777mc-anticheat` | 基础内置反作弊：14 项基础检测、延迟补偿与双语管理员警报。 | [crates/a05777mc-anticheat](crates/a05777mc-anticheat) |
| `a05777mc-plugin` | 插件 SDK：`Plugin`、`PluginManager`、`declare_plugin!`、`EventBus`、`ServiceRegistry`、`ServerHandle` 与 `MockServerHandle`。 | [crates/a05777mc-plugin](crates/a05777mc-plugin) |
| `a05777mc-example-plugin` | `rlib` + `cdylib` 双模式双语示例插件，演示基岩保护、入服标题、`/hub`、`/bcinfo`、`/welcome` 与定时心跳。 | [crates/a05777mc-example-plugin](crates/a05777mc-example-plugin) |
| `a05777mc-bedwars-api` | 起床战争对外契约：`BedwarsApi`、17 类 `Bedwars*Event`、10 组扩展钩子与统计模型。 | [crates/a05777mc-bedwars-api](crates/a05777mc-bedwars-api) |
| `a05777mc-bedwars` | 多竞技场起床战争引擎，`rlib` + `cdylib` 双模式，支持按需加载房间与中英双语界面。 | [crates/a05777mc-bedwars](crates/a05777mc-bedwars) |
| `a05777mc-lobby` | 主大厅插件，`rlib` + `cdylib` 双模式，管理 7 个双语 NPC、实时全息、模式选择器 GUI、计分板与保护。 | [crates/a05777mc-lobby](crates/a05777mc-lobby) |
| `a05777mc-bwaddons` | 起床战争玩法扩展，`rlib` + `cdylib` 双模式，提供左键快速存箱与极速起床玩法。 | [crates/a05777mc-bwaddons](crates/a05777mc-bwaddons) |
| `a05777mc-killtitle` | 持久化击杀称号插件，`rlib` + `cdylib` 双模式，含 4 阶双语称号、聊天前缀与 Tablist 排序。 | [crates/a05777mc-killtitle](crates/a05777mc-killtitle) |
| `a05777mc-owner-announcer` | 服主与特邀玩家进服横幅播报插件，`rlib` + `cdylib` 双模式，文案由配置自定义。 | [crates/a05777mc-owner-announcer](crates/a05777mc-owner-announcer) |
| `a05777mc-skins` | 离线正版皮肤修复与实时 `/skin` 换肤插件，`rlib` + `cdylib` 双模式，纯 Rust TLS 与双语提示。 | [crates/a05777mc-skins](crates/a05777mc-skins) |
| `a05777mc-server` | 异步服务端核心、`MojangSessionVerifier`、20 TPS 主循环、反作弊桥接、虚拟实体与 CLI 入口。 | [crates/a05777mc-server](crates/a05777mc-server) |
| `a05777mc-integration-tests` | 基于多版本 `MockMcClient` 的真实 TCP 端到端测试套件。 | [crates/a05777mc-integration-tests](crates/a05777mc-integration-tests) |

## 快速开始

### 1. 构建工作区

```bash
cargo build --workspace
```

### 2. 启动服务端

首次启动找不到配置文件时，服务端会自动生成默认 `server.toml`；推荐直接复制带注释的模板 [server.toml.example](server.toml.example)。本地用离线客户端测试时，请把 `[network]` 下的 `online_mode` 改为 `false`，否则会走 `MojangSessionVerifier` 请求 Mojang 正版校验。

在仓库根目录直接运行时，只要 `config/` 下对应配置文件和 [maps/bw_lobby](maps/bw_lobby) 存在，`a05777mc-server` 会自动注册全部 7 个内置兜底插件。如果 `plugins/` 目录下放了同 ID 的 `.so`/`.dylib`/`.dll`，服务端会优先加载外部动态库并跳过内置版本。

```bash
# 中文默认模式
cp server.toml.example server.toml
cargo run -p a05777mc-server -- --config server.toml

# 英文模式（server.en.toml 预设 language = "en" 与 online_mode = false，并自动加载 config/lobby.en.toml）
cargo run -p a05777mc-server -- --config server.en.toml

# 在现有配置上通过命令行覆盖语言
cargo run -p a05777mc-server -- --config server.toml --lang en
```

常用启动参数如下，全部 22 个 CLI 参数见 [配置参考指南](docs/zh-CN/CONFIGURATION.md#3-cli-启动参数完整列表)：

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--config <PATH>` | `server.toml` | 主配置文件路径，英文预设可直接指定 `server.en.toml`。 |
| `--lang <zh\|en>` | 配置文件值 | 覆盖服务端界面、插件与日志语言。 |
| `--bind <ADDR>` | 配置文件值 | 覆盖 TCP 监听地址，如 `0.0.0.0:25565`。 |
| `--bungeecord` | `false` | 开启 BungeeCord 转发并自动关闭 `online_mode`。 |
| `--log-level <LEVEL>` | `info` | 日志过滤级别，支持 `error`/`warn`/`info`/`debug`/`trace`。 |
| `--no-bedwars` / `--no-lobby` | `false` | 禁用对应内置兜底插件，适合开纯净世界做协议或地形测试。 |

### 3. 在 BungeeCord / Waterfall 后运行

1. 在 BungeeCord 的 `config.yml` 中开启 `ip_forward: true` 和 `online_mode: true`。
2. 在 `server.toml` 中设置 `network.online_mode = false`、`bungeecord.enabled = true`，并收紧 `bungeecord.trusted_proxies`；也可以直接用命令行启动：
   ```bash
   cargo run -p a05777mc-server -- --bind 127.0.0.1:25566 --bungeecord
   ```
3. 生产环境切勿将 `online_mode = false` 的后端端口暴露到公网，务必通过防火墙只放行代理主机。完整步骤见 [BUNGEECORD.md](docs/zh-CN/BUNGEECORD.md)。

### 4. 编译并加载全部 7 个动态插件

全部 7 个官方插件都支持以 `cdylib` 方式独立编译并放入 `plugins/` 加载（macOS 为 `.dylib`，Windows 为 `.dll`）：

```bash
cargo build --release --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins

mkdir -p plugins
cp target/release/liba05777mc_{example_plugin,bedwars,lobby,bwaddons,killtitle,owner_announcer,skins}.so plugins/

# 关闭全部内置兜底插件，验证纯外部动态库加载
cargo run -p a05777mc-server -- --no-example-plugin --no-bedwars --no-bwaddons --no-lobby --no-killtitle --no-owner-announcer --no-skins
```

### 5. 运行测试与 Clippy

动态库加载测试会从 `target/debug/` 读取共享库，全量测试前需先编译 7 个插件库：

```bash
cargo build --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## 指令列表

### 服务端核心指令

共 19 条内置指令，实现见 [crates/a05777mc-server/src/commands.rs](crates/a05777mc-server/src/commands.rs)，控制台与 OP 默认拥有全部权限：

| 指令 | 别名 | 用法 | 权限节点 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `/help` | `?` | `/help [command]` | 无 | 列出可用指令或查看单条指令用法。 |
| `/list` | `who`, `online` | `/list` | 无 | 显示在线人数及每位玩家的客户端版本。 |
| `/plugins` | `pl` | `/plugins` | 无 | 列出已加载插件名称与版本。 |
| `/version` | `ver`, `about` | `/version` | 无 | 显示服务端版本、支持的协议范围与当前客户端协议号。 |
| `/say` | — | `/say <message>` | `a05777mc.command.say` | 向全服广播服务端消息。 |
| `/tell` | `msg`, `w` | `/tell <player> <message>` | 无 | 向指定在线玩家发私聊。 |
| `/gamemode` | `gm` | `/gamemode <mode> [player]` | `a05777mc.command.gamemode` | 切换自身或指定玩家的游戏模式。 |
| `/tp` | `teleport` | `/tp [target] <dest \| x y z>` | `a05777mc.command.tp` | 将玩家传送到目标玩家或坐标。 |
| `/time` | — | `/time <set\|add\|query> [value]` | `a05777mc.command.time` | 查询或修改当前世界时间。 |
| `/setblock` | — | `/setblock <x> <y> <z> <block> [meta]` | `a05777mc.command.setblock` | 在指定坐标放置方块。 |
| `/give` | — | `/give <player> <item_id> [count] [damage]` | `a05777mc.command.give` | 给予玩家指定物品堆叠。 |
| `/kick` | — | `/kick <player> [reason]` | `a05777mc.command.kick` | 踢出指定在线玩家。 |
| `/op` | — | `/op <player>` | `a05777mc.command.op` | 授予玩家 OP 权限。 |
| `/deop` | — | `/deop <player>` | `a05777mc.command.deop` | 撤销玩家 OP 权限。 |
| `/stop` | `shutdown` | `/stop` | `a05777mc.command.stop` | 保存全部已加载世界、卸载插件并退出服务端。 |
| `/tps` | — | `/tps` | 无 | 查看当前实时 TPS。 |
| `/save-all` | `save` | `/save-all` | `a05777mc.command.save` | 立即将已加载世界的脏区块写入 `.mca` 文件。 |
| `/bungee` | — | `/bungee <connect <server> [player] \| servers \| server \| count <server>>` | `a05777mc.command.bungee` | 借由在线玩家连接发送 BungeeCord 代理插件消息。 |
| `/ac` | `anticheat` | `/ac <status \| alerts \| violations <player> \| exempt <player> [on\|off] \| reset <player> \| toggle <check> \| reload>` | `a05777mc.anticheat.admin` | 查看反作弊状态、开关实时警报、查删 VL、豁免与热重载配置。 |

### 内置插件指令

| 指令 | 别名 | 所属插件 | 权限节点 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `/bw` | `bedwars` | `a05777mc-bedwars` | 玩家子命令无 / 管理需 `a05777mc.bedwars.admin` | 起床战争指令：`join`、`leave`、`rejoin`、`stats`、`quickbuy`、`shop`、`upgrades`、`shout`、`list`、`forcestart`、`forcestop`、`admin`，详见 [BEDWARS.md](docs/zh-CN/BEDWARS.md)。 |
| `/lobby` | `l` | `a05777mc-lobby` | 无 | 退出当前竞技场并返回主大厅，重置快捷栏与计分板；同插件另单独注册了 `/hub` 主指令。 |
| `/npc` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | 大厅 NPC 管理：`/npc <list \| reload \| tp <id>>`。 |
| `/setlobby` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | 将执行者当前世界与坐标写回当前加载的大厅配置文件（中文默认 `config/lobby.toml`，英文默认 `config/lobby.en.toml`）。 |
| `/bcinfo` | `bungeeinfo` | `a05777mc-example-plugin` | `a05777mc.command.bungee` | 查询 BungeeCord 当前子服名与代理服务器列表。 |
| `/welcome` | — | `a05777mc-example-plugin` | 无 | 发送带点击建议与悬停提示的富文本消息。 |
| `/skin` | `sr`, `skins` | `a05777mc-skins` | 玩家子命令无 / 管理需 `a05777mc.skins.admin` | 皮肤修复与换肤：`/skin <玩家名 \| update \| clear [玩家] \| set <玩家> <皮肤名> \| reload>`。 |

## 文档索引

- [系统架构设计](docs/zh-CN/ARCHITECTURE.md) — Crate 分层与依赖图、Tokio 网络与 20 TPS 主循环、跨版本与认证管线、多世界虚拟实体与 Anvil 持久化。
- [Minecraft 1.8.9 (Protocol 47) 线协议规范](docs/zh-CN/PROTOCOL_1_8_9.md) — 状态机、VarInt/Position 打包、非交错 ChunkData、Zlib/AES-CFB8、Mojang 会话校验与数据包表。
- [核心层多版本兼容指南](docs/zh-CN/MULTIVERSION.md) — 30 个协议纪元、`VersionTranslator`、1.20.2+ Configuration 阶段、24 截面区块转换、Network NBT 与骑乘翻译。
- [内置反作弊说明](docs/zh-CN/ANTICHEAT.md) — 已知局限性、防误判机制、14 项基础检测原理、`/ac` 指令与插件豁免接口。
- [起床战争引擎指南](docs/zh-CN/BEDWARS.md) — 惰性加载与锁隔离、对局阶段、熔炉、8 分类商店与快捷购买、升级陷阱、10 种战术道具、增量回滚及 `/bw` 参考。
- [特色玩法与运营插件指南](docs/zh-CN/SPECIAL_PLUGINS.md) — `a05777mc-bwaddons`、`a05777mc-killtitle`、`a05777mc-owner-announcer` 与 `a05777mc-skins` 的实现细节与配置。
- [BedWars 扩展开发指南](docs/zh-CN/BEDWARS_API.md) — 获取 `Arc<dyn BedwarsApi>`、17 类事件、10 组扩展钩子、特殊玩法辅助方法与完整 Addon 示例。
- [原创地图资产清单](maps/SOURCES.md) — 全部 18 张原创程序化生成起床战争世界（36 份模式配置）、3D IoU/对称/光照门禁说明与 `bw_lobby`。
- [主大厅与地图工具指南](docs/zh-CN/LOBBY_AND_MAPS.md) — `bw_lobby` 7 个实时 NPC、东侧 11 阶螺旋跑酷与地图工具链架构。
- [BungeeCord / Waterfall 部署与开发者指南](docs/zh-CN/BUNGEECORD.md) — 代理配置、CIDR 与防火墙清单、`\0` 握手格式、`"BungeeCord"` 子通道与 `BungeeApi` 示例。
- [插件开发教程](docs/zh-CN/PLUGIN_DEVELOPMENT.md) — `Plugin` trait、静态与 `cdylib` 插件、`ServiceRegistry`、`EventBus`、指令权限、调度器、`ServerHandle` 与 ABI 安全。
- [配置与 CLI 参数参考](docs/zh-CN/CONFIGURATION.md) — `server.toml` / `server.en.toml`、全部插件 TOML、22 项 CLI 参数与 `server.properties` 迁移。
- [测试与验证指南](docs/zh-CN/TESTING.md) — 工作区测试矩阵、资产与物理回归、多版本 TCP 端到端测试及真实客户端联调。

## 许可证

a05777MC 源代码采用 **GNU Affero General Public License v3.0（`AGPL-3.0-only`）** 发布，完整条款见根目录 [LICENSE](LICENSE)。

> **原创地图与版权合规说明**：`maps/arenas/` 下全部 18 张活跃起床战争竞技场世界与 `maps/bw_lobby/` 主大厅均为 100% 原创程序化生成资产（`cargo run --release -p a05777mc-world --bin build_maps`），零第三方版权地图，统一按 **AGPL-3.0-only** 开源。详见 [maps/SOURCES.md](maps/SOURCES.md)。
