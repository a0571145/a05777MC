# 4-Tier Lobbies, NPCs & Original Maps

**English** | [简体中文](zh-CN/LOBBY_AND_MAPS.md)

The repository bundles the 4-tier lobby plugin ([`crates/a05777mc-lobby`](../crates/a05777mc-lobby/src/lib.rs)), **4 procedurally generated lobby worlds** (`maps/bw_lobby`, `maps/bedwars_lobby`, `maps/duels_lobby`, `maps/skywars_lobby`) with **27 Mojang-signed NPCs**, **18 original themed BedWars maps** (36 TOML configs), **4 original 12-island Solo SkyWars arenas** (`aether`, `frostpeak`, `sakura`, `oasis`), **5 scenic `48×48` Duels arenas** (`colosseum`, `courtyard`, `temple`, `oasis`, `glacier`), and `.mca`/`.schematic`/`.schem` import and integrity tooling. Every active world under `maps/` is deterministically generated in Rust under `AGPL-3.0-only` with zero third-party copyrighted map assets.

## 1. Original Map Inventory (`maps/SOURCES.md`)

All active maps, block/chunk statistics, and automated verification checks are tracked in [maps/SOURCES.md](../maps/SOURCES.md):

| Path | Contents & Builder |
| :--- | :--- |
| `maps/bw_lobby/` | 52-chunk Main Lobby (`spawn` at `0.5, 65.0, 0.5`) with 3 symmetrical hub gateway NPCs (`goto_bedwars`, `goto_duels`, `goto_skywars`), central plaza, floating islands, and the 11-step East Parkour spiral ([lobby_builder.rs](../crates/a05777mc-world/src/lobby_builder.rs)). |
| `maps/bedwars_lobby/` | Dedicated Sky Archipelago BedWars Lobby (`<= 52` chunks, `spawn` at `0.5, 65.0, 12.5`) with 8 BedWars & return NPC pedestals, monumental Twin Bed Shrine, 4 generator islands, and a 10-step East Floating Sky-Parkour ([bedwars_lobby_builder.rs](../crates/a05777mc-world/src/bedwars_lobby_builder.rs)). |
| `maps/duels_lobby/` | Dedicated Grand Martial Colosseum Duels Lobby (`<= 52` chunks, `spawn` at `0.5, 65.0, 14.5`) with 10 NPC pedestals (7 PvP modes, Kit Layout Editor, Match Replays, Return to Main Lobby), sunken sparring ring, armory pavilion, and chronicles hall ([duels_lobby_builder.rs](../crates/a05777mc-world/src/duels_lobby_builder.rs)). |
| `maps/skywars_lobby/` | Dedicated Cloudtop Sky Archipelago SkyWars Lobby (34 chunks, `spawn` at `0.5, 65.0, 12.5`, `void_y = 60.5`) with 6 NPC pedestals (Normal Solo, Insane Solo, SkyWars Kits, Perk Manager, Match Replays, Return to Main Lobby), 4 orbiting mini theme islets, luminous cloud clusters, and a 10-step East-wing Sky-Parkour ([skywars_lobby_builder.rs](../crates/a05777mc-world/src/skywars_lobby_builder.rs)). |
| `maps/arenas/<slug>/` | 18 original procedural 1.8.9 `.mca` BedWars worlds (36 configs in `config/bedwars/arenas/`: 8 Solo, 8 Doubles, 6 Trios, 6 Quads, 4 4v4, 4 Rush). |
| `maps/skywars/<slug>/` | 4 original procedural 12-island Solo SkyWars arenas (`aether`, `frostpeak`, `sakura`, `oasis`), 32 chunks each, featuring 12 symmetric spawn islands (3 chests/island), 4 semi-mids, and a central mid island with 6 chests, Enchanting Table (`116`), and Anvil (`145`) — 42 chests total ([skywars_maps.rs](../crates/a05777mc-world/src/skywars_maps.rs)). |
| `maps/duels/<slug>/` | 5 original procedural `48×48` PvP Duels arenas (`colosseum`, `courtyard`, `temple`, `oasis`, `glacier`), each in `4×4 = 16` chunks with a 20-block vertical combat volume (`y = 65..=84`) and `BARRIER` ceiling containment ([duels_maps.rs](../crates/a05777mc-world/src/duels_maps.rs)). |

### 1.1 Deterministic Map Generation (`build_maps`)

Regenerate all original lobbies, BedWars arenas + 36 TOML configs, 4 SkyWars arenas, and 5 Duels arenas with [build_maps.rs](../crates/a05777mc-world/src/bin/build_maps.rs):

```bash
# Regenerate all 4 lobbies, 18 BedWars worlds + 36 configs, 4 SkyWars arenas, and 5 Duels arenas
cargo run --release -p a05777mc-world --bin build_maps

# Targeted rebuilds
cargo run --release -p a05777mc-world --bin build_maps -- --lobby-only
cargo run --release -p a05777mc-world --bin build_maps -- --sub-lobbies-only
cargo run --release -p a05777mc-world --bin build_maps -- --bedwars-lobby-only
cargo run --release -p a05777mc-world --bin build_maps -- --skywars-lobby-only
cargo run --release -p a05777mc-world --bin build_maps -- --skywars-maps-only
cargo run --release -p a05777mc-world --bin build_maps -- --duels-only
```

### 1.2 Lobby Parkour Courses

- **`bw_lobby` 11-Step East Parkour Spiral**: Starting from the east path launch pad `(16..18, 64, 0..2)`, the main hub climbs 11 steps (`y = 65..=75`, `BW_LOBBY_PARKOUR_PADS`) with constant `Δy = +1` vanilla jumps, `1.0`–`2.0` block horizontal edge gaps, at least 4 blocks of overhead clearance, and a `2×2` slime cushion on the plaza floor below the deck (`y = 64`, `x = 14..16, z = 3..5`).
- **`bedwars_lobby` 10-Step East Floating Sky-Parkour**: Ten vanilla-reachable floating stepping islets (`Δy = +1`, `1.0`–`2.0` block gaps) leading to a floating Gold Observation Gazebo at `y = 74`.
- **`skywars_lobby` 10-Step East-Wing Sky-Parkour**: Ten vanilla-reachable floating stepping pads (`x = 22..=38`, `y = 64..=74`, `Δy = +1`, `1.0`–`2.0` block gaps) curving around the East wing up to the Sky-Crown Observation Sanctuary at `y = 74`.

## 2. 4-Tier Lobby Config (`lobby.toml` / `lobby.en.toml`) & NPCs

### 2.1 Bilingual Lobby Configuration

Two ready-to-run lobby configs ship under `config/` with identical verified coordinates and NPC actions across all 4 lobby tiers:
- [config/lobby.toml](../config/lobby.toml) — Simplified Chinese titles, NPCs, and holograms (used when `language = "zh"`).
- [config/lobby.en.toml](../config/lobby.en.toml) — English titles, NPCs, and holograms; auto-selected when `language = "en"` (or `--lang en`) and `--lobby-config` is left at its default.

```toml
# config/lobby.en.toml (excerpt)
world_name = "bw_lobby"
world_dir = "maps/bw_lobby"
void_y = 40.0
protect_blocks = true
disable_pvp = true
scoreboard_title = "§6§lMain Lobby"
scoreboard_footer = "§etest.rustmc.dev"

[spawn]
x = 0.5
y = 65.0
z = 0.5
yaw = 180.0
pitch = 0.0

[bedwars_lobby]
enabled = true
world_name = "bedwars_lobby"
world_dir = "maps/bedwars_lobby"
# ...

[duels_lobby]
enabled = true
world_name = "duels_lobby"
world_dir = "maps/duels_lobby"
# ...

[skywars_lobby]
enabled = true
world_name = "skywars_lobby"
world_dir = "maps/skywars_lobby"
void_y = 60.5
# ...
```

When launched from the repository root with `config/lobby.toml` and `maps/bw_lobby/` present, `a05777mc-server` enables `LobbyPlugin` automatically and defaults `world.lobby_world` to `"bw_lobby"`. BedWars matches return players to `bedwars_lobby`, Duels matches return players to `duels_lobby`, and SkyWars matches return players to `skywars_lobby` (when enabled). Pass `--no-lobby` to disable the lobby plugin.

### 2.2 NPCs Across All 4 Lobbies (27 Total)

**Main Lobby (`bw_lobby` — 3 Symmetrical Gateway NPCs)**

| `id` | `lobby.en.toml` Name | Coordinates `(x, y, z)` | `action` | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `goto_bedwars` | `§e§lBedWars Lobby` | `(-5.5, 66.0, -12.5)` | `goto_bedwars` | Warp into the dedicated BedWars Lobby (`bedwars_lobby`). |
| `goto_duels` | `§c§lDuels Lobby` | `(6.5, 66.0, -12.5)` | `goto_duels` | Warp into the dedicated Duels Lobby (`duels_lobby`). |
| `goto_skywars` | `§b§lSkyWars Lobby` | `(0.5, 65.0, -5.5)` | `lobby_skywars` | Warp into the dedicated SkyWars Lobby (`skywars_lobby`). |

**BedWars Lobby (`bedwars_lobby` — 8 NPCs)**

| `id` | `lobby.en.toml` Name | Coordinates `(x, y, z)` | `action` | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `bw_solo` | `§a§lBedWars • Solo` | `(-10.5, 66.0, -7.5)` | `join_solo` | Join Solo (`BedwarsMode::Solo`); live player count on hologram. |
| `bw_doubles` | `§b§lBedWars • Doubles` | `(-6.5, 66.0, -9.5)` | `join_doubles` | Join Doubles (`BedwarsMode::Doubles`); live count on hologram. |
| `bw_quads` | `§e§lBedWars • Quads` | `(-2.5, 66.0, -10.5)` | `join_quads` | Join Quads (`BedwarsMode::Quads`); live count on hologram. |
| `bw_quick_join` | `§6§lQuick Join` | `(1.5, 66.0, -10.5)` | `quick_join` | Join the fullest waiting arena across all modes; shows total playing count. |
| `bw_stats` | `§d§lStats & Leaderboard` | `(5.5, 66.0, -9.5)` | `stats` | Prints career BedWars stats and Top 5 wins leaderboard. |
| `bw_shop` | `§c§lQuick Buy & Shop` | `(9.5, 66.0, -7.5)` | `quick_buy` | Opens the player's Quick Buy layout editor. |
| `bw_rush` | `§c§lRush Mode` | `(0.5, 65.0, -3.5)` | `join_rush` | Join Rush Mode (`BedwarsMode::Custom("rush")`); live count on hologram. |
| `goto_main` | `§6§lMain Lobby` | `(8.5, 65.0, 7.5)` | `goto_main` | Return to the Main Lobby (`bw_lobby`). |

**Duels Lobby (`duels_lobby` — 10 NPCs)**

| `id` | `lobby.en.toml` Name | Coordinates `(x, y, z)` | `action` | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `duels_classic` | `§e§lClassic Duels` | `(-12.5, 66.0, -6.5)` | `duels_classic` | Toggle-queue for Classic Duels (`1v1`). |
| `duels_nodebuff` | `§d§lNoDebuff Duels` | `(-8.5, 66.0, -9.5)` | `duels_nodebuff` | Toggle-queue for NoDebuff Duels (`1v1`). |
| `duels_builduhc` | `§6§lBuildUHC Duels` | `(-4.5, 66.0, -11.5)` | `duels_builduhc` | Toggle-queue for BuildUHC Duels (`1v1`). |
| `duels_boxing` | `§c§lBoxing Duels` | `(0.5, 66.0, -12.5)` | `duels_boxing` | Toggle-queue for Boxing Duels (`1v1`). |
| `duels_bow` | `§a§lBow Duels` | `(5.5, 66.0, -11.5)` | `duels_bow` | Toggle-queue for Bow Duels (`1v1`). |
| `duels_op` | `§b§lOP Duels` | `(9.5, 66.0, -9.5)` | `duels_op` | Toggle-queue for OP Duels (`1v1`). |
| `duels_combo` | `§5§lCombo Duels` | `(13.5, 66.0, -6.5)` | `duels_combo` | Toggle-queue for Combo Duels (`1v1`). |
| `duels_kit_editor` | `§e§lKit Layout Editor` | `(-9.5, 65.0, 5.5)` | `duels_kit_editor` | Open the per-mode Duels Kit Layout Editor GUI. |
| `duels_replays` | `§b§lMatch Replays` | `(10.5, 65.0, 5.5)` | `duels_replays` | Open the Match Replay Browser GUI. |
| `goto_main` | `§6§lMain Lobby` | `(8.5, 65.0, 11.5)` | `goto_main` | Return to the Main Lobby (`bw_lobby`). |

**SkyWars Lobby (`skywars_lobby` — 6 NPCs)**

| `id` | `lobby.en.toml` Name | Coordinates `(x, y, z)` | `action` | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `sw_normal` | `§a§lSkyWars • Normal Solo` | `(-5.5, 66.0, -9.5)` | `skywars_normal` | Join Solo Normal SkyWars (`2–12` players); live player count on hologram. |
| `sw_insane` | `§c§lSkyWars • Insane Solo` | `(6.5, 66.0, -9.5)` | `skywars_insane` | Join Solo Insane SkyWars (`2–12` players); live player count on hologram. |
| `sw_kits` | `§e§lSkyWars Kits` | `(-11.5, 66.0, -4.5)` | `skywars_kits` | Open the SkyWars Kit Selector GUI (`window_id = 91`). |
| `sw_perks` | `§d§lPerk Manager` | `(12.5, 66.0, -4.5)` | `skywars_perks` | Open the SkyWars Perk Manager GUI (`window_id = 92`). |
| `sw_replays` | `§b§lMatch Replays` | `(-11.5, 66.0, 4.5)` | `replays` | Open the Match Replay Browser GUI. |
| `goto_main` | `§6§lMain Lobby` | `(0.5, 65.0, 20.5)` | `lobby_main` | Return to the Main Lobby (`bw_lobby`). |

NPCs also accept `"bungee:<server>"` actions (such as `"bungee:survival"`) to transfer players across BungeeCord via `ctx.bungee.connect_player`.

### 2.3 Holograms, Hotbars, GUIs, and Scoreboards

`LobbyRuntime::refresh_holograms` recomputes overhead player counts (`loc.y + 2.2`) every 20 ticks and emits packets only when line text changes. When `look_at_players = true`, NPCs scan every 5 ticks for the nearest lobby player within 10 blocks and turn toward them via `update_npc_look`.

The Lobby Switcher GUI (`window_id = 41`) exposes all 4 lobbies in slots `10` (Main), `12` (BedWars), `14` (Duels), and `16` (SkyWars). Each lobby tier provides a tailored hotbar and sidebar scoreboard:
- **Main Lobby (`bw_lobby`)**: Lobby Switcher compass (slot `36`, opens Lobby Switcher GUI `window_id = 41`), Friends GUI (slot `37`), Party GUI (slot `38`), Match Replays (slot `40`), and Player Visibility dye toggle (slot `44`, 500 ms debounce).
- **BedWars Lobby (`bedwars_lobby`)**: BedWars Mode Selector compass (slot `36`, `window_id = 40`), Quick Join Nether Star (slot `37`), Lobby Switcher (slot `38`, `window_id = 41`), BedWars Stats Emerald (slot `40`), and Player Visibility dye (slot `44`).
- **Duels Lobby (`duels_lobby`)**: Duels Mode Selector Diamond Sword (slot `36`), Kit Layout Editor Anvil (slot `37`), Lobby Switcher (slot `38`, `window_id = 41`), Match Replays (slot `40`), and Player Visibility dye (slot `44`).
- **SkyWars Lobby (`skywars_lobby`)**: SkyWars Mode Selector Feather (slot `36`, opens `window_id = 90`), SkyWars Kits Bow (slot `37`, opens `window_id = 91`), Lobby Switcher (slot `38`, `window_id = 41`), Match Replays (slot `40`), and Player Visibility dye (slot `44`).

Across all four lobbies, block edits without `a05777mc.lobby.build` and all PvP damage are cancelled, and falling below `void_y` (`40.0` in Main/BedWars/Duels lobbies; `60.5` in `skywars_lobby`) teleports the player back to that lobby's spawn. The Tablist header carries `a05777MC` branding and footer reads `scoreboard_footer` (`test.rustmc.dev`). When a party leader switches between lobby worlds while `party_auto_follow_lobby = true` (`a05777mc-social`), idle lobby party members follow automatically.

### 2.4 Lobby Commands

| Command | Aliases | Permission | Description |
| :--- | :--- | :--- | :--- |
| `/lobby [main\|bw\|bedwars\|duels\|sw\|skywars]` | — | none | Leaves any active match/queue and warps to the requested lobby (defaults to Main Lobby `bw_lobby`). |
| `/hub [main\|bw\|bedwars\|duels\|sw\|skywars]` | — | none | Registered directly by `a05777mc-lobby` (takes precedence over `a05777mc-example-plugin`'s `/hub`; `/l` stays reserved for `a05777mc-auth`'s `/login`). |
| `/bwlobby` | — | none | Shortcut directly to the dedicated BedWars Lobby (`bedwars_lobby`). |
| `/duellobby` | — | none | Shortcut directly to the dedicated Duels Lobby (`duels_lobby`). |
| `/swlobby` | `skywarslobby` | none | Shortcut directly to the dedicated SkyWars Lobby (`skywars_lobby`). |
| `/npc <list\|reload\|tp <id>>` | — | `a05777mc.lobby.admin` | List NPCs across lobbies, reload `config/lobby.toml` and respawn NPCs, or teleport to one. |
| `/setlobby [main\|bw\|bedwars\|duels\|sw\|skywars]` | — | `a05777mc.lobby.admin` | Save the caller's world and coordinates to `config/lobby.toml` (or `config/lobby.en.toml`) for the target lobby tier. |

## 3. Importing Custom 1.8.9 Maps & Asset Integrity Tests

### 3.1 Importing `.schematic`, `.schem`, and `.mca`

[`Schematic`](../crates/a05777mc-world/src/schematic.rs) reads MCEdit `.schematic` (1.8.9, auto-detecting GZip/Zlib/raw NBT) and Sponge `.schem` v2 (`Palette` + VarInt `BlockData`):

```rust
use a05777mc_types::{BlockPos, Difficulty, Dimension};
use a05777mc_world::{AnvilStorage, EmptyGenerator, Schematic, World};
use std::sync::Arc;

let schem = Schematic::from_file("my_arena.schematic")?;
let world = World::new(
    "arena_custom",
    Arc::new(EmptyGenerator::new()),
    Some(AnvilStorage::new("maps/arenas/custom")),
    Difficulty::Normal,
    Dimension::Overworld,
);
schem.paste_non_air_into_world(&world, BlockPos::new(-50, 50, -50));
world.recalculate_all_lighting();
world.save_all_dirty()?;
```

If you already have a 1.8.9 world containing `region/r.*.mca`, drop it under `maps/arenas/<name>/region/` and add a matching arena TOML.

### 3.2 Automated Asset Integrity Audit

Coordinate typos — floating spawns, NPCs stuck inside blocks, or off-by-one bed coordinates — are easy to introduce when editing maps or TOMLs. [assets_integrity.rs](../crates/a05777mc-world/tests/assets_integrity.rs) verifies all 4 lobbies (`bw_lobby`, `bedwars_lobby`, `duels_lobby`, `skywars_lobby`), all 18 original BedWars `.mca` worlds and 36 arena TOMLs, all 4 SkyWars `.mca` worlds and `config/skywars*.toml`, and the addon configs:

1. **Clear footing and headroom**: Confirms every lobby spawn and NPC pedestal across all 4 lobbies, plus every BedWars `waiting_lobby`, team `spawn`, `forge`, `shop_npc`, `upgrade_npc`, and diamond/emerald pad sit on a solid block (`y - 1`) with air at `y` and `y + 1`.
2. **Bed & SkyWars chest/workstation validation**: Confirms each BedWars team's `bed_foot` and `bed_head` are at Manhattan distance `1` with valid ID `26` and head/foot metadata, and verifies every SkyWars arena has 42 indexed chests, 12 cage spawns, and mid Enchanting Table & Anvil blocks.
3. **Addon config checks**: Verifies that every Rush arena referenced by `bwaddons.toml` exists on disk, and that `owner_announcer.toml` parses cleanly.

Run the audit standalone:

```bash
cargo test -p a05777mc-world --test assets_integrity
```
