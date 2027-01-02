# 测试与验证指南

[English](../TESTING.md) | **简体中文**

## 1. 全量测试与 Clippy 检查

跑 `cargo test --workspace` 前有一件事容易漏：涉及动态库加载的测试会直接从 `target/debug/` 读取编译好的 13 个插件共享库。如果没先编这 13 个 `cdylib` 目标，动态加载用例会因为找不到 `.so`/`.dylib`/`.dll` 而失败：

```bash
# 定义全部 13 个双模式插件包名（数组写法兼容 bash 与 zsh）
PLUGINS=(-p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-skywars -p a05777mc-duels -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay)

# 1. 先编译全部 13 个插件共享库到 target/debug/
cargo build --lib "${PLUGINS[@]}"

# 2. 运行工作区全部单元、资产与真实 TCP 端到端测试
cargo test --workspace

# 3. 严格 Clippy 零警告检查
cargo clippy --workspace --all-targets -- -D warnings
```

### 按模块单独运行

日常只改单个模块时，可以直接跑对应子集（需要先确保涉及动态库的插件已完成上面第 1 步编译）：

```bash
# 基础类型、NBT、跨版本协议栈与多世界
cargo test -p a05777mc-types -p a05777mc-nbt -p a05777mc-protocol -p a05777mc-world

# 单独跑资产巡检（四层大厅、18 张起床世界 / 36 份房间 TOML、4 张空岛世界与扩展配置）
cargo test -p a05777mc-world --test assets_integrity

# 内置反作弊单元测试与物理防误报回归
cargo test -p a05777mc-anticheat

# 插件 SDK、BedWars API 与全部 13 个官方插件
cargo test -p a05777mc-plugin -p a05777mc-bedwars-api "${PLUGINS[@]}"

# 服务端核心单元测试
cargo test -p a05777mc-server

# 单独跑某个真实 TCP 端到端套件
cargo test -p a05777mc-integration-tests --test skins_e2e
cargo test -p a05777mc-integration-tests --test auth_e2e
cargo test -p a05777mc-integration-tests --test duels_e2e
cargo test -p a05777mc-integration-tests --test skywars_e2e
cargo test -p a05777mc-integration-tests --test roadmap_all_systems_e2e
cargo test -p a05777mc-integration-tests --test hypixel_maps_e2e
cargo test -p a05777mc-integration-tests --test special_plugins_e2e
cargo test -p a05777mc-integration-tests --test bilingual_english_e2e

# 运行全部真实 TCP 端到端套件
cargo test -p a05777mc-integration-tests
```

## 2. 测试覆盖矩阵

### 2.1 工作区 22 个 Crate 覆盖重点

| Crate | 覆盖重点 |
| :--- | :--- |
| `a05777mc-types` | `Position` 位打包、各版本 `ChatComponent` 序列化、离线 UUID、`BlockState`/`GameMode`、`ServerLanguage`、配置校验与默认值、BungeeCord CIDR 匹配 |
| `a05777mc-nbt` | 11 种 NBT 二进制往返、Modified UTF-8、Gzip/Zlib、SNBT、最大递归深度限制与畸形载荷拒绝 |
| `a05777mc-protocol` | Protocol 47 全包编解码、Zlib/AES-128-CFB8、纯 Rust 26.4 X25519/HKDF、Zip-bomb 防护、BungeeCord 协议、全协议纪元双向翻译与 1.20.2+ Configuration 阶段 |
| `a05777mc-world` | 1.8.9 非交错区块序列化、光照传播、`.mca` 区域锁、`Schematic` 导入、`WorldManager` 多世界隔离、四层大厅（`bw_lobby`/`bedwars_lobby`/`duels_lobby`/`skywars_lobby`）、4 张空岛战争地图（`aether`/`frostpeak`/`sakura`/`oasis`）与 5 张决斗竞技场生成，以及 `tests/assets_integrity.rs` 全仓地图与配置巡检 |
| `a05777mc-anticheat` | 14 项检测正/负样本、历史位置回溯、射线与硬度校验、BuildUHC 水岩浆桶/Combo 击退/跨世界状态重置/零伤害命中修复、双语管理员警报，以及 `tests/fly_physics_audit.rs` 物理防误报回归 |
| `a05777mc-plugin` | `EventBus` 优先级与重入、`ServiceRegistry` 跨库查找、通配权限、Tick 调度器、`BungeeApi`、`SkywarsApi`、`ServerHandle::add_experience`、世界箱子内容 API、ABI 指纹、跨库 panic 隔离、`DrainGate`、`ServerHandle::language()` 与 `MockServerHandle` |
| `a05777mc-example-plugin` | 静态加载、单 `.so` 与目录动态发现、`/hub` 冲突保护、`/bcinfo` 权限校验、基岩层保护与双语切换 |
| `a05777mc-bedwars-api` | 队伍颜色与模式枚举、声望/等级公式、配置往返及全部 17 类 BedWars 事件派发与取消 |
| `a05777mc-bedwars` | 36 份原创房间配置加载、惰性世界加载、中英双语界面、商店/升级/陷阱/10 种道具、永久观战传送器、组队同队拉入、`bedwars_lobby` 返回、Addon 钩子、防刷与容器清理、重连、无死锁回调与增量回滚 |
| `a05777mc-skywars` | `config/skywars*.toml`、普通与疯狂单人对局、`3×4×3` 等待玻璃笼、8 免费职业、6 项完赛解锁天赋（解锁默认关闭）、分层孤岛/中岛宝箱与两轮补给/末日、拆箱掉落、矿石自动冶炼与经验、末影珍珠、自动点燃 TNT、软观战（GUI `90–93`）、回放 `S-` 联动、异步 `data/skywars.json`、`SkywarsApi` 与动态 `.so` 加载 |
| `a05777mc-duels` | `config/duels*.toml`、全部 7 种模式（`Classic`/`NoDebuff`/`BuildUHC`/`Boxing`/`Bow`/`OP`/`Combo`）、装备布局编辑器（`/duel kit`）、1v1/2v2 排队与取消体验、约战、观战传送器、5 张池化竞技场（`colosseum`/`courtyard`/`temple`/`oasis`/`glacier`）、战绩排行、Auth/BedWars 隔离与动态 `.so` 加载 |
| `a05777mc-lobby` | 四层大厅（`bw_lobby`/`bedwars_lobby`/`duels_lobby`/`skywars_lobby`）配置加载、4 槽大厅切换与模式选择 GUI、`/lobby`/`/hub`/`/bwlobby`/`/duellobby`/`/swlobby`、无 `BedwarsApi` 兜底、`/setlobby` 原子写盘、玩家可见性冷却、NPC 距离校验与动态 `.so` 加载 |
| `a05777mc-social` | `config/social*.toml`、`/friend`（`/f`）、`/party`（`/p`）、`/pc`、`/msg`、`/r`、`/p warp`、`/p duel`、大厅自动跟随、起床组队同队分组、`InSkyWars` 状态与忙碌保护、好友与组队 GUI、`SocialApi` 与动态 `.so` 加载 |
| `a05777mc-replay` | `config/replay*.toml`、决斗、起床与空岛（`S-`）20 Hz 增量 `.rplay.gz` 录制（异步后台存储）、只读 NPC 实时播放、控制快捷栏（`-10s` 倒带与方块回滚、`0.25x–4x` 倍速、暂停/继续、`+10s`、传送、退出）、回放浏览器 GUI、举报锁永久保留、`ReplayApi` 与动态 `.so` 加载 |
| `a05777mc-moderation` | `config/moderation*.toml`、全频道与离线不区分大小写 `/mute`/`/unmute`/`/mutelist`、`/tempban`/`/untempban`/`/tempbanlist`、`/history`、`/unban` 联动同步、`/report` GUI + 自动锁录像、`/reports`、`ModerationApi` 与动态 `.so` 加载 |
| `a05777mc-bwaddons` | `bwaddons.toml` 解析、左键快速存箱与满箱余量保护、极速起床三层包床/4 级熔炉/极速搭桥（`/fb`）与动态 `.so` 加载 |
| `a05777mc-killtitle` | 4 阶击杀门槛、双语称号前缀、晋升播报、BedWars 与原版死亡去重、Tablist 排序与延迟重同步、聊天防重、后台 JSON 落盘与动态 `.so` 加载 |
| `a05777mc-owner-announcer` | `config/owner_announcer.toml` 校验、UUID 优先与离线防冒充、大小写不敏感匹配与静态/动态加载 |
| `a05777mc-skins` | `config/skins.toml` 解析、Mojang/Ashcon 回退与 64 KiB 限制、PreLogin 缓存注入与后台去重拉取、`/skin` 双语指令/冷却/热重载与动态 `.so` 加载 |
| `a05777mc-auth` | `config/auth.toml` 解析、PBKDF2-HMAC-SHA256 哈希与密码校验、`0o600` 原子 `data/auth.json` 与损坏备份保护、未登录锁定、同 IP 会话恢复、按 IP 隔离防爆破锁定、`/register`/`/login`/`/changepassword`/`/logout`/`/unregister`/`/auth`、`AuthApi` 与 `PlayerAuthSuccessEvent`、动态 `.so` 加载 |
| `a05777mc-server` | `MojangSessionVerifier`（RSA + 26.4 X25519）与 fail-closed 策略、BungeeCord 转发、跨版本握手与 Configuration、多世界与虚拟实体、原生 2×2/3×3 合成、附魔台与附魔之瓶、铁砧合并/修复/重命名、可投掷雪球与鸡蛋、快捷栏穿戴/互换护甲、全内置指令（含 `/ban`/`/unban`/`/banlist`）、登录指令日志脱敏、PvP 与摔伤、容器点击、`set_player_skin` 全版本刷新 |
| `a05777mc-integration-tests` | 跨版本编解码等价自检及真实本地回环 TCP 端到端回归套件 |

### 2.2 真实 TCP 端到端测试套件

`a05777mc-integration-tests` 通过 [mock_client.rs](../../crates/a05777mc-integration-tests/src/mock_client.rs) 与 [multiversion_codec.rs](../../crates/a05777mc-integration-tests/src/multiversion_codec.rs) 在本地环回 TCP 端口上完整跑通登录、配置和游玩流程：

- **编解码等价自检**（`src/multiversion_codec.rs`）：抽取 10 个代表版本（1.8.9 至 26.4.1），验证服务端 `VersionTranslator` 与独立客户端编解码器双向一致。
- **基础协议栈**（`tests/e2e_tests.rs`）：覆盖 Ping、直连登录、BungeeCord 转发与子通道、多玩家可见性、动态 `cdylib` 加载与 Anvil `.mca` 存盘。
- **跨版本混连**（`tests/multiversion_e2e.rs`）：多版本并发 Ping/Login/Configuration/Play、跨版本聊天与实体同步、代理转发与协议区间策略。
- **反作弊与防误报回归**（`anticheat_e2e.rs`、`anticheat_comprehensive_e2e.rs`、`anticheat_v2_prediction_e2e.rs`、`anticheat_speed_fly_phase_zero_fp_e2e.rs`、`fly_false_positive_audit_e2e.rs`）：真实 TCP 复现违规拦截与踢出、`/ac` 指令联调，以及跑酷和常规移动的防误报回归。
- **大厅与起床战争**（`bedwars_and_lobby_e2e.rs`、`hypixel_maps_e2e.rs`、`in_game_resources_e2e.rs`、`in_game_resources_full_e2e.rs`）：验证大厅 NPC 与模式选择 GUI、跨版本完整对局、36 份原创房间启动不急加载、`/bw list` 分页、按需加载与资源生成器流程。
- **空岛战争、四层大厅与原生跨版本工作台**（`skywars_e2e.rs`）：验证四层大厅跳转与 4 槽大厅切换器、普通/疯狂单人完整对局、玻璃笼、分层宝箱补给、雪球/鸡蛋虚空击杀、8 职业与 6 天赋、软观战、跨版本 2×2/3×3 合成、附魔台与附魔之瓶、铁砧合并/修复/重命名、快捷栏护甲穿戴互换、回放 `S-` 联动、Auth/Social/BedWars/Duels 互斥及英文模式零中文校验。
- **决斗、四层大厅、社交、回放与风纪**（`duels_e2e.rs`、`roadmap_all_systems_e2e.rs`）：验证 7 模式决斗、装备布局编辑器、多层大厅路由、好友与组队 GUI/拉人/起床同队、20 Hz 录像录制与实时 NPC 播放，以及 `/mute`/`/tempban`/`/report` 自动锁录像联动。
- **离线登录验证**（`auth_e2e.rs`）：覆盖未登录锁定、`/register`/`/login`/`/l` 与主大厅共存、同 IP 会话恢复与重启持久化、按 IP 隔离防爆破锁定/用户名大小写严格校验/同 IP 注册上限、超时踢出与 `/auth` 管理指令、高版本 `ChatCommand` 与正版模式自动跳过、`OwnerAnnouncerPlugin` 延迟播报防冒充、BungeeCord 自动停用/显式 AuthLobby 转发 IP 与英文模式、多版本极速重连与非阻塞加密池，以及外部 `.so` 动态加载。
- **特色插件、皮肤与双语模式**（`special_plugins_e2e.rs`、`skins_e2e.rs`、`npc_skins_e2e.rs`、`bilingual_english_e2e.rs`）：验证极速起床、快速存箱、击杀称号与服主横幅、1.8.9 与 1.21.4 双版本自动修肤和 `/skin` 实时换肤、英文模式无中文泄露以及外部 `.so` 动态加载。
- **历史缺陷与安全回归**（`legacy_1_8_9_chunks_and_visibility_e2e.rs`、`phase3_regression_e2e.rs`、`bugfix_regressions_e2e.rs`、`audit_remediation_e2e.rs`、`gameplay_experience_e2e.rs`）：覆盖 1.8.9 区块与可见性、容器边界、战斗时序与安全修复项。

## 3. 真实客户端与 BungeeCord 手工联调

### 3.1 启动完整服务端并验收核心玩法

1. 复制模板配置；离线客户端本地测试请将 `network.online_mode` 改为 `false`，正版直连保持 `true`；如需测试英文服务端可直接改用 `server.en.toml`：
   ```bash
   cp server.toml.example server.toml
   cargo run -p a05777mc-server -- --config server.toml
   ```
2. 用任意 Java 版客户端（1.8.9、1.12.2、1.16.5、1.20.4、1.21.4 直至 26.4.1）连接 `127.0.0.1:25565`。
3. 进服后可顺手验收几项核心路径：
   - 离线模式下验证 `a05777mc-auth` 在 `/register <密码> <密码>` 前锁定移动与聊天，重连后验证同 IP 免密会话恢复（需要跳过时可加 `--no-auth`）。
   - 离线模式自动拉取同名正版皮肤，执行 `/skin Notch` 和 `/skin clear` 观察无切世界的实时换肤。
   - 在 `bw_lobby` 检查 `a05777MC` Tab 标头、4 槽大厅切换器 GUI（`window_id = 41`）、东侧 11 阶螺旋跑酷，并分别进入 `/bwlobby`（`bedwars_lobby`）、`/duellobby`（`duels_lobby`）与 `/swlobby`（`skywars_lobby`）。
   - 用 `/bw list` 浏览 36 个原创房间，通过 `/bw join rush` 或 `/bw join sunspire` 进入房间并 `/bw forcestart` 开局，验证观战传送器与返回 `bedwars_lobby`。
   - 依次测试 `/sw`、`/sw kit`、`/sw perks`、`/duel`、`/duel kit`、`/f`、`/p`、`/replay`，并在控制台 `op <玩家>` 后测试 `/mute`、`/tempban`、`/reports` 与 `/ac status`。

如需以纯外部动态库模式验证全部 13 个 `.so`/`.dylib`/`.dll` 插件，按 [README.zh-CN.md](../../README.zh-CN.md#2-编译并加载全部-13-个动态插件) 的 Release 构建与启动命令操作即可。

### 3.2 挂接 BungeeCord / Waterfall / Velocity 联调

1. 启动后端并开启 BungeeCord 转发模式（代理模式下 `a05777mc-auth` 会自动停用，除非在 `config/auth.toml` 显式设 `require_in_bungeecord_mode = true`）：
   ```bash
   cargo run -p a05777mc-server -- --bind 127.0.0.1:25566 --bungeecord
   ```
2. 在 BungeeCord/Waterfall 的 `config.yml` 中开启 `ip_forward: true`，把后端指向 `127.0.0.1:25566`（正版联调开 `online_mode: true`，本地离线测试改 `false`；Velocity 在 `velocity.toml` 设 `player-info-forwarding-mode = "legacy"`）。
3. 用 `1.8.9` 至 `26.4.1` 客户端连上代理端口（默认 `25577`），进服后通过 `/bungee servers`、`/bcinfo` 或配置了 `action = "bungee:<server>"` 的大厅 NPC 验证跨服。
