# 特色玩法与运营插件指南

[English](../SPECIAL_PLUGINS.md) | **简体中文**

除了四层大厅 `a05777mc-lobby`（`Lobby`）和起床战争核心 `a05777mc-bedwars`（`BedWars`），工作区还内置了 10 个默认启用的独立玩法与运营插件（另含按需启用的示例插件 `a05777mc-example-plugin` `ExamplePlugin`，共 13 个内置插件）。它们默认由 `a05777mc-server` 静态注册兜底，同时支持编译为 `.so`/`.dylib`/`.dll` 放入 `plugins/` 覆盖运行：

1. [`a05777mc-bwaddons`](../../crates/a05777mc-bwaddons/src/lib.rs)（`BedWarsAddons`）— 起床战争玩法扩展：快速存箱与极速起床。
2. [`a05777mc-killtitle`](../../crates/a05777mc-killtitle/src/lib.rs)（`KillTitle`）— 持久化累计击杀称号、聊天前缀与 Tablist 排序。
3. [`a05777mc-owner-announcer`](../../crates/a05777mc-owner-announcer/src/lib.rs)（`OwnerAnnouncer`）— 服主与特邀玩家进服全服横幅。
4. [`a05777mc-skins`](../../crates/a05777mc-skins/src/lib.rs)（`Skins`）— 离线正版皮肤修复与实时 `/skin` 换肤。
5. [`a05777mc-auth`](../../crates/a05777mc-auth/src/lib.rs)（`Auth`）— AuthMe 风格离线账号注册、PBKDF2-HMAC-SHA256 密码登录、同 IP 会话恢复与未登录锁定。
6. [`a05777mc-duels`](../../crates/a05777mc-duels/src/lib.rs)（`Duels`）— 7 模式 `1v1`/`2v2` 决斗，含装备布局编辑器、排队、约战、观战传送器、战绩排行榜与 5 张 `48×48` 竞技场。
7. [`a05777mc-skywars`](../../crates/a05777mc-skywars/src/lib.rs)（`SkyWars`）— 单人空岛战争（普通/疯狂，2–12 人），含 4 张原创 12 浮岛地图、8 免费经典职业、6 项完赛解锁天赋、`3×4×3` 等待玻璃笼、分层孤岛与中岛宝箱及补给/末日、矿石自动冶炼、软观战与回放 `S-` 联动。
8. [`a05777mc-social`](../../crates/a05777mc-social/src/lib.rs)（`Social`）— 好友、私聊与组队系统（`/f`、`/p`、`/pc`、`/msg`、`/r`、`/p warp`、`/p duel`、大厅自动跟随、起床组队同队拉入、`InSkyWars` 状态联动与交互 GUI）。
9. [`a05777mc-replay`](../../crates/a05777mc-replay/src/lib.rs)（`Replay`）— 决斗、起床战争与空岛战争（`S-`）20 Hz 增量 `.rplay.gz` 录像录制（异步后台存储）与实时只读 NPC 回放（带倒带快进/倍速控制栏、浏览器 GUI 与举报自动锁定）。
10. [`a05777mc-moderation`](../../crates/a05777mc-moderation/src/lib.rs)（`Moderation`）— 风纪管理与玩家举报（`/mute`、`/tempban`、`/history`、`/unban` 联动同步、自动锁录像的 `/report` GUI 与 `/reports`）。

> 熟悉传统 Java 版 `bwaddons` 的服主可能会问 QQ 群播报去哪了。移植时我们刻意砍掉了 QQ 机器人通知，只保留与局内玩法直接相关的快速存箱和极速起床——游戏主进程没必要耦合外部 IM 协议和容易阻塞的第三方回调，群通知交给外部日志采集或独立小工具更稳妥。

## 1. 起床战争玩法扩展（`a05777mc-bwaddons`）

插件 ID 为 `"a05777mc-bwaddons"`，依赖 `"a05777mc-bedwars"` 并从 `ServiceRegistry` 获取 `Arc<dyn BedwarsApi>`，默认读取 [config/bwaddons.toml](../../config/bwaddons.toml)，字段说明见 [CONFIGURATION.md](./CONFIGURATION.md#24-configbwaddonstoml)。所有局内反馈消息均随 `ServerHandle::language()` 自动切换中英文。

### 1.1 快速存箱

实现见 [deposit.rs](../../crates/a05777mc-bwaddons/src/deposit.rs)。开启 `quick_deposit_enabled` 后，处于 `Playing` 状态且非旁观的玩家手持铁锭、金锭、钻石或绿宝石**左键点击**箱子、陷阱箱或末影箱时，插件会直接将手上的货币存入服务端原生 27 格持久容器：

- 全部存入时清空当前手槽、发送双语存入提示并播放关箱音效。
- 容器空间不足时将未存入余量放回手槽，并提示已存入数量和容器已满。

### 1.2 极速起床

实现见 [rush.rs](../../crates/a05777mc-bwaddons/src/rush.rs)，作用于 `bwaddons.toml` 的 `rush` 列表指定的全部竞技场：

- **开局三层自动包床**：监听 `BedwarsGameStartEvent`，读取各参战队伍的床坐标，以床底高度为基准做 3 圈 6 邻域 BFS 填充空气，从内到外依次铺设橡木木板、队伍颜色羊毛和队伍颜色染色玻璃。所有自动方块均登记进 `BedwarsApi::register_placed_block`，保证局内可拆、赛后按变动表增量回滚。
- **开局 4 级满熔炉**：通过 `set_team_forge_rates` 将各队熔炉覆写为铁锭每 20 ticks 产 4 个（上限 120）、金锭每 40 ticks 产 4 个（上限 80）、绿宝石每 200 ticks 产 2 个（上限 20），并同步把升级菜单中的 `"iron_forge"` 设为 4 级。
- **极速搭桥**：在 Rush 房间内手持可放置方块（ID `1..=255`）左键空气即可切换开关。开启后每次放块会沿放置方向每 `fast_bridge_period_ticks` 自动向前延伸最多 `fast_bridge_max_blocks` 个同种方块；遇到非空气、越界、比赛结束或与任意玩家碰撞箱重叠时立刻停止。离开房间、断线或对局结束时自动重置开关。

仓库预置了四份复用原创 `.mca` 世界的极速起床房间配置：`rush_sunspire`、`rush_clockwork`、`rush_amber` 与 `rush_oasis_4v4`，可通过起床大厅 `bw_rush` NPC、模式选择菜单或 `/bw join rush` 进入；局内也支持用 `/fb [on|off|status]` 切换极速搭桥。

## 2. 持久化击杀称号（`a05777mc-killtitle`）

实现见 [crates/a05777mc-killtitle/src/lib.rs](../../crates/a05777mc-killtitle/src/lib.rs)，插件 ID 为 `"a05777mc-killtitle"`。

### 2.1 四阶称号与 Tablist 排序

称号前缀通过 `KillTitleTier::localized_prefix` 随服务端语言自动切换：

| 称号阶位 | 累计击杀 | 中文前缀 (`zh`) | 英文前缀 (`en`) | Scoreboard 团队名 | 颜色索引 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `God` | `>= 2000` | `§e§l[战神]` | `§e§l[Warlord]` | `"kt_01_god"` | `14` Yellow |
| `Elite` | `500..1999` | `§b[精锐]` | `§b[Elite]` | `"kt_02_elite"` | `11` Aqua |
| `Warrior` | `100..499` | `§a[悍将]` | `§a[Fighter]` | `"kt_03_warrior"` | `10` Green |
| `Newbie` | `0..99` | `§7[新兵]` | `§7[Recruit]` | `"kt_04_newbie"` | `7` Gray |

原版客户端按 Scoreboard Team 名称字典序排列 Tab 列表，因此 `"kt_01_god"` 到 `"kt_04_newbie"` 可以自然把高阶称号排在前面。

### 2.2 击杀去重、局内让位与落盘

插件同时监听 `BedwarsPlayerKillEvent` 与 `PlayerDeathEvent`：只要检测到已注册 `BedwarsApi` 且击杀者或受害者处于起床对局中，兜底的 `PlayerDeathEvent` 就会跳过，避免同一场击杀被记两次。晋升新称号时会刷新全服 Tablist 团队、广播双语祝贺并播放升级音效；聊天前缀在 `PlayerChatEvent` 阶段检查是否已包含中/英文称号标签以防重复拼接。

当玩家身处进行中的起床对局时，称号插件主动让位给起床战争的队色前缀；进服、切世界或重生后延迟 20 ticks 同步，赛后延迟 120 ticks（6 秒，刚好错开 5 秒胜利展示）恢复个人称号，离服时主动清理其他客户端里残留的 `kt_*` 团队条目。

击杀数据默认持久化到 `data/kill_titles.json`。写盘通过脏标记合并交给独立后台线程以临时文件原子替换完成，不会阻塞 20 TPS 主循环，关服前会等待最后一轮写盘结束。

## 3. 服主与特邀玩家进服播报（`a05777mc-owner-announcer`）

实现见 [crates/a05777mc-owner-announcer/src/lib.rs](../../crates/a05777mc-owner-announcer/src/lib.rs)，默认读取 [config/owner_announcer.toml](../../config/owner_announcer.toml)。因为横幅内容属于服主个性化文案，此插件**不**随 `language` 自动翻译，完全按配置文件原样广播：

```toml
# 可选：按 UUID 精确匹配（优先级高于用户名，离线模式下同样防冒充）
# [announcements_by_uuid]
# "00000000-0000-0000-0000-000000000000" = ["§6§l欢迎服主回归！"]

# 可选：online_mode = false 时是否允许按用户名匹配
# allow_offline_username_match = true

[announcements]
a05777 = [
  "§6§l========================================",
  "§c§l★ 腐竹降临 ★ §e服主 §b§l\"a05777\" §6§l已进入服务器！",
  "§6§l========================================",
]
```

匹配顺序优先查 `announcements_by_uuid`，未命中再忽略大小写查 `announcements`。在离线模式下将 `allow_offline_username_match` 设为 `false` 可防止玩家改名冒充服主。命中后插件会清空默认进服提示并逐行广播横幅；配置文件缺失或解析失败时回退空配置，不会硬编码广播任何名单。

## 4. 正版皮肤修复与实时换肤（`a05777mc-skins`）

实现见 [crates/a05777mc-skins/src/lib.rs](../../crates/a05777mc-skins/src/lib.rs)，读取 [config/skins.toml](../../config/skins.toml) 并将缓存与自定义绑定保存到 `data/skins_cache.json`，全部配置项见 [CONFIGURATION.md](./CONFIGURATION.md#25-其他插件配置与数据文件)。

### 4.1 关键设计

**纯 Rust TLS 与备用回退**
默认 `MojangSkinProvider` 使用 `ureq` 搭配 `rustls`，不依赖系统 OpenSSL，方便 Linux 编译和 Windows 交叉编译。请求优先访问 Mojang 官方接口获取 UUID 与带签名的 `textures`；遇到 HTTP 429 限流或超时且开启 `fallback_api_enabled` 时自动切到 Ashcon 备用接口，并强制 64 KiB 响应体上限与超时控制。

**无阻塞缓存注入与后台去重拉取**
在 `PlayerPreLoginEvent` 阶段按“自定义 `/skin` 绑定 → 同名正版皮肤 → 可选 `default_skin`”查内存与磁盘缓存；命中时直接在发送 `LoginSuccess` 前把 `textures` 写入档案，进服第一帧即显示正确皮肤。未命中或过期时不会阻塞登录线程，而是在 `PlayerJoinEvent` 后交给有界后台工作池处理（同名请求自动合并，并带递增序号防乱序覆盖），拉取完成后落盘并实时刷新。

**全版本实时自刷新**
给周围玩家换肤只需重发 `RemovePlayer`/`DestroyEntities` 与 `AddPlayer`/`SpawnPlayer`，但刷新玩家本人视角在 1.8.9–1.15.2 上要麻烦得多——老客户端收到同维度 `Respawn` 会忽略皮肤重载。核心层 `ServerHandle::set_player_skin` 在 1.8.9–1.15.2 会发一次切到异维度再立刻切回原维度的双 `Respawn`，随即恢复精确坐标、背包、经验、血量与药水；1.16–26.4.1+ 则走同维度 `Respawn` 搭配 `ChangeGameState(13)`。整个过程只在发包层完成，不会误触发 `PlayerWorldChangeEvent` 或 `PlayerRespawnEvent`。

### 4.2 `/skin` 指令

`/skin`（别名 `/sr`、`/skins`）的回复随 `ServerHandle::language()` 自动切换，中文模式带 `§a[皮肤]` / `§c[皮肤]` 前缀，英文模式带 `§a[Skins]` / `§c[Skins]` 前缀：

| 用法 | 权限要求 | 说明 |
| :--- | :--- | :--- |
| `/skin <玩家名>` | 无 | 切换自身皮肤并持久化绑定，受 `command_cooldown_secs` 冷却限制。 |
| `/skin update` | 无 | 绕过缓存重新拉取当前绑定或同名正版皮肤并立即刷新。 |
| `/skin clear`（别名 `reset`） | 无 | 清除自定义绑定，恢复同名正版皮肤或默认外观。 |
| `/skin set <目标玩家> <皮肤名>` | `a05777mc.skins.admin` | 为指定在线玩家换肤，管理员不受冷却限制。 |
| `/skin clear <目标玩家>` | `a05777mc.skins.admin` | 清除指定玩家的自定义绑定并实时刷新。 |
| `/skin reload` | `a05777mc.skins.admin` | 热重载 `config/skins.toml`。 |

## 5. 离线登录验证与未登录锁定（`a05777mc-auth`）

实现见 [crates/a05777mc-auth/src/lib.rs](../../crates/a05777mc-auth/src/lib.rs)，默认读取 [config/auth.toml](../../config/auth.toml)（完整字段见 [CONFIGURATION.md](./CONFIGURATION.md#26-configauthtomla05777mc-auth)），账号数据保存在 `data/auth.json`，采用临时文件原子替换、Unix `0o600` 权限与损坏文件自动备份写保护。

### 5.1 正版与 BungeeCord 代理模式自动停用

- **正版模式（`online_mode = true`）**：默认自动跳过密码登录验证；仅当在 `config/auth.toml` 中显式设置 `require_in_online_mode = true` 时才在正版服强制要求密码。
- **独立离线模式（`online_mode = false` 且 `bungeecord.enabled = false`）**：默认启用，玩家需注册并登录后才能操作；如需关闭可传 `--no-auth` 或在 `config/auth.toml` 设置 `enabled = false`。
- **BungeeCord / Waterfall / Velocity 代理模式（`bungeecord.enabled = true` 或 `--bungeecord`）**：默认自动停用（`require_in_bungeecord_mode = false`），正版代理后端与下游起床战争子服无需再额外传 `--no-auth`。仅在专门负责离线玩家登录的独立代理登录大厅（AuthLobby）子服上，于 `config/auth.toml` 中设置 `require_in_bungeecord_mode = true`（此时会自动使用代理转发的客户端真实 IP 进行按 IP 隔离的防爆破锁定、同 IP 注册上限与会话免密恢复）。

### 5.2 密码哈希、未登录锁定与会话恢复

- **异步 PBKDF2-HMAC-SHA256 哈希**：使用 16 字节随机盐、32 字节派生密钥与默认 `120,000` 次迭代（格式 `$pbkdf2-sha256$i=<iterations>$<salt>$<dk>`），计算和常量时间比对都在有界 OS 加密工作池中执行，不阻塞 20 TPS 主循环，敏感内存使用后自动清零。服务端日志会自动对 `/register`、`/login`、`/changepassword`、`/unregister` 与 `/auth` 的密码参数做 `***` 脱敏。
- **未登录锁定**：未完成验证前拦截移动、聊天、白名单外的指令（默认放行 `login`、`l`、`register`、`reg`）、破坏/放置方块、背包点击、丢弃/拾取物品、PvP 伤害及加入起床竞技场；按配置施加失明效果、隐藏背包、开启免伤保护，超过 `auth_timeout_seconds`（默认 `60` 秒）仍未登录则自动踢出。
- **防爆破与防冒充**：采用按 IP 隔离的 `(当前 IP + 账号)` 防爆破锁定，连续输错达到 `max_failed_attempts`（默认 `5` 次）后仅临时锁定该 IP 对该账号的登录 `lockout_seconds`（默认 `300` 秒），其他 IP 上的正常玩家不受影响；同时对单 IP 跨账号爆破提供 `3×` 总次数（默认 `15` 次）保护；另有限制同 IP 注册上限（`max_accounts_per_ip = 3`）、拦截用户名作密码与常见弱口令，以及 `enforce_exact_username_case = true` 在 `PlayerPreLoginEvent` 阶段阻止大小写变体冒名顶替。
- **同 IP 会话恢复**：开启 `session_enabled = true` 后，同一 IP 在 `session_timeout_seconds`（默认 `600` 秒）内重连可免密恢复登录态，直到超时或玩家执行 `/logout`。

### 5.3 跨插件 `AuthApi` 与 `PlayerAuthSuccessEvent`

插件在 `ServiceRegistry` 注册跨 `cdylib` 的 `Arc<dyn AuthApi>`（`is_authenticated`、`is_locked`、`is_registered`），并在登录、注册或会话恢复成功时派发 `PlayerAuthSuccessEvent { uuid, username, resumed_session }`：

- `a05777mc-owner-announcer` 会推迟离线服主进服横幅，待 `PlayerAuthSuccessEvent` 触发后再播报，防止改名冒充。
- `a05777mc-skins` 对尚未解锁的玩家推迟实时换肤刷新，待验证通过后再下发。
- `a05777mc-lobby`、`a05777mc-bedwars`、`a05777mc-duels`、`a05777mc-skywars` 与 `a05777mc-bwaddons` 会检查 `AuthApi::is_locked`，防止未登录玩家进入竞技场或触发扩展交互；`a05777mc-auth` 并在空岛战争对局期间阻止 `/logout` 及支持管理员强制移出。

### 5.4 登录验证指令

| 指令 | 别名 | 权限要求 | 说明 |
| :--- | :--- | :--- | :--- |
| `/register <密码> <确认密码>` | `reg` | 无 | 注册新账号并自动解锁当前会话。 |
| `/login <密码>` | `l` | 无 | 使用已注册密码登录账号。 |
| `/changepassword <旧密码> <新密码>` | `cp` | 无 | 登录后修改当前账号密码。 |
| `/logout` | — | 无 | 清除当前会话免密状态并重新锁定玩家。 |
| `/unregister <当前密码>` | — | 无 | 校验当前密码后注销自身账号。 |
| `/auth <register\|changepassword\|unregister\|forcelogin\|info\|reload>` | — | `a05777mc.auth.admin` | 管理员维护账号、强制在线玩家登录、查询注册/会话状态或热重载 `config/auth.toml`。 |

## 6. 7 模式 PvP 决斗（`a05777mc-duels`）

实现见 [crates/a05777mc-duels/src/lib.rs](../../crates/a05777mc-duels/src/lib.rs)，中文默认读取 [config/duels.toml](../../config/duels.toml)（英文模式自动选用 [config/duels.en.toml](../../config/duels.en.toml)），胜场、连胜、自定义装备布局与排行榜数据保存在 `data/duels.json`。

- **7 种 `1v1` / `2v2` 竞技模式**：
  - **Classic**：铁套、铁剑、弓箭、钓鱼竿与打火石。
  - **NoDebuff**：钻石套/剑、喷溅治疗 II、饮用迅捷 II 与抗火药水并返还空玻璃瓶、熟牛排及 16 秒冷却末影珍珠与饥饿消耗。
  - **BuildUHC**：金头、水桶/岩浆桶、搭建方块及赛后即时方块回滚。
  - **Boxing**：先命中 100 次即获胜（`boxing_hits_to_win`）。
  - **Bow**：火焰弓纯远程对决，禁用近战伤害。
  - **OP**：附魔钻石套、附魔金苹果与护甲耐久消耗。
  - **Combo**：高频无敌帧连击、附魔金苹果与护甲耐久消耗。
- **5 张竞技场与实例池**：在 5 张程序生成的 `48×48` 竞技场（`colosseum`、`courtyard`、`temple`、`oasis`、`glacier`）上按池化并发实例运行，赛后即时回滚并在闲置后自动回收。
- **装备布局编辑器、队列退出与观战传送器**：通过 `/duel kit`（或决斗大厅 `duels_kit_editor` NPC）自定义各模式快捷栏排布；排队期间提供 8 号槽红床退队物品、聊天栏可点击取消按钮、实时 ActionBar 排队计时、NPC/GUI 再次点击取消以及 `/duel cancel|exit|unqueue`（含 `/duel leave`）；观战者提供交互式观战传送器。
- **跨插件联动**：注册 `DuelsApi`，对接 `duels_lobby` 专属大厅（7 大模式 NPC、装备布局编辑器、回放入口），支持 `/p duel <模式>` 组队私房决斗，通过 `ReplayApi` 自动录制对局，提供竞技场工作台保护，并与 `AuthApi`、`BedwarsApi` 及 `SkywarsApi` 隔离状态。
- **`/duel` 指令**（别名 `/duels`、`/1v1`）：不带参数打开模式菜单，也支持 `queue <classic|nodebuff|builduhc|boxing|bow|op|combo> [1v1|2v2]`、`kit [模式]`、`leave`/`cancel`/`exit`/`unqueue`、`<玩家名> [模式]`、`accept [玩家]`、`decline [玩家]`、`spectate <玩家>`、`stats [玩家]`、`top [模式]` 与 `help`。

## 7. 单人空岛战争（`a05777mc-skywars`）

实现见 [crates/a05777mc-skywars/src/lib.rs](../../crates/a05777mc-skywars/src/lib.rs)，中文默认读取 [config/skywars.toml](../../config/skywars.toml)（英文模式自动选用 [config/skywars.en.toml](../../config/skywars.en.toml)），战绩、职业与天赋开关通过后台异步写入 `data/skywars.json`，并通过 `ServiceRegistry` 暴露 `SkywarsApi`。

- **双模式与 4 张原创 12 浮岛地图**：支持单人普通（`SoloNormal`）与单人疯狂（`SoloInsane`，`2–12` 人）两种模式，运行于 4 张池化并发原创地图（`aether` 浮空圣域、`frostpeak` 霜峰裂谷、`sakura` 樱岚浮岛、`oasis` 赤沙天洲；每张 32 区块，含 12 座出生岛 + 4 座对角半中岛 + 带附魔台与铁砧的中央主岛，总计 42 个宝箱）。等待阶段在岛屿上方生成 `3×4×3` 玻璃笼，常规 10 秒倒计时，满 8 人缩短至 5 秒。
- **8 个经典免费职业**：所有玩家均可免费选用 `Default`（默认）、`Knight`（骑士）、`Armorer`（护甲师）、`Scout`（斥候）、`Ecologist`（生态学者）、`Archer`（弓箭手）、`Pyro`（纵火者）、`Farmer`（农夫），通过 `/sw kit` 或职业选择 GUI（`window_id = 91`）切换。
- **6 项完赛解锁天赋**：随累计完成空岛战争局数逐步解锁：`Nourishment` 饱食（`3` 局）、`ArrowRecovery` 箭矢回收（`5` 局）、`Juggernaut` 主宰（`10` 局）、`BlazingArrows` 烈焰箭矢（`20` 局）、`EnderMastery` 末影精通（`30` 局）、`Bulldozer` 推土机（`50` 局），门槛可在 `[perk_unlock_games]` 调整；解锁后默认关闭，需在 `/sw perks` 或天赋管理 GUI（`window_id = 92`）中手动开启。
- **分层宝箱、矿石冶炼与跨版本工作台**：每局填充 36 个孤岛箱（每岛 3 个）与 6 个中岛箱（含附魔之瓶 `384` 与青金石 `351:4`），支持 180 秒一轮补给、300 秒二轮补给与 420 秒末日缩圈，破坏箱子自动掉落箱内余物。支持按镐阶自动冶炼矿石并奖励经验、末影珍珠、自动点燃 TNT、可投掷雪球与鸡蛋（虚空击杀归属与反作弊击退同步）、快捷栏右键穿戴/互换护甲，以及跨 `1.8.9–26.4.1` 原生 2×2/3×3 工作台（`52`）、附魔台（`53`）与铁砧（`54`）。
- **软观战与跨插件联动**：阵亡玩家进入软观战模式，持有观战传送指南针（槽位 `36`，GUI `window_id = 93`）、再来一局纸（槽位 `43`）与退出红床（槽位 `44`）。深度对接 `skywars_lobby` 专属大厅、通过 `ReplayApi` 录制 `S-` 录像、向 `a05777mc-social` 报告 `InSkyWars` 状态与忙碌保护、联动 `a05777mc-auth` 阻止局内 `/logout`，并与 `BedWars`、`Duels` 互斥隔离。
- **`/sw` 指令**（别名 `/skywars`）：无参数打开模式选择 GUI（`window_id = 90`），支持 `join`/`play [normal|insane]`、`leave`、`kit [职业]`、`perks [toggle <天赋>]`、`spectate <玩家>`、`stats [玩家]`、`top`，管理员（`a05777mc.skywars.admin`）可执行 `forcestart` / `forcestop`。

## 8. 好友与组队系统（`a05777mc-social`）

实现见 [crates/a05777mc-social/src/lib.rs](../../crates/a05777mc-social/src/lib.rs)，读取 [config/social.toml](../../config/social.toml)（英文模式自动选用 [config/social.en.toml](../../config/social.en.toml)），好友关系保存在 `data/social.json`，并通过 `ServiceRegistry` 暴露 `SocialApi`。

- **好友与私聊**：支持带超时机制的双向好友申请、好友上下线提醒、分页好友列表、交互式好友 GUI（`/f` / `/f gui`），以及联动禁言校验的 `/msg`（`/tell`、`/w`、`/whisper`）与 `/r`（`/reply`）私聊。
- **组队与跨插件协同**：支持组队邀请、队长移交、`/pc` 队内聊天、交互式组队 GUI（`/p` / `/p gui`）、`/p warp` 一键拉人、`/p duel <模式>` 队内决斗、队长切换大厅时大厅空闲队员自动跟随（`party_auto_follow_lobby`）、起床战争组队同步进房与同队分组，以及空岛战争 `InSkyWars` 在线状态展示与忙碌拦截。

| 指令 | 别名 | 权限要求 | 说明 |
| :--- | :--- | :--- | :--- |
| `/friend [gui\|add\|accept\|decline\|remove\|list\|requests\|help]` | `f`, `friends` | 无 | 打开好友 GUI 或管理好友与申请。 |
| `/party [gui\|invite\|accept\|decline\|leave\|kick\|promote\|disband\|list\|warp\|chat\|duel <模式>\|<玩家>]` | `p`, `parties` | 无 | 打开组队 GUI、管理成员、一键拉人或发起队内决斗。 |
| `/pc <消息>` | `pchat` | 无 | 在当前队伍频道发送消息。 |
| `/msg <玩家> <消息>` | `tell`, `w`, `whisper` | 无 | 向在线玩家发私聊（联动 `ModerationApi` 禁言拦截）。 |
| `/r <消息>` | `reply` | 无 | 快速回复最近一次私聊对象。 |

## 9. 对局录像与实时回放（`a05777mc-replay`）

实现见 [crates/a05777mc-replay/src/lib.rs](../../crates/a05777mc-replay/src/lib.rs)，读取 [config/replay.toml](../../config/replay.toml)（英文模式自动选用 [config/replay.en.toml](../../config/replay.en.toml)），20 Hz 增量录像（`.rplay.gz`）与索引通过后台异步存储于 `data/replays/`，并通过 `ServiceRegistry` 暴露 `ReplayApi`。

- **自动录制与保留策略**：自动以 20 Hz 录制决斗、起床战争与空岛战争（`ReplayMatchKind::SkyWars`，`S-` 编号）对局，增量记录移动/朝向、战斗装备与方块变动；未锁定录像按份数上限（`max_unlocked_replays`）与天数（`max_age_days`）自动清理，已锁定录像永久保留。
- **只读 NPC 实时播放控制**：在独立只读回放世界中以 NPC 与悬浮名牌还原对局，观看者可通过快捷栏控制：传送指南针（槽位 `36`）、`-10s` 倒带并回滚方块（槽位 `38`）、减速（槽位 `39`）、暂停/继续（槽位 `40`）、加速（槽位 `41`，`0.25x`–`4x`）、`+10s` 快进（槽位 `42`）与退出床（槽位 `44`），配合实时 ActionBar 进度条显示。
- **回放浏览器与举报自动锁定**：执行 `/replay`（别名 `/replays`、`/rp`）或点击决斗大厅 `duels_replays`、空岛大厅 `sw_replays` NPC 打开浏览器 GUI；玩家提交 `/report` 时，`a05777mc-moderation` 自动调用 `ReplayApi::lock_replay` 锁定相关录像，管理员可直接 `/reports watch <id>` 或 `/replay watch <id>` 复盘（需 `a05777mc.replay.staff` / `a05777mc.replay.admin`）。

## 10. 风纪管理与玩家举报（`a05777mc-moderation`）

实现见 [crates/a05777mc-moderation/src/lib.rs](../../crates/a05777mc-moderation/src/lib.rs)，读取 [config/moderation.toml](../../config/moderation.toml)（英文模式自动选用 [config/moderation.en.toml](../../config/moderation.en.toml)），禁言、临时封禁、处罚历史与玩家举报保存在 `data/moderation.json`，并暴露 `ModerationApi`。

- **全频道禁言与临封联动**：禁言覆盖公屏聊天、`/msg`/`/tell`、`/r`、`/pc` 及起床 `/bw shout`，并支持对离线玩家不区分大小写执行；临时封禁在 `PlayerPreLoginEvent` 阶段拦截，且与核心 `/unban` 指令联动，执行 `/unban <玩家>` 时同步清除临时封禁并记入历史。
- **交互式 `/report` GUI 与自动锁录像**：玩家通过 `/report <玩家> [原因...]` 提交举报（带防刷冷却与离线不久玩家窗口）；开启 `auto_lock_replay_on_report = true` 时自动锁定被举报玩家的当前或最近一场录像。

| 指令 | 别名 | 权限要求 | 说明 |
| :--- | :--- | :--- | :--- |
| `/mute <玩家> [时长] [原因...]` | — | `a05777mc.moderation.mute` | 全频道禁言在线或离线玩家。 |
| `/unmute <玩家>` | — | `a05777mc.moderation.mute` | 解除禁言。 |
| `/mutelist` | — | `a05777mc.moderation.mute` | 查看生效中的禁言名单。 |
| `/tempban <玩家> <时长> [原因...]` | — | `a05777mc.moderation.tempban` | 临时封禁玩家（如 `30m`、`12h`、`7d`）。 |
| `/untempban <玩家>` | `pardon-temp` | `a05777mc.moderation.tempban` | 解除临时封禁。 |
| `/tempbanlist` | — | `a05777mc.moderation.tempban` | 查看生效中的临时封禁名单。 |
| `/history <玩家>` | `checkpunish`, `punishments` | `a05777mc.moderation.history` | 查询玩家处罚历史记录。 |
| `/report <玩家> [原因...]` | — | 无 | 打开举报 GUI 或直接提交举报（自动锁定录像）。 |
| `/reports [open\|all\|claim <id>\|close <id> [备注]\|watch <id>]` | — | `a05777mc.moderation.staff` | 查看、认领、关闭举报或直接观看关联录像。 |

## 11. CLI 控制与动态库部署

这 10 个独立插件的禁用开关与路径覆盖参数（`--no-bwaddons`、`--no-killtitle`、`--no-owner-announcer`、`--no-skins`、`--no-auth`、`--no-duels`、`--no-skywars`、`--no-social`、`--no-replay`、`--no-moderation` 及各自 `--*-config`/`--*-data` 参数）统一收录在 [CONFIGURATION.md](./CONFIGURATION.md#3-cli-启动参数完整列表)。若 `plugins/` 目录下已放入同 ID 的 `.so`/`.dylib`/`.dll`，服务端会自动跳过对应内置兜底实例。

单独将这 10 个插件编译为外部动态库放入 `plugins/`：

```bash
cargo build --release --lib -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-duels -p a05777mc-skywars -p a05777mc-social -p a05777mc-replay -p a05777mc-moderation
mkdir -p plugins
cp target/release/liba05777mc_{bwaddons,killtitle,owner_announcer,skins,auth,duels,skywars,social,replay,moderation}.so plugins/
```

外部动态库默认沿用上述相对配置和数据路径，且必须与宿主机使用相同的 `rustc` 版本、构建配置与 SDK 编译，ABI 要求见 [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-动态插件的-abi-与卸载安全)。
