<div align="center">

# a05777MC

**A Rust Minecraft BedWars, SkyWars & Duels server: supports 1.8.9–26.4.1+ without ViaVersion, ~60 MiB RAM at 200 players, unzip and run.**

[![License: AGPL v3](https://img.shields.io/badge/License-AGPLv3-blue.svg)](https://www.gnu.org/licenses/agpl-3.0)
[![Release](https://img.shields.io/github/v/release/a0571145/a05777MC)](https://github.com/a0571145/a05777MC/releases/latest)
[![Website](https://img.shields.io/badge/Website-rustmc.dev-blue)](https://rustmc.dev)

**English** | [简体中文](README.zh-CN.md)

</div>

https://github.com/user-attachments/assets/286eecde-56d6-4b74-a293-28a5584f0540

> **Public Test Server:** Connect directly with any Minecraft Java Edition client (**1.8.9–26.4.1+**) at `test.rustmc.dev`  
> **Website:** [rustmc.dev](https://rustmc.dev) · **Prebuilt Bundles (`v0.0.79`):** [GitHub Releases](https://github.com/a0571145/a05777MC/releases/tag/v0.0.79) (Linux 20.6 MiB / Windows 38.4 MiB)

---

## Quick Start

Download the `v0.0.79` archive (bundles `a05777mc-server`, 12 default-enabled built-in plugins + 13 optional `.so`/`.dll` files under `plugins-cdylib/`, 4 lobby worlds, 18 original BedWars maps, 4 original SkyWars maps, and 5 original Duels arenas; no JVM or ViaVersion required) and run:

```bash
# Linux x86_64 (20.6 MiB bundle)
curl -LO https://github.com/a0571145/a05777MC/releases/download/v0.0.79/a05777mc-v0.0.79-linux-x86_64.tar.gz
tar -xzf a05777mc-v0.0.79-linux-x86_64.tar.gz && cd a05777mc-v0.0.79-linux-x86_64
./start-en.sh    # or ./start.sh for Simplified Chinese
```

On Windows, download [`a05777mc-v0.0.79-windows-x86_64.zip`](https://github.com/a0571145/a05777MC/releases/download/v0.0.79/a05777mc-v0.0.79-windows-x86_64.zip), extract it, and run `start-en.bat` (or `start.bat` for Chinese).

> **Note:** The prebuilt bundle ships with `online_mode = false` in `server.en.toml` for local testing. In standalone offline mode, the built-in `a05777mc-auth` plugin is active by default (`/register` and `/login`, configured in `config/auth.toml`, or disable with `--no-auth`). Before exposing a server to the public internet, set `online_mode = true` under `[network]` in `server.toml` / `server.en.toml` (built-in Mojang session verification including pure-Rust 26.4+ X25519 login encryption; `a05777mc-auth` disables automatically in online mode and in BungeeCord/Velocity proxy mode unless opted back in via `config/auth.toml`).

---

## Why a05777MC?

Most 1.8.9 minigame servers still run old Java forks stacked with ViaVersion proxies, separate BedWars plugins, and manually sourced maps. `a05777MC` builds its internal engine around **Minecraft 1.8.9 (Protocol 47)** combat and block physics and translates newer clients at the connection edge.

| Aspect | a05777MC (`v0.0.79`, Rust + Tokio) | Typical Paper / Spigot 1.8.8 + ViaVersion + BW Stack |
| :--- | :--- | :--- |
| **Memory (200 players)** | `59.24 MiB` total RSS (`~0.115 MiB/player`) | Typically `2–4 GiB` JVM heap + proxy overhead |
| **Cross-Version Support** | Native `1.8.9–26.4.1+` (51 versions) in-process, no proxy | Requires Velocity/Bungee + ViaVersion + ViaBackwards |
| **Included Content** | Single zip: 4 Lobbies + 18 BedWars maps (36 configs) + 4 SkyWars maps + 5 Duels arenas + 12 default plugins (SkyWars, Duels, Social, Replay, Moderation, Auth, Skins, etc.) | Manual plugin wiring, config tuning, and map sourcing |
| **Startup & Arena Reset** | `44 ms` cold boot (`11.3 MiB` idle); post-match **diff rollback** (reverts modified blocks only) | Tens of seconds JVM boot; world copy or full chunk reload |

---

## Multi-Version Without a Proxy (`1.8.9–26.4.1+`)

<p align="center">
  <img src="docs/assets/proxyless-protocol.png" alt="Proxyless edge VersionTranslator architecture for 1.8.9 to 26.4.1+" width="880" />
</p>

- **Edge `VersionTranslator` (Protocol `47–779+`):** 1.8.9 clients hit the native codec directly. Newer clients get automatic `1.20.2+` Configuration phase handling, 24-section chunks, anonymous Network NBT text, `1.20.5+` Data Components, and flattened block/item mapping.
- **1.8.9 PvP & Native Gameplay Across Versions:** Automatically sends `generic.attack_speed = 1024.0` to `1.9+` clients so swing cooldowns stay consistent across versions, along with native `1.8.9–26.4.1+` Fishing Rod knockback, throwable Snowballs & Eggs (with void-kill credit and anticheat knockback sync), Splash Healing & drinkable potions (returning empty glass bottles), Fire Aspect & Flint and Steel ignition/burning/extinguishing, hotbar right-click armor equip (and `1.19.4+` swap), NoDebuff Ender Pearl cooldowns, and native workstations: 2×2 inventory crafting, 3×3 Crafting Table (`58`), Enchanting Table (`116`, 5×2×5 bookshelf scanner & Bottles o' Enchanting), and Anvil (`145`, combine/upgrade enchants, enchanted books, material repair, and sanitized item rename).
- **Pure-Rust 26.4+ Login Crypto:** Tested with the official Minecraft `26.4` and `26.4.1` clients. Pure-Rust RFC 7748 `X25519` + RFC 5869 `HKDF-SHA256` + `HMAC-SHA256` + separate-key/IV `AES-128-CFB8` and deferred Login compression (no C crypto dependencies), plus `rsa 0.10` constant-time implicit rejection for `1.8.9–26.3`.

---

## 18 BedWars Maps, 4 SkyWars Maps, 5 Duels Arenas & 4-Tier Lobbies

<p align="center">
  <img src="docs/assets/arenas-18-overview.png" alt="All 18 original procedurally generated BedWars arenas rendered from .mca worlds" width="880" />
</p>

- **No Third-Party Maps:** All 18 themed Anvil `.mca` BedWars arenas (36 configs: 8 Solo, 8 Doubles, 6 Trios, 6 Quads, 4 4v4, 4 Rush), 4 themed 12-island Solo SkyWars arenas (`aether`, `frostpeak`, `sakura`, `oasis`, 42 chests each), 5 scenic `48×48` Duels arenas (`colosseum`, `courtyard`, `temple`, `oasis`, `glacier`), and 4 lobbies ([bw_lobby](maps/bw_lobby) Main Lobby with 3 symmetrical gateway NPCs & 11-step East Parkour, dedicated [bedwars_lobby](maps/bedwars_lobby), dedicated [duels_lobby](maps/duels_lobby), and dedicated [skywars_lobby](maps/skywars_lobby) Cloudtop Sky Archipelago — 27 Mojang-signed NPCs total) are deterministically generated in Rust (`cargo run --release -p a05777mc-world --bin build_maps`) under **AGPL-3.0-only**.
- **Automated Map Checks:** Every generated arena is verified for exact `0.0`-block symmetry, anti-reskin `3D IoU <= 0.45`, minimum walkable light `>= 8`, and 3-layer Rush bed defense. See [maps/SOURCES.md](maps/SOURCES.md).
- **Full BedWars Gameplay & Diff Rollback:** 8-category shop, persistent quick-buy, 4-tier downgradable tools, permanent armor, team upgrades, 3-slot FIFO traps, 10 tactical items, permanent spectator teleporter GUI & hotbar (`1.8.9–26.4`), party-aware join/warp and same-team grouping, lazy world loading, automatic idle-arena unloading, and incremental block-diff rollback.
- **Solo SkyWars (`a05777mc-skywars`):** Two Solo modes (`SoloNormal` & `SoloInsane`, 2–12 players) across 4 original 12-island arenas (`aether`, `frostpeak`, `sakura`, `oasis`, with Mid Enchanting Table & Anvil), `3×4×3` glass cages, 5s fast countdown at 8+ players, 8 classic free Kits (`Default`, `Knight`, `Armorer`, `Scout`, `Ecologist`, `Archer`, `Pyro`, `Farmer`), 6 Perks unlocked by completed matches (`Nourishment`, `ArrowRecovery`, `Juggernaut`, `BlazingArrows`, `EnderMastery`, `Bulldozer`, toggleable via `/sw perks`), tiered island & Mid chests with Refill 1 (`180s`), Refill 2 (`300s`), and Doom (`420s`), chest-break item drops, pickaxe-tiered ore auto-smelt + XP, Ender Pearls, auto-primed TNT, soft spectator mode (Teleporter GUI, Play Again, Leave), Replay `S-` recording, async JSON stats (`data/skywars.json`), and `--no-skywars`.
- **7-Mode Duels (`a05777mc-duels`):** Built-in `1v1` and `2v2` Duels across 7 modes (`Classic`, `NoDebuff`, `BuildUHC`, `Boxing`, `Bow`, `OP`, `Combo`) and 5 scenic `48×48` arenas (`colosseum`, `courtyard`, `temple`, `oasis`, `glacier`), with `/duel` selector GUI, Kit Layout Editor (`/duel kit`), queues with slot-8 Red Bed cancel item / clickable chat cancel / live ActionBar timer, player & party challenges, spectator teleporter, persistent wins/streaks stats & leaderboards, and `--no-duels`.
- **Social, Replay & Moderation (`a05777mc-social`, `a05777mc-replay`, `a05777mc-moderation`):** Built-in friends & parties (`/f`, `/p`, `/pc`, `/msg`, `/r`, `/p warp`, `/p duel <mode>`, lobby auto-follow, interactive GUIs), 20 Hz delta `.rplay.gz` match recording for Duels, BedWars, and SkyWars (`S-`) with async background storage and live NPC playback & rewind/speed hotbar (`/replay`), and staff moderation (`/mute`, `/tempban`, `/history`, unified `/unban` sync, `/report` GUI with auto replay locking, `/reports`).

---

## Screenshots & Benchmarks (`--release`)

<p align="center">
  <img src="docs/assets/real_03_bedwars_189_263.png" alt="Minecraft 26.3 and 1.8.9 clients side by side in the same original Clockwork Foundry BedWars arena" width="435" />
  <img src="docs/assets/real_04_taskmgr_9mb.png" alt="Windows Task Manager showing 9.0 MB RAM and 0% CPU while running cross-version BedWars" width="435" />
  <br />
  <img src="docs/assets/real_02_lobby_1001_tps20.png" alt="Hub Lobby with 1,001 online players at 20.00 TPS" width="435" />
  <img src="docs/assets/real_01_1001_players_crowd.png" alt="First-person view inside 1,001 live player entities at 20.00 TPS" width="435" />
</p>

*In-game screenshots above (recorded on `v0.0.4`, renamed to `a05777MC` in `v0.0.5+`): **1.8.9** + **26.3** clients in the same BedWars match (`9.0 MB` RAM in Windows Task Manager), and a **1,000-bot stress test** (`1,001` online in-game, `~292 MB` RAM in Task Manager, **20.00 TPS**). In clean `v0.0.51` cold-boot testing on Windows x86_64, the prebuilt binary boots in **44.0 ms** (`11.3 MiB` idle). Linux `--release` load benchmarks below:*

| Scenario | TPS | Tick Time (Mean / P95) | Total Process RSS | Highlights |
| :--- | :---: | :---: | :---: | :--- |
| **200-player single lobby** | `20.00` | `9.86 ms` / `12.47 ms` | `59.24 MiB` (`~0.115 MiB/player`) | `521k+ pkt/s`, `0.00 MiB` leak drift across waves |
| **160-player 10-arena BedWars** | `19.98` | `5.08 ms` / `10.30 ms` | `69.74 MiB` | `0` main-tick `fsync` stalls, auto idle-arena unload |

**Implementation Notes & Recent Releases (`v0.0.5` – `v0.0.79`):**
- **Performance:** Per-connection Tokio tasks with bounded `<= 32 B` `OutboundPacket` queues, SIMD `zlib-rs` thread-local reusable compressors, bounded `ChunkWireCache` with empty-void fast path, reverse `tracked_by` index + 20 Hz combined movement pre-framing, spatial chunk bucketing, copy-on-write `EventBus`, and async coalescing `FileStatsStorage`.
- **Dual-Mode Plugin SDK (`cdylib` + `rlib`):** Load `.so`/`.dylib`/`.dll` plugins or statically link `rlib`s sharing 27 system events, 17 BedWars events, 10 extension hooks, and cross-plugin services (`BedwarsApi`, `AuthApi`, `LobbyApi`, `DuelsApi`, `SkywarsApi`, `SocialApi`, `ModerationApi`, `ReplayApi`). Cross-DSO safety uses 128-bit schema IDs, layout checks, and build-time `A05777MC_ABI_FINGERPRINT` verification instead of `TypeId`.
- **Built-In Offline Auth (`a05777mc-auth`):** AuthMe-style account registration and login enabled by default in standalone offline mode and automatically disabled when `online_mode = true` or `bungeecord.enabled = true` (set `require_in_bungeecord_mode = true` in `config/auth.toml` only on a dedicated offline proxy AuthLobby, or disable completely with `--no-auth`). Uses non-blocking PBKDF2-HMAC-SHA256 hashing (`120,000` default iterations), same-IP session resume, pre-login lockdown, IP-scoped brute-force lockouts, `0o600` atomic JSON storage, and log password redaction.
- **Security & Stability:** Per-IP unauthenticated connection caps, handshake/login deadlines, pre-decode Play PPS limits, shared packet-wide `NbtBudget`, `v0.0.51` fixes for empty-void chunk split-brain and anticheat false positives, `v0.0.6` native Minecraft `26.4.1` (Protocol `779`) support, `v0.0.7` Anticheat v2 prediction engine with Silent-Aim checks and false-positive fixes, `v0.0.71` Mojang-signed Lobby & BedWars NPC skins + 1.8.9 in-match skin visibility lifecycle fix, `v0.0.72` rebuilt hub lobby map (`maps/bw_lobby`), official Chinese HTTPS download mirror, and 1.8.9–1.15.2 stale block-entity rendering fix on same-dimension cross-world transfers, `v0.0.73` built-in `a05777mc-auth` plugin with cross-plugin `AuthApi`/`PlayerAuthSuccessEvent` integration, `v0.0.74` automatic `a05777mc-auth` disable in BungeeCord/Velocity proxy mode (`require_in_bungeecord_mode = false`) plus live-verified compatibility with BungeeCord, Waterfall, and Velocity (`legacy` forwarding), `v0.0.75` strictly IP-scoped brute-force lockouts in `a05777mc-auth` (`(IP + account)` pair lockout plus `3×` per-IP cross-account spray lockout, preventing attackers from locking legitimate players out from other IPs), `v0.0.75-1` fixes for `1.21.2–26.2` `EntityPositionSync` and `ClientTickEnd` handling, entity tracker `KeepTracked` deduplication, BedWars spectator return gamemode/invisibility ordering, and `1.21.4` / TCP-relay anticheat false positives, `v0.0.76` anticheat engine upgrade: 20 Hz combat-scoped transaction tracking (`EntityPosBatch` with `1/32` wire quantization, 3-tick interpolation, and FairReach anti-Backtrack clamping), Vanilla 65536 + OptiFine FastMath 4096 dual-branch trig LUTs (`BASE_RESIDUAL_TOL = 0.003`), micro-AntiKB (`velocity_pred_buffer`) and strict 1.8.9 `0.6x` sprint/KB-enchant rules (`velocity` default `kick`), KeepSprint coverage under Speed II and post-KB combat, 3-tier 1.8.9 Packet AutoBlock and short-window NoSlow (respecting `MC-152728`), 50/100-click statistical AutoClicker plus RMB detector, pure-Rust 32-tick local ML Aim classifier, BedWars defense-shell occlusion plus FastPlace/Tower/SafeWalk and tiered FastBreak, contextual combat/bridging Blink cap, 8-packet `PostPacket` and `ConfirmTransaction accepted` check, optional `hide_enemy_health_and_enchants` (default `false`), stack `RaycastWorldCache` raycast optimization, zero-lock TLS config caching, and O(1) lazy VL decay, `v0.0.77` built-in Classic & NoDebuff Duels (`a05777mc-duels`, `1v1` & `2v2`, `/duel` selector menu, queues, challenges, spectating, lobby NPC, wins/streaks stats & leaderboard, 3 flat `48×48` arenas `colosseum` / `courtyard` / `temple`, Auth & BedWars isolation, `--no-duels`), 1.8.9 PvP combat mechanics across `1.8.9–26.4.1+`, and reduced Speed/Fly/Phase anticheat false positives, `v0.0.78` 3-tier lobbies, 7-mode Duels, Kit Layout Editor, Friends & Party (`a05777mc-social`), 20 Hz delta Match Replay (`a05777mc-replay`), Moderation (`a05777mc-moderation`), standardized plugin IDs/display names, and BedWars permanent spectator teleporter & party grouping, and `v0.0.79` built-in Solo SkyWars (`a05777mc-skywars`: `SoloNormal` & `SoloInsane`, 8 classic free Kits, 6 progression-unlocked Perks, `3×4×3` glass cages, tiered island & Mid chests with Refill 1/2 & Doom, ore auto-smelt + XP, Ender Pearls, auto-primed TNT, soft spectator mode, Replay `S-` integration, async JSON stats, `/sw`, GUIs `90–93`, `--no-skywars`), 4-tier lobby architecture adding dedicated `skywars_lobby` (34 chunks, Cloudtop Sky Archipelago, 6 NPCs, East-wing parkour, `void_y = 60.5`; 27 Mojang-signed NPCs total; 4-lobby Switcher GUI `41`; `/swlobby` & `/lobby sw|skywars`), 4 procedural 12-island SkyWars arenas (`aether`, `frostpeak`, `sakura`, `oasis`, 42 chests each, Mid Enchanting Table & Anvil), native multi-version (`1.8.9–26.4.1`) 2×2 & 3×3 Crafting Table (`52`), Enchanting Table (`53`) + throwable Bottles o' Enchanting, Anvil (`54`) combine/repair/rename, throwable Snowballs & Eggs with void-kill credit & anticheat knockback sync, hotbar right-click armor equip/`1.19.4+` swap, Replay async background storage, `SkywarsApi`, `ServerHandle::add_experience`, world-chest content APIs, and cross-plugin Social/Auth/BedWars/Duels integration. Verified with **0** Clippy warnings (`-D warnings`).
- **Built-In Prediction Anticheat (`a05777mc-anticheat` v2):** Clean-room `AGPL-3.0-only` Grim-inspired in-process engine covering 14 check families with 1:1 vanilla 3D movement prediction (Vanilla + OptiFine FastMath dual-branch LUTs), zero-allocation 3D multi-box collision & `RaycastWorldCache` occlusion, 20 Hz combat-scoped transaction tracking & FairReach (`ConfirmTransaction` / `CommonPing`), raycast Reach/Hitbox, GCD + local ML aim analysis, statistical/entropy AutoClicker, and tiered tick-based FastBreak/BedFucker. See [docs/ANTICHEAT.md](docs/ANTICHEAT.md).
- **Bilingual (`en` / `zh`):** Switch all commands, menus, arena names, scoreboards, lobby NPCs, and alerts via `language = "en"` or `--lang en`.

---

## Scope & Limitations

- **Not a vanilla survival server:** `a05777MC` is intentionally scoped to 1.8.9 minigames, BedWars, SkyWars, and PvP Duels. Vanilla survival mechanics, redstone, and full mob AI are out of scope.
- **BedWars-scoped prediction anticheat:** `a05777mc-anticheat` v2 is a rewritten, clean-room Grim-inspired engine covering 14 check families with 1:1 3D movement prediction, cross-version transaction ping-pong sync, raycast Reach/Hitbox, rotation GCD, and entropy AutoClicker tailored to 1.8.9 BedWars & multi-version `1.8.9–26.4.1+` clients. Non-1.8.9 survival movement mechanics (such as Elytra gliding, Riptide tridents, vehicle physics, and Wind Charges) remain intentionally out of scope, and no server-side anticheat can guarantee 100% detection against every custom bypass. See [docs/ANTICHEAT.md](docs/ANTICHEAT.md).

---

<details>
<summary><strong>Build from Source, Dynamic Plugins &amp; Tests</strong></summary>

### 1. Build and Run from Source

```bash
cargo build --workspace

# Run in English (server.en.toml sets language = "en" and online_mode = false for local play;
# automatically selects config/lobby.en.toml)
cargo run -p a05777mc-server -- --config server.en.toml

# Or copy the default config and override the language via CLI
cp server.toml.example server.toml
cargo run -p a05777mc-server -- --config server.toml --lang en
```

If `--config` points to a missing file, the server writes defaults there automatically (`language = "zh"`, `online_mode = true`). When started from the repository root, `a05777mc-server` registers all 12 default-enabled built-in plugins automatically if `config/` and [maps/bw_lobby](maps/bw_lobby) exist (`a05777mc-example-plugin` is opt-in via `--with-example-plugin`, for 13 built-in plugins total). Dropping a `.so`, `.dylib`, or `.dll` with the same plugin ID into `plugins/` overrides the built-in copy.

Common CLI flags (all 42 flags are listed in [docs/CONFIGURATION.md](docs/CONFIGURATION.md#3-cli-flags)):

| Flag | Default | Purpose |
| :--- | :--- | :--- |
| `--config <PATH>` | `server.toml` | Main server config path (use `server.en.toml` for ready-to-run English). |
| `--lang <zh\|en>` | config value | Override server UI and log language (`zh` or `en`). |
| `--bind <ADDR>` | config value | Override TCP listen address, e.g. `127.0.0.1:25566`. |
| `--bungeecord` | `false` | Enable BungeeCord forwarding and force `network.online_mode = false`. |
| `--no-bedwars`, `--no-skywars`, `--no-duels`, `--no-lobby`, `--no-auth`, `--no-moderation`, `--no-social`, `--no-replay` | `false` | Disable individual built-in plugins (all 13 built-ins have `--no-*` flags). |
| `--log-level <LEVEL>` | `info` | Filter logs (`error`, `warn`, `info`, `debug`, `trace`). |

### 2. Building and Loading All 13 Dynamic Plugins

```bash
# Produces .so on Linux, .dylib on macOS, .dll on Windows
cargo build --release --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-skywars -p a05777mc-duels -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay

mkdir -p plugins
cp target/release/liba05777mc_{example_plugin,bedwars,skywars,duels,lobby,bwaddons,killtitle,owner_announcer,skins,auth,moderation,social,replay}.so plugins/

# Disable built-in fallbacks to verify loading purely from plugins/
cargo run -p a05777mc-server -- --no-example-plugin --no-bedwars --no-skywars --no-duels --no-bwaddons --no-lobby --no-killtitle --no-owner-announcer --no-skins --no-auth --no-moderation --no-social --no-replay
```

### 3. Tests and Clippy

Dynamic-loading tests expect debug shared libraries in `target/debug/`, so build the 13 plugin libraries before running the full test suite:

```bash
cargo build --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-skywars -p a05777mc-duels -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

</details>

<details>
<summary><strong>BungeeCord / Waterfall / Velocity &amp; Multi-Instance Deployment</strong></summary>

1. Enable `ip_forward: true` and `online_mode: true` in BungeeCord/Waterfall's `config.yml` (or set `player-info-forwarding-mode = "legacy"` in Velocity's `velocity.toml`).
2. Start the backend bound to loopback or a private IP with BungeeCord mode enabled (supports `\0` / `\0FML\0` handshakes, `trusted_proxies` CIDR allowlist, and all 14 subchannels; `a05777mc-auth` automatically disables when `bungeecord.enabled = true`):
   ```bash
   ./a05777mc-server --bind 127.0.0.1:25566 --bungeecord
   # Optional: split hub and arena nodes with --no-bedwars or --no-lobby
   # a05777mc-auth disables automatically in proxy mode; set require_in_bungeecord_mode = true in config/auth.toml only on a dedicated offline AuthLobby
   ```
3. Keep `bungeecord.trusted_proxies` restricted to your proxy IP and block public access to the backend port with a firewall. Never expose an `online_mode = false` backend to the internet. See [docs/BUNGEECORD.md](docs/BUNGEECORD.md).

</details>

<details>
<summary><strong>Workspace Architecture (22 Crates)</strong></summary>

All workspace crates, binaries, and plugins use the `a05777mc-*` prefix (with `a05777mc_*` for exported plugin FFI symbols). All 13 built-in plugins expose standardized `a05777mc-<name>` IDs and short display names (`Auth`, `BedWars`, `BedWarsAddons`, `Duels`, `ExamplePlugin`, `KillTitle`, `Lobby`, `Moderation`, `OwnerAnnouncer`, `Replay`, `Skins`, `SkyWars`, `Social`).

| Crate | Purpose | Path |
| :--- | :--- | :--- |
| `a05777mc-types` | Shared coordinates, block states, slots, chat components, profiles, and `ServerConfig`. | [crates/a05777mc-types](crates/a05777mc-types) |
| `a05777mc-nbt` | Binary NBT codec (Modified UTF-8, Gzip/Zlib, depth guard, `NbtBudget`) and SNBT formatter. | [crates/a05777mc-nbt](crates/a05777mc-nbt) |
| `a05777mc-protocol` | Protocol 47 codecs, framing, `VersionTranslator` (1.8.9–26.4.1+), Config phase, and BungeeCord wire codecs. | [crates/a05777mc-protocol](crates/a05777mc-protocol) |
| `a05777mc-world` | Chunk sections, lighting, `WorldManager`, diff rollback, `.mca` storage, and deterministic procedural map builder (`build_maps`). | [crates/a05777mc-world](crates/a05777mc-world) |
| `a05777mc-anticheat` | Clean-room Grim-inspired in-process anticheat (v2): 1:1 3D movement prediction, 3D multi-box collision/occlusion, transaction ping-pong sync, raycast Reach/Hitbox, rotation GCD, entropy AutoClicker, and 14 check families. | [crates/a05777mc-anticheat](crates/a05777mc-anticheat) |
| `a05777mc-plugin` | Plugin SDK: `Plugin`, `PluginManager`, `EventBus`, `ServiceRegistry`, commands, scheduler, `ServerHandle`, `BungeeApi`, and cross-plugin service traits. | [crates/a05777mc-plugin](crates/a05777mc-plugin) |
| `a05777mc-example-plugin` | Reference `rlib` + `cdylib` plugin (`ExamplePlugin`, opt-in via `--with-example-plugin`): bedrock protection, join title, `/hub`, `/bcinfo`, `/welcome`. | [crates/a05777mc-example-plugin](crates/a05777mc-example-plugin) |
| `a05777mc-bedwars-api` | Lightweight contract crate defining `BedwarsApi`, 17 BedWars events, and 10 extension hooks. | [crates/a05777mc-bedwars-api](crates/a05777mc-bedwars-api) |
| `a05777mc-bedwars` | Multi-arena BedWars engine (`rlib` + `cdylib`) supporting lazy loading across 18 original worlds (36 arena configs), spectator teleporter, and party-aware join/warp. | [crates/a05777mc-bedwars](crates/a05777mc-bedwars) |
| `a05777mc-skywars` | Solo SkyWars plugin (`rlib` + `cdylib`): `SoloNormal` & `SoloInsane` across 4 original 12-island maps, 8 free Kits, 6 progression-unlocked Perks, glass cages, tiered chests/refills, ore auto-smelt, soft spectator mode, and Replay `S-` integration. | [crates/a05777mc-skywars](crates/a05777mc-skywars) |
| `a05777mc-duels` | 7-mode `1v1`/`2v2` Duels (`rlib` + `cdylib`) with `/duel` menu, Kit Layout Editor, queues, challenges, spectator teleporter, stats/leaderboards, and 5 scenic `48×48` arenas. | [crates/a05777mc-duels](crates/a05777mc-duels) |
| `a05777mc-lobby` | 4-tier lobby plugin (`rlib` + `cdylib`) managing `bw_lobby`, `bedwars_lobby`, `duels_lobby`, and `skywars_lobby` with 27 NPCs, holograms, Game Selector & Lobby Switcher GUIs, and scoreboards. | [crates/a05777mc-lobby](crates/a05777mc-lobby) |
| `a05777mc-bwaddons` | BedWars gameplay addons (`rlib` + `cdylib`): Quick Deposit and Rush Mode. | [crates/a05777mc-bwaddons](crates/a05777mc-bwaddons) |
| `a05777mc-killtitle` | Persistent 4-tier kill titles (`rlib` + `cdylib`) with chat prefixes and Tablist sorting. | [crates/a05777mc-killtitle](crates/a05777mc-killtitle) |
| `a05777mc-owner-announcer` | Config-driven join banners for server owners and featured players (`rlib` + `cdylib`). | [crates/a05777mc-owner-announcer](crates/a05777mc-owner-announcer) |
| `a05777mc-skins` | Offline skin restoration and live `/skin` switcher (`rlib` + `cdylib`) using pure-Rust TLS. | [crates/a05777mc-skins](crates/a05777mc-skins) |
| `a05777mc-auth` | Offline-mode account registration, PBKDF2-HMAC-SHA256 login, same-IP session resume, and pre-login lockdown (`rlib` + `cdylib`). | [crates/a05777mc-auth](crates/a05777mc-auth) |
| `a05777mc-social` | Friends, private messaging, and Party system (`rlib` + `cdylib`) with `/f`, `/p`, `/pc`, `/msg`, `/r`, `/p warp`, `/p duel`, lobby auto-follow, and GUIs. | [crates/a05777mc-social](crates/a05777mc-social) |
| `a05777mc-replay` | 20 Hz delta `.rplay.gz` match recording (async background storage) and live NPC playback (`rlib` + `cdylib`) for Duels, BedWars & SkyWars (`S-`) with rewind/speed hotbar, browser GUI, and report auto-locking. | [crates/a05777mc-replay](crates/a05777mc-replay) |
| `a05777mc-moderation` | Staff moderation & player reports (`rlib` + `cdylib`): `/mute`, `/tempban`, `/history`, unified `/unban` sync, `/report` GUI with auto replay lock, and `/reports`. | [crates/a05777mc-moderation](crates/a05777mc-moderation) |
| `a05777mc-server` | Async server core, 20 TPS tick loop, `MojangSessionVerifier`, native multi-version workstations, virtual entities, and CLI binary. | [crates/a05777mc-server](crates/a05777mc-server) |
| `a05777mc-integration-tests` | Real-TCP end-to-end tests using a multi-version `MockMcClient`. | [crates/a05777mc-integration-tests](crates/a05777mc-integration-tests) |

</details>

<details>
<summary><strong>Commands Reference (22 Core + 34 Plugin Commands)</strong></summary>

### Core Server Commands (22)

Defined in [crates/a05777mc-server/src/commands.rs](crates/a05777mc-server/src/commands.rs). Console and OP players pass all permission checks.

| Command | Aliases | Usage | Permission | Description |
| :--- | :--- | :--- | :--- | :--- |
| `/help` | `?` | `/help [command]` | none | List commands or show usage for one command. |
| `/list` | `who`, `online` | `/list` | none | Show online players and their client versions. |
| `/plugins` | `pl` | `/plugins` | none | List loaded plugins and versions. |
| `/version` | `ver`, `about` | `/version` | none | Show server version, protocol range, and caller's protocol. |
| `/say` | — | `/say <message>` | `a05777mc.command.say` | Broadcast a server message. |
| `/tell` | `msg`, `w` | `/tell <player> <message>` | none | Send a private message (enhanced by `a05777mc-social` when loaded). |
| `/gamemode` | `gm` | `/gamemode <mode> [player]` | `a05777mc.command.gamemode` | Change game mode. |
| `/tp` | `teleport` | `/tp [target] <dest \| x y z>` | `a05777mc.command.tp` | Teleport to a player or coordinates. |
| `/time` | — | `/time <set\|add\|query> [value]` | `a05777mc.command.time` | Query or set world time. |
| `/setblock` | — | `/setblock <x> <y> <z> <block> [meta]` | `a05777mc.command.setblock` | Set a block at coordinates. |
| `/give` | — | `/give <player> <item_id> [count] [damage]` | `a05777mc.command.give` | Give an item stack. |
| `/kick` | — | `/kick <player> [reason]` | `a05777mc.command.kick` | Disconnect a player. |
| `/ban` | — | `/ban <player> [reason]` | `a05777mc.command.ban` | Permanently ban a player. |
| `/unban` | `pardon` | `/unban <player>` | `a05777mc.command.unban` | Unban a player (also clears active tempbans via `a05777mc-moderation`). |
| `/banlist` | `bans` | `/banlist` | `a05777mc.command.banlist` | List permanently banned players. |
| `/op` | — | `/op <player>` | `a05777mc.command.op` | Grant OP permissions. |
| `/deop` | — | `/deop <player>` | `a05777mc.command.deop` | Revoke OP permissions. |
| `/stop` | `shutdown` | `/stop` | `a05777mc.command.stop` | Save worlds, unload plugins, and exit. |
| `/tps` | — | `/tps` | none | Show measured TPS. |
| `/save-all` | `save` | `/save-all` | `a05777mc.command.save` | Flush dirty chunks to `.mca` files. |
| `/bungee` | — | `/bungee <connect <server> [player] \| servers \| server \| count <server>>` | `a05777mc.command.bungee` | Send BungeeCord plugin messages. |
| `/ac` | `anticheat` | `/ac <status \| alerts \| violations <player> \| exempt <player> [on\|off] \| reset <player> \| toggle <check> \| reload>` | `a05777mc.anticheat.admin` | Inspect anticheat state, manage VL/exemptions, and reload config. |

### Built-In Plugin Commands (34)

| Command | Aliases | Plugin | Permission | Description |
| :--- | :--- | :--- | :--- | :--- |
| `/bw` | `bedwars` | `a05777mc-bedwars` | none / `a05777mc.bedwars.admin` | BedWars commands: `join`, `leave`, `rejoin`, `spectate`, `tp`, `stats`, `quickbuy`, `shop`, `upgrades`, `shout`, `list`, `forcestart`, `forcestop`, `admin`. See [docs/BEDWARS.md](docs/BEDWARS.md). |
| `/fb` | `fastbridge`, `bridge` | `a05777mc-bwaddons` | none | Toggle or inspect Rush Mode Fast Bridge: `/fb [on \| off \| status]`. |
| `/sw` | `skywars` | `a05777mc-skywars` | none / `a05777mc.skywars.admin` | Solo SkyWars (`SoloNormal` / `SoloInsane`): open selector GUI (`90`), `join`/`play`, `leave`, `kit` (GUI `91`), `perks` (GUI `92`), `spectate`, `stats`, `top`, `forcestart`, `forcestop`. |
| `/duel` | `duels`, `1v1` | `a05777mc-duels` | none | 7-mode `1v1`/`2v2` Duels: open selector GUI, `queue`, `kit`, `leave`/`cancel`/`exit`/`unqueue`, `accept`, `decline`, `stats`, `top`, `spectate`, or challenge `<player>`. |
| `/lobby` | — | `a05777mc-lobby` | none | Leave any active match and travel to a lobby: `/lobby [main \| bw \| duels \| sw]` (also registers `/hub [main \| bw \| duels \| sw]`). |
| `/bwlobby` | — | `a05777mc-lobby` | none | Shortcut directly to the dedicated BedWars Lobby (`bedwars_lobby`). |
| `/duellobby` | — | `a05777mc-lobby` | none | Shortcut directly to the dedicated Duels Lobby (`duels_lobby`). |
| `/swlobby` | `skywarslobby` | `a05777mc-lobby` | none | Shortcut directly to the dedicated SkyWars Lobby (`skywars_lobby`). |
| `/npc` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | Manage lobby NPCs: `/npc <list \| reload \| tp <id>>`. |
| `/setlobby` | — | `a05777mc-lobby` | `a05777mc.lobby.admin` | Save current coordinates as lobby spawn: `/setlobby [main \| bw \| duels \| sw]`. |
| `/friend` | `f`, `friends` | `a05777mc-social` | none | Friends GUI and management: `/f [gui \| add \| accept \| decline \| remove \| list \| requests \| help]`. |
| `/party` | `p`, `parties` | `a05777mc-social` | none | Party GUI and management: `/p [gui \| invite \| accept \| decline \| leave \| kick \| promote \| disband \| list \| warp \| chat \| duel <mode> \| <player>]`. |
| `/pc` | `pchat` | `a05777mc-social` | none | Send a message to your current party chat: `/pc <message>`. |
| `/msg` | `tell`, `w`, `whisper` | `a05777mc-social` | none | Send a private message with mute enforcement and reply tracking: `/msg <player> <message>`. |
| `/r` | `reply` | `a05777mc-social` | none | Reply to your most recent private message partner: `/r <message>`. |
| `/replay` | `replays`, `rp` | `a05777mc-replay` | none / `a05777mc.replay.staff` | Browse, watch, inspect, and lock match replays: `/replay [gui \| list [player] \| watch <id> \| info <id> \| lock <id> [reason] \| leave \| help]`. |
| `/mute` | — | `a05777mc-moderation` | `a05777mc.moderation.mute` | Mute a player across all chat/PM/party channels (online or offline): `/mute <player> [duration] [reason...]`. |
| `/unmute` | — | `a05777mc-moderation` | `a05777mc.moderation.mute` | Remove an active mute: `/unmute <player>`. |
| `/mutelist` | — | `a05777mc-moderation` | `a05777mc.moderation.mute` | List currently active mutes. |
| `/tempban` | — | `a05777mc-moderation` | `a05777mc.moderation.tempban` | Temporarily ban a player: `/tempban <player> <duration> [reason...]`. |
| `/untempban` | `pardon-temp` | `a05777mc-moderation` | `a05777mc.moderation.tempban` | Lift an active temporary ban: `/untempban <player>`. |
| `/tempbanlist` | — | `a05777mc-moderation` | `a05777mc.moderation.tempban` | List currently active temporary bans. |
| `/history` | `checkpunish`, `punishments` | `a05777mc-moderation` | `a05777mc.moderation.history` | Inspect a player's punishment history: `/history <player>`. |
| `/report` | — | `a05777mc-moderation` | none | Report a player via interactive GUI (auto-locks match replay): `/report <player> [reason...]`. |
| `/reports` | — | `a05777mc-moderation` | `a05777mc.moderation.staff` | Staff report queue: `/reports [open \| all \| claim <id> \| close <id> [note] \| watch <id>]`. |
| `/bcinfo` | `bungeeinfo` | `a05777mc-example-plugin` | `a05777mc.command.bungee` | Query the current BungeeCord server name and server list. |
| `/welcome` | — | `a05777mc-example-plugin` | none | Send a formatted chat message with click-suggest and hover text. |
| `/skin` | `sr`, `skins` | `a05777mc-skins` | none / `a05777mc.skins.admin` | Skin switching: `/skin <name \| update \| clear [player] \| set <player> <skin> \| reload>`. |
| `/register` | `reg` | `a05777mc-auth` | none | Register an offline-mode account: `/register <password> <confirm>`. |
| `/login` | `l` | `a05777mc-auth` | none | Log in to a registered account: `/login <password>`. |
| `/changepassword` | `cp` | `a05777mc-auth` | none | Change your account password: `/changepassword <oldPassword> <newPassword>`. |
| `/logout` | — | `a05777mc-auth` | none | End your active login session and re-lock the current player. |
| `/unregister` | — | `a05777mc-auth` | none | Delete your own registered account: `/unregister <currentPassword>`. |
| `/auth` | — | `a05777mc-auth` | `a05777mc.auth.admin` | Admin account management: `/auth <register \| changepassword \| unregister \| forcelogin \| info \| reload>`. |

</details>

---

## Documentation

- [Architecture](docs/ARCHITECTURE.md) · [Protocol 47 Wire Reference](docs/PROTOCOL_1_8_9.md) · [Multi-Version Compatibility](docs/MULTIVERSION.md)
- [BedWars Engine](docs/BEDWARS.md) · [BedWars Extension API](docs/BEDWARS_API.md) · [Gameplay & Utility Plugins](docs/SPECIAL_PLUGINS.md)
- [Original Map Inventory](maps/SOURCES.md) · [Hub Lobby & Map Tooling](docs/LOBBY_AND_MAPS.md) · [Built-In Anticheat](docs/ANTICHEAT.md)
- [Plugin Development](docs/PLUGIN_DEVELOPMENT.md) · [BungeeCord / Waterfall Guide](docs/BUNGEECORD.md) · [Configuration Reference](docs/CONFIGURATION.md) · [Testing & Verification](docs/TESTING.md)

## License

a05777MC source code and all 18 original procedural BedWars worlds, 4 original SkyWars arenas, 5 original Duels arenas, and 4 lobby worlds (`bw_lobby`, `bedwars_lobby`, `duels_lobby`, `skywars_lobby`) under `maps/` are licensed under **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**, with zero third-party copyrighted map assets. See [LICENSE](LICENSE) and [maps/SOURCES.md](maps/SOURCES.md).
