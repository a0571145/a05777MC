# RustMC 配置参考指南

RustMC 的配置分为两部分：位于根目录的主配置 `server.toml`（对应 `rustmc_types::config::ServerConfig`，源码见 [crates/rustmc-types/src/config.rs](../crates/rustmc-types/src/config.rs)），以及 `config/` 目录下各个官方插件的独立 TOML 文件。

根目录自带带完整注释的模板 [server.toml.example](../server.toml.example)。如果启动时指定的路径还不存在，`ServerConfig::load_or_create` 会自动写入默认配置；任何未显式填写的字段都会通过 `#[serde(default)]` 补全默认值，升级版本时不用重写整份文件。

---

## 1. 主配置 `server.toml` 字段参考

### 1.1 `[network]` 网络与协议设置（`NetworkConfig`）

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `bind_address` | `String` | `"0.0.0.0:25565"` | TCP 监听地址（`IP:port`）。挂在 BungeeCord 后面时建议绑 `"127.0.0.1:25566"` 或内网地址。 |
| `max_players` | `u32` | `100` | Server List Ping 展示的人数上限，同时限制实际可接入的在线人数。 |
| `motd` | `String` | `"§a§lRustMC §7\| §f全版本起床战争服务器 §e(1.8.9 - 26.4+)"` | 多人列表显示的服务器标语（支持 `§` 颜色与格式代码）。 |
| `online_mode` | `bool` | `true` | 是否启用 Mojang 正版会话校验与 AES-128/CFB8 加密。本地离线测试或运行在 BungeeCord 后端时请设为 `false`。 |
| `prevent_proxy_connections` | `bool` | `false` | 开启 `online_mode` 时是否将玩家 IP 附加到 `hasJoined` 查询（对应原版 `prevent-proxy-connections`）。 |
| `session_server_url` | `Option<String>` | `None`（默认 Mojang 官方） | 可选的自定义 Yggdrasil `hasJoined` 接口地址（如外置登录）；未填写时默认请求 `https://sessionserver.mojang.com/session/minecraft/hasJoined`。 |
| `compression_threshold` | `i32` | `256` | Zlib 压缩阈值（字节）。单包长度 `>= threshold` 时压缩；设为 `-1`（任意负数）关闭压缩。 |
| `favicon_path` | `Option<String>` | `None`（注释状态） | 可选的 64×64 PNG 图标路径（例如 `"server-icon.png"`），在服务器列表 Ping 中返回。 |
| `read_timeout_secs` | `u64` | `30` | 连接读取超时秒数，超期无数据交互会断开连接。 |

### 1.2 `[bungeecord]` 代理转发设置（`BungeeCordConfig`）

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `enabled` | `bool` | `false` | 是否解析 BungeeCord / Waterfall 的 `\0` 分隔转发握手（启用时需将 `network.online_mode` 设为 `false`）。 |
| `trusted_proxies` | `Vec<String>` | `["127.0.0.1/32", "::1/128"]` | 允许转发真实 IP 与 UUID 的代理 CIDR 网段或单 IP；非白名单地址的转发连接会被拒绝。 |
| `forward_forge_fml` | `bool` | `false` | 是否保留并接受握手载荷里的 Forge/FML（`\0FML\0`）标记。 |

### 1.3 `[world]` 世界与多世界设置（`WorldConfig`）

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `level_name` | `String` | `"world"` | 默认主世界名称及目录名（`.mca` 文件放在 `<level_name>/region/` 下）。 |
| `level_type` | `String` | `"flat"` | 世界生成器：`"flat"`（超平坦，别名 `"superflat"`）、`"void"`（虚空，别名 `"empty"`）或 `"default"`（种子地形）。 |
| `seed` | `i64` | `0` | 地形与生物群系生成器种子。 |
| `gamemode` | `GameMode` | `"survival"` | 默认游戏模式：`"survival"`、`"creative"`、`"adventure"` 或 `"spectator"`。 |
| `difficulty` | `Difficulty` | `"normal"` | 世界难度：`"peaceful"`、`"easy"`、`"normal"` 或 `"hard"`。 |
| `view_distance` | `u8` | `10` | 下发给客户端的区块视距半径（有效范围 `1..=32`，原版默认 `10`）。 |
| `spawn_x` | `i32` | `0` | 默认出生点 X 坐标。 |
| `spawn_y` | `i32` | `64` | 默认出生点 Y 坐标。 |
| `spawn_z` | `i32` | `0` | 默认出生点 Z 坐标。 |
| `pvp` | `bool` | `true` | 是否开启玩家 PvP 伤害。 |
| `hardcore` | `bool` | `false` | 是否启用极限模式（在 `JoinGame` 中置位 `0x08`）。 |
| `generate_structures` | `bool` | `false` | 是否生成村庄、要塞等结构（视生成器而定）。 |
| `auto_save_interval_secs` | `u64` | `300` | 自动保存脏区块的周期（秒，`0` 表示关闭自动保存）。 |
| `lobby_world` | `Option<String>` | `None` | 可选的主大厅世界名；取消注释并设为 `"bw_lobby"` 可覆盖默认进服世界。 |
| `maps_dir` | `String` | `"maps"` | 小游戏与竞技场 `.mca` / `.schematic` 地图资产的根目录。 |

### 1.4 `[plugins]` 动态插件加载设置（`PluginConfig`）

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `enabled` | `bool` | `true` | 插件系统与动态共享库（`.so` / `.dylib` / `.dll`）总开关。 |
| `directory` | `String` | `"plugins"` | 扫描外部插件动态库的目录。 |
| `load_order` | `Vec<String>` | `[]` | 可选的优先加载插件 ID 列表（最终顺序仍受 `PluginMetadata::dependencies` 拓扑约束）。 |

### 1.5 `[performance]` 性能与线程设置（`PerformanceConfig`）

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `tps` | `u32` | `20` | 目标主循环频率（`20` TPS = 每 Tick `50 ms`）。 |
| `worker_threads` | `usize` | `0` | Tokio 异步工作线程数（`0` 表示自动取机器 CPU 核心数）。 |
| `chunk_load_threads` | `usize` | `2` | 区块加载与地形生成使用的阻塞线程数。 |
| `max_chunks_per_tick` | `usize` | `8` | 单玩家每 Tick 最多发送的区块数，避免切世界或跑图时撑爆发送缓冲。 |
| `entity_activation_range` | `f64` | `32.0` | 玩家周围保持实体活跃的最大半径（格）。 |

### 1.6 `[multiversion]` 多版本兼容设置（`MultiVersionConfig`）

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `enabled` | `bool` | `true` | 开启核心层跨版本协议翻译（`1.8.9`–`26.4+`）；关闭后只允许 Protocol `47`。 |
| `min_protocol` | `i32` | `47` | 允许接入的最低协议号（`47` = 1.8.9）。 |
| `max_protocol` | `i32` | `778` | 显式支持的最高协议号（`778` = 26.4）。 |
| `allow_future_protocols` | `bool` | `true` | 遇到高于 `max_protocol` 的客户端时，是否沿用最新协议纪元转换器向前兼容。 |
| `legacy_pvp_1_8` | `bool` | `true` | 是否给 `1.9+` 客户端自动注入 `generic.attack_speed = 1024.0`，消除挥刀冷却。 |

### 1.7 `[anticheat]` 内核反作弊设置（`AnticheatConfig`）

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `enabled` | `bool` | `true` | 反作弊引擎总开关。 |
| `alert_permission` | `String` | `"rustmc.anticheat.alerts"` | 接收实时 `[反作弊]` 警报所需权限节点。 |
| `bypass_permission` | `String` | `"rustmc.anticheat.bypass"` | 完全豁免反作弊检测的权限节点。 |
| `vl_decay_interval_secs` | `u64` | `30` | VL（违例分）周期衰减间隔（秒）。 |
| `vl_decay_amount` | `f64` | `1.0` | 每次衰减扣减的 VL 数值。 |
| `lag_compensation_ms` | `u64` | `500` | 延迟补偿战斗检测使用的历史 AABB 回溯窗口（毫秒，内部最大保留 1000 ms）。 |
| `max_ping_for_strict_checks_ms` | `u32` | `250` | 玩家 RTT 高于该值时，自动放宽或跳过对网络抖动敏感的检测（如 `Timer`、`Velocity`、连点方差）。 |
| `auto_kick_enabled` | `bool` | `true` | 当 `punish_action = "kick"` 的检测达到 `max_vl` 时是否自动踢出玩家。 |

**`[anticheat.checks.<name>]` 14 项检测默认参数**（`AnticheatCheckConfig`）：

| 检测键 (`<name>`) | `enabled` | `setback_vl` | `max_vl` | `punish_action` |
| --- | --- | --- | --- | --- |
| `fly` | `true` | `3.0` | `15.0` | `"kick"` |
| `speed` | `true` | `4.0` | `20.0` | `"setback"` |
| `nofall` | `true` | `3.0` | `15.0` | `"setback"` |
| `phase` | `true` | `1.0` | `10.0` | `"setback"` |
| `timer` | `true` | `5.0` | `15.0` | `"setback"` |
| `step` | `true` | `2.0` | `12.0` | `"setback"` |
| `velocity` | `true` | `5.0` | `15.0` | `"alert"` |
| `reach` | `true` | `3.0` | `12.0` | `"cancel"` |
| `killaura` | `true` | `3.0` | `12.0` | `"kick"` |
| `autoclicker` | `true` | `6.0` | `20.0` | `"cancel"` |
| `scaffold` | `true` | `3.0` | `12.0` | `"cancel"` |
| `fastbreak` | `true` | `2.0` | `10.0` | `"cancel"` |
| `bedfucker` | `true` | `1.0` | `6.0` | `"kick"` |
| `badpackets` | `true` | `1.0` | `5.0` | `"kick"` |

---

## 2. 官方插件配置文件（`config/`）

### 2.1 `config/lobby.toml`（`rustmc-lobby`）

定义见 `rustmc_lobby::config::LobbyConfig`（[config/lobby.toml](../config/lobby.toml)）：

| 字段 | 默认值 / 示例 | 说明 |
| --- | --- | --- |
| `world_name` | `"bw_lobby"` | 主大厅世界名称。 |
| `world_dir` | `"maps/bw_lobby"` | 主大厅 `.mca` 地图目录。 |
| `void_y` | `40.0` | 跌落低于该高度时自动传回出生点。 |
| `protect_blocks` | `true` | 禁止无 `rustmc.lobby.build` 权限的玩家破坏或放置方块。 |
| `disable_pvp` | `true` | 禁用大厅内玩家伤害。 |
| `scoreboard_title` | `"§e§l起床战争大厅"` | 侧边栏计分板标题（主大厅 Tab 标头展示 `a05777MC`，侧边栏末行注明 `by a05777`）。 |
| `scoreboard_footer` | `"§etest.rustmc.dev"` | 侧边栏与 Tab 页脚地址文本。 |
| `[spawn]` | `{ x=0.5, y=65.0, z=0.5, yaw=180.0, pitch=0.0 }` | 大厅出生点与朝向。 |
| `[[npcs]]` | 7 个预设 NPC | 字段包含 `id`, `name`, `x`, `y`, `z`, `yaw`, `pitch`, `action`, `look_at_players`, `hologram_lines` 以及可选 `skin_value` / `skin_signature`（6 个常规模式/功能 NPC + `bw_rush` 极速起床 NPC）。 |

### 2.2 `config/bedwars/bedwars.toml`（`BedwarsGlobalConfig`）

定义见 `rustmc_bedwars_api::models::BedwarsGlobalConfig`（[config/bedwars/bedwars.toml](../config/bedwars/bedwars.toml)）：

| 区域 / 字段 | 示例 / 默认值 | 说明 |
| --- | --- | --- |
| `lobby_world` | `"bw_lobby"` | 比赛结束或 `/bw leave` 后返回的默认大厅世界名。 |
| `stats_file` | `"data/bedwars_stats.json"` | 玩家战绩 JSON 文件路径（相对路径基于插件数据目录解析）。 |
| `arenas_dir` | `"config/bedwars/arenas"` | 扫描房间 `.toml` 配置的目录。 |
| `countdown_seconds` | `20` | 达到最低人数后的常规开局倒计时（秒）。 |
| `fast_countdown_seconds` | `5` | 接近满员时缩短后的倒计时（秒）。 |
| `respawn_seconds` | `5` | 有床死亡时的复活等待时间（秒）。 |
| `reconnect_grace_seconds` | `120` | 掉线后允许 `/bw rejoin` 重连的宽限时间（秒）。 |
| `kill_credit_seconds` | `10` | 掉虚空前最后受击的击杀归属窗口（秒）。 |
| `void_kill_y` | `35.0` | 全局默认虚空致死高度（单个房间可用 `void_y` 覆盖）。 |
| `[phase_schedule]` | `diamond_ii_secs = 360`, `emerald_ii_secs = 720`, `diamond_iii_secs = 1080`, `emerald_iii_secs = 1440`, `bed_destruction_secs = 1800`, `sudden_death_secs = 2160`（代码默认 `2100`）, `game_over_secs = 2520`（代码默认 `2400`） | 对局各阶段触发时间（开局后秒数）。 |
| `[rewards]` | `win_coins = 100`, `kill_coins = 15`, `final_kill_coins = 30`, `bed_break_coins = 50`, `win_xp = 250`, `kill_xp = 25`, `final_kill_xp = 50`, `bed_break_xp = 75`, `participation_xp = 25` | 胜利、击杀、最终击杀、拆床和参与局的硬币与经验奖励。 |

### 2.3 `config/bedwars/arenas/*.toml`（`ArenaConfig`，共 139 份）

[config/bedwars/arenas/](../config/bedwars/arenas/) 下预置了 136 份 Hypixel 地图配置、`invasion.toml` 和 2 份极速起床配置，共 **139 份房间配置**（例如 [lighthouse.toml](../config/bedwars/arenas/lighthouse.toml)、[speedway.toml](../config/bedwars/arenas/speedway.toml)、[aquarium_quads.toml](../config/bedwars/arenas/aquarium_quads.toml)、[picnic_4v4.toml](../config/bedwars/arenas/picnic_4v4.toml)、[invasion.toml](../config/bedwars/arenas/invasion.toml)、[rush_speedway.toml](../config/bedwars/arenas/rush_speedway.toml)、[rush_lighthouse.toml](../config/bedwars/arenas/rush_lighthouse.toml)）。每份配置的结构一致：
- 基础元数据：`id`、`display_name`（中英双语）、`mode`（`"solo"` / `"doubles"` / `"trios"` / `"quads"` / `"4v4"` / `"rush"`）、`min_players`、`max_players`、`team_size`、`world_name`、`world_dir`、`void_y`、`enabled`。
- 边界与公共点位：`[waiting_lobby]`、`[spectator_spawn]`、`[bounds_min]`、`[bounds_max]`。
- `[[teams]]`：每支队伍定义 `color`、`spawn`、`bed_foot`、`bed_head`、`forge`、`shop_npc`、`upgrade_npc`。
- `[[diamond_generators]]` 与 `[[emerald_generators]]`：中立资源生成点坐标 `(x, y, z)` 及可选的 `tier_override`。

### 2.4 `config/bwaddons.toml`（`rustmc-bwaddons`）

定义见 `rustmc_bwaddons::config::BwAddonsConfig`（[config/bwaddons.toml](../config/bwaddons.toml)），可用 `--bwaddons-config` 覆盖路径：

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `quick_deposit_enabled` | `bool` | `true` | 是否启用局内左键箱子/末影箱快速存入货币。 |
| `rush` | `Vec<String>` | `["rush_speedway", "rush_lighthouse"]` | 开启极速起床（三层包床 + 4 级熔炉 + 极速搭桥）的竞技场 ID 列表。 |
| `fast_bridge_max_blocks` | `usize` | `5` | 极速搭桥单次放置自动延伸的最大格数（`0` 禁用）。 |
| `fast_bridge_period_ticks` | `u64` | `2` | 极速搭桥每次延伸的间隔 Tick 数。 |

### 2.5 `config/owner_announcer.toml`、`data/kill_titles.json` 与 `config/skins.toml`

- **[config/owner_announcer.toml](../config/owner_announcer.toml)**（`OwnerAnnouncerConfig`，CLI `--owner-announcer-config`）：支持 `[announcements_by_uuid]`（UUID 精确匹配）、`[announcements]`（忽略大小写用户名，仓库示例包含 `a05777`、`a057`、`ikev2`、`kk9x`；文件不存在时默认空配置）与 `allow_offline_username_match`。
- **`data/kill_titles.json`**（CLI `--killtitle-data`）：由 `rustmc-killtitle` 自动维护的 Pretty JSON 文件，按排序 `BTreeMap<Uuid, u64>` 保存每位玩家的累计击杀数。
- **[config/skins.toml](../config/skins.toml)**（`SkinsConfig`，CLI `--skins-config`）与 **`data/skins_cache.json`**（CLI `--skins-data`）：`rustmc-skins` 的配置与持久化缓存，完整字段如下：

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `enabled` | `bool` | `true` | 是否启用皮肤自动修复与 `/skin` 指令。 |
| `restore_on_join` | `bool` | `true` | 离线或无皮肤玩家进服时是否自动拉取同名正版皮肤。 |
| `overwrite_existing_textures` | `bool` | `false` | 玩家进服时若已带有正版或 BungeeCord 透传的 `textures` 且无自定义绑定，是否强行覆盖。 |
| `cache_ttl_secs` | `u64` | `21600` | 皮肤缓存有效期（秒，默认 6 小时）。 |
| `command_cooldown_secs` | `u64` | `10` | 普通玩家 `/skin` 换肤冷却时间（秒）。 |
| `http_timeout_secs` | `u64` | `5` | 请求 Mojang / Ashcon 接口的 HTTP 超时（秒，限制在 `1..=30`）。 |
| `fallback_api_enabled` | `bool` | `true` | Mojang 触发 429 限流或网络异常时是否自动回退到 Ashcon 备用接口。 |
| `default_skin` | `String` | `""` | 可选兜底皮肤名（未查到同名正版皮肤时生效，留空关闭）。 |

---

## 3. 从原版 `server.properties` 迁移

如果你手里已经有现成的原版 Minecraft `server.properties`，可以用 `ServerConfig::from_server_properties_str(s: &str)` 直接转换成 `ServerConfig`；不认识或格式异常的键会自动落回默认值，`[multiversion]` 和 `[anticheat]` 也会自动补全默认配置。

### 3.1 键值映射关系

| `server.properties` 键 | 目标 `ServerConfig` 字段 | 转换规则 |
| --- | --- | --- |
| `server-ip` + `server-port` | `network.bind_address` | 拼成 `"{server_ip}:{server_port}"`（裸 IPv6 自动加方括号 `"[ip]:port"`，默认 `"0.0.0.0:25565"`）。 |
| `max-players` | `network.max_players` | 解析为 `u32`。 |
| `motd` | `network.motd` | 原样保留。 |
| `online-mode` | `network.online_mode` | 解析为 `bool`。 |
| `network-compression-threshold` | `network.compression_threshold` | 解析为 `i32`。 |
| `level-name` | `world.level_name` | 非空字符串覆盖默认值。 |
| `level-type` | `world.level_type` | 非空字符串转为小写（如 `"DEFAULT"` → `"default"`）。 |
| `level-seed` | `world.seed` | 解析为 `i64`。 |
| `gamemode` | `world.gamemode` | 经 `GameMode::from_str_name` 解析（支持 `"0"`/`"survival"`/`"s"`、`"1"`/`"creative"`/`"c"`、`"2"`/`"adventure"`/`"a"`、`"3"`/`"spectator"`/`"sp"`）。 |
| `difficulty` | `world.difficulty` | 经 `Difficulty::from_str_name` 解析（支持 `"0"`/`"peaceful"`、`"1"`/`"easy"`、`"2"`/`"normal"`、`"3"`/`"hard"`）。 |
| `view-distance` | `world.view_distance` | 解析为 `u8`。 |
| `pvp` | `world.pvp` | 解析为 `bool`。 |
| `hardcore` | `world.hardcore` | 解析为 `bool`。 |
| `generate-structures` | `world.generate_structures` | 解析为 `bool`。 |

### 3.2 转换代码片段

```rust
use rustmc_types::ServerConfig;

let props = std::fs::read_to_string("server.properties")?;
let cfg = ServerConfig::from_server_properties_str(&props);
let toml_text = cfg.to_toml_string()?;
std::fs::write("server.toml", toml_text)?;
```
