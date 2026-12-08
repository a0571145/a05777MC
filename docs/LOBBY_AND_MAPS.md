# RustMC BedWars 主大厅、NPC 与 70+ Hypixel 地图资产指南

RustMC 内置了主大厅插件（[`crates/rustmc-lobby`](../crates/rustmc-lobby/src/lib.rs)）、经过坐标校验的 **70 张真实 Hypixel 1.8.9 BedWars 地图**（连同原创 `Invasion` 共 **71 个竞技场世界、139 份房间配置**，外加 `bw_lobby` 主大厅，出处见 [maps/SOURCES.md](../maps/SOURCES.md)），以及 `.mca` / `.schematic` / `.schem` 地图导入与完整性校验工具。

---

## 1. 地图资源来源与资产清单（`maps/SOURCES.md`）

仓库收录了上游开源项目的 1.8.9 `.mca` 世界与参考配置，所有外部资产均在 [maps/SOURCES.md](../maps/SOURCES.md) 中注明来源：

| 目录 / 来源 | 说明与出处 |
| :--- | :--- |
| `maps/downloaded/hypixel-bedwars-maps/` | 源自 [Odsodium/Hypixel-Bedwars-Maps](https://github.com/Odsodium/Hypixel-Bedwars-Maps)，包含全部 **70 张真实 Hypixel 1.8.9 BedWars `.mca` 地图**（36 张 Solos/Doubles + 30 张 3v3v3v3/4v4v4v4 + 4 张 Dreams 4v4 / Capture）。 |
| `maps/downloaded/nethergames/` | 源自 [NetherGamesMC/assets](https://github.com/NetherGamesMC/assets)（**CC BY 4.0**）的 `arenas.yml` 参考文件。 |
| `maps/bw_lobby/` | **起床战争主大厅（`bw_lobby`）**：24 区块、22+ 种方块，主出生点 `(0.5, 65.0, 0.5)`，含 7 个中文互动 NPC 展台、西侧排行榜大厅，以及**东侧 11 阶螺旋跑酷（`y = 65..=75`）与顶层 3×3 观景台**；可由 `cargo run -p rustmc-world --bin build_maps maps`（[map_builder.rs](../crates/rustmc-world/src/map_builder.rs)）重新生成。 |
| `maps/arenas/invasion/` | **入侵行动（Invasion）**：40 区块、19 种方块的太空主题 4 队 4v4v4v4 对称地图，配置见 [config/bedwars/arenas/invasion.toml](../config/bedwars/arenas/invasion.toml)。 |
| `maps/arenas/<slug>/` | 由 Hypixel 导入器处理后的 **70 个 1.8.9 `.mca` 竞技场世界**，连同 `invasion` 共 **71 个可游玩竞技场世界**。 |

### 1.1 `bw_lobby` 东侧 11 阶螺旋跑酷设计

主大厅东侧（从东主路起跳台 `(16..18, 64, 0..2)` 出发）布置了一条 **11 阶螺旋上升跑酷**（`y = 65..=75`，常量定义见 `BW_LOBBY_PARKOUR_PADS`）：

- 前 10 阶为 `2×2` 踏板（石英块、海晶石砖、海晶灯、金块、钻石块、绿宝石块交替），第 11 阶（`y = 75`）是一座 **`3×3` 顶层观景台**（金块边框、海晶灯四角、钻石块中心）。
- 每一跳都按 Minecraft 原版无加速物理严格约束：高度差恒为 `Δy = +1`（低于原版最大跳跃高度 `1.2522`），踏板边缘水平跨距控制在 `1.0..=2.0` 格（普通跳和疾跑跳都够得着），且头顶与通道保留至少 4 格净空，避开树木、路灯和 NPC。
- 爬升踏板刻意不使用粘液块（粘液块上起跳发粘减速，体验很差）；仅在顶层观景台正下方的地面（`y = 64`，`x = 14..16, z = 3..5`）嵌了一块 `2×2` 粘液块缓冲垫，方便登顶后直接跳下来回广场。

### 1.2 Hypixel 地图几何分析与自动导入（`import_hypixel_maps`）

通过 [crates/rustmc-world/src/hypixel_importer.rs](../crates/rustmc-world/src/hypixel_importer.rs) 和 CLI 工具 [import_hypixel_maps.rs](../crates/rustmc-world/src/bin/import_hypixel_maps.rs)，可以一键重新分析并导出全部 70 张地图和双语 TOML 配置：

```bash
cargo run --release -p rustmc-world --bin import_hypixel_maps
```

导入器针对每张 `.mca` 地图自动完成 5 步几何提取：
1. **双格床识别与分队**：扫描所有 `ID 26` 方块配对 `foot` 和 `head`（按 12 格阈值去重），再结合周边羊毛、硬化粘土、染色玻璃和地毯的颜色区分 8 队（Solos/Doubles）、4 队（Trios/Quads）或 2 队（Dreams 4v4）。
2. **可站立坐标推导**：在各队伍岛屿中寻找满足 `y - 1` 实心且 `y`、`y + 1` 为空气的安全坐标，分配给 `spawn`、`forge` 以及互不重叠的 `shop_npc` / `upgrade_npc`。
3. **钻石与绿宝石生成台定位**：扫描钻石块（`57`）和绿宝石块（`133`）基座；如局部地图结构特殊导致漏检，则在对称岛屿或中岛的实心平台上补全。
4. **高空等待大厅与边界推导**：在 `map_max_y + 15` 处搭建玻璃等待区（例如 `speedway` 在 `y = 120.0`），并按实际方块包围盒计算 `bounds_min`、`bounds_max` 与 `void_y`。
5. **输出房间配置**：为 70 张 Hypixel 图生成 136 份双语 TOML（`36 × 2` 单/双人 + `30 × 2` 三/四人 + `4` 份 Dreams `*_4v4.toml`，如 [speedway.toml](../config/bedwars/arenas/speedway.toml) 与 [picnic_4v4.toml](../config/bedwars/arenas/picnic_4v4.toml)）。加上 `invasion.toml` 以及 2 份复用原 `.mca` 世界的极速起床配置（`rush_speedway.toml`、`rush_lighthouse.toml`），[config/bedwars/arenas/](../config/bedwars/arenas/) 下共计 **139 份可用房间配置**。

---

## 2. 主大厅配置（`config/lobby.toml`）与 7 个交互 NPC

### 2.1 主大厅基础配置

完整配置文件见 [config/lobby.toml](../config/lobby.toml)：

```toml
world_name = "bw_lobby"
world_dir = "maps/bw_lobby"
void_y = 40.0
protect_blocks = true
disable_pvp = true
scoreboard_title = "§e§l起床战争大厅"
scoreboard_footer = "§etest.rustmc.dev"

[spawn]
x = 0.5
y = 65.0
z = 0.5
yaw = 180.0
pitch = 0.0
```

> 在工作区根目录启动 `rustmc-server` 时，只要 `config/lobby.toml`、`config/bedwars/bedwars.toml` 和 `maps/bw_lobby/` 都在，服务端会自动启用 `LobbyPlugin` 与 `BedwarsPlugin`，并把 `world.lobby_world` 默认设为 `"bw_lobby"`（如果 `plugins/` 里放了对应的 `.so` 动态库则优先用外部版本）。想跳过的话可以加 `--no-lobby` / `--no-bedwars`。

### 2.2 全部 7 个中文交互 NPC

| `id` | 展示名称 | 坐标 `(x, y, z)` | `action` | 功能说明 |
| :--- | :--- | :--- | :--- | :--- |
| `bw_solo` | `§a§l起床战争 · 单人` | `(-9.5, 66.0, -10.5)` | `join_solo` | 匹配并加入 8 队单人模式（`BedwarsMode::Solo`），全息末尾实时显示在线人数。 |
| `bw_doubles` | `§b§l起床战争 · 双人` | `(-5.5, 66.0, -12.5)` | `join_doubles` | 匹配并加入 8 队双人模式（`BedwarsMode::Doubles`），全息末尾实时显示在线人数。 |
| `bw_quads` | `§e§l起床战争 · 四人` | `(-1.5, 66.0, -13.5)` | `join_quads` | 匹配并加入 4 队四人模式（`BedwarsMode::Quads`），全息末尾实时显示在线人数。 |
| `bw_quick_join` | `§6§l快速加入对局` | `(2.5, 66.0, -13.5)` | `quick_join` | 自动加入全模式当前人数最多的活跃对局，全息末尾显示总游玩人数。 |
| `bw_stats` | `§d§l战绩与排行榜` | `(6.5, 66.0, -12.5)` | `stats` | 输出个人生涯战绩面板（等级/段位、硬币、胜场/败场/WLR、击杀/最终击杀/FKDR、拆床、连胜）与全服 Top 5 胜场榜。 |
| `bw_shop` | `§c§l快捷购买与装饰` | `(10.5, 66.0, -10.5)` | `quick_buy` | 打开个人商店快捷购买配置界面（`快捷购买配置`）。 |
| `bw_rush` | `§c§l极速起床` | `(0.5, 65.0, -5.5)` | `join_rush` | 匹配并加入极速起床房间（`BedwarsMode::Custom("rush")`），全息末尾实时显示在线人数。 |

此外，`action` 还支持 **`"bungee:<server>"`** 前缀（例如 `"bungee:survival"`），点击后会直接调用 `ctx.bungee.connect_player(uuid, server)` 跨服传送。

### 2.3 NPC 全息、视线追踪、大厅快捷栏与计分板

- **动态全息刷新**：`LobbyRuntime::refresh_holograms` 每 `20` ticks（1 秒）计算每个 NPC 头顶（`loc.y + 2.2`）的人数行（`§a<N> 人正在游玩` / `§a共 <N> 人正在游玩`），只在文本实际变化时下发更新包。
- **视线追踪**：开启 `look_at_players = true` 时，每 `5` ticks 寻找 NPC 周围 10 格（`distance_squared <= 100.0`）内最近的大厅玩家，并调用 `server.update_npc_look` 转向。
- **大厅快捷栏与模式选择 GUI**：
  - 槽位 `36`（快捷栏 1）：指南针（`345`）— 右键打开 27 格（`rows = 3`, `window_id = 40`）`§8起床战争 · 模式选择` 菜单（第 1 排居中槽位 `4` 为羽毛/`288` 极速起床；第 2 排槽位 `10` 单人、`12` 双人、`14` 4v4v4v4、`16` 快速加入；第 3 排槽位 `20` 3v3v3v3、`22` 战绩与排行榜、`24` 4v4 对决）。
  - 槽位 `37`（快捷栏 2）：下界之星（`399`）— 快速加入对局。
  - 槽位 `40`（快捷栏 5）：绿宝石（`388`）— 查看个人战绩与排行榜。
  - 槽位 `44`（快捷栏 9）：染料（`351`，绿 `10` / 灰 `8`）— 切换大厅玩家可见性（带 `500ms` 冷却防连点）。
- **保护与虚空拉回**：在 `bw_lobby` 内默认禁止破坏/放置方块（持有 `rustmc.lobby.build` 权限除外）并关闭 PvP；掉到 `void_y`（`40.0`）以下时立刻传回出生点。
- **Tablist 与侧边栏计分板**：主大厅 Tab 标头使用 `a05777MC` 品牌样式，页脚读取 `scoreboard_footer`（默认示例 `test.rustmc.dev`）；侧边栏标题为 `§e§l起床战争大厅`，每 20 ticks 刷新玩家的 `等级`、`硬币`、`胜场`、`最终击杀`、`拆床数`、`连胜`、`在线人数 (游戏中: N)`，并在计分板末行注明 `by a05777`（未加载 `BedwarsApi` 时战绩字段优雅降级为默认值）。

### 2.4 大厅管理指令

| 指令 | 别名 | 权限 | 说明 |
| :--- | :--- | :--- | :--- |
| `/lobby` | `l` | 无 | 若在 BedWars 竞技场内则先退出，随后传回主大厅并恢复快捷栏与计分板。插件同时单独注册了主指令 `/hub`，保证无论加载顺序如何都不会被 `rustmc-example-plugin` 的 `/hub` 覆盖。 |
| `/npc <list\|reload\|tp <id>>` | — | `rustmc.lobby.admin` | 列出活跃大厅 NPC、热重载 `config/lobby.toml` 并重建 NPC，或传送至指定 NPC。 |
| `/setlobby` | — | `rustmc.lobby.admin` | 将执行者当前所在世界和坐标写回 `config/lobby.toml` 作为新的大厅出生点。 |

---

## 3. 导入自定义 1.8.9 地图与完整性校验

### 3.1 导入 `.schematic` / `.schem` / `.mca`

`rustmc-world` 的 [`Schematic`](../crates/rustmc-world/src/schematic.rs) 支持读取 MCEdit `.schematic`（1.8.9，自动识别 GZip/Zlib/裸 NBT）和 Sponge `.schem` v2（`Palette` + VarInt `BlockData`）：

```rust
use rustmc_types::{BlockPos, Difficulty, Dimension};
use rustmc_world::{AnvilStorage, EmptyGenerator, Schematic, World};
use std::sync::Arc;

let schem = Schematic::from_file("my_arena.schematic")?;
let world = World::new(
    "arena_custom",
    Arc::new(EmptyGenerator::new()),
    Some(AnvilStorage::new("maps/arenas/custom")),
    Difficulty::Normal,
    Dimension::Overworld,
);
schem.paste_non_air_into_world(&world, BlockPos::new(-50, 50, -50));
world.recalculate_all_lighting();
world.save_all_dirty()?;
```

如果手里已经是 1.8.9 世界存档（含 `region/r.*.mca`），直接放到 `maps/arenas/<name>/region/` 后手写或借助 `hypixel_importer` 生成房间 TOML 即可。

### 3.2 139 份房间配置的资产完整性校验

地图和 TOML 配置最容易在改坐标后出现“出生点悬空”“NPC 卡在方块里”或“床坐标错一格”的隐蔽问题。[crates/rustmc-world/tests/assets_integrity.rs](../crates/rustmc-world/tests/assets_integrity.rs) 对 `bw_lobby`（含 7 个 NPC）、全部 **139 份竞技场 TOML** 对应的 71 个磁盘 `.mca` 世界，以及 `config/bwaddons.toml` / `config/owner_announcer.toml` 做了一套自动巡检（带并行共享世界缓存加速加载）：

1. **可站立校验（`assert_standable`）**：检查大厅出生点、全部 7 个大厅 NPC、`waiting_lobby`、每队 `spawn`、`forge`、`shop_npc`、`upgrade_npc` 及全部钻石/绿宝石生成点，要求脚下 `y - 1` 是实心方块（`block::is_solid`），且 `y` 和 `y + 1` 为空气。
2. **真床方块校验**：检查每队 `bed_foot` 与 `bed_head` 曼哈顿距离是否恰好为 `1`，两格方块 ID 是否都为 `block::BED (26)`，且 `bed_foot` 的 bit3 为 `0`、`bed_head` 的 bit3 为 `0x08`。
3. **特殊插件配置校验（`verify_special_plugin_configs_integrity`）**：核对 `bwaddons.toml` 引用的全部 Rush 房间配置与 `owner_announcer.toml` 在磁盘上存在且能正常解析。
4. 单独运行资产校验：
   ```bash
   cargo test -p rustmc-world --test assets_integrity
   ```
