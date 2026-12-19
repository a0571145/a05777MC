# Gameplay & Utility Plugins

**English** | [简体中文](zh-CN/SPECIAL_PLUGINS.md)

Alongside [`a05777mc-lobby`](../crates/a05777mc-lobby/src/lib.rs) and [`a05777mc-bedwars`](../crates/a05777mc-bedwars/src/lib.rs), the workspace includes four standalone plugins. `a05777mc-server` registers them as built-in fallbacks by default, and all four declare `crate-type = ["rlib", "cdylib"]` with `declare_plugin!` so compiled `.so` / `.dylib` / `.dll` libraries placed in `plugins/` override the built-ins:

1. [`a05777mc-bwaddons`](../crates/a05777mc-bwaddons/src/lib.rs) (`id = "a05777mc-bwaddons"`) — Quick Deposit and Rush BedWars mode.
2. [`a05777mc-killtitle`](../crates/a05777mc-killtitle/src/lib.rs) (`id = "a05777mc-killtitle"`) — Persistent 4-tier kill titles, chat prefixes, Tablist sorting, and rank-up broadcasts.
3. [`a05777mc-owner-announcer`](../crates/a05777mc-owner-announcer/src/lib.rs) (`id = "a05777mc-owner-announcer"`) — Config-driven join banners for server owners and featured players.
4. [`a05777mc-skins`](../crates/a05777mc-skins/src/lib.rs) (`id = "a05777mc-skins"`) — SkinsRestorer-style offline skin restoration and live `/skin` switching using pure-Rust TLS.

> **Why `a05777mc-bwaddons` omits QQ bot notifications**: Unlike traditional Java `bwaddons` ports, this crate keeps only in-match mechanics and intentionally drops QQ group webhooks. Keeping external IM protocols and blocking HTTP callbacks out of the game server avoids stall risks; run an external log consumer if you want group notifications.

## 1. BedWars Gameplay Extensions (`a05777mc-bwaddons`)

`BwAddonsPlugin` declares a dependency on `"a05777mc-bedwars"` so `PluginManager` enables BedWars first, then pulls `Arc<dyn BedwarsApi>` from `ServiceRegistry`. It reads [config/bwaddons.toml](../config/bwaddons.toml) by default; see [CONFIGURATION.md](./CONFIGURATION.md#24-configbwaddonstoml-a05777mc-bwaddons) for every config field (`quick_deposit_enabled`, `rush`, `fast_bridge_max_blocks`, `fast_bridge_period_ticks`).

### 1.1 Quick Deposit

Implemented in [deposit.rs](../crates/a05777mc-bwaddons/src/deposit.rs). With `quick_deposit_enabled = true`, left-clicking a Chest (`54`), Trapped Chest (`146`), or Ender Chest (`130`) while holding Iron (`265`), Gold (`266`), Diamond (`264`), or Emerald (`388`) during an active non-spectator BedWars match deposits the stack straight into the server's 27-slot persistent container store.

On success, the plugin clears the held slot, sends a confirmation message with `"random.chestclosed"`, and cancels the block-break interaction. If the container is full, any leftover items stay in the player's hand and the plugin reports how much fit.

### 1.2 Rush Mode

Implemented in [rush.rs](../crates/a05777mc-bwaddons/src/rush.rs) for every arena ID listed under `rush` in `bwaddons.toml` (`rush_speedway` and `rush_lighthouse` by default; both reuse `maps/arenas/speedway` and `maps/arenas/lighthouse` without duplicating map data).

**Auto 3-layer bed protection.** On `BedwarsGameStartEvent`, the plugin reads every active team's bed coordinates via `BedwarsApi::arena_team_beds` and runs a 3-ring 6-neighbor BFS over air blocks from `min_y = foot.y.min(head.y)` upward, wrapping each bed in Oak Wood Planks (`5:0`), Team Wool (`35:<team>`), and Team Stained Glass (`95:<team>`). Every placed block is registered with `BedwarsApi::register_placed_block` so players can break through it and post-match rollback restores the island.

**Tier-4 starting forge.** On game start, the plugin calls `set_team_forge_rates` on every team (4 Iron every 20 ticks up to 120, 4 Gold every 40 ticks up to 80, 2 Emeralds every 200 ticks up to 20) and sets `"iron_forge"` to level `4` so the upgrades GUI matches.

**Fast Bridge.** Inside a Rush arena, left-clicking air while holding any placeable block (`1..=255`) toggles Fast Bridge. While enabled, placing a block schedules a repeating timer (`fast_bridge_period_ticks`, default 2 ticks) that extends up to `fast_bridge_max_blocks` (default 5) matching blocks along the placement direction. Extension stops if the next coordinate is non-air, leaves `y` between `0` and `255`, the match ends, or the block would overlap a player's hitbox. Every extended block is registered for rollback, and a player's toggle clears when they leave the arena, disconnect, or the match ends.

## 2. Persistent Kill Titles (`a05777mc-killtitle`)

Implemented in [crates/a05777mc-killtitle/src/lib.rs](../crates/a05777mc-killtitle/src/lib.rs). Tier tags follow `ServerHandle::language()` via `KillTitleTier::localized_prefix(lang)`:

| Tier (`KillTitleTier`) | Total Kills | `en` Prefix | `zh` Prefix | Scoreboard Team | Color Index |
| :--- | :--- | :--- | :--- | :--- | :---: |
| `God` | `>= 2000` | `§e§l[Warlord]` | `§e§l[战神]` | `"kt_01_god"` | `14` (Yellow) |
| `Elite` | `500..1999` | `§b[Elite]` | `§b[精锐]` | `"kt_02_elite"` | `11` (Aqua) |
| `Warrior` | `100..499` | `§a[Fighter]` | `§a[悍将]` | `"kt_03_warrior"` | `10` (Green) |
| `Newbie` | `0..99` | `§7[Recruit]` | `§7[新兵]` | `"kt_04_newbie"` | `7` (Gray) |

Because vanilla Minecraft sorts the Tablist lexicographically by Scoreboard team name, naming the teams `"kt_01_god"` through `"kt_04_newbie"` keeps higher-ranked players at the top automatically.

The plugin tracks kills primarily via `BedwarsPlayerKillEvent` (ignoring self-kills) and falls back to `PlayerDeathEvent` outside BedWars; when `BedwarsApi` is registered and either player is inside a BedWars arena, the vanilla death listener skips so kills are never double-counted. Crossing a tier threshold updates Tablist teams globally, broadcasts a promotion announcement, and plays `"random.levelup"` to the promoted player. On `PlayerChatEvent` (`High`), the plugin checks whether `ev.formatted` already carries a tier tag before prepending the prefix.

To cooperate with BedWars team prefixes, `KillTitlePlugin` yields the Tablist slot while a player is in an active match and resyncs teams 20 ticks after join/world-change/respawn, 120 ticks (6 s, just past BedWars' 5 s victory banner) after `BedwarsGameEndEvent`, and every 100 ticks as a backstop. When a player disconnects, `PlayerQuitEvent` calls `remove_tablist_team_entry` to clear stale `kt_*` entries on other clients.

Kill counts live in an in-memory cache flushed to `data/kill_titles.json` (pretty-printed JSON sorted by UUID) on a dedicated background writer thread using atomic temp-file replacement, so disk writes never stall the 20 TPS tick loop. `on_disable` flushes the last pending save before exit. Override the file path with `KillTitlePlugin::with_data_path(path)` or `--killtitle-data <PATH>`.

## 3. Owner & Featured Player Join Banners (`a05777mc-owner-announcer`)

Implemented in [crates/a05777mc-owner-announcer/src/lib.rs](../crates/a05777mc-owner-announcer/src/lib.rs). The bundled [config/owner_announcer.toml](../config/owner_announcer.toml) ships with Chinese banner examples for the project author's accounts (`a05777`, `a057`, `ikev2`, `kk9x`):

```toml
# Optional: exact UUID matching (takes priority over usernames and resists offline-mode spoofing)
# [announcements_by_uuid]
# "00000000-0000-0000-0000-000000000000" = ["§6§lWelcome back, owner!"]

# Optional: allow username matching when online_mode = false (defaults to true in TOML; false on empty default struct)
# allow_offline_username_match = true

[announcements]
a05777 = [
  "§6§l========================================",
  "§c§l★ 腐竹降临 ★ §e服主 §b§l\"a05777\" §6§l已进入服务器！",
  "§6§l========================================",
]
```

The plugin checks `announcements_by_uuid` first and falls back to trimmed, lowercase `announcements` (entries are custom user-defined text and are not auto-translated by `language`). When running in offline mode with `allow_offline_username_match = false`, it skips username matching so nobody can impersonate an owner by changing their name. On match, the `PlayerJoinEvent` (`High`) listener clears `ev.join_message = None` and broadcasts each configured line. If the file is missing or invalid, the plugin falls back to an empty config with no hardcoded usernames.

## 4. Skin Restoration & Live `/skin` (`a05777mc-skins`)

Implemented in [crates/a05777mc-skins/src/lib.rs](../crates/a05777mc-skins/src/lib.rs). It reads [config/skins.toml](../config/skins.toml) (fields documented in [CONFIGURATION.md](./CONFIGURATION.md#26-configskinstoml-a05777mc-skins)) and persists cached textures plus custom bindings in `data/skins_cache.json`.

### 4.1 Pure-Rust TLS and Non-Blocking Login Cache

`MojangSkinProvider` uses `ureq` with `rustls` instead of OpenSSL, avoiding system OpenSSL dependencies on Linux and making `x86_64-pc-windows-gnu` cross-compilation painless. Requests query Mojang's official API first for UUID + signed `textures`; if Mojang returns HTTP 429 or times out while `fallback_api_enabled = true`, the provider falls back to Ashcon, capping response bodies at 64 KiB (`MAX_SKIN_HTTP_BODY_BYTES`).

During `PlayerPreLoginEvent`, the plugin checks its memory/disk cache in priority order: custom `/skin` binding, matching premium username, then optional `default_skin`. On a cache hit, it injects `textures` into `ev.profile.properties` before `LoginSuccess` goes out, so the player sees the right skin immediately without a post-join refresh. If `overwrite_existing_textures = false` and the player already carries Mojang or BungeeCord textures with no custom binding, those textures stay untouched.

On a cache miss or expiry, login never blocks on HTTP. `PlayerJoinEvent` enqueues the lookup on a bounded background worker pool that deduplicates concurrent fetches for the same skin name and uses per-player sequence numbers to drop stale out-of-order replies, then writes the cache and pushes the skin live via `ServerHandle::set_player_skin`.

### 4.2 Why `1.8.9`–`1.15.2` Self-Refresh Switches Dimensions

Updating a player's skin for *other* viewers only takes `RemovePlayer` / `DestroyEntities` followed by `AddPlayer` / `SpawnPlayer`. Updating the player's *own* first-person arm and third-person model is harder on older clients: `1.8.9`–`1.15.2` silently ignores a `Respawn` packet whose dimension matches the player's current dimension.

To work around that, `ServerHandle::set_player_skin` sends a brief dimension hop (`Respawn` to another dimension and immediately back) on `1.8.9`–`1.15.2`, then restores exact position, inventory, XP, health, and potion effects. Clients on `1.16`–`26.4.1+` take a same-dimension `Respawn` paired with `ChangeGameState(13)` instead. Everything happens at the packet layer, so neither `PlayerWorldChangeEvent` nor `PlayerRespawnEvent` fires.

### 4.3 `/skin` Command (Aliases `/sr`, `/skins`)

| Usage | Permission | Description |
| :--- | :--- | :--- |
| `/skin <username>` | none | Switch to another player's skin and save the binding (subject to `command_cooldown_secs`). |
| `/skin update` | none | Bypass cache, re-fetch the current binding (or own username), and refresh live. |
| `/skin clear` (alias `reset`) | none | Clear custom binding and revert to own premium skin or default look. |
| `/skin set <target> <skin>` | `a05777mc.skins.admin` | Set another online player's skin (bypasses cooldown). |
| `/skin clear <target>` | `a05777mc.skins.admin` | Clear another player's custom binding and refresh live. |
| `/skin reload` | `a05777mc.skins.admin` | Hot-reload `config/skins.toml`. |

## 5. CLI Flags and Standalone Dynamic Libraries

All CLI disable flags (`--no-bwaddons`, `--no-killtitle`, `--no-owner-announcer`, `--no-skins`) and config/data path flags are listed in [CONFIGURATION.md](./CONFIGURATION.md#3-cli-flags).

To build these four plugins as standalone shared libraries (`.so` on Linux, `.dylib` on macOS, `.dll` on Windows) and override the built-in fallbacks:

```bash
cargo build --release --lib -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins
mkdir -p plugins
cp target/release/liba05777mc_{bwaddons,killtitle,owner_announcer,skins}.so plugins/
```

Shared libraries use the same default relative paths (`config/bwaddons.toml`, `data/kill_titles.json`, `config/owner_announcer.toml`, `config/skins.toml`, `data/skins_cache.json`) and must be built with the exact same `rustc` toolchain, build profile, and SDK as `a05777mc-server`. See [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-dynamic-plugin-abi-safety).
