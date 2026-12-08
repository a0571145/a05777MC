# RustMC 插件开发教程（Plugin SDK）

`rustmc-plugin`（[crates/rustmc-plugin/src/lib.rs](../crates/rustmc-plugin/src/lib.rs)）是 RustMC 的插件开发接口层。同一份插件代码可以作为普通 `rlib` 静态编进服务端或测试程序，也可以编成动态共享库（`cdylib`：`.so` / `.dylib` / `.dll`）丢进 `plugins/` 目录加载。

---

## 1. 核心架构与生命周期

### 1.1 `Plugin` Trait、`PluginMetadata` 与 `PLUGIN_API_VERSION`

每个插件都需要实现 `rustmc_plugin::Plugin`（要求 `Send + Sync`）：

```rust
pub const PLUGIN_API_VERSION: u32 = 1;

pub struct PluginMetadata {
    pub id: String,                // 唯一插件 ID，不能为空
    pub name: String,              // 展示名称
    pub version: String,           // 版本号
    pub authors: Vec<String>,      // 作者列表
    pub description: String,       // 插件描述
    pub dependencies: Vec<String>, // 依赖的其他插件 ID（由拓扑排序保证初始化顺序）
    pub api_version: u32,          // 必须等于 PLUGIN_API_VERSION (1)
}

pub trait Plugin: Send + Sync {
    fn metadata(&self) -> PluginMetadata;

    fn on_load(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        Ok(())
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()>;

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        Ok(())
    }
}
```

### 1.2 加载顺序与回滚

`PluginManager` 按以下 5 个阶段管理插件生命周期：

1. **发现与校验**：通过 `register_static`、`load_dynamic_file` 或 `load_directory` 收集插件，检查 `id` 非空、不重复，且 `api_version == PLUGIN_API_VERSION`。
2. **依赖拓扑排序（`resolve_dependencies`）**：依赖项先于依赖方加载；出现缺失依赖或循环依赖会立刻报错中止启动。
3. **加载（`on_load`）**：按拓扑正序依次调用 `on_load(&ctx)`。
4. **启用（`on_enable`）**：按拓扑正序依次调用 `on_enable(&ctx)`。如果某个插件启用失败，会自动按逆序回滚调用前面已启用插件的 `on_disable`。
5. **卸载（`on_disable`）**：关服时按启用**逆序**调用 `on_disable(&ctx)`，随后自动清理该插件注册的事件监听器（`events.unregister_plugin`）、指令（`commands.unregister_plugin`）、定时任务（`scheduler.cancel_plugin`）和跨库服务（`services.unregister_plugin`）。

### 1.3 `PluginContext` 与跨 `cdylib` 服务注册表（`ServiceRegistry`）

`PluginContext` 把插件运行期需要的所有句柄打包在一起：
- `plugin_id: String` — 当前插件 ID
- `data_dir: PathBuf` — 专属数据目录（`<plugins_data_root>/<plugin_id>`）
- `server: Arc<dyn ServerHandle>` — 服务端状态查询与操作接口
- `events: Arc<EventBus>` — 事件总线
- `commands: Arc<CommandRegistry>` — 指令注册表
- `scheduler: Arc<TaskScheduler>` — 20 TPS 调度器
- `permissions: Arc<dyn PermissionProvider>` — 权限管理器
- `bungee: BungeeApi` — BungeeCord 代理交互封装
- `services: Arc<ServiceRegistry>` — 跨动态库服务注册表（例如获取 `Arc<dyn BedwarsApi>`）

常用快捷方法：`ctx.register_listener(...)`、`ctx.register_command(...)`、`ctx.schedule_later(...)`、`ctx.schedule_timer(...)`。

#### 跨动态库共享服务（`ServiceRegistry`）

在 Rust 里把 `TypeId::of::<T>()` 跨 `.so` 边界拿来查表几乎一定会踩坑——只要宿主和动态库触发了不同的 Cargo feature unification，同一个结构体就能算出两个完全不一样的 SVH 哈希。因此 `ServiceRegistry` 和 `EventBus` 都改用 `(type_name::<T>(), size_of::<T>(), align_of::<T>())` 结合 ABI 指纹作为索引键：

```rust
// 服务提供方（例如 rustmc-bedwars）在 on_enable 注册：
let api: Arc<dyn BedwarsApi> = Arc::clone(&manager) as Arc<dyn BedwarsApi>;
ctx.services.register_scoped(&ctx.plugin_id, api);

// 服务消费方（需在 metadata.dependencies 中声明依赖）直接获取：
if let Some(bw) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
    let count = bw.arenas().len();
    tracing::info!(arenas = count, "Hooked into BedWars API");
}
```

常用方法：`register`、`register_scoped`（卸载时自动移除）、`get`、`remove`、`contains`、`unregister_plugin`（完整扩展实战见 [BEDWARS_API.md](./BEDWARS_API.md)）。

---

## 2. 静态插件 vs. 动态 `cdylib` 插件

### 2.1 动态插件

在插件的 `Cargo.toml` 里声明 `crate-type = ["rlib", "cdylib"]`（或仅 `["cdylib"]`），引入 `rustmc-plugin` 和 `rustmc-types`：

```toml
[package]
name = "my-rustmc-plugin"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["rlib", "cdylib"]

[dependencies]
rustmc-types = { path = "../crates/rustmc-types" }
rustmc-plugin = { path = "../crates/rustmc-plugin" }
anyhow = "1"
tracing = "0.1"
```

在 `src/lib.rs` 中让插件类型实现 `Default + Plugin`，并在文件末尾调用 **`declare_plugin!`** 导出 C ABI 符号：

```rust
use rustmc_plugin::{declare_plugin, Plugin, PluginContext, PluginMetadata, PLUGIN_API_VERSION};

#[derive(Default)]
pub struct MyPlugin;

impl Plugin for MyPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "my-plugin".to_string(),
            name: "My Plugin".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["You".to_string()],
            description: "My custom RustMC plugin".to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        tracing::info!("my-plugin enabled!");
        Ok(())
    }
}

declare_plugin!(MyPlugin);
```

`declare_plugin!` 会生成 4 个 `#[no_mangle] pub extern "C"` 导出函数：
- `rustmc_plugin_api_version() -> u32`
- `rustmc_plugin_abi_fingerprint() -> u64`（由 `rustmc-plugin/build.rs` 结合 `rustc` 版本、编译配置与 SDK ABI 源码哈希算出，防止误载 ABI 不匹配的共享库导致未定义行为）
- `rustmc_create_plugin() -> *mut c_void`（构造双层装箱 `Box<Box<dyn Plugin>>`）
- `rustmc_destroy_plugin(ptr: *mut c_void)`（安全释放插件实例）

编译后放入 `plugins/` 目录：

```bash
cargo build --release -p my-rustmc-plugin
mkdir -p plugins
# Linux (.so) / macOS (.dylib) / Windows (.dll)
cp target/release/libmy_rustmc_plugin.so plugins/
```

当 `server.toml` 中 `[plugins] enabled = true` 时，服务端启动会自动扫描 `plugins.directory` 下匹配当前平台 `std::env::consts::DLL_EXTENSION` 的共享库。仓库自带的全部 **7 个内置插件**（`rustmc-example-plugin`、`rustmc-bedwars`、`rustmc-lobby`、`rustmc-bwaddons`、`rustmc-killtitle`、`rustmc-owner-announcer`、`rustmc-skins`）也都按这种双模式构建，可以直接编出 `.so` 替换内置兜底实例（详见 [SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md)）。

### 2.2 静态插件

如果在自定义服务端或单元测试里直接链接插件，不需要生成动态库，直接调用即可：

```rust
manager.register_static(Box::new(MyPlugin::default()))?;
```

---

## 3. 事件系统（`EventBus`）

`EventBus` 是线程安全的同步事件总线，采用 `EventKey`（`type_name::<E>()` + `(size_of::<E>(), align_of::<E>())` + ABI 指纹）进行跨库类型匹配。

### 3.1 优先级（`EventPriority`）与可取消事件（`Cancellable`）

监听器按优先级从低到高依次触发，同优先级内遵循注册顺序（FIFO）：
1. `EventPriority::Lowest` (`0`)
2. `EventPriority::Low` (`1`)
3. `EventPriority::Normal` (`2`，默认)
4. `EventPriority::High` (`3`)
5. `EventPriority::Highest` (`4`)
6. `EventPriority::Monitor` (`5`，只观测最终结果，不要在这里改状态或取消事件)

对实现 `Cancellable` 的事件，可调用 `ev.is_cancelled()` / `ev.set_cancelled(true)` 决定是否放行。`EventBus::fire` 取出监听器快照后就会先释放读锁，所以在回调内部嵌套派发事件、注册或注销监听器不会发生死锁。

### 3.2 全部 26 类内置系统事件

| 事件结构体 | 是否 `Cancellable` | 主要字段 |
| --- | --- | --- |
| `ServerPingEvent` | 否 | `motd`, `max_players`, `online_players`, `protocol_version`, `version_name`, `remote_addr` |
| `PlayerPreLoginEvent` | 是 | `profile`, `remote_addr`, `bungee_forwarded`, `kick_reason`, `cancelled` |
| `PlayerJoinEvent` | 否 | `uuid`, `username`, `join_message` |
| `PlayerQuitEvent` | 否 | `uuid`, `username`, `quit_message` |
| `PlayerChatEvent` | 是 | `uuid`, `username`, `message`, `formatted`, `cancelled` |
| `PlayerCommandPreprocessEvent` | 是 | `uuid`, `username`, `command_line`, `cancelled` |
| `PlayerMoveEvent` | 是 | `uuid`, `from`, `to`, `cancelled` |
| `BlockBreakEvent` | 是 | `uuid`, `pos`, `previous_state`, `cancelled` |
| `BlockPlaceEvent` | 是 | `uuid`, `pos`, `placed_against`, `new_state`, `cancelled` |
| `PluginMessageEvent` | 是 | `uuid`, `channel`, `data`, `cancelled` |
| `ServerTickEvent` | 否 | `tick` |
| `PlayerInteractEntityEvent` | 是 | `uuid`, `target_entity_id`, `is_attack`, `npc_id`, `cancelled` |
| `PlayerInteractEvent` | 是 | `uuid`, `item`, `clicked_block`, `face`, `is_right_click`, `cancelled` |
| `InventoryClickEvent` | 是 | `uuid`, `window_id`, `slot`, `button`, `mode`, `clicked_item`, `cancelled` |
| `InventoryCloseEvent` | 否 | `uuid`, `window_id` |
| `PlayerDamageEvent` | 是 | `uuid`, `attacker`, `damage`, `cause: DamageCause`, `cancelled` |
| `PlayerDeathEvent` | 否 | `uuid`, `killer`, `cause: DamageCause`, `death_message`, `keep_inventory` |
| `PlayerRespawnEvent` | 否 | `uuid`, `respawn_world`, `respawn_location` |
| `PlayerWorldChangeEvent` | 否 | `uuid`, `from_world`, `to_world` |
| `PlayerPickupItemEvent` | 是 | `uuid`, `entity_id`, `item`, `cancelled` |
| `PlayerDropItemEvent` | 是 | `uuid`, `slot`, `item`, `cancelled` |
| `PlayerItemConsumeEvent` | 是 | `uuid`, `slot`, `item`, `cancelled` |
| `PlayerShootBowEvent` | 是 | `uuid`, `force`, `arrow_speed`, `cancelled` |
| `EntityDismountEvent` | 是 | `passenger_uuid`, `vehicle_uuid`, `cancelled` |
| `AnticheatViolationEvent` | 是 | `uuid`, `username`, `check_name`, `vl`, `max_vl`, `detail`, `cancelled` |
| `AnticheatPunishEvent` | 是 | `uuid`, `username`, `check_name`, `vl`, `action`, `cancelled` |

> `DamageCause` 枚举包含 `Melee`、`Projectile`、`Explosion`、`Void`、`Fall`、`Fire`、`Mob`、`Custom`。在这 **26 类**内置系统事件之外，`rustmc-bedwars-api` 还通过同一条 `EventBus` 派发 **17 类** BedWars 专属事件（见 [BEDWARS_API.md](./BEDWARS_API.md)）。

### 3.3 自定义插件事件

任何满足 `'static + Send + Sync` 的结构体都会自动实现 `Event` 标记 Trait，无需额外派生宏：

```rust
#[derive(Clone, Debug)]
struct CustomScoreEvent {
    player: String,
    delta: i32,
}

ctx.register_listener::<CustomScoreEvent, _>(EventPriority::Normal, |ev| {
    ev.delta += 1;
});

let mut ev = CustomScoreEvent { player: "Steve".into(), delta: 5 };
ctx.events.fire(&mut ev);
```

---

## 4. 指令系统与权限检查

### 4.1 注册指令（`CommandHandler` & `CommandSpec`）

```rust
use rustmc_plugin::{CommandContext, CommandHandler, CommandSpec};
use rustmc_types::{ChatColor, ChatComponent};

struct GreetCommand;

impl CommandHandler for GreetCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "greet".to_string(),
            aliases: vec!["hi".to_string()],
            description: "向玩家打招呼".to_string(),
            usage: "/greet [name]".to_string(),
            permission: Some("myplugin.cmd.greet".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let who = ctx.args.first().map(String::as_str).unwrap_or("world");
        ctx.reply(ChatComponent::text(format!("Hello, {who}!")).color(ChatColor::Green));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
        ["Alex", "Notch", "Steve"]
            .into_iter()
            .filter(|name| name.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase()))
            .map(str::to_owned)
            .collect()
    }
}

// 在 Plugin::on_enable 中注册：
ctx.register_command(std::sync::Arc::new(GreetCommand));
```

- `CommandRegistry::dispatch` 会去掉前导 `'/'`，按大小写不敏感匹配主指令或别名，校验权限后构造 `CommandContext`（`ctx.sender` 为 `CommandSender::Console` 或 `CommandSender::Player { uuid, name }`）。
- `CommandRegistry::tab_complete` 在输入指令名阶段自动补全当前发送者有权限的指令和别名；进入参数段后委托给 `CommandHandler::tab_complete`。

### 4.2 权限与通配符（`DefaultPermissionManager`）

- **控制台与 OP（`add_op(uuid)`）**：默认拥有全部权限。
- **精确节点**：如 `"rustmc.admin.kick"`。
- **全局通配符**：`"*"` 匹配全部节点。
- **前缀通配符**：`"prefix.*"` 匹配 `"prefix"` 本身及其以 `"prefix."` 开头的所有子节点（`"rustmc.admin.*"` 会匹配 `"rustmc.admin.kick"` 和 `"rustmc.admin.ban.temp"`，但不会误命中 `"rustmc.admin_extra.foo"`）。

---

## 5. Tick 调度器（`TaskScheduler`）

调度器跟主循环同步推进（20 TPS，1 秒 = 20 ticks）。`TaskScheduler::tick` 在执行任务回调前会先放开内部互斥锁，因此在回调里新增任务或取消自身都不会死锁：

```rust
// 延迟 40 ticks（2 秒）执行一次
let once_id = ctx.schedule_later(40, |server| {
    server.broadcast(ChatComponent::text("2 秒已到！"));
});

// 延迟 20 ticks 后每 20 ticks 重复一次（period_ticks 为 0 时会被钳制为 1）
let timer_id = ctx.schedule_timer(20, 20, |server| {
    tracing::debug!(tps = server.tps(), "periodic check");
});

// 取消任务（也支持在回调内部取消）
ctx.scheduler.cancel(once_id);
```

---

## 6. `ServerHandle` 与 `BungeeApi` 常用接口

`ServerHandle` 把插件需要用到的服务端操作收拢在了一张线程安全的 Trait 上：

- **玩家查询与快照（`PlayerSnapshot`）**：`online_players()`、`get_player(uuid)`、`get_player_by_name(name)`（包含 `entity_id`、`uuid`、`username`、`location`、`gamemode`、`ping`、`bungee_forwarded`、`remote_addr`、`world`、`protocol_version`、`version_name`、`health`、`food`、`held_slot`、`invisible`）。
- **消息与标题**：`send_message(uuid, msg)`、`send_action_bar(uuid, msg)`、`send_title(uuid, title, subtitle, fade_in, stay, fade_out)`、`broadcast(msg)`、`send_console_message(msg)`。
- **基础控制**：`kick_player(uuid, reason)`、`teleport_player(uuid, location)`、`set_gamemode(uuid, gamemode)`、`send_plugin_message(uuid, channel, data)`。
- **多世界**：`world_names()`、`player_world(uuid)`、`load_world(name, dir, generator)`、`load_world_readonly(...)`、`transfer_player_world(uuid, world, location)`、`world_spawn_location` / `set_world_spawn_location`、`get_block` / `get_block_in`、`set_block` / `set_block_in`、`set_blocks_batch(world, blocks)`。
- **背包与箱子 GUI**：`set_player_slot`、`get_player_slot`、`get_player_inventory`、`clear_inventory`、`give_item`、`open_chest_gui`、`update_chest_gui`、`close_window`。
- **战斗、药水、音效与特效**：`set_health`、`damage_player`、`apply_velocity`、`apply_velocity_with_grace`、`set_invisible`、`set_player_hidden`、`add_potion_effect` / `remove_potion_effect` / `clear_potion_effects`、`play_sound` / `play_sound_world`、`spawn_particle`、`spawn_explosion`。
- **计分板与 Tablist**：`set_sidebar_scoreboard`、`clear_sidebar_scoreboard`、`set_tablist_team`、`remove_tablist_team_entry`、`set_tablist_header_footer`。
- **实时皮肤刷新**：`set_player_skin(uuid, value, signature)`、`clear_player_skin(uuid)`、`get_player_skin(uuid)`（全版本 `1.8.9–26.4+` 同步刷新其他观察者与玩家本人客户端，不触发世界切换或重生事件）。
- **实体骑乘与持久容器**：`set_passenger`、`eject_passenger`、`get_passenger`、`get_vehicle`、`deposit_to_chest`、`deposit_to_ender_chest`、`open_world_chest`、`open_ender_chest`、`clear_world_containers`、`clear_player_ender_chest`。
- **虚拟实体 / NPC / 全息图 / 掉落物**：`spawn_npc(NpcSpec)`、`despawn_npc`、`update_npc_look`、`spawn_hologram(HologramSpec)`、`update_hologram`、`despawn_hologram`、`spawn_dropped_item`、`despawn_entity`、`spawn_mob`。
- **跨版本与反作弊联动**：`player_protocol_version(uuid)`、`player_version_name(uuid)`、`anticheat_exempt_ticks(uuid, ticks)`、`anticheat_movement_exempt_ticks`、`anticheat_register_knockback(uuid, vx, vy, vz)`、`notify_block_placed_for_anticheat`。
- **服务端状态与生命周期**：`world_time`、`set_world_time`、`tps`、`save_world`、`request_shutdown`、`loaded_plugins`、`config`、`server_version`。

`BungeeApi` 封装了全部 `"BungeeCord"` 子通道（细节见 [BUNGEECORD.md](./BUNGEECORD.md)）：
- `connect_player` / `connect_other`
- `request_ip` / `request_player_count` / `request_player_list` / `request_servers` / `request_current_server`
- `send_proxy_message` / `forward` / `forward_to_player`
- `request_uuid` / `request_uuid_other` / `request_server_ip` / `kick_proxy_player`

---

## 7. `rustmc-example-plugin` 示例走读与单元测试

### 7.1 示例插件拆解

[crates/rustmc-example-plugin/src/lib.rs](../crates/rustmc-example-plugin/src/lib.rs) 展示了事件、指令、调度器和代理通信的最小组合：
1. **事件监听**：
   - `PlayerJoinEvent`（`Normal`）：定制入服提示（`{} 加入了服务器！`），向玩家发送中文欢迎消息和 `欢迎光临！` 标题。
   - `BlockBreakEvent`（`High`）：`ev.pos.y <= 4` 时取消事件并提示 `"基岩层受保护，无法破坏！"`。
   - `PluginMessageEvent`（`Normal`）：在未取消且通道为 `BUNGEECORD_CHANNEL` 时调用 `parse_bungee_response(&ev.data)` 解析 `GetServer`、`GetServers`、`PlayerCount`、`Ip` 响应，仅向执行过 `/bcinfo` 且具备 `rustmc.command.bungee` 权限的玩家或控制台回显。
2. **指令注册**：
   - `/hub [server]`（别名 `/lobby`）：带参数 Tab 补全，调用 `ctx.bungee.connect_player(*uuid, target)`（注意当主大厅插件 `rustmc-lobby` 同时启用时，由 `rustmc-lobby` 单独注册的 `/hub` 负责回主大厅）。
   - `/bcinfo`（别名 `/bungeeinfo`，需 `rustmc.command.bungee` 权限）：向代理发送 `GetServer` 与 `GetServers` 查询。
   - `/welcome [text]`：发送带 `ClickEvent::suggest_command` 与 `HoverEvent::show_text` 的富文本聊天横幅。
3. **定时心跳**：`ctx.schedule_timer(20, 20, ...)` 每秒递增 `AtomicU64` 计数并记录 `tracing::debug!` 日志。
4. **双模式导出**：文件末尾调用 `declare_plugin!(ExamplePlugin);`，可静态链接也可编译为 `.so`。

### 7.2 使用 `MockServerHandle` 写单元测试

写插件逻辑时没必要每次都起一整套 TCP 服务器。`rustmc_plugin::testing::MockServerHandle` 会在内存里记下所有发往服务端的调用（`sent_messages()`、`sent_titles()`、`plugin_messages()`、`console_messages()`、`kicks()`、`teleports()`、`gamemode_changes()`、`skin_changes()`、`save_count()`、`is_shutdown_requested()` 等）：

```rust
use rustmc_plugin::testing::MockServerHandle;
use rustmc_plugin::{
    PlayerJoinEvent, PluginManager, ServerHandle, Uuid,
};
use std::sync::Arc;

#[test]
fn test_my_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockServerHandle::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;

    let mut manager = PluginManager::new();
    // 静态测试：manager.register_static(Box::new(ExamplePlugin::default())).unwrap();
    // 动态库测试：manager.load_dynamic_file(Path::new("target/debug/librustmc_example_plugin.so")).unwrap();
    manager.register_static(Box::new(ExamplePlugin::default())).unwrap();
    manager.enable_all(dir.path(), Arc::clone(&server)).unwrap();

    let alice = Uuid::new_v4();
    let mut join = PlayerJoinEvent {
        uuid: alice,
        username: "Alice".to_string(),
        join_message: None,
    };
    manager.events().fire(&mut join);
    assert_eq!(mock.sent_messages().len(), 1);
    assert_eq!(mock.sent_titles().len(), 1);

    // 手动推进一次调度器 Tick
    manager.scheduler().tick(20, mock.as_ref());
    assert_eq!(mock.console_messages().len(), 1);

    manager.disable_all();
}
```

---

## 8. 动态插件 ABI 安全注意事项

Rust 目前不保证跨编译器版本或编译参数的二进制 ABI 兼容，因此编译和分发 `cdylib` 插件时请留意三条硬约束：

1. **必须匹配 `rustc` 版本、编译配置与 SDK**：动态库 `.so` / `.dylib` / `.dll` 要和宿主 `rustmc-server` 使用完全相同的工具链、构建 Profile 和 Workspace SDK 编译。`PluginManager::load_dynamic_file` 在创建实例前会同时核验 `rustmc_plugin_api_version() == PLUGIN_API_VERSION` 与 `rustmc_plugin_abi_fingerprint() == RUSTMC_ABI_FINGERPRINT`（覆盖 `rustc --version`、优化/调试/panic 配置及 `rustmc-plugin`/`rustmc-types` 的 ABI 源码哈希），不匹配会在实例化前直接拒绝加载。
2. **为什么不调用 `dlclose`（`PINNED_LIBRARIES`）**：卸载插件时，`PluginManager::disable_all` 会按启用逆序调 `on_disable`，撤掉事件/指令/调度器/服务注册并经 `DrainGate` 等在途回调归零，再调用 `rustmc_destroy_plugin` 释放插件堆对象。但底层 `libloading::Library` 句柄会被故意保存在进程级 `PINNED_LIBRARIES` 中直到进程结束——只要某个跨库 `Arc`、线程局部存储析构器或异步回调哪怕晚释放了一微秒，提前 `dlclose` 把代码段卸出内存就会立刻段错误，常驻映射到进程退出是最稳妥的选择。
3. **不要在静态全局变量里长期持有跨库指针**：插件应始终通过 `PluginContext` 传入的句柄交互，并在 `on_disable` 里把自建的后台线程或外部连接清理干净。
