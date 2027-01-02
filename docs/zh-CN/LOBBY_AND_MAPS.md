# 四层大厅、NPC 与原创地图资产指南

[English](../LOBBY_AND_MAPS.md) | **简体中文**

仓库内置了四层大厅插件 [`a05777mc-lobby`](../../crates/a05777mc-lobby/src/lib.rs)、**4 座程序化原创大厅世界**（`maps/bw_lobby`、`maps/bedwars_lobby`、`maps/duels_lobby`、`maps/skywars_lobby`，总计 **27 个 Mojang 签名皮肤 NPC**）、**18 张原创起床战争地图**（36 份模式配置）、**4 张 12 浮岛原创空岛战争地图**（`aether`、`frostpeak`、`sakura`、`oasis`）、**5 张 `48×48` 原创决斗竞技场**（`colosseum`、`courtyard`、`temple`、`oasis`、`glacier`），以及 `.mca` / `.schematic` / `.schem` 地图导入与完整性巡检工具。全部活跃地图资产均由 Rust 确定性生成并按 `AGPL-3.0-only` 开源，明细见 [maps/SOURCES.md](../../maps/SOURCES.md)。

## 1. 原创地图资产清单

| 目录 | 数量与生成器 |
| :--- | :--- |
| `maps/bw_lobby/` | 主大厅世界 `bw_lobby`（52 区块，出生点 `0.5, 65.0, 0.5`），含 3 个对称主大厅入口 NPC（前往起床大厅、决斗大厅、空岛大厅）、中央广场、外围浮岛与东侧 11 阶螺旋跑酷（[lobby_builder.rs](../../crates/a05777mc-world/src/lobby_builder.rs)）。 |
| `maps/bedwars_lobby/` | 起床战争专属大厅 `bedwars_lobby`（`<= 52` 区块，出生点 `0.5, 65.0, 12.5`），浮空群岛城堡主题，含 8 个起床/返程 NPC 展台、北侧双浮空巨床圣坛、4 座资源浮岛与东侧 10 阶浮空跳岛跑酷（[bedwars_lobby_builder.rs](../../crates/a05777mc-world/src/bedwars_lobby_builder.rs)）。 |
| `maps/duels_lobby/` | 决斗竞技专属大厅 `duels_lobby`（`<= 52` 区块，出生点 `0.5, 65.0, 14.5`），罗马斗兽场与训练圣殿主题，含 10 个 NPC 展台（7 大决斗模式、装备布局编辑器、对局录像回放、返回主大厅）、下沉演武台、锻造军械馆与战纪大厅（[duels_lobby_builder.rs](../../crates/a05777mc-world/src/duels_lobby_builder.rs)）。 |
| `maps/skywars_lobby/` | 空岛战争专属大厅 `skywars_lobby`（34 区块，出生点 `0.5, 65.0, 12.5`，`void_y = 60.5`），云端浮空群岛主题，含 6 个 NPC 展台（普通单人、疯狂单人、职业选择、天赋技能管理、对局录像回放、返回主大厅）、4 座环绕微浮岛、发光云团与东翼 10 阶浮空跑酷（[skywars_lobby_builder.rs](../../crates/a05777mc-world/src/skywars_lobby_builder.rs)）。 |
| `maps/arenas/<slug>/` | 18 张原创 1.8.9 `.mca` 起床战争世界，配套 `config/bedwars/arenas/` 下 36 份模式配置（8 单人、8 双人、6 三人、6 四人、4 4v4、4 极速）。 |
| `maps/skywars/<slug>/` | 4 张原创 12 浮岛单人空岛战争地图（`aether`、`frostpeak`、`sakura`、`oasis`），每张占 32 区块，包含 12 座对称出生浮岛（每岛 3 箱）、4 座对角半中岛与 1 座含 6 箱、附魔台（`116`）和铁砧（`145`）的中岛，总计 42 箱（[skywars_maps.rs](../../crates/a05777mc-world/src/skywars_maps.rs)）。 |
| `maps/duels/<slug>/` | 5 张原创 `48×48` 决斗竞技场（`colosseum`、`courtyard`、`temple`、`oasis`、`glacier`），各占 `4×4 = 16` 区块，带 20 格垂直战斗空间（`y = 65..=84`）与 `BARRIER` 封顶（[duels_maps.rs](../../crates/a05777mc-world/src/duels_maps.rs)）。 |

### 1.1 确定性地图重建（`build_maps`）

使用 [build_maps.rs](../../crates/a05777mc-world/src/bin/build_maps.rs) 可一键重建全部四层大厅、18 张起床世界与 36 份配置、4 张空岛地图以及 5 张决斗竞技场：

```bash
# 全量重建四层大厅、18 张起床地图与配置、4 张空岛地图、5 张决斗竞技场
cargo run --release -p a05777mc-world --bin build_maps

# 按需单独重建
cargo run --release -p a05777mc-world --bin build_maps -- --lobby-only
cargo run --release -p a05777mc-world --bin build_maps -- --sub-lobbies-only
cargo run --release -p a05777mc-world --bin build_maps -- --bedwars-lobby-only
cargo run --release -p a05777mc-world --bin build_maps -- --skywars-lobby-only
cargo run --release -p a05777mc-world --bin build_maps -- --skywars-maps-only
cargo run --release -p a05777mc-world --bin build_maps -- --duels-only
```

### 1.2 大厅跑酷路线

- **`bw_lobby` 东侧 11 阶螺旋跑酷**：从东主路起跳台 `(16..18, 64, 0..2)` 螺旋升至 `y = 75` 观景台（`BW_LOBBY_PARKOUR_PADS`），每阶严格 `Δy = +1`、水平跨距 `1.0..=2.0` 格且上方保留至少 4 格净空，并在顶层观景台正下方地面 `(14..16, 64, 3..5)` 嵌有 `2×2` 粘液块缓冲垫。
- **`bedwars_lobby` 东侧 10 阶浮空跳岛跑酷**：10 阶严格 `Δy = +1`、水平跨距 `1.0..=2.0` 格的浮空踏板，终点为 `y = 74` 黄金观景亭。
- **`skywars_lobby` 东翼 10 阶浮空跑酷**：10 阶严格 `Δy = +1`、水平跨距 `1.0..=2.0` 格的浮空踏板（`x = 22..=38`，`y = 64..=74`），沿东翼盘旋通往 `y = 74` 云冠观景台。

## 2. 四层大厅配置与互动 NPC

### 2.1 双语大厅配置

主大厅与三座专属游戏大厅统一由中文 [config/lobby.toml](../../config/lobby.toml) 和英文 [config/lobby.en.toml](../../config/lobby.en.toml) 管理，坐标与 NPC 动作完全一致。当 `language = "en"` 或传入 `--lang en` 且未自定义 `--lobby-config` 时，服务端自动加载 `config/lobby.en.toml`。字段说明见 [CONFIGURATION.md](./CONFIGURATION.md#21-configlobbytoml-与-configlobbyentoml)。

在仓库根目录启动 `a05777mc-server` 时，只要配置文件与 `maps/bw_lobby/` 就位，服务端会自动启用 `LobbyPlugin` 并以 `bw_lobby` 作为默认进服主大厅；起床战争对局结束后自动返回 `bedwars_lobby`，决斗对局结束后自动返回 `duels_lobby`，空岛战争对局结束后自动返回 `skywars_lobby`。可通过 `--no-lobby` 关闭内置大厅插件。

### 2.2 四层大厅全部 NPC（共 27 个）

**主大厅（`bw_lobby` — 3 个对称入口 NPC）**

| `id` | 默认展示名 | 坐标 `(x, y, z)` | `action` | 功能 |
| :--- | :--- | :--- | :--- | :--- |
| `goto_bedwars` | `§e§l起床战争大厅` | `(-5.5, 66.0, -12.5)` | `goto_bedwars` | 传送至起床战争专属大厅（`bedwars_lobby`）。 |
| `goto_duels` | `§c§l决斗竞技大厅` | `(6.5, 66.0, -12.5)` | `goto_duels` | 传送至决斗竞技专属大厅（`duels_lobby`）。 |
| `goto_skywars` | `§b§l空岛战争大厅` | `(0.5, 65.0, -5.5)` | `lobby_skywars` | 传送至空岛战争专属大厅（`skywars_lobby`）。 |

**起床战争专属大厅（`bedwars_lobby` — 8 个 NPC）**

| `id` | 默认展示名 | 坐标 `(x, y, z)` | `action` | 功能 |
| :--- | :--- | :--- | :--- | :--- |
| `bw_solo` | `§a§l起床战争 · 单人` | `(-10.5, 66.0, -7.5)` | `join_solo` | 加入 8 队单人模式，全息显示实时人数。 |
| `bw_doubles` | `§b§l起床战争 · 双人` | `(-6.5, 66.0, -9.5)` | `join_doubles` | 加入 8 队双人模式，全息显示实时人数。 |
| `bw_quads` | `§e§l起床战争 · 四人` | `(-2.5, 66.0, -10.5)` | `join_quads` | 加入 4 队四人模式，全息显示实时人数。 |
| `bw_quick_join` | `§6§l快速加入对局` | `(1.5, 66.0, -10.5)` | `quick_join` | 加入全模式人数最多的等待房，全息显示总游玩人数。 |
| `bw_stats` | `§d§l战绩与排行榜` | `(5.5, 66.0, -9.5)` | `stats` | 输出个人生涯起床战绩与全服 Top 5 胜场榜。 |
| `bw_shop` | `§c§l快捷购买与装饰` | `(9.5, 66.0, -7.5)` | `quick_buy` | 打开个人商店快捷购买配置界面。 |
| `bw_rush` | `§c§l极速起床` | `(0.5, 65.0, -3.5)` | `join_rush` | 加入极速起床模式，全息显示实时人数。 |
| `goto_main` | `§6§l返回主大厅` | `(8.5, 65.0, 7.5)` | `goto_main` | 返回主大厅（`bw_lobby`）。 |

**决斗竞技专属大厅（`duels_lobby` — 10 个 NPC）**

| `id` | 默认展示名 | 坐标 `(x, y, z)` | `action` | 功能 |
| :--- | :--- | :--- | :--- | :--- |
| `duels_classic` | `§e§l经典决斗 · Classic` | `(-12.5, 66.0, -6.5)` | `duels_classic` | 加入或取消 Classic `1v1` 队列。 |
| `duels_nodebuff` | `§d§l药水决斗 · NoDebuff` | `(-8.5, 66.0, -9.5)` | `duels_nodebuff` | 加入或取消 NoDebuff `1v1` 队列。 |
| `duels_builduhc` | `§6§l建筑极限 · BuildUHC` | `(-4.5, 66.0, -11.5)` | `duels_builduhc` | 加入或取消 BuildUHC `1v1` 队列。 |
| `duels_boxing` | `§c§l拳击决斗 · Boxing` | `(0.5, 66.0, -12.5)` | `duels_boxing` | 加入或取消 Boxing `1v1` 队列。 |
| `duels_bow` | `§a§l弓箭决斗 · Bow` | `(5.5, 66.0, -11.5)` | `duels_bow` | 加入或取消 Bow `1v1` 队列。 |
| `duels_op` | `§b§l神装决斗 · OP` | `(9.5, 66.0, -9.5)` | `duels_op` | 加入或取消 OP `1v1` 队列。 |
| `duels_combo` | `§5§l连击决斗 · Combo` | `(13.5, 66.0, -6.5)` | `duels_combo` | 加入或取消 Combo `1v1` 队列。 |
| `duels_kit_editor` | `§e§l装备布局编辑器` | `(-9.5, 65.0, 5.5)` | `duels_kit_editor` | 打开各模式决斗装备布局编辑器 GUI。 |
| `duels_replays` | `§b§l对局录像回放` | `(10.5, 65.0, 5.5)` | `duels_replays` | 打开对局回放浏览器 GUI。 |
| `goto_main` | `§6§l返回主大厅` | `(8.5, 65.0, 11.5)` | `goto_main` | 返回主大厅（`bw_lobby`）。 |

**空岛战争专属大厅（`skywars_lobby` — 6 个 NPC）**

| `id` | 默认展示名 | 坐标 `(x, y, z)` | `action` | 功能 |
| :--- | :--- | :--- | :--- | :--- |
| `sw_normal` | `§a§l空岛战争 · 普通单人` | `(-5.5, 66.0, -9.5)` | `skywars_normal` | 加入单人普通模式（`2–12` 人），全息显示实时人数。 |
| `sw_insane` | `§c§l空岛战争 · 疯狂单人` | `(6.5, 66.0, -9.5)` | `skywars_insane` | 加入单人疯狂模式（`2–12` 人），全息显示实时人数。 |
| `sw_kits` | `§e§l职业选择与配置` | `(-11.5, 66.0, -4.5)` | `skywars_kits` | 打开空岛战争职业选择 GUI（`window_id = 91`）。 |
| `sw_perks` | `§d§l天赋技能管理` | `(12.5, 66.0, -4.5)` | `skywars_perks` | 打开空岛战争天赋管理 GUI（`window_id = 92`）。 |
| `sw_replays` | `§b§l对局录像回放` | `(-11.5, 66.0, 4.5)` | `replays` | 打开对局回放浏览器 GUI。 |
| `goto_main` | `§6§l返回主大厅` | `(0.5, 65.0, 20.5)` | `lobby_main` | 返回主大厅（`bw_lobby`）。 |

`action` 另支持 `"bungee:<server>"` 前缀，点击后调用 `ctx.bungee.connect_player` 将玩家传送到指定代理子服。

### 2.3 全息、快捷栏、切换菜单与计分板

NPC 头顶 `y + 2.2` 的在线人数全息每秒检查一次，仅在文本变化时发包更新；开启 `look_at_players = true` 时，每 5 ticks 面向周围 10 格内最近的大厅玩家。

大厅切换器 GUI（`window_id = 41`）在槽位 `10`（主大厅）、`12`（起床战争大厅）、`14`（决斗竞技大厅）与 `16`（空岛战争大厅）列出全部四座大厅。四座大厅分别提供定制快捷栏与侧边栏计分板：
- **主大厅（`bw_lobby`）**：大厅切换器指南针（槽位 `36`，打开大厅切换 GUI `window_id = 41`）、好友界面（槽位 `37`）、组队界面（槽位 `38`）、对局回放（槽位 `40`）与玩家可见性染料开关（槽位 `44`，`500 ms` 防抖）。
- **起床战争大厅（`bedwars_lobby`）**：起床模式选择指南针（槽位 `36`，`window_id = 40`）、快速加入下界之星（槽位 `37`）、大厅切换器（槽位 `38`，`window_id = 41`）、个人战绩绿宝石（槽位 `40`）与可见性开关（槽位 `44`）。
- **决斗竞技大厅（`duels_lobby`）**：决斗模式选择钻石剑（槽位 `36`）、装备布局编辑器铁砧（槽位 `37`）、大厅切换器（槽位 `38`，`window_id = 41`）、对局回放（槽位 `40`）与可见性开关（槽位 `44`）。
- **空岛战争大厅（`skywars_lobby`）**：空岛模式选择羽毛（槽位 `36`，打开 `window_id = 90`）、空岛职业选择弓（槽位 `37`，打开 `window_id = 91`）、大厅切换器（槽位 `38`，`window_id = 41`）、对局回放（槽位 `40`）与可见性开关（槽位 `44`）。

四座大厅均默认禁止无 `a05777mc.lobby.build` 权限的方块修改并关闭 PvP，跌破 `void_y`（主/起床/决斗大厅为 `40.0`，空岛战争大厅为 `60.5`）立刻传回当前大厅出生点。加载 `a05777mc-social` 且开启 `party_auto_follow_lobby = true` 时，队长切换大厅会带动大厅内空闲队员自动跟随。

### 2.4 大厅指令

| 指令 | 别名 | 权限 | 说明 |
| :--- | :--- | :--- | :--- |
| `/lobby [main\|bw\|bedwars\|duels\|sw\|skywars]` | — | 无 | 退出当前对局/队列并前往目标大厅（无参数默认返回主大厅 `bw_lobby`）。 |
| `/hub [main\|bw\|bedwars\|duels\|sw\|skywars]` | — | 无 | 由 `a05777mc-lobby` 直接注册（优先级高于 `a05777mc-example-plugin`；`/l` 保留给 `a05777mc-auth` 的 `/login`）。 |
| `/bwlobby` | — | 无 | 直达起床战争专属大厅（`bedwars_lobby`）。 |
| `/duellobby` | — | 无 | 直达决斗竞技专属大厅（`duels_lobby`）。 |
| `/swlobby` | `skywarslobby` | 无 | 直达空岛战争专属大厅（`skywars_lobby`）。 |
| `/npc <list\|reload\|tp <id>>` | — | `a05777mc.lobby.admin` | 列出大厅 NPC、热重载大厅配置并重建 NPC，或传送至指定 NPC。 |
| `/setlobby [main\|bw\|bedwars\|duels\|sw\|skywars]` | — | `a05777mc.lobby.admin` | 将当前所在世界与坐标写回对应大厅的出生点配置（`config/lobby.toml` / `config/lobby.en.toml`）。 |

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

地图和 TOML 配置在调整坐标后容易出现出生点悬空、NPC 卡墙或床坐标偏移。[crates/a05777mc-world/tests/assets_integrity.rs](../../crates/a05777mc-world/tests/assets_integrity.rs) 通过共享世界缓存并行巡检四层大厅、全部 18 张起床世界（36 份配置）、4 张空岛地图及配置与扩展配置：

1. **可站立检查**：校验四座大厅（`bw_lobby`、`bedwars_lobby`、`duels_lobby`、`skywars_lobby`）的出生点与全部 27 个 NPC，以及 36 份起床房间配置的等待区、各队出生点、熔炉、商店/升级 NPC 和中立生成台，要求脚下实心、头顶两格空气。
2. **真床方块与空岛资产检查**：校验每队 `bed_foot` 与 `bed_head` 曼哈顿距离为 1、方块 ID 均为 `26` 且头尾标志位正确，并校验 4 张空岛战争地图全部 42 个索引宝箱、12 个玻璃笼出生点及中岛附魔台与铁砧。
3. **扩展配置检查**：校验 `bwaddons.toml` 引用的 Rush 房间与 `owner_announcer.toml` 存在且可正常解析。

单独运行巡检：

```bash
cargo test -p a05777mc-world --test assets_integrity
```
