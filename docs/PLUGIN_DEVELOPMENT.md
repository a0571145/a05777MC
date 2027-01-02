# Plugin Development Guide (Plugin SDK)

**English** | [简体中文](zh-CN/PLUGIN_DEVELOPMENT.md)

`a05777mc-plugin` ([crates/a05777mc-plugin/src/lib.rs](../crates/a05777mc-plugin/src/lib.rs)) provides the plugin SDK. The same plugin crate can link statically as an `rlib` for embedded servers and unit tests, or compile as a `cdylib` (`.so` / `.dylib` / `.dll`) and load from `plugins/` at startup.

## 1. Plugin Trait, Lifecycle, and Services

### 1.1 `Plugin`, `PluginMetadata`, and `PLUGIN_API_VERSION`

Every plugin implements `a05777mc_plugin::Plugin` (`Send + Sync`):

```rust
pub const PLUGIN_API_VERSION: u32 = 1;

pub struct PluginMetadata {
    pub id: String,                // Unique non-empty plugin ID
    pub name: String,              // Human-readable name
    pub version: String,           // Semver string
    pub authors: Vec<String>,      // Author list
    pub description: String,       // Short description
    pub dependencies: Vec<String>, // Required plugin IDs (topologically sorted)
    pub api_version: u32,          // Must match PLUGIN_API_VERSION (1)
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

### 1.2 Startup Order and Rollback

`PluginManager` drives plugins through five stages:

1. **Discovery and validation**: Collects plugins via `register_static`, `load_dynamic_file`, or `load_directory`, rejecting empty or duplicate IDs and mismatched `api_version`.
2. **Dependency sort**: Topologically orders plugins from `metadata.dependencies`; missing or cyclic dependencies fail startup immediately.
3. **Load**: Calls `on_load(&ctx)` in topological order.
4. **Enable**: Calls `on_enable(&ctx)` in topological order. If any plugin returns an error, already-enabled plugins roll back in reverse order via `on_disable`.
5. **Disable**: On shutdown, calls `on_disable(&ctx)` in reverse enable order and removes the plugin's event listeners, commands, scheduled tasks, and scoped services.

### 1.3 `PluginContext` and `ServiceRegistry`

`PluginContext` passes a plugin its `plugin_id`, isolated `data_dir` (`<plugins_data_root>/<plugin_id>`), and shared handles to `server` (`Arc<dyn ServerHandle>`), `events` (`EventBus`), `commands` (`CommandRegistry`), `scheduler` (`TaskScheduler`), `permissions`, `bungee` (`BungeeApi`), and `services` (`ServiceRegistry`). For common registration tasks, use the convenience wrappers `ctx.register_listener`, `ctx.register_command`, `ctx.schedule_later`, and `ctx.schedule_timer`.

#### Sharing Services Across Dynamic Library Boundaries

Using `std::any::TypeId::of::<T>()` across Rust dynamic libraries breaks easily: even on the same `rustc` version, Cargo feature unification can cause the host binary and an external `.so` / `.dylib` / `.dll` to compute different crate SVH hashes — and therefore different `TypeId`s — for the exact same struct. Both `ServiceRegistry` and `EventBus` resolve cross-library types by `(type_name::<T>(), size_of::<T>(), align_of::<T>())` paired with an ABI fingerprint instead:

```rust
// Provider (e.g. a05777mc-bedwars) in on_enable:
let api: Arc<dyn BedwarsApi> = Arc::clone(&manager) as Arc<dyn BedwarsApi>;
ctx.services.register_scoped(&ctx.plugin_id, api);

// Consumer (declares "a05777mc-bedwars" in metadata.dependencies):
if let Some(bw) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
    let count = bw.arenas().len();
    tracing::info!(arenas = count, "Hooked into BedWars API");
}
```

`ServiceRegistry` exposes `register`, `register_scoped` (auto-unregistered on disable), `get`, `remove`, `contains`, and `unregister_plugin`. Built-in plugins share cross-DSO traits through it (`BedwarsApi`, `AuthApi`, `LobbyApi`, `DuelsApi`, `SkywarsApi`, `SocialApi`, `ModerationApi`, and `ReplayApi`). See [BEDWARS_API.md](./BEDWARS_API.md) for a full addon example.

## 2. Static vs. Dynamic `cdylib` Plugins

### 2.1 Dynamic Plugins

Set `crate-type = ["rlib", "cdylib"]` (or `["cdylib"]`) in `Cargo.toml`:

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

Implement `Default + Plugin` and invoke **`declare_plugin!`** at the bottom of `src/lib.rs`:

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

`declare_plugin!` exports four `#[no_mangle] pub extern "C"` symbols: `a05777mc_plugin_api_version() -> u32`, `a05777mc_plugin_abi_fingerprint() -> u64` (hashed at build time by `a05777mc-plugin/build.rs`), `a05777mc_create_plugin() -> *mut c_void` (double-boxed `Box<Box<dyn Plugin>>`), and `a05777mc_destroy_plugin(ptr: *mut c_void)`.

Build and place the shared library into `plugins/`:

```bash
cargo build --release -p my-a05777mc-plugin
mkdir -p plugins
# .so on Linux, .dylib on macOS, .dll on Windows
cp target/release/libmy_a05777mc_plugin.so plugins/
```

When `[plugins] enabled = true` in `server.toml`, the server scans `plugins.directory` at startup for files matching `std::env::consts::DLL_EXTENSION`. All 13 built-in plugins (`a05777mc-auth`, `a05777mc-bedwars`, `a05777mc-bwaddons`, `a05777mc-duels`, `a05777mc-example-plugin`, `a05777mc-killtitle`, `a05777mc-lobby`, `a05777mc-moderation`, `a05777mc-owner-announcer`, `a05777mc-replay`, `a05777mc-skins`, `a05777mc-skywars`, `a05777mc-social`, with standardized short display names `Auth`, `BedWars`, `BedWarsAddons`, `Duels`, `ExamplePlugin`, `KillTitle`, `Lobby`, `Moderation`, `OwnerAnnouncer`, `Replay`, `Skins`, `SkyWars`, `Social`) use the same macro, so dropping a compiled override into `plugins/` replaces the built-in version (see [SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md)).

### 2.2 Static Plugins

For embedded servers or unit tests, register the plugin directly without compiling a shared library:

```rust
manager.register_static(Box::new(MyPlugin::default()))?;
```

## 3. Event System (`EventBus`)

`EventBus` is a thread-safe synchronous bus using the same cross-library type lookup as `ServiceRegistry`.

### 3.1 Priorities and Cancellation

Listeners execute from lowest to highest priority, FIFO within each tier: `Lowest` (`0`), `Low` (`1`), `Normal` (`2`, default), `High` (`3`), `Highest` (`4`), and `Monitor` (`5`, observe final outcome only — never mutate or cancel here).

Events implementing `Cancellable` expose `is_cancelled()` and `set_cancelled(true)`. `EventBus::fire` clones the listener list and releases its read lock before running callbacks, so listeners can safely fire nested events or register/unregister listeners without deadlocking.

### 3.2 All 27 System Events

| Event Struct | `Cancellable` | Key Fields |
| :--- | :---: | :--- |
| `ServerPingEvent` | No | `motd`, `max_players`, `online_players`, `protocol_version`, `version_name`, `remote_addr` |
| `PlayerPreLoginEvent` | Yes | `profile`, `remote_addr`, `bungee_forwarded`, `kick_reason`, `cancelled` |
| `PlayerJoinEvent` | No | `uuid`, `username`, `join_message` |
| `PlayerQuitEvent` | No | `uuid`, `username`, `quit_message` |
| `PlayerChatEvent` | Yes | `uuid`, `username`, `message`, `formatted`, `cancelled` |
| `PlayerCommandPreprocessEvent` | Yes | `uuid`, `username`, `command_line`, `cancelled` |
| `PlayerMoveEvent` | Yes | `uuid`, `from`, `to`, `cancelled` |
| `BlockBreakEvent` | Yes | `uuid`, `pos`, `previous_state`, `cancelled` |
| `BlockPlaceEvent` | Yes | `uuid`, `pos`, `placed_against`, `new_state`, `cancelled` |
| `PluginMessageEvent` | Yes | `uuid`, `channel`, `data`, `cancelled` |
| `ServerTickEvent` | No | `tick` |
| `PlayerInteractEntityEvent` | Yes | `uuid`, `target_entity_id`, `is_attack`, `npc_id`, `cancelled` |
| `PlayerInteractEvent` | Yes | `uuid`, `item`, `clicked_block`, `face`, `is_right_click`, `cancelled` |
| `InventoryClickEvent` | Yes | `uuid`, `window_id`, `slot`, `button`, `mode`, `clicked_item`, `cancelled` |
| `InventoryCloseEvent` | No | `uuid`, `window_id` |
| `PlayerDamageEvent` | Yes | `uuid`, `attacker`, `damage`, `cause: DamageCause`, `cancelled` |
| `PlayerDeathEvent` | No | `uuid`, `killer`, `cause: DamageCause`, `death_message`, `keep_inventory` |
| `PlayerRespawnEvent` | No | `uuid`, `respawn_world`, `respawn_location` |
| `PlayerWorldChangeEvent` | No | `uuid`, `from_world`, `to_world` |
| `PlayerPickupItemEvent` | Yes | `uuid`, `entity_id`, `item`, `cancelled` |
| `PlayerDropItemEvent` | Yes | `uuid`, `slot`, `item`, `cancelled` |
| `PlayerItemConsumeEvent` | Yes | `uuid`, `slot`, `item`, `cancelled` |
| `PlayerShootBowEvent` | Yes | `uuid`, `force`, `arrow_speed`, `cancelled` |
| `EntityDismountEvent` | Yes | `passenger_uuid`, `vehicle_uuid`, `cancelled` |
| `AnticheatViolationEvent` | Yes | `uuid`, `username`, `check_name`, `vl`, `max_vl`, `detail`, `cancelled` |
| `AnticheatPunishEvent` | Yes | `uuid`, `username`, `check_name`, `vl`, `action`, `cancelled` |
| `PlayerAuthSuccessEvent` | No | `uuid`, `username`, `resumed_session` |

`DamageCause` covers `Melee`, `Projectile`, `Explosion`, `Void`, `Fall`, `Fire`, `Mob`, and `Custom`. `a05777mc-bedwars-api` dispatches 17 additional BedWars events on the same bus (see [BEDWARS_API.md](./BEDWARS_API.md)).

### 3.3 Custom Plugin Events

Any `'static + Send + Sync` struct implements the `Event` marker trait automatically:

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

## 4. Commands and Permissions

### 4.1 Registering Commands (`CommandHandler` & `CommandSpec`)

```rust
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSpec};
use a05777mc_types::{ChatColor, ChatComponent};

struct GreetCommand;

impl CommandHandler for GreetCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "greet".to_string(),
            aliases: vec!["hi".to_string()],
            description: "Greet a player".to_string(),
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

// Inside Plugin::on_enable:
ctx.register_command(std::sync::Arc::new(GreetCommand));
```

`CommandRegistry::dispatch` strips any leading `'/'`, matches the name or alias case-insensitively, verifies the permission node, and invokes `execute` with `CommandSender::Console` or `CommandSender::Player { uuid, name }`. `tab_complete` filters command names by caller permission before delegating argument completion to `CommandHandler::tab_complete`.

### 4.2 Permission Nodes and Wildcards (`DefaultPermissionManager`)

Console and OP players (`add_op(uuid)`) pass all permission checks. Otherwise nodes match by exact string (`"a05777mc.admin.kick"`), global wildcard (`"*"`), or segment-aware prefix wildcard (`"a05777mc.admin.*"` matches `"a05777mc.admin"`, `"a05777mc.admin.kick"`, and `"a05777mc.admin.ban.temp"`, but not `"a05777mc.admin_extra.foo"`).

## 5. Tick Scheduler (`TaskScheduler`)

Tasks run synchronously on the 20 TPS main loop (1 second = 20 ticks). `TaskScheduler::tick` drops its internal mutex before running callbacks, so tasks can schedule new work or cancel themselves safely:

```rust
// Run once after 40 ticks (2 seconds)
let once_id = ctx.schedule_later(40, |server| {
    server.broadcast(ChatComponent::text("2 seconds elapsed!"));
});

// Wait 20 ticks, then repeat every 20 ticks (period 0 clamps to 1)
let timer_id = ctx.schedule_timer(20, 20, |server| {
    tracing::debug!(tps = server.tps(), "periodic check");
});

ctx.scheduler.cancel(once_id);
```

## 6. `ServerHandle` and `BungeeApi` Capabilities

Rather than exposing internal server locks directly, `ServerHandle` ([server_api.rs](../crates/a05777mc-plugin/src/server_api.rs)) groups every plugin-safe operation behind one `Send + Sync` trait:

| Area | Capabilities |
| :--- | :--- |
| **Players & chat** | Online player snapshots (`PlayerSnapshot`, including protocol version, world, health, held slot, ping), chat/action bar/titles, broadcasts, kicks, teleports, game mode, plugin messages. |
| **Worlds & blocks** | Listing and loading worlds (read-write or read-only), in-place `transfer_player_world`, single-block and batched `set_blocks_batch` edits, world time, and disk saves. |
| **Inventories & GUIs** | Slot reads/writes, `give_item`, experience updates (`set_experience`/`add_experience`), chest GUI windows (`open_chest_gui`/`update_chest_gui`), plus persistent 27-slot world chests (`open_world_chest`, `set_world_chest_contents`, `take_world_chest_contents`, `deposit_to_chest`) and personal ender chests. |
| **Combat, effects & audio** | Health/damage, velocity and grace-wrapped knockback, potion effects, invisibility/player hiding, sounds, particles, and explosions. |
| **Scoreboards, Tablist & skins** | Per-player sidebars, Tablist sorting teams and headers/footers, and cross-version live skin refresh (`set_player_skin` / `clear_player_skin`) without world-change side effects. |
| **Virtual entities & mounts** | Spawning/updating NPCs, multi-line holograms, dropped items, mobs, and entity mounting/ejection. |
| **Anticheat & lifecycle** | Temporary movement/general exemptions, knockback registration, per-server `language() -> ServerLanguage` (no process-global state, safe across `cdylib` boundaries), TPS, loaded plugin list, config readback, and shutdown requests. |

`BungeeApi` wraps all 14 `"BungeeCord"` subchannels (`connect_player`, `connect_other`, `request_*`, `forward`, `forward_to_player`, `send_proxy_message`, `kick_proxy_player`). See [BUNGEECORD.md](./BUNGEECORD.md) for wire formats and examples.

## 7. `a05777mc-example-plugin` and Unit Testing

### 7.1 Example Plugin Walkthrough

[crates/a05777mc-example-plugin/src/lib.rs](../crates/a05777mc-example-plugin/src/lib.rs) wires together a minimal working plugin:

- **Listeners**: customizes `PlayerJoinEvent` with a welcome title, blocks mining below `y <= 4` in `BlockBreakEvent`, and parses `"BungeeCord"` replies in `PluginMessageEvent` for callers who ran `/bcinfo` with `a05777mc.command.bungee`.
- **Commands**: registers `/hub [server]` (overridden by `a05777mc-lobby` when the lobby plugin is active), `/bcinfo`, and `/welcome [text]` (showing click-suggest and hover chat components).
- **Scheduler & export**: runs a 1-second heartbeat timer and exports itself via `declare_plugin!(ExamplePlugin)` for both static and `cdylib` loading.

### 7.2 Unit Testing with `MockServerHandle`

`a05777mc_plugin::testing::MockServerHandle` records calls in memory (`sent_messages`, `sent_titles`, `plugin_messages`, `kicks`, `teleports`, `skin_changes`, `save_count`, etc.), so you can test plugin handlers without starting a TCP server:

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
    // Static:  manager.register_static(Box::new(ExamplePlugin::default())).unwrap();
    // Dynamic: manager.load_dynamic_file(Path::new("target/debug/liba05777mc_example_plugin.so")).unwrap();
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

## 8. Dynamic Plugin ABI Safety

Rust provides no stable ABI across compiler versions or build profiles, so `cdylib` plugins follow three hard rules.

### 8.1 Match Toolchain, Profile, and SDK

Compile `.so` / `.dylib` / `.dll` plugins with the exact same `rustc` release, build profile, and workspace SDK as `a05777mc-server`. Before instantiating a plugin, `PluginManager::load_dynamic_file` verifies both `a05777mc_plugin_api_version() == PLUGIN_API_VERSION` and `a05777mc_plugin_abi_fingerprint() == A05777MC_ABI_FINGERPRINT` (hashed from `rustc --version`, optimization/debug/panic flags, and `a05777mc-plugin`/`a05777mc-types` ABI sources) and rejects mismatches early.

### 8.2 Why `dlclose` Is Skipped (`PINNED_LIBRARIES`)

On shutdown, `PluginManager::disable_all` calls `on_disable` in reverse order, strips all listeners/commands/tasks/services, waits on `DrainGate` until active callbacks finish, and drops the plugin via `a05777mc_destroy_plugin`. The `libloading::Library` handle itself is kept in `PINNED_LIBRARIES` until process exit instead of calling `dlclose`: if any cross-library `Arc`, thread-local destructor, or async drop runs even slightly after `dlclose`, unmapping the shared library's code segment crashes the process.

### 8.3 No Global Cross-Library Pointers

Do not cache host pointers or trait objects in plugin `static` globals. Interact with the server strictly through `PluginContext` and stop any plugin-owned background threads or sockets inside `on_disable`.
