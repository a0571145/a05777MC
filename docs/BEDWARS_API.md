# RustMC BedWars 扩展开发指南（`rustmc-bedwars-api`）

> 实战参考：[SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md) 中的 [`rustmc-bwaddons`](../crates/rustmc-bwaddons/src/lib.rs) 就是基于这套 API 编写的官方扩展示例。

[`crates/rustmc-bedwars-api`](../crates/rustmc-bedwars-api/src/lib.rs) 是从起床战争引擎里独立出来的纯接口层。把它拆成单独的轻量 Crate，是为了让第三方 Addon **不用依赖 `rustmc-bedwars` 实现或 `rustmc-server` 核心**——只需引入 `rustmc-types`、`rustmc-plugin` 和 `rustmc-bedwars-api`，编译速度快得多，也同样支持静态链接或编成 `.so`/`.dylib`/`.dll` 动态加载。

---

## 1. 跨 `cdylib` 获取 `BedwarsApi` 服务

`rustmc-bedwars` 启用时会向 `PluginContext::services`（[`ServiceRegistry`](../crates/rustmc-plugin/src/services.rs)）注册 `Arc<dyn BedwarsApi>`。

因为 `ServiceRegistry` 和 `EventBus` 都以 `(type_name::<T>(), size_of::<T>(), align_of::<T>())`（配合 ABI 指纹）作为查找键，而不依赖受 Cargo feature unification 影响的 `TypeId`，所以即使你的 Addon 编译成独立的 `.so` / `.dylib` / `.dll`，依然能安全拿到同一个 `BedwarsApi` 对象。

### 1.1 Addon 插件 `Cargo.toml` 模板

```toml
[package]
name = "my-bedwars-addon"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["rlib", "cdylib"]

[dependencies]
rustmc-types = { path = "../crates/rustmc-types" }
rustmc-plugin = { path = "../crates/rustmc-plugin" }
rustmc-bedwars-api = { path = "../crates/rustmc-bedwars-api" }
anyhow = "1"
```

### 1.2 声明依赖并获取服务

```rust
// 在 PluginMetadata 中声明依赖 "rustmc-bedwars"，由拓扑排序保证 BedWars 先启用：
dependencies: vec!["rustmc-bedwars".to_string()],

// 在 on_enable(ctx) 中获取 Arc<dyn BedwarsApi>：
let bw_api = ctx
    .services
    .get::<Arc<dyn BedwarsApi>>()
    .ok_or_else(|| anyhow::anyhow!("BedwarsApi service not registered"))?;
```

---

## 2. 全部 17 类 BedWars 事件

定义见 [crates/rustmc-bedwars-api/src/events.rs](../crates/rustmc-bedwars-api/src/events.rs)，均通过 `ctx.register_listener::<EventType, _>(priority, ...)` 订阅：

| 事件结构体 | 是否 `Cancellable` | 主要字段 |
| --- | --- | --- |
| `BedwarsPlayerJoinArenaEvent` | **是** | `arena_id`, `player_uuid`, `player_name`, `cancelled` |
| `BedwarsPlayerLeaveArenaEvent` | 否 | `arena_id`, `player_uuid`, `was_spectator` |
| `BedwarsArenaStateChangeEvent` | 否 | `arena_id`, `old_state: ArenaState`, `new_state: ArenaState` |
| `BedwarsGameStartEvent` | 否 | `arena_id`, `mode: BedwarsMode`, `teams: Vec<TeamColor>`, `player_count` |
| `BedwarsGameEndEvent` | 否 | `arena_id`, `winning_team: Option<TeamColor>`, `winners: Vec<Uuid>`, `duration_secs` |
| `BedwarsBedBreakEvent` | **是** | `arena_id`, `team: TeamColor`, `breaker_uuid`, `breaker_name`, `breaker_team: Option<TeamColor>`, `cancelled` |
| `BedwarsPlayerKillEvent` | 否 | `arena_id`, `victim_uuid`, `victim_name`, `victim_team`, `killer_uuid`, `killer_name`, `killer_team`, `cause: KillCause`, `is_final_kill: bool` |
| `BedwarsPlayerRespawnEvent` | 否 | `arena_id`, `player_uuid`, `team: TeamColor`, `spawn_location: Location` |
| `BedwarsTeamEliminatedEvent` | 否 | `arena_id`, `team: TeamColor`, `remaining_teams: Vec<TeamColor>` |
| `BedwarsShopPurchaseEvent` | **是** | `arena_id`, `player_uuid`, `item_id`, `display_name`, `currency: Currency`, `cost: u8`, `cancelled` |
| `BedwarsUpgradePurchaseEvent` | **是** | `arena_id`, `player_uuid`, `team: TeamColor`, `upgrade_id`, `new_level: u8`, `diamond_cost: u8`, `cancelled` |
| `BedwarsTrapTriggerEvent` | **是** | `arena_id`, `target_team: TeamColor`, `intruder_uuid`, `trap: TrapType`, `cancelled` |
| `BedwarsGeneratorSpawnEvent` | **是** | `arena_id`, `generator_type: GeneratorType`, `team: Option<TeamColor>`, `location`, `item: ItemStack`, `cancelled` |
| `BedwarsGeneratorUpgradeEvent` | 否 | `arena_id`, `generator_type: GeneratorType`, `new_tier: u8` |
| `BedwarsSpecialItemUseEvent` | **是** | `arena_id`, `player_uuid`, `kind: SpecialItemKind`, `location: Location`, `cancelled` |
| `BedwarsArenaResetEvent` | 否 | `arena_id`, `restored_blocks: usize` |
| `BedwarsReconnectEvent` | **是** | `arena_id`, `player_uuid`, `team: TeamColor`, `cancelled` |

---

## 3. `BedwarsApi` 方法索引

定义见 [crates/rustmc-bedwars-api/src/api.rs](../crates/rustmc-bedwars-api/src/api.rs)：

### 3.1 匹配与房间控制

- `join_arena(&self, player_uuid: Uuid, arena_id: &str) -> anyhow::Result<()>` — 加入指定 ID 的竞技场。
- `join_mode(&self, player_uuid: Uuid, mode: BedwarsMode) -> anyhow::Result<ArenaId>` — 为指定模式（`Solo` / `Doubles` / `Trios` / `Quads` / `Custom`，含 `"4v4"` 与 `"rush"`）匹配最合适的等待房间并加入。
- `join_by_prefix(&self, player_uuid: Uuid, prefix: &str) -> anyhow::Result<ArenaId>` — 匹配名称等于 `prefix` 或以 `<prefix>_` 开头的最热门待命/倒计时房间（例如 `/bw join rush` 或 `/bw join light`）。
- `quick_join(&self, player_uuid: Uuid) -> anyhow::Result<ArenaId>` — 跨所有模式加入当前人数最多的活跃等待/倒计时房间。
- `leave_arena(&self, player_uuid: Uuid) -> anyhow::Result<()>` — 离开当前竞技场并返回大厅。
- `rejoin_arena(&self, player_uuid: Uuid) -> anyhow::Result<ArenaId>` — 在断线重连宽限期内重返对局。
- `spectate_arena(&self, player_uuid: Uuid, arena_id: &str) -> anyhow::Result<()>` — 以旁观者身份进入竞技场。
- `force_start(&self, arena_id: &str) -> anyhow::Result<()>` — 忽略最低人数要求强制开局。
- `force_stop(&self, arena_id: &str) -> anyhow::Result<()>` — 强制结束对局并触发地图回滚。

### 3.2 状态与统计查询

- `arenas(&self) -> Vec<ArenaSnapshot>` — 返回所有已注册竞技场快照。
- `get_arena(&self, arena_id: &str) -> Option<ArenaSnapshot>` — 查询单个竞技场快照。
- `online_in_mode(&self, mode: BedwarsMode) -> usize` — 统计某模式在线玩家总数（大厅 NPC 全息人数直接调这个接口）。
- `total_playing(&self) -> usize` — 统计全部 BedWars 竞技场总人数。
- `player_arena(&self, player_uuid: Uuid) -> Option<ArenaId>` — 查询玩家当前所在房间 ID。
- `player_team(&self, player_uuid: Uuid) -> Option<TeamColor>` — 查询玩家当前所在队伍颜色。
- `get_stats(&self, player_uuid: Uuid) -> Option<BedwarsPlayerStats>` — 读取生涯统计（`kills`, `final_kills`, `deaths`, `final_deaths`, `beds_broken`, `wins`, `losses`, `winstreak`, `coins`, `xp`, `level`, `prestige`, `quick_buy` 等）。
- `top_leaderboard(&self, metric: LeaderboardMetric, limit: usize) -> Vec<LeaderboardEntry>` — 按 `Wins`、`FinalKills`、`BedsBroken`、`Kills`、`Level`、`Winstreak` 或 `Coins` 拉取排行榜。

### 3.3 GUI 打开与动态重载

- `open_item_shop(&self, player_uuid: Uuid) -> anyhow::Result<()>`
- `open_upgrades_shop(&self, player_uuid: Uuid) -> anyhow::Result<()>`
- `open_quick_buy_editor(&self, player_uuid: Uuid) -> anyhow::Result<()>`
- `register_arena(&self, config: ArenaConfig) -> anyhow::Result<()>`
- `reload_arenas(&self) -> anyhow::Result<usize>`

### 3.4 10 组扩展钩子（Extensions）

- `register_shop_item(&self, item: ShopItemDef)`
- `register_shop_category(&self, provider: Arc<dyn ShopCategoryProvider>)`
- `register_team_upgrade(&self, handler: Arc<dyn TeamUpgradeHandler>)`
- `register_trap_handler(&self, handler: Arc<dyn CustomTrapHandler>)`
- `register_special_item_handler(&self, handler: Arc<dyn SpecialItemHandler>)`
- `register_cosmetic_hook(&self, hook: Arc<dyn CosmeticHook>)`
- `register_scoreboard_provider(&self, provider: Arc<dyn ScoreboardProvider>)`
- `register_placeholder_provider(&self, provider: Arc<dyn PlaceholderProvider>)`
- `set_party_hook(&self, hook: Arc<dyn PartyHook>)`
- `set_stats_storage(&self, backend: Arc<dyn StatsStorageBackend>)`

### 3.5 特殊玩法与房间级辅助方法

这组方法最初是为了实现极速起床（`rustmc-bwaddons`）提炼出来的，均带有向后兼容的默认实现：

- `register_placed_block(&self, arena_id: &str, pos: BlockPos) -> bool` — 将插件代放的方块（比如 Rush 开局包床或极速搭桥延伸出来的羊毛）登记进 `ArenaBlockTracker`，保证局内可破坏、赛后可自动回滚。
- `arena_team_beds(&self, arena_id: &str) -> Vec<(TeamColor, BlockPos, BlockPos)>` — 获取竞技场内所有参战队伍的 `(队色, bed_foot, bed_head)` 坐标。
- `set_team_forge_rates(&self, arena_id: &str, team: TeamColor, rates: ForgeRatesOverride) -> bool` — 用 `ForgeRatesOverride` 覆写单队熔炉铁/金/绿宝石的刷新周期（Ticks）、单次数量与堆叠上限。
- `set_team_upgrade_level(&self, arena_id: &str, team: TeamColor, upgrade_id: &str, level: u8) -> bool` — 直接设置指定队伍的升级等级（例如将 `"iron_forge"` 设为 `4`）。
- `register_arena_shop_item(&self, arena_ids: Vec<String>, item: ShopItemDef)` — 仅向指定 `arena_ids` 列表内的商店注入自定义商品，不干扰常规模式房间。

---

## 4. 扩展 Trait 与核心结构体速查

定义见 [crates/rustmc-bedwars-api/src/extensions.rs](../crates/rustmc-bedwars-api/src/extensions.rs) 与 [crates/rustmc-bedwars-api/src/models.rs](../crates/rustmc-bedwars-api/src/models.rs)：

| Trait / 结构体 | 用途 | 关键方法 / 字段 |
| --- | --- | --- |
| `ForgeRatesOverride` | 覆盖单队熔炉刷新率与堆叠上限 | `iron_ticks`, `iron_amount`, `iron_cap`, `gold_ticks`, `gold_amount`, `gold_cap`, `emerald_ticks: Option<u64>`, `emerald_amount`, `emerald_cap` |
| `ShopItemDef` | 向现有或自定义分类追加商店物品 | `id`, `category_id`, `display_name`, `item`, `currency`, `cost`, `slot`, `lore`, `team_colored`, `permanent` |
| `ShopCategoryProvider` | 动态自定义商店分页与购买逻辑 | `category(player_uuid, team) -> ShopCategoryDef`、`on_purchase(arena_id, player_uuid, item_id, server)` |
| `TeamUpgradeHandler` | 自定义队伍钻石升级项 | `definition() -> CustomTeamUpgradeDef`、`on_apply(arena_id, team, new_level, team_players, server)` |
| `CustomTrapHandler` | 自定义基地入侵陷阱 | `id()`、`display_name()`、`icon()`、`description()`、`on_trigger(arena_id, owning_team, intruder, team_players, server)` |
| `SpecialItemHandler` | 自定义战术道具交互 | `id()`、`matches_item(&ItemStack)`、`on_use(arena_id, player_uuid, team, location, server) -> Result<bool>` |
| `StatsStorageBackend` | 替换持久化存储（如 SQLite / MySQL / Redis） | `load_stats(uuid, username)`、`save_stats(&BedwarsPlayerStats)`、`top_leaderboard(metric, limit)` |
| `CosmeticHook` | 击杀特效、拆床特效与胜利之舞 | `on_kill_effect(...)`、`on_bed_break_effect(...)`、`on_victory_dance(...)` |
| `ScoreboardProvider` | 覆盖默认的对局侧边栏计分板 | `build_sidebar(snapshot, viewer_uuid, viewer_team, kills, final_kills, beds) -> (String, Vec<String>)` |
| `PlaceholderProvider` | 扩展自定义占位符 | `resolve(player_uuid, placeholder) -> Option<String>` |
| `PartyHook` | 对接外部组队系统（同队分配） | `party_members(leader_or_member)`、`party_leader(member)` |

---

## 5. 完整第三方 BedWars Addon 示例

下面这个独立 Addon 示例串起了四个常见需求：注册自定义商店物品、注册自定义基地陷阱、监听拆床事件，以及接入拆床/胜利特效（`CosmeticHook`）：

```rust
use rustmc_bedwars_api::{
    BedwarsApi, BedwarsBedBreakEvent, CosmeticHook, Currency, CustomTrapHandler, ShopItemDef,
    TeamColor,
};
use rustmc_plugin::{
    declare_plugin, Cancellable, EventPriority, Plugin, PluginContext, PluginMetadata,
    ServerHandle, PLUGIN_API_VERSION,
};
use rustmc_types::{ChatColor, ChatComponent, ItemStack, Location};
use std::sync::Arc;
use uuid::Uuid;

/// 1. 自定义基地陷阱：冰霜陷阱（给入侵者施加缓慢并通知守家队友）
struct FrostTrap;

impl CustomTrapHandler for FrostTrap {
    fn id(&self) -> &str {
        "frost_trap"
    }

    fn display_name(&self) -> &str {
        "§bFrost Trap"
    }

    fn icon(&self) -> ItemStack {
        ItemStack::new(79, 1, 0) // Ice block
    }

    fn description(&self) -> Vec<String> {
        vec!["§7触发后使入侵敌人在 8 秒内获得缓慢效果。".to_string()]
    }

    fn on_trigger(
        &self,
        _arena_id: &str,
        owning_team: TeamColor,
        intruder: Uuid,
        team_players: &[Uuid],
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        // 缓慢效果 (Slowness ID = 2), 等级 II (amplifier = 1), 160 ticks (8 秒)
        server.add_potion_effect(intruder, 2, 1, 160);
        let alert = ChatComponent::text(format!(
            "§b[Frost Trap] {} 队基地触发了冰霜陷阱！",
            owning_team.display_name()
        ));
        for &mate in team_players {
            let _ = server.send_message(mate, alert.clone());
        }
        Ok(())
    }
}

/// 2. 自定义特效钩子：拆床粒子与胜利烟花音效
struct LightningCosmetics;

impl CosmeticHook for LightningCosmetics {
    fn on_kill_effect(
        &self,
        _arena_id: &str,
        _killer: Uuid,
        _victim: Uuid,
        _loc: Location,
        _is_final: bool,
        _server: &dyn ServerHandle,
    ) {
    }

    fn on_bed_break_effect(
        &self,
        _arena_id: &str,
        _breaker: Uuid,
        _team: TeamColor,
        loc: Location,
        server: &dyn ServerHandle,
    ) {
        if let Some(world) = server.player_world(_breaker) {
            server.spawn_particle(&world, 1, loc, (0.5, 0.5, 0.5), 0.1, 25);
        }
    }

    fn on_victory_dance(
        &self,
        _arena_id: &str,
        winners: &[Uuid],
        world: &str,
        server: &dyn ServerHandle,
    ) {
        for &winner in winners {
            if let Some(snap) = server.get_player(winner) {
                server.play_sound_world(world, "fireworks.launch", snap.location, 1.0, 1.0);
            }
        }
    }
}

/// 3. 主 Addon 插件结构体
#[derive(Default)]
pub struct MyBedwarsAddon;

impl Plugin for MyBedwarsAddon {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "my-bedwars-addon".to_string(),
            name: "My BedWars Addon".to_string(),
            version: "0.1.0".to_string(),
            authors: vec!["Addon Author".to_string()],
            description: "Custom BedWars item, trap, bed-break listener & cosmetics".to_string(),
            dependencies: vec!["rustmc-bedwars".to_string()],
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let bw_api = ctx
            .services
            .get::<Arc<dyn BedwarsApi>>()
            .ok_or_else(|| anyhow::anyhow!("BedwarsApi service not found"))?;

        // 向 utility 分类追加自定义商品
        bw_api.register_shop_item(ShopItemDef {
            id: "addon_golden_apple_pack".to_string(),
            category_id: "utility".to_string(),
            display_name: "§6Addon Golden Apple x2".to_string(),
            item: ItemStack::new(322, 2, 0),
            currency: Currency::Gold,
            cost: 5,
            slot: Some(25),
            lore: vec!["§7双倍金苹果组合包".to_string()],
            team_colored: false,
            permanent: false,
        });

        // 注册自定义陷阱与特效钩子
        bw_api.register_trap_handler(Arc::new(FrostTrap));
        bw_api.register_cosmetic_hook(Arc::new(LightningCosmetics));

        // 监听 BedwarsBedBreakEvent
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<BedwarsBedBreakEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() {
                let msg = ChatComponent::text(format!(
                    "[Addon] {} 摧毁了 {} 队的床！",
                    ev.breaker_name,
                    ev.team.display_name()
                ))
                .color(ChatColor::Gold);
                let _ = server.send_message(ev.breaker_uuid, msg);
            }
        });

        Ok(())
    }
}

declare_plugin!(MyBedwarsAddon);
```
