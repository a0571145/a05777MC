# 起床战争引擎（`a05777mc-bedwars`）

[English](../BEDWARS.md) | **简体中文**

> 相关文档：[crates/a05777mc-bedwars/](../../crates/a05777mc-bedwars/) ｜ 特色玩法扩展：[SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md) ｜ 扩展开发接口：[BEDWARS_API.md](./BEDWARS_API.md) ｜ 大厅与地图资产：[LOBBY_AND_MAPS.md](./LOBBY_AND_MAPS.md) ｜ 全局配置：[CONFIGURATION.md](./CONFIGURATION.md)

`a05777mc-bedwars` 是 a05777MC 内置的多竞技场起床战争引擎，插件 ID 为 `"a05777mc-bedwars"`，支持静态链接或作为 `cdylib` 动态库加载。它借助 [ServerHandle](../../crates/a05777mc-plugin/src/server_api.rs) 的多世界隔离和虚拟实体能力，在单个服务端进程中并行托管多张地图与多局对局。

## 1. 启动流程、并发设计与房间生命周期

### 1.1 插件初始化

`BedwarsPlugin::on_enable` 启动时依次完成五步初始化：

1. 读取全局配置 [config/bedwars/bedwars.toml](../../config/bedwars/bedwars.toml)，文件缺失时回退默认值。
2. 打开 `FileStatsStorage` 战绩文件；若 `stats_file` 为相对路径，则拼接在插件数据目录 `ctx.data_dir` 下。
3. 扫描 `arenas_dir` 下全部 139 份房间 TOML 并建立只读快照缓存，启动阶段**不会**急加载磁盘上的 `.mca` 世界，完整地图与房间清单见 [LOBBY_AND_MAPS.md](./LOBBY_AND_MAPS.md#1-地图来源与资产清单)。
4. 向 `ServiceRegistry` 注册 `Arc<dyn BedwarsApi>`，供 `a05777mc-lobby`、`a05777mc-bwaddons`、`a05777mc-killtitle` 或第三方 Addon 调用。
5. 注册 `/bw` 指令、各类游戏事件监听器，并启动每 Tick 运行一次的 `BedwarsManager::tick()`。

### 1.2 并发锁隔离与空闲优化

这里有一个实际踩过的并发问题：`ServerHandle::transfer_player_world` 会同步触发 `PlayerWorldChangeEvent`，而 `LobbyPlugin` 等监听方又会在回调里反查 `BedwarsApi::total_playing`。为避免锁重入死锁，`BedwarsManager` 给每个竞技场分配独立的 `Arc<Mutex<ArenaRuntime>>`，外部只读查询直接读叶缓存，所有会触发事件或网络 I/O 的副作用先暂存到 `DeferredEffect`，等竞技场锁全部释放后再执行。

同时挂上百份房间配置时，逐 Tick 遍历空闲房间会白白浪费 CPU。`BedwarsManager::tick()` 会先检查房间是否处于 `Waiting` 或 `Disabled` 且没有任何玩家、观战者、重连保留或活跃抛射物；满足条件就直接跳过完整模拟与快照克隆。

### 1.3 竞技场状态机与惰性世界加载

每个房间由独立的 `ArenaRuntime` 驱动，状态流转如下：

```mermaid
stateDiagram-v2
    [*] --> Waiting: "enabled = true"
    [*] --> Disabled: "enabled = false"
    Waiting --> Starting: "players >= min_players"
    Starting --> Waiting: "players < min_players (玩家退出)"
    Starting --> Playing: "倒计时归零 / /bw forcestart"
    Playing --> Ending: "剩余 <= 1 支队伍 / 超时 / forcestop"
    Ending --> Restarting: "5 秒胜利展示结束"
    Restarting --> Waiting: "增量回滚完成且 enabled = true"
    Restarting --> Disabled: "回滚完成且 enabled = false"
    Waiting --> Disabled: "/bw admin disable"
    Disabled --> Waiting: "/bw admin enable"
```

**按需加载世界**
只有第一位玩家或观战者进入房间，或管理员执行 `/bw forcestart` 时，引擎才会调用 `ServerHandle::load_world` 从磁盘加载对应 `.mca` 世界。加载完毕后，引擎会快照各队床铺原始方块状态，在各基地生成物品商店与团队升级 NPC，并在钻石与绿宝石基座上方 `y + 2.2` 处创建双行倒计时全息牌。

**模式、倒计时与组队分队**
引擎内置 `Solo`（8×1）、`Doubles`（8×2）、`Trios`（4×3）、`Quads`（4×4），并通过自定义模式支持 `4v4`（2×4）与 `rush` 极速起床；指令参数同时接受英文与中文模式名。人数达到 `min_players` 后进入 `countdown_seconds` 常规倒计时，默认 20 秒；达到四分之三满员后自动缩短为 `fast_countdown_seconds`，默认 5 秒。若外部插件接入了 `PartyHook`，开局会优先把同组玩家整组分配到同一队伍；未分配到玩家的空队会自动撤床并直接标记淘汰。

## 2. 对局阶段与资源生成器

### 2.1 对局阶段推进

在 `Playing` 状态下，引擎每秒按已进行的秒数推进以下阶段节点，具体秒数可在 [config/bedwars/bedwars.toml](../../config/bedwars/bedwars.toml) 的 `[phase_schedule]` 段调整：

| 阶段 | 默认时间 | 效果与事件 |
| :--- | :--- | :--- |
| `Initial` | `0s` | 钻石 Tier I 每 `30s`、绿宝石 Tier I 每 `65s` |
| `DiamondII` | `360s`（6 分钟） | 全图钻石升至 Tier II 每 `23s`，触发 `BedwarsGeneratorUpgradeEvent` |
| `EmeraldII` | `720s`（12 分钟） | 全图绿宝石升至 Tier II 每 `50s`，触发 `BedwarsGeneratorUpgradeEvent` |
| `DiamondIII` | `1080s`（18 分钟） | 全图钻石升至 Tier III 每 `12s` |
| `EmeraldIII` | `1440s`（24 分钟） | 全图绿宝石升至 Tier III 每 `35s` |
| `BedDestruction` | `1800s`（30 分钟） | 清除场上所有存活床铺并记入回滚表，全图广播警告 |
| `SuddenDeath` | `2160s`（36 分钟） | 每支存活队伍生成 1 只末影龙，购买 `Dragon Buff` 的队伍生成 2 只 |
| `GameEnd` | `2520s`（42 分钟） | 到达单局最长时限并结算结束 |

### 2.2 队伍熔炉与中立生成器

每个基地的熔炉产速受 `Iron Forge` 升级等级控制：

| `iron_forge` 等级 | 铁锭 (`265`) | 金锭 (`266`) | 绿宝石 (`388`) |
| :--- | :--- | :--- | :--- |
| `0` 默认 | 每 `1s` 产 `1` 个 | 每 `5s` 产 `1` 个 | 无 |
| `1` Iron Forge | 每 `1s` 产 `2` 个 | 每 `4s` 产 `1` 个 | 无 |
| `2` Golden Forge | 每 `1s` 产 `2` 个 | 每 `3s` 产 `1` 个 | 无 |
| `3` Emerald Forge | 每 `1s` 产 `3` 个 | 每 `2s` 产 `1` 个 | 每 `15s` 产 `1` 个 |
| `4` Molten Forge | 每 `1s` 产 `3` 个 | 每 `2s` 产 `1` 个 | 每 `10s` 产 `1` 个 |

多名本队存活玩家同时站在熔炉 `2.5` 格以内时，引擎会触发熔炉共享，直接给范围内的每位队友各发一份资源；周围无人时才在熔炉点生成掉落物。中立钻石生成器三级周期为 `30s` / `23s` / `12s`，绿宝石为 `65s` / `50s` / `35s`，基座上方 `y + 2.2` 的全息倒计时每秒更新一次。所有资源产出前都会先派发可取消的 `BedwarsGeneratorSpawnEvent`。

## 3. 8 分类物品商店与快捷购买

右键基地商店 NPC 或执行 `/bw shop` 会打开 54 格箱子菜单（实现见 [shop.rs](../../crates/a05777mc-bedwars/src/shop.rs)）。第 0 行槽位 `0..=7` 为 8 个内置分类，外部扩展分类从槽位 `8` 顺延；第 1 行槽位 `9..=17` 为灰色玻璃板分隔栏；第 2 至 5 行槽位 `18..=53` 展示商品。

### 3.1 内置商品清单

| 分类 ID (`slot`) | 商品 ID | 名称 | MC Item ID × 数量 | 价格 | 备注 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`quick_buy`** (`0`) | — | Quick Buy | 映射 14 个快捷槽 | — | 槽位 `19..=25` 与 `28..=34` |
| **`blocks`** (`1`) | `wool` | Wool | `35:<team>` × 16 | 4 Iron | 自动染为队伍颜色 |
| | `terracotta` | Hardened Clay | `159:<team>` × 16 | 12 Iron | 自动染为队伍颜色 |
| | `blast_glass` | Blast-Proof Glass | `95:<team>` × 4 | 12 Iron | 防爆，抵抗火球与 TNT |
| | `end_stone` | End Stone | `121` × 12 | 24 Iron | 高硬度防御方块 |
| | `ladder` | Ladder | `65` × 8 | 4 Iron | — |
| | `wooden_oak_planks` | Oak Wood Planks | `5` × 16 | 4 Gold | — |
| | `obsidian` | Obsidian | `49` × 4 | 4 Emerald | 防爆方块 |
| **`melee`** (`2`) | `stone_sword` | Stone Sword | `272` × 1 | 10 Iron | 自动替换初始木剑 |
| | `iron_sword` | Iron Sword | `267` × 1 | 7 Gold | 自动替换初始木剑 |
| | `diamond_sword` | Diamond Sword | `276` × 1 | 4 Emerald | 自动替换初始木剑 |
| | `kb_stick` | Knockback Stick | `280` × 1 | 5 Gold | 击退棒 |
| **`armor`** (`3`) | `chainmail_armor` | Permanent Chainmail | `305` × 1 | 40 Iron | 永久护腿与靴子 |
| | `iron_armor` | Permanent Iron | `309` × 1 | 12 Gold | 永久升级，禁止低阶重复买 |
| | `diamond_armor` | Permanent Diamond | `313` × 1 | 6 Emerald | 永久最高护甲 |
| **`tools`** (`4`) | `shears` | Permanent Shears | `359` × 1 | 20 Iron | 永久剪刀，死亡不掉 |
| | `pickaxe_upgrade` | Tiered Pickaxe 1–4 阶 | `270`→`257`→`285`→`278` | 10I / 10I / 3G / 6G | 普通死亡降 1 阶，保底木镐 |
| | `axe_upgrade` | Tiered Axe 1–4 阶 | `271`→`258`→`286`→`279` | 10I / 10I / 3G / 6G | 普通死亡降 1 阶，保底木斧 |
| **`ranged`** (`5`) | `arrow` | Arrows | `262` × 6 | 2 Gold | — |
| | `bow` | Bow | `261` × 1 | 12 Gold | — |
| | `bow_power` | Bow Power I | `261` × 1 | 24 Gold | — |
| | `bow_punch` | Bow Power I Punch I | `261` × 1 | 6 Emerald | — |
| **`potions`** (`6`) | `speed_potion` | Speed II (45s) | `373:8226` × 1 | 1 Emerald | — |
| | `jump_potion` | Jump Boost V (45s) | `373:8203` × 1 | 1 Emerald | — |
| | `invisibility_potion` | Invisibility (30s) | `373:8238` × 1 | 2 Emerald | 隐藏盔甲与模型，受击现形 |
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

### 3.2 快捷购买布局

新玩家默认预填 14 项高频商品到槽位 `19..=25` 与 `28..=34`，涵盖羊毛、石剑、锁链甲、弓、速度药水、TNT、木板、剪刀、镐、斧、金苹果、火球、末影珍珠与搭路蛋。局内或大厅中执行 `/bw quickbuy` 均可打开快捷购买编辑器，修改后实时写入玩家战绩文件。

## 4. 团队升级与 FIFO 陷阱队列

右键升级 NPC 或输入 `/bw upgrades` 打开 54 格升级菜单（实现见 [upgrades.rs](../../crates/a05777mc-bedwars/src/upgrades.rs)），所有项目均消耗钻石并对全队生效。外部插件可通过 `BedwarsApi` 挂载自定义升级或陷阱，详见 [BEDWARS_API.md](./BEDWARS_API.md)。

### 4.1 团队永久升级

| 槽位 | Upgrade ID | 名称 | 钻石花费 | 效果 |
| :--- | :--- | :--- | :--- | :--- |
| `10` | `sharpness` | 锋利附魔 | `4` | 己方近战武器获得锋利提升 |
| `11` | `reinforced_armor` | 护甲强化 I–IV | `2 / 4 / 8 / 16` | 全队护甲保护逐级提升至 Lv.4 |
| `12` | `maniac_miner` | 疯狂矿工 I–II | `2 / 4` | 全队获得长时间急迫 I / II |
| `13` | `iron_forge` | 岛屿熔炉 I–IV | `2 / 4 / 8 / 12` | 提高基地熔炉产速，Lv.3 起产出绿宝石 |
| `14` | `heal_pool` | 治愈池 | `1` | 基地出生点 10 格范围内每秒给予生命恢复 I |
| `15` | `dragon_buff` | 末影龙增益 | `5` | Sudden Death 阶段为本队额外生成 1 只末影龙 |

### 4.2 FIFO 陷阱队列

每支队伍最多排队 3 个陷阱，菜单底部槽位 `48..=50` 显示队列占用状态。购买价格随当前队列长度递增，依次为 1、2、4 颗钻石：

| 槽位 | Upgrade ID | 陷阱名称 | 触发效果 |
| :--- | :--- | :--- | :--- |
| `28` | `trap_its_a_trap` | 这是个陷阱！ | 对入侵者施加 8 秒失明与缓慢 |
| `29` | `trap_counter_offensive` | 反攻陷阱 | 对守家队友施加 10 秒速度 I 与跳跃提升 II |
| `30` | `trap_alarm` | 警报陷阱 | 解除入侵者隐身并向守家队友播放末影龙咆哮 |
| `31` | `trap_miner_fatigue` | 挖掘疲劳陷阱 | 对入侵者施加 10 秒挖掘疲劳 I |

当敌方存活玩家进入未淘汰队伍床中心 8 格半径内，且入侵者没有魔法牛奶免疫、目标队伍不在冷却中时，引擎按先进先出顺序弹出队首陷阱并派发 `BedwarsTrapTriggerEvent`，随后该队伍进入 10 秒冷却。

## 5. 10 种特殊战术道具

使用或放置下列道具前，引擎都会先触发可取消的 `BedwarsSpecialItemUseEvent`，实现见 [special_items.rs](../../crates/a05777mc-bedwars/src/special_items.rs)：

| 道具 | 触发方式与 Item ID | 行为与关键参数 |
| :--- | :--- | :--- |
| **Fireball** | 右键 (`385`) | 沿视线前推 `4.0` 格引爆，半径 `2.5`、基础伤害 `4.0`，仅炸毁玩家放置的非防爆方块 |
| **Auto-TNT** | 放置 (`46`) | 放下即点燃，3 秒后引爆，半径 `4.2`、基础伤害 `6.0` |
| **Bridge Egg** | 右键 (`344`) | 初速 `1.4`、飞行 `12 ticks`，沿途在下方铺设双格宽本队羊毛桥 |
| **Compact Pop-Up Tower** | 放置 (`54`) | 生成 `5×5×4` 本队羊毛防御塔，留出南向门洞并内置梯子 |
| **Bedbug** | 右键 (`332` / `383:60`) | 在玩家位置召唤带队色的己方蠹虫 |
| **Dream Defender** | 右键 (`383:99`) | 在玩家位置召唤带队色的己方铁傀儡 |
| **Invisibility Potion** | 右键 (`373:8238/8270/16430`) | 给予 30 秒隐身与模型隐藏，受攻击伤害后立刻现形 |
| **Magic Milk** | 右键 (`335`) | 给予 30 秒陷阱免疫，期间进入敌方基地不触发陷阱 |
| **Sponge** | 放置 (`19`) | 吸收自身周围 `7×7×7` 范围内的全部水方块 |
| **Golden Apple** | 右键 (`322`) | 立即回复 `+4.0` 生命，并附加 5 秒生命恢复 II 与 2 分钟伤害吸收 |

基岩、水、床、黑曜石和防爆玻璃均为防爆方块；桥蛋、防御塔和爆炸引发的所有改动都会写入方块追踪器。爆炸击飞玩家前，引擎会先向反作弊登记预期击退并授予 30 ticks 豁免，避免火球跳或 TNT 跳触发误拦。

## 6. 战斗保护与增量地图回滚

### 6.1 地图保护与拆床

地图原生建筑不可破坏，玩家只能挖掉自己或他人放置的方块以及敌方床铺；各队出生点与熔炉周围 2 格以内及竞技场边界之外禁止放块。不能破坏自家床；敲掉敌方床头或床脚任意一格时，整张床会同步清除，受害队伍全员收到标题提示与末影龙音效，同时触发 `CosmeticHook::on_bed_break_effect`。

### 6.2 击杀归因、复活与胜利判定

玩家跌破房间 `void_y` 时按虚空死亡结算；在 `kill_credit_seconds`（默认 10 秒）内造成过伤害的攻击者获得击杀归属，并接管受害者背包里的铁、金、钻石和绿宝石。非 `Playing` 阶段以及同队或观战者之间的伤害会被取消。

床铺完好时，死亡玩家进入 `respawn_seconds`（默认 5 秒）观战复活倒计时，复活保留永久护甲与剪刀，镐和斧各降 1 阶。若床已被毁则计为最终击杀并清零连胜；统计在线玩家和未过期重连保留后，只要场上只剩 1 支或 0 支队伍，比赛立刻进入结算。

### 6.3 赛后按变动表增量回滚

胜利展示 5 秒后房间进入 `Restarting`。`ArenaBlockTracker` 只记录本局实际发生过改动的坐标与原始 `BlockState`，包括玩家搭拆、桥蛋、防御塔以及被炸毁或自动清除的床。重置时通过一次 `ServerHandle::set_blocks_batch` 按变动表批量还原，不需要重新读取 `.mca` 文件，几毫秒内即可开下一局。

## 7. 双语界面、计分板与战绩经济

商店、团队升级、陷阱、生成器全息倒计时、对局播报、`/bw` 提示以及 139 份房间的展示名都会随 `ServerHandle::language()` 在简体中文与英文间自动切换。

对局侧边栏每秒刷新，展示日期、房间 ID、下一阶段倒计时、各队床铺与存活人数、个人击杀/最终击杀/拆床数以及页脚信息，也可通过 `ScoreboardProvider` 自定义。开局后 Tablist 自动附带队色前缀；`Playing` 阶段普通聊天默认为队内频道，全图发言需使用 `/bw shout <msg>`。

玩家战绩通过 `FileStatsStorage` 按 UUID 持久化为 JSON，击杀、最终击杀、拆床、胜利和参与奖励可在 `bedwars.toml` 的 `[rewards]` 段调整。引擎自动结算等级与每 100 星晋级的声望段位，并内置 `bw_level`、`bw_prestige`、`bw_wins`、`bw_kills`、`bw_final_kills`、`bw_beds`、`bw_coins`、`bw_winstreak` 等占位符。

## 8. `/bw` 命令参考

`/bw`（别名 `/bedwars`）自带子命令与房间名 Tab 补全：

| 命令格式 | 权限要求 | 说明 |
| :--- | :--- | :--- |
| `/bw join [mode\|arena]` | 无 | 无参数时加入最热门等待房；传模式名自动匹配对应模式；传房间 ID 或前缀（如 `speedway`、`rush_speedway`）则精确或按前缀匹配 |
| `/bw leave` | 无 | 离开当前竞技场或观战席，清空背包并返回大厅 |
| `/bw rejoin` | 无 | 在重连宽限期内回到掉线前的对局并恢复装备与统计 |
| `/bw stats [player]` | 无 | 查看自己或指定玩家的等级、段位、胜场、击杀、终杀、拆床、FKDR 与硬币 |
| `/bw quickbuy` | 无 | 打开快捷购买配置编辑器 GUI |
| `/bw shop` | 无 | 局内打开 8 分类物品商店 GUI |
| `/bw upgrades` | 无 | 局内打开团队升级与陷阱 GUI |
| `/bw shout <message>` | 无 | 在当前对局发送全图公屏喊话 |
| `/bw list [页码\|模式]` | 无 | 每页 12 项分页列出全部房间，显示 ID、双语名、模式、状态与人数 |
| `/bw forcestart [arena]` | `a05777mc.bedwars.admin` | 忽略最低人数直接开局，至少需 1 名玩家 |
| `/bw forcestop [arena]` | `a05777mc.bedwars.admin` | 强制结束比赛并触发方块回滚 |
| `/bw admin reload` | `a05777mc.bedwars.admin` | 重载磁盘上的 `bedwars.toml` 与 `arenas/*.toml` |
| `/bw admin enable <arena>` | `a05777mc.bedwars.admin` | 将指定竞技场从 `Disabled` 恢复为 `Waiting` |
| `/bw admin disable <arena>` | `a05777mc.bedwars.admin` | 将处于 `Waiting` 的竞技场设为 `Disabled` |
| `/bw admin setlobby [world]` | `a05777mc.bedwars.admin` | 运行期修改起床战争的默认返回大厅世界名 |
