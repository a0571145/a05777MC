# RustMC 起床战争地图与大厅资产来源清单（70+ 张官方实景地图）

本目录包含 RustMC 商业级起床战争服务器所需的 **全部 70 张 Hypixel 1.8.9 实景地图**、自定义太空主题 **Invasion（入侵行动）** 地图，以及 **BedWars 主大厅（bw_lobby）**。

## 上游开源仓库来源 (`maps/downloaded/`)

1. **Odsodium/Hypixel-Bedwars-Maps** — <https://github.com/Odsodium/Hypixel-Bedwars-Maps>
   - 完整克隆至 `maps/downloaded/hypixel-bedwars-maps/`（含 36 张单人/双人图、30 张 3v3/4v4v4v4 图、4 张 Dreams 4v4/夺旗图，共 **70 张** 1.8.9 `.mca` 世界）。
   - 由 `cargo run --release -p rustmc-world --bin import_hypixel_maps` 全自动几何与对称性分析、精准定位床/出生点/熔炉坑/屏障 NPC 摊位/钻石与绿宝石基座及原版高空等待大厅后输出至 `maps/arenas/<slug>/` 与 `config/bedwars/arenas/*.toml`。

2. **NetherGamesMC/assets** — <https://github.com/NetherGamesMC/assets> (CC BY 4.0)
   - 参考文件：`maps/downloaded/nethergames/LICENSE`、`maps/downloaded/nethergames/arenas.yml`。

## 已配置可游玩世界目录总览

- `maps/bw_lobby/` — **起床战争主大厅 (BedWars Main Hub)**：24 区块，22+ 种方块，包含 7 个中文互动 NPC 展台、排行榜大厅与跑酷区。
- `maps/arenas/invasion/` — **入侵行动 (Invasion)**：40 区块，19 种方块，4 队太空主题 4v4v4v4 地图。

## 全部 70 张 Hypixel 实景导入地图清单

| # | 中文名称 | 英文原名 | 上游路径 | 队伍数 | 区块数 | 方块种类 | 生成配置文件 |
|---:|:---|:---|:---|---:|---:|---:|:---|
| 1 | 空岛遗迹 | Acropolis | `solos and doubles/Acropolis` | 8 | 2703 | 44 | `acropolis.toml, acropolis_doubles.toml` |
| 2 | 空中表演 | Airshow | `solos and doubles/Airshow` | 8 | 625 | 28 | `airshow.toml, airshow_doubles.toml` |
| 3 | 亚马逊雨林 | Amazon | `solos and doubles/Amazon` | 8 | 747 | 27 | `amazon.toml, amazon_doubles.toml` |
| 4 | 阿波罗神殿 | Apollo | `solos and doubles/Apollo` | 8 | 4095 | 42 | `apollo.toml, apollo_doubles.toml` |
| 5 | 灰烬烈焰 | Ashfire | `solos and doubles/Ashfire` | 8 | 625 | 23 | `ashfire.toml, ashfire_doubles.toml` |
| 6 | 生化危机 | Bio-Hazard | `solos and doubles/Bio-Hazard` | 8 | 1763 | 33 | `bio_hazard.toml, bio_hazard_doubles.toml` |
| 7 | 飞流瀑布 | Cascade | `solos and doubles/Cascade` | 8 | 4032 | 30 | `cascade.toml, cascade_doubles.toml` |
| 8 | 悬崖峭壁 | Cliffside | `solos and doubles/Cliffside` | 8 | 4096 | 32 | `cliffside.toml, cliffside_doubles.toml` |
| 9 | 克罗戈姆 | Crogorm | `solos and doubles/Crogorm` | 8 | 625 | 28 | `crogorm.toml, crogorm_doubles.toml` |
| 10 | 幽暗地窖 | Crypt | `solos and doubles/Crypt` | 8 | 1763 | 41 | `crypt.toml, crypt_doubles.toml` |
| 11 | 幽夜之城 | Darkened | `solos and doubles/Darkened` | 8 | 4096 | 35 | `darkened.toml, darkened_doubles.toml` |
| 12 | 龙星群岛 | Dragonstar | `solos and doubles/Dragonstar` | 8 | 625 | 25 | `dragonstar.toml, dragonstar_doubles.toml` |
| 13 | 复活节彩篮 | Easter Basket | `solos and doubles/Easter Basket` | 8 | 625 | 34 | `easter_basket.toml, easter_basket_doubles.toml` |
| 14 | 寻蛋奇旅 | Egg Hunt | `solos and doubles/Egg Hunt` | 8 | 625 | 28 | `egg_hunt.toml, egg_hunt_doubles.toml` |
| 15 | 星际传送门 | GateWay | `solos and doubles/GateWay` | 8 | 4096 | 30 | `gateway.toml, gateway_doubles.toml` |
| 16 | 极地冰川 | Glacier | `solos and doubles/Glacier` | 8 | 625 | 27 | `glacier.toml, glacier_doubles.toml` |
| 17 | 林间空谷 | Hollow | `solos and doubles/Hollow` | 8 | 625 | 32 | `hollow.toml, hollow_doubles.toml` |
| 18 | 印加古迹 | Inca | `solos and doubles/Inca` | 8 | 4096 | 37 | `inca.toml, inca_doubles.toml` |
| 19 | 萤石圣殿 | LightStone | `solos and doubles/LightStone` | 8 | 4096 | 26 | `lightstone.toml, lightstone_doubles.toml` |
| 20 | 灯塔 | Lighthouse | `solos and doubles/Lighthouse` | 8 | 625 | 48 | `lighthouse.toml, lighthouse_doubles.toml` |
| 21 | 胡桃夹子 | NutCracker | `solos and doubles/NutCracker` | 8 | 1089 | 46 | `nutcracker.toml, nutcracker_doubles.toml` |
| 22 | 星轨空间 | Orbit | `solos and doubles/Orbit` | 8 | 3225 | 42 | `orbit.toml, orbit_doubles.toml` |
| 23 | 交响乐章 | Orchestra | `solos and doubles/Orchestra` | 8 | 625 | 34 | `orchestra.toml, orchestra_doubles.toml` |
| 24 | 危城遗墟 | Pernicious | `solos and doubles/Pernicious` | 8 | 625 | 29 | `pernicious.toml, pernicious_doubles.toml` |
| 25 | 天台高阁 | RoofTop | `solos and doubles/RoofTop` | 8 | 1340 | 62 | `rooftop.toml, rooftop_doubles.toml` |
| 26 | 盘根古树 | Rooted | `solos and doubles/Rooted` | 8 | 4096 | 48 | `rooted.toml, rooted_doubles.toml` |
| 27 | 惊魂赛道 | Screamway | `solos and doubles/Screamway` | 8 | 4096 | 42 | `screamway.toml, screamway_doubles.toml` |
| 28 | 围城堡垒 | Siege | `solos and doubles/Siege` | 8 | 2809 | 29 | `siege.toml, siege_doubles.toml` |
| 29 | 云端摩天 | Sky Rise | `solos and doubles/Sky Rise` | 8 | 2601 | 39 | `sky_rise.toml, sky_rise_doubles.toml` |
| 30 | 安宁庭院 | Solace | `solos and doubles/Solace` | 8 | 625 | 28 | `solace.toml, solace_doubles.toml` |
| 31 | 极速赛道 | Speedway | `solos and doubles/Speedway` | 8 | 625 | 37 | `speedway.toml, speedway_doubles.toml` |
| 32 | 蒸汽南瓜 | Steampumpkin | `solos and doubles/Steampumpkin` | 8 | 3123 | 46 | `steampumpkin.toml, steampumpkin_doubles.toml` |
| 33 | 斗牛广场 | Toro | `solos and doubles/Toro` | 8 | 4032 | 40 | `toro.toml, toro_doubles.toml` |
| 34 | 万圣惊魂 | Trick or Yeet | `solos and doubles/Trick or Yeet` | 8 | 2704 | 47 | `trick_or_yeet.toml, trick_or_yeet_doubles.toml` |
| 35 | 碧水瀑布 | Waterfall | `solos and doubles/Waterfall` | 8 | 625 | 31 | `waterfall.toml, waterfall_doubles.toml` |
| 36 | 扎祖尔城塞 | Zarzul | `solos and doubles/Zarzul` | 8 | 625 | 37 | `zarzul.toml, zarzul_doubles.toml` |
| 37 | 水族馆 | Aquarium | `4v4v4v4 and 3v3v3v3/Aquarium` | 4 | 1681 | 36 | `aquarium_trios.toml, aquarium_quads.toml` |
| 38 | 海滨彼岸 | Ashore | `4v4v4v4 and 3v3v3v3/Ashore` | 4 | 1763 | 42 | `ashore_trios.toml, ashore_quads.toml` |
| 39 | 巨菇秘境 | Boletum | `4v4v4v4 and 3v3v3v3/Boletum` | 4 | 1681 | 30 | `boletum_trios.toml, boletum_quads.toml` |
| 40 | 甲壳堡垒 | Carapace | `4v4v4v4 and 3v3v3v3/Carapace` | 4 | 1763 | 25 | `carapace_trios.toml, carapace_quads.toml` |
| 41 | 水晶反应堆 | Catalyst | `4v4v4v4 and 3v3v3v3/Catalyst` | 4 | 1722 | 34 | `catalyst_trios.toml, catalyst_quads.toml` |
| 42 | 女巫坩埚 | Cauldron | `4v4v4v4 and 3v3v3v3/Cauldron` | 4 | 4096 | 61 | `cauldron_trios.toml, cauldron_quads.toml` |
| 43 | 锁链浮岛 | Chained | `4v4v4v4 and 3v3v3v3/Chained` | 4 | 1681 | 27 | `chained_trios.toml, chained_quads.toml` |
| 44 | 梦境树林 | Dreamgrove | `4v4v4v4 and 3v3v3v3/Dreamgrove` | 4 | 1763 | 28 | `dreamgrove_trios.toml, dreamgrove_quads.toml` |
| 45 | 东方森林 | Eastwood | `4v4v4v4 and 3v3v3v3/Eastwood` | 4 | 1763 | 57 | `eastwood_trios.toml, eastwood_quads.toml` |
| 46 | 附魔幻境 | Enchanted | `4v4v4v4 and 3v3v3v3/Enchanted` | 4 | 4096 | 35 | `enchanted_trios.toml, enchanted_quads.toml` |
| 47 | 史前遗迹 | Extinction | `4v4v4v4 and 3v3v3v3/Extinction` | 4 | 4032 | 28 | `extinction_trios.toml, extinction_quads.toml` |
| 48 | 尖牙前哨 | Fang OutPost | `4v4v4v4 and 3v3v3v3/Fang OutPost` | 4 | 4096 | 44 | `fang_outpost_trios.toml, fang_outpost_quads.toml` |
| 49 | 杜恩要塞 | Fort Doon | `4v4v4v4 and 3v3v3v3/Fort Doon` | 4 | 1361 | 29 | `fort_doon_trios.toml, fort_doon_quads.toml` |
| 50 | 幽灵战船 | Graveship | `4v4v4v4 and 3v3v3v3/Graveship` | 4 | 3232 | 50 | `graveship_trios.toml, graveship_quads.toml` |
| 51 | 炼狱神庙 | Hell Temple | `4v4v4v4 and 3v3v3v3/Hell Temple` | 4 | 3017 | 27 | `hell_temple_trios.toml, hell_temple_quads.toml` |
| 52 | 维京决斗场 | Holmgang | `4v4v4v4 and 3v3v3v3/Holmgang` | 4 | 4096 | 36 | `holmgang_trios.toml, holmgang_quads.toml` |
| 53 | 天际地平线 | Horizon | `4v4v4v4 and 3v3v3v3/Horizon` | 4 | 2652 | 34 | `horizon_trios.toml, horizon_quads.toml` |
| 54 | 和风胜地 | Katsu | `4v4v4v4 and 3v3v3v3/Katsu` | 4 | 2652 | 42 | `katsu_trios.toml, katsu_quads.toml` |
| 55 | 罗马斗兽场 | Lectus | `4v4v4v4 and 3v3v3v3/Lectus` | 4 | 1763 | 32 | `lectus_trios.toml, lectus_quads.toml` |
| 56 | 98号行星 | Planet 98 | `4v4v4v4 and 3v3v3v3/Planet 98` | 4 | 4095 | 38 | `planet_98_trios.toml, planet_98_quads.toml` |
| 57 | 远古遗迹 | Relic | `4v4v4v4 and 3v3v3v3/Relic` | 4 | 4095 | 28 | `relic_trios.toml, relic_quads.toml` |
| 58 | 晨曦高塔 | Rise | `4v4v4v4 and 3v3v3v3/Rise` | 4 | 4096 | 26 | `rise_trios.toml, rise_quads.toml` |
| 59 | 黄金沙堡 | SandCastle | `4v4v4v4 and 3v3v3v3/SandCastle` | 4 | 2011 | 26 | `sandcastle_trios.toml, sandcastle_quads.toml` |
| 60 | 圣诞速攻 | Santa's Rush | `4v4v4v4 and 3v3v3v3/Santa_s Rush` | 4 | 4096 | 24 | `santas_rush_trios.toml, santas_rush_quads.toml` |
| 61 | 天空庆典 | Sky Festival | `4v4v4v4 and 3v3v3v3/Sky Festival` | 4 | 1681 | 41 | `sky_festival_trios.toml, sky_festival_quads.toml` |
| 62 | 磐石要塞 | Stonekeep | `4v4v4v4 and 3v3v3v3/Stonekeep` | 4 | 1763 | 29 | `stonekeep_trios.toml, stonekeep_quads.toml` |
| 63 | 古老神殿 | Temple | `4v4v4v4 and 3v3v3v3/Temple` | 4 | 1763 | 30 | `temple_trios.toml, temple_quads.toml` |
| 64 | 古树之南 | Treenan | `4v4v4v4 and 3v3v3v3/Treenan` | 4 | 1722 | 25 | `treenan_trios.toml, treenan_quads.toml` |
| 65 | 破链群岛 | Unchained | `4v4v4v4 and 3v3v3v3/Unchained` | 4 | 2703 | 44 | `unchained_trios.toml, unchained_quads.toml` |
| 66 | 末日废墟 | Unturned | `4v4v4v4 and 3v3v3v3/Unturned` | 4 | 4095 | 57 | `unturned_trios.toml, unturned_quads.toml` |
| 67 | 秘境谜窟 | Cryptic | `dreams/4 v 4 maps/Cryptic` | 2 | 1764 | 28 | `cryptic_4v4.toml` |
| 68 | 空中花园 | Gardens | `dreams/4 v 4 maps/Gardens` | 2 | 1763 | 36 | `gardens_4v4.toml` |
| 69 | 破败废墟 | Ruins | `dreams/4 v 4 maps/Ruins` | 2 | 1722 | 28 | `ruins_4v4.toml` |
| 70 | 野餐绿洲 | Picnic | `dreams/4v4 Capture/Picnic` | 2 | 1722 | 27 | `picnic_4v4.toml` |
