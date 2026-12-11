# RustMC 原创起床战争地图与大厅资产清单（18 张原创主题世界 · 36 份模式配置）

本目录包含 `a05777MC` (`RustMC`) **100% 原创程序化构建（AGPL-3.0）** 的全部 **18 张多主题起床战争 1.8.9 `.mca` 竞技场世界**（覆盖 **Solo / Doubles / Trios / Quads / 4v4 / Rush** 全部 6 大模式，共 **36 份竞技场配置**）以及 **BedWars 主大厅（`bw_lobby`）**。

> **版权与合规声明**：活跃服务器目录 `maps/arenas/` 与 `config/bedwars/arenas/` 中 **零第三方 Hypixel 地图版权资产**；历史参考用 Hypixel 地图已全部移出活跃服并归档于本地 `.gitignore` 忽略目录 `maps/hypixel_archive/`。全部活跃世界均由 `crates/rustmc-world/src/original_maps/` 与 `crates/rustmc-world/src/map_builder.rs` 确定性生成并经过全自动 P0 几何/光照/对称/反换皮 3D IoU 门禁校验：
> ```bash
> cargo run --release -p rustmc-world --bin build_maps
> ```

## 主大厅世界 (`maps/bw_lobby/`)

- `maps/bw_lobby/` — **起床战争主大厅 (BedWars Main Hub)**：24 区块，22 种方块，包含 7 个双语互动 NPC 展台、排行榜荣誉厅与 11 阶东侧跑酷区（支持 `--lobby-only` 单独重建）。

## 全部 18 张原创主题起床战争世界总览 (`maps/arenas/`)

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
| 13 | 晶簇秘境 | Crystal Caverns | `crystal_caverns` | 4 队十字晶洞圣殿 | 44 | 24 | -15 / +24 | `crystal_caverns_trios.toml`, `crystal_caverns_quads.toml` |
| 14 | 琥珀堡垒 | Amber Bastion | `amber_bastion` | 4 队黑曜铸造 + 极速 | 40 | 27 | -13 / +24 | `amber_bastion_trios.toml`, `amber_bastion_quads.toml`, `rush_amber.toml` |

### C. 2 队 4v4 地图（4 张世界 → 4 份 4v4 + 1 份极速 = 5 份配置）

| # | 中文名称 | 英文名称 | 路径 (`maps/arenas/`) | 布局类型 | 区块数 | 方块种类 | 纵深 / 建筑高度 | 配置文件 (`config/bedwars/arenas/`) |
|---:|:---|:---|:---|:---|---:|---:|:---|:---|
| 15 | 双城对峙 | Twin Keeps | `twin_keeps` | 2 队 4v4 镜像对决 | 34 | 30 | -13 / +18 | `twin_keeps_4v4.toml` |
| 16 | 绿洲对决 | Oasis Duel | `oasis_duel` | 2 队 4v4 并肩 + 极速 | 32 | 26 | -12 / +19 | `oasis_duel_4v4.toml`, `rush_oasis_4v4.toml` |
| 17 | 冰川裂谷 | Glacier Rift | `glacier_rift` | 2 队 4v4 镜像对决 | 32 | 28 | -15 / +22 | `glacier_rift_4v4.toml` |
| 18 | 绯红圣殿 | Crimson Sanctum | `crimson_sanctum` | 2 队 4v4 镜像对决 | 32 | 22 | -14 / +22 | `crimson_sanctum_4v4.toml` |

## 几何与玩法质量保证

- **3D 雕塑地形与反换皮建筑多样性**：每座出生岛、钻石岛与中岛均具备 12–15 格分层有机岩底与 18–26 格独立主题建筑轮廓，同人数分组内严格通过 `BaseArch3D IoU ≤ 0.45`（实测 8T `0.308` / 4T `0.423` / 2T `0.211`）与 `DiaArch3D IoU ≤ 0.50`（实测 `0.345` / `0.144` / `0.214`）门禁。
- **精确对称与高流畅竞技节奏**：成对侧搭、4 队十字与 2 队 4v4 实现 **0.0 格误差**完全旋转/镜像对称，八角均衡图全队距离差严格 **≤ 0.4 格**；8 队钻石到中岛 `21–27` 格流畅联动，4v4 基地到钻石 `25.9–29.8` 格、到中岛 `30–31.4` 格。
- **零瑕疵安全与全图明亮光照**：零孤立 TileEntity、零浮空地基/水中立柱/浮空藤蔓/叠雪/非法花土/外溢水道/裸露岩浆；全图任意可站立表面最小光照 `≥ 8`（`0` 处全黑死角）；所有 4 张 Rush 地图均通过 `58/58` 3 层自动包床检测并预留 `2–3` 格前方出桥安全余量。
- **双语与多版本兼容**：全部 36 份 TOML 采用 `"中文名 (English Name)"` 双语命名，英文模式下零 CJK 字符，1.8.9 计分板单行长度均严格 `≤ 40` UTF-16 字符；支持 1.8.9–26.4 全协议代际（含真实箱子、末影箱、花盆、告示牌、头颅、旗帜方块实体与跨区块床）。
