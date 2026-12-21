# Hub Lobby, NPCs & Bundled Maps

**English** | [简体中文](zh-CN/LOBBY_AND_MAPS.md)

The repository bundles the hub lobby plugin ([`crates/a05777mc-lobby`](../crates/a05777mc-lobby/src/lib.rs)), the `bw_lobby` hub map, **70 coordinate-verified Hypixel 1.8.9 BedWars maps**, the original `Invasion` map, and `.mca`/`.schematic`/`.schem` import and integrity tooling. In total, `maps/arenas/` holds **71 playable arena worlds** backed by **139 arena TOMLs** (136 Hypixel Solo/Doubles/Trios/Quads/4v4 configs, `invasion.toml`, and 2 Rush configs reusing `speedway` and `lighthouse`).

## 1. Map Sources & Inventory (`maps/SOURCES.md`)

All third-party map licenses and credits are tracked in [maps/SOURCES.md](../maps/SOURCES.md):

| Path | Contents & Source |
| :--- | :--- |
| `maps/downloaded/hypixel-bedwars-maps/` | From [Odsodium/Hypixel-Bedwars-Maps](https://github.com/Odsodium/Hypixel-Bedwars-Maps): 70 Hypixel 1.8.9 `.mca` maps (36 Solo/Doubles, 30 Trios/Quads, 4 Dreams 4v4 / Capture). |
| `maps/downloaded/nethergames/` | Reference `arenas.yml` from [NetherGamesMC/assets](https://github.com/NetherGamesMC/assets) (CC BY 4.0). |
| `maps/bw_lobby/` | 24-chunk hub world (`spawn` at `0.5, 65.0, 0.5`) with 7 NPC pedestals, a west leaderboard hall, and the 11-step East Parkour spiral. Regenerate via `cargo run -p a05777mc-world --bin build_maps maps` ([map_builder.rs](../crates/a05777mc-world/src/map_builder.rs)). |
| `maps/arenas/invasion/` | 40-chunk space-themed symmetric 4v4v4v4 map ([invasion.toml](../config/bedwars/arenas/invasion.toml)). |
| `maps/arenas/<slug>/` | Processed 1.8.9 `.mca` worlds imported from the Hypixel map pack. |

### 1.1 `bw_lobby` 11-Step East Parkour Spiral

Starting from the east path launch pad `(16..18, 64, 0..2)`, the lobby climbs an 11-step spiral parkour course (`y = 65..=75`, defined by `BW_LOBBY_PARKOUR_PADS`). Steps 1–10 are `2×2` pads alternating quartz, prismarine bricks, sea lanterns, gold, diamond, and emerald blocks; step 11 (`y = 75`) is a `3×3` viewing deck bordered in gold with sea lantern corners and a diamond center.

Every jump stays within unboosted vanilla physics: constant `Δy = +1` (under vanilla's `1.2522` max jump height), `1.0`–`2.0` block horizontal edge gaps, and at least 4 blocks of overhead clearance away from trees, lamps, and NPCs. Climbing pads intentionally avoid slime blocks because jumping off slime feels sticky and kills momentum; instead, a single `2×2` slime cushion sits on the plaza floor below the deck (`y = 64`, `x = 14..16, z = 3..5`) for dropping back down after reaching the top.

### 1.2 Automatic Hypixel Geometry Extraction (`import_hypixel_maps`)

[hypixel_importer.rs](../crates/a05777mc-world/src/hypixel_importer.rs) and the CLI tool [import_hypixel_maps.rs](../crates/a05777mc-world/src/bin/import_hypixel_maps.rs) re-analyze the Hypixel `.mca` maps and regenerate their arena TOMLs:

```bash
cargo run --release -p a05777mc-world --bin import_hypixel_maps
```

For each map, the importer runs five passes:

1. **Bed pairing and team colors**: Scans `ID 26` bed blocks, pairs `foot` and `head` (deduplicated within 12 blocks), and inspects nearby wool, terracotta, stained glass, and carpets to label 8 teams (Solos/Doubles), 4 teams (Trios/Quads), or 2 teams (Dreams 4v4).
2. **Clear footing and headroom**: Finds safe island coordinates (`y - 1` solid, `y` and `y + 1` air) for `spawn`, `forge`, and non-overlapping `shop_npc` and `upgrade_npc` positions.
3. **Diamond and Emerald pads**: Locates diamond (`57`) and emerald (`133`) block bases, filling in symmetric island or mid pads when a map uses non-standard pedestal blocks.
4. **Waiting lobby and bounds**: Places a glass waiting platform at `map_max_y + 15` (e.g. `y = 120.0` on `speedway`) and calculates `bounds_min`, `bounds_max`, and `void_y` from actual chunk bounds.
5. **TOML export**: Writes configs into [config/bedwars/arenas/](../config/bedwars/arenas/) (for example, [speedway.toml](../config/bedwars/arenas/speedway.toml) and [picnic_4v4.toml](../config/bedwars/arenas/picnic_4v4.toml)).

## 2. Lobby Config (`lobby.toml` / `lobby.en.toml`) and 7 Interactive NPCs

### 2.1 Base Lobby Settings

Two ready-to-run lobby configs ship under `config/` with identical verified coordinates and NPC actions:
- [config/lobby.toml](../config/lobby.toml) — Simplified Chinese titles, NPCs, and holograms (used when `language = "zh"`).
- [config/lobby.en.toml](../config/lobby.en.toml) — English titles (`§e§lBED WARS LOBBY`), NPCs, and holograms; auto-selected when `language = "en"` (or `--lang en`) and `--lobby-config` is left at its default.

```toml
# config/lobby.en.toml
world_name = "bw_lobby"
world_dir = "maps/bw_lobby"
void_y = 40.0
protect_blocks = true
disable_pvp = true
scoreboard_title = "§e§lBED WARS LOBBY"
scoreboard_footer = "§etest.rustmc.dev"

[spawn]
x = 0.5
y = 65.0
z = 0.5
yaw = 180.0
pitch = 0.0
```

When launched from the repository root with `config/lobby.toml`, `config/bedwars/bedwars.toml`, and `maps/bw_lobby/` present, `a05777mc-server` enables `LobbyPlugin` and `BedwarsPlugin` automatically and defaults `world.lobby_world` to `"bw_lobby"`. Pass `--no-lobby` or `--no-bedwars` to disable them.

### 2.2 All 7 Lobby NPCs

| `id` | `lobby.en.toml` Name | Coordinates `(x, y, z)` | `action` | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `bw_solo` | `§a§lBedWars • Solo` | `(-9.5, 66.0, -10.5)` | `join_solo` | Match into Solo (`BedwarsMode::Solo`); live player count on hologram. |
| `bw_doubles` | `§b§lBedWars • Doubles` | `(-5.5, 66.0, -12.5)` | `join_doubles` | Match into Doubles (`BedwarsMode::Doubles`); live count on hologram. |
| `bw_quads` | `§e§lBedWars • Quads` | `(-1.5, 66.0, -13.5)` | `join_quads` | Match into Quads (`BedwarsMode::Quads`); live count on hologram. |
| `bw_quick_join` | `§6§lQuick Join` | `(2.5, 66.0, -13.5)` | `quick_join` | Join the fullest waiting arena across all modes; shows total playing count. |
| `bw_stats` | `§d§lStats & Leaderboard` | `(6.5, 66.0, -12.5)` | `stats` | Prints career stats (level/prestige, coins, WLR, FKDR, beds, winstreak) and Top 5 wins leaderboard. |
| `bw_shop` | `§c§lQuick Buy & Shop` | `(10.5, 66.0, -10.5)` | `quick_buy` | Opens the player's Quick Buy layout editor. |
| `bw_rush` | `§c§lRush Mode` | `(0.5, 65.0, -5.5)` | `join_rush` | Match into Rush Mode (`BedwarsMode::Custom("rush")`); live count on hologram. |

NPCs also accept `"bungee:<server>"` actions (such as `"bungee:survival"`) to transfer players across BungeeCord via `ctx.bungee.connect_player`.

### 2.3 Holograms, Hotbar, Mode Selector, and Scoreboard

`LobbyRuntime::refresh_holograms` recomputes each NPC's overhead player count (`loc.y + 2.2`) every 20 ticks and emits packets only when the line text changes. When `look_at_players = true`, NPCs scan every 5 ticks for the nearest lobby player within 10 blocks and turn toward them via `update_npc_look`.

Players in `bw_lobby` receive four hotbar items:
- Slot `36` (Hotbar 1) — Compass (`345`): opens a 27-slot mode selector (`window_id = 40`) with Rush (slot `4`, feather), Solo (`10`), Doubles (`12`), Quads (`14`), Quick Join (`16`), Trios (`20`), Stats (`22`), and 4v4 (`24`).
- Slot `37` (Hotbar 2) — Nether Star (`399`): triggers Quick Join.
- Slot `40` (Hotbar 5) — Emerald (`388`): prints stats and Top 5 leaderboard.
- Slot `44` (Hotbar 9) — Dye (`351`, lime `10` / gray `8`): toggles lobby player visibility with a 500 ms debounce.

Inside `bw_lobby`, block edits without `a05777mc.lobby.build` and all PvP damage are cancelled, and falling below `void_y` (`40.0`) teleports the player back to spawn. The Tablist header carries `a05777MC` branding and footer reads `scoreboard_footer` (`test.rustmc.dev`). The sidebar refreshes every 20 ticks with level, coins, wins, final kills, beds broken, winstreak, online/playing counts, and bottom line `by a05777`, showing zeroed stats if `BedwarsApi` is not loaded.

### 2.4 Lobby Commands

| Command | Aliases | Permission | Description |
| :--- | :--- | :--- | :--- |
| `/lobby` | — | none | Leaves any active BedWars match, returns to `bw_lobby`, and resets hotbar + scoreboard. Also registers `/hub` directly so it takes precedence over `a05777mc-example-plugin`'s `/hub` (`/l` is reserved for `a05777mc-auth`'s `/login`). |
| `/npc <list\|reload\|tp <id>>` | — | `a05777mc.lobby.admin` | List NPCs, reload `config/lobby.toml` and respawn NPCs, or teleport to one. |
| `/setlobby` | — | `a05777mc.lobby.admin` | Save the caller's world and coordinates to `config/lobby.toml`. |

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

Coordinate typos — floating spawns, NPCs stuck inside blocks, or off-by-one bed coordinates — are easy to introduce when editing maps or TOMLs. [assets_integrity.rs](../crates/a05777mc-world/tests/assets_integrity.rs) checks `bw_lobby` (all 7 NPCs), every arena TOML against its `.mca` world on disk (reusing loaded worlds across parallel checks), and the addon configs:

1. **Clear footing and headroom**: Confirms the lobby spawn, all 7 NPCs, `waiting_lobby`, every team's `spawn`, `forge`, `shop_npc`, `upgrade_npc`, and every diamond/emerald pad sit on a solid block (`y - 1`) with air at `y` and `y + 1`.
2. **Bed validation**: Confirms each team's `bed_foot` and `bed_head` are at Manhattan distance `1`, both have block ID `26`, `bed_foot` clears bit 3 (`0`), and `bed_head` sets bit 3 (`0x08`).
3. **Addon config checks**: Verifies that every Rush arena referenced by `bwaddons.toml` exists on disk, and that `owner_announcer.toml` parses cleanly.

Run the audit standalone:

```bash
cargo test -p a05777mc-world --test assets_integrity
```
