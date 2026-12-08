# RustMC 特色玩法与运营插件指南

除了主大厅（[`rustmc-lobby`](../crates/rustmc-lobby/src/lib.rs)）和起床战争核心引擎（[`rustmc-bedwars`](../crates/rustmc-bedwars/src/lib.rs)），工作区还内置了 **4 个独立的玩法与运营插件 Crate**。它们默认作为 `rustmc-server` 的兜底插件静态注册，同时也都配置了 `crate-type = ["rlib", "cdylib"]` 并调用 `declare_plugin!`，可以随时编译成 `.so` / `.dylib` / `.dll` 放进 `plugins/` 目录覆盖运行：

1. **[`rustmc-bwaddons`](../crates/rustmc-bwaddons/src/lib.rs)**（`id = "rustmc-bwaddons"`）：起床战争玩法扩展，包含快速存箱（Quick Deposit）与极速起床（Rush）两个模块。
2. **[`rustmc-killtitle`](../crates/rustmc-killtitle/src/lib.rs)**（`id = "rustmc-killtitle"`）：持久化累计击杀称号，提供 4 阶聊天前缀、Tablist 队伍排序与升阶全服播报。
3. **[`rustmc-owner-announcer`](../crates/rustmc-owner-announcer/src/lib.rs)**（`id = "rustmc-owner-announcer"`）：配置驱动的服主与特邀玩家进服全服横幅。
4. **[`rustmc-skins`](../crates/rustmc-skins/src/lib.rs)**（`id = "rustmc-skins"`）：SkinsRestorer 风格的离线正版皮肤修复与实时 `/skin` 换肤插件，采用纯 Rust TLS 与全版本无副作用自刷新。

> **关于 `rustmc-bwaddons` 的取舍**：熟悉传统 Java 版 `bwaddons` 的服主可能会问 QQ 群提醒去哪了。我们在移植时刻意删掉了 QQ 机器人通知，只保留和局内机制直接相关的快速存箱与极速起床——游戏主进程不需要绑死在外部 IM 协议或容易卡顿的第三方 HTTP 回调上，需要群播报的话放在外部日志采集或独立小工具里会更稳妥。

---

## 1. 起床战争玩法扩展（`rustmc-bwaddons`）

- **插件 ID**：`"rustmc-bwaddons"`
- **依赖插件**：`["rustmc-bedwars"]`（经 `PluginManager` 拓扑排序在 `BedwarsPlugin` 之后启用，从 `ServiceRegistry` 获取 `Arc<dyn BedwarsApi>`）
- **默认配置**：[config/bwaddons.toml](../config/bwaddons.toml)（常量 `DEFAULT_BWADDONS_CONFIG_PATH = "config/bwaddons.toml"`）
- **构造方法**：`BwAddonsPlugin::new()`、`with_config_path(path)`、`with_config(cfg)`

### 1.1 快速存箱（Quick Deposit）

实现见 [crates/rustmc-bwaddons/src/deposit.rs](../crates/rustmc-bwaddons/src/deposit.rs)。

开启 `quick_deposit_enabled = true` 后，满足以下条件即触发快速存箱：
1. 玩家正处于进行中的起床战争对局（`ArenaState::Playing` 且非 `GameMode::Spectator`）。
2. 主手持四种货币之一：**铁锭（`265`）**、**金锭（`266`）**、**钻石（`264`）** 或 **绿宝石（`388`）**。
3. **左键点击**（`!ev.is_right_click`）箱子（`54`）、陷阱箱（`146`）或末影箱（`130`）。

执行流程：
- 普通箱子/陷阱箱调用 `ServerHandle::deposit_to_chest(&snap.world, pos, stack)`；末影箱调用 `ServerHandle::deposit_to_ender_chest(uuid, stack)`。两者都直接写入服务端原生的 27 格持久容器，玩家右键打开箱子或个人末影箱就能照常取出。
- 全部存入返回 `Ok(())`：清空当前快捷栏槽位，发送 `§a已将 <N> 个<货币名>存入<容器名>。`，播放 `"random.chestclosed"` 音效并取消交互事件。
- 容器空间不足返回 `Err(remainder)`：把没存进去的余量放回手槽，提示已存入数量并补发 `§c该箱子已满！` / `§c你的末影箱已满！`。

### 1.2 极速起床（Rush Mode）

实现见 [crates/rustmc-bwaddons/src/rush.rs](../crates/rustmc-bwaddons/src/rush.rs)，作用于 `bwaddons.toml` 中 `rush` 列表指定的全部竞技场 ID：

1. **开局三层自动包床（`protect_bed`）**：
   - 监听 `BedwarsGameStartEvent`，通过 `BedwarsApi::arena_team_beds(&ev.arena_id)` 读取所有参战队伍的 `(TeamColor, bed_foot, bed_head)`。
   - 以床的最低高度 `min_y = foot.y.min(head.y)` 为底面，沿 6 邻域做 3 圈 BFS 扩散（只填充空气且避开床方块），从内到外依次铺设：
     - 第 1 层：橡木木板（`5:0`）
     - 第 2 层：对应队伍颜色羊毛（`35:color.wool_meta()`）
     - 第 3 层：对应队伍颜色染色玻璃（`95:color.wool_meta()`）
   - 每个自动铺出的方块都会登记到 `BedwarsApi::register_placed_block(arena_id, pos)`，这样对局里玩家可以直接挖掉，赛后也能由 `ArenaBlockTracker` 一次 $O(\Delta)$ 回滚干净。
2. **开局 4 级满熔炉（Tier-4 Forge）**：
   - 对每个队伍调用 `BedwarsApi::set_team_forge_rates` 覆写为 `ForgeRatesOverride`：
     - 铁锭：每 `20` ticks 产出 `4` 个，堆叠上限 `120`
     - 金锭：每 `40` ticks 产出 `4` 个，堆叠上限 `80`
     - 绿宝石：每 `200` ticks 产出 `2` 个，堆叠上限 `20`
   - 同时调用 `BedwarsApi::set_team_upgrade_level(arena_id, color, "iron_forge", 4)` 同步商店界面里的熔炉等级。
3. **极速搭桥（Fast Bridge）**：
   - **开关方式**：在 Rush 房间内手持可放置方块（物品 ID `1..=255`）**左键空气**（`!ev.is_right_click && ev.clicked_block.is_none()`），切换开关并提示 `§a极速搭桥：§2已开启` / `§a极速搭桥：§c已关闭`。
   - **延伸机制**：开启后监听 `BlockPlaceEvent`（`EventPriority::Monitor`），计算 `placed_against -> pos` 的主方向步进向量 `(dx, dy, dz)`，由 `TaskScheduler::run_timer` 每隔 `fast_bridge_period_ticks`（默认 `2` ticks）向前连续延伸最多 `fast_bridge_max_blocks`（默认 `5`）个同种方块。
   - **安全终止**：撞到非空气方块、`y` 超出 `0..256`、对局结束、或目标坐标与世界内任意玩家的碰撞盒重叠（如 `|(x - (bx+0.5))| < 0.8`）时立刻停止延伸，避免把玩家卡进方块里。每延伸一格同样会登记 `register_placed_block`。
   - 玩家退出房间（`BedwarsPlayerLeaveArenaEvent`）、断线（`PlayerQuitEvent`）或比赛结束（`BedwarsGameEndEvent`）时自动清理开关状态。

### 1.3 `config/bwaddons.toml` 与极速起床房间配置

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `quick_deposit_enabled` | `bool` | `true` | 是否在全部 BedWars 对局中启用左键箱子/末影箱快速存箱。 |
| `rush` | `Vec<String>` | `["rush_speedway", "rush_lighthouse"]` | 启用 Rush（三层包床 + 满级熔炉 + 极速搭桥）的房间 ID 列表。 |
| `fast_bridge_max_blocks` | `usize` | `5` | 极速搭桥单次放置自动延伸的最大格数（`0` 禁用）。 |
| `fast_bridge_period_ticks` | `u64` | `2` | 每延伸 1 格的间隔 Tick 数（默认 2 ticks = 0.1 秒/格）。 |

[config/bedwars/arenas/](../config/bedwars/arenas/) 下包含 2 份极速起床房间配置（直接指向现有的 `maps/arenas/*` `.mca` 目录，不重复拷贝地图文件，包含在全部 139 份房间配置内）：

| 房间 ID | 中文展示名 | `mode` | `team_size / max_players` | 复用 `world_dir` | 大厅入口 |
| --- | --- | --- | --- | --- | --- |
| `rush_speedway` | `极速赛道 (Rush Speedway)` | `"rush"` | `1` / `8` | `maps/arenas/speedway` | NPC `bw_rush` / GUI Slot `4` / `/bw join rush` |
| `rush_lighthouse` | `极速灯塔 (Rush Lighthouse)` | `"rush"` | `1` / `8` | `maps/arenas/lighthouse` | 同上 |

---

## 2. 持久化击杀称号（`rustmc-killtitle`）

实现见 [crates/rustmc-killtitle/src/lib.rs](../crates/rustmc-killtitle/src/lib.rs)（`id = "rustmc-killtitle"`）。

### 2.1 四阶段位与 Tablist 排序

| 枚举变体 (`KillTitleTier`) | 累计击杀门槛 | 聊天与 Tab 前缀 (`prefix()`) | Scoreboard 团队名 (`team_name()`) | 颜色索引 (`color_id()`) |
| --- | --- | --- | --- | --- |
| `God` | `>= 2000` | `§e§l[战神]` | `"kt_01_god"` | `14` (Yellow) |
| `Elite` | `500..1999` | `§b[精锐]` | `"kt_02_elite"` | `11` (Aqua) |
| `Warrior` | `100..499` | `§a[悍将]` | `"kt_03_warrior"` | `10` (Green) |
| `Newbie` | `0..99` | `§7[新兵]` | `"kt_04_newbie"` | `7` (Gray) |

> 原版 Minecraft 客户端按 Scoreboard Team 名称的字典序排列 Tab 列表，所以用 `"kt_01_god"` < `"kt_02_elite"` < `"kt_03_warrior"` < `"kt_04_newbie"` 可以自然把高段位玩家排在上面。

### 2.2 击杀去重与局内让位

- **双事件源去重**：主通道监听 `BedwarsPlayerKillEvent`（`EventPriority::Monitor`），在 `killer_uuid != Some(victim_uuid)` 时累加击杀；兜底通道监听 `PlayerDeathEvent`（`Monitor`），但如果检测到已注册 `BedwarsApi` 且击杀者或受害者任一人在 BedWars 竞技场内就跳过，避免同一场击杀被记两次。
- **晋升播报**：当 `new_tier > old_tier` 时刷新该玩家在全服客户端里的 Tablist 团队，广播 `§6§l[升级] §f祝贺玩家 §e<玩家名> §f总击杀达到 §a<总击杀>§f，自动晋升为 <新称号>§f！` 并向本人播放 `"random.levelup"` 音效。
- **聊天前缀防重**：在 `EventPriority::High` 监听 `PlayerChatEvent`，先检查 `ev.formatted` 是否已包含 `[新兵]` / `[悍将]` / `[精锐]` / `[战神]` 纯文本标签，未包含才前置 `"{prefix} "`；若此前无人格式化则采用 `"{prefix} §f{username}: §7{message}"`。
- **与 BedWars 局内队标和平共处**：
  - 在 `PlayerJoinEvent`、`PlayerWorldChangeEvent`、`PlayerRespawnEvent` 后延迟 `20` ticks 刷新 Tablist 团队；在 `BedwarsGameEndEvent` 后延迟 `120` ticks（`GAME_END_RESYNC_DELAY_TICKS = 120`，即 6 秒，正好错开 BedWars 5 秒的胜利展示期）恢复个人称号，另外每 `100` ticks 兜底同步一次。
  - 只要玩家身处正在进行的 BedWars 对局（`is_in_active_bedwars_match`），就主动让位给起床战争自己的 `[红]`/`[蓝]` 队伍前缀。
  - 玩家离服（`PlayerQuitEvent`）时，调用 `ServerHandle::remove_tablist_team_entry` 清理其他在线客户端里残留的 `kt_*` 团队条目。

### 2.3 JSON 持久化

内存采用 `online_cache: DashMap<Uuid, u64>` 与 `persisted: RwLock<HashMap<Uuid, u64>>`，默认写入 `data/kill_titles.json`（按 UUID 排序的 Pretty JSON）。击杀后的写盘交给独立后台线程通过脏标记合并与临时文件原子替换完成，不会拖慢主 Tick；插件卸载（`on_disable`）时会等待最后一轮落盘完成再退出。路径可通过 `KillTitlePlugin::with_data_path(path)` 或 `--killtitle-data <PATH>` 自定义。

---

## 3. 服主与特邀玩家进服播报（`rustmc-owner-announcer`）

实现见 [crates/rustmc-owner-announcer/src/lib.rs](../crates/rustmc-owner-announcer/src/lib.rs)（`id = "rustmc-owner-announcer"`），默认读取 [config/owner_announcer.toml](../config/owner_announcer.toml)（常量 `DEFAULT_CONFIG_PATH = "config/owner_announcer.toml"`）：

```toml
# 可选：按 UUID 精确匹配（优先级高于用户名，离线模式下同样防冒充）
# [announcements_by_uuid]
# "00000000-0000-0000-0000-000000000000" = ["§6§l欢迎服主回归！"]

# 可选：是否在 online_mode = false 时允许按用户名匹配（TOML 省略该键时默认为 true；空配置默认值 false）
# allow_offline_username_match = true

[announcements]
a05777 = [
  "§6§l========================================",
  "§c§l★ 腐竹降临 ★ §e服主 §b§l\"a05777\" §6§l已进入服务器！",
  "§6§l========================================",
]
a057 = ["§c§la057来开外纪了"]
ikev2 = ["§c§l★ 腐竹的小号来了 ★"]
kk9x = [
  "§b§l========================================",
  "§c§l★ 天才程序员：kk9x 带着他的IDEA缓缓走来了 ★",
  "§b§l========================================",
]
```

- **UUID 优先与防冒充**：优先查 `announcements_by_uuid`，未命中才回退到 `announcements`（解析时自动 trim 并转小写）。如果服务端是离线模式且配置了 `allow_offline_username_match = false`，则会跳过用户名匹配，防止有人改名冒充服主。
- **接管默认进服提示**：在 `EventPriority::High` 监听 `PlayerJoinEvent`，命中后把 `ev.join_message` 置为 `None`，再逐行调用 `server.broadcast`。配置文件不存在或解析失败时回退到空配置（`OwnerAnnouncerConfig::default()`），不会硬编码广播示例名单。

---

## 4. 正版皮肤修复与实时换肤（`rustmc-skins`）

实现见 [crates/rustmc-skins/src/lib.rs](../crates/rustmc-skins/src/lib.rs)（`id = "rustmc-skins"`），默认读取 [config/skins.toml](../config/skins.toml)（常量 `DEFAULT_CONFIG_PATH`），并将缓存和自定义皮肤绑定持久化到 `data/skins_cache.json`（常量 `DEFAULT_DATA_PATH`）。

### 4.1 为什么这样设计

- **纯 Rust TLS（`ureq` + `rustls`）与可插拔 `SkinProvider`**：默认 `MojangSkinProvider` 直接用 `ureq` 搭配 `rustls`，不依赖系统 OpenSSL 动态库，Linux 编译和 `x86_64-pc-windows-gnu` Windows 交叉编译都省事很多。请求链路优先走 Mojang 官方接口拿 32 位 UUID 和带签名的 `textures` 属性；碰到 HTTP 429 限流或网络超时且 `fallback_api_enabled = true` 时，自动切到 Ashcon 备用接口，并强制 64 KiB 响应体上限（`MAX_SKIN_HTTP_BODY_BYTES`）与超时控制。
- **不卡登录线程的缓存与后台拉取**：
  - 在 `PlayerPreLoginEvent` 阶段先查内存与磁盘缓存（优先级：自定义 `/skin` 绑定 → 同名正版皮肤 → 可选 `default_skin`）。只要缓存命中，直接在发 `LoginSuccess` 之前把 `textures` 写进 `ev.profile.properties`，玩家进服第一帧就能看到正确皮肤，不用事后闪屏刷新；若 `overwrite_existing_textures = false` 且玩家本来就带着正版或 BungeeCord 透传皮肤（且没有自定义绑定），会原样保留。
  - 缓存未命中或过期时，不在登录线程里同步等 HTTP，而是等 `PlayerJoinEvent` 把拉取任务丢进有界后台工作池（带同名 in-flight 请求合并，以及按玩家递增的序号防乱序覆盖）。拉取成功后再落盘并调用 `ServerHandle::set_player_skin` 实时推送。
- **为什么 `1.8.9–1.15.2` 换肤必须切一次维度**：
  给周围其他玩家刷新某人的皮肤只需要发 `RemovePlayer` / `DestroyEntities` 再重新 `AddPlayer` / `SpawnPlayer`，但刷新**玩家自己**看到的皮肤（手臂与第三人称视角）在老版本客户端上要麻烦得多——`1.8.9–1.15.2` 的客户端如果收到当前同一维度的 `Respawn` 包，会直接忽略皮肤重载。因此核心层 `ServerHandle::set_player_skin` 在 `1.8.9–1.15.2` 会发一次“切到异维度再立刻切回原维度”的双 `Respawn`，紧接着恢复精确坐标、背包、经验、血量与药水效果；而在 `1.16–26.4+` 上则直接走同维度 `Respawn` 搭配 `ChangeGameState(13)`。整个刷新只在发包层完成，**不会**误触发 `PlayerWorldChangeEvent` 或 `PlayerRespawnEvent`。

### 4.2 `/skin` 指令（别名 `/sr`、`/skins`）

提示统一使用 `§a[皮肤]` / `§c[皮肤]` 前缀：

| 用法 | 权限要求 | 说明 |
| :--- | :--- | :--- |
| `/skin <玩家名>` | 无 | 切换自身皮肤并持久化绑定（受 `command_cooldown_secs` 冷却限制）。 |
| `/skin update` | 无 | 绕过缓存重新拉取当前绑定（或自身同名）皮肤并实时刷新。 |
| `/skin clear`（别名 `reset`） | 无 | 清除自定义绑定，恢复自身同名正版皮肤或默认外观。 |
| `/skin set <目标玩家> <皮肤名>` | `rustmc.skins.admin` | 为指定在线玩家切换皮肤（管理员不受冷却限制）。 |
| `/skin clear <目标玩家>` | `rustmc.skins.admin` | 清除指定玩家的自定义皮肤绑定并实时刷新。 |
| `/skin reload` | `rustmc.skins.admin` | 热重载 `config/skins.toml`。 |

---

## 5. CLI 控制参数与动态 `.so` 部署

### 5.1 兜底注册与 CLI 开关

在 [crates/rustmc-server/src/main.rs](../crates/rustmc-server/src/main.rs) 中，只要 `server.toml` 开启了 `[plugins] enabled = true`，服务端会按以下规则注册这 4 个内置插件的兜底实例；若 `plugins/` 目录下已有同 `id` 的外部共享库，则自动跳过内置版本：

| CLI 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `--no-bwaddons` | `false` | 禁止兜底注册 `BwAddonsPlugin` |
| `--bwaddons-config <PATH>` | `config/bwaddons.toml` | 指定 `BwAddonsPlugin` 配置文件（未禁用 BedWars 且该文件存在时启用） |
| `--no-killtitle` | `false` | 禁止兜底注册 `KillTitlePlugin` |
| `--killtitle-data <PATH>` | `data/kill_titles.json` | 指定击杀称号 JSON 持久化文件 |
| `--no-owner-announcer` | `false` | 禁止兜底注册 `OwnerAnnouncerPlugin` |
| `--owner-announcer-config <PATH>` | `config/owner_announcer.toml` | 指定服主进服播报配置文件（缺失时回退空配置） |
| `--no-skins` | `false` | 禁止兜底注册 `SkinsPlugin` |
| `--skins-config <PATH>` | `config/skins.toml` | 指定 `SkinsPlugin` 配置文件路径 |
| `--skins-data <PATH>` | `data/skins_cache.json` | 指定 `SkinsPlugin` 缓存与玩家绑定 JSON 路径 |

### 5.2 编译为独立 `.so` 动态库部署

这 4 个 Crate 均配置了 `["rlib", "cdylib"]`，修改后可以单独编译放进 `plugins/` 目录替换内置版本（macOS 为 `.dylib`，Windows 为 `.dll`）：

```bash
cargo build --release --lib -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins
mkdir -p plugins
cp target/release/librustmc_bwaddons.so \
   target/release/librustmc_killtitle.so \
   target/release/librustmc_owner_announcer.so \
   target/release/librustmc_skins.so \
   plugins/
```

> 动态库加载时仍沿用默认相对路径（`config/bwaddons.toml`、`data/kill_titles.json`、`config/owner_announcer.toml`、`config/skins.toml`、`data/skins_cache.json`），且必须和宿主 `rustmc-server` 使用**完全一致的 `rustc` 版本、编译配置与 SDK（`PLUGIN_API_VERSION = 1`）** 编译。详见 [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-动态插件-abi-安全注意事项)。
