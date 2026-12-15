# a05777MC

[![License: AGPL v3](https://img.shields.io/badge/License-AGPLv3-blue.svg)](https://www.gnu.org/licenses/agpl-3.0)
[![Release](https://img.shields.io/github/v/release/a0571145/a05777MC)](https://github.com/a0571145/a05777MC/releases/latest)
[![Website](https://img.shields.io/badge/Website-rustmc.dev-blue)](https://rustmc.dev)

**English** | [简体中文](README.zh-CN.md)

- **Live test server** (Java `1.8.9`–`26.4+`): `test.rustmc.dev`
- **Website**: [rustmc.dev](https://rustmc.dev)
- **Prebuilt binaries**: [GitHub Releases](https://github.com/a0571145/a05777MC/releases/latest) (Linux & Windows x86_64)

a05777MC is a Minecraft server and BedWars engine written in Rust on top of Tokio. All workspace crates, binaries, and plugins use the `a05777mc-*` prefix (with `a05777mc_*` for exported plugin FFI symbols).

The server models blocks, items, and entities strictly as **Minecraft 1.8.9 (Protocol 47)**, since BedWars combat and block physics expect 1.8.9 rules. Rather than requiring a separate ViaVersion proxy, a per-connection translator at the network edge lets Java clients from **1.8.9 through 26.4+** (Protocol `47`–`778+`) connect directly. Beyond the core server, the workspace ships Anvil `.mca` storage, built-in Mojang session verification (including pure-Rust 26.4 Login encryption), BungeeCord/Waterfall forwarding, a dual-mode (`cdylib`/`rlib`) plugin SDK, a basic built-in anticheat, a hub lobby, and a full BedWars suite with **18 original, copyright-clean procedurally generated maps**.

## What's Included

- **Multi-version connections (`1.8.9`–`26.4+`)** — `VersionTranslator` covers 30 protocol eras and forward-maps newer protocols onto the latest era (live-verified with the official Minecraft 26.4 client). Protocol 47 clients use the native codec; newer clients get the `1.20.2+` Configuration phase, 24-section chunks, Network NBT text, `1.20.5+` Data Components, flattened block/item IDs, `generic.attack_speed = 1024.0` to remove `1.9+` swing cooldowns, and pure-Rust zero-external-dependency 26.4 Login encryption (`X25519` + `HKDF-SHA256` + `HMAC-SHA256` + `AES-128-CFB8`) with deferred compression.
- **Basic built-in anticheat (`a05777mc-anticheat`)** — Runs 14 simple movement, combat, digging, and bed-break checks inside the packet pipeline. It does not catch serious or modern hacked clients well — treat it as a bare minimum, not a replacement for a real anticheat. See [docs/ANTICHEAT.md](docs/ANTICHEAT.md).
- **Playable BedWars & 18 original procedural maps (`a05777mc-bedwars`, `a05777mc-lobby`)** — Ships **18 original, copyright-clean themed Anvil worlds (36 arena configs: 8 Solo, 8 Doubles, 6 Trios, 6 Quads, 4 4v4, 4 Rush)** deterministically generated in Rust via `cargo run --release -p a05777mc-world --bin build_maps` with 0.0-block symmetry, 3D IoU diversity gates (`<= 0.45`), minimum light `>= 8` checks, and Rush 3-layer bed-defense validation (see [maps/SOURCES.md](maps/SOURCES.md)), plus the [bw_lobby](maps/bw_lobby) hub with 7 live-count NPCs and an 11-step East Parkour spiral. Worlds lazy-load on first join, idle arenas skip full ticks and unload automatically, and post-match **diff rollback** reverts only modified blocks.
- **Dual-mode `cdylib` + `rlib` plugin SDK and `BedwarsApi`** — Plugins build as static `rlib`s or dynamically loaded `.so`/`.dylib`/`.dll` libraries sharing 26 system events, 17 BedWars events, 10 extension hooks, and `Arc<dyn BedwarsApi>`. `EventBus` and `ServiceRegistry` resolve cross-library types by type name, layout, and ABI fingerprint rather than `TypeId`. See [docs/PLUGIN_DEVELOPMENT.md](docs/PLUGIN_DEVELOPMENT.md).
- **Async networking, Mojang auth, and BungeeCord** — Each client gets a Tokio task and bounded `mpsc::channel(4096)` outbound queue so one stalled socket cannot block the 20 TPS tick loop. Direct `online_mode = true` logins use `MojangSessionVerifier` (optional `prevent_proxy_connections` and `session_server_url`); BungeeCord supports `\0` / `\0FML\0` handshakes, a `trusted_proxies` CIDR allowlist, and all 14 subchannels.
- **Bilingual server (`en` / `zh`)** — Switch all built-in commands, BedWars menus/arenas, lobby UI, anticheat alerts, and addon messages between Simplified Chinese (default) and English via `language = "en"` in `server.toml` or `--lang en`. Ready-to-run [server.en.toml](server.en.toml) and [config/lobby.en.toml](config/lobby.en.toml) ship in the repository.

## Benchmarks (`v0.0.4`, `--release`)

| Scenario | TPS | Tick Time (Mean / P95) | Total Process RSS | Highlights |
| :--- | :---: | :---: | :---: | :--- |
| **200-player single lobby** | `20.00` | `9.86 ms` / `12.47 ms` | `59.24 MiB` (`~0.115 MiB/player`) | `521k+ pkt/s`, `0.00 MiB` leak drift across waves |
| **160-player 10-arena BedWars** | `19.98` | `5.08 ms` / `10.30 ms` | `69.74 MiB` | `0` main-tick `fsync` stalls, auto idle-arena unload |

Key performance internals: SIMD `zlib-rs` with thread-local reusable compressors, compact `<= 32 B` `OutboundPacket` channels, bounded `ChunkWireCache` with empty-void fast path, reverse `tracked_by` index + combined 20 Hz movement pre-framing, spatial chunk bucketing for items & arrows, copy-on-write `EventBus` + `BinaryHeap` scheduler, and async coalescing `FileStatsStorage`. Verified with **688 / 688** passing workspace tests and **0** Clippy warnings (`-D warnings`).

## Workspace Crates (16)

| Crate | Purpose | Path |
| :--- | :--- | :--- |
| `a05777mc-types` | Shared coordinates, block states, slots, chat components, profiles, and `ServerConfig`. | [crates/a05777mc-types](crates/a05777mc-types) |
| `a05777mc-nbt` | Binary NBT codec (Modified UTF-8, Gzip/Zlib, depth guard) and SNBT formatter. | [crates/a05777mc-nbt](crates/a05777mc-nbt) |
| `a05777mc-protocol` | Protocol 47 codecs, framing, `VersionTranslator` (1.8.9–26.4+), Config phase, and BungeeCord wire codecs. | [crates/a05777mc-protocol](crates/a05777mc-protocol) |
| `a05777mc-world` | Chunk sections, lighting, `WorldManager`, diff rollback, `.mca` storage, and deterministic procedural map builder (`build_maps`). | [crates/a05777mc-world](crates/a05777mc-world) |
| `a05777mc-anticheat` | Basic in-process anticheat with 14 checks, lag compensation, and staff alerts. | [crates/a05777mc-anticheat](crates/a05777mc-anticheat) |
| `a05777mc-plugin` | Plugin SDK: `Plugin`, `PluginManager`, `EventBus`, `ServiceRegistry`, commands, scheduler, `ServerHandle`, `BungeeApi`. | [crates/a05777mc-plugin](crates/a05777mc-plugin) |
| `a05777mc-example-plugin` | Reference `rlib` + `cdylib` plugin (bedrock protection, join title, `/hub`, `/bcinfo`, `/welcome`). | [crates/a05777mc-example-plugin](crates/a05777mc-example-plugin) |
| `a05777mc-bedwars-api` | Lightweight contract crate defining `BedwarsApi`, 17 BedWars events, and 10 extension hooks. | [crates/a05777mc-bedwars-api](crates/a05777mc-bedwars-api) |
| `a05777mc-bedwars` | Multi-arena BedWars engine (`rlib` + `cdylib`) supporting lazy loading across 18 original worlds (36 arena configs). | [crates/a05777mc-bedwars](crates/a05777mc-bedwars) |
| `a05777mc-lobby` | Hub lobby plugin (`rlib` + `cdylib`) for 7 NPCs, holograms, mode selector GUI, and scoreboard. | [crates/a05777mc-lobby](crates/a05777mc-lobby) |
| `a05777mc-bwaddons` | BedWars gameplay addons (`rlib` + `cdylib`): Quick Deposit and Rush Mode. | [crates/a05777mc-bwaddons](crates/a05777mc-bwaddons) |
| `a05777mc-killtitle` | Persistent 4-tier kill titles (`rlib` + `cdylib`) with chat prefixes and Tablist sorting. | [crates/a05777mc-killtitle](crates/a05777mc-killtitle) |
| `a05777mc-owner-announcer` | Config-driven join banners for server owners and featured players (`rlib` + `cdylib`). | [crates/a05777mc-owner-announcer](crates/a05777mc-owner-announcer) |
| `a05777mc-skins` | Offline skin restoration and live `/skin` switcher (`rlib` + `cdylib`) using pure-Rust TLS. | [crates/a05777mc-skins](crates/a05777mc-skins) |
| `a05777mc-server` | Async server core, 20 TPS tick loop, `MojangSessionVerifier`, virtual entities, and CLI binary. | [crates/a05777mc-server](crates/a05777mc-server) |
| `a05777mc-integration-tests` | Real-TCP end-to-end tests using a multi-version `MockMcClient`. | [crates/a05777mc-integration-tests](crates/a05777mc-integration-tests) |

## Quick Start

### 1. Build and Run

```bash
cargo build --workspace

# Run in English (server.en.toml sets language = "en" and online_mode = false for local play;
# automatically selects config/lobby.en.toml)
cargo run -p a05777mc-server -- --config server.en.toml

# Or copy the default config and override the language via CLI
cp server.toml.example server.toml
cargo run -p a05777mc-server -- --config server.toml --lang en
```

If `--config` points to a missing file, the server writes defaults there automatically (`language = "zh"`, `online_mode = true`). For local testing with an offline client on `server.toml`, set `online_mode = false` under `[network]` (`server.en.toml` ships with `online_mode = false` for local play — switch it to `true` for Mojang online-mode).

When started from the repository root, `a05777mc-server` registers all 7 built-in fallback plugins automatically if their config files under `config/` and [maps/bw_lobby](maps/bw_lobby) exist. Dropping a `.so`, `.dylib`, or `.dll` with the same plugin ID into `plugins/` overrides the built-in copy.

Common CLI flags (all 22 flags are listed in [docs/CONFIGURATION.md](docs/CONFIGURATION.md#3-cli-flags)):

| Flag | Default | Purpose |
| :--- | :--- | :--- |
| `--config <PATH>` | `server.toml` | Main server config path (use `server.en.toml` for ready-to-run English). |
| `--lang <zh\|en>` | config value | Override server UI and log language (`zh` or `en`). |
| `--bind <ADDR>` | config value | Override TCP listen address, e.g. `127.0.0.1:25566`. |
| `--bungeecord` | `false` | Enable BungeeCord forwarding and force `network.online_mode = false`. |
| `--no-bedwars`, `--no-lobby` | `false` | Boot a plain world without the BedWars or lobby plugins (all 7 built-ins have `--no-*` flags). |
| `--log-level <LEVEL>` | `info` | Filter logs (`error`, `warn`, `info`, `debug`, `trace`). |

### 2. Running Behind BungeeCord / Waterfall

1. Enable `ip_forward: true` and `online_mode: true` in BungeeCord's `config.yml`.
2. Start the backend bound to loopback or a private IP with BungeeCord mode on:
   ```bash
   cargo run -p a05777mc-server -- --bind 127.0.0.1:25566 --bungeecord
   ```
3. Keep `bungeecord.trusted_proxies` restricted to your proxy IP and block public access to the backend port with a firewall. Never expose an `online_mode = false` backend to the internet. See [docs/BUNGEECORD.md](docs/BUNGEECORD.md).

### 3. Building and Loading All 7 Dynamic Plugins

```bash
# Produces .so on Linux, .dylib on macOS, .dll on Windows
cargo build --release --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins

mkdir -p plugins
cp target/release/liba05777mc_{example_plugin,bedwars,lobby,bwaddons,killtitle,owner_announcer,skins}.so plugins/

# Disable built-in fallbacks to verify loading purely from plugins/
cargo run -p a05777mc-server -- --no-example-plugin --no-bedwars --no-bwaddons --no-lobby --no-killtitle --no-owner-announcer --no-skins
```

### 4. Tests and Clippy

Dynamic-loading tests expect debug shared libraries in `target/debug/`, so build the 7 plugin libraries before running the full test suite:

```bash
cargo build --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Commands

### Core Server Commands (19)

Defined in [crates/a05777mc-server/src/commands.rs](crates/a05777mc-server/src/commands.rs). Console and OP players pass all permission checks.

| Command | Aliases | Usage | Permission | Description |
| :--- | :--- | :--- | :--- | :--- |
| `/help` | `?` | `/help [command]` | none | List commands or show usage for one command. |
| `/list` | `who`, `online` | `/list` | none | Show online players and their client versions. |
| `/plugins` | `pl` | `/plugins` | none | List loaded plugins and versions. |
| `/version` | `ver`, `about` | `/version` | none | Show server version, protocol range, and caller's protocol. |
| `/say` | — | `/say <message>` | `a05777mc.command.say` | Broadcast a server message. |
| `/tell` | `msg`, `w` | `/tell <player> <message>` | none | Send a private message. |
| `/gamemode` | `gm` | `/gamemode <mode> [player]` | `a05777mc.command.gamemode` | Change game mode. |
| `/tp` | `teleport` | `/tp [target] <dest \| x y z>` | `a05777mc.command.tp` | Teleport to a player or coordinates. |
| `/time` | — | `/time <set\|add\|query> [value]` | `a05777mc.command.time` | Query or set world time. |
| `/setblock` | — | `/setblock <x> <y> <z> <block> [meta]` | `a05777mc.command.setblock` | Set a block at coordinates. |
| `/give` | — | `/give <player> <item_id> [count] [damage]` | `a05777mc.command.give` | Give an item stack. |
| `/kick` | — | `/kick <player> [reason]` | `a05777mc.command.kick` | Disconnect a player. |
| `/op` | — | `/op <player>` | `a05777mc.command.op` | Grant OP permissions. |
| `/deop` | — | `/deop <player>` | `a05777mc.command.deop` | Revoke OP permissions. |
| `/stop` | `shutdown` | `/stop` | `a05777mc.command.stop` | Save worlds, unload plugins, and exit. |
| `/tps` | — | `/tps` | none | Show measured TPS. |
| `/save-all` | `save` | `/save-all` | `a05777mc.command.save` | Flush dirty chunks to `.mca` files. |
| `/bungee` | — | `/bungee <connect <server> [player] \| servers \| server \| count <server>>` | `a05777mc.command.bungee` | Send BungeeCord plugin messages. |
| `/ac` | `anticheat` | `/ac <status \| alerts \| violations <player> \| exempt <player> [on\|off] \| reset <player> \| toggle <check> \| reload>` | `a05777mc.anticheat.admin` | Inspect anticheat state, manage VL/exemptions, and reload config. |

### Built-In Plugin Commands

| Command | Aliases | Plugin | Permission | Description |
| :--- | :--- | :--- | :--- | :--- |
| `/bw` | `bedwars` | `a05777mc-bedwars` | none / `a05777mc.bedwars.admin` | BedWars commands: `join`, `leave`, `rejoin`, `stats`, `quickbuy`, `shop`, `upgrades`, `shout`, `list`, `forcestart`, `forcestop`, `admin`. See [docs/BEDWARS.md](docs/BEDWARS.md). |
| `/lobby` | `l` | `a05777mc-lobby` | none | Leave any arena, return to the lobby, and reset hotbar + scoreboard. Also registers `/hub`. |
| `/npc` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | Manage lobby NPCs: `/npc <list \| reload \| tp <id>>`. |
| `/setlobby` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | Save current coordinates to [config/lobby.toml](config/lobby.toml) as the lobby spawn. |
| `/bcinfo` | `bungeeinfo` | `a05777mc-example-plugin` | `a05777mc.command.bungee` | Query the current BungeeCord server name and server list. |
| `/welcome` | — | `a05777mc-example-plugin` | none | Send a formatted chat message with click-suggest and hover text. |
| `/skin` | `sr`, `skins` | `a05777mc-skins` | none / `a05777mc.skins.admin` | Skin switching: `/skin <name \| update \| clear [player] \| set <player> <skin> \| reload>`. |

## Documentation

- [Architecture](docs/ARCHITECTURE.md) — Crate graph, Tokio I/O, 20 TPS tick loop, multi-world isolation, virtual entities, and `.mca` storage.
- [Protocol 47 Wire Reference](docs/PROTOCOL_1_8_9.md) — Connection states, binary types, chunk layout, framing/crypto, and packet tables.
- [Multi-Version Compatibility](docs/MULTIVERSION.md) — 30 protocol eras, `VersionTranslator`, Configuration phase, and chunk/slot/mount translation.
- [Built-In Anticheat](docs/ANTICHEAT.md) — The 14 checks, false-positive guards, known limitations, `/ac`, and plugin hooks.
- [BedWars Engine](docs/BEDWARS.md) — Arena lifecycle, phase timers, forges, shop, upgrades, traps, tactical items, rollback, and `/bw`.
- [Gameplay & Utility Plugins](docs/SPECIAL_PLUGINS.md) — `a05777mc-bwaddons`, `a05777mc-killtitle`, `a05777mc-owner-announcer`, and `a05777mc-skins`.
- [BedWars Extension API](docs/BEDWARS_API.md) — `BedwarsApi`, 17 BedWars events, 10 extension hooks, and a full addon example.
- [Original Map Inventory](maps/SOURCES.md) — All 18 original procedurally generated BedWars worlds (36 configs), symmetry/IoU/lighting gates, and `bw_lobby`.
- [Hub Lobby & Map Tooling](docs/LOBBY_AND_MAPS.md) — `bw_lobby` NPCs, 11-step East Parkour spiral, and map tooling architecture.
- [BungeeCord / Waterfall Guide](docs/BUNGEECORD.md) — Proxy setup, firewall checklist, `\0` handshakes, subchannels, and `BungeeApi`.
- [Plugin Development](docs/PLUGIN_DEVELOPMENT.md) — `Plugin` trait, `cdylib` loading, `EventBus`, `ServiceRegistry`, scheduler, `MockServerHandle`, and ABI safety.
- [Configuration Reference](docs/CONFIGURATION.md) — Full field tables for `server.toml`, `server.en.toml`, plugin configs, all 22 CLI flags, and `server.properties` migration.
- [Testing & Verification](docs/TESTING.md) — Workspace test commands, coverage map, and manual client/BungeeCord testing.

## License

a05777MC source code is licensed under **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**. See [LICENSE](LICENSE).

> **Original copyright-clean maps**: All 18 active BedWars arena worlds under `maps/arenas/` and the `maps/bw_lobby/` hub are 100% original procedurally generated assets (`cargo run --release -p a05777mc-world --bin build_maps`) licensed under **AGPL-3.0-only**, with zero third-party copyrighted maps. See [maps/SOURCES.md](maps/SOURCES.md).
