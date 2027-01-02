# a05777MC 原创地图与大厅清单（4 座大厅 + 18 张起床世界 + 4 张空岛地图 + 5 张决斗竞技场）

本目录包含 `a05777MC` 程序生成的全部 4 座大厅世界（`bw_lobby`、`bedwars_lobby`、`duels_lobby`、`skywars_lobby`）、18 张起床战争 1.8.9 `.mca` 竞技场世界（覆盖 Solo / Doubles / Trios / Quads / 4v4 / Rush 共 6 种模式、36 份竞技场配置）、4 张 12 浮岛单人空岛战争地图（`maps/skywars/`）以及 5 张 `48×48` 决斗竞技场（`maps/duels/`），统一以 `AGPL-3.0-only` 开源。

> **地图来源与版权说明**：活跃目录 `maps/arenas/`、`maps/skywars/`、`maps/duels/` 与 `config/` 不包含任何第三方 Hypixel 地图资产；历史参考地图已移出活跃服并保存在本地 `.gitignore` 忽略目录 `maps/hypixel_archive/`。所有活跃世界均由 `crates/a05777mc-world/src/original_maps/`、`lobby_builder.rs`、`bedwars_lobby_builder.rs`、`duels_lobby_builder.rs`、`skywars_lobby_builder.rs`、`skywars_maps.rs`、`duels_maps.rs` 与 `map_builder.rs` 确定性生成，生成后会自动执行几何、光照、对称性与 3D IoU 相似度检查：
> ```bash
> cargo run --release -p a05777mc-world --bin build_maps
> ```

## 四层大厅世界 (`maps/bw_lobby/`, `maps/bedwars_lobby/`, `maps/duels_lobby/`, `maps/skywars_lobby/`)

- `maps/bw_lobby/` — **主大厅 (`bw_lobby`)**：52 区块，63 种方块（128,893 个非空气方块，高度范围 `y = 18..124`，总高差 106 格，含 2,472 块楼梯/台阶），由 `crates/a05777mc-world/src/lobby_builder.rs` 程序生成（支持 `--lobby-only` 单独重建）。布局包括中央广场与 3 个对称入口 NPC（前往起床战争大厅、决斗竞技大厅与空岛战争大厅）、拱廊与喷泉庭院、北侧大厅主建筑与双钟楼/床剑雕像、西侧观星台与双桅浮空帆船、东侧双层瀑布与 11 阶螺旋跑酷路线、南侧门楼/集市喷泉广场/拱桥水池与观景台，以及 4 座外围浮岛（含 2 座可通行拱桥）。
- `maps/bedwars_lobby/` — **起床战争专属大厅 (`bedwars_lobby`)**：`<= 52` 区块（`|x|, |z| <= 56`），由 `crates/a05777mc-world/src/bedwars_lobby_builder.rs` 程序生成（支持 `--bedwars-lobby-only` 或 `--sub-lobbies-only` 重建）。浮空群岛城堡主题，包含南侧登岛码头（出生点 `0.5, 65.0, 12.5`）、8 个起床战争与返程 NPC 展台、北侧双浮空巨床圣坛与三色信标、4 座浮空资源生成岛（钻石/绿宝石/铁/金）、西侧快捷购买军械亭，以及东侧 10 阶浮空跳岛跑酷（终点 `y = 74` 黄金观景亭）。
- `maps/duels_lobby/` — **决斗竞技专属大厅 (`duels_lobby`)**：`<= 52` 区块（`|x|, |z| <= 56`），由 `crates/a05777mc-world/src/duels_lobby_builder.rs` 程序生成（支持 `--sub-lobbies-only` 重建）。罗马斗兽场与训练圣殿主题，包含下沉式切磋演武台、10 个 NPC 展台（7 大决斗模式 + 装备布局编辑器 + 对局录像回放 + 返回主大厅）、北侧三拱凯旋门与双剑金盾徽章、西侧锻造军械馆、东侧战纪穹顶大厅与南侧门楼。
- `maps/skywars_lobby/` — **空岛战争专属大厅 (`skywars_lobby`)**：34 区块，由 `crates/a05777mc-world/src/skywars_lobby_builder.rs` 程序生成（支持 `--skywars-lobby-only` 或 `--sub-lobbies-only` 重建）。云端浮空群岛（Cloudtop Sky Archipelago）主题，出生点 `0.5, 65.0, 12.5`、`void_y = 60.5`，包含 6 个 NPC 展台（普通单人、疯狂单人、职业选择、天赋技能管理、对局录像回放、返回主大厅）、4 座环绕微浮岛主题景观、东翼 10 阶浮空跑酷（终点 `y = 74` 云冠观景台与第二座金信标）、发光云团与南侧归程拱门。

## 18 张起床战争地图总览 (`maps/arenas/`)

### A. 8 队地图（8 张世界 → 16 份单/双人 + 2 份极速 = 18 份配置）

| # | 中文名称 | 英文名称 | 路径 (`maps/arenas/`) | 布局类型 | 区块数 | 方块种类 | 纵深 / 建筑高度 | 配置文件 (`config/bedwars/arenas/`) |
|---:|:---|:---|:---|:---|---:|---:|:---|:---|
| 1 | 耀日尖塔 | Sunspire | `sunspire` | 8 队成对侧搭 + 极速 | 60 | 28 | -13 / +22 | `sunspire.toml`, `sunspire_doubles.toml`, `rush_sunspire.toml` |
| 2 | 翠竹亭台 | Jade Pagoda | `jade_pagoda` | 8 队八角均衡 | 52 | 29 | -14 / +24 | `jade_pagoda.toml`, `jade_pagoda_doubles.toml` |
| 3 | 霜雪峡湾 | Frostfjord | `frostfjord` | 8 队成对侧搭 | 60 | 29 | -14 / +22 | `frostfjord.toml`, `frostfjord_doubles.toml` |
| 4 | 发条工坊 | Clockwork Foundry | `clockwork_foundry` | 8 队紧凑速攻 + 极速 | 60 | 27 | -12 / +21 | `clockwork_foundry.toml`, `clockwork_foundry_doubles.toml`, `rush_clockwork.toml` |
| 5 | 珊瑚环礁 | Coral Atoll | `coral_atoll` | 8 队八角半中环 | 52 | 27 | -13 / +19 | `coral_atoll.toml`, `coral_atoll_doubles.toml` |
| 6 | 落樱神社 | Sakura Shrine | `sakura_shrine` | 8 队成对侧搭 | 60 | 31 | -13 / +21 | `sakura_shrine.toml`, `sakura_shrine_doubles.toml` |
| 7 | 余烬火山口 | Ember Caldera | `ember_caldera` | 8 队垂直火山口 | 60 | 26 | -14 / +22 | `ember_caldera.toml`, `ember_caldera_doubles.toml` |
| 8 | 风车山谷 | Windmill Vale | `windmill_vale` | 8 队八角均衡 | 52 | 31 | -13 / +22 | `windmill_vale.toml`, `windmill_vale_doubles.toml` |

### B. 4 队地图（6 张世界 → 12 份三/四人 + 1 份极速 = 13 份配置）

| # | 中文名称 | 英文名称 | 路径 (`maps/arenas/`) | 布局类型 | 区块数 | 方块种类 | 纵深 / 建筑高度 | 配置文件 (`config/bedwars/arenas/`) |
|---:|:---|:---|:---|:---|---:|---:|:---|:---|
| 9 | 星际前哨 | Invasion | `invasion` | 4 队十字轨道站 | 41 | 25 | -14 / +26 | `invasion_trios.toml`, `invasion.toml` |
| 10 | 云端要塞 | Sky Citadel | `sky_citadel` | 4 队十字浮空城 | 41 | 22 | -13 / +24 | `sky_citadel_trios.toml`, `sky_citadel_quads.toml` |
| 11 | 翡翠遗迹 | Emerald Ruins | `emerald_ruins` | 4 队十字神庙 | 41 | 29 | -14 / +21 | `emerald_ruins_trios.toml`, `emerald_ruins_quads.toml` |
| 12 | 水城钟楼 | Venetian Canals | `venetian_canals` | 4 队十字运河广场 | 41 | 27 | -13 / +25 | `venetian_canals_trios.toml`, `venetian_canals_quads.toml` |
| 13 | 晶簇秘境 | Crystal Caverns | `crystal_caverns` | 4 队十字晶洞 | 44 | 24 | -15 / +24 | `crystal_caverns_trios.toml`, `crystal_caverns_quads.toml` |
| 14 | 琥珀堡垒 | Amber Bastion | `amber_bastion` | 4 队黑曜石主题 + 极速 | 40 | 27 | -13 / +24 | `amber_bastion_trios.toml`, `amber_bastion_quads.toml`, `rush_amber.toml` |

### C. 2 队 4v4 地图（4 张世界 → 4 份 4v4 + 1 份极速 = 5 份配置）

| # | 中文名称 | 英文名称 | 路径 (`maps/arenas/`) | 布局类型 | 区块数 | 方块种类 | 纵深 / 建筑高度 | 配置文件 (`config/bedwars/arenas/`) |
|---:|:---|:---|:---|:---|---:|---:|:---|:---|
| 15 | 双城对峙 | Twin Keeps | `twin_keeps` | 2 队 4v4 镜像对决 | 34 | 30 | -13 / +18 | `twin_keeps_4v4.toml` |
| 16 | 绿洲对决 | Oasis Duel | `oasis_duel` | 2 队 4v4 并肩 + 极速 | 32 | 26 | -12 / +19 | `oasis_duel_4v4.toml`, `rush_oasis_4v4.toml` |
| 17 | 冰川裂谷 | Glacier Rift | `glacier_rift` | 2 队 4v4 镜像对决 | 32 | 28 | -15 / +22 | `glacier_rift_4v4.toml` |
| 18 | 绯红圣殿 | Crimson Sanctum | `crimson_sanctum` | 2 队 4v4 镜像对决 | 32 | 22 | -14 / +22 | `crimson_sanctum_4v4.toml` |

## 4 张原创单人空岛战争地图 (`maps/skywars/`)

由 `crates/a05777mc-world/src/skywars_maps.rs` 确定性生成（支持 `build_maps --skywars-maps-only` 单独重建），每张地图占 **32 区块**，包含 12 座半径 `36` 格对称出生浮岛（等待玻璃笼高度 `y = 76.0`，平台顶面 `y = 65`）、4 座对角半中岛跳板与 1 座含附魔台（`116`）与铁砧（`145`）的中央主岛，总计 **42 个宝箱**（36 个出生岛宝箱，每岛 3 个 + 6 个中岛宝箱），可建范围 `[-68..=68], y = 32..=112`，`void_y = 32.0`：

| # | 中文名称 | 英文名称 | 路径 (`maps/skywars/`) | 区块数 | 宝箱数（岛 / 中岛） | 配置入口 |
|---:|:---|:---|:---|---:|:---|:---|
| 1 | 浮空圣域 | Aether Spire | `aether` | 32 | 42（36 / 6） | `config/skywars.toml` / `config/skywars.en.toml` |
| 2 | 霜峰裂谷 | Frostpeak | `frostpeak` | 32 | 42（36 / 6） | `config/skywars.toml` / `config/skywars.en.toml` |
| 3 | 樱岚浮岛 | Sakura Isles | `sakura` | 32 | 42（36 / 6） | `config/skywars.toml` / `config/skywars.en.toml` |
| 4 | 赤沙天洲 | Sky Oasis | `oasis` | 32 | 42（36 / 6） | `config/skywars.toml` / `config/skywars.en.toml` |

## 5 张原创决斗竞技场 (`maps/duels/`)

由 `crates/a05777mc-world/src/duels_maps.rs` 确定性生成（支持 `build_maps --duels-only` 单独重建），每张地图为 `48×48` 平面 PvP 场地，紧凑落在 `4×4 = 16` 区块内，带 20 格垂直战斗空间（`y = 65..=84`）、四周墙体与屏障封顶（`y = 85`）：

| # | 中文名称 | 英文名称 | 路径 (`maps/duels/`) | 配置入口 |
|---:|:---|:---|:---|:---|
| 1 | 角斗场 | Colosseum | `colosseum` | `config/duels.toml` / `config/duels.en.toml` |
| 2 | 石砌庭院 | Courtyard | `courtyard` | `config/duels.toml` / `config/duels.en.toml` |
| 3 | 沙石神殿 | Temple | `temple` | `config/duels.toml` / `config/duels.en.toml` |
| 4 | 沙漠绿洲 | Oasis | `oasis` | `config/duels.toml` / `config/duels.en.toml` |
| 5 | 冰川遗迹 | Glacier | `glacier` | `config/duels.toml` / `config/duels.en.toml` |

## 地图生成检查项

- **地形与建筑差异检查**：每座出生岛、钻石岛与中岛都有 12–15 格分层岛底和 18–26 格独立建筑轮廓；同人数分组内通过 `BaseArch3D IoU ≤ 0.45`（实测 8 队 `0.308` / 4 队 `0.423` / 2 队 `0.211`）和 `DiaArch3D IoU ≤ 0.50`（实测 `0.345` / `0.144` / `0.214`）检查，避免地图之间仅做换皮。
- **对称性与岛屿间距**：成对侧搭、4 队十字和 2 队 4v4 实现 **0.0 格误差**的旋转/镜像对称，八角均衡图各队距离差 **≤ 0.4 格**；8 队钻石岛到中岛距离为 `21–27` 格，4v4 基地到钻石岛 `25.9–29.8` 格、到中岛 `30–31.4` 格。
- **方块完整性与光照检查**：校验阶段会排除孤立 TileEntity、浮空地基、水中立柱、浮空藤蔓、异常叠雪、非法花土、外溢水道与裸露岩浆；全图可站立表面的最低光照 `≥ 8`（无全黑死角）；4 张 Rush 地图均通过 `58/58` 三层自动包床检查，并在出桥方向预留 `2–3` 格空间。
- **双语与多版本兼容**：全部 36 份 TOML 采用 `"中文名 (English Name)"` 双语命名，英文模式下不含 CJK 字符，1.8.9 计分板单行长度 `≤ 40` UTF-16 字符；支持 1.8.9–26.4 全部协议版本（含箱子、末影箱、花盆、告示牌、头颅、旗帜方块实体与跨区块床）。
