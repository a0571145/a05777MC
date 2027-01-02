# Testing & Verification

**English** | [简体中文](zh-CN/TESTING.md)

Dynamic-loading tests in the 13 plugin crates and `a05777mc-integration-tests` load compiled shared libraries directly from `target/debug/`. Build those 13 `cdylib` targets before running `cargo test --workspace`:

```bash
# 1. Build debug shared libraries for all 13 plugins
cargo build --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-skywars -p a05777mc-duels -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay

# 2. Run unit, asset-integrity, and real-TCP integration tests across all 22 crates
cargo test --workspace

# 3. Strict Clippy pass (zero warnings)
cargo clippy --workspace --all-targets -- -D warnings
```

## 1. Targeted Test Runs

When iterating on a single area, run just the relevant crates or integration test binaries:

```bash
# Types, NBT, multi-version protocol, world storage, and asset integrity
cargo test -p a05777mc-types -p a05777mc-nbt -p a05777mc-protocol -p a05777mc-world

# Built-in anticheat (14 checks + physics regressions)
cargo test -p a05777mc-anticheat

# Audit all bundled .mca worlds (4 lobbies, 18 BedWars worlds / 36 configs, 4 SkyWars worlds, addon configs)
cargo test -p a05777mc-world --test assets_integrity

# Server core unit tests
cargo test -p a05777mc-server

# Moderation, Social, and Replay plugin tests
cargo test -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay

# Skins real-TCP E2E (1.8.9 + 1.21.4 + cdylib)
cargo build --lib -p a05777mc-skins
cargo test -p a05777mc-integration-tests --test skins_e2e

# Offline Auth real-TCP E2E (lockdown, session resume, BungeeCord, multi-version, cdylib)
cargo build --lib -p a05777mc-auth
cargo test -p a05777mc-integration-tests --test auth_e2e

# Multi-arena BedWars lazy-load & pagination E2E
cargo test -p a05777mc-integration-tests --test hypixel_maps_e2e

# Addons (bwaddons / killtitle / owner-announcer) & cdylib E2E
cargo build --lib -p a05777mc-bedwars -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer
cargo test -p a05777mc-integration-tests --test special_plugins_e2e

# Duels real-TCP E2E (7 modes, 1v1/2v2, challenges, spectate, isolation, cdylib)
cargo build --lib -p a05777mc-duels
cargo test -p a05777mc-integration-tests --test duels_e2e

# Solo SkyWars real-TCP E2E (4-tier lobbies, SoloNormal/SoloInsane, kits/perks, workstations, Replay S-, multi-version)
cargo build --lib -p a05777mc-skywars
cargo test -p a05777mc-integration-tests --test skywars_e2e

# 4-tier lobbies, 7-mode Duels, Social, Replay, and Moderation full-system E2E
cargo test -p a05777mc-integration-tests --test roadmap_all_systems_e2e

# All real-TCP integration tests
cargo build --lib -p a05777mc-example-plugin -p a05777mc-bedwars -p a05777mc-skywars -p a05777mc-duels -p a05777mc-lobby -p a05777mc-bwaddons -p a05777mc-killtitle -p a05777mc-owner-announcer -p a05777mc-skins -p a05777mc-auth -p a05777mc-moderation -p a05777mc-social -p a05777mc-replay
cargo test -p a05777mc-integration-tests
```

## 2. Test Coverage by Crate

| Crate | What Is Tested |
| :--- | :--- |
| `a05777mc-types` | `Position` 26/12/26 bit-packing, chat components (including `1.21.5+` HoverEvent), offline UUIDs, `BlockState`/`GameMode`, config validation, `NpcSpec`/`HologramSpec`, BungeeCord CIDR rules. |
| `a05777mc-nbt` | All 11 NBT tags, Modified UTF-8, Gzip/Zlib, SNBT, recursion depth limits, malformed payloads. |
| `a05777mc-protocol` | Protocol 47 codecs, Zlib/AES-128/CFB8, pure-Rust 26.4 X25519/HKDF, zip-bomb guards, BungeeCord handshakes/subchannels, all protocol eras (`1.8.9`–`26.4.1+`, including mounts, dismounts, block entities, Data Components), and `1.20.2+` Configuration phase. |
| `a05777mc-world` | 1.8.9 non-interleaved chunks, sky/block lighting, `.mca` region locking, `Schematic` import, `WorldManager` isolation, 4-tier lobby builders (`bw_lobby`, `bedwars_lobby`, `duels_lobby`, `skywars_lobby`), 4 SkyWars arenas (`aether`, `frostpeak`, `sakura`, `oasis`), 5 Duels arenas (`colosseum`, `courtyard`, `temple`, `oasis`, `glacier`), plus `tests/assets_integrity.rs` (verifying all 4 lobbies, all 18 original BedWars `.mca` worlds / 36 TOMLs, all 4 SkyWars `.mca` worlds / configs, and addon configs). |
| `a05777mc-anticheat` | Positive/negative unit tests for all 14 checks, 1000 ms AABB rewind, DDA raycasts, knockback grace, tool break times, BuildUHC water/lava buckets, Combo knockbacks, cross-world sneak/sprint reset, zero-damage hits, plus `tests/fly_physics_audit.rs`. |
| `a05777mc-plugin` | `EventBus` priority/re-entrancy, cross-DSO `ServiceRegistry`, commands and wildcards, `TaskScheduler`, `BungeeApi`, `SkywarsApi`, `ServerHandle::add_experience`, world-chest content APIs, ABI fingerprinting, panic isolation, `DrainGate`, and `MockServerHandle`. |
| `a05777mc-example-plugin` | Static and `.so` loading, directory discovery, `/hub` override protection, `/bcinfo` permission checks, bedrock protection. |
| `a05777mc-bedwars-api` | Team/mode enums (including `4v4`), prestige/level math, config round-trips, all 17 BedWars events. |
| `a05777mc-bedwars` | Parsing all 36 original arena configs, lazy world loads, shop/upgrades/traps/tactical items, permanent spectator teleporter, party-aware join/warp & same-team grouping, `bedwars_lobby` return, addon hooks, container resets, reconnect grace, deadlock-free callbacks, and block rollback. |
| `a05777mc-skywars` | `config/skywars*.toml`, `SoloNormal` & `SoloInsane` matches, `3×4×3` glass cages, 8 classic free Kits, 6 progression-unlocked Perks (default OFF on unlock), tiered island/Mid chests + Refill 1/2 + Doom, chest-break drops, ore auto-smelt + XP, Ender Pearls, auto-primed TNT, soft spectator mode (GUIs `90–93`), Replay `S-` integration, async `data/skywars.json`, `SkywarsApi`, `.so` loading. |
| `a05777mc-duels` | `config/duels.toml` & `config/duels.en.toml`, all 7 modes (`Classic`, `NoDebuff`, `BuildUHC`, `Boxing`, `Bow`, `OP`, `Combo`), Kit Layout Editor (`/duel kit`), `1v1`/`2v2` queues & cancel UX, challenges, spectator teleporter, 5 pooled arenas (`colosseum`/`courtyard`/`temple`/`oasis`/`glacier`), stats/leaderboards, Auth & BedWars isolation, `.so` loading. |
| `a05777mc-lobby` | 4-tier lobby config (`bw_lobby`, `bedwars_lobby`, `duels_lobby`, `skywars_lobby`), 4-slot Lobby Switcher & Game Selector GUIs, `/lobby`/`/hub`/`/bwlobby`/`/duellobby`/`/swlobby`, fallback without `BedwarsApi`, atomic `/setlobby`, visibility toggle debounce, NPC cooldowns, `.so` loading. |
| `a05777mc-social` | `config/social*.toml`, `/friend` (`/f`), `/party` (`/p`), `/pc`, `/msg`, `/r`, `/p warp`, `/p duel`, lobby auto-follow, BedWars party grouping, `InSkyWars` activity & busy guards, Friends & Party GUIs, `SocialApi`, `.so` loading. |
| `a05777mc-replay` | `config/replay*.toml`, 20 Hz delta `.rplay.gz` recording (async background storage) for Duels, BedWars & SkyWars (`S-`), live read-only NPC playback, hotbar controls (`-10s` rewind with block rollback, `0.25x–4x` speed, pause/resume, `+10s`, teleport, exit), browser GUI, report lock retention, `ReplayApi`, `.so` loading. |
| `a05777mc-moderation` | `config/moderation*.toml`, `/mute`/`/unmute`/`/mutelist` (all-channel & offline case-insensitive), `/tempban`/`/untempban`/`/tempbanlist`, `/history`, unified `/unban` sync, `/report` GUI + auto replay lock, `/reports`, `ModerationApi`, `.so` loading. |
| `a05777mc-bwaddons` | [config/bwaddons.toml](../config/bwaddons.toml), Quick Deposit (chests, ender chests, full-container remainder), Rush 3-layer bed wrap / Tier-4 forge / Fast Bridge (`/fb`), `.so` loading. |
| `a05777mc-killtitle` | 4-tier thresholds, promotion broadcasts, BedWars vs. vanilla kill deduplication, Tablist sorting and post-match resync, duplicate chat-prefix guard, background JSON writer, `.so` loading. |
| `a05777mc-owner-announcer` | [config/owner_announcer.toml](../config/owner_announcer.toml), UUID priority, offline spoof guard, case-insensitive banners, static and `.so` loading. |
| `a05777mc-skins` | `config/skins.toml`, Mojang/Ashcon parsing, HTTP 429 fallback and 64 KiB cap, PreLogin cache injection, deduplicated async fetches, `/skin` cooldowns/permissions/reload, `.so` loading. |
| `a05777mc-auth` | `config/auth.toml`, PBKDF2-HMAC-SHA256 hashing & validation, `0o600` atomic `data/auth.json` + corrupt backup protection, pre-login lockdown, same-IP session resume, IP-scoped brute-force lockouts, `/register`/`/login`/`/changepassword`/`/logout`/`/unregister`/`/auth`, `AuthApi` & `PlayerAuthSuccessEvent`, `.so` loading. |
| `a05777mc-server` | `MojangSessionVerifier` + RSA/26.4 X25519 auth, BungeeCord policy, multi-version handshake/Config phase, multi-world and virtual entities, native 2×2/3×3 crafting, Enchanting Table + Bottles o' Enchanting, Anvil combine/repair/rename, throwable Snowballs & Eggs, hotbar armor equip/swap, built-in commands (including `/ban`, `/unban`, `/banlist`), password log redaction, `/ac`, PvP/bows/potions/fall damage, container clicks, cross-version `set_player_skin`, Tablist cleanup. |
| `a05777mc-integration-tests` | Multi-version codec parity (`1.8.9` through `26.4.1`) plus real-TCP E2E tests over loopback sockets using [mock_client.rs](../crates/a05777mc-integration-tests/src/mock_client.rs) and [multiversion_codec.rs](../crates/a05777mc-integration-tests/src/multiversion_codec.rs). |

### Real-TCP Integration Suites (`a05777mc-integration-tests`)

- **Core protocol & multi-version** (`e2e_tests.rs`, `multiversion_e2e.rs`, `legacy_1_8_9_chunks_and_visibility_e2e.rs`) — Status ping, direct login, 10-version concurrent play (`1.8.9` through `26.4.1`), cross-version visibility and chat, BungeeCord forwarding, `.mca` persistence, and `cdylib` loading.
- **Anticheat** (`anticheat_e2e.rs`, `anticheat_comprehensive_e2e.rs`, `anticheat_v2_prediction_e2e.rs`, `anticheat_speed_fly_phase_zero_fp_e2e.rs`, `fly_false_positive_audit_e2e.rs`) — Real-TCP triggers for Fly/Speed/NoFall/Reach/BedFucker/BadPackets, `/ac` admin commands, and false-positive regression tests for parkour and normal movement.
- **BedWars & lobbies** (`bedwars_and_lobby_e2e.rs`, `hypixel_maps_e2e.rs`, `in_game_resources_e2e.rs`, `in_game_resources_full_e2e.rs`) — Lobby NPCs and mode selector, cross-version matches, fast startup with zero eager world loads across all 36 arena configs, `/bw list` pagination, lazy loading across all modes, and forge/generator drops.
- **SkyWars, 4-tier lobbies & native multi-version workstations** (`skywars_e2e.rs`) — 4-tier lobby navigation & 4-slot Switcher GUI, Solo Normal & Solo Insane matches, glass cages, tiered chests & refills, Snowball/Egg void kills, 8 kits & 6 perks, soft spectator mode, multi-version 2×2/3×3 Crafting, Enchanting Table + Bottles o' Enchanting, Anvil combine/repair/rename, hotbar armor equip/swap, Replay `S-` integration, Auth/Social/BedWars/Duels mutual exclusion, and English zero-CJK verification.
- **Duels, 4-tier lobbies, Social, Replay & Moderation** (`duels_e2e.rs`, `roadmap_all_systems_e2e.rs`) — 7-mode Duels, Kit Layout Editor, multi-tier lobby routing, Friends & Party GUIs/warps/BedWars grouping, 20 Hz Replay recording & live NPC playback, and Moderation `/mute`/`/tempban`/`/report` + auto replay lock.
- **Offline auth** (`auth_e2e.rs`) — Real-TCP tests covering pre-login lockdown, `/register`/`/login`/`/l` + lobby coexistence, same-IP session resume and restart persistence, IP-scoped brute-force lockouts/exact-case enforcement/IP registration cap, timeout kicks and `/auth` admin commands, modern client `ChatCommand` and online-mode auto-skip, `OwnerAnnouncerPlugin` anti-spoof deferral via `PlayerAuthSuccessEvent`, BungeeCord auto-disable + explicit AuthLobby forwarded IP + English locale, multi-version rapid reconnect + non-blocking crypto pool, and dynamic `.so` loading.
- **Addons, skins, localization & gameplay regressions** (`special_plugins_e2e.rs`, `skins_e2e.rs`, `npc_skins_e2e.rs`, `bilingual_english_e2e.rs`, `phase3_regression_e2e.rs`, `bugfix_regressions_e2e.rs`, `audit_remediation_e2e.rs`, `gameplay_experience_e2e.rs`) — Rush mode, Quick Deposit, KillTitle, owner banners, `1.8.9` + `1.21.4` offline skin restore and `/skin`, full English mode (`language = "en"`) with zero stray CJK, external `.so` loading, container edge cases, combat fixes, and security regressions.

## 3. Manual Testing with Real Clients and BungeeCord

### 3.1 Local Client Smoke Test (`1.8.9`–`26.4.1+`)

1. Copy the template config. For local offline-client testing, set `online_mode = false` under `[network]` (leave `true` for Mojang accounts):
   ```bash
   cp server.toml.example server.toml
   cargo run -p a05777mc-server -- --config server.toml
   ```
   Running from the repo root auto-enables all 12 default built-in plugins (plus opt-in `a05777mc-example-plugin`) and spawns players in `bw_lobby`. Use `--no-*` flags (see [CONFIGURATION.md](./CONFIGURATION.md#3-cli-flags)) to turn off individual plugins.
2. Connect to `127.0.0.1:25565` from any Java client (`1.8.9`, `1.12.2`, `1.16.5`, `1.20.4`, `1.21.4`, up to `26.4.1`).
3. Quick manual checks:
   - In offline mode, verify `a05777mc-auth` locks movement/chat until `/register <pass> <pass>`, then reconnect from localhost to test same-IP session resume (or pass `--no-auth` to skip).
   - Offline logins fetch matching premium skins automatically; test `/skin Notch` and `/skin clear` to confirm live refresh without a world change.
   - Join as `a05777` or `kk9x` to verify `OwnerAnnouncerPlugin` banners and `KillTitlePlugin` prefixes.
   - In `bw_lobby`, check the `a05777MC` Tab header, 4-lobby Switcher GUI (`window_id = 41`), 11-step East Parkour to `y = 75`, and warp to `/bwlobby` (`bedwars_lobby`), `/duellobby` (`duels_lobby`), and `/swlobby` (`skywars_lobby`).
   - Run `/bw list`, join an arena (`/bw join rush` or `/bw join sunspire`), start with `/bw forcestart`, and verify spectator teleporter & return to `bedwars_lobby`.
   - Test `/sw`, `/sw kit`, `/sw perks`, `/duel`, `/duel kit`, `/f`, `/p`, `/replay`, and (as OP) `/mute`, `/tempban`, `/reports`, and `/ac status`.

To test loading all 13 plugins strictly as release `cdylib` files from `plugins/`, follow [README.md](../README.md#2-building-and-loading-all-13-dynamic-plugins).

### 3.2 Manual BungeeCord / Waterfall / Velocity Test

1. Start the backend on `127.0.0.1:25566` with BungeeCord mode on (`a05777mc-auth` disables automatically unless `require_in_bungeecord_mode = true` in `config/auth.toml`):
   ```bash
   cargo run -p a05777mc-server -- --bind 127.0.0.1:25566 --bungeecord
   ```
2. In BungeeCord/Waterfall `config.yml`, set `ip_forward: true` (`online_mode: true` for Mojang accounts, or `false` for local offline tests) and point a server entry to `127.0.0.1:25566` (for Velocity, set `player-info-forwarding-mode = "legacy"` in `velocity.toml`).
3. Connect to the proxy (default port `25577`) on `1.8.9` through `26.4.1` and verify `/bungee servers`, `/bcinfo`, `/hub <server>`, or a lobby NPC with `action = "bungee:<server>"`.
