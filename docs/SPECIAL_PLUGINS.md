# Gameplay & Utility Plugins

**English** | [简体中文](zh-CN/SPECIAL_PLUGINS.md)

Alongside [`a05777mc-lobby`](../crates/a05777mc-lobby/src/lib.rs) (`Lobby`) and [`a05777mc-bedwars`](../crates/a05777mc-bedwars/src/lib.rs) (`BedWars`), the workspace includes ten standalone default-enabled plugins (plus opt-in [`a05777mc-example-plugin`](../crates/a05777mc-example-plugin/src/lib.rs) `ExamplePlugin`, for 13 built-in plugins total). `a05777mc-server` registers them as built-in fallbacks by default, and all declare `crate-type = ["rlib", "cdylib"]` with `declare_plugin!` so compiled `.so` / `.dylib` / `.dll` libraries placed in `plugins/` override the built-ins:

1. [`a05777mc-bwaddons`](../crates/a05777mc-bwaddons/src/lib.rs) (`id = "a05777mc-bwaddons"`, `BedWarsAddons`) — Quick Deposit and Rush BedWars mode.
2. [`a05777mc-killtitle`](../crates/a05777mc-killtitle/src/lib.rs) (`id = "a05777mc-killtitle"`, `KillTitle`) — Persistent 4-tier kill titles, chat prefixes, Tablist sorting, and promotion broadcasts.
3. [`a05777mc-owner-announcer`](../crates/a05777mc-owner-announcer/src/lib.rs) (`id = "a05777mc-owner-announcer"`, `OwnerAnnouncer`) — Config-driven join banners for server owners and featured players.
4. [`a05777mc-skins`](../crates/a05777mc-skins/src/lib.rs) (`id = "a05777mc-skins"`, `Skins`) — SkinsRestorer-style offline skin restoration and live `/skin` switching using pure-Rust TLS.
5. [`a05777mc-auth`](../crates/a05777mc-auth/src/lib.rs) (`id = "a05777mc-auth"`, `Auth`) — AuthMe-style offline-mode account registration, PBKDF2-HMAC-SHA256 login, same-IP session resume, and pre-login lockdown.
6. [`a05777mc-duels`](../crates/a05777mc-duels/src/lib.rs) (`id = "a05777mc-duels"`, `Duels`) — 7-mode `1v1`/`2v2` Duels (`Classic`, `NoDebuff`, `BuildUHC`, `Boxing`, `Bow`, `OP`, `Combo`) with Kit Layout Editor, queues, challenges, spectator teleporter, stats/leaderboards, and 5 scenic `48×48` arenas.
7. [`a05777mc-skywars`](../crates/a05777mc-skywars/src/lib.rs) (`id = "a05777mc-skywars"`, `SkyWars`) — Solo SkyWars (`SoloNormal` & `SoloInsane`, 2–12 players) across 4 original 12-island maps with 8 classic free Kits, 6 progression-unlocked Perks, `3×4×3` glass cages, tiered island & Mid chests with Refills/Doom, ore auto-smelt, soft spectator mode, and Replay `S-` integration.
8. [`a05777mc-social`](../crates/a05777mc-social/src/lib.rs) (`id = "a05777mc-social"`, `Social`) — Friends, private messaging, and Party system (`/f`, `/p`, `/pc`, `/msg`, `/r`, `/p warp`, `/p duel`, lobby auto-follow, BedWars party grouping, `InSkyWars` activity tracking, GUIs).
9. [`a05777mc-replay`](../crates/a05777mc-replay/src/lib.rs) (`id = "a05777mc-replay"`, `Replay`) — 20 Hz delta `.rplay.gz` match recording (async background storage) and live read-only NPC playback for Duels, BedWars & SkyWars (`S-`) with rewind/speed hotbar, browser GUI, and report auto-locking.
10. [`a05777mc-moderation`](../crates/a05777mc-moderation/src/lib.rs) (`id = "a05777mc-moderation"`, `Moderation`) — Staff moderation and player reports (`/mute`, `/tempban`, `/history`, unified `/unban` sync, `/report` GUI with auto replay lock, `/reports`).

> **Why `a05777mc-bwaddons` omits QQ bot notifications**: Unlike traditional Java `bwaddons` ports, this crate keeps only in-match mechanics and intentionally drops QQ group webhooks. Keeping external IM protocols and blocking HTTP callbacks out of the game server avoids stall risks; run an external log consumer if you want group notifications.

## 1. BedWars Gameplay Extensions (`a05777mc-bwaddons`)

`BwAddonsPlugin` declares a dependency on `"a05777mc-bedwars"` so `PluginManager` enables BedWars first, then pulls `Arc<dyn BedwarsApi>` from `ServiceRegistry`. It reads [config/bwaddons.toml](../config/bwaddons.toml) by default; see [CONFIGURATION.md](./CONFIGURATION.md#24-configbwaddonstoml-a05777mc-bwaddons) for every config field (`quick_deposit_enabled`, `rush`, `fast_bridge_max_blocks`, `fast_bridge_period_ticks`).

### 1.1 Quick Deposit

Implemented in [deposit.rs](../crates/a05777mc-bwaddons/src/deposit.rs). With `quick_deposit_enabled = true`, left-clicking a Chest (`54`), Trapped Chest (`146`), or Ender Chest (`130`) while holding Iron (`265`), Gold (`266`), Diamond (`264`), or Emerald (`388`) during an active non-spectator BedWars match deposits the stack straight into the server's 27-slot persistent container store.

On success, the plugin clears the held slot, sends a confirmation message with `"random.chestclosed"`, and cancels the block-break interaction. If the container is full, any leftover items stay in the player's hand and the plugin reports how much fit.

### 1.2 Rush Mode

Implemented in [rush.rs](../crates/a05777mc-bwaddons/src/rush.rs) for every arena ID listed under `rush` in `bwaddons.toml` (`rush_sunspire`, `rush_clockwork`, `rush_amber`, `rush_oasis_4v4` by default; reusing the corresponding original BedWars worlds without duplicating map data). Players can also toggle Fast Bridge via `/fb [on|off|status]`.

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

Because vanilla Minecraft sorts the Tablist lexicographically by Scoreboard team name, naming the teams `"kt_01_god"` through `"kt_04_newbie"` keeps higher-tier players at the top automatically.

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

## 5. Offline Authentication & Pre-Login Lockdown (`a05777mc-auth`)

Implemented in [crates/a05777mc-auth/src/lib.rs](../crates/a05777mc-auth/src/lib.rs). It reads [config/auth.toml](../config/auth.toml) (all fields documented in [CONFIGURATION.md](./CONFIGURATION.md#27-configauthtoml-a05777mc-auth)) and persists accounts in `data/auth.json` using atomic temp-file replacement, Unix `0o600` permissions, and corrupt-file write protection (backing up unreadable files before locking writes).

### 5.1 Online-Mode & BungeeCord Auto-Disable

- **Online mode (`online_mode = true`)**: `a05777mc-auth` skips password prompts automatically unless `require_in_online_mode = true` in `config/auth.toml`.
- **Standalone offline mode (`online_mode = false`, `bungeecord.enabled = false`)**: Enabled by default so players register and log in before interacting with the server. Disable with `--no-auth` or `enabled = false` in `config/auth.toml`.
- **BungeeCord / Waterfall / Velocity (`bungeecord.enabled = true` or `--bungeecord`)**: `a05777mc-auth` automatically disables itself by default (`require_in_bungeecord_mode = false`), so proxy-authenticated servers and downstream BedWars/game sub-servers no longer need `--no-auth`. Set `require_in_bungeecord_mode = true` in `config/auth.toml` only on a dedicated offline proxy AuthLobby server (forwarded client IPs from the proxy are used for IP-scoped brute-force lockouts, per-IP registration limits, and same-IP session resume).

### 5.2 Password Hashing, Lockdown & Session Resume

- **PBKDF2-HMAC-SHA256 on a worker pool**: Passwords are hashed with a 16-byte random salt, 32-byte derived key, and `120,000` default iterations (`$pbkdf2-sha256$i=<iterations>$<salt>$<dk>`). Hashing and constant-time verification run on a bounded OS worker pool so PBKDF2 never stalls the 20 TPS tick loop; temporary buffers are zeroized after use. Password arguments for `/register`, `/login`, `/changepassword`, `/unregister`, and `/auth` are redacted (`***`) in server logs.
- **Pre-login lockdown**: Unauthenticated players cannot move away from spawn, chat, run commands outside `allowed_unauth_commands` (`["login", "l", "register", "reg"]`), break/place blocks, click inventory slots, drop/pick up items, deal/take damage (when `protect_unauthenticated_damage = true`), or join BedWars arenas. Blindness (`apply_blindness`) and hidden inventory (`hide_inventory`) apply until login succeeds, and players who fail to authenticate within `auth_timeout_seconds` (`60` s) are kicked.
- **Brute-force and spoofing guards**: IP-scoped `(current IP + account)` lockout after `max_failed_attempts` (`5`) failures for `lockout_seconds` (`300` s)—so an attacker on another IP can never lock a legitimate player out of their account—paired with `3×` (`15` by default) per-IP cross-account spray protection, per-IP registration limit (`max_accounts_per_ip = 3`), weak-password and username-as-password checks, and `enforce_exact_username_case = true` to reject case-variant impersonation at `PlayerPreLoginEvent`.
- **Same-IP session resume**: When `session_enabled = true`, reconnecting from the same IP within `session_timeout_seconds` (`600` s) restores authentication automatically until timeout or `/logout`.

### 5.3 Cross-Plugin `AuthApi` & `PlayerAuthSuccessEvent`

`AuthPlugin` registers `Arc<dyn AuthApi>` (`is_authenticated`, `is_locked`, `is_registered`) in `ServiceRegistry` and fires `PlayerAuthSuccessEvent { uuid, username, resumed_session }` on authentication or session resume. Other built-in plugins integrate with it automatically:

- `a05777mc-owner-announcer` defers owner join banners until `PlayerAuthSuccessEvent` fires (preventing offline username spoofing).
- `a05777mc-skins` defers live skin refresh for locked players until `PlayerAuthSuccessEvent`.
- `a05777mc-lobby`, `a05777mc-bedwars`, `a05777mc-duels`, `a05777mc-skywars`, and `a05777mc-bwaddons` check `AuthApi::is_locked` before running lobby/arena actions; `a05777mc-auth` also blocks `/logout` and supports admin eviction while a player is inside an active SkyWars match.

### 5.4 Auth Commands

| Command | Aliases | Permission | Description |
| :--- | :--- | :--- | :--- |
| `/register <password> <confirm>` | `reg` | none | Register a new offline-mode account and unlock the session. |
| `/login <password>` | `l` | none | Authenticate with an existing account password. |
| `/changepassword <oldPassword> <newPassword>` | `cp` | none | Change the current account's password (requires active login). |
| `/logout` | — | none | Clear the saved session and re-lock the current player. |
| `/unregister <currentPassword>` | — | none | Verify current password and delete the caller's account. |
| `/auth <register\|changepassword\|unregister\|forcelogin\|info\|reload>` | — | `a05777mc.auth.admin` | Administer accounts, force-login an online player, inspect registration/session info, or hot-reload `config/auth.toml`. |

## 6. 7-Mode PvP Duels (`a05777mc-duels`)

Implemented in [crates/a05777mc-duels/src/lib.rs](../crates/a05777mc-duels/src/lib.rs). Reads [config/duels.toml](../config/duels.toml) (or [config/duels.en.toml](../config/duels.en.toml) in English mode) and persists wins, losses, streaks, custom kit layouts, and leaderboards to `data/duels.json`.

- **7 PvP Modes (`1v1` & `2v2`)**:
  - **Classic**: Iron armor/sword, bow, fishing rod, Flint and Steel.
  - **NoDebuff**: Diamond armor/sword, Splash Healing II potions, Swiftness II & Fire Resistance drinkable potions returning empty glass bottles, cooked beef, and Ender Pearls with 16s cooldown & hunger drain.
  - **BuildUHC**: Golden Heads, water and lava buckets, building blocks, and instant post-match arena rollback.
  - **Boxing**: First player/team to land 100 hits wins (`boxing_hits_to_win`).
  - **Bow**: Flame bow ranged combat with melee damage disabled.
  - **OP**: Enchanted Diamond gear, Enchanted Golden Apples, and armor durability tracking.
  - **Combo**: Rapid hit invulnerability frames (i-frames), Enchanted Golden Apples, and armor durability tracking.
- **5 Scenic Arenas & Pool**: Runs across 5 procedurally generated `48×48` arenas (`colosseum`, `courtyard`, `temple`, `oasis`, `glacier`) with pooled concurrent instances, instant block rollback, and automatic idle cleanup.
- **Kit Layout Editor, Queue UX & Spectator Teleporter**: Customize per-mode hotbar layouts via `/duel kit` (or the `duels_kit_editor` NPC in `duels_lobby`). Queued players receive a slot-8 Red Bed cancel item, clickable chat cancel button, live ActionBar queue timer, NPC/GUI toggle-cancel, and `/duel cancel|exit|unqueue` (plus `/duel leave`). Spectators get an interactive spectator teleporter.
- **Cross-Plugin Integration**: Registers `DuelsApi`, integrates with `duels_lobby` (7 mode NPCs + Kit Editor + Replays), supports party duels via `/p duel <mode>`, records matches via `ReplayApi`, enforces arena workstation guards, and isolates unauthenticated, active BedWars, or active SkyWars players via `AuthApi`, `BedwarsApi`, and `SkywarsApi`.
- **`/duel` Command** (aliases `/duels`, `/1v1`): Run `/duel` with no arguments to open the selector menu, or use `queue <classic|nodebuff|builduhc|boxing|bow|op|combo> [1v1|2v2]`, `kit [mode]`, `leave` / `cancel` / `exit` / `unqueue`, `<player> [mode]`, `accept [player]`, `decline [player]`, `spectate <player>`, `stats [player]`, `top [mode]`, and `help`.

## 7. Solo SkyWars (`a05777mc-skywars`)

Implemented in [crates/a05777mc-skywars/src/lib.rs](../crates/a05777mc-skywars/src/lib.rs). Reads [config/skywars.toml](../config/skywars.toml) (or [config/skywars.en.toml](../config/skywars.en.toml) in English mode) and persists player stats, kit selections, and perk toggles asynchronously to `data/skywars.json`. Exposes `SkywarsApi` in `ServiceRegistry`.

- **Two Solo Modes & 4 Original 12-Island Arenas**: Supports `SoloNormal` and `SoloInsane` (`2–12` players) across 4 pooled procedural arenas (`aether`, `frostpeak`, `sakura`, `oasis`, 32 chunks each, 12 spawn islands + 4 semi-mids + mid island with Enchanting Table & Anvil, 42 chests total). Players wait in `3×4×3` glass cages above their islands with a 10s standard countdown and 5s fast countdown at 8+ players.
- **8 Classic Free Kits**: Every player can pick from `Default`, `Knight`, `Armorer`, `Scout`, `Ecologist`, `Archer`, `Pyro`, and `Farmer` via `/sw kit` or the Kit Selector GUI (`window_id = 91`).
- **6 Classic Perks**: Unlocked progressively by completed SkyWars match count (`Nourishment` at `3`, `ArrowRecovery` at `5`, `Juggernaut` at `10`, `BlazingArrows` at `20`, `EnderMastery` at `30`, `Bulldozer` at `50`; thresholds configurable under `[perk_unlock_games]`). Unlocked perks default OFF and are toggled manually via `/sw perks` or the Perk Manager GUI (`window_id = 92`).
- **Chests, Refills, Ores & Multi-Version Workstations**: Populates 36 tiered island chests (3 per island) and 6 Mid chests with Bottles o' Enchanting (`384`) and Lapis Lazuli (`351:4`), running Refill 1 (`180s`), Refill 2 (`300s`), and Doom (`420s`). Breaking chests drops their remaining contents. Includes pickaxe-tiered ore auto-smelt + XP grants, Ender Pearls, auto-primed TNT, throwable Snowballs & Eggs with void-kill credit and anticheat knockback sync, hotbar right-click armor equip/swap, and native `1.8.9–26.4.1` 2×2/3×3 Crafting Table (`52`), Enchanting Table (`53`), and Anvil (`54`) workstations.
- **Soft Spectator Mode & Cross-Plugin Integration**: Eliminated players enter soft spectator mode with Teleporter Compass (slot `36`, GUI `window_id = 93`), Play Again Paper (slot `43`), and Leave Bed (slot `44`). Integrates with `skywars_lobby`, records replays via `ReplayApi` (`S-` prefix), reports `InSkyWars` activity to `a05777mc-social`, blocks `/logout` in `a05777mc-auth`, and enforces mutual exclusion with `BedWars` and `Duels`.
- **`/sw` Command** (alias `/skywars`): Run `/sw` with no arguments to open the Mode Selector GUI (`window_id = 90`), or use `join`/`play [normal|insane]`, `leave`, `kit [name]`, `perks [toggle <perk>]`, `spectate <player>`, `stats [player]`, `top`, and (with `a05777mc.skywars.admin`) `forcestart` / `forcestop`.

## 8. Friends & Party (`a05777mc-social`)

Implemented in [crates/a05777mc-social/src/lib.rs](../crates/a05777mc-social/src/lib.rs). Reads [config/social.toml](../config/social.toml) (or [config/social.en.toml](../config/social.en.toml) in English mode) and persists mutual friends lists to `data/social.json`. Exposes `SocialApi` in `ServiceRegistry`.

- **Friends & Direct Messaging**: Mutual friend requests with expiry timers, online/offline join/quit notifications, paginated list, interactive Friends GUI (`/f` / `/f gui`), and mute-aware `/msg` (`/tell`, `/w`, `/whisper`) + `/r` (`/reply`) private messaging.
- **Parties & Cross-Plugin Grouping**: Party invitations, leader promotion, `/pc` party chat, interactive Party GUI (`/p` / `/p gui`), `/p warp`, `/p duel <mode>` private party duels, automatic lobby follow (`party_auto_follow_lobby`) when the leader switches lobbies, BedWars party warp & same-team grouping, and `InSkyWars` activity display & busy guards.

| Command | Aliases | Permission | Description |
| :--- | :--- | :--- | :--- |
| `/friend [gui\|add\|accept\|decline\|remove\|list\|requests\|help]` | `f`, `friends` | none | Open the Friends GUI or manage friends and requests. |
| `/party [gui\|invite\|accept\|decline\|leave\|kick\|promote\|disband\|list\|warp\|chat\|duel <mode>\|<player>]` | `p`, `parties` | none | Open the Party GUI, manage party members, warp, or start a party duel. |
| `/pc <message>` | `pchat` | none | Send a message to party chat. |
| `/msg <player> <message>` | `tell`, `w`, `whisper` | none | Send a private message (enforces `ModerationApi` mutes). |
| `/r <message>` | `reply` | none | Reply to the last private message sender/recipient. |

## 9. Match Replay (`a05777mc-replay`)

Implemented in [crates/a05777mc-replay/src/lib.rs](../crates/a05777mc-replay/src/lib.rs). Reads [config/replay.toml](../config/replay.toml) (or [config/replay.en.toml](../config/replay.en.toml) in English mode) and stores compressed 20 Hz delta recordings (`.rplay.gz`) and index metadata asynchronously in the background under `data/replays/`. Exposes `ReplayApi` in `ServiceRegistry`.

- **Automatic Recording**: Records Duels, BedWars, and SkyWars (`ReplayMatchKind::SkyWars`, `S-` IDs) matches at 20 Hz with position/rotation delta compression, combat/equipment updates, and block edits, pruning unlocked replays by count (`max_unlocked_replays`) and age (`max_age_days`) while preserving locked replays permanently.
- **Live Read-Only NPC Playback**: Reconstructs matches in an isolated read-only world with animated player NPCs and floating nametags. Viewers control playback via an interactive hotbar: Teleport compass (slot `36`), `-10s` Rewind with block rollback (slot `38`), Slower speed (slot `39`), Pause/Resume (slot `40`), Faster speed (slot `41`, `0.25x`–`4x`), `+10s` Fast-Forward (slot `42`), and Exit bed (slot `44`), paired with a live ActionBar progress bar.
- **Browser GUI & Report Auto-Lock**: Browse recent replays via `/replay` (aliases `/replays`, `/rp`), the `duels_replays` NPC, or the `sw_replays` NPC. When a player files a `/report`, `a05777mc-moderation` calls `ReplayApi::lock_replay` so staff can review the match via `/reports watch <id>` or `/replay watch <id>` (`a05777mc.replay.staff` / `a05777mc.replay.admin`).

## 10. Staff Moderation & Player Reports (`a05777mc-moderation`)

Implemented in [crates/a05777mc-moderation/src/lib.rs](../crates/a05777mc-moderation/src/lib.rs). Reads [config/moderation.toml](../config/moderation.toml) (or [config/moderation.en.toml](../config/moderation.en.toml) in English mode) and persists mutes, tempbans, punishment history, and reports to `data/moderation.json`. Exposes `ModerationApi` in `ServiceRegistry`.

- **All-Channel Mutes & Tempbans**: Mutes block public chat, `/msg`/`/tell`, `/r`, `/pc`, and BedWars `/bw shout` with case-insensitive offline lookup. Tempbans enforce timed disconnects on `PlayerPreLoginEvent` and synchronize with the core `/unban` command so running `/unban <player>` lifts both permanent and temporary bans and logs history.
- **Interactive `/report` GUI & Replay Lock**: Players run `/report <player> [reason...]` to submit reports (with anti-spam cooldown and recent-player window). When `auto_lock_replay_on_report = true`, the target's active or latest match replay is automatically locked for staff review.

| Command | Aliases | Permission | Description |
| :--- | :--- | :--- | :--- |
| `/mute <player> [duration] [reason...]` | — | `a05777mc.moderation.mute` | Mute an online or offline player across all chat channels. |
| `/unmute <player>` | — | `a05777mc.moderation.mute` | Remove an active mute. |
| `/mutelist` | — | `a05777mc.moderation.mute` | List currently active mutes. |
| `/tempban <player> <duration> [reason...]` | — | `a05777mc.moderation.tempban` | Temporarily ban a player (e.g. `30m`, `12h`, `7d`). |
| `/untempban <player>` | `pardon-temp` | `a05777mc.moderation.tempban` | Lift an active temporary ban. |
| `/tempbanlist` | — | `a05777mc.moderation.tempban` | List currently active temporary bans. |
| `/history <player>` | `checkpunish`, `punishments` | `a05777mc.moderation.history` | View a player's punishment history. |
| `/report <player> [reason...]` | — | none | Open the Report GUI or submit a report directly (auto-locks match replay). |
| `/reports [open\|all\|claim <id>\|close <id> [note]\|watch <id>]` | — | `a05777mc.moderation.staff` | Inspect, claim, close, or watch replays attached to player reports. |

## 11. CLI Flags and Standalone Dynamic Libraries

All CLI disable flags (`--no-bwaddons`, `--no-killtitle`, `--no-owner-announcer`, `--no-skins`, `--no-auth`, `--no-duels`, `--no-skywars`, `--no-social`, `--no-replay`, `--no-moderation`) and config/data path flags (`--auth-config`, `--duels-config`, `--skywars-config`, `--skywars-data`, `--social-config`, `--replay-config`, `--moderation-config`, etc.) are listed in [CONFIGURATION.md](./CONFIGURATION.md#3-cli-flags).

To build these ten standalone plugins as shared libraries (`.so` on Linux, `.dylib` on macOS, `.dll` on Windows) and override the built-in fallbacks:

```bash
cargo build --release --lib -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-duels -p a05777mc-skywars -p a05777mc-social -p a05777mc-replay -p a05777mc-moderation
mkdir -p plugins
cp target/release/liba05777mc_{bwaddons,killtitle,owner_announcer,skins,auth,duels,skywars,social,replay,moderation}.so plugins/
```

Shared libraries use the same default relative paths (`config/*.toml`, `data/*.json`, `data/replays`) and must be built with the exact same `rustc` toolchain, build profile, and SDK as `a05777mc-server`. See [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-dynamic-plugin-abi-safety).
