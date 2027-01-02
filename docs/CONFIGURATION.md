# Configuration Reference

**English** | [简体中文](zh-CN/CONFIGURATION.md)

Configuration is split between `server.toml` at the repository root (`a05777mc_types::config::ServerConfig` in [config.rs](../crates/a05777mc-types/src/config.rs)) and per-plugin TOML files under `config/`.

Copy [server.toml.example](../server.toml.example) (Simplified Chinese default) or use the ready-to-run [server.en.toml](../server.en.toml) (English, `online_mode = false` for local play). If `--config` points to a missing file, `ServerConfig::load_or_create` writes defaults there automatically. Omitted keys fall back to `#[serde(default)]`, so existing configs keep working across updates.

## 1. Main Server Config (`server.toml` / `server.en.toml`)

### Top-Level Language Setting (`ServerLanguage`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `language` | `ServerLanguage` | `"zh"` | Server UI, commands, BedWars/lobby/addon text, anticheat alerts, and log language (`"zh"` or `"en"`; accepts aliases `zh-CN`/`zh_CN`/`cn`/`chinese` and `en-US`/`en_US`/`english`). Overridable with `--lang <zh\|en>`. |

When `language = "en"` (or `--lang en`), the CLI automatically replaces an untouched default Chinese MOTD with `"§a§la05777MC §7| §fMulti-Version BedWars Server §e(1.8.9 - 26.4.1+)"` and automatically selects the `.en.toml` bilingual configs when left at their default paths: [config/lobby.en.toml](../config/lobby.en.toml), [config/duels.en.toml](../config/duels.en.toml), [config/skywars.en.toml](../config/skywars.en.toml), [config/moderation.en.toml](../config/moderation.en.toml), [config/social.en.toml](../config/social.en.toml), and [config/replay.en.toml](../config/replay.en.toml).

### 1.1 `[network]` (`NetworkConfig`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `bind_address` | `String` | `"0.0.0.0:25565"` | TCP listen address (`IP:port`). Behind BungeeCord, bind `"127.0.0.1:25566"` or a private interface. |
| `max_players` | `u32` | `100` | Concurrent player cap shown in Server List Ping and enforced on login. |
| `motd` | `String` | `"§a§la05777MC §7\| §f全版本起床战争服务器 §e(1.8.9 - 26.4.1+)"` | Server list MOTD supporting `§` formatting codes (auto-switches to English default when `language = "en"`). |
| `online_mode` | `bool` | `true` | Enables AES-128/CFB8 encryption and `MojangSessionVerifier` (`hasJoined`). Set `false` for offline testing or behind BungeeCord. |
| `prevent_proxy_connections` | `bool` | `false` | When `online_mode = true`, appends `&ip=<client_ip>` to Mojang `hasJoined` queries. |
| `session_server_url` | `Option<String>` | `None` | Optional custom Yggdrasil `hasJoined` URL (`http://` or `https://`). Defaults to `https://sessionserver.mojang.com/session/minecraft/hasJoined`. |
| `compression_threshold` | `i32` | `256` | Zlib compression threshold in bytes (`>= threshold` compresses; any negative value disables compression). |
| `favicon_path` | `Option<String>` | `None` | Optional `64×64` PNG icon path (commented out in `server.toml.example`, e.g. `"server-icon.png"`). |
| `read_timeout_secs` | `u64` | `30` | Socket read timeout in seconds before closing idle or dead connections. |

### 1.2 `[bungeecord]` (`BungeeCordConfig`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `false` | Parses `\0`-delimited BungeeCord / Waterfall / Velocity (`legacy`) forwarding handshakes (requires `network.online_mode = false`). |
| `trusted_proxies` | `Vec<String>` | `["127.0.0.1/32", "::1/128"]` | Allowed proxy CIDRs or single IPs. Connections from other IPs are rejected before Play. |
| `forward_forge_fml` | `bool` | `false` | Accept Forge/FML (`\0FML\0`) markers inside forwarded handshakes. |

### 1.3 `[world]` (`WorldConfig`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `level_name` | `String` | `"world"` | Default world name and directory (`.mca` regions live in `<level_name>/region/`). |
| `level_type` | `String` | `"flat"` | Generator: `"flat"` (`"superflat"`), `"void"` (`"empty"`), or `"default"` (seeded terrain). |
| `seed` | `i64` | `0` | Terrain and biome seed. |
| `gamemode` | `GameMode` | `"survival"` | Default game mode: `"survival"`, `"creative"`, `"adventure"`, or `"spectator"`. |
| `difficulty` | `Difficulty` | `"normal"` | World difficulty: `"peaceful"`, `"easy"`, `"normal"`, or `"hard"`. |
| `view_distance` | `u8` | `10` | Chunk view radius (`1..=32`, vanilla default `10`). |
| `spawn_x`, `spawn_y`, `spawn_z` | `i32` | `0`, `64`, `0` | Default world spawn coordinates. |
| `pvp` | `bool` | `true` | Enable player-versus-player damage. |
| `hardcore` | `bool` | `false` | Sets the `0x08` hardcore bit in `JoinGame`. |
| `generate_structures` | `bool` | `false` | Toggle structure generation where supported. |
| `auto_save_interval_secs` | `u64` | `300` | Dirty-chunk autosave interval in seconds (`0` disables periodic saves). |
| `lobby_world` | `Option<String>` | `None` | Optional initial world name (e.g. `"bw_lobby"`) overriding the default spawn world on join. |
| `maps_dir` | `String` | `"maps"` | Root directory for minigame `.mca` and `.schematic` assets. |

### 1.4 `[plugins]` (`PluginConfig`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Master toggle for the plugin manager and dynamic library loading. |
| `directory` | `String` | `"plugins"` | Directory scanned for external `.so` / `.dylib` / `.dll` plugins. |
| `load_order` | `Vec<String>` | `[]` | Preferred plugin ID load order (subject to `PluginMetadata::dependencies`). |

### 1.5 `[performance]` (`PerformanceConfig`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `tps` | `u32` | `20` | Target tick rate (`20` TPS = `50 ms` per tick). |
| `worker_threads` | `usize` | `0` | Tokio worker threads (`0` uses available CPU cores). |
| `chunk_load_threads` | `usize` | `2` | Blocking threads reserved for chunk loading and generation. |
| `max_chunks_per_tick` | `usize` | `8` | Max chunks queued per player per tick on join or world transfer. |
| `entity_activation_range` | `f64` | `32.0` | Maximum radius around players where entities stay active (blocks). |

### 1.6 `[multiversion]` (`MultiVersionConfig`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Enables built-in multi-version translation (`1.8.9`–`26.4.1+`). Set `false` for Protocol `47` only. |
| `min_protocol` | `i32` | `47` | Lowest accepted protocol number (`47` = 1.8.9). |
| `max_protocol` | `i32` | `779` | Highest explicitly known protocol number (`779` = 26.4.1). |
| `allow_future_protocols` | `bool` | `true` | Forward-map clients above `max_protocol` onto the latest protocol era. |
| `legacy_pvp_1_8` | `bool` | `true` | Sends `generic.attack_speed = 1024.0` to `1.9+` clients on `JoinGame` to disable swing cooldowns. |

### 1.7 `[anticheat]` (`AnticheatConfig`)

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Master toggle for `a05777mc-anticheat`. |
| `alert_permission` | `String` | `"a05777mc.anticheat.alerts"` | Permission required to receive live staff alerts. |
| `bypass_permission` | `String` | `"a05777mc.anticheat.bypass"` | Permission that bypasses strict checks. |
| `vl_decay_interval_secs` | `u64` | `15` | Interval in seconds between lazy VL decay passes. |
| `vl_decay_amount` | `f64` | `1.5` | VL subtracted per decay interval. |
| `lag_compensation_ms` | `u64` | `500` | Combat rewind window in ms (internal history retains up to `1000` ms). |
| `max_ping_for_strict_checks_ms` | `u32` | `250` | Relax jitter-sensitive fallback checks above this RTT (transaction-backed checks remain active). |
| `auto_kick_enabled` | `bool` | `true` | Allow checks with `punish_action = "kick"` to disconnect players at `max_vl`. |
| `hide_enemy_health_and_enchants` | `bool` | `false` | Spoof enemy players' outbound entity metadata (health → `20.0` while alive, absorption → `0.0`) and equipment (durability → `0`, stack count → `1`, exact enchant levels replaced by a dummy glint) while preserving self, teammates, mobs, and dyed team leather armor. |
| `disabled_worlds` | `Vec<String>` | `[]` | World names where anticheat checks are bypassed (e.g. build lobbies). |

Default per-check thresholds under `[anticheat.checks.<name>]` (`AnticheatCheckConfig`; see [ANTICHEAT.md](./ANTICHEAT.md) for check details):

| Check Key | `enabled` | `setback_vl` | `max_vl` | `punish_action` |
| :--- | :---: | :---: | :---: | :--- |
| `fly` | `true` | `5.0` | `25.0` | `"kick"` |
| `speed` | `true` | `6.0` | `24.0` | `"setback"` |
| `nofall` | `true` | `5.0` | `20.0` | `"setback"` |
| `phase` | `true` | `2.0` | `12.0` | `"setback"` |
| `timer` | `true` | `6.0` | `18.0` | `"setback"` |
| `step` | `true` | `2.0` | `15.0` | `"setback"` |
| `velocity` | `true` | `5.0` | `15.0` | `"kick"` |
| `reach` | `true` | `3.0` | `12.0` | `"cancel"` |
| `killaura` | `true` | `3.0` | `15.0` | `"kick"` |
| `autoclicker` | `true` | `6.0` | `20.0` | `"cancel"` |
| `scaffold` | `true` | `4.0` | `15.0` | `"cancel"` |
| `fastbreak` | `true` | `2.0` | `12.0` | `"cancel"` |
| `bedfucker` | `true` | `1.0` | `10.0` | `"kick"` |
| `badpackets` | `true` | `1.0` | `5.0` | `"kick"` |

## 2. Built-In Plugin Configs (`config/`)

### 2.1 `config/lobby.toml` and `config/lobby.en.toml` (`a05777mc-lobby`)

[config/lobby.toml](../config/lobby.toml) (`zh`) and [config/lobby.en.toml](../config/lobby.en.toml) (`en`, auto-selected when `language = "en"` and `--lobby-config` is left at its default) configure the 4-tier lobby architecture (`LobbyConfig`): the Main Lobby (`maps/bw_lobby`), the dedicated BedWars Lobby (`maps/bedwars_lobby`), the dedicated Duels Lobby (`maps/duels_lobby`), and the dedicated SkyWars Lobby (`maps/skywars_lobby`):

| Field | Default (`zh` / `en`) | Description |
| :--- | :--- | :--- |
| `world_name` | `"bw_lobby"` | Main Lobby world name. |
| `world_dir` | `"maps/bw_lobby"` | Main Lobby `.mca` world directory. |
| `void_y` | `40.0` | Teleport players back to spawn if they fall below this Y (overridden to `60.5` in `[skywars_lobby]`). |
| `protect_blocks` | `true` | Block edits across lobbies without `a05777mc.lobby.build`. |
| `disable_pvp` | `true` | Disable player damage inside lobbies. |
| `scoreboard_title` | `"§6§l主大厅"` / `"§6§lMain Lobby"` | Main Lobby sidebar title (Tab header uses `a05777MC`; sidebar footer ends with `by a05777`). |
| `scoreboard_footer` | `"§etest.rustmc.dev"` | Footer address shown on sidebar and Tablist. |
| `[spawn]` | `{ x=0.5, y=65.0, z=0.5, yaw=180.0, pitch=0.0 }` | Main Lobby spawn coordinates and facing. |
| `[[npcs]]` | 3 Main Lobby gateway NPCs | `goto_bedwars`, `goto_duels`, and `goto_skywars` symmetrical gateway NPCs (each with `id`, `name`, `x/y/z/yaw/pitch`, `action`, `look_at_players`, `skin_name`, `hologram_lines`). |
| `[bedwars_lobby]` | `world_name = "bedwars_lobby"`, `world_dir = "maps/bedwars_lobby"` | Dedicated BedWars Lobby (`enabled`, `spawn`, `scoreboard_title`, and 8 `[[bedwars_lobby.npcs]]`: Solo, Doubles, Quads, Quick Join, Stats, Quick Buy, Rush, Return to Main Lobby). |
| `[duels_lobby]` | `world_name = "duels_lobby"`, `world_dir = "maps/duels_lobby"` | Dedicated Duels Lobby (`enabled`, `spawn`, `scoreboard_title`, and 10 `[[duels_lobby.npcs]]`: 7 Duels modes, Kit Layout Editor, Match Replays, Return to Main Lobby). |
| `[skywars_lobby]` | `world_name = "skywars_lobby"`, `world_dir = "maps/skywars_lobby"`, `void_y = 60.5` | Dedicated SkyWars Lobby (`enabled`, `spawn = (0.5, 65.0, 12.5)`, `scoreboard_title`, and 6 `[[skywars_lobby.npcs]]`: Normal Solo, Insane Solo, SkyWars Kits, Perk Manager, Match Replays, Return to Main Lobby). |

### 2.2 `config/bedwars/bedwars.toml` (`BedwarsGlobalConfig`)

Global BedWars settings in [config/bedwars/bedwars.toml](../config/bedwars/bedwars.toml):

| Field | Default | Description |
| :--- | :--- | :--- |
| `lobby_world` | `"bw_lobby"` | World players return to after a match or `/bw leave`. |
| `stats_file` | `"data/bedwars_stats.json"` | Stats JSON path (relative paths resolve under the plugin data directory). |
| `arenas_dir` | `"config/bedwars/arenas"` | Directory scanned for arena TOML configs. |
| `countdown_seconds` | `20` | Standard countdown once `min_players` is met (seconds). |
| `fast_countdown_seconds` | `5` | Shortened countdown at 75% capacity (seconds). |
| `respawn_seconds` | `5` | Spectator respawn delay while bed is alive (seconds). |
| `reconnect_grace_seconds` | `120` | Reconnect window for `/bw rejoin` (seconds). |
| `kill_credit_seconds` | `10` | Attribution window for last-hit void kills (seconds). |
| `void_kill_y` | `35.0` | Global void kill Y (overridable per arena via `void_y`). |

Phase timings and reward payouts live in two sub-tables (struct defaults for `sudden_death_secs` and `game_over_secs` are `2100` and `2400` if omitted from TOML):

```toml
[phase_schedule]
diamond_ii_secs = 360
emerald_ii_secs = 720
diamond_iii_secs = 1080
emerald_iii_secs = 1440
bed_destruction_secs = 1800
sudden_death_secs = 2160
game_over_secs = 2520

[rewards]
win_coins = 100
kill_coins = 15
final_kill_coins = 30
bed_break_coins = 50
win_xp = 250
kill_xp = 25
final_kill_xp = 50
bed_break_xp = 75
participation_xp = 25
```

### 2.3 `config/bedwars/arenas/*.toml` (`ArenaConfig`)

All 36 original arena configs across 18 procedurally generated worlds under [config/bedwars/arenas/](../config/bedwars/arenas/) (examples: [sunspire.toml](../config/bedwars/arenas/sunspire.toml), [clockwork_foundry.toml](../config/bedwars/arenas/clockwork_foundry.toml), [invasion.toml](../config/bedwars/arenas/invasion.toml), [crimson_sanctum_4v4.toml](../config/bedwars/arenas/crimson_sanctum_4v4.toml), [rush_sunspire.toml](../config/bedwars/arenas/rush_sunspire.toml), [rush_clockwork.toml](../config/bedwars/arenas/rush_clockwork.toml)) share one schema:

- Top-level metadata: `id`, `display_name`, `mode` (`"solo"`, `"doubles"`, `"trios"`, `"quads"`, `"4v4"`, `"rush"`), `min_players`, `max_players`, `team_size`, `world_name`, `world_dir`, `void_y`, `enabled`.
- Shared points and bounds: `[waiting_lobby]`, `[spectator_spawn]`, `[bounds_min]`, `[bounds_max]`.
- `[[teams]]`: per-team `color`, `spawn`, `bed_foot`, `bed_head`, `forge`, `shop_npc`, `upgrade_npc`.
- `[[diamond_generators]]` and `[[emerald_generators]]`: coordinates `(x, y, z)` and optional `tier_override`.

### 2.4 `config/bwaddons.toml` (`a05777mc-bwaddons`)

Defined in [config/bwaddons.toml](../config/bwaddons.toml) (`BwAddonsConfig`):

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `quick_deposit_enabled` | `bool` | `true` | Enable left-click currency deposit into chests and ender chests during matches. |
| `rush` | `Vec<String>` | `["rush_sunspire", "rush_clockwork", "rush_amber", "rush_oasis_4v4"]` | Arena IDs running Rush Mode (3-layer bed protection, Tier-4 forge, Fast Bridge). |
| `fast_bridge_max_blocks` | `usize` | `5` | Max blocks extended per placement in Fast Bridge (`0` disables). |
| `fast_bridge_period_ticks` | `u64` | `2` | Ticks between extended blocks in Fast Bridge. |

### 2.5 `config/owner_announcer.toml` and `data/kill_titles.json`

- [config/owner_announcer.toml](../config/owner_announcer.toml) (`OwnerAnnouncerConfig`) configures `[announcements_by_uuid]`, case-insensitive `[announcements]` (bundled examples cover `a05777`, `a057`, `ikev2`, `kk9x`; missing file defaults to empty), and `allow_offline_username_match`.
- `data/kill_titles.json` is written automatically by `a05777mc-killtitle` as sorted JSON mapping UUIDs to cumulative kill counts.

### 2.6 `config/skins.toml` (`a05777mc-skins`)

Settings in [config/skins.toml](../config/skins.toml) (`SkinsConfig`); cached textures and custom bindings persist to `data/skins_cache.json`:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Enable automatic skin restoration and `/skin`. |
| `restore_on_join` | `bool` | `true` | Fetch the matching premium skin by username on join for offline/skinless players. |
| `overwrite_existing_textures` | `bool` | `false` | Overwrite existing Mojang/BungeeCord `textures` on join even without a custom `/skin` binding. |
| `cache_ttl_secs` | `u64` | `21600` | Memory/disk cache TTL in seconds (6 hours). |
| `command_cooldown_secs` | `u64` | `10` | Per-player cooldown between `/skin` commands (seconds). |
| `http_timeout_secs` | `u64` | `5` | Timeout for Mojang/Ashcon HTTP calls (clamped to `1..=30` s). |
| `fallback_api_enabled` | `bool` | `true` | Fall back to Ashcon when Mojang returns HTTP 429 or times out. |
| `default_skin` | `String` | `""` | Optional fallback username when no matching premium skin exists (empty disables). |

### 2.7 `config/auth.toml` (`a05777mc-auth`)

Settings in [config/auth.toml](../config/auth.toml) (`AuthConfig`, 21 fields); accounts and sessions persist to `data/auth.json` with atomic replacement and Unix `0o600` permissions. The plugin automatically skips password login in online mode (`online_mode = true`, unless `require_in_online_mode = true`) and in BungeeCord / Velocity proxy mode (`bungeecord.enabled = true` or `--bungeecord`, unless `require_in_bungeecord_mode = true`). Downstream proxy sub-servers no longer need `--no-auth` by default; set `require_in_bungeecord_mode = true` only on a dedicated offline proxy AuthLobby server.

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Enable offline-mode registration and password login. |
| `require_in_online_mode` | `bool` | `false` | Require password login even when `network.online_mode = true`. |
| `require_in_bungeecord_mode` | `bool` | `false` | Require password login when `bungeecord.enabled = true` (or `--bungeecord`). Default `false` disables auth automatically behind proxies; set `true` only on a dedicated offline AuthLobby server. |
| `min_password_length` | `usize` | `6` | Minimum password length in characters (clamped to `4..=64`). |
| `max_password_length` | `usize` | `64` | Maximum password length in characters (`min_password_length..=120`, also capped at 120 UTF-16 units). |
| `forbid_username_as_password` | `bool` | `true` | Reject passwords matching the player's username (case-insensitive). |
| `forbid_common_weak_passwords` | `bool` | `true` | Reject common weak passwords (`123456`, `password`, `qwerty`, etc.). |
| `auth_timeout_seconds` | `u64` | `60` | Kick unauthenticated players after this many seconds (`10..=600`). |
| `reminder_interval_seconds` | `u64` | `5` | Interval between login/register reminders in seconds (`2..=60`). |
| `max_failed_attempts` | `u32` | `5` | Consecutive wrong passwords before locking `(current IP + account)` without affecting other IPs; `3×` total failures from one IP across accounts lock that IP (`1..=50`). |
| `lockout_seconds` | `u64` | `300` | Temporary `(IP + account)` and per-IP spray lockout duration in seconds (`10..=86400`). |
| `max_accounts_per_ip` | `usize` | `3` | Maximum accounts registered from one IP (`0` = unlimited, `0..=1000`). |
| `session_enabled` | `bool` | `true` | Auto-resume login when reconnecting from the same IP. |
| `session_timeout_seconds` | `u64` | `600` | Same-IP session resume window in seconds (`0` disables persistence, `0..=86400`). |
| `enforce_exact_username_case` | `bool` | `true` | Reject logins whose username casing differs from the registered account. |
| `apply_blindness` | `bool` | `true` | Apply blindness effect while unauthenticated. |
| `hide_inventory` | `bool` | `true` | Hide client inventory slots while unauthenticated. |
| `protect_unauthenticated_damage` | `bool` | `true` | Prevent unauthenticated players from taking or dealing damage. |
| `allowed_unauth_commands` | `Vec<String>` | `["login", "l", "register", "reg"]` | Commands permitted before login (without leading `/`, case-insensitive). |
| `pbkdf2_iterations` | `u32` | `120000` | PBKDF2-HMAC-SHA256 iteration count for new hashes (`10000..=1000000`). |
| `max_stored_accounts` | `usize` | `100000` | Maximum accounts stored in `data/auth.json` (`100..=1000000`). |

### 2.8 `config/duels.toml` & `config/duels.en.toml` (`a05777mc-duels`)

Settings in [config/duels.toml](../config/duels.toml) (Chinese) and [config/duels.en.toml](../config/duels.en.toml) (auto-selected in `language = "en"` mode when `--duels-config` is left at default). Player wins, losses, streaks, kit layouts, and leaderboard records persist to `data/duels.json`. Configures match timings (`countdown_secs`, `max_match_secs`, `ending_secs`), mode parameters (`classic_fire_duration_secs`, `pearl_cooldown_secs`, `challenge_timeout_secs`, `boxing_hits_to_win`), pooled concurrent arena instances (`warm_instances_per_map`, `max_instances_per_map`, `idle_reap_secs`), the `[lobby_npc]` entry, and the 5 `[[arenas]]` templates (`colosseum`, `courtyard`, `temple`, `oasis`, `glacier`) supporting all 7 modes (`Classic`, `NoDebuff`, `BuildUHC`, `Boxing`, `Bow`, `OP`, `Combo`).

### 2.9 `config/skywars.toml` & `config/skywars.en.toml` (`a05777mc-skywars`)

Settings in [config/skywars.toml](../config/skywars.toml) (Chinese) and [config/skywars.en.toml](../config/skywars.en.toml) (auto-selected in `language = "en"` mode when `--skywars-config` is left at default). Player stats, selected kits, and perk toggles persist asynchronously to `data/skywars.json`.

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Enable Solo SkyWars (`SoloNormal` & `SoloInsane`). |
| `min_players` / `max_players` | `usize` | `2` / `12` | Minimum players to start countdown and maximum players per match. |
| `countdown_seconds` / `fast_countdown_seconds` / `fast_countdown_threshold` | `u64` / `u64` / `usize` | `10` / `5` / `8` | Standard countdown, shortened fast countdown, and player threshold triggering fast countdown. |
| `refill_1_seconds` / `refill_2_seconds` / `doom_seconds` | `u64` | `180` / `300` / `420` | Timestamps for Chest Refill 1, Chest Refill 2, and Doom phase (seconds). |
| `max_match_seconds` / `ending_seconds` | `u64` | `600` / `6` | Hard match time limit and post-victory celebration duration (seconds). |
| `warm_instances_per_map` / `max_instances_per_map` / `idle_reap_seconds` | `usize` / `usize` / `u64` | `1` / `4` / `120` | Pooled concurrent arena instances per map template and idle cleanup interval. |
| `[perk_unlock_games]` | table | `nourishment = 3`, `arrow_recovery = 5`, `juggernaut = 10`, `blazing_arrows = 20`, `ender_mastery = 30`, `bulldozer = 50` | Completed SkyWars matches required to unlock each classic perk (unlocked perks default OFF until toggled via `/sw perks`). |
| `[[arenas]]` | array | 4 templates (`aether`, `frostpeak`, `sakura`, `oasis`) | 12 spawn coordinates (`y = 76.0`), 36 `island_chests` (3/island), 6 `mid_chests`, `spectator_spawn`, `void_y = 32.0`, and `bounds` (`[-68..=68], y = 32..=112`). |

### 2.10 `config/social.toml` & `config/social.en.toml` (`a05777mc-social`)

Settings in [config/social.toml](../config/social.toml) (Chinese) and [config/social.en.toml](../config/social.en.toml) (auto-selected in `language = "en"` mode); friends lists persist to `data/social.json`:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Enable friends, private messaging, and party features. |
| `max_friends` | `usize` | `100` | Maximum mutual friends per player. |
| `friend_request_expiry_secs` | `u64` | `60` | Expiration window for pending friend requests (seconds). |
| `friend_join_quit_notify` | `bool` | `true` | Notify online friends when a friend joins or leaves. |
| `friends_list_page_size` | `usize` | `8` | Entries per page in `/f list`. |
| `private_message_enabled` | `bool` | `true` | Enable `/msg` and `/r` direct messaging. |
| `private_message_max_len` | `usize` | `256` | Maximum character length of a private message. |
| `max_party_size` | `usize` | `8` | Maximum members allowed in one party (including leader). |
| `party_invite_expiry_secs` | `u64` | `60` | Expiration window for pending party invites (seconds). |
| `party_offline_grace_secs` | `u64` | `60` | Grace window before removing a disconnected member (`0` = immediate). |
| `party_auto_follow_lobby` | `bool` | `true` | Auto-warp idle lobby party members when the leader switches lobby worlds. |
| `default_party_duel_mode` | `String` | `"classic"` | Default Duels mode used by `/p duel` when no mode argument is passed. |
| `party_chat_max_len` | `usize` | `256` | Maximum character length of a `/pc` message. |

### 2.11 `config/replay.toml` & `config/replay.en.toml` (`a05777mc-replay`)

Settings in [config/replay.toml](../config/replay.toml) (Chinese) and [config/replay.en.toml](../config/replay.en.toml) (auto-selected in `language = "en"` mode); 20 Hz delta `.rplay.gz` recordings are stored asynchronously under `data/replays/`:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Enable match recording and live NPC replay playback. |
| `record_duels` / `record_bedwars` / `record_skywars` | `bool` | `true` / `true` / `true` | Toggle automatic recording for Duels, BedWars, and SkyWars (`S-`) matches. |
| `max_record_ticks` | `u32` | `24000` | Maximum ticks recorded per match (`24000` = 20 minutes). |
| `max_unlocked_replays` | `usize` | `100` | Retention cap for unlocked replays (locked replays are kept permanently). |
| `max_age_days` | `u64` | `7` | Auto-prune unlocked replays older than this many days. |
| `position_epsilon` / `rotation_epsilon` | `f64` / `f32` | `0.002` / `0.5` | Delta compression thresholds for entity positions and rotations. |
| `default_playback_speed` | `f32` | `1.0` | Initial playback speed (`0.25x`–`4x` selectable in hotbar). |
| `scrub_ticks` | `u32` | `200` | Tick step for `-10s` rewind and `+10s` fast-forward hotbar buttons. |
| `max_concurrent_playbacks` | `usize` | `32` | Maximum simultaneous replay playback sessions. |
| `actionbar_update_interval_ticks` | `u32` | `5` | Refresh interval for playback ActionBar progress display. |
| `scoreboard_footer` / `fallback_lobby_world` | `String` | `"§etest.rustmc.dev"` / `"bw_lobby"` | Replay sidebar footer and fallback return lobby world/spawn. |

### 2.12 `config/moderation.toml` & `config/moderation.en.toml` (`a05777mc-moderation`)

Settings in [config/moderation.toml](../config/moderation.toml) (Chinese) and [config/moderation.en.toml](../config/moderation.en.toml) (auto-selected in `language = "en"` mode); active mutes, temporary bans, punishment history, and player reports persist to `data/moderation.json`:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `enabled` | `bool` | `true` | Enable moderation commands and player report workflows. |
| `default_mute_duration` | `String` | `""` | Default duration when `/mute <player> [reason]` omits one (empty or `"perm"` = permanent). |
| `default_mute_reason` / `default_tempban_reason` | `String` | Localized defaults | Fallback reasons when omitted by staff. |
| `report_cooldown_secs` | `u64` | `60` | Per-player cooldown between `/report` submissions (`0` disables). |
| `recent_player_window_secs` | `u64` | `600` | Window during which a recently disconnected player can still be reported. |
| `notify_console_on_report` | `bool` | `true` | Mirror incoming player report alerts to the server console. |
| `auto_lock_replay_on_report` | `bool` | `true` | Automatically lock the reported player's active or latest match replay via `ReplayApi`. |
| `max_history_entries` / `max_closed_reports` | `usize` | `2000` / `1000` | Retention caps in `data/moderation.json`. |

## 3. CLI Flags

All 42 command-line flags accepted by `a05777mc-server` ([crates/a05777mc-server/src/main.rs](../crates/a05777mc-server/src/main.rs)):

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--config <PATH>` | `server.toml` | Main server config file (created with defaults if missing; pass `server.en.toml` for English). |
| `--lang <zh\|en>` | config value | Override server UI and log language (`zh` or `en`). |
| `--bind <ADDR>` | config value | Override TCP listen address. |
| `--bungeecord` | `false` | Enable BungeeCord forwarding and force `network.online_mode = false`. |
| `--world-gen <TYPE>` | config value | Override default world generator (`flat`, `void`, `empty`, `default`). |
| `--world-dir <PATH>` | config value | Override default world Anvil storage directory. |
| `--plugins-dir <DIR>` | config value | Override external `cdylib` plugins directory. |
| `--data-dir <PATH>` | `data` | Persistent server data directory (`ops.json`, `banned-players.json`). |
| `--log-level <LEVEL>` | `info` | Log level (`error`, `warn`, `info`, `debug`, `trace`). |
| `--with-example-plugin` | `false` | Enable built-in fallback `ExamplePlugin` (disabled by default in production). |
| `--no-example-plugin` | `false` | Disable built-in fallback `ExamplePlugin`. |
| `--no-bedwars` | `false` | Disable built-in fallback `BedwarsPlugin`. |
| `--no-bwaddons` | `false` | Disable built-in fallback `BwAddonsPlugin`. |
| `--no-lobby` | `false` | Disable built-in fallback `LobbyPlugin`. |
| `--no-killtitle` | `false` | Disable built-in fallback `KillTitlePlugin`. |
| `--no-owner-announcer` | `false` | Disable built-in fallback `OwnerAnnouncerPlugin`. |
| `--no-skins` | `false` | Disable built-in fallback `SkinsPlugin`. |
| `--no-auth` | `false` | Disable built-in fallback `AuthPlugin`. |
| `--no-duels` | `false` | Disable built-in fallback `DuelsPlugin`. |
| `--no-skywars` | `false` | Disable built-in fallback `SkywarsPlugin`. |
| `--no-moderation` | `false` | Disable built-in fallback `ModerationPlugin`. |
| `--no-social` | `false` | Disable built-in fallback `SocialPlugin`. |
| `--no-replay` | `false` | Disable built-in fallback `ReplayPlugin`. |
| `--bedwars-config <PATH>` | `config/bedwars/bedwars.toml` | BedWars global config path (also locates `config/bedwars/`). |
| `--bwaddons-config <PATH>` | `config/bwaddons.toml` | `BwAddonsPlugin` config path. |
| `--lobby-config <PATH>` | `config/lobby.toml` | 4-tier lobby config path (auto-selects `config/lobby.en.toml` in `language = "en"` mode if left at default). |
| `--killtitle-data <PATH>` | `data/kill_titles.json` | JSON persistence path for `KillTitlePlugin`. |
| `--owner-announcer-config <PATH>` | `config/owner_announcer.toml` | `OwnerAnnouncerPlugin` config path. |
| `--skins-config <PATH>` | `config/skins.toml` | `SkinsPlugin` config path. |
| `--skins-data <PATH>` | `data/skins_cache.json` | JSON cache and binding storage path for `SkinsPlugin`. |
| `--auth-config <PATH>` | `config/auth.toml` | `AuthPlugin` config path. |
| `--auth-data <PATH>` | `data/auth.json` | JSON account storage path for `AuthPlugin`. |
| `--duels-config <PATH>` | `config/duels.toml` | `DuelsPlugin` config path (auto-selects `config/duels.en.toml` in `language = "en"` mode if left at default). |
| `--duels-data <PATH>` | `data/duels.json` | JSON stats, kit layouts, and leaderboard storage path for `DuelsPlugin`. |
| `--skywars-config <PATH>` | `config/skywars.toml` | `SkywarsPlugin` config path (auto-selects `config/skywars.en.toml` in `language = "en"` mode if left at default). |
| `--skywars-data <PATH>` | `data/skywars.json` | JSON stats, kit selections, and perk toggles storage path for `SkywarsPlugin`. |
| `--moderation-config <PATH>` | `config/moderation.toml` | `ModerationPlugin` config path (auto-selects `config/moderation.en.toml` in `language = "en"` mode if left at default). |
| `--moderation-data <PATH>` | `data/moderation.json` | JSON punishments and reports storage path for `ModerationPlugin`. |
| `--social-config <PATH>` | `config/social.toml` | `SocialPlugin` config path (auto-selects `config/social.en.toml` in `language = "en"` mode if left at default). |
| `--social-data <PATH>` | `data/social.json` | JSON friends persistence path for `SocialPlugin`. |
| `--replay-config <PATH>` | `config/replay.toml` | `ReplayPlugin` config path (auto-selects `config/replay.en.toml` in `language = "en"` mode if left at default). |
| `--replay-data <PATH>` | `data/replays` | Directory storing `.rplay.gz` replay recordings and index metadata. |

## 4. Migrating from Vanilla `server.properties`

`ServerConfig::from_server_properties_str(s: &str)` converts an existing `server.properties` file into `ServerConfig`. Unknown or malformed keys fall back to defaults, and `[multiversion]` / `[anticheat]` populate with default sections.

| `server.properties` Key | Target `ServerConfig` Field | Conversion |
| :--- | :--- | :--- |
| `language` | `language` | Parsed by `ServerLanguage::parse_str` (`"zh"`/`"en"` and standard aliases). |
| `server-ip` + `server-port` | `network.bind_address` | `"{server_ip}:{server_port}"` (brackets bare IPv6; defaults to `"0.0.0.0:25565"`). |
| `max-players` | `network.max_players` | Parsed as `u32`. |
| `motd` | `network.motd` | Kept verbatim. |
| `online-mode` | `network.online_mode` | Parsed as `bool`. |
| `prevent-proxy-connections` | `network.prevent_proxy_connections` | Parsed as `bool`. |
| `network-compression-threshold` | `network.compression_threshold` | Parsed as `i32`. |
| `level-name` | `world.level_name` | Non-empty value replaces default. |
| `level-type` | `world.level_type` | Lowercased (e.g. `"DEFAULT"` → `"default"`). |
| `level-seed` | `world.seed` | Parsed as `i64`. |
| `gamemode` | `world.gamemode` | Parsed by `GameMode::from_str_name` (`0`/`survival`/`s`, `1`/`creative`/`c`, `2`/`adventure`/`a`, `3`/`spectator`/`sp`). |
| `difficulty` | `world.difficulty` | Parsed by `Difficulty::from_str_name` (`0`/`peaceful`, `1`/`easy`, `2`/`normal`, `3`/`hard`). |
| `view-distance` | `world.view_distance` | Parsed as `u8`. |
| `pvp` | `world.pvp` | Parsed as `bool`. |
| `hardcore` | `world.hardcore` | Parsed as `bool`. |
| `generate-structures` | `world.generate_structures` | Parsed as `bool`. |

```rust
use a05777mc_types::ServerConfig;

let props = std::fs::read_to_string("server.properties")?;
let cfg = ServerConfig::from_server_properties_str(&props);
std::fs::write("server.toml", cfg.to_toml_string()?)?;
```
