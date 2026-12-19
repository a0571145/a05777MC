# 特色玩法与运营插件指南

[English](../SPECIAL_PLUGINS.md) | **简体中文**

除了主大厅 `a05777mc-lobby` 和起床战争核心 `a05777mc-bedwars`，工作区还内置了 4 个独立的玩法与运营插件。它们默认由 `a05777mc-server` 静态注册兜底，同时支持编译为 `.so`/`.dylib`/`.dll` 放入 `plugins/` 覆盖运行：

1. [`a05777mc-bwaddons`](../../crates/a05777mc-bwaddons/src/lib.rs) — 起床战争玩法扩展：快速存箱与极速起床。
2. [`a05777mc-killtitle`](../../crates/a05777mc-killtitle/src/lib.rs) — 持久化累计击杀称号、聊天前缀与 Tablist 排序。
3. [`a05777mc-owner-announcer`](../../crates/a05777mc-owner-announcer/src/lib.rs) — 服主与特邀玩家进服全服横幅。
4. [`a05777mc-skins`](../../crates/a05777mc-skins/src/lib.rs) — 离线正版皮肤修复与实时 `/skin` 换肤。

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

仓库预置了两份复用原 `.mca` 世界的极速起床房间配置：`rush_speedway`（复用 `maps/arenas/speedway`）和 `rush_lighthouse`（复用 `maps/arenas/lighthouse`），均为 8 队单人 `mode = "rush"`，可通过大厅 NPC `bw_rush`、模式选择菜单或 `/bw join rush` 进入。

## 2. 持久化击杀称号（`a05777mc-killtitle`）

实现见 [crates/a05777mc-killtitle/src/lib.rs](../../crates/a05777mc-killtitle/src/lib.rs)，插件 ID 为 `"a05777mc-killtitle"`。

### 2.1 四阶段位与 Tablist 排序

称号前缀通过 `KillTitleTier::localized_prefix` 随服务端语言自动切换：

| 段位 | 累计击杀 | 中文前缀 (`zh`) | 英文前缀 (`en`) | Scoreboard 团队名 | 颜色索引 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `God` | `>= 2000` | `§e§l[战神]` | `§e§l[Warlord]` | `"kt_01_god"` | `14` Yellow |
| `Elite` | `500..1999` | `§b[精锐]` | `§b[Elite]` | `"kt_02_elite"` | `11` Aqua |
| `Warrior` | `100..499` | `§a[悍将]` | `§a[Fighter]` | `"kt_03_warrior"` | `10` Green |
| `Newbie` | `0..99` | `§7[新兵]` | `§7[Recruit]` | `"kt_04_newbie"` | `7` Gray |

原版客户端按 Scoreboard Team 名称字典序排列 Tab 列表，因此 `"kt_01_god"` 到 `"kt_04_newbie"` 可以自然把高段位排在前面。

### 2.2 击杀去重、局内让位与落盘

插件同时监听 `BedwarsPlayerKillEvent` 与 `PlayerDeathEvent`：只要检测到已注册 `BedwarsApi` 且击杀者或受害者处于起床对局中，兜底的 `PlayerDeathEvent` 就会跳过，避免同一场击杀被记两次。晋升新段位时会刷新全服 Tablist 团队、广播双语祝贺并播放升级音效；聊天前缀在 `PlayerChatEvent` 阶段检查是否已包含中/英文段位标签以防重复拼接。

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

## 5. CLI 控制与动态库部署

这 4 个插件的禁用开关与路径覆盖参数（`--no-bwaddons`、`--bwaddons-config`、`--no-killtitle`、`--killtitle-data`、`--no-owner-announcer`、`--owner-announcer-config`、`--no-skins`、`--skins-config`、`--skins-data`）统一收录在 [CONFIGURATION.md](./CONFIGURATION.md#3-cli-启动参数完整列表)。若 `plugins/` 目录下已放入同 ID 的 `.so`/`.dylib`/`.dll`，服务端会自动跳过对应内置兜底实例。

单独将这 4 个插件编译为外部动态库放入 `plugins/`：

```bash
cargo build --release --lib -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins
mkdir -p plugins
cp target/release/liba05777mc_{bwaddons,killtitle,owner_announcer,skins}.so plugins/
```

外部动态库默认沿用上述相对配置和数据路径，且必须与宿主机使用相同的 `rustc` 版本、构建配置与 SDK 编译，ABI 要求见 [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-动态插件的-abi-与卸载安全)。
