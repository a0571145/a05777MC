# RustMC 起床战争引擎（`rustmc-bedwars`）完全指南

> 对应实现：[crates/rustmc-bedwars/](../crates/rustmc-bedwars/) ｜ 特色玩法扩展：[SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md) ｜ 扩展开发接口：[BEDWARS_API.md](./BEDWARS_API.md) ｜ 大厅与地图管理：[LOBBY_AND_MAPS.md](./LOBBY_AND_MAPS.md) ｜ 全局配置：[CONFIGURATION.md](./CONFIGURATION.md)

`rustmc-bedwars` 是 RustMC 内置的多竞技场起床战争（Hypixel / BedWars1058 风格）引擎，插件 ID 为 `"rustmc-bedwars"`，支持同时以 `rlib` 静态链接或 `cdylib` 动态库加载。它通过 [ServerHandle](../crates/rustmc-plugin/src/server_api.rs) 的多世界隔离和虚拟实体能力，在单个服务端进程里并行托管多张地图和多局比赛。

---

## 1. 启动流程与房间生命周期

### 1.1 插件初始化与并发设计

`BedwarsPlugin::on_enable` 启动时依次完成以下几件事：

1. **加载全局配置**：读取 `config/bedwars/bedwars.toml`（示例见 [config/bedwars/bedwars.toml](../config/bedwars/bedwars.toml)），缺失时回退为 `BedwarsGlobalConfig::default()`。
2. **打开战绩存储**：初始化 `FileStatsStorage`。若 `global.stats_file` 是绝对路径则直接使用，相对路径会拼接在插件数据目录 `ctx.data_dir` 下（例如 `stats_file = "data/bedwars_stats.json"` 实际保存在 `<plugins_data_dir>/rustmc-bedwars/data/bedwars_stats.json`）。
3. **扫描 139 份竞技场配置**：`BedwarsManager` 扫描 `global.arenas_dir`（默认 `config/bedwars/arenas`）下全部 **139 份** `*.toml` 房间配置（136 份 Hypixel 标准配置、1 份 `invasion.toml` 与 2 份极速起床配置）。启动期只解析轻量 TOML 并构建 `snapshot_cache`，**不会**急加载硬盘上的 71 个 `.mca` 世界。
   - 这里有一个容易踩坑的并发细节：`ServerHandle::transfer_player_world` 会同步触发 `PlayerWorldChangeEvent`，而 `LobbyPlugin` 等监听方又会在回调里反查 `BedwarsApi::total_playing`。为了彻底杜绝锁重入死锁，`BedwarsManager` 给每个竞技场分配独立的 `Arc<Mutex<ArenaRuntime>>`，对外查询走只读叶缓存（`snapshot_cache`、`player_index`、`reconnect_index`），所有可能触发外部回调的副作用都放进 `DeferredEffect`，等竞技场锁全部释放后再执行。
4. **注册扩展服务**：调用 `ctx.services.register_scoped` 向跨 `cdylib` 的 `ServiceRegistry` 注册 `Arc<dyn BedwarsApi>`，供 `rustmc-bwaddons`、`rustmc-killtitle`、`rustmc-lobby` 或第三方 Addon 挂接。
5. **注册指令、事件与 20 Hz Tick**：注册 `/bw`（别名 `/bedwars`）和 16 个事件监听器（覆盖退出、移动、破坏、放置、实体交互、物品右键、物品消耗、丢弃、拾取 `Normal`+`Monitor`、背包点击、关闭背包、受伤、死亡、重生、聊天），并启动每 Tick 运行一次的 `BedwarsManager::tick()`。
   - **空闲房间跳过（`is_idle` 优化）**：同时挂载上百份房间配置时，如果每 Tick 都把所有空闲房间完整跑一遍会白耗 CPU。`BedwarsManager::tick()` 会先检查 `ArenaRuntime::is_idle()`，只要房间处于 `Waiting` 或 `Disabled` 且没有玩家、观战者、重连保留或活跃 TNT/桥蛋，就只调用 `bump_idle_tick()` 跳过完整模拟与快照克隆。

### 1.2 竞技场状态机（`ArenaState`）

每个房间由独立的 `ArenaRuntime` 驱动，状态流转如下：

```mermaid
stateDiagram-v2
    [*] --> Waiting: "enabled = true"
    [*] --> Disabled: "enabled = false"
    Waiting --> Starting: "players >= min_players"
    Starting --> Waiting: "players < min_players (玩家退出)"
    Starting --> Playing: "倒计时归零 / /bw forcestart"
    Playing --> Ending: "剩余 <= 1 支队伍 / game_over_secs / forcestop"
    Ending --> Restarting: "5 秒胜利展示结束"
    Restarting --> Waiting: "O(changes) 回滚完成且 enabled = true"
    Restarting --> Disabled: "回滚完成且 enabled = false"
    Waiting --> Disabled: "/bw admin disable"
    Disabled --> Waiting: "/bw admin enable"
```

- **按需惰性加载世界（`ArenaRuntime::ensure_world_ready`）**：只有当第一位玩家或观战者进入（或管理员执行 `/bw forcestart`）时，引擎才会根据 `config_root` 解析 `world_dir`；若 `server.world_names()` 中尚未加载该世界，便以 `"empty"` 生成器调用 `ServerHandle::load_world(&world_name, &resolved_dir, "empty")` 读取 `.mca` 区块。加载完成后立即快照各队床铺的原始方块状态（`bed_foot_orig`、`bed_head_orig`），在各基地刷出 `§e§l物品商店` 与 `§b§l团队升级` NPC，并在钻石/绿宝石基座上方 `y + 2.2` 处生成中文双行倒计时全息牌。
- **对战模式（`BedwarsMode`）**：内置 `Solo`（单人，8×1）、`Doubles`（双人，8×2）、`Trios`（三人，4×3）、`Quads`（四人，4×4），并通过 `Custom(String)` 支持 `"4v4"`（4v4 对决，2×4）与 `"rush"`（极速起床，详见 [SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md)）。`from_str_name` 同时接受英文（`solo`/`doubles`/`trios`/`quads`/`4v4`/`rush`）与中文（`单人`/`双人`/`三人`/`四人`/`4v4 对决`/`极速`/`极速起床`）。
- **动态加速倒计时（`join_player`）**：人数达到 `min_players` 时进入 `Starting`，默认倒计时 `countdown_seconds`（20 秒）；当人数达到 `(max_players * 3 / 4).max(min_players)` 时自动压缩为 `fast_countdown_seconds`（5 秒）。
- **组队优先分队（`assign_teams_party_aware`）**：如果外部插件通过 `BedwarsApi::set_party_hook` 接入了组队系统，开局会把同队玩家打包，按组大小从大到小放进当前人数最少且装得下的队伍，避免开黑好友被拆散。开局没有分配到玩家的空队会自动撤掉床铺（同时记入回滚追踪器）并直接标为淘汰（`eliminated = true`）。

---

## 2. 对局阶段与资源生成器

### 2.1 阶段推进（`PhaseScheduleConfig` / `GamePhase`）

`BedwarsManager::tick()` 每 20 ticks（1 秒）驱动一次 `ArenaRuntime::tick_1s`。在 `Playing` 状态下，依据开局经过的秒数 `match_elapsed_secs` 推进 7 个阶段节点：

| 阶段 (`GamePhase`) | 默认触发时间 (`bedwars.toml`) | 效果与事件 |
| :--- | :--- | :--- |
| `Initial` | `0s` | 钻石 Tier I（`30s`）、绿宝石 Tier I（`65s`） |
| `DiamondII` | `360s`（6 分钟） | 全图钻石生成器升至 Tier II（`30s -> 23s`），触发 `BedwarsGeneratorUpgradeEvent` |
| `EmeraldII` | `720s`（12 分钟） | 全图绿宝石生成器升至 Tier II（`65s -> 50s`），触发 `BedwarsGeneratorUpgradeEvent` |
| `DiamondIII` | `1080s`（18 分钟） | 全图钻石生成器升至 Tier III（`23s -> 12s`） |
| `EmeraldIII` | `1440s`（24 分钟） | 全图绿宝石生成器升至 Tier III（`50s -> 35s`） |
| `BedDestruction` | `1800s`（30 分钟） | 场上所有存活床铺自动清除为 `BlockState::AIR`（记入回滚器），全竞技场广播警告 |
| `SuddenDeath` | `2160s`（36 分钟；结构体默认 `2100s`） | 为每支未淘汰队伍在观战出生点生成 **1 只** 末影龙（Entity Type ID `63`）；已买 `Dragon Buff` 的队伍生成 **2 只** |
| `GameEnd` | `2520s`（42 分钟；结构体默认 `2400s`） | 单局最长时间上限（也是 `next_phase_remaining_secs` 的参考基准） |

> 所有时间点均可在 [config/bedwars/bedwars.toml](../config/bedwars/bedwars.toml) 的 `[phase_schedule]` 下按需调整。

### 2.2 队伍熔炉（`Forge`）与共享拾取

每个基地的熔炉（`TeamConfig::forge`）受 `Iron Forge` 团队升级等级（`0..=4`）控制：

| `iron_forge` 等级 | 铁锭 (`265`) 周期与数量 | 金锭 (`266`) 周期与数量 | 绿宝石 (`388`) 周期与数量 |
| :--- | :--- | :--- | :--- |
| `0`（默认） | 每 `1s` 产出 `1` 个 | 每 `5s` 产出 `1` 个 | 无 |
| `1`（Iron Forge） | 每 `1s` 产出 `2` 个 | 每 `4s` 产出 `1` 个 | 无 |
| `2`（Golden Forge） | 每 `1s` 产出 `2` 个 | 每 `3s` 产出 `1` 个 | 无 |
| `3`（Emerald Forge） | 每 `1s` 产出 `3` 个 | 每 `2s` 产出 `1` 个 | 每 `15s` 产出 `1` 个 |
| `4`（Molten Forge） | 每 `1s` 产出 `3` 个 | 每 `2s` 产出 `1` 个 | 每 `10s` 产出 `1` 个 |

- **熔炉共享（Forge Split）**：多名本队存活玩家同时站在熔炉 `2.5` 格以内（`distance_squared <= 6.25`）时，引擎不会只塞给其中一人，而是通过 `ServerHandle::give_item` 给范围内的每位队友各发一份；如果熔炉周围没人，则用 `spawn_dropped_item` 掉在熔炉点上。
- **事件钩子**：每次熔炉和中立资源点产生物品前，都会先触发 `BedwarsGeneratorSpawnEvent`（可取消或改写产出）。

### 2.3 中立钻石与绿宝石生成器

- **钻石生成器（`GeneratorType::Diamond`）**：初始倒计时 `30s`，Tier I / II / III 周期分别为 **`30s` / `23s` / `12s`**。
- **绿宝石生成器（`GeneratorType::Emerald`）**：初始倒计时 `65s`，Tier I / II / III 周期分别为 **`65s` / `50s` / `35s`**。
- **实时全息倒计时**：基座上方 `y + 2.2` 处每秒刷新双行中文悬浮字，如 `§b§l钻石 §eII 级`（或 `§2§l绿宝石 §eI 级`）和 `§e将在 §c14 §e秒后生成`。

---

## 3. 8 分类物品商店与快捷购买（`shop.rs`）

右键点击基地的 `§e§l物品商店` NPC 或执行 `/bw shop` 会打开 54 格中文箱子菜单（标题 `物品商店 - <分类名称>`，`SHOP_WINDOW_ID = 1`）：

- **第 0 行（Slot `0..=8`）**：分类标签栏，Slot `0..=7` 为 8 个内置分类，外部扩展分类默认从 Slot `8` 起顺延。
- **第 1 行（Slot `9..=17`）**：灰色玻璃板分隔栏（`item_id = 160`, `damage = 7`）。
- **第 2~5 行（Slot `18..=53`）**：当前分类的商品格。

### 3.1 内置商品完整清单

| 分类 ID (`slot`) | 商品 ID | 名称 | MC Item ID (:Meta) × 数量 | 价格 | 备注 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`quick_buy`** (`0`) | — | Quick Buy | 映射玩家自选或默认 14 槽 | — | 使用 Slot `19..=25, 28..=34` |
| **`blocks`** (`1`) | `wool` | Wool | `35:<team>` × 16 | 4 Iron | 自动染为队伍羊毛颜色 |
| | `terracotta` | Hardened Clay | `159:<team>` × 16 | 12 Iron | 自动染为队伍粘土颜色 |
| | `blast_glass` | Blast-Proof Glass | `95:<team>` × 4 | 12 Iron | **防爆**（抵抗 Fireball 与 TNT） |
| | `end_stone` | End Stone | `121` × 12 | 24 Iron | 高硬度防御方块 |
| | `ladder` | Ladder | `65` × 8 | 4 Iron | — |
| | `wooden_oak_planks` | Oak Wood Planks | `5` × 16 | 4 Gold | — |
| | `obsidian` | Obsidian | `49` × 4 | 4 Emerald | **防爆**方块 |
| **`melee`** (`2`) | `stone_sword` | Stone Sword | `272` × 1 | 10 Iron | 自动替换初始木剑 (`268`) |
| | `iron_sword` | Iron Sword | `267` × 1 | 7 Gold | 自动替换初始木剑 |
| | `diamond_sword` | Diamond Sword | `276` × 1 | 4 Emerald | 自动替换初始木剑 |
| | `kb_stick` | Knockback Stick | `280` × 1 | 5 Gold | 击退棒 |
| **`armor`** (`3`) | `chainmail_armor` | Permanent Chainmail Armor | `305` × 1 | 40 Iron | **永久**装备护腿+靴子 |
| | `iron_armor` | Permanent Iron Armor | `309` × 1 | 12 Gold | **永久**升级（阻止低阶重复购买） |
| | `diamond_armor` | Permanent Diamond Armor | `313` × 1 | 6 Emerald | **永久**最高护甲 |
| **`tools`** (`4`) | `shears` | Permanent Shears | `359` × 1 | 20 Iron | **永久**剪刀（死亡不掉落） |
| | `pickaxe_upgrade` | Tiered Pickaxe (1~4 阶) | `270`→`257`→`285`→`278` | 10I / 10I / 3G / 6G | 逐级购买，普通死亡降 1 阶（最低保留木镐） |
| | `axe_upgrade` | Tiered Axe (1~4 阶) | `271`→`258`→`286`→`279` | 10I / 10I / 3G / 6G | 逐级购买，普通死亡降 1 阶（最低保留木斧） |
| **`ranged`** (`5`) | `arrow` | Arrows | `262` × 6 | 2 Gold | — |
| | `bow` | Bow | `261` × 1 | 12 Gold | — |
| | `bow_power` | Bow (Power I) | `261` × 1 | 24 Gold | — |
| | `bow_punch` | Bow (Power I, Punch I) | `261` × 1 | 6 Emerald | — |
| **`potions`** (`6`) | `speed_potion` | Speed II Potion (45s) | `373:8226` × 1 | 1 Emerald | — |
| | `jump_potion` | Jump Boost V Potion (45s) | `373:8203` × 1 | 1 Emerald | — |
| | `invisibility_potion` | Invisibility Potion (30s) | `373:8238` × 1 | 2 Emerald | 饮用后隐藏盔甲与模型 |
| **`utility`** (`7`) | `golden_apple` | Golden Apple | `322` × 1 | 3 Gold | — |
| | `bedbug` | Bedbug | `332` × 1 | 30 Iron | 召唤己方蠹虫 |
| | `dream_defender` | Dream Defender | `383:99` × 1 | 120 Iron | 召唤己方铁傀儡 |
| | `fireball` | Fireball | `385` × 1 | 40 Iron | 发射烈焰弹 |
| | `tnt` | TNT | `46` × 1 | 4 Gold | 放置即点燃 |
| | `ender_pearl` | Ender Pearl | `368` × 1 | 4 Emerald | — |
| | `water_bucket` | Water Bucket | `326` × 1 | 3 Gold | — |
| | `bridge_egg` | Bridge Egg | `344` × 1 | 1 Emerald | 飞行自动铺设羊毛桥 |
| | `magic_milk` | Magic Milk | `335` × 1 | 4 Gold | 30 秒陷阱免疫 |
| | `sponge` | Sponge | `19` × 4 | 3 Gold | 吸收周围水流 |
| | `popup_tower` | Compact Pop-up Tower | `54` × 1 | 24 Iron | 一键生成 5×5×4 防御塔 |

### 3.2 Quick Buy 默认布局与编辑

新玩家的 `quick_buy` 槽位（`19..=25` 与 `28..=34`）默认预填 14 项高频商品：`wool (19)`、`stone_sword (20)`、`chainmail_armor (21)`、`bow (22)`、`speed_potion (23)`、`tnt (24)`、`wooden_oak_planks (25)`、`shears (28)`、`pickaxe_upgrade (29)`、`axe_upgrade (30)`、`golden_apple (31)`、`fireball (32)`、`ender_pearl (33)`、`bridge_egg (34)`。

在游戏内外都可以输入 `/bw quickbuy` 打开 **快捷购买配置**（`QUICK_BUY_EDITOR_WINDOW_ID = 3`），改动会直接写入 `BedwarsPlayerStats.quick_buy` 并落盘保存。

---

## 4. 队伍升级与 FIFO 陷阱队列（`upgrades.rs`）

右键基地 `§b§l团队升级` NPC 或输入 `/bw upgrades` 会打开 54 格升级菜单（标题 `团队升级与陷阱`，`UPGRADES_WINDOW_ID = 2`），所有项目均消耗 **钻石**，购买后对全队生效并广播通知：

### 4.1 团队永久升级（Slot `10..=15`）

| 槽位 | Upgrade ID | 中文名称 | 钻石花费（按等级） | 效果 |
| :--- | :--- | :--- | :--- | :--- |
| `10` | `sharpness` | 锋利附魔 | `4`（最高 1 级） | 己方近战武器获得锋利提升 |
| `11` | `reinforced_armor` | 护甲强化 I~IV | `2 / 4 / 8 / 16` | 全队护甲保护逐级提升至 Lv.4 |
| `12` | `maniac_miner` | 疯狂矿工 I~II | `2 / 4` | 立即对全队施加长时间急迫 I / II（效果 ID `3`） |
| `13` | `iron_forge` | 岛屿熔炉 I~IV | `2 / 4 / 8 / 12` | 提高基地熔炉产速，Lv.3 起额外产出绿宝石 |
| `14` | `heal_pool` | 治愈池 | `1`（最高 1 级） | 基地出生点 10 格范围内（`distance_squared <= 100.0`）每秒给予生命恢复 I |
| `15` | `dragon_buff` | 末影龙增益 | `5`（最高 1 级） | Sudden Death 阶段为本队多刷 1 只末影龙（共 2 只） |

> 外部插件还可通过 `BedwarsApi::register_team_upgrade` 和 `register_trap_handler` 挂接自定义团队升级，或把自定义陷阱追加到槽位 `32+`（详见 [BEDWARS_API.md](./BEDWARS_API.md)）。

### 4.2 FIFO 陷阱队列（Slot `28..=31`）与底栏状态

每支队伍最多排队 **`MAX_TRAPS_PER_TEAM = 3`** 个陷阱，GUI 底部的 Slot `48`、`49`、`50` 会用绿染料（`351:10`）和灰玻璃板（`160:7`）显示已占用的队列格。价格随队列长度递增：**第 1 个 `1` 钻石 → 第 2 个 `2` 钻石 → 第 3 个 `4` 钻石**。

| 槽位 | Upgrade ID | 陷阱名称 (`TrapType`) | 触发效果 |
| :--- | :--- | :--- | :--- |
| `28` | `trap_its_a_trap` | 这是个陷阱！ (`ItsATrap`) | 对入侵者施加 8 秒失明 (`15`) 与缓慢 (`2`)（`160 ticks`） |
| `29` | `trap_counter_offensive` | 反攻陷阱 (`CounterOffensive`) | 对守家队友施加 10 秒速度 I (`1`) 与跳跃提升 II (`8`)（`200 ticks`） |
| `30` | `trap_alarm` | 警报陷阱 (`Alarm`) | 立即解除入侵者隐身（`effect 14` + `set_invisible(false)`）并向守家队友播放末影龙咆哮 |
| `31` | `trap_miner_fatigue` | 挖掘疲劳陷阱 (`MinerFatigue`) | 对入侵者施加 10 秒挖掘疲劳 I (`4`, `200 ticks`) |

每 Tick 都会检查是否有敌方存活玩家进入任意未淘汰队伍床中心 **8 格半径内**（`distance_squared <= 64.0`）。只要入侵者没有处于魔法牛奶免疫状态且目标队伍不在触发冷却中，就按先进先出（FIFO）弹出队首陷阱并派发 `BedwarsTrapTriggerEvent`，随后该队伍进入 `200 ticks`（10 秒）的陷阱冷却。

---

## 5. 10 种特殊战术道具（`special_items.rs`）

玩家右键使用或放置对应物品时，引擎会先派发可取消的 `BedwarsSpecialItemUseEvent`，随后执行内置或扩展道具逻辑：

| 道具 | 触发方式与 Item ID (:Meta) | 行为与参数 |
| :--- | :--- | :--- |
| **Fireball** | 右键 (`385`) | 沿视线 `look_vector(yaw, pitch)` 前推 `4.0` 格引爆（半径 `2.5`、基础伤害 `4.0`），仅炸毁玩家放置的非防爆方块 |
| **Auto-TNT** | 放置方块 (`46`) | 放下即点燃并进入 `active_tnts`，`60 ticks`（3 秒）后引爆（半径 `4.2`、基础伤害 `6.0`） |
| **Bridge Egg** | 右键 (`344`) | 初速 `1.4`、重力 `-0.03/tick`、飞行 `12 ticks`，每 Tick 在路径下方铺设双格宽本队羊毛桥 |
| **Compact Pop-Up Tower** | 放置方块 (`54`) | 调用 `construct_popup_tower` 生成 `5×5×4` 本队羊毛防御塔，留出南向门洞并在内部放好梯子 |
| **Bedbug** | 右键 (`332` / `383:60`) | 在玩家位置调用 `spawn_mob` 召唤带队色的蠹虫（Silverfish `60`） |
| **Dream Defender** | 右键 (`383:99`) | 在玩家位置召唤带队色的铁傀儡（Iron Golem `99`） |
| **Invisibility Potion** | 右键 (`373:8238 / 8270 / 16430`) | 给予 30 秒（`600 ticks`）隐身与模型隐藏；一旦受到攻击伤害立刻现形 |
| **Magic Milk** | 右键 (`335`) | 给予 `600 ticks`（30 秒）`trap_immune_ticks`，期间踏入敌方基地不触发陷阱 |
| **Sponge** | 放置方块 (`19`) | 调用 `absorb_water_around` 清除自身周围 `[-3..=3]^3` 内的水方块（`8 \| 9`） |
| **Golden Apple** | 右键 (`322`) | 立刻回复 `+4.0` 生命，并附加 `100 ticks` 生命恢复 II（`10`）与 `2400 ticks` 伤害吸收（`22`） |

> **防爆与反作弊联动**：`is_blast_proof` 保护基岩（`7`）、水（`8/9`）、床（`26`）、黑曜石（`49`）与防爆玻璃（`95`）；桥蛋、防御塔和爆炸产生的所有方块改动都会记入 `ArenaBlockTracker`。在爆炸击飞玩家前，引擎会自动调用 `anticheat_exempt_ticks(pid, 30)` 和 `anticheat_register_knockback(pid, vx, vy, vz)`，避免火球跳或 TNT 跳被 [ANTICHEAT.md](./ANTICHEAT.md) 误拦。

---

## 6. 战斗保护与 $O(\Delta)$ 快速回滚

### 6.1 地图与床铺保护

- **只能破坏玩家放置的方块（`ArenaBlockTracker`）**：地图原建筑受保护，试图挖原地形（敌方床除外）会被取消并提示。
- **出生点与熔炉禁建**：任意队伍 `spawn` 或 `forge` 周围 2 格内（`distance_squared <= 4.0`）以及 `bounds_min..bounds_max` 边界外禁止放置方块。
- **拆床流程**：无法破坏自家床；打掉敌方床头或床脚任意一格时，整张床会立即同步清除，全图广播拆床提示，受害队伍全员收到 `床已被摧毁！` 标题与末影龙音效，同时发放奖励并触发 `CosmeticHook::on_bed_break_effect`。击杀掉床队伍成员记为 `最终击杀！`，决出胜者后展示 `胜利！`。

### 6.2 击杀归因与复活

- **虚空判定**：`handle_player_move` 实时检查 `to.y < arena.config.void_y` 并按 `KillCause::Void` 结算。
- **最后一击归因**：在 `global.kill_credit_seconds`（默认 10 秒）内造成过伤害的攻击者获得击杀归属，并直接接管受害者背包里的铁、金、钻石和绿宝石（单组上限 `64`）。
- **友伤与等待区保护**：非 `Playing` 阶段，以及同队或观战者之间的伤害均在 `handle_player_damage` 中取消。
- **复活与灭队**：床还在时，玩家进入 `Spectator` 倒计时 `global.respawn_seconds`（默认 5 秒），复活时调用 `grant_spawn_kit` 保留永久护甲与剪刀，镐和斧各降 1 阶；若床已被毁则记为 Final Kill、清零 `winstreak` 并运行 `check_team_elimination_and_victory`——把在线玩家与未过期重连保留一并算在内后只剩 $\le 1$ 支队伍即立刻结束比赛。

### 6.3 赛后 $O(\Delta)$ 差异回滚（`ArenaBlockTracker`）

胜利展示 5 秒后进入 `Restarting`。`ArenaBlockTracker` 只记录对局过程中**实际变动过**的坐标与原始 `BlockState`（玩家放/拆的块、桥蛋、防御塔、被炸或自动拆掉的床）。重置时调用一次 `ServerHandle::set_blocks_batch(world, &batch)` 就能把地图恢复原状，不需要重新从磁盘读 `.mca` 文件，几毫秒即可开下一局。

---

## 7. 计分板、Tablist、聊天与经济统计

- **侧边栏计分板（`§e§l起床战争`）**：每秒刷新，显示日期、房间 ID、下一阶段倒计时、各队伍状态（`[红] 红队：§a✔` 有床 / `§e人数` 无床存活 / `§c✘` 已淘汰，本队带 `§7(你)` 标注）、个人本局 `击杀数` / `最终击杀` / `拆床数`，底部展示服务器页脚（默认示例 `test.rustmc.dev`，末行附注 `by a05777`）。也可以通过 `ScoreboardProvider` 完全自定义。
- **Tablist 与聊天**：开局按队色设置 `§c[红] `..`§7[灰] ` 队标前缀；`Playing` 阶段普通聊天默认为 `[队内]` 频道，全图发言需用 `/bw shout <msg>`（前缀 `§6[全图喊话]`）。
- **战绩、硬币与声望（`FileStatsStorage`）**：按 UUID 持久化为 JSON。奖励数值在 `bedwars.toml` 的 `[rewards]` 中配置（默认击杀 `15 Coins / 25 XP`、最终击杀 `30 Coins / 50 XP`、拆床 `50 Coins / 75 XP`、胜利 `100 Coins / 250 XP`、参与 `25 XP`）。等级与每 100 星晋级的声望段位（`石阶` → `铁阶` → `金阶` → `钻石阶` → `绿宝石阶` → `蓝宝石阶` → `红宝石阶` → `水晶阶` → `蛋白石阶` → `紫水晶阶` → `彩虹阶`）自动结算，内置占位符包括 `bw_level`、`bw_prestige`、`bw_wins`、`bw_kills`、`bw_final_kills`、`bw_beds`/`bw_beds_broken`、`bw_coins`、`bw_winstreak`。

---

## 8. `/bw`（`/bedwars`）命令参考

命令自带完整的子命令与房间名 Tab 补全：

| 命令格式 | 权限要求 | 说明 |
| :--- | :--- | :--- |
| `/bw join [mode\|arena]` | 无 | 无参数时快速匹配最热门房间（`quick_join`）；传入模式（`solo`/`doubles`/`trios`/`quads`/`4v4`/`rush` 或中文名）自动匹配对应模式；也支持直接填 139 份配置里的地图 ID（忽略大小写，如 `speedway`、`rush_speedway`），未精确命中时自动回退到 `join_by_prefix` 按 `<prefix>_` 前缀匹配 |
| `/bw leave` | 无 | 离开当前竞技场或观战席，清空背包并返回 `lobby_world` |
| `/bw rejoin` | 无 | 在重连宽限期内回到掉线前的对局并恢复装备与局内统计 |
| `/bw stats [player]` | 无 | 查看自己或指定玩家（支持离线缓存名）的等级、段位、胜场、击杀、终杀、拆床、FKDR 与硬币 |
| `/bw quickbuy` | 无 | 打开 `快捷购买配置` 编辑器 GUI（大厅里就能随时调） |
| `/bw shop` | 无 | 局内打开 8 分类物品商店 GUI |
| `/bw upgrades` | 无 | 局内打开 `团队升级与陷阱` GUI |
| `/bw shout <message>` | 无 | 在当前竞技场发送 `[全图喊话]` 公屏消息 |
| `/bw list [页码\|模式]` | 无 | 按每页 `12` 项（`ARENAS_PER_PAGE = 12`）分页列出全部 139 个房间（例如 `/bw list 2` 或 `/bw list rush 1`），展示 ID、双语名、模式、状态和人数 |
| `/bw forcestart [arena]` | `rustmc.bedwars.admin` | 忽略最低人数直接强制开局（至少需 1 名玩家） |
| `/bw forcestop [arena]` | `rustmc.bedwars.admin` | 强制结束比赛并触发方块回滚 |
| `/bw admin reload` | `rustmc.bedwars.admin` | 重新读取磁盘上的 `bedwars.toml` 与 `arenas/*.toml` |
| `/bw admin enable <arena>` | `rustmc.bedwars.admin` | 将指定竞技场从 `Disabled` 恢复为 `Waiting` |
| `/bw admin disable <arena>` | `rustmc.bedwars.admin` | 将处于 `Waiting` 的竞技场设为 `Disabled` |
| `/bw admin setlobby [world]` | `rustmc.bedwars.admin` | 运行期修改起床战争的默认返回大厅世界名（不传参则取执行者当前所在世界） |
