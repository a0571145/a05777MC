# 配置与 CLI 参数参考

[English](../CONFIGURATION.md) | **简体中文**

a05777MC 的配置分为两部分：根目录的主配置 `server.toml`（对应 `a05777mc_types::config::ServerConfig`，源码见 [crates/a05777mc-types/src/config.rs](../../crates/a05777mc-types/src/config.rs)），以及 `config/` 目录下各官方插件的独立 TOML 文件。

仓库附带中文注释模板 [server.toml.example](../../server.toml.example) 与英文预设 [server.en.toml](../../server.en.toml)。启动路径不存在时 `ServerConfig::load_or_create` 会自动生成默认配置；所有字段均带 `#[serde(default)]`，升级版本无需重写整份文件。

## 1. 主配置 `server.toml` / `server.en.toml`

### 顶层语言设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `language` | `ServerLanguage` | `"zh"` | 界面、指令、插件消息、反作弊警报与日志语言，支持 `"zh"` / `"en"` 及 `zh-CN`/`en-US` 等常见别名，可用 `--lang` 覆盖。 |

切换到英文模式后，若 `motd` 仍为默认中文标语会自动改为 `"§a§la05777MC §7| §fMulti-Version BedWars Server §e(1.8.9 - 26.4.1+)"`，且未指定 `--lobby-config` 时自动加载 [config/lobby.en.toml](../../config/lobby.en.toml)。

### 1.1 `[network]` 网络与认证设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `bind_address` | `String` | `"0.0.0.0:25565"` | TCP 监听地址；运行在 BungeeCord 后端时建议绑 `"127.0.0.1:25566"`。 |
| `max_players` | `u32` | `100` | Server List Ping 展示及登录校验的最大在线人数。 |
| `motd` | `String` | `"§a§la05777MC §7\| §f全版本起床战争服务器 §e(1.8.9 - 26.4.1+)"` | 服务器列表标语，支持 `§` 颜色与格式代码。 |
| `online_mode` | `bool` | `true` | 开启后通过内置 `MojangSessionVerifier` 执行 Mojang 会话校验与 AES-128/CFB8 加密；本地离线测试或代理后端需设为 `false`。 |
| `prevent_proxy_connections` | `bool` | `false` | 开启 `online_mode` 时是否向 `hasJoined` 请求附带玩家 IP，对应原版 `prevent-proxy-connections`。 |
| `session_server_url` | `Option<String>` | `None` | 自定义 Yggdrasil `hasJoined` 接口地址，留空默认使用 Mojang 官方地址。 |
| `compression_threshold` | `i32` | `256` | Zlib 压缩阈值字节数；单包达到该长度时压缩，负数关闭压缩。 |
| `favicon_path` | `Option<String>` | `None` | 可选 64×64 PNG 服务器图标路径，如 `"server-icon.png"`。 |
| `read_timeout_secs` | `u64` | `30` | 空闲连接读取超时秒数。 |

### 1.2 `[bungeecord]` 代理转发设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `false` | 解析 BungeeCord / Waterfall / Velocity（`legacy`）的 `\0` 转发握手，启用时需将 `network.online_mode` 设为 `false`。 |
| `trusted_proxies` | `Vec<String>` | `["127.0.0.1/32", "::1/128"]` | 允许转发真实 IP 与 UUID 的代理 CIDR 或单 IP 白名单。 |
| `forward_forge_fml` | `bool` | `false` | 是否接受握手载荷中的 Forge/FML `\0FML\0` 标记。 |

### 1.3 `[world]` 世界与多世界设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `level_name` | `String` | `"world"` | 默认主世界名称及存档目录。 |
| `level_type` | `String` | `"flat"` | 世界生成器，可选 `"flat"`/`"superflat"`、`"void"`/`"empty"` 或 `"default"`。 |
| `seed` | `i64` | `0` | 地形与生物群系种子。 |
| `gamemode` | `GameMode` | `"survival"` | 默认游戏模式：`"survival"`、`"creative"`、`"adventure"` 或 `"spectator"`。 |
| `difficulty` | `Difficulty` | `"normal"` | 世界难度：`"peaceful"`、`"easy"`、`"normal"` 或 `"hard"`。 |
| `view_distance` | `u8` | `10` | 客户端视距半径，有效范围 `1..=32`。 |
| `spawn_x` / `spawn_y` / `spawn_z` | `i32` | `0` / `64` / `0` | 默认主世界出生点坐标。 |
| `pvp` | `bool` | `true` | 是否启用玩家 PvP 伤害。 |
| `hardcore` | `bool` | `false` | 是否启用极限模式。 |
| `generate_structures` | `bool` | `false` | 是否生成结构，取决于所选生成器。 |
| `auto_save_interval_secs` | `u64` | `300` | 脏区块自动存盘周期秒数，`0` 表示关闭。 |
| `lobby_world` | `Option<String>` | `None` | 可选主大厅世界名，设为 `"bw_lobby"` 可覆盖默认进服世界。 |
| `maps_dir` | `String` | `"maps"` | 小游戏与竞技场地图资产根目录。 |

### 1.4 `[plugins]` 动态插件设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | 插件系统与外部共享库加载总开关。 |
| `directory` | `String` | `"plugins"` | 扫描 `.so`/`.dylib`/`.dll` 插件的目录。 |
| `load_order` | `Vec<String>` | `[]` | 可选优先加载插件 ID 列表，仍受依赖拓扑排序约束。 |

### 1.5 `[performance]` 性能与线程设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `tps` | `u32` | `20` | 目标主循环频率，20 TPS 对应每 Tick 50 ms。 |
| `worker_threads` | `usize` | `0` | Tokio 异步工作线程数，`0` 自动匹配 CPU 核心数。 |
| `chunk_load_threads` | `usize` | `2` | 区块加载与生成阻塞线程数。 |
| `max_chunks_per_tick` | `usize` | `8` | 单玩家每 Tick 最多发送的区块数，防止撑爆发送缓冲。 |
| `entity_activation_range` | `f64` | `32.0` | 保持实体活跃的最大半径格数。 |

### 1.6 `[multiversion]` 多版本兼容设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | 开启 1.8.9–26.4.1+ 跨版本协议翻译；关闭后仅接受 Protocol 47。 |
| `min_protocol` | `i32` | `47` | 允许接入的最低协议号。 |
| `max_protocol` | `i32` | `779` | 显式支持的最高协议号，对应 26.4.1。 |
| `allow_future_protocols` | `bool` | `true` | 高于 `max_protocol` 的客户端是否沿用最新纪元转换器向前兼容。 |
| `legacy_pvp_1_8` | `bool` | `true` | 向 1.9+ 客户端注入 `generic.attack_speed = 1024.0` 关闭攻击冷却。 |

### 1.7 `[anticheat]` 反作弊设置

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | 内置反作弊总开关（`a05777mc-anticheat`）。 |
| `alert_permission` | `String` | `"a05777mc.anticheat.alerts"` | 接收实时反作弊警报所需权限节点。 |
| `bypass_permission` | `String` | `"a05777mc.anticheat.bypass"` | 跳过反作弊严格检测的权限节点。 |
| `vl_decay_interval_secs` | `u64` | `15` | VL 惰性衰减间隔秒数。 |
| `vl_decay_amount` | `f64` | `1.5` | 每次衰减扣减的 VL 值。 |
| `lag_compensation_ms` | `u64` | `500` | 战斗延迟补偿回溯窗口毫秒数，内部历史上限 1000 ms。 |
| `max_ping_for_strict_checks_ms` | `u32` | `250` | 玩家 Ping 超过该值时放宽对抖动敏感的回退判定（事务同步类检测保持生效）。 |
| `auto_kick_enabled` | `bool` | `true` | 设为 `"kick"` 的检测达到 `max_vl` 时是否自动踢出玩家。 |
| `hide_enemy_health_and_enchants` | `bool` | `false` | 开启后对敌对玩家下行实体元数据（存活血量 → `20.0`、吸收盾 → `0.0`）与装备（耐久 → `0`、堆叠数 → `1`、附魔等级替换为纯发光效果）做防透视伪装，保留自身、队友、生物与队伍皮革染色。 |
| `disabled_worlds` | `Vec<String>` | `[]` | 跳过反作弊检测的世界名称列表（如建筑大厅）。 |

以下为全部 14 项检测在 `[anticheat.checks.<name>]` 下的默认阈值，均可在 `server.toml` 中覆写，检测原理与局限性见 [ANTICHEAT.md](./ANTICHEAT.md)：

| 检测键 (`<name>`) | `enabled` | `setback_vl` | `max_vl` | `punish_action` |
| :--- | :--- | :--- | :--- | :--- |
| `fly` | `true` | `5.0` | `25.0` | `"kick"` |
| `speed` | `true` | `6.0` | `24.0` | `"setback"` |
| `nofall` | `true` | `5.0` | `20.0` | `"setback"` |
| `phase` | `true` | `2.0` | `12.0` | `"setback"` |
| `timer` | `true` | `6.0` | `18.0` | `"setback"` |
| `step` | `true` | `2.0` | `15.0` | `"setback"` |
| `velocity` | `true` | `5.0` | `15.0` | `"kick"` |
| `reach` | `true` | `3.0` | `12.0` | `"cancel"` |
| `killaura` | `true` | `3.0` | `15.0` | `"kick"` |
| `autoclicker` | `true` | `6.0` | `20.0` | `"cancel"` |
| `scaffold` | `true` | `4.0` | `15.0` | `"cancel"` |
| `fastbreak` | `true` | `2.0` | `12.0` | `"cancel"` |
| `bedfucker` | `true` | `1.0` | `10.0` | `"kick"` |
| `badpackets` | `true` | `1.0` | `5.0` | `"kick"` |

## 2. 官方插件配置文件

### 2.1 `config/lobby.toml` 与 `config/lobby.en.toml`

中文默认读取 [config/lobby.toml](../../config/lobby.toml)，英文模式下未指定 `--lobby-config` 时自动切换至 [config/lobby.en.toml](../../config/lobby.en.toml)，两者坐标与 NPC 动作完全一致：

| 字段 | 默认值 / 示例 | 说明 |
| :--- | :--- | :--- |
| `world_name` | `"bw_lobby"` | 主大厅世界名称。 |
| `world_dir` | `"maps/bw_lobby"` | 主大厅 `.mca` 地图目录。 |
| `void_y` | `40.0` | 跌破该高度时自动传回出生点。 |
| `protect_blocks` | `true` | 禁止无 `a05777mc.lobby.build` 权限的玩家破坏或放置方块。 |
| `disable_pvp` | `true` | 禁用大厅内玩家伤害。 |
| `scoreboard_title` | `"§e§l起床战争大厅"` | 侧边栏计分板标题，英文版为 `"§e§lBED WARS LOBBY"`。 |
| `scoreboard_footer` | `"§etest.rustmc.dev"` | 侧边栏与 Tab 页脚地址文本。 |
| `[spawn]` | `{ x=0.5, y=65.0, z=0.5, yaw=180.0, pitch=0.0 }` | 大厅出生点与朝向，执行 `/setlobby` 会直接写回当前加载的大厅配置。 |
| `[[npcs]]` | 7 个预设 NPC | 含 `id`、`name`、`x`/`y`/`z`/`yaw`/`pitch`、`action`、`look_at_players`、`hologram_lines` 及可选皮肤签名字段。 |

### 2.2 `config/bedwars/bedwars.toml`

对应 `BedwarsGlobalConfig`，源文件见 [config/bedwars/bedwars.toml](../../config/bedwars/bedwars.toml)：

| 字段 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `lobby_world` | `"bw_lobby"` | 比赛结束或 `/bw leave` 后返回的大厅世界名。 |
| `stats_file` | `"data/bedwars_stats.json"` | 战绩 JSON 路径，相对路径基于插件数据目录解析。 |
| `arenas_dir` | `"config/bedwars/arenas"` | 房间 `.toml` 配置扫描目录。 |
| `countdown_seconds` | `20` | 达到最低人数后的常规开局倒计时秒数。 |
| `fast_countdown_seconds` | `5` | 接近满员后的加速倒计时秒数。 |
| `respawn_seconds` | `5` | 有床死亡时的复活等待秒数。 |
| `reconnect_grace_seconds` | `120` | 掉线后允许 `/bw rejoin` 重连的宽限秒数。 |
| `kill_credit_seconds` | `10` | 掉虚空前最后受击的击杀归属窗口秒数。 |
| `void_kill_y` | `35.0` | 全局默认虚空致死高度，可由单房间 `void_y` 覆盖。 |

对局阶段时间线与奖励数值分别放在 `[phase_schedule]` 和 `[rewards]` 段中。仓库预设配置如下（代码结构体默认值中 `sudden_death_secs` 为 `2100`、`game_over_secs` 为 `2400`）：

```toml
[phase_schedule]
diamond_ii_secs = 360
emerald_ii_secs = 720
diamond_iii_secs = 1080
emerald_iii_secs = 1440
bed_destruction_secs = 1800
sudden_death_secs = 2160
game_over_secs = 2520

[rewards]
win_coins = 100
kill_coins = 15
final_kill_coins = 30
bed_break_coins = 50
win_xp = 250
kill_xp = 25
final_kill_xp = 50
bed_break_xp = 75
participation_xp = 25
```

### 2.3 `config/bedwars/arenas/*.toml`

[config/bedwars/arenas/](../../config/bedwars/arenas/) 下预置全部 139 份房间配置，地图来源与分类统计见 [LOBBY_AND_MAPS.md](./LOBBY_AND_MAPS.md#1-地图来源与资产清单)。每份 `ArenaConfig` 结构一致：

- 基础字段：`id`、`display_name`、`mode`、`min_players`、`max_players`、`team_size`、`world_name`、`world_dir`、`void_y`、`enabled`。
- 公共区域：`[waiting_lobby]`、`[spectator_spawn]`、`[bounds_min]`、`[bounds_max]`。
- 队伍与资源：`[[teams]]` 定义 `color`、`spawn`、`bed_foot`、`bed_head`、`forge`、`shop_npc`、`upgrade_npc`；`[[diamond_generators]]` 与 `[[emerald_generators]]` 定义资源点坐标与可选 `tier_override`。

### 2.4 `config/bwaddons.toml`

对应 `BwAddonsConfig`（[config/bwaddons.toml](../../config/bwaddons.toml)），可用 `--bwaddons-config` 覆盖：

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `quick_deposit_enabled` | `bool` | `true` | 是否启用局内左键箱子/末影箱快速存币。 |
| `rush` | `Vec<String>` | `["rush_speedway", "rush_lighthouse"]` | 开启极速起床的竞技场 ID 列表。 |
| `fast_bridge_max_blocks` | `usize` | `5` | 极速搭桥单次放置自动延伸的最大格数，`0` 表示关闭。 |
| `fast_bridge_period_ticks` | `u64` | `2` | 极速搭桥每次延伸的间隔 Tick 数。 |

### 2.5 其他插件配置与数据文件

- **[config/owner_announcer.toml](../../config/owner_announcer.toml)**：配置 `[announcements_by_uuid]`、忽略大小写的 `[announcements]` 与 `allow_offline_username_match`。横幅文本完全由服主自定义，不随 `language` 自动翻译；文件缺失时回退空配置。
- **`data/kill_titles.json`**：由 `a05777mc-killtitle` 自动维护的 Pretty JSON 文件，按 UUID 排序记录每位玩家的累计击杀数。
- **[config/skins.toml](../../config/skins.toml)** 与 **`data/skins_cache.json`**：控制 `a05777mc-skins` 皮肤修复与 `/skin` 换肤，完整字段如下：

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | 皮肤修复与 `/skin` 指令总开关。 |
| `restore_on_join` | `bool` | `true` | 离线或无皮肤玩家进服时是否自动拉取同名正版皮肤。 |
| `overwrite_existing_textures` | `bool` | `false` | 玩家已有正版或代理透传皮肤且无自定义绑定时是否覆盖。 |
| `cache_ttl_secs` | `u64` | `21600` | 皮肤缓存有效期秒数，默认 6 小时。 |
| `command_cooldown_secs` | `u64` | `10` | 普通玩家 `/skin` 换肤冷却秒数。 |
| `http_timeout_secs` | `u64` | `5` | 请求 Mojang / Ashcon 接口的 HTTP 超时秒数，限制在 `1..=30`。 |
| `fallback_api_enabled` | `bool` | `true` | Mojang 限流或异常时是否自动回退到 Ashcon 备用接口。 |
| `default_skin` | `String` | `""` | 未找到同名正版皮肤时的兜底皮肤名，留空关闭。 |

### 2.6 `config/auth.toml`（`a05777mc-auth`）

对应 `AuthConfig`（[config/auth.toml](../../config/auth.toml)，共 21 项配置），账号与会话数据保存在 `data/auth.json`（临时文件原子替换 + Unix `0o600` 权限）。正版服（`online_mode = true`，除非设 `require_in_online_mode = true`）与 BungeeCord / Velocity 代理模式（`bungeecord.enabled = true` 或 `--bungeecord`，除非设 `require_in_bungeecord_mode = true`）下均默认自动停用密码登录；下游游戏子服默认无需再加 `--no-auth`，仅在专门负责离线登录的独立代理登录大厅（AuthLobby）上将 `require_in_bungeecord_mode` 设为 `true`。

| 配置键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | 登录验证插件总开关。 |
| `require_in_online_mode` | `bool` | `false` | 正版模式下是否仍强制要求密码登录。 |
| `require_in_bungeecord_mode` | `bool` | `false` | BungeeCord / Velocity 代理模式（`bungeecord.enabled = true` 或 `--bungeecord`）下是否仍强制要求密码登录；默认 `false` 自动停用，仅在独立离线登录大厅（AuthLobby）子服上设为 `true`。 |
| `min_password_length` | `usize` | `6` | 密码最小字符数（范围 `4..=64`）。 |
| `max_password_length` | `usize` | `64` | 密码最大字符数（`min_password_length..=120`，同时受 120 UTF-16 单元限制）。 |
| `forbid_username_as_password` | `bool` | `true` | 是否禁止将用户名（不区分大小写）用作密码。 |
| `forbid_common_weak_passwords` | `bool` | `true` | 是否拦截常见弱口令（如 `123456`、`password`、`qwerty` 等）。 |
| `auth_timeout_seconds` | `u64` | `60` | 未完成登录/注册的超时踢出秒数（`10..=600`）。 |
| `reminder_interval_seconds` | `u64` | `5` | 未登录期间循环提醒的间隔秒数（`2..=60`）。 |
| `max_failed_attempts` | `u32` | `5` | 同一 IP 对同一账号连续输错密码的临时锁定阈值（仅锁定当前 `IP + 账号`，不影响其他 IP）；同一 IP 跨账号累计达到 `3×` 次时锁定该 IP（`1..=50`）。 |
| `lockout_seconds` | `u64` | `300` | `(IP + 账号)` 与单 IP 跨账号防爆破临时锁定持续秒数（`10..=86400`）。 |
| `max_accounts_per_ip` | `usize` | `3` | 同一 IP 允许注册的最大账号数（`0` 不限制，范围 `0..=1000`）。 |
| `session_enabled` | `bool` | `true` | 是否允许同 IP 重连自动恢复会话。 |
| `session_timeout_seconds` | `u64` | `600` | 同 IP 会话免密有效期秒数（`0` 关闭持久化，范围 `0..=86400`）。 |
| `enforce_exact_username_case` | `bool` | `true` | 是否严格校验已注册用户名的大小写。 |
| `apply_blindness` | `bool` | `true` | 未登录期间是否施加失明效果。 |
| `hide_inventory` | `bool` | `true` | 未登录期间是否向客户端隐藏背包内容。 |
| `protect_unauthenticated_damage` | `bool` | `true` | 未登录期间是否免受伤害并禁止攻击他人。 |
| `allowed_unauth_commands` | `Vec<String>` | `["login", "l", "register", "reg"]` | 未登录前放行的指令列表（不含前导 `/`、不区分大小写）。 |
| `pbkdf2_iterations` | `u32` | `120000` | 新密码 PBKDF2-HMAC-SHA256 哈希迭代次数（`10000..=1000000`）。 |
| `max_stored_accounts` | `usize` | `100000` | `data/auth.json` 最多保存的账号数量（`100..=1000000`）。 |

## 3. CLI 启动参数完整列表

以下 27 项参数全部定义在 [crates/a05777mc-server/src/main.rs](../../crates/a05777mc-server/src/main.rs)，CLI 传入值优先级高于配置文件：

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--config <PATH>` | `server.toml` | 主配置文件路径，不存在时自动生成默认配置；英文模式可直接用 `server.en.toml`。 |
| `--lang <zh\|en>` | 配置文件值 | 覆盖服务端界面、插件与日志语言。 |
| `--bind <ADDR>` | 配置文件值 | 覆盖 TCP 监听地址，如 `0.0.0.0:25565`。 |
| `--bungeecord` | `false` | 启用 BungeeCord 转发并自动将 `network.online_mode` 设为 `false`。 |
| `--world-gen <TYPE>` | 配置文件值 | 覆盖默认世界生成器类型：`flat`、`void`、`empty` 或 `default`。 |
| `--world-dir <PATH>` | 配置文件值 | 覆盖默认主世界的 Anvil 存储目录。 |
| `--plugins-dir <DIR>` | 配置文件值 | 覆盖外部动态插件扫描目录。 |
| `--data-dir <PATH>` | `data` | 服务端持久化数据目录（存放 `ops.json` 与 `banned-players.json`）。 |
| `--log-level <LEVEL>` | `info` | 日志级别过滤：`error`、`warn`、`info`、`debug` 或 `trace`。 |
| `--with-example-plugin` | `false` | 启用内置兜底 `ExamplePlugin`（生产环境默认关闭）。 |
| `--no-example-plugin` | `false` | 禁用内置兜底 `ExamplePlugin`。 |
| `--no-bedwars` | `false` | 禁用内置兜底 `BedwarsPlugin`。 |
| `--no-bwaddons` | `false` | 禁用内置兜底 `BwAddonsPlugin`。 |
| `--no-lobby` | `false` | 禁用内置兜底 `LobbyPlugin`。 |
| `--bedwars-config <PATH>` | `config/bedwars/bedwars.toml` | 指定起床战争全局配置路径，同时定位 `config/bedwars/` 目录。 |
| `--bwaddons-config <PATH>` | `config/bwaddons.toml` | 指定 `BwAddonsPlugin` 配置文件路径。 |
| `--lobby-config <PATH>` | `config/lobby.toml` | 指定大厅配置路径；`language = "en"` 且保持默认值时自动切换为 `config/lobby.en.toml`。 |
| `--no-killtitle` | `false` | 禁用内置兜底 `KillTitlePlugin`。 |
| `--no-owner-announcer` | `false` | 禁用内置兜底 `OwnerAnnouncerPlugin`。 |
| `--killtitle-data <PATH>` | `data/kill_titles.json` | 指定 `KillTitlePlugin` 持久化击杀数据路径。 |
| `--owner-announcer-config <PATH>` | `config/owner_announcer.toml` | 指定 `OwnerAnnouncerPlugin` 配置文件路径。 |
| `--no-skins` | `false` | 禁用内置兜底 `SkinsPlugin`。 |
| `--skins-config <PATH>` | `config/skins.toml` | 指定 `SkinsPlugin` 配置文件路径。 |
| `--skins-data <PATH>` | `data/skins_cache.json` | 指定 `SkinsPlugin` 缓存与绑定数据路径。 |
| `--no-auth` | `false` | 禁用内置兜底 `AuthPlugin`。 |
| `--auth-config <PATH>` | `config/auth.toml` | 指定 `AuthPlugin` 配置文件路径。 |
| `--auth-data <PATH>` | `data/auth.json` | 指定 `AuthPlugin` 账号数据 JSON 持久化路径。 |

## 4. 从原版 `server.properties` 迁移

调用 `ServerConfig::from_server_properties_str` 可将原版 `server.properties` 转为 `ServerConfig`，未知键自动忽略，`[multiversion]` 与 `[anticheat]` 自动补全默认值：

| `server.properties` 键 | 目标字段 | 说明 |
| :--- | :--- | :--- |
| `language` | `language` | 支持 `"zh"` / `"en"` 及常见地区别名。 |
| `server-ip` + `server-port` | `network.bind_address` | 拼为 `ip:port`，裸 IPv6 自动加方括号，默认 `"0.0.0.0:25565"`。 |
| `max-players` / `motd` / `online-mode` / `prevent-proxy-connections` / `network-compression-threshold` | `network.*` | 分别映射到对应网络与认证字段。 |
| `level-name` / `level-seed` / `view-distance` / `pvp` / `hardcore` / `generate-structures` | `world.*` | 分别映射到对应世界设置。 |
| `level-type` | `world.level_type` | 非空时自动转小写，如 `"DEFAULT"` → `"default"`。 |
| `gamemode` / `difficulty` | `world.gamemode` / `world.difficulty` | 同时兼容数字（`0..=3`）与英文缩写或全称。 |

转换示例：

```rust
use a05777mc_types::ServerConfig;

let props = std::fs::read_to_string("server.properties")?;
let cfg = ServerConfig::from_server_properties_str(&props);
std::fs::write("server.toml", cfg.to_toml_string()?)?;
```
