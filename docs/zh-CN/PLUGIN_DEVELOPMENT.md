# 插件开发教程（Plugin SDK）

[English](../PLUGIN_DEVELOPMENT.md) | **简体中文**

`a05777mc-plugin`（[crates/a05777mc-plugin/src/lib.rs](../../crates/a05777mc-plugin/src/lib.rs)）是 a05777MC 的插件开发接口层。同一份插件代码既可以作为普通 `rlib` 静态链接进服务端或测试程序，也可以编成动态共享库（`.so` / `.dylib` / `.dll`）放进 `plugins/` 目录加载。

## 1. 核心架构与生命周期

### 1.1 `Plugin` Trait 与 `PluginMetadata`

每个插件都需要实现 `Send + Sync` 的 `a05777mc_plugin::Plugin`：

```rust
pub const PLUGIN_API_VERSION: u32 = 1;

pub struct PluginMetadata {
    pub id: String,                // 唯一插件 ID，不能为空
    pub name: String,              // 展示名称
    pub version: String,           // 版本号
    pub authors: Vec<String>,      // 作者列表
    pub description: String,       // 插件描述
    pub dependencies: Vec<String>, // 依赖的其他插件 ID，拓扑排序保证初始化顺序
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

`PluginManager` 按五个阶段管理插件生命周期：

1. **发现与校验**：收集静态注册与目录扫描到的插件，校验 `id` 非空不重复且 `api_version == PLUGIN_API_VERSION`。
2. **依赖拓扑排序**：先启用被依赖插件；遇到缺失依赖或循环依赖时直接报错中止启动。
3. **加载**：按拓扑正序依次调用 `on_load(&ctx)`。
4. **启用**：按拓扑正序依次调用 `on_enable(&ctx)`；若中途某个插件失败，则自动按逆序回滚调用已启用插件的 `on_disable`。
5. **卸载**：关服时按启用逆序调用 `on_disable`，随后自动注销该插件绑定的监听器、指令、定时任务与跨库服务。

### 1.3 `PluginContext` 与跨库服务注册

`PluginContext` 把插件运行期需要交互的服务端能力封装在一起：

| 字段 | 类型 | 作用 |
| :--- | :--- | :--- |
| `plugin_id` | `String` | 当前插件的唯一 ID，用于隔离作用域资源。 |
| `data_dir` | `PathBuf` | 当前插件专属的数据持久化目录 `<plugins_data_root>/<plugin_id>`。 |
| `server` | `Arc<dyn ServerHandle>` | 查询在线玩家、操作世界方块、背包 GUI、计分板与语言设置的主句柄。 |
| `events` | `Arc<EventBus>` | 订阅与派发系统事件及自定义插件事件。 |
| `commands` | `Arc<CommandRegistry>` | 注册指令处理器与 Tab 补全。 |
| `scheduler` | `Arc<TaskScheduler>` | 在 20 TPS 主循环中安排延迟或周期任务。 |
| `permissions` | `Arc<dyn PermissionProvider>` | 查询玩家权限节点与 OP 状态。 |
| `bungee` | `BungeeApi` | 向 BungeeCord/Waterfall 代理发送跨服与查询消息。 |
| `services` | `Arc<ServiceRegistry>` | 向其他静态或 `cdylib` 插件暴露和查找共享服务（`BedwarsApi`、`AuthApi`、`LobbyApi`、`DuelsApi`、`SkywarsApi`、`SocialApi`、`ModerationApi`、`ReplayApi`）。 |

上下文另提供四个常用快捷方法：`ctx.register_listener`、`ctx.register_command`、`ctx.schedule_later` 和 `ctx.schedule_timer`，会自动绑定当前 `plugin_id` 以便卸载时自动清理。

`ServiceRegistry` 不依赖跨动态库不稳定的 `TypeId`，完整跨库类型解析原理见 [第 8 节](#8-动态插件的-abi-与卸载安全)。服务提供方与消费方典型用法如下（扩展实战见 [BEDWARS_API.md](./BEDWARS_API.md)）：

```rust
// 提供方（如 a05777mc-bedwars）在 on_enable 中注册，卸载时自动移除：
let api: Arc<dyn BedwarsApi> = Arc::clone(&manager) as Arc<dyn BedwarsApi>;
ctx.services.register_scoped(&ctx.plugin_id, api);

// 消费方（在 metadata.dependencies 中声明依赖）直接获取：
if let Some(bw) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
    tracing::info!(arenas = bw.arenas().len(), "Hooked into BedWars API");
}
```

## 2. 静态插件与动态 `cdylib` 插件

### 2.1 动态插件

在插件的 `Cargo.toml` 中声明 `crate-type = ["rlib", "cdylib"]`，引入 `a05777mc-types` 与 `a05777mc-plugin`：

```toml
[package]
name = "my-a05777mc-plugin"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["rlib", "cdylib"]

[dependencies]
a05777mc-types = { path = "../crates/a05777mc-types" }
a05777mc-plugin = { path = "../crates/a05777mc-plugin" }
anyhow = "1"
tracing = "0.1"
```

在 `src/lib.rs` 中实现 `Default + Plugin`，并在末尾调用 `declare_plugin!` 导出 4 个 C ABI 入口符号（API 版本、ABI 指纹、构造与销毁函数）：

```rust
use a05777mc_plugin::{declare_plugin, Plugin, PluginContext, PluginMetadata, PLUGIN_API_VERSION};

#[derive(Default)]
pub struct MyPlugin;

impl Plugin for MyPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "my-plugin".to_string(),
            name: "My Plugin".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["You".to_string()],
            description: "My custom plugin".to_string(),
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

编译后将共享库复制到 `plugins/` 目录即可由服务端自动发现：

```bash
cargo build --release -p my-a05777mc-plugin
mkdir -p plugins
cp target/release/libmy_a05777mc_plugin.so plugins/
```

仓库内置的全部 13 个官方插件（`a05777mc-auth`、`a05777mc-bedwars`、`a05777mc-bwaddons`、`a05777mc-duels`、`a05777mc-example-plugin`、`a05777mc-killtitle`、`a05777mc-lobby`、`a05777mc-moderation`、`a05777mc-owner-announcer`、`a05777mc-replay`、`a05777mc-skins`、`a05777mc-skywars`、`a05777mc-social`，中英统一短名称 `Auth`、`BedWars`、`BedWarsAddons`、`Duels`、`ExamplePlugin`、`KillTitle`、`Lobby`、`Moderation`、`OwnerAnnouncer`、`Replay`、`Skins`、`SkyWars`、`Social`）均采用同一套 `rlib` + `cdylib` 双模式构建，打包命令见 [README.zh-CN.md](../../README.zh-CN.md#2-编译并加载全部-13-个动态插件)。

### 2.2 静态插件

在自定义服务端或单元测试里直接链接插件时，调用 `register_static` 即可：

```rust
manager.register_static(Box::new(MyPlugin::default()))?;
```

## 3. 事件系统

`EventBus` 是线程安全的同步事件总线，采用与 `ServiceRegistry` 相同的跨库类型解析方式（详见 [第 8 节](#8-动态插件的-abi-与卸载安全)）。

### 3.1 优先级与可取消事件

监听器按 `Lowest` → `Low` → `Normal`（默认）→ `High` → `Highest` → `Monitor` 依次执行，同优先级按注册顺序触发。`Monitor` 仅用于只读观测最终结果，不要在其中修改状态或取消事件。实现 `Cancellable` 的事件可通过 `ev.is_cancelled()` 与 `ev.set_cancelled(true)` 拦截；`EventBus::fire` 在调用回调前会释放内部读锁，允许回调内嵌套派发或注册监听器。

### 3.2 全部 27 类内置系统事件

| 事件结构体 | 可取消 | 主要字段 |
| :--- | :--- | :--- |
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
| `PlayerAuthSuccessEvent` | 否 | `uuid`, `username`, `resumed_session` |

> `DamageCause` 包含 `Melee`、`Projectile`、`Explosion`、`Void`、`Fall`、`Fire`、`Mob`、`Custom`。除此之外，`a05777mc-bedwars-api` 还通过同一条总线派发 17 类 BedWars 专属事件，见 [BEDWARS_API.md](./BEDWARS_API.md)。

### 3.3 自定义事件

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

## 4. 指令系统与权限检查

### 4.1 注册指令

```rust
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSpec};
use a05777mc_types::{ChatColor, ChatComponent};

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

ctx.register_command(std::sync::Arc::new(GreetCommand));
```

`CommandRegistry::dispatch` 会自动去除前导 `'/'`、按大小写不敏感匹配主指令或别名，校验权限后交由 `execute` 处理；指令名阶段的 Tab 补全只返回发送者有权限的指令，参数段委托给 `tab_complete`。

### 4.2 权限通配符

`DefaultPermissionManager` 支持四类规则：控制台与 OP 默认拥有全部权限；精确节点（如 `"a05777mc.admin.kick"`）；全局通配符 `"*"`；以及前缀通配符 `"prefix.*"`——匹配 `"prefix"` 本身及其以 `"prefix."` 开头的所有子节点，不会误命中 `"prefix_extra.foo"`。

## 5. Tick 调度器

`TaskScheduler` 与 20 TPS 主循环同步推进，执行回调前会释放内部互斥锁，因此回调内安全支持注册或取消任务：

```rust
// 延迟 40 ticks（2 秒）执行一次
let once_id = ctx.schedule_later(40, |server| {
    server.broadcast(ChatComponent::text("2 秒已到！"));
});

// 延迟 20 ticks 后每 20 ticks 重复一次
let timer_id = ctx.schedule_timer(20, 20, |server| {
    tracing::debug!(tps = server.tps(), "periodic check");
});

ctx.scheduler.cancel(once_id);
```

## 6. `ServerHandle` 与 `BungeeApi` 能力概览

`ServerHandle` 是线程安全的服务端核心 Trait，完整签名与文档注释见 [crates/a05777mc-plugin/src/server_api.rs](../../crates/a05777mc-plugin/src/server_api.rs)。按能力分为以下 9 类：

| 能力领域 | 覆盖功能与代表方法 |
| :--- | :--- |
| 玩家查询与基础控制 | 读取 `PlayerSnapshot`、发聊天/动作栏/标题、全服广播、踢出、传送、切换模式：`online_players`、`get_player`、`send_title`、`teleport_player`、`kick_player` |
| 多世界与方块操作 | 加载/只读加载世界、跨世界传送、单块与批量增量修改：`load_world_readonly`、`transfer_player_world`、`get_block_in`、`set_blocks_batch` |
| 背包、经验与箱子 GUI | 读写槽位、原子扣除物品、经验增减、打开/刷新/关闭箱子菜单：`give_item`、`consume_items_atomic`、`set_experience`、`add_experience`、`open_chest_gui`、`update_chest_gui` |
| 持久容器与实体骑乘 | 写入、读写内容或打开世界箱子与个人末影箱、跨版本玩家骑乘与下马：`deposit_to_chest`、`set_world_chest_contents`、`take_world_chest_contents`、`open_ender_chest`、`set_passenger`、`eject_passenger` |
| 战斗、药水与视听特效 | 血量与伤害、速度击退、隐身、药水、音效、粒子与爆炸：`damage_player`、`apply_velocity`、`add_potion_effect`、`play_sound_world`、`spawn_explosion` |
| 计分板与 Tablist | 侧边栏更新、Tab 队伍排序前缀与移除、页眉页脚：`set_sidebar_scoreboard`、`set_tablist_team`、`remove_tablist_team_entry`、`set_tablist_header_footer` |
| 实时皮肤刷新 | 全版本 1.8.9–26.4.1+ 同步刷新观察者与本人皮肤，不触发重进或切世界事件：`set_player_skin`、`clear_player_skin`、`get_player_skin` |
| 虚拟实体 | 轻量维护 NPC、多行全息字、掉落物与召唤生物：`spawn_npc`、`update_npc_look`、`spawn_hologram`、`spawn_dropped_item`、`spawn_mob` |
| 跨版本、反作弊与运行状态 | 查询客户端协议号、反作弊击退与临时豁免、每服独立语言设置与生命周期控制：`player_protocol_version`、`anticheat_exempt_ticks`、`language()`、`tps`、`request_shutdown` |

`BungeeApi` 封装了全部 14 个 `"BungeeCord"` 子通道（跨服、人数、列表、自定义转发等），完整方法对照见 [BUNGEECORD.md](./BUNGEECORD.md#4-bungeecord-插件消息子通道)。

## 7. 示例插件走读与单元测试

### 7.1 `a05777mc-example-plugin` 拆解

[crates/a05777mc-example-plugin/src/lib.rs](../../crates/a05777mc-example-plugin/src/lib.rs) 展示了事件、指令、调度器、代理通信与双语适配的最小组合：

1. **事件与双语消息**：通过 `server.language()` 随 `language = "zh" | "en"` 自动切换中英文——`PlayerJoinEvent` 发送对应语言的欢迎语和入服标题；`BlockBreakEvent` 在 `y <= 4` 处保护基岩并弹出双语警告；`PluginMessageEvent` 仅向拥有 `a05777mc.command.bungee` 权限且发起过查询的请求方回显代理响应。
2. **指令与心跳**：注册 `/hub`、`/bcinfo` 和富文本 `/welcome`（启用 `a05777mc-lobby` 时 `/hub` 由大厅插件接管），并通过 `schedule_timer` 每秒更新一次心跳计数。

### 7.2 使用 `MockServerHandle` 写单元测试

测试插件逻辑无需启动真实 TCP 服务器。`a05777mc_plugin::testing::MockServerHandle` 会在内存中记录服务端调用（例如 `sent_messages()`、`sent_titles()`、`kicks()`、`skin_changes()` 等），并支持 `MockServerHandle::with_language(...)` 单独验证中英文输出：

```rust
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{PlayerJoinEvent, PluginManager, ServerHandle, Uuid};
use std::sync::Arc;

#[test]
fn test_my_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockServerHandle::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;

    let mut manager = PluginManager::new();
    manager.register_static(Box::new(ExamplePlugin::default())).unwrap();
    manager.enable_all(dir.path(), Arc::clone(&server)).unwrap();

    let mut join = PlayerJoinEvent {
        uuid: Uuid::new_v4(),
        username: "Alice".to_string(),
        join_message: None,
    };
    manager.events().fire(&mut join);
    assert_eq!(mock.sent_messages().len(), 1);
    assert_eq!(mock.sent_titles().len(), 1);

    manager.scheduler().tick(20, mock.as_ref());
    assert_eq!(mock.console_messages().len(), 1);

    manager.disable_all();
}
```

## 8. 动态插件的 ABI 与卸载安全

Rust 不保证跨编译器版本或编译参数的二进制 ABI 兼容，编发 `cdylib` 插件需要了解以下四条底层机制。

### 8.1 工具链与 ABI 指纹校验

外部共享库必须与宿主机 `a05777mc-server` 使用完全相同的 `rustc` 版本、构建 Profile 与工作区 SDK 编译。`PluginManager::load_dynamic_file` 在实例化插件前，会先校验 `a05777mc_plugin_api_version() == PLUGIN_API_VERSION` 以及 `a05777mc_plugin_abi_fingerprint() == A05777MC_ABI_FINGERPRINT`——该指纹由 `a05777mc-plugin/build.rs` 结合编译器版本、优化/调试/panic 配置和 `a05777mc-plugin`/`a05777mc-types` 的 ABI 源码哈希算出，不匹配会直接拒绝加载。

### 8.2 为什么跨库不依赖 `TypeId`

即使宿主与 `.so` 使用同一个 `rustc` 编译，Cargo 的 feature unification 仍可能让两端为同一个结构体生成不同的 SVH 哈希，导致 `std::any::TypeId::of::<T>()` 跨库失配。因此 `EventBus` 与 `ServiceRegistry` 改用 `EventKey` / `ServiceKey`——结合类型名、尺寸、对齐与 ABI 指纹解析跨库类型，使宿主机和外部插件能安全共享全部系统事件、BedWars 事件与 `Arc<dyn BedwarsApi>` 服务。

### 8.3 为什么不调用 `dlclose`

卸载插件时，`PluginManager::disable_all` 按启用逆序调用 `on_disable`，撤除该插件注册的事件、指令、调度任务和服务，再通过 `DrainGate` 等待在途回调全部退出，最后调用 `a05777mc_destroy_plugin` 释放插件堆对象。

但底层的 `libloading::Library` 句柄会被刻意保留在进程级 `PINNED_LIBRARIES` 中直到进程退出，而**不执行 `dlclose`**。只要某个跨库 `Arc`、线程局部析构器或异步回调哪怕晚释放一微秒，提前 `dlclose` 卸载代码段就会直接触发段错误；让映射常驻到进程结束是最稳妥的做法。

### 8.4 全局状态与资源清理

不要在静态全局变量里长期持有跨库指针或 `ServerHandle` 引用。插件应始终通过 `PluginContext` 传入的句柄交互，并在 `on_disable` 中主动关闭自建的后台线程、文件句柄或网络连接。
