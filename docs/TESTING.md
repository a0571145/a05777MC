# RustMC 测试与验证指南

本文档说明如何编译全部 **7 个 `cdylib` 动态插件库**、运行整个工作区 **16 个 Crate** 的单元/资产/真实 TCP 端到端测试、执行零警告 `clippy` 检查，以及用真实 Minecraft `1.8.9`–`26.4+` 客户端和 BungeeCord 做手工联调。

---

## 1. 全量测试与 Clippy 检查

跑 `cargo test --workspace` 之前有一点容易忘：工作区里的动态库加载测试（包括 7 个插件 Crate 自身和 `rustmc-integration-tests`）会直接去 `target/debug/` 找编译好的共享库文件（`.so` / `.dylib` / `.dll`）。如果没先编译这 7 个 `cdylib` 目标，动态加载相关的测试就会找不到库文件。

```bash
# 1. 先编译全部 7 个插件共享库
#    产物位于 target/debug/librustmc_{example_plugin,bedwars,lobby,bwaddons,killtitle,owner_announcer,skins}.so
cargo build --lib -p rustmc-example-plugin -p rustmc-bedwars -p rustmc-lobby -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins

# 2. 运行全部 16 个 Crate 的单元、资产校验与真实 TCP 端到端测试
cargo test --workspace

# 3. 严格 Clippy 检查（零警告）
cargo clippy --workspace --all-targets -- -D warnings
```

### 按模块单独运行

日常开发改单个模块时，没必要每次都等整套工作区跑完：

```bash
# 基础类型、NBT、跨版本协议栈与多世界/资产校验
cargo test -p rustmc-types -p rustmc-nbt -p rustmc-protocol -p rustmc-world

# 内核反作弊（14 项检测与物理回归）
cargo test -p rustmc-anticheat

# 插件 SDK、BedWars API 及全部 7 个官方插件
cargo build --lib -p rustmc-example-plugin -p rustmc-bedwars -p rustmc-lobby -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins
cargo test -p rustmc-plugin -p rustmc-example-plugin -p rustmc-bedwars-api -p rustmc-bedwars -p rustmc-lobby -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins

# 单独校验全部 71 个磁盘 .mca 世界、bw_lobby 7 NPC、139 份房间 TOML 与特殊插件配置
cargo test -p rustmc-world --test assets_integrity

# 服务端核心单元测试
cargo test -p rustmc-server

# 单独运行皮肤插件真实 TCP 端到端测试（1.8.9 + 1.21.4 + 动态库）
cargo build --lib -p rustmc-skins
cargo test -p rustmc-integration-tests --test skins_e2e

# 单独运行 139 房间 Hypixel 多地图与惰性加载 E2E
cargo test -p rustmc-integration-tests --test hypixel_maps_e2e

# 单独运行特色玩法、击杀称号、服主播报与动态库 E2E
cargo build --lib -p rustmc-bedwars -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer
cargo test -p rustmc-integration-tests --test special_plugins_e2e

# 运行全部真实 TCP 端到端测试套件
cargo build --lib -p rustmc-example-plugin -p rustmc-bedwars -p rustmc-lobby -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins
cargo test -p rustmc-integration-tests
```

---

## 2. 测试覆盖矩阵（16 个 Crate，共 632 项测试）

| Crate | 测试数 | 覆盖重点 |
| :--- | :---: | :--- |
| `rustmc-types` | 41 | `Position` 26/12/26 位打包、聊天组件（含 1.16–1.21.4 与 1.21.5+ HoverEvent 序列化）、离线 UUID、`BlockState`/`GameMode`、配置校验与默认值、`NpcSpec`/`HologramSpec`、BungeeCord CIDR 匹配 |
| `rustmc-nbt` | 15 | 11 种 NBT 二进制往返、Modified UTF-8、Gzip/Zlib、SNBT、最大递归深度限制与畸形输入拒绝 |
| `rustmc-protocol` | 149 | Protocol 47 全包编解码、Zlib/AES-128/CFB8、Zip-bomb 防护、BungeeCord 握手与子通道、全部 30 个协议纪元（`1.8.9`–`26.4+`）双向翻译（含 `AttachEntity`↔`SetPassengers`、`SteerVehicle`↔`PlayerInput`、`Teams(RemovePlayers)`、块实体、Data Components）与 `1.20.2+` Configuration 阶段 |
| `rustmc-world` | 42 | 区块 1.8.9 非交错序列化、天空光/方块光传播、`.mca` 区域锁读写、`Schematic` 导入、`WorldManager` 多世界隔离、`bw_lobby` 东侧 11 阶螺旋跑酷物理可达性（39 单元）+ 71 实景世界 / 139 房间 / 7 NPC / 特殊插件配置巡检（3 资产测试） |
| `rustmc-anticheat` | 108 | 全部 14 项反作弊检测正/负样本校验、`LastSafeGround`、AABB/DDA 射线、1000ms 回溯、击退豁免、挖掘硬度与中文警报（83 单元）+ 25 项 `fly_physics_audit` 物理回归 |
| `rustmc-plugin` | 34 | `EventBus` 优先级与重入、`ServiceRegistry` 跨库查找、指令与通配权限、Tick 调度器、`BungeeApi`、ABI 指纹与跨 DSO panic 隔离、`DrainGate`、`ServerHandle` 原子背包/皮肤/容器操作与 `MockServerHandle` |
| `rustmc-example-plugin` | 7 | 静态加载、单 `.so` 动态加载、目录发现、`/hub` 冲突保护、`/bcinfo` 的 `rustmc.command.bungee` 权限校验与基岩层保护 |
| `rustmc-bedwars-api` | 4 | 队伍颜色与模式枚举（含 `4v4`）、声望/等级/比率公式、配置往返及全部 17 类 BedWars 事件派发与取消 |
| `rustmc-bedwars` | 43 | 139 份磁盘配置加载、按需惰性世界加载、商店/升级/陷阱/10 种战术道具、外部 Addon 钩子、防刷物品与容器清理、断线重连、无死锁回调与 $O(\Delta)$ 回滚 |
| `rustmc-lobby` | 16 | 真实 `config/lobby.toml` 加载、无 `BedwarsApi` 优雅降级、`/setlobby` 原子写盘、玩家可见性切换与冷却、NPC 距离/冷却校验及动态 `.so` 加载 |
| `rustmc-bwaddons` | 15 | `bwaddons.toml` 兼容性、左键快速存箱（普通箱/末影箱/满箱余量保护）、Rush 三层包床/4 级熔炉/极速搭桥同步取消及 `.so` 动态加载 |
| `rustmc-killtitle` | 17 | 4 阶击杀段位门槛、晋升全服播报、BedWars 与原版死亡去重、Tablist 排序与赛后延迟重同步、聊天防重前缀、后台 JSON 落盘及 `.so` 动态加载 |
| `rustmc-owner-announcer` | 7 | 真实 `config/owner_announcer.toml` 校验、UUID 优先与离线模式防冒充、大小写不敏感自定义进服横幅、静态与 `.so` 动态加载 |
| `rustmc-skins` | 5 | `config/skins.toml` 解析与默认值、Mojang/Ashcon 解析与 HTTP 429 回退及 64 KiB 限制、PreLogin 缓存注入与异步去重拉取、`/skin` 指令/冷却/权限/热重载、`.so` 动态加载 |
| `rustmc-server` | 62 | Mojang SHA-1/RSA 公钥校验、BungeeCord 转发策略、跨版本握手与 Configuration、多世界与虚拟实体、全内置指令与 `/ac`、PvP 战斗/无敌帧/弓箭/药水/摔伤、容器点击、双死亡防护、`set_player_skin` 全版本刷新与 Tablist 团队移除 |
| `rustmc-integration-tests` | 67 | 4 项跨版本编解码互校单元 + 63 项真实 TCP E2E（分布在 16 个集成测试文件中，覆盖 Protocol 47、跨版本、反作弊、BedWars+大厅、139 房间 Hypixel、特色插件、皮肤插件及各项回归套件） |

### 2.1 资产与地图完整性测试（`rustmc-world/tests/assets_integrity.rs`）

这套测试专门防止改完地图或坐标后留暗坑：
- `verify_bw_lobby_world_and_config`：加载真实的 `maps/bw_lobby` `.mca` 世界，校验 [config/lobby.toml](../config/lobby.toml) 出生点及全部 **7 个 NPC** 坐标脚下实心、头顶两格空气。
- `verify_all_bedwars_arenas_and_configs`：通过共享缓存并行加载全部 **71 个 `.mca` 世界**（70 张 Hypixel 图 + `invasion`），逐一巡检 **139 份竞技场 TOML** 的 `waiting_lobby`、`spawn`、`forge`、`shop_npc`、`upgrade_npc`、全部钻石/绿宝石生成台以及真床方块（`ID 26`、床头/床脚 bit3 合法）。
- `verify_special_plugin_configs_integrity`：确认 [config/bwaddons.toml](../config/bwaddons.toml) 引用的 Rush 房间文件与 [config/owner_announcer.toml](../config/owner_announcer.toml) 均有效存在。

### 2.2 反作弊专项回归（`rustmc-anticheat/tests/fly_physics_audit.rs`）

除了 `engine.rs` 与 `aabb.rs` 针对 14 项检测的单元测试外，`fly_physics_audit.rs` 额外包含 25 项物理回归测试，集中验证半砖、楼梯、床弹跳、粘液块、水梯、火球/TNT 击退与 `bw_lobby` 东侧 11 阶螺旋跑酷在真实物理轨迹下不触发 `Fly`/`Speed`/`Step` 误报。

### 2.3 真实 TCP 端到端套件（`rustmc-integration-tests`）

测试客户端与多版本编解码器位于 [src/mock_client.rs](../crates/rustmc-integration-tests/src/mock_client.rs) 和 [src/multiversion_codec.rs](../crates/rustmc-integration-tests/src/multiversion_codec.rs)，用真实本地环回 TCP 连接跑完登录、配置和游戏全链路：

- **编解码等价自检（`src/multiversion_codec.rs`，4 项）**：覆盖 9 个代表版本（`1.8.9`, `1.12.2`, `1.16.4`, `1.19.4`, `1.20.4`, `1.21.4`, `1.21.11`, `26.1`, `26.4`），校验服务端 `VersionTranslator` 与独立客户端编解码器双向一致。
- **基础协议栈（`tests/e2e_tests.rs`，7 项）**：Ping、直连登录游玩、BungeeCord 转发与插件消息、多玩家同步、动态 `cdylib` 加载与 Anvil `.mca` 落盘。
- **跨版本客户端（`tests/multiversion_e2e.rs`，6 项）**：9 版本并发 Ping/登录/Config/Play、跨版本实体可见性与聊天、跨版本 BungeeCord 与协议范围策略。
- **反作弊实战（`tests/anticheat_e2e.rs`、`tests/anticheat_comprehensive_e2e.rs`、`tests/fly_false_positive_audit_e2e.rs`，共 7 项）**：真实 TCP 复现 Fly/Speed/NoFall/Reach/BedFucker/BadPackets 拦截踢出、`/ac` 指令联调，以及跑酷与合法移动零误报验证。
- **大厅与起床战争（`tests/bedwars_and_lobby_e2e.rs`、`tests/hypixel_maps_e2e.rs`、`tests/in_game_resources_e2e.rs`、`tests/in_game_resources_full_e2e.rs`，共 10 项）**：覆盖 7 NPC 与模式选择器、跨版本完整对局、139 房间启动 0 急加载 + `< 2s` 解析 + `/bw list` 分页、5 类模式实景地图惰性加载，以及熔炉/中立资源生成全链路。
- **特色插件与皮肤（`tests/special_plugins_e2e.rs`、`tests/skins_e2e.rs`，共 7 项）**：验证 Rush 三层包床/4 级熔炉/极速搭桥、快速存箱、击杀称号晋升与服主横幅、`1.8.9` + `1.21.4` 双版本离线自动修肤、`/skin` 实时换肤及全部外部 `.so` 动态加载。
- **综合体验与历史缺陷回归（`tests/legacy_1_8_9_chunks_and_visibility_e2e.rs`、`tests/phase3_regression_e2e.rs`、`tests/bugfix_regressions_e2e.rs`、`tests/audit_remediation_e2e.rs`、`tests/gameplay_experience_e2e.rs`，共 26 项）**：覆盖 1.8.9 区块与实体可见性、背包/容器边界、战斗与安全审计项回归。

---

## 3. 真实 Minecraft 客户端（1.8.9–26.4+）与 BungeeCord 手工联调

### 3.1 启动完整大厅 + 139 房间起床战争 + 全部内置插件

1. 复制模板配置；本地离线客户端测试请把 `[network]` 下的 `online_mode` 改为 `false`（用正版启动器直连则保持 `true`）：
   ```bash
   cp server.toml.example server.toml
   ```
2. 在仓库根目录启动服务端（只要 `config/` 与 `maps/bw_lobby/` 就位，CLI 会自动加载全部 7 个内置插件并把进服玩家送进 `bw_lobby`）：
   ```bash
   cargo run -p rustmc-server -- --config server.toml
   ```
   > 想禁用某些内置插件，可以组合使用 `--no-bedwars`、`--no-lobby`、`--no-bwaddons`、`--no-killtitle`、`--no-owner-announcer`、`--no-skins` 或 `--no-example-plugin`。
3. 用任意 Java 版客户端（`1.8.9`、`1.12.2`、`1.16.5`、`1.20.4`、`1.21.4` 直至 `26.4`）连接 `127.0.0.1:25565`。
4. 进服后可顺手验收几项核心体验：
   - 离线模式下会自动拉取同名正版皮肤，也可执行 `/skin Notch`、`/skin clear` 观察无世界切换的实时换肤；
   - 以 `a05777` 或 `kk9x` 进服会触发 `OwnerAnnouncerPlugin` 横幅，聊天与 Tablist 自带 `KillTitlePlugin` 段位前缀；
   - 在 `bw_lobby` 检查 `a05777MC` Tab 标头、计分板页脚（`test.rustmc.dev` / 末行 `by a05777`）、**7 个实时人数 NPC**（含 `极速起床`）、指南针模式选择器（`window_id = 40`），还可以顺着东主路试跳 11 阶螺旋跑酷到 `y = 75` 观景台；
   - 用 `/bw list` 翻页查看 139 个房间，`/bw join rush` 或 `/bw join airshow` 进房后 `/bw forcestart` 开局；
   - 控制台执行 `op <玩家>` 后，用 `/ac status`、`/ac alerts`、`/ac violations <玩家>` 核对反作弊面板。

### 3.2 验证纯外部动态库（`.so` / `.dylib` / `.dll`）加载

```bash
cargo build --release --lib -p rustmc-example-plugin -p rustmc-bedwars -p rustmc-lobby -p rustmc-bwaddons -p rustmc-killtitle -p rustmc-owner-announcer -p rustmc-skins
mkdir -p plugins
cp target/release/librustmc_{example_plugin,bedwars,lobby,bwaddons,killtitle,owner_announcer,skins}.so plugins/

# 关掉全部 7 个内置兜底插件，确认纯动态库模式启动正常
cargo run -p rustmc-server -- --no-example-plugin --no-bedwars --no-bwaddons --no-lobby --no-killtitle --no-owner-announcer --no-skins
```

### 3.3 挂接 BungeeCord / Waterfall 联调

1. 启动 RustMC 后端在 `127.0.0.1:25566` 并打开 BungeeCord 模式（自动启用 `bungeecord.enabled = true` 并关闭 `network.online_mode`）：
   ```bash
   cargo run -p rustmc-server -- --bind 127.0.0.1:25566 --bungeecord
   ```
2. 在 BungeeCord / Waterfall 的 `config.yml` 中启用 `ip_forward: true`（正版测试开 `online_mode: true`，本地离线测试改 `false`），把后端指向 `127.0.0.1:25566`。
3. 用 `1.8.9` 或 `1.20.4+` 客户端连上代理端口（默认 `25577`），进服后用 `/bungee servers`、`/bcinfo`（需 `rustmc.command.bungee`）、`/hub <server>` 或配置了 `action = "bungee:<server>"` 的大厅 NPC 验证跨服。
