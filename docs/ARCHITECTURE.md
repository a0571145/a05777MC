# Architecture

**English** | [简体中文](zh-CN/ARCHITECTURE.md)

a05777MC is split into 22 Cargo crates (`a05777mc-*`) built on Rust and Tokio. All world storage, physics, anticheat checks, and plugin APIs operate against canonical Minecraft 1.8.9 (Protocol 47) structs, while a per-connection `VersionTranslator` handles wire differences for `1.8.9`–`26.4.1+` clients at the socket edge.

## 1. Workspace Structure (22 Crates)

### 1.1 Crate Responsibilities

| Crate | Manifest | Responsibility |
| :--- | :--- | :--- |
| `a05777mc-types` | [Cargo.toml](../crates/a05777mc-types/Cargo.toml) | Value types (`BlockPos`, `Location`, `BlockState`, `ItemStack`, `ChatComponent`, `GameProfile`, `NpcSpec`) and `ServerConfig`. |
| `a05777mc-nbt` | [Cargo.toml](../crates/a05777mc-nbt/Cargo.toml) | Binary NBT reader/writer (Modified UTF-8, Gzip/Zlib, max depth 512) and SNBT formatting. |
| `a05777mc-protocol` | [Cargo.toml](../crates/a05777mc-protocol/Cargo.toml) | Protocol 47 codecs, framing (`PacketCodec`, `MinecraftStream`), `VersionTranslator`, Configuration phase, Network NBT, and BungeeCord framing. |
| `a05777mc-world` | [Cargo.toml](../crates/a05777mc-world/Cargo.toml) | Block registry, chunk sections, lighting, `WorldManager`, `ArenaChangeTracker`, `AnvilStorage`, `Schematic`, `map_builder`, 4-tier lobby builders, 18 BedWars generators, 4 SkyWars generators, and 5 Duels arena generators. |
| `a05777mc-plugin` | [Cargo.toml](../crates/a05777mc-plugin/Cargo.toml) | Plugin SDK: `Plugin`, `PluginManager`, `declare_plugin!`, `EventBus`, `ServiceRegistry`, cross-plugin service traits (`AuthApi`, `LobbyApi`, `DuelsApi`, `SkywarsApi`, `SocialApi`, `ModerationApi`, `ReplayApi`), commands, `TaskScheduler`, `ServerHandle`, `MockServerHandle`, `BungeeApi`. |
| `a05777mc-anticheat` | [Cargo.toml](../crates/a05777mc-anticheat/Cargo.toml) | In-process prediction anticheat (`AnticheatEngine`) with 14 check families, 1000 ms AABB history, `BlockLookup`, alerts, and VL escalation. |
| `a05777mc-server` | [Cargo.toml](../crates/a05777mc-server/Cargo.toml) | Async server core (`ServerBuilder`/`Server`/`RunningServer`), 20 TPS tick loop, `MojangSessionVerifier`, native multi-version workstations (`52`/`53`/`54`), `anticheat_bridge`, virtual entities, and CLI binary. |
| `a05777mc-example-plugin` | [Cargo.toml](../crates/a05777mc-example-plugin/Cargo.toml) | Dual `rlib` + `cdylib` opt-in example plugin (`ExamplePlugin`) demonstrating events, commands, timers, and `BungeeApi`. |
| `a05777mc-bedwars-api` | [Cargo.toml](../crates/a05777mc-bedwars-api/Cargo.toml) | Contract crate defining `BedwarsApi`, 17 `Bedwars*Event` structs, 10 extension hooks, and stats/config models. |
| `a05777mc-bedwars` | [Cargo.toml](../crates/a05777mc-bedwars/Cargo.toml) | Multi-arena BedWars engine (`rlib` + `cdylib`): lazy arena loading, idle tick-skipping, shop, upgrades, traps, tactical items, spectator teleporter, party-aware join/warp, rollback, and stats. |
| `a05777mc-skywars` | [Cargo.toml](../crates/a05777mc-skywars/Cargo.toml) | Solo SkyWars (`rlib` + `cdylib`): `SoloNormal` & `SoloInsane` across 4 original 12-island arenas, 8 classic free Kits, 6 progression-unlocked Perks, glass cages, tiered chests/refills, ore auto-smelt, soft spectator mode, Replay `S-` integration, and async JSON stats. |
| `a05777mc-duels` | [Cargo.toml](../crates/a05777mc-duels/Cargo.toml) | 7-mode `1v1`/`2v2` Duels (`rlib` + `cdylib`): `/duel` selector GUI, Kit Layout Editor (`/duel kit`), queues, challenges, spectator teleporter, stats/leaderboards, and 5 scenic `48×48` arenas. |
| `a05777mc-lobby` | [Cargo.toml](../crates/a05777mc-lobby/Cargo.toml) | 4-tier lobby plugin (`rlib` + `cdylib`): manages `bw_lobby`, `bedwars_lobby`, `duels_lobby`, and `skywars_lobby` with 27 NPCs, live holograms, head tracking, protection, Game Selector & Lobby Switcher GUIs, and scoreboards. |
| `a05777mc-bwaddons` | [Cargo.toml](../crates/a05777mc-bwaddons/Cargo.toml) | BedWars gameplay extensions (`rlib` + `cdylib`): Quick Deposit and Rush Mode. |
| `a05777mc-killtitle` | [Cargo.toml](../crates/a05777mc-killtitle/Cargo.toml) | Persistent 4-tier kill titles (`rlib` + `cdylib`), chat prefixes, Tablist sorting, and `data/kill_titles.json` storage. |
| `a05777mc-owner-announcer` | [Cargo.toml](../crates/a05777mc-owner-announcer/Cargo.toml) | Config-driven join banners (`rlib` + `cdylib`) matching UUID first and case-insensitive usernames second. |
| `a05777mc-skins` | [Cargo.toml](../crates/a05777mc-skins/Cargo.toml) | Offline skin restoration and live `/skin` switcher (`rlib` + `cdylib`) using pure-Rust TLS and disk caching. |
| `a05777mc-auth` | [Cargo.toml](../crates/a05777mc-auth/Cargo.toml) | Offline-mode account registration, PBKDF2-HMAC-SHA256 login, same-IP session resume, and pre-login lockdown (`rlib` + `cdylib`). |
| `a05777mc-social` | [Cargo.toml](../crates/a05777mc-social/Cargo.toml) | Friends, private messaging, and Party system (`rlib` + `cdylib`): `/f`, `/p`, `/pc`, `/msg`, `/r`, `/p warp`, `/p duel`, lobby auto-follow, BedWars party grouping, and GUIs. |
| `a05777mc-replay` | [Cargo.toml](../crates/a05777mc-replay/Cargo.toml) | 20 Hz delta `.rplay.gz` match recording (async background storage) and live NPC playback (`rlib` + `cdylib`) for Duels, BedWars & SkyWars (`S-`) with rewind/speed hotbar, browser GUI, and report auto-locking. |
| `a05777mc-moderation` | [Cargo.toml](../crates/a05777mc-moderation/Cargo.toml) | Staff moderation and player reports (`rlib` + `cdylib`): `/mute`, `/tempban`, `/history`, unified `/unban` sync, `/report` GUI with auto replay lock, and `/reports`. |
| `a05777mc-integration-tests` | [Cargo.toml](../crates/a05777mc-integration-tests/Cargo.toml) | Real-TCP end-to-end tests using a multi-version `MockMcClient`. |

### 1.2 Dependency Graph

```mermaid
flowchart TD
    types["a05777mc-types"]
    nbt["a05777mc-nbt"]
    protocol["a05777mc-protocol"]
    world["a05777mc-world"]
    plugin["a05777mc-plugin"]
    anticheat["a05777mc-anticheat"]
    example["a05777mc-example-plugin"]
    bwapi["a05777mc-bedwars-api"]
    bedwars["a05777mc-bedwars"]
    skywars["a05777mc-skywars"]
    duels["a05777mc-duels"]
    lobby["a05777mc-lobby"]
    bwaddons["a05777mc-bwaddons"]
    killtitle["a05777mc-killtitle"]
    owner["a05777mc-owner-announcer"]
    skins["a05777mc-skins"]
    auth["a05777mc-auth"]
    social["a05777mc-social"]
    replay["a05777mc-replay"]
    moderation["a05777mc-moderation"]
    server["a05777mc-server"]
    tests["a05777mc-integration-tests"]

    types --> nbt
    protocol --> types
    protocol --> nbt
    world --> types
    world --> nbt
    plugin --> types
    anticheat --> types
    anticheat --> world
    example --> types
    example --> plugin
    bwapi --> types
    bwapi --> plugin
    bedwars --> types
    bedwars --> plugin
    bedwars --> bwapi
    skywars --> types
    skywars --> plugin
    skywars --> bwapi
    duels --> types
    duels --> plugin
    duels --> bwapi
    lobby --> types
    lobby --> plugin
    lobby --> bwapi
    bwaddons --> types
    bwaddons --> plugin
    bwaddons --> bwapi
    killtitle --> types
    killtitle --> plugin
    killtitle --> bwapi
    owner --> types
    owner --> plugin
    skins --> types
    skins --> plugin
    auth --> types
    auth --> plugin
    auth --> bwapi
    social --> types
    social --> plugin
    social --> bwapi
    replay --> types
    replay --> plugin
    replay --> bwapi
    moderation --> types
    moderation --> plugin

    server --> types
    server --> nbt
    server --> protocol
    server --> world
    server --> plugin
    server --> anticheat
    server --> example
    server --> bedwars
    server --> skywars
    server --> duels
    server --> lobby
    server --> bwaddons
    server --> killtitle
    server --> owner
    server --> skins
    server --> auth
    server --> social
    server --> replay
    server --> moderation

    tests --> types
    tests --> protocol
    tests -. "dev-dependencies" .-> world
    tests -. "dev-dependencies" .-> plugin
    tests -. "dev-dependencies" .-> server
    tests -. "dev-dependencies" .-> anticheat
    tests -. "dev-dependencies" .-> example
    tests -. "dev-dependencies" .-> bwapi
    tests -. "dev-dependencies" .-> bedwars
    tests -. "dev-dependencies" .-> skywars
    tests -. "dev-dependencies" .-> duels
    tests -. "dev-dependencies" .-> lobby
    tests -. "dev-dependencies" .-> bwaddons
    tests -. "dev-dependencies" .-> killtitle
    tests -. "dev-dependencies" .-> owner
    tests -. "dev-dependencies" .-> skins
    tests -. "dev-dependencies" .-> auth
    tests -. "dev-dependencies" .-> social
    tests -. "dev-dependencies" .-> replay
    tests -. "dev-dependencies" .-> moderation
```

## 2. Tokio Network I/O and the 20 TPS Tick Loop

`Server::start` in [crates/a05777mc-server/src/server.rs](../crates/a05777mc-server/src/server.rs) spawns three long-lived tasks coordinated through a `tokio::sync::watch` shutdown signal:

```mermaid
flowchart LR
    Listener["run_accept_loop (TcpListener + TCP_NODELAY)"] -->|"tokio::spawn"| Conn["connection::handle_connection (1 task per client)"]
    Conn <-->|"players / worlds / anticheat"| Inner["Arc<ServerInner>"]
    Tick["run_tick_loop (50ms / 20 TPS)"] -->|"worlds.tick_all / KeepAlive / AC Decay / Scheduler / Save"| Inner
    Lifecycle["lifecycle_handle (watches shutdown_rx)"] -->|"kick players -> join loops -> disable_all -> worlds.save_all"| Inner
```

### 2.1 Accept Loop (`run_accept_loop`)

The listener wraps a non-blocking `tokio::net::TcpListener`. Every accepted socket immediately gets `TCP_NODELAY = true` so Nagle buffering does not delay small movement or combat packets, then hands the socket to a dedicated `connection::handle_connection` task.

### 2.2 20 TPS Main Loop (`run_tick_loop`)

The loop ticks every `1000 / performance.tps.max(1)` ms (50 ms at 20 TPS) using `MissedTickBehavior::Skip`, so a brief stall does not cause a catch-up burst. Each tick runs six steps:

1. Sample measured TPS over a 20-tick sliding window and store it in `ServerInner::tps`.
2. Call `server.worlds.tick_all()` to advance `world_age` and `time_of_day` (mod `24_000`) on loaded worlds.
3. Run periodic sync tasks:
   - Every 20 ticks (1 s), send `TimeUpdate` matching each player's current world.
   - Every 200 ticks (10 s), disconnect clients whose last `KeepAlive` reply is older than `read_timeout_secs.max(30)` seconds (`"Timed out"`). Send fresh `KeepAlive` packets to everyone else and update Tablist latency (`UpdateLatency`) when replies return.
4. Call `server.anticheat.tick_decay(tick_count)` to decay violation levels and decrement temporary knockback/teleport grace counters.
5. Run `server.scheduler.tick(tick_count, ...)` for delayed and repeating plugin tasks, then fire `ServerTickEvent { tick }` on `EventBus`.
6. When `persist_disk` is enabled and `auto_save_interval_secs > 0`, call `server.worlds.save_all()` on schedule.

## 3. Connection Lifecycle and Multi-Version Pipeline

Each connection owns a `VersionTranslator` ([crates/a05777mc-protocol/src/multiversion/mod.rs](../crates/a05777mc-protocol/src/multiversion/mod.rs), [crates/a05777mc-server/src/network/connection.rs](../crates/a05777mc-server/src/network/connection.rs)):

```mermaid
flowchart LR
    Client["Minecraft Client (1.8.9 - 26.4.1+ / Proto 47..779+)"] <-->|"target wire format (flattened IDs / 24-section chunks / Network NBT)"| Trans["VersionTranslator + Config Phase"]
    Trans <-->|"canonical Protocol 47 (PlayServerbound / PlayClientbound)"| Core["a05777mc-server Handler & ServerInner"]
    Core <-->|"AABB / BlockLookup / Tick"| AC["a05777mc-anticheat (AnticheatEngine)"]
    Core <-->|"multi-world / events / services"| Plugins["Plugins (BedWars / SkyWars / Duels / Lobby / Social / Replay / Moderation / Auth / Skins / Addons)"]
```

A client moves through four phases from TCP accept to gameplay:

1. **Handshaking and Status**: `0x00 Handshake` carries the protocol version, server address, and next state. On `Status`, the server echoes the client's protocol number and version name when `multiversion.enabled = true` (avoiding a red incompatibility icon in the server list), fires `ServerPingEvent`, and replies with `StatusResponse` and `Pong`.
2. **Login, Auth, and Compression**:
   - `resolve_login_protocol` validates the client against `min_protocol..=max_protocol` and `allow_future_protocols`, then constructs `VersionTranslator`.
   - In BungeeCord mode, the server validates the TCP peer against `trusted_proxies` and parses forwarded IP/UUID/properties from `server_address`.
   - For direct `online_mode = true` logins, the server runs RSA-1024 + AES-128/CFB8 and verifies the session via `MojangSessionVerifier` (`hasJoined`, with optional `prevent_proxy_connections` and custom `session_server_url`). If an embedded caller builds `ServerBuilder` with `online_mode = true` and no `SessionVerifier`, login fails closed rather than letting unverified accounts through.
   - After duplicate-login and `max_players` checks, the server fires `PlayerPreLoginEvent` (`a05777mc-auth` enforces brute-force lockouts and exact-case checks in offline mode; `a05777mc-skins` injects cached textures here before `LoginSuccess`), enables Zlib compression if configured, and sends `LoginSuccess`.
3. **`1.20.2+` Configuration Phase**: Clients at protocol `>= 764` send `LoginAcknowledged`, receive brand info, known packs, and registries from `build_initial_config_packets`, exchange `ClientInformation`, and enter `Play` after `AcknowledgeFinishConfiguration`.
4. **Play Join and Select Loop**:
   - On join, the server sends `JoinGame` (adding `generic.attack_speed = 1024.0` for `1.9+` clients when `legacy_pvp_1_8 = true`), initial world chunks, inventory, global `PlayerListItem`, and position sync.
   - `SpawnPlayer` and `send_world_entities_to` are scoped strictly to players sharing the same world.
   - Once in Play, a `biased;` `tokio::select!` loop prioritizes `disconnect_notify` (so kicks and shutdown flush cleanly), drains `outbound_rx` through `write_translated`, and decodes incoming frames via `translator.decode_play_serverbound` before passing them to `play::handler::handle_play_packet`.

## 4. In-Process Anticheat Pipeline

`AnticheatEngine` ([crates/a05777mc-anticheat/src/lib.rs](../crates/a05777mc-anticheat/src/lib.rs)) hooks directly into packet dispatch via [crates/a05777mc-server/src/anticheat_bridge.rs](../crates/a05777mc-server/src/anticheat_bridge.rs). Because it runs inside the server process, `WorldManagerBlockLookup` reads chunk collision shapes, fluids, ladders, and hardness straight out of `WorldManager` without cloning chunks or running a separate packet-intercept plugin.

The bridge hooks five packet paths: movement packets (`check_movement`), attacks (`check_attack`), digging (`check_dig`), block placement (`check_block_place`), and hotbar slot switches (`check_held_slot`). When a check flags, `process_violations` fires cancellable `AnticheatViolationEvent`, notifies staff who have not muted alerts, and then applies `Cancel`, `Setback` (sending `PlayerPositionAndLook` and resyncing teleport state), or fires `AnticheatPunishEvent` before kicking or banning. See [ANTICHEAT.md](./ANTICHEAT.md) for check details and limitations.

## 5. Multi-World Isolation, Virtual Entities, and Plugins

### 5.1 Multi-World Isolation and Virtual Entities

`WorldManager` stores worlds in a `DashMap<String, Arc<World>>` keyed by name, keeping block updates (`broadcast_world`), player visibility, sounds, and particles isolated per world.

Moving a player between worlds (`transfer_player_world`) happens over the existing TCP connection without reconnecting: the server sends `DestroyEntities` for the old world's players and virtual entities, unloads old chunks (`primary_bit_mask = 0`), updates the player's world and anticheat state, streams new chunks and `PlayerPositionAndLook`, spawns entities in the new world, and fires `PlayerWorldChangeEvent`.

Display and minigame entities live in a lightweight virtual entity registry (`entities.rs`) rather than full mob AI loops. NPCs (`PlayerListItem` + `SpawnPlayer` + `EntityHeadLook`), multi-line holograms (stacked invisible marker `ArmorStand`s spaced `0.28` blocks apart), dropped items, and summoned mobs are stored in concurrent maps and synced strictly at the packet layer.

### 5.2 Cross-`cdylib` Plugin Buses and Unload Safety

Because Rust has no stable ABI across dynamic libraries, `EventBus` and `ServiceRegistry` resolve cross-DSO types by `(type_name, size, align)` plus an ABI fingerprint rather than `std::any::TypeId`, letting `.so`/`.dylib`/`.dll` plugins share all 27 system events, 17 BedWars events, and cross-plugin service traits (`BedwarsApi`, `AuthApi`, `LobbyApi`, `DuelsApi`, `SkywarsApi`, `SocialApi`, `ModerationApi`, `ReplayApi`) with the host. During shutdown, `PluginManager::disable_all` tears down plugins in reverse order, waits on `DrainGate` for in-flight callbacks, destroys plugin objects, and keeps loaded `libloading::Library` handles pinned until process exit (`PINNED_LIBRARIES`) to avoid post-`dlclose` crashes. See [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#8-dynamic-plugin-abi-safety) for the full ABI contract.

## 6. Concurrency, Backpressure, and Anvil `.mca` Storage

### 6.1 Slow-Client Isolation and Lock Ordering

Each `ConnectedPlayer` has a bounded outbound queue (`mpsc::channel(4096)`), and `ConnectedPlayer::send` uses non-blocking `try_send`. A slow or stalled client drops frames rather than stalling the 20 TPS loop or other players' broadcasts.

Shared registries (`players`, `players_by_name`, `npcs`, `holograms`, `dropped_items`, `mobs`, `alerts_muted`, and `World::chunks`) use `DashMap`/`DashSet`, and `AnvilStorage` locks per `(region_x, region_z)` file. Both `EventBus::fire` and `TaskScheduler::tick` drop internal locks before invoking callbacks so listeners and scheduled tasks can fire nested events or schedule/cancel tasks without deadlocking.

### 6.2 Anvil `.mca` Persistence

[crates/a05777mc-world/src/anvil.rs](../crates/a05777mc-world/src/anvil.rs) implements standard Minecraft 1.8.9 Anvil region storage:

- Each `.mca` file covers `32 × 32` chunks (1024 total) at `<world_dir>/region/r.<rx>.<rz>.mca`, where `rx = chunk_x >> 5` and `rz = chunk_z >> 5`.
- The file starts with an 8 KiB header (4 KiB sector offsets/lengths + 4 KiB timestamps), followed by 4 KiB-aligned Zlib-compressed `"Level"` compound NBT payloads (the reader also accepts Gzip) with in-place sector reuse on overwrite.
- Worlds loaded via `load_world_readonly` or `ServerBuilder::without_disk_persistence()` still read `.mca` chunks from disk but skip disk writes on autosave and shutdown so lobby and arena templates stay untouched.
