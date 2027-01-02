<div align="center">

# a05777MC

**用 Rust 写的 Minecraft 起床战争、空岛战争与决斗服务端：内置 1.8.9–26.4.1+ 跨版本支持（无需代理），实测 200 人约占 60 MiB 内存，解压即可运行。**

[![License: AGPL v3](https://img.shields.io/badge/License-AGPLv3-blue.svg)](https://www.gnu.org/licenses/agpl-3.0)
[![Release](https://img.shields.io/github/v/release/a0571145/a05777MC)](https://github.com/a0571145/a05777MC/releases/latest)
[![Website](https://img.shields.io/badge/Website-rustmc.dev-blue)](https://rustmc.dev)

[English](README.md) | **简体中文**

</div>

https://github.com/user-attachments/assets/286eecde-56d6-4b74-a293-28a5584f0540

> **公开测试服：** 任意 Java 版 **1.8.9–26.4.1+** 客户端直连 `test.rustmc.dev`  
> **项目官网：** [rustmc.dev](https://rustmc.dev) · **预编译发行包（`v0.0.79`）：** 官方镜像 [dl.m.rustmc.dev](https://dl.m.rustmc.dev/v0.0.79/)（Linux 20.6 MiB / Windows 38.4 MiB · [SHA256SUMS](https://dl.m.rustmc.dev/v0.0.79/SHA256SUMS)）

---

## 快速开始

下载 `v0.0.79` 预编译包即可运行，无需 JVM 或 ViaVersion（包内含 `a05777mc-server`、默认启用的 12 个内置插件、`plugins-cdylib/` 下全部 13 个动态库、四层大厅、18 张原创起床战争地图、4 张原创空岛战争地图与 5 张原创决斗竞技场）：

```bash
# Linux x86_64（单压缩包 20.6 MiB）
curl -LO https://dl.m.rustmc.dev/v0.0.79/a05777mc-v0.0.79-linux-x86_64.tar.gz
tar -xzf a05777mc-v0.0.79-linux-x86_64.tar.gz && cd a05777mc-v0.0.79-linux-x86_64
./start.sh       # 默认简体中文；英文界面运行 ./start-en.sh
```

Windows 直接下载 [`a05777mc-v0.0.79-windows-x86_64.zip`](https://dl.m.rustmc.dev/v0.0.79/a05777mc-v0.0.79-windows-x86_64.zip)，解压后双击 `start.bat`（英文模式运行 `start-en.bat`）即可开服。

> **提示：** 预编译包内默认配置为 `online_mode = false` 方便本地测试，独立离线模式下内置登录插件 `a05777mc-auth` 默认启用（支持 `/register` 与 `/login`，可在 `config/auth.toml` 调整或通过 `--no-auth` 关闭）。公网开服如使用正版校验，请将 `server.toml` 里的 `[network] online_mode` 改为 `true`（已内置 Mojang 正版会话校验与纯 Rust 26.4+ X25519 登录加密；正版模式以及 BungeeCord / Velocity 代理模式下 `a05777mc-auth` 会自动停用，除非在 `config/auth.toml` 中显式开启）。

---

## 为什么做 a05777MC？

大多数 1.8.9 起床战争服现在还在用老版本 Java 核心叠 ViaVersion 代理、塞一堆重型插件和第三方搬运地图。`a05777MC` 内部物理、方块和战斗判定按 **Minecraft 1.8.9（Protocol 47）** 实现，跨版本差异都在连接层翻译。

| 对比项 | a05777MC（`v0.0.79`，Rust + Tokio） | 传统 Paper / Spigot 1.8.8 + ViaVersion + 起床插件 |
| :--- | :--- | :--- |
| **200 人内存占用** | `59.24 MiB` 进程总 RSS（约 `0.115 MiB/人`） | 通常需 `2–4 GiB` JVM 堆内存 + 代理开销 |
| **跨版本支持** | 内置 `1.8.9–26.4.1+`（51 个正式版）直连，无需代理 | 需额外部署 Velocity/Bungee + ViaVersion 全家桶 |
| **开服准备** | 单个压缩包自带四层大厅 + 18 张原创起床地图 + 4 张空岛地图 + 5 张决斗竞技场 + 12 个默认插件（含空岛战争、决斗、社交组队、回放、风纪、登录与皮肤） | 手动找核心、配插件、找地图并调坐标 |
| **启动与赛后重置** | `44 ms` 冷启动（空载 `11.3 MiB`）；赛后 **diff 增量回滚**（只还原变动方块） | 数十秒 JVM 启动；拷贝世界或整图重载 |

---

## 免代理跨版本架构（`1.8.9–26.4.1+`）

<p align="center">
  <img src="docs/assets/proxyless-protocol.png" alt="a05777MC 免代理 1.8.9–26.4.1+ 边缘协议翻译架构" width="880" />
</p>

- **边缘 `VersionTranslator`（Protocol `47–779+`）：** 1.8.9 客户端直接走原生编解码；新版客户端自动处理 `1.20.2+` Configuration 阶段、24 截面区块与光照包、匿名 Network NBT 文本、`1.20.5+` Data Components 以及方块/物品扁平化映射。
- **高版本还原 1.8.9 手感与原生局内机制：** 向 `1.9+` 客户端自动下发 `generic.attack_speed = 1024.0` 消除攻击冷却差异，并跨 `1.8.9–26.4.1+` 原生支持 1.8.9 钓鱼竿击退、可投掷雪球与鸡蛋（带虚空击杀归属与反作弊击退同步）、喷溅治疗药水与饮用药水（返还空玻璃瓶）、火焰附加与打火石点火/燃烧/灭火、快捷栏右键穿戴护甲（及 `1.19.4+` 护甲互换）、NoDebuff 末影珍珠冷却，以及原生工作台（2×2 背包合成与 3×3 工作台 `58`）、附魔台（`116`，5×2×5 书架扫描与可投掷附魔之瓶）与铁砧（`145`，附魔合并/升级、附魔书、材料修复与过滤重命名）。
- **纯 Rust 26.4+ 登录加密：** 已通过官方 Minecraft `26.4` 与 `26.4.1` 客户端实测，纯 Rust 实现 RFC 7748 `X25519` + RFC 5869 `HKDF-SHA256` + `HMAC-SHA256` + 独立密钥/IV `AES-128-CFB8` 与延迟 Login 压缩（无 C 加密库依赖）；`1.8.9–26.3` 升级至 `rsa 0.10` 并实现常时间隐式拒绝。

---

## 18 张起床地图、4 张空岛地图、5 张决斗竞技场与四层大厅

<p align="center">
  <img src="docs/assets/arenas-18-overview.png" alt="a05777MC 18 张纯 Rust 程序化原创起床战争竞技场 3D 总览" width="880" />
</p>

- **原创地图（不含第三方地图）：** 全部 18 张主题起床战争 `.mca` 竞技场（36 份模式配置：8 单人、8 双人、6 三人、6 四人、4 4v4、4 Rush 极速）、4 张 12 浮岛单人空岛战争地图（`aether`、`frostpeak`、`sakura`、`oasis`，每张含 42 个宝箱与中岛附魔台/铁砧）、5 张 `48×48` 决斗竞技场（`colosseum`、`courtyard`、`temple`、`oasis`、`glacier`）及四层大厅（[bw_lobby](maps/bw_lobby) 主大厅含 3 个对称入口 NPC 与东侧 11 阶螺旋跑酷、专属起床战争大厅 [bedwars_lobby](maps/bedwars_lobby)、专属决斗竞技大厅 [duels_lobby](maps/duels_lobby) 与专属空岛战争大厅 [skywars_lobby](maps/skywars_lobby)，总计 27 个带 Mojang 签名皮肤的 NPC）均由 Rust 确定性生成（`cargo run --release -p a05777mc-world --bin build_maps`），统一按 **AGPL-3.0-only** 开源。
- **自动地图检查：** 每张地图生成时自动校验 `0.0` 格精确对称性、反换皮 `3D IoU <= 0.45`、全图最低光照 `>= 8` 及 Rush 3 层自动包床检测，明细见 [maps/SOURCES.md](maps/SOURCES.md)。
- **完整起床战争玩法与差异回滚：** 8 分类商店、持久化快捷购买、4 阶死亡可降级工具、永久护甲、团队升级、3 槽 FIFO 陷阱、10 种战术道具、全版本（`1.8.9–26.4`）永久观战传送器 GUI 与快捷栏、组队联入同队与自动拉人；世界按需懒加载、空闲竞技场自动卸载，赛后按变动表增量回滚。
- **单人空岛战争（`a05777mc-skywars`）：** 内置普通单人（`SoloNormal`）与疯狂单人（`SoloInsane`，2–12 人）双模式，覆盖 4 张原创 12 浮岛地图（`aether`、`frostpeak`、`sakura`、`oasis`）、`3×4×3` 等待玻璃笼与 8 人起 5 秒加速倒计时、8 个免费经典职业（`Default`、`Knight`、`Armorer`、`Scout`、`Ecologist`、`Archer`、`Pyro`、`Farmer`）、6 项按累计完赛局数解锁的天赋（`Nourishment`、`ArrowRecovery`、`Juggernaut`、`BlazingArrows`、`EnderMastery`、`Bulldozer`，解锁后默认关闭并可在 `/sw perks` 开关）、分层孤岛与中岛宝箱（含附魔之瓶与青金石、180 秒一轮补给、300 秒二轮补给、420 秒末日缩圈、破坏箱子掉落物品）、镐阶自动冶炼矿石与经验奖励、末影珍珠、自动点燃 TNT、软观战模式（观战传送器、再来一局、离开）、`S-` 录像集成、异步 JSON 战绩落盘（`data/skywars.json`）及 `--no-skywars` 开关。
- **7 模式决斗（`a05777mc-duels`）：** 内置 `1v1` 与 `2v2` 决斗玩法，覆盖 `Classic`、`NoDebuff`、`BuildUHC`、`Boxing`、`Bow`、`OP`、`Combo` 共 7 种模式和 5 张 `48×48` 竞技场（`colosseum`、`courtyard`、`temple`、`oasis`、`glacier`），提供 `/duel` 模式选择界面、装备布局编辑器（`/duel kit`）、快捷栏 8 号槽红床退队 / 可点击聊天取消按钮 / 实时 ActionBar 排队计时、玩家与组队约战、观战传送器、胜场与连胜战绩统计及排行榜，支持 `--no-duels` 关闭。
- **社交组队、对局回放与风纪管理（`a05777mc-social`、`a05777mc-replay`、`a05777mc-moderation`）：** 内置好友与组队系统（`/f`、`/p`、`/pc`、`/msg`、`/r`、`/p warp`、`/p duel <模式>`、大厅自动跟随及交互 GUI）、面向决斗、起床战争与空岛战争（`S-`）的 20 Hz 增量 `.rplay.gz` 录像录制（异步后台存储）与实时 NPC 播放控制栏（`/replay`），以及风纪管理与举报系统（`/mute`、`/tempban`、`/history`、`/unban` 联动同步、自动锁定回放的 `/report` GUI 与 `/reports`）。

---

## 实机截图与性能基准（`--release`）

<p align="center">
  <img src="docs/assets/real_03_bedwars_189_263.png" alt="Minecraft 26.3 与 1.8.9 客户端同局游玩原创起床战争地图 Clockwork Foundry" width="435" />
  <img src="docs/assets/real_04_taskmgr_9mb.png" alt="Windows 任务管理器实测跨版本起床战争运行仅占 9.0 MB 内存与 0% CPU" width="435" />
  <br />
  <img src="docs/assets/real_02_lobby_1001_tps20.png" alt="主大厅 1,001 人同时在线，保持 20.00 TPS" width="435" />
  <img src="docs/assets/real_01_1001_players_crowd.png" alt="1,001 名在线玩家大厅第一人称视角，实时 TPS 20.00" width="435" />
</p>

*上方实机截图录制于 `v0.0.4`（`v0.0.5+` 起进程与包名统一更名为 `a05777MC`）：**1.8.9** 与 **26.3** 同局起床战争（Windows 任务管理器实显 `9.0 MB` 内存），以及 **1,000 Bot 压测**（大厅 `1,001` 人在线，任务管理器约 `292 MB` 内存，**20.00 TPS**）；`v0.0.51` Windows 预编译包冷启动实测 **44.0 ms**（空载 `11.3 MiB`）。下方为 Linux `--release` 压测数据：*

| 压测场景 | TPS | Tick 耗时（均值 / P95） | 进程总 RSS 内存 | 关键指标 |
| :--- | :---: | :---: | :---: | :--- |
| **200 人单大厅压测** | `20.00` | `9.86 ms` / `12.47 ms` | `59.24 MiB`（约 `0.115 MiB/人`） | `521k+ pkt/s`，多波次 `0.00 MiB` 内存漂移 |
| **160 人 10 局并发起床战争** | `19.98` | `5.08 ms` / `10.30 ms` | `69.74 MiB` | `0` 次主循环 `fsync` 卡顿，空闲竞技场自动卸载 |

**实现细节与近期版本更新（`v0.0.5` – `v0.0.79`）：**
- **高并发优化：** 每连接独立 Tokio 任务 + `<= 32 B` 紧凑 `OutboundPacket` 有界队列、SIMD `zlib-rs` 线程局部复用压缩器、带空虚空快路径的有界 `ChunkWireCache`、反向 `tracked_by` 索引 + 20 Hz 合并移动预封包、物品/箭矢空间分桶、写时复制 `EventBus` 与异步合并 `FileStatsStorage`。
- **`cdylib` + `rlib` 双模式插件 SDK：** 支持动态加载 `.so`/`.dylib`/`.dll` 或静态链接 `rlib`，共享 27 类系统事件、17 类 BedWars 事件、10 组扩展钩子及跨插件服务接口（`BedwarsApi`、`AuthApi`、`LobbyApi`、`DuelsApi`、`SkywarsApi`、`SocialApi`、`ModerationApi`、`ReplayApi`）；跨动态库采用 128-bit schema ID、布局校验与编译期 `A05777MC_ABI_FINGERPRINT` 指纹，避免 `TypeId` 失配。
- **内置离线登录验证（`a05777mc-auth`）：** AuthMe 风格账号注册与密码登录插件，独立离线模式默认启用，正版模式（`online_mode = true`）与 BungeeCord / Velocity 代理模式（`bungeecord.enabled = true`）自动停用（仅在专门负责离线登录的代理登录大厅 AuthLobby 上于 `config/auth.toml` 设 `require_in_bungeecord_mode = true`，也可用 `--no-auth` 彻底关闭）；内置独立线程池 PBKDF2-HMAC-SHA256 哈希（默认 `120,000` 次迭代）、同 IP 会话免密恢复、未登录全方位锁定、按 IP 隔离防爆破锁定、`0o600` 原子写盘与日志密码自动脱敏。
- **安全与稳定性：** 全局与单 IP 未认证连接上限、握手/登录超时、解码前 Play PPS 限流、数据包级共享 `NbtBudget`，`v0.0.51` 修复空虚空区块分裂（幽灵方块）与反作弊误报问题，`v0.0.6` 原生接入 Minecraft `26.4.1`（Protocol `779`），`v0.0.7` 重写反作弊 v2 预测引擎、新增静默自瞄检测并修复误报，`v0.0.71` 新增 Mojang 官方签名的大厅与起床战争 NPC 皮肤并修复 1.8.9 局内 NPC 皮肤可见性生命周期，`v0.0.72` 重建主大厅地图（`maps/bw_lobby`）、新增中文下载镜像 `dl.m.rustmc.dev` 并修复 1.8.9–1.15.2 同维度跨世界切换时旧世界方块实体残留渲染的问题，`v0.0.73` 新增内置登录验证插件 `a05777mc-auth` 及跨插件 `AuthApi` / `PlayerAuthSuccessEvent` 联动，`v0.0.74` 新增 BungeeCord / Velocity 代理模式自动停用 `a05777mc-auth`（`require_in_bungeecord_mode = false`）并完成真实 BungeeCord / Waterfall / Velocity（`legacy` 转发）兼容实测，`v0.0.75` 将 `a05777mc-auth` 防爆破锁定改为严格按 IP 隔离（`(IP + 账号)` 组合锁定 + 单 IP 跨账号 `3×` 爆破锁定），避免攻击者从其他 IP 将正常玩家账号锁死，`v0.0.75-1` 修复 `1.21.2–26.2` `EntityPositionSync` 与 `ClientTickEnd` 处理、实体追踪 `KeepTracked` 去重、起床战争观战返回游戏模式与隐身时序，以及 `1.21.4` 与 TCP 中继场景下的反作弊误报，`v0.0.76` 升级反作弊引擎：20 Hz 战斗态事务实体追踪（`EntityPosBatch` `1/32` 线协议量化 + 3-Tick 插值 + FairReach 反 Backtrack 夹紧）、原版 65536 与 OptiFine FastMath 4096 双分支三角查表（`BASE_RESIDUAL_TOL = 0.003`）、微量反击退（`velocity_pred_buffer`）与严格 1.8.9 `0.6x` 疾跑/击退附魔减速规则（`velocity` 默认动作改为 `kick`）、速度 II 与受击后战斗期 KeepSprint 持续覆盖、三层 1.8.9 发包 AutoBlock 与短窗口 NoSlow（遵循 `MC-152728`）、50/100 击统计学 AutoClicker 与右键搭桥连点检测、纯 Rust 32-Tick 本地 ML 瞄准分类器、起床战争床周防御壳层遮挡与 FastPlace/Tower/SafeWalk/自适应分级 FastBreak、分场景战斗/搭桥 Blink 上限、8 类 `PostPacket` 顺序与 `ConfirmTransaction accepted` 校验、可选 `hide_enemy_health_and_enchants` 敌方血量与附魔防透视（默认 `false`）、栈上 `RaycastWorldCache` 射线优化、无锁 TLS 配置缓存及 O(1) 惰性 VL 衰减，`v0.0.77` 新增内置 Classic & NoDebuff 决斗插件（`a05777mc-duels`）、跨 `1.8.9–26.4.1+` 1.8.9 PvP 战斗机制及 Speed/Fly/Phase 反作弊降误报优化，`v0.0.78` 新增三层大厅架构、7 模式决斗、装备布局编辑器、好友组队（`a05777mc-social`）、20 Hz 增量回放（`a05777mc-replay`）、风纪管理（`a05777mc-moderation`）、全内置插件 ID 与短名称标准化及起床战争永久观战传送器与组队同队拉入，`v0.0.79` 新增单人空岛战争插件（`a05777mc-skywars`：`SoloNormal` 与 `SoloInsane`、8 免费经典职业、6 项完赛解锁天赋、`3×4×3` 等待玻璃笼、分层孤岛与中岛宝箱及 180s/300s 补给与 420s 末日、矿石自动冶炼与经验、末影珍珠、自动点燃 TNT、软观战模式、回放 `S-` 联动、异步 JSON 战绩、`/sw`、GUI `90–93`、`--no-skywars`）、四层大厅架构与专属空岛战争大厅（`skywars_lobby`，34 区块云端浮岛主题、6 个 NPC、东翼跑酷、`void_y = 60.5`；全服 27 个 Mojang 签名皮肤 NPC；大厅切换 GUI `41` 升级为 4 大厅槽位；新增 `/swlobby` 与 `/lobby sw|skywars`）、4 张原创 12 浮岛空岛战争地图（`aether`、`frostpeak`、`sakura`、`oasis`，每张 42 箱与中岛附魔台/铁砧）、原生跨版本（`1.8.9–26.4.1`）2×2/3×3 合成（`52`）、附魔台（`53`）与可投掷附魔之瓶、铁砧（`54`）合并/修复/重命名、可投掷雪球与鸡蛋（虚空击杀归属与反作弊击退同步）、快捷栏右键穿戴/`1.19.4+` 护甲互换、回放异步后台存储、`SkywarsApi`、`ServerHandle::add_experience` 与世界箱子内容 API 以及跨插件联动。Clippy（`-D warnings`）**0** 警告。
- **内置物理预测反作弊（`a05777mc-anticheat` v2）：** 净室 `AGPL-3.0-only` 实现、受 Grim 架构启发的进程内引擎，覆盖 14 类检测，内置 1:1 原版 3D 移动预测（原版与 OptiFine FastMath 双分支查表）、零堆分配 3D 多盒碰撞与 `RaycastWorldCache` 遮挡、20 Hz 战斗态事务追踪与 FairReach（`ConfirmTransaction` / `CommonPing`）、射线 Reach/Hitbox、GCD 与纯 Rust 本地 ML 瞄准分析、统计学/香农熵 AutoClicker 及自适应分级 Tick 级 FastBreak/BedFucker，详见 [docs/zh-CN/ANTICHEAT.md](docs/zh-CN/ANTICHEAT.md)。
- **完整中英双语（`zh` / `en`）：** 通过 `server.toml` 中 `language = "en"` 或 `--lang en` 切换全部指令、商店、竞技场、计分板、大厅 NPC 与提示。

---

## 已知局限

- **不是通用原版生存服：** `a05777MC` 刻意只聚焦 1.8.9 竞技小游戏、起床战争、空岛战争与 PvP 决斗，不打算复刻原版生存、红石与完整生物 AI。
- **反作弊聚焦起床战争与跨版本竞技范围：** `a05777mc-anticheat` v2 已重写为受 Grim 启发的净室预测引擎，覆盖 14 类检测、1:1 3D 移动预测、跨版本事务延迟同步、射线 Reach/Hitbox、转角 GCD 与香农熵 AutoClicker，针对 1.8.9 起床战争与 `1.8.9–26.4.1+` 跨版本场景设计；但非 1.8.9 原版生存移动机制（如鞘翅滑翔、激流三叉戟、载具物理、风弹等）刻意不在覆盖范围内，且任何纯服务端反作弊都不可能对所有定制绕过做到 100% 检出，详见 [docs/zh-CN/ANTICHEAT.md](docs/zh-CN/ANTICHEAT.md)。

---

<details>
<summary><strong>从源码编译、动态插件与测试</strong></summary>

### 1. 构建并运行

```bash
cargo build --workspace

# 中文默认模式
cp server.toml.example server.toml
cargo run -p a05777mc-server -- --config server.toml

# 英文模式（server.en.toml 预设 language = "en" 与 online_mode = false，自动加载 config/lobby.en.toml）
cargo run -p a05777mc-server -- --config server.en.toml

# 在现有配置上通过命令行覆盖语言
cargo run -p a05777mc-server -- --config server.toml --lang en
```

在仓库根目录直接运行时，只要 `config/` 与 [maps/bw_lobby](maps/bw_lobby) 存在，`a05777mc-server` 会自动注册默认启用的 12 个内置兜底插件（另含可通过 `--with-example-plugin` 按需启用的示例插件，共 13 个内置插件）；若 `plugins/` 目录存在同 ID 的 `.so`/`.dylib`/`.dll`，会优先加载外部动态库。

常用 CLI 参数（全部 42 项见 [配置参考指南](docs/zh-CN/CONFIGURATION.md#3-cli-启动参数完整列表)）：

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--config <PATH>` | `server.toml` | 主配置文件路径，英文预设可直接指定 `server.en.toml`。 |
| `--lang <zh\|en>` | 配置文件值 | 覆盖服务端界面、插件与日志语言。 |
| `--bind <ADDR>` | 配置文件值 | 覆盖 TCP 监听地址，如 `0.0.0.0:25565`。 |
| `--bungeecord` | `false` | 开启 BungeeCord 转发并自动关闭 `online_mode`。 |
| `--log-level <LEVEL>` | `info` | 日志过滤级别（`error`/`warn`/`info`/`debug`/`trace`）。 |
| `--no-bedwars` / `--no-skywars` / `--no-duels` / `--no-lobby` / `--no-auth` / `--no-moderation` / `--no-social` / `--no-replay` | `false` | 禁用对应内置插件（全部 13 个内置插件均提供 `--no-*` 开关）。 |

### 2. 编译并加载全部 13 个动态插件

```bash
cargo build --release --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-skywars -p a05777mc-duels -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay

mkdir -p plugins
cp target/release/liba05777mc_{example_plugin,bedwars,skywars,duels,lobby,bwaddons,killtitle,owner_announcer,skins,auth,moderation,social,replay}.so plugins/

# 关闭全部内置兜底插件，验证纯外部动态库加载
cargo run -p a05777mc-server -- --no-example-plugin --no-bedwars --no-skywars --no-duels --no-bwaddons --no-lobby --no-killtitle --no-owner-announcer --no-skins --no-auth --no-moderation --no-social --no-replay
```

### 3. 运行测试与 Clippy

动态库加载测试会从 `target/debug/` 读取共享库，全量测试前需先编译 13 个插件库：

```bash
cargo build --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-skywars -p a05777mc-duels -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

</details>

<details>
<summary><strong>BungeeCord / Waterfall / Velocity 代理与多节点部署</strong></summary>

1. 在 BungeeCord / Waterfall 的 `config.yml` 中开启 `ip_forward: true` 与 `online_mode: true`（使用 Velocity 时在 `velocity.toml` 设置 `player-info-forwarding-mode = "legacy"`）。
2. 在后端仅监听回环或内网地址并启用 BungeeCord 转发（支持 3/4 段及 `\0FML\0` 握手、`trusted_proxies` CIDR 白名单与全部 14 个 `"BungeeCord"` 子通道；开启 `--bungeecord` 后 `a05777mc-auth` 默认自动停用）：
   ```bash
   ./a05777mc-server --bind 127.0.0.1:25566 --bungeecord
   # 可配合 --no-bedwars 或 --no-lobby 拆分大厅服与游戏节点
   # 代理模式下 a05777mc-auth 自动停用；仅在独立离线登录大厅（AuthLobby）上于 config/auth.toml 设 require_in_bungeecord_mode = true
   ```
3. 生产环境切勿将 `online_mode = false` 的后端端口暴露到公网，务必通过防火墙只放行代理主机。详见 [BUNGEECORD.md](docs/zh-CN/BUNGEECORD.md)。

</details>

<details>
<summary><strong>工作区架构（22 个 Crate）</strong></summary>

仓库内所有工作区 Cargo Crate、可执行文件与内置插件均统一使用 `a05777mc-*` 前缀（导出的插件 FFI 符号使用 `a05777mc_*` 前缀）。全部 13 个内置插件统一采用 `a05777mc-<name>` 插件 ID 与中英一致短名称（`Auth`、`BedWars`、`BedWarsAddons`、`Duels`、`ExamplePlugin`、`KillTitle`、`Lobby`、`Moderation`、`OwnerAnnouncer`、`Replay`、`Skins`、`SkyWars`、`Social`）。

| Crate | 说明 | 路径 |
| :--- | :--- | :--- |
| `a05777mc-types` | 坐标、方块状态、物品槽位、聊天组件、玩家档案、`NpcSpec`/`HologramSpec` 与 `ServerConfig`。 | [crates/a05777mc-types](crates/a05777mc-types) |
| `a05777mc-nbt` | 二进制 NBT 编解码，支持 Modified UTF-8、Gzip/Zlib、递归深度保护、`NbtBudget` 与 SNBT 格式化。 | [crates/a05777mc-nbt](crates/a05777mc-nbt) |
| `a05777mc-protocol` | Protocol 47 编解码、`PacketCodec`、`MinecraftStream`、`VersionTranslator`、Configuration 阶段与 BungeeCord 协议。 | [crates/a05777mc-protocol](crates/a05777mc-protocol) |
| `a05777mc-world` | 区块截面、1.8.9 非交错序列化、光照传播、`WorldManager`、差异回滚、确定性原创地图生成器（`build_maps`）与 `.mca` 存储。 | [crates/a05777mc-world](crates/a05777mc-world) |
| `a05777mc-anticheat` | 净室重写（v2）进程内预测反作弊：1:1 3D 移动预测、3D 多盒碰撞与遮挡、跨版本 Transaction 延迟同步、射线 Reach/Hitbox、转角 GCD、香农熵 AutoClicker 及 14 类检测。 | [crates/a05777mc-anticheat](crates/a05777mc-anticheat) |
| `a05777mc-plugin` | 插件 SDK：`Plugin`、`PluginManager`、`declare_plugin!`、`EventBus`、`ServiceRegistry`、`ServerHandle`、`MockServerHandle` 与跨插件服务接口。 | [crates/a05777mc-plugin](crates/a05777mc-plugin) |
| `a05777mc-example-plugin` | `rlib` + `cdylib` 双模式双语示例插件（`ExamplePlugin`，按需通过 `--with-example-plugin` 开启），演示基岩保护、入服标题、`/hub`、`/bcinfo`、`/welcome` 与定时心跳。 | [crates/a05777mc-example-plugin](crates/a05777mc-example-plugin) |
| `a05777mc-bedwars-api` | 起床战争对外契约：`BedwarsApi`、17 类 `Bedwars*Event`、10 组扩展钩子与统计模型。 | [crates/a05777mc-bedwars-api](crates/a05777mc-bedwars-api) |
| `a05777mc-bedwars` | 多竞技场起床战争引擎，`rlib` + `cdylib` 双模式，支持 18 张原创地图（36 份配置）按需加载、永久观战传送器与组队同队拉入。 | [crates/a05777mc-bedwars](crates/a05777mc-bedwars) |
| `a05777mc-skywars` | 单人空岛战争插件，`rlib` + `cdylib` 双模式，支持普通与疯狂单人、4 张原创 12 浮岛地图、8 免费职业、6 项完赛解锁天赋、玻璃笼、分层宝箱补给、矿石自动冶炼、软观战与回放 `S-` 联动。 | [crates/a05777mc-skywars](crates/a05777mc-skywars) |
| `a05777mc-duels` | 7 模式 `1v1`/`2v2` 决斗插件，`rlib` + `cdylib` 双模式，含 `/duel` 菜单、装备布局编辑器、排队、约战、观战传送器、战绩排行与 5 张 `48×48` 竞技场。 | [crates/a05777mc-duels](crates/a05777mc-duels) |
| `a05777mc-lobby` | 四层大厅插件，`rlib` + `cdylib` 双模式，管理 `bw_lobby`、`bedwars_lobby`、`duels_lobby` 与 `skywars_lobby` 四座大厅及 27 个 NPC、实时全息、模式与大厅切换 GUI 和计分板。 | [crates/a05777mc-lobby](crates/a05777mc-lobby) |
| `a05777mc-bwaddons` | 起床战争玩法扩展，`rlib` + `cdylib` 双模式，提供左键快速存箱与极速起床玩法。 | [crates/a05777mc-bwaddons](crates/a05777mc-bwaddons) |
| `a05777mc-killtitle` | 持久化击杀称号插件，`rlib` + `cdylib` 双模式，含 4 阶双语称号、聊天前缀与 Tablist 排序。 | [crates/a05777mc-killtitle](crates/a05777mc-killtitle) |
| `a05777mc-owner-announcer` | 服主与特邀玩家进服横幅播报插件，`rlib` + `cdylib` 双模式，文案由配置自定义。 | [crates/a05777mc-owner-announcer](crates/a05777mc-owner-announcer) |
| `a05777mc-skins` | 离线正版皮肤修复与实时 `/skin` 换肤插件，`rlib` + `cdylib` 双模式，纯 Rust TLS 与双语提示。 | [crates/a05777mc-skins](crates/a05777mc-skins) |
| `a05777mc-auth` | 离线登录验证插件，`rlib` + `cdylib` 双模式，支持 PBKDF2-HMAC-SHA256 注册/登录、同 IP 会话恢复与未登录锁定。 | [crates/a05777mc-auth](crates/a05777mc-auth) |
| `a05777mc-social` | 好友、私聊与组队插件，`rlib` + `cdylib` 双模式，含 `/f`、`/p`、`/pc`、`/msg`、`/r`、`/p warp`、`/p duel`、大厅自动跟随与交互 GUI。 | [crates/a05777mc-social](crates/a05777mc-social) |
| `a05777mc-replay` | 决斗、起床战争与空岛战争（`S-`）20 Hz 增量 `.rplay.gz` 录像录制（异步后台存储）与实时 NPC 播放插件，`rlib` + `cdylib` 双模式，含快进倒带/倍速控制栏、回放浏览器 GUI 与举报自动锁定。 | [crates/a05777mc-replay](crates/a05777mc-replay) |
| `a05777mc-moderation` | 风纪管理与举报插件，`rlib` + `cdylib` 双模式，含 `/mute`、`/tempban`、`/history`、`/unban` 联动同步、自动锁回放的 `/report` GUI 与 `/reports`。 | [crates/a05777mc-moderation](crates/a05777mc-moderation) |
| `a05777mc-server` | 异步服务端核心、`MojangSessionVerifier`、20 TPS 主循环、原生跨版本工作台、反作弊桥接、虚拟实体与 CLI 入口。 | [crates/a05777mc-server](crates/a05777mc-server) |
| `a05777mc-integration-tests` | 基于多版本 `MockMcClient` 的真实 TCP 端到端测试套件。 | [crates/a05777mc-integration-tests](crates/a05777mc-integration-tests) |

</details>

<details>
<summary><strong>指令参考（22 条核心指令 + 34 条插件指令）</strong></summary>

### 服务端核心指令（22）

实现见 [crates/a05777mc-server/src/commands.rs](crates/a05777mc-server/src/commands.rs)，控制台与 OP 默认拥有全部权限：

| 指令 | 别名 | 用法 | 权限节点 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `/help` | `?` | `/help [command]` | 无 | 列出可用指令或查看单条指令用法。 |
| `/list` | `who`, `online` | `/list` | 无 | 显示在线人数及每位玩家的客户端版本。 |
| `/plugins` | `pl` | `/plugins` | 无 | 列出已加载插件名称与版本。 |
| `/version` | `ver`, `about` | `/version` | 无 | 显示服务端版本、支持的协议范围与当前客户端协议号。 |
| `/say` | — | `/say <message>` | `a05777mc.command.say` | 向全服广播服务端消息。 |
| `/tell` | `msg`, `w` | `/tell <player> <message>` | 无 | 向指定在线玩家发私聊（加载 `a05777mc-social` 后附带禁言校验与 `/r` 快捷回复）。 |
| `/gamemode` | `gm` | `/gamemode <mode> [player]` | `a05777mc.command.gamemode` | 切换自身或指定玩家的游戏模式。 |
| `/tp` | `teleport` | `/tp [target] <dest \| x y z>` | `a05777mc.command.tp` | 将玩家传送到目标玩家或坐标。 |
| `/time` | — | `/time <set\|add\|query> [value]` | `a05777mc.command.time` | 查询或修改当前世界时间。 |
| `/setblock` | — | `/setblock <x> <y> <z> <block> [meta]` | `a05777mc.command.setblock` | 在指定坐标放置方块。 |
| `/give` | — | `/give <player> <item_id> [count] [damage]` | `a05777mc.command.give` | 给予玩家指定物品堆叠。 |
| `/kick` | — | `/kick <player> [reason]` | `a05777mc.command.kick` | 踢出指定在线玩家。 |
| `/ban` | — | `/ban <player> [reason]` | `a05777mc.command.ban` | 永久封禁指定玩家。 |
| `/unban` | `pardon` | `/unban <player>` | `a05777mc.command.unban` | 解除封禁（同时联动 `a05777mc-moderation` 清除生效中的临时封禁）。 |
| `/banlist` | `bans` | `/banlist` | `a05777mc.command.banlist` | 查看永久封禁名单。 |
| `/op` | — | `/op <player>` | `a05777mc.command.op` | 授予玩家 OP 权限。 |
| `/deop` | — | `/deop <player>` | `a05777mc.command.deop` | 撤销玩家 OP 权限。 |
| `/stop` | `shutdown` | `/stop` | `a05777mc.command.stop` | 保存全部已加载世界、卸载插件并退出服务端。 |
| `/tps` | — | `/tps` | 无 | 查看当前实时 TPS。 |
| `/save-all` | `save` | `/save-all` | `a05777mc.command.save` | 立即将已加载世界的脏区块写入 `.mca` 文件。 |
| `/bungee` | — | `/bungee <connect <server> [player] \| servers \| server \| count <server>>` | `a05777mc.command.bungee` | 借由在线玩家连接发送 BungeeCord 代理插件消息。 |
| `/ac` | `anticheat` | `/ac <status \| alerts \| violations <player> \| exempt <player> [on\|off] \| reset <player> \| toggle <check> \| reload>` | `a05777mc.anticheat.admin` | 查看反作弊状态、开关实时警报、查删 VL、豁免与热重载配置。 |

### 内置插件指令（34）

| 指令 | 别名 | 所属插件 | 权限节点 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `/bw` | `bedwars` | `a05777mc-bedwars` | 玩家子命令无 / 管理需 `a05777mc.bedwars.admin` | 起床战争指令：`join`、`leave`、`rejoin`、`spectate`、`tp`、`stats`、`quickbuy`、`shop`、`upgrades`、`shout`、`list`、`forcestart`、`forcestop`、`admin`，详见 [BEDWARS.md](docs/zh-CN/BEDWARS.md)。 |
| `/fb` | `fastbridge`, `bridge` | `a05777mc-bwaddons` | 无 | 开关或查看极速起床的极速搭桥状态：`/fb [on \| off \| status]`。 |
| `/sw` | `skywars` | `a05777mc-skywars` | 玩家子命令无 / 管理需 `a05777mc.skywars.admin` | 单人空岛战争（普通/疯狂）：打开模式选择 GUI（`90`）、`join`/`play`、`leave`、`kit`（GUI `91`）、`perks`（GUI `92`）、`spectate`、`stats`、`top`、`forcestart`、`forcestop`。 |
| `/duel` | `duels`, `1v1` | `a05777mc-duels` | 无 | 7 模式 `1v1`/`2v2` 决斗指令：打开模式菜单、`queue`、`kit`、`leave`/`cancel`/`exit`/`unqueue`、`accept`、`decline`、`stats`、`top`、`spectate` 或向 `<玩家>` 发起约战。 |
| `/lobby` | — | `a05777mc-lobby` | 无 | 退出当前竞技场并传送到目标大厅：`/lobby [main \| bw \| duels \| sw]`（同插件另注册 `/hub [main \| bw \| duels \| sw]` 主指令）。 |
| `/bwlobby` | — | `a05777mc-lobby` | 无 | 直达起床战争专属大厅（`bedwars_lobby`）。 |
| `/duellobby` | — | `a05777mc-lobby` | 无 | 直达决斗竞技专属大厅（`duels_lobby`）。 |
| `/swlobby` | `skywarslobby` | `a05777mc-lobby` | 无 | 直达空岛战争专属大厅（`skywars_lobby`）。 |
| `/npc` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | 大厅 NPC 管理：`/npc <list \| reload \| tp <id>>`。 |
| `/setlobby` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | 保存当前位置为指定大厅出生点：`/setlobby [main \| bw \| duels \| sw]`。 |
| `/friend` | `f`, `friends` | `a05777mc-social` | 无 | 好友界面与管理：`/f [gui \| add \| accept \| decline \| remove \| list \| requests \| help]`。 |
| `/party` | `p`, `parties` | `a05777mc-social` | 无 | 组队界面与管理：`/p [gui \| invite \| accept \| decline \| leave \| kick \| promote \| disband \| list \| warp \| chat \| duel <模式> \| <玩家>]`。 |
| `/pc` | `pchat` | `a05777mc-social` | 无 | 发送队内聊天：`/pc <消息>`。 |
| `/msg` | `tell`, `w`, `whisper` | `a05777mc-social` | 无 | 发送私聊消息（附带禁言校验与快捷回复记录）：`/msg <玩家> <消息>`。 |
| `/r` | `reply` | `a05777mc-social` | 无 | 回复最近一次私聊对象：`/r <消息>`。 |
| `/replay` | `replays`, `rp` | `a05777mc-replay` | 玩家子命令无 / 管理需 `a05777mc.replay.staff` | 浏览、观看、查询或锁定对局回放：`/replay [gui \| list [玩家] \| watch <id> \| info <id> \| lock <id> [原因] \| leave \| help]`。 |
| `/mute` | — | `a05777mc-moderation` | `a05777mc.moderation.mute` | 全频道与离线不区分大小写禁言：`/mute <玩家> [时长] [原因...]`。 |
| `/unmute` | — | `a05777mc-moderation` | `a05777mc.moderation.mute` | 解除禁言：`/unmute <玩家>`。 |
| `/mutelist` | — | `a05777mc-moderation` | `a05777mc.moderation.mute` | 查看当前生效中的禁言名单。 |
| `/tempban` | — | `a05777mc-moderation` | `a05777mc.moderation.tempban` | 临时封禁玩家：`/tempban <玩家> <时长> [原因...]`。 |
| `/untempban` | `pardon-temp` | `a05777mc-moderation` | `a05777mc.moderation.tempban` | 解除临时封禁：`/untempban <玩家>`。 |
| `/tempbanlist` | — | `a05777mc-moderation` | `a05777mc.moderation.tempban` | 查看当前生效中的临时封禁名单。 |
| `/history` | `checkpunish`, `punishments` | `a05777mc-moderation` | `a05777mc.moderation.history` | 查询指定玩家的处罚历史：`/history <玩家>`。 |
| `/report` | — | `a05777mc-moderation` | 无 | 通过交互 GUI 举报玩家并自动锁定对局录像：`/report <玩家> [原因...]`。 |
| `/reports` | — | `a05777mc-moderation` | `a05777mc.moderation.staff` | 管理员举报队列：`/reports [open \| all \| claim <id> \| close <id> [备注] \| watch <id>]`。 |
| `/bcinfo` | `bungeeinfo` | `a05777mc-example-plugin` | `a05777mc.command.bungee` | 查询 BungeeCord 当前子服名与代理服务器列表。 |
| `/welcome` | — | `a05777mc-example-plugin` | 无 | 发送带点击建议与悬停提示的富文本消息。 |
| `/skin` | `sr`, `skins` | `a05777mc-skins` | 玩家子命令无 / 管理需 `a05777mc.skins.admin` | 皮肤修复与换肤：`/skin <玩家名 \| update \| clear [玩家] \| set <玩家> <皮肤名> \| reload>`。 |
| `/register` | `reg` | `a05777mc-auth` | 无 | 注册离线登录账号：`/register <密码> <确认密码>`。 |
| `/login` | `l` | `a05777mc-auth` | 无 | 输入密码登录已注册账号：`/login <密码>`。 |
| `/changepassword` | `cp` | `a05777mc-auth` | 无 | 修改当前账号密码：`/changepassword <旧密码> <新密码>`。 |
| `/logout` | — | `a05777mc-auth` | 无 | 退出当前登录会话并重新锁定玩家。 |
| `/unregister` | — | `a05777mc-auth` | 无 | 注销当前已注册账号：`/unregister <当前密码>`。 |
| `/auth` | — | `a05777mc-auth` | `a05777mc.auth.admin` | 管理员账号维护：`/auth <register \| changepassword \| unregister \| forcelogin \| info \| reload>`。 |

</details>

---

## 文档索引

- [系统架构设计](docs/zh-CN/ARCHITECTURE.md) · [Protocol 47 线协议规范](docs/zh-CN/PROTOCOL_1_8_9.md) · [多版本兼容指南](docs/zh-CN/MULTIVERSION.md)
- [起床战争引擎指南](docs/zh-CN/BEDWARS.md) · [BedWars 扩展开发指南](docs/zh-CN/BEDWARS_API.md) · [特色玩法与运营插件](docs/zh-CN/SPECIAL_PLUGINS.md)
- [原创地图资产清单](maps/SOURCES.md) · [主大厅与地图工具指南](docs/zh-CN/LOBBY_AND_MAPS.md) · [内置反作弊说明](docs/zh-CN/ANTICHEAT.md)
- [插件开发教程](docs/zh-CN/PLUGIN_DEVELOPMENT.md) · [BungeeCord 部署指南](docs/zh-CN/BUNGEECORD.md) · [配置与 CLI 参考](docs/zh-CN/CONFIGURATION.md) · [测试与验证指南](docs/zh-CN/TESTING.md)

## 许可证

a05777MC 源代码以及 `maps/` 下全部 18 张原创程序化生成起床战争世界、4 张原创空岛战争地图、5 张原创决斗竞技场与 4 座大厅世界（`bw_lobby`、`bedwars_lobby`、`duels_lobby`、`skywars_lobby`）统一采用 **GNU Affero General Public License v3.0（`AGPL-3.0-only`）** 开源，不含第三方版权地图资产。详见 [LICENSE](LICENSE) 与 [maps/SOURCES.md](maps/SOURCES.md)。
