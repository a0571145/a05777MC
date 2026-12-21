# 主大厅、NPC 与 Hypixel 地图资产指南

[English](../LOBBY_AND_MAPS.md) | **简体中文**

仓库内置了主大厅插件 [`a05777mc-lobby`](../../crates/a05777mc-lobby/src/lib.rs)、经过坐标校验的 70 张真实 Hypixel 1.8.9 起床战争地图与原创地图 `Invasion`，以及 `.mca` / `.schematic` / `.schem` 地图导入与完整性巡检工具。第三方地图出处与许可声明汇总在 [maps/SOURCES.md](../../maps/SOURCES.md)。

## 1. 地图来源与资产清单

全仓共包含 **71 个可游玩竞技场 `.mca` 世界**、**139 份房间 TOML 配置**，外加 1 个主大厅世界 `bw_lobby`：

| 目录 | 数量与出处 |
| :--- | :--- |
| `maps/downloaded/hypixel-bedwars-maps/` | 源自 [Odsodium/Hypixel-Bedwars-Maps](https://github.com/Odsodium/Hypixel-Bedwars-Maps)，收录 70 张真实 Hypixel 1.8.9 地图：36 张单/双人图、30 张三/四人图、4 张 Dreams 4v4 / Capture 图。 |
| `maps/downloaded/nethergames/` | 源自 [NetherGamesMC/assets](https://github.com/NetherGamesMC/assets)（CC BY 4.0）的 `arenas.yml` 参考文件。 |
| `maps/bw_lobby/` | 主大厅世界 `bw_lobby`，含 24 个区块、出生点 `(0.5, 65.0, 0.5)`、7 个互动 NPC 展台、西侧排行榜区域与东侧 11 阶螺旋跑酷；可运行 `cargo run -p a05777mc-world --bin build_maps maps` 由 [map_builder.rs](../../crates/a05777mc-world/src/map_builder.rs) 重建。 |
| `maps/arenas/invasion/` | 原创太空主题 4 队对称地图 `Invasion`，40 个区块，配置见 [config/bedwars/arenas/invasion.toml](../../config/bedwars/arenas/invasion.toml)。 |
| `maps/arenas/<slug>/` | 经导入器处理后的 70 个 Hypixel `.mca` 世界，与 `invasion` 共同组成 71 个竞技场世界。 |
| `config/bedwars/arenas/*.toml` | 共 139 份房间配置：70 张 Hypixel 图生成 136 份标准配置（36×2 单双人 + 30×2 三四人 + 4 份 4v4），加上 `invasion.toml` 和 2 份复用已有 `.mca` 世界的极速起床配置 `rush_speedway.toml` / `rush_lighthouse.toml`。 |

### 1.1 `bw_lobby` 东侧 11 阶螺旋跑酷

主大厅东侧从东主路起跳台 `(16..18, 64, 0..2)` 出发，铺设了一条从 `y = 65` 螺旋升至 `y = 75` 的 11 阶跑酷，常量定义见 `BW_LOBBY_PARKOUR_PADS`：

- 前 10 阶为 `2×2` 踏板，由石英块、海晶石砖、海晶灯和金属/宝石块交替搭建；第 11 阶在 `y = 75` 是一座 `3×3` 顶层观景台。
- 每一阶均按原版无加速物理约束：每阶升高 1 格（低于原版最大跳跃高度 `1.2522`），相邻踏板边缘水平跨距控制在 `1.0..=2.0` 格，普通跳与疾跑跳均可稳定落脚，通道上方保留至少 4 格净空。
- 爬升踏板刻意避开了粘液块，以免起跳发粘减速；仅在顶层观景台正下方地面 `(14..16, 64, 3..5)` 嵌了 `2×2` 粘液块缓冲垫，方便登顶后直接跳回广场。

### 1.2 Hypixel 地图自动导入

通过 [hypixel_importer.rs](../../crates/a05777mc-world/src/hypixel_importer.rs) 和 CLI 工具 [import_hypixel_maps.rs](../../crates/a05777mc-world/src/bin/import_hypixel_maps.rs)，可以重新分析并生成全部 70 张 Hypixel 地图及其双语 TOML 配置：

```bash
cargo run --release -p a05777mc-world --bin import_hypixel_maps
```

导入器针对每张地图自动完成五步提取：先扫描 `ID 26` 方块配对双格床并按周边羊毛/粘土/玻璃颜色分队；随后在各岛寻找脚下实心、上方两格空气的安全坐标分配出生点、熔炉与双 NPC；再扫描钻石块和绿宝石块定位中立生成台，必要时在对称岛补全；接着在地图最高点上方 15 格搭建高空玻璃等待区并推导边界与虚空高度；最后写出双语房间 TOML。

## 2. 主大厅配置与 7 个交互 NPC

### 2.1 双语大厅配置

主大厅默认提供中文 [config/lobby.toml](../../config/lobby.toml) 和英文 [config/lobby.en.toml](../../config/lobby.en.toml) 两份配置，坐标与 NPC 动作完全一致。当 `language = "en"` 或传入 `--lang en` 且未自定义 `--lobby-config` 时，服务端自动加载 `config/lobby.en.toml`。字段说明见 [CONFIGURATION.md](./CONFIGURATION.md#21-configlobbytoml-与-configlobbyentoml)。

在仓库根目录启动 `a05777mc-server` 时，只要配置文件与 `maps/bw_lobby/` 就位，服务端会自动启用 `LobbyPlugin` 与 `BedwarsPlugin`，并将默认进服大厅设为 `bw_lobby`；若 `plugins/` 目录已有同 ID 的外部动态库则优先使用外部版本。

### 2.2 7 个交互 NPC

下表展示中文配置名称，英文模式对应 `BedWars • Solo`、`Quick Join` 等本地化名称与全息文案：

| `id` | 默认展示名 | 坐标 `(x, y, z)` | `action` | 功能 |
| :--- | :--- | :--- | :--- | :--- |
| `bw_solo` | `§a§l起床战争 · 单人` | `(-9.5, 66.0, -10.5)` | `join_solo` | 加入 8 队单人模式，全息显示实时人数。 |
| `bw_doubles` | `§b§l起床战争 · 双人` | `(-5.5, 66.0, -12.5)` | `join_doubles` | 加入 8 队双人模式，全息显示实时人数。 |
| `bw_quads` | `§e§l起床战争 · 四人` | `(-1.5, 66.0, -13.5)` | `join_quads` | 加入 4 队四人模式，全息显示实时人数。 |
| `bw_quick_join` | `§6§l快速加入对局` | `(2.5, 66.0, -13.5)` | `quick_join` | 加入全模式人数最多的等待房，全息显示总游玩人数。 |
| `bw_stats` | `§d§l战绩与排行榜` | `(6.5, 66.0, -12.5)` | `stats` | 输出个人生涯战绩面板与全服 Top 5 胜场榜。 |
| `bw_shop` | `§c§l快捷购买与装饰` | `(10.5, 66.0, -10.5)` | `quick_buy` | 打开个人商店快捷购买配置界面。 |
| `bw_rush` | `§c§l极速起床` | `(0.5, 65.0, -5.5)` | `join_rush` | 加入极速起床模式，全息显示实时人数。 |

`action` 另支持 `"bungee:<server>"` 前缀，点击后调用 `ctx.bungee.connect_player` 将玩家传送到指定代理子服。

### 2.3 全息、快捷栏与计分板

NPC 头顶 `y + 2.2` 的在线人数全息每秒检查一次，仅在文本变化时发包更新；开启 `look_at_players = true` 时，每 5 ticks 面向周围 10 格内最近的大厅玩家。

玩家进入大厅会自动获得 4 件快捷栏物品（名称随 `ServerHandle::language()` 切换中英文）：

- 快捷栏 1（槽位 `36`，指南针）：右键打开 27 格模式选择菜单，包含极速起床、单人、双人、三人、四人、4v4 对决、快速加入和战绩查询。
- 快捷栏 2（槽位 `37`，下界之星）：快速加入最热门对局。
- 快捷栏 5（槽位 `40`，绿宝石）：查看个人战绩与排行榜。
- 快捷栏 9（槽位 `44`，绿/灰染料）：切换大厅玩家可见性，带 `500 ms` 冷却防连点。

大厅内默认禁止破坏或放置方块（持有 `a05777mc.lobby.build` 权限除外）并关闭 PvP，跌破 `void_y` 会立刻传回出生点。Tab 标头展示 `a05777MC` 品牌，侧边栏每秒刷新玩家的等级、硬币、胜场、最终击杀、拆床数、连胜与在线人数，未加载 `BedwarsApi` 时战绩字段自动显示默认值。

### 2.4 大厅指令

| 指令 | 别名 | 权限 | 说明 |
| :--- | :--- | :--- | :--- |
| `/lobby` | — | 无 | 若在竞技场内则先退出，随后传回主大厅并恢复快捷栏与计分板；插件另单独注册了 `/hub` 主指令（`/l` 已留给 `a05777mc-auth` 的 `/login`）。 |
| `/npc <list\|reload\|tp <id>>` | — | `a05777mc.lobby.admin` | 列出大厅 NPC、热重载当前大厅配置并重建 NPC，或传送至指定 NPC。 |
| `/setlobby` | — | `a05777mc.lobby.admin` | 将执行者当前所在世界和坐标写回当前加载的大厅配置文件（默认 `config/lobby.toml`，英文模式默认 `config/lobby.en.toml`）。 |

## 3. 导入自定义地图与资产完整性巡检

### 3.1 导入 `.schematic` / `.schem` / `.mca`

[`Schematic`](../../crates/a05777mc-world/src/schematic.rs) 支持加载 MCEdit `.schematic`（自动识别 GZip/Zlib/裸 NBT）和 Sponge `.schem` v2：

```rust
use a05777mc_types::{BlockPos, Difficulty, Dimension};
use a05777mc_world::{AnvilStorage, EmptyGenerator, Schematic, World};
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

如果已有 1.8.9 世界存档，直接将 `region/r.*.mca` 放到 `maps/arenas/<name>/region/` 后编写或生成对应的房间 TOML 即可。

### 3.2 资产完整性巡检

地图和 TOML 配置最容易在手动调整坐标后出现出生点悬空、NPC 卡墙或床坐标偏移。[crates/a05777mc-world/tests/assets_integrity.rs](../../crates/a05777mc-world/tests/assets_integrity.rs) 通过共享世界缓存并行巡检全部资产：

1. **可站立检查**：校验大厅出生点、7 个 NPC 以及全部 139 份房间配置的等待区、各队出生点、熔炉、商店/升级 NPC 和中立生成台，要求脚下实心、头顶两格空气。
2. **真床方块检查**：校验每队 `bed_foot` 与 `bed_head` 曼哈顿距离为 1、方块 ID 均为 `26`，且床脚与床头元数据标志位正确。
3. **扩展配置检查**：校验 `bwaddons.toml` 引用的 Rush 房间与 `owner_announcer.toml` 存在且可正常解析。

单独运行巡检：

```bash
cargo test -p a05777mc-world --test assets_integrity
```
