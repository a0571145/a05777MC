# BedWars 扩展开发指南（`a05777mc-bedwars-api`）

[English](../BEDWARS_API.md) | **简体中文**

> 官方示例：[SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md) 中的 [`a05777mc-bwaddons`](../../crates/a05777mc-bwaddons/src/lib.rs) 即基于这套 API 编写。

[`crates/a05777mc-bedwars-api`](../../crates/a05777mc-bedwars-api/src/lib.rs) 是从起床战争引擎抽离出来的纯接口层。第三方 Addon 无需依赖 `a05777mc-bedwars` 实现或 `a05777mc-server` 核心，只需引入 `a05777mc-types`、`a05777mc-plugin` 和 `a05777mc-bedwars-api`，编译速度快得多，同时支持静态链接与 `cdylib` 动态加载。

## 1. 跨 `cdylib` 获取 `BedwarsApi` 服务

`a05777mc-bedwars` 启用时会向 `PluginContext::services` 注册 `Arc<dyn BedwarsApi>`。由于 `ServiceRegistry` 与 `EventBus` 基于类型名、布局与 ABI 指纹而非 `TypeId` 解析类型，独立编译的 `.so`/`.dylib`/`.dll` 也能安全获取同一个服务对象，底层机制见 [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-动态插件的-abi-与卸载安全)。

### 1.1 Addon `Cargo.toml` 模板

```toml
[package]
name = "my-bedwars-addon"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["rlib", "cdylib"]

[dependencies]
a05777mc-types = { path = "../crates/a05777mc-types" }
a05777mc-plugin = { path = "../crates/a05777mc-plugin" }
a05777mc-bedwars-api = { path = "../crates/a05777mc-bedwars-api" }
anyhow = "1"
```

### 1.2 声明依赖并获取服务

```rust
// 在 PluginMetadata 中声明依赖 "a05777mc-bedwars"，保证拓扑排序先启用引擎：
dependencies: vec!["a05777mc-bedwars".to_string()],

// 在 on_enable(ctx) 中取出 Arc<dyn BedwarsApi>：
let bw_api = ctx
    .services
    .get::<Arc<dyn BedwarsApi>>()
    .ok_or_else(|| anyhow::anyhow!("BedwarsApi service not registered"))?;
```

## 2. 全部 17 类 BedWars 事件

事件定义见 [crates/a05777mc-bedwars-api/src/events.rs](../../crates/a05777mc-bedwars-api/src/events.rs)，均通过 `ctx.register_listener::<EventType, _>(priority, ...)` 订阅：

| 事件结构体 | 是否 `Cancellable` | 主要字段 |
| :--- | :--- | :--- |
| `BedwarsPlayerJoinArenaEvent` | **是** | `arena_id`, `player_uuid`, `player_name`, `cancelled` |
| `BedwarsPlayerLeaveArenaEvent` | 否 | `arena_id`, `player_uuid`, `was_spectator` |
| `BedwarsArenaStateChangeEvent` | 否 | `arena_id`, `old_state: ArenaState`, `new_state: ArenaState` |
| `BedwarsGameStartEvent` | 否 | `arena_id`, `mode: BedwarsMode`, `teams: Vec<TeamColor>`, `player_count` |
| `BedwarsGameEndEvent` | 否 | `arena_id`, `winning_team: Option<TeamColor>`, `winners: Vec<Uuid>`, `duration_secs` |
| `BedwarsBedBreakEvent` | **是** | `arena_id`, `team: TeamColor`, `breaker_uuid`, `breaker_name`, `breaker_team`, `cancelled` |
| `BedwarsPlayerKillEvent` | 否 | `arena_id`, `victim_uuid`, `victim_name`, `victim_team`, `killer_uuid`, `killer_name`, `killer_team`, `cause`, `is_final_kill` |
| `BedwarsPlayerRespawnEvent` | 否 | `arena_id`, `player_uuid`, `team: TeamColor`, `spawn_location: Location` |
| `BedwarsTeamEliminatedEvent` | 否 | `arena_id`, `team: TeamColor`, `remaining_teams: Vec<TeamColor>` |
| `BedwarsShopPurchaseEvent` | **是** | `arena_id`, `player_uuid`, `item_id`, `display_name`, `currency`, `cost`, `cancelled` |
| `BedwarsUpgradePurchaseEvent` | **是** | `arena_id`, `player_uuid`, `team`, `upgrade_id`, `new_level`, `diamond_cost`, `cancelled` |
| `BedwarsTrapTriggerEvent` | **是** | `arena_id`, `target_team`, `intruder_uuid`, `trap: TrapType`, `cancelled` |
| `BedwarsGeneratorSpawnEvent` | **是** | `arena_id`, `generator_type`, `team`, `location`, `item: ItemStack`, `cancelled` |
| `BedwarsGeneratorUpgradeEvent` | 否 | `arena_id`, `generator_type`, `new_tier: u8` |
| `BedwarsSpecialItemUseEvent` | **是** | `arena_id`, `player_uuid`, `kind: SpecialItemKind`, `location`, `cancelled` |
| `BedwarsArenaResetEvent` | 否 | `arena_id`, `restored_blocks: usize` |
| `BedwarsReconnectEvent` | **是** | `arena_id`, `player_uuid`, `team: TeamColor`, `cancelled` |

## 3. `BedwarsApi` 方法索引

完整 Trait 定义见 [crates/a05777mc-bedwars-api/src/api.rs](../../crates/a05777mc-bedwars-api/src/api.rs)。

### 3.1 匹配与房间控制

- `join_arena(player_uuid, arena_id)` — 加入指定 ID 的竞技场。
- `join_mode(player_uuid, mode)` — 按 `BedwarsMode`（含 `Custom("4v4")` 与 `Custom("rush")`）匹配最合适的等待房。
- `join_by_prefix(player_uuid, prefix)` — 匹配名称等于 `prefix` 或以 `<prefix>_` 开头的最热门等待/倒计时房间。
- `quick_join(player_uuid)` — 跨全部模式加入当前人数最多的活跃等待房。
- `leave_arena(player_uuid)` — 离开当前竞技场并返回大厅。
- `rejoin_arena(player_uuid)` — 在断线重连宽限期内返回对局。
- `spectate_arena(player_uuid, arena_id)` — 以旁观者身份进入竞技场。
- `force_start(arena_id)` — 忽略最低人数要求强制开局。
- `force_stop(arena_id)` — 强制结束对局并触发方块回滚。

### 3.2 状态与统计查询

- `arenas()` / `get_arena(arena_id)` — 获取全部或单个竞技场的只读快照 `ArenaSnapshot`。
- `online_in_mode(mode)` / `total_playing()` — 统计单模式或全服起床战争在线人数，大厅 NPC 全息直接调用此接口。
- `player_arena(player_uuid)` / `player_team(player_uuid)` — 查询玩家当前所在房间 ID 与队伍颜色。
- `get_stats(player_uuid)` — 读取玩家生涯统计 `BedwarsPlayerStats`，包含胜负、击杀、终杀、拆床、等级、声望、硬币与快捷购买槽位。
- `top_leaderboard(metric, limit)` — 按 `Wins`、`FinalKills`、`BedsBroken`、`Kills`、`Level`、`Winstreak` 或 `Coins` 拉取排行榜。

### 3.3 GUI 打开与动态重载

- `open_item_shop(player_uuid)` — 为局内玩家打开 8 分类物品商店 GUI。
- `open_upgrades_shop(player_uuid)` — 为局内玩家打开团队升级与陷阱 GUI。
- `open_quick_buy_editor(player_uuid)` — 打开个人快捷购买槽位编辑器，局内和大厅均可调用。
- `register_arena(config)` — 运行期动态注册一个新的 `ArenaConfig` 房间。
- `reload_arenas()` — 重新扫描磁盘上的房间 TOML 配置并返回加载成功的房间数。

### 3.4 特殊玩法辅助方法

这组方法最初为实现 `a05777mc-bwaddons` 极速起床提炼，均提供向后兼容的默认实现：

- `register_placed_block(arena_id, pos)` — 将插件代放的方块登记进 `ArenaBlockTracker`，确保局内可破坏且赛后自动回滚。
- `arena_team_beds(arena_id)` — 返回竞技场所有参战队伍的 `(TeamColor, bed_foot, bed_head)` 坐标列表。
- `set_team_forge_rates(arena_id, team, rates)` — 使用 `ForgeRatesOverride` 覆写单队熔炉铁/金/绿宝石的刷新周期、数量与上限。
- `set_team_upgrade_level(arena_id, team, upgrade_id, level)` — 直接设置指定队伍的升级等级，例如将 `"iron_forge"` 设为 `4`。
- `register_arena_shop_item(arena_ids, item)` — 仅向指定房间列表的商店追加商品，不影响常规房间。

## 4. 10 组扩展钩子与核心模型

以下 10 组注册方法与对应 Trait/结构体定义于 [api.rs](../../crates/a05777mc-bedwars-api/src/api.rs)、[extensions.rs](../../crates/a05777mc-bedwars-api/src/extensions.rs) 和 [models.rs](../../crates/a05777mc-bedwars-api/src/models.rs)：

| `BedwarsApi` 注册方法 | Trait / 结构体 | 用途与关键方法/字段 |
| :--- | :--- | :--- |
| `register_shop_item(item)` | `ShopItemDef` | 向现有或自定义分类追加商店商品：`id`、`category_id`、`display_name`、`item`、`currency`、`cost`、`slot`、`lore`、`team_colored`、`permanent` |
| `register_shop_category(provider)` | `ShopCategoryProvider` | 动态自定义商店分页与购买逻辑：`category(player_uuid, team)`、`on_purchase(...)` |
| `register_team_upgrade(handler)` | `TeamUpgradeHandler` | 扩展队伍钻石升级项：`definition()`、`on_apply(arena_id, team, new_level, team_players, server)` |
| `register_trap_handler(handler)` | `CustomTrapHandler` | 扩展基地入侵陷阱：`id()`、`display_name()`、`icon()`、`description()`、`on_trigger(...)` |
| `register_special_item_handler(handler)` | `SpecialItemHandler` | 扩展战术道具交互：`id()`、`matches_item(&ItemStack)`、`on_use(...) -> Result<bool>` |
| `register_cosmetic_hook(hook)` | `CosmeticHook` | 挂接击杀、拆床特效与胜利之舞：`on_kill_effect`、`on_bed_break_effect`、`on_victory_dance` |
| `register_scoreboard_provider(provider)` | `ScoreboardProvider` | 覆盖默认对局侧边栏：`build_sidebar(...) -> (String, Vec<String>)` |
| `register_placeholder_provider(provider)` | `PlaceholderProvider` | 扩展自定义占位符：`resolve(player_uuid, placeholder) -> Option<String>` |
| `set_party_hook(hook)` | `PartyHook` | 对接外部组队系统实现同队分配：`party_members(...)`、`party_leader(...)` |
| `set_stats_storage(backend)` | `StatsStorageBackend` | 替换默认 JSON 持久化为 SQLite/MySQL/Redis：`load_stats`、`save_stats`、`top_leaderboard` |

此外，配合 `set_team_forge_rates` 使用的 `ForgeRatesOverride` 包含 `iron_ticks`/`iron_amount`/`iron_cap`、`gold_ticks`/`gold_amount`/`gold_cap` 以及 `emerald_ticks: Option<u64>`/`emerald_amount`/`emerald_cap`。

## 5. 完整第三方 Addon 示例

下面的示例演示了注册自定义商店商品、自定义基地陷阱、监听拆床事件以及接入拆床与胜利特效：

```rust
use a05777mc_bedwars_api::{
    BedwarsApi, BedwarsBedBreakEvent, CosmeticHook, Currency, CustomTrapHandler, ShopItemDef,
    TeamColor,
};
use a05777mc_plugin::{
    declare_plugin, Cancellable, EventPriority, Plugin, PluginContext, PluginMetadata,
    ServerHandle, PLUGIN_API_VERSION,
};
use a05777mc_types::{ChatColor, ChatComponent, ItemStack, Location};
use std::sync::Arc;
use uuid::Uuid;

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
        breaker: Uuid,
        _team: TeamColor,
        loc: Location,
        server: &dyn ServerHandle,
    ) {
        if let Some(world) = server.player_world(breaker) {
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
            dependencies: vec!["a05777mc-bedwars".to_string()],
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let bw_api = ctx
            .services
            .get::<Arc<dyn BedwarsApi>>()
            .ok_or_else(|| anyhow::anyhow!("BedwarsApi service not found"))?;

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

        bw_api.register_trap_handler(Arc::new(FrostTrap));
        bw_api.register_cosmetic_hook(Arc::new(LightningCosmetics));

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
