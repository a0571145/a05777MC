# BedWars Engine (`a05777mc-bedwars`)

**English** | [简体中文](zh-CN/BEDWARS.md)

`a05777mc-bedwars` ([crates/a05777mc-bedwars/](../crates/a05777mc-bedwars/)) is the built-in multi-arena BedWars engine (`id = "a05777mc-bedwars"`), following Hypixel and BedWars1058 mechanics. It builds as both `rlib` and `cdylib` and uses [ServerHandle](../crates/a05777mc-plugin/src/server_api.rs) world isolation and virtual entities to run multiple maps in one server process.

Related docs: [SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md) (Quick Deposit and Rush), [BEDWARS_API.md](./BEDWARS_API.md) (extension hooks), [LOBBY_AND_MAPS.md](./LOBBY_AND_MAPS.md) (hub and bundled maps), and [CONFIGURATION.md](./CONFIGURATION.md) (global config).

## 1. Startup, Concurrency, and Arena Lifecycle

### 1.1 Startup Sequence

When `BedwarsPlugin::on_enable` runs, it performs five steps:

1. Reads [config/bedwars/bedwars.toml](../config/bedwars/bedwars.toml), falling back to `BedwarsGlobalConfig::default()` if the file is missing.
2. Opens `FileStatsStorage`. Absolute `stats_file` paths are used directly; relative paths resolve under `ctx.data_dir` (for example, `data/bedwars_stats.json` writes under `<plugins_data_dir>/a05777mc-bedwars/data/bedwars_stats.json`).
3. Scans `arenas_dir` (`config/bedwars/arenas` by default) and parses every arena TOML into an in-memory snapshot cache without loading any `.mca` worlds from disk.
4. Registers `Arc<dyn BedwarsApi>` in `ServiceRegistry` so `a05777mc-bwaddons`, `a05777mc-killtitle`, `a05777mc-lobby`, and third-party addons can access it across dynamic library boundaries.
5. Registers `/bw` (`/bedwars`), attaches 16 gameplay event listeners, and starts the 20 Hz `BedwarsManager::tick` loop.

### 1.2 Concurrency, Lazy Loading, and Idle Skipping

Two runtime constraints shape how `BedwarsManager` manages arenas.

First, `ServerHandle::transfer_player_world` fires `PlayerWorldChangeEvent` synchronously, and listeners such as `LobbyPlugin` immediately query `BedwarsApi::total_playing`. Holding an arena mutex across a world transfer would deadlock. To prevent lock re-entrancy, each arena owns an independent `Arc<Mutex<ArenaRuntime>>`, read queries hit leaf `RwLock` caches (`snapshot_cache`, `player_index`, `reconnect_index`) that never acquire another lock, and server/event side effects are queued as `DeferredEffect` items and run only after all arena locks drop.

Second, with 139 arena configs registered at once, eager world loading and full ticking would waste memory and CPU. Worlds load lazily from disk on first join (or `/bw forcestart`), at which point the engine snapshots each team's bed blocks, spawns shop/upgrade NPCs, and places countdown holograms `2.2` blocks above diamond and emerald pads. On every tick, arenas that are `Waiting` or `Disabled` with no players, spectators, active reconnect slots, primed TNT, or flying bridge eggs skip full simulation and snapshot cloning.

### 1.3 Arena State Machine (`ArenaState`)

```mermaid
stateDiagram-v2
    [*] --> Waiting: "enabled = true"
    [*] --> Disabled: "enabled = false"
    Waiting --> Starting: "players >= min_players"
    Starting --> Waiting: "players < min_players (player left)"
    Starting --> Playing: "countdown hits 0 / /bw forcestart"
    Playing --> Ending: "1 or fewer teams left / game_over_secs / forcestop"
    Ending --> Restarting: "5s victory celebration ends"
    Restarting --> Waiting: "block rollback done and enabled = true"
    Restarting --> Disabled: "rollback done and enabled = false"
    Waiting --> Disabled: "/bw admin disable"
    Disabled --> Waiting: "/bw admin enable"
```

- **Game modes**: Built-in `Solo` (8×1), `Doubles` (8×2), `Trios` (4×3), and `Quads` (4×4), plus `Custom(String)` for `"4v4"` (2×4) and `"rush"` (see [SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md)). Mode parsing accepts English names (`solo`, `doubles`, `trios`, `quads`, `4v4`, `rush`) as well as Chinese aliases.
- **Fast countdown**: Entering `Starting` begins at `countdown_seconds` (20 s). Once player count reaches 75% of `max_players`, the remaining timer shortens to `fast_countdown_seconds` (5 s).
- **Party-aware teams**: If an external plugin registers a `PartyHook`, party members are placed largest-group-first onto the least populated team that fits them. Any team with zero players at game start has its bed removed (recorded for rollback) and starts eliminated.

## 2. Match Phases and Resource Generators

### 2.1 Phase Schedule

Every 20 ticks (1 s) during `Playing`, `match_elapsed_secs` advances through seven milestones configurable under `[phase_schedule]` in [config/bedwars/bedwars.toml](../config/bedwars/bedwars.toml):

| Phase (`GamePhase`) | Default Time | Effect |
| :--- | :--- | :--- |
| `Initial` | `0s` | Diamond Tier I (`30s`), Emerald Tier I (`65s`) |
| `DiamondII` | `360s` (6 min) | Upgrades all Diamond generators to `23s`; fires `BedwarsGeneratorUpgradeEvent` |
| `EmeraldII` | `720s` (12 min) | Upgrades all Emerald generators to `50s`; fires `BedwarsGeneratorUpgradeEvent` |
| `DiamondIII` | `1080s` (18 min) | Upgrades Diamond generators to `12s` |
| `EmeraldIII` | `1440s` (24 min) | Upgrades Emerald generators to `35s` |
| `BedDestruction` | `1800s` (30 min) | Replaces all surviving beds with air (tracked for rollback) and alerts the arena |
| `SuddenDeath` | `2160s` (36 min; struct default `2100s`) | Spawns 1 Ender Dragon (entity type `63`) per surviving team, or 2 with `Dragon Buff` |
| `GameEnd` | `2520s` (42 min; struct default `2400s`) | Hard match time limit |

### 2.2 Team Forges and Neutral Generators

Each base forge scales with the team's `Iron Forge` upgrade tier (`0..=4`):

| `iron_forge` Tier | Iron Ingots (`265`) | Gold Ingots (`266`) | Emeralds (`388`) |
| :--- | :--- | :--- | :--- |
| `0` (Base) | `1` every `1s` | `1` every `5s` | none |
| `1` (Iron Forge) | `2` every `1s` | `1` every `4s` | none |
| `2` (Golden Forge) | `2` every `1s` | `1` every `3s` | none |
| `3` (Emerald Forge) | `3` every `1s` | `1` every `2s` | `1` every `15s` |
| `4` (Molten Forge) | `3` every `1s` | `1` every `2s` | `1` every `10s` |

When multiple living teammates stand within `2.5` blocks of their forge, forge splitting gives each teammate a copy directly into inventory instead of dropping one item. If nobody is nearby, the forge spawns a dropped item at the forge coordinate.

Neutral generators spawn Diamonds every `30s` / `23s` / `12s` and Emeralds every `65s` / `50s` / `35s` across Tiers I–III, updating a 2-line countdown hologram `2.2` blocks above each pad every second. Every forge and neutral spawn fires cancellable `BedwarsGeneratorSpawnEvent` first.

## 3. Item Shop and Quick Buy (`shop.rs`)

Right-clicking a base Item Shop NPC or running `/bw shop` opens a 54-slot chest GUI (`SHOP_WINDOW_ID = 1`). Row 0 (slots `0..=8`) holds category tabs (slots `0..=7` built-in; custom addon tabs append at slot `8+`), row 1 (`9..=17`) is a gray stained glass pane divider, and rows 2–5 (`18..=53`) show items in the active category.

### 3.1 Built-In Catalog

| Category (`slot`) | Item ID | Name | MC ID (:Meta) × Qty | Cost | Notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`quick_buy`** (`0`) | — | Quick Buy | 14 customizable slots | — | Slots `19..=25` and `28..=34` |
| **`blocks`** (`1`) | `wool` | Wool | `35:<team>` × 16 | 4 Iron | Dyed to team color |
| | `terracotta` | Hardened Clay | `159:<team>` × 16 | 12 Iron | Dyed to team color |
| | `blast_glass` | Blast-Proof Glass | `95:<team>` × 4 | 12 Iron | Resists Fireball and TNT |
| | `end_stone` | End Stone | `121` × 12 | 24 Iron | High-hardness defense block |
| | `ladder` | Ladder | `65` × 8 | 4 Iron | — |
| | `wooden_oak_planks` | Oak Wood Planks | `5` × 16 | 4 Gold | — |
| | `obsidian` | Obsidian | `49` × 4 | 4 Emerald | Blast-proof |
| **`melee`** (`2`) | `stone_sword` | Stone Sword | `272` × 1 | 10 Iron | Replaces starter wooden sword (`268`) |
| | `iron_sword` | Iron Sword | `267` × 1 | 7 Gold | Replaces starter wooden sword |
| | `diamond_sword` | Diamond Sword | `276` × 1 | 4 Emerald | Replaces starter wooden sword |
| | `kb_stick` | Knockback Stick | `280` × 1 | 5 Gold | Knockback I enchantment |
| **`armor`** (`3`) | `chainmail_armor` | Permanent Chainmail Armor | `305` × 1 | 40 Iron | Permanent leggings + boots |
| | `iron_armor` | Permanent Iron Armor | `309` × 1 | 12 Gold | Permanent; prevents buying lower tiers |
| | `diamond_armor` | Permanent Diamond Armor | `313` × 1 | 6 Emerald | Highest permanent tier |
| **`tools`** (`4`) | `shears` | Permanent Shears | `359` × 1 | 20 Iron | Kept on death |
| | `pickaxe_upgrade` | Tiered Pickaxe (1–4) | `270`→`257`→`285`→`278` | 10I / 10I / 3G / 6G | Drops 1 tier on normal death (min wood) |
| | `axe_upgrade` | Tiered Axe (1–4) | `271`→`258`→`286`→`279` | 10I / 10I / 3G / 6G | Drops 1 tier on normal death (min wood) |
| **`ranged`** (`5`) | `arrow` | Arrows | `262` × 6 | 2 Gold | — |
| | `bow` | Bow | `261` × 1 | 12 Gold | — |
| | `bow_power` | Bow (Power I) | `261` × 1 | 24 Gold | — |
| | `bow_punch` | Bow (Power I, Punch I) | `261` × 1 | 6 Emerald | — |
| **`potions`** (`6`) | `speed_potion` | Speed II (45s) | `373:8226` × 1 | 1 Emerald | — |
| | `jump_potion` | Jump Boost V (45s) | `373:8203` × 1 | 1 Emerald | — |
| | `invisibility_potion` | Invisibility (30s) | `373:8238` × 1 | 2 Emerald | Hides player model and armor |
| **`utility`** (`7`) | `golden_apple` | Golden Apple | `322` × 1 | 3 Gold | — |
| | `bedbug` | Bedbug | `332` × 1 | 30 Iron | Spawns allied Silverfish |
| | `dream_defender` | Dream Defender | `383:99` × 1 | 120 Iron | Spawns allied Iron Golem |
| | `fireball` | Fireball | `385` × 1 | 40 Iron | Launches explosive fireball |
| | `tnt` | TNT | `46` × 1 | 4 Gold | Auto-ignites on placement |
| | `ender_pearl` | Ender Pearl | `368` × 1 | 4 Emerald | — |
| | `water_bucket` | Water Bucket | `326` × 1 | 3 Gold | — |
| | `bridge_egg` | Bridge Egg | `344` × 1 | 1 Emerald | Lays a wool bridge along its path |
| | `magic_milk` | Magic Milk | `335` × 1 | 4 Gold | 30 s trap immunity |
| | `sponge` | Sponge | `19` × 4 | 3 Gold | Clears nearby water |
| | `popup_tower` | Compact Pop-Up Tower | `54` × 1 | 24 Iron | Builds a 5×5×4 defense tower |

### 3.2 Quick Buy Defaults and Editor

New players start with 14 preset quick-buy slots (`19..=25` and `28..=34`): wool, stone sword, chainmail armor, bow, Speed II potion, TNT, oak planks, shears, pickaxe, axe, golden apple, fireball, ender pearl, and bridge egg. Running `/bw quickbuy` in the lobby or during a match opens the quick-buy editor (`QUICK_BUY_EDITOR_WINDOW_ID = 3`) and saves changes directly to `BedwarsPlayerStats.quick_buy`.

## 4. Team Upgrades and FIFO Trap Queue (`upgrades.rs`)

Right-clicking a Team Upgrades NPC or running `/bw upgrades` opens a 54-slot GUI (`UPGRADES_WINDOW_ID = 2`). Every upgrade costs Diamonds and applies team-wide.

### 4.1 Permanent Upgrades (Slots `10..=15`)

| Slot | Upgrade ID | Name | Diamond Cost | Effect |
| :---: | :--- | :--- | :--- | :--- |
| `10` | `sharpness` | Sharpened Swords | `4` (max 1) | Adds Sharpness to team melee weapons |
| `11` | `reinforced_armor` | Reinforced Armor I–IV | `2 / 4 / 8 / 16` | Upgrades team armor Protection up to Lv. 4 |
| `12` | `maniac_miner` | Maniac Miner I–II | `2 / 4` | Grants long-duration Haste I or II (`effect 3`) to all teammates |
| `13` | `iron_forge` | Iron Forge I–IV | `2 / 4 / 8 / 12` | Speeds up base forge and adds Emerald spawns at Lv. 3+ |
| `14` | `heal_pool` | Heal Pool | `1` (max 1) | Grants Regeneration I every second within 10 blocks of base spawn |
| `15` | `dragon_buff` | Dragon Buff | `5` (max 1) | Spawns a second Ender Dragon during Sudden Death |

External addons can append custom upgrades and traps (starting at slot `32`) through [BEDWARS_API.md](./BEDWARS_API.md).

### 4.2 FIFO Trap Queue (Slots `28..=31`)

A team can hold up to 3 queued traps (`MAX_TRAPS_PER_TEAM = 3`), shown as lime dye (`351:10`) or gray glass panes (`160:7`) in slots `48`–`50`. Prices scale with queue depth: 1 Diamond for the first trap, 2 for the second, and 4 for the third.

| Slot | Upgrade ID | Trap | Trigger Effect |
| :---: | :--- | :--- | :--- |
| `28` | `trap_its_a_trap` | It's a Trap! | Applies 8 s Blindness (`15`) and Slowness (`2`) to the intruder |
| `29` | `trap_counter_offensive` | Counter-Offensive | Grants 10 s Speed I (`1`) and Jump Boost II (`8`) to nearby defenders |
| `30` | `trap_alarm` | Alarm Trap | Strips invisibility (`effect 14` + `set_invisible(false)`) and plays an Ender Dragon roar to defenders |
| `31` | `trap_miner_fatigue` | Miner Fatigue Trap | Applies 10 s Mining Fatigue I (`4`) to the intruder |

Each tick, the arena checks whether a living enemy stepped within 8 blocks of an active team's bed center. Unless the intruder has Magic Milk active or the team is on its 10-second (`200`-tick) trap cooldown, the oldest trap fires FIFO, dispatches `BedwarsTrapTriggerEvent`, and starts the cooldown.

## 5. Tactical Utility Items (`special_items.rs`)

Using or placing a tactical item fires cancellable `BedwarsSpecialItemUseEvent` before running its handler:

| Item | Trigger & MC ID | Behavior |
| :--- | :--- | :--- |
| **Fireball** | Right-click (`385`) | Projects `4.0` blocks along the player's look vector and explodes (radius `2.5`, base damage `4.0`), breaking only player-placed non-blast-proof blocks |
| **Auto-TNT** | Place (`46`) | Auto-primes and detonates after 3 s (`60` ticks) with radius `4.2` and base damage `6.0` |
| **Bridge Egg** | Right-click (`344`) | Travels for 12 ticks (initial speed `1.4`, gravity `-0.03/tick`), placing a 2-wide team wool bridge below its flight path |
| **Compact Pop-Up Tower** | Place (`54`) | Generates a `5×5×4` team-wool tower with a south doorway and interior ladders |
| **Bedbug** | Right-click (`332` / `383:60`) | Spawns an allied Silverfish (`60`) |
| **Dream Defender** | Right-click (`383:99`) | Spawns an allied Iron Golem (`99`) |
| **Invisibility Potion** | Right-click (`373:8238 / 8270 / 16430`) | 30 s invisibility with hidden armor; breaks immediately upon taking damage |
| **Magic Milk** | Right-click (`335`) | 30 s immunity against enemy base traps |
| **Sponge** | Place (`19`) | Clears water (`8` and `9`) in a `7×7×7` cube (`±3` blocks around the sponge) |
| **Golden Apple** | Right-click (`322`) | Heals `+4.0` HP and applies 5 s Regeneration II (`10`) + 2 min Absorption (`22`) |

Blast protection guards bedrock (`7`), water (`8`/`9`), beds (`26`), obsidian (`49`), and stained glass (`95`). Before explosions knock a player back, the engine calls `anticheat_exempt_ticks(pid, 30)` and `anticheat_register_knockback(pid, vx, vy, vz)` so fireball and TNT jumps do not trigger movement setbacks in [ANTICHEAT.md](./ANTICHEAT.md).

## 6. Map Protection, Combat Rules, and Fast Rollback

Original map blocks cannot be broken except for enemy beds; `ArenaBlockTracker` allows mining only blocks placed during the match. Building within 2 blocks of any team spawn or forge, or outside `bounds_min..bounds_max`, is blocked.

Breaking either half of an enemy bed removes both halves together, notifies the arena, sends a title and Ender Dragon sound to the victim team, awards coins/XP, and triggers `CosmeticHook::on_bed_break_effect`. Players cannot break their own bed.

In combat, damage outside `Playing`, friendly fire, and spectator damage are all cancelled. Falling below `arena.config.void_y` resolves as a void death, crediting whoever last hit the victim within `kill_credit_seconds` (10 s) and transferring the victim's iron, gold, diamonds, and emeralds (up to 64 per stack) to the killer. If the victim's bed is alive, they enter `Spectator` for `respawn_seconds` (5 s) and respawn keeping permanent armor and shears while losing one pickaxe/axe tier. Without a bed, the death counts as a Final Kill, resets `winstreak`, and ends the match once one team or fewer has online or reconnect-grace players left.

Five seconds after victory, the arena enters `Restarting`. Because `ArenaBlockTracker` stores only coordinates changed during the match (placed/broken blocks, bridge eggs, pop-up towers, destroyed beds) paired with their original `BlockState`, one `ServerHandle::set_blocks_batch` call restores the entire map in a few milliseconds without reloading `.mca` files from disk.

## 7. Scoreboard, Tablist, Chat, Localization, and Stats

All BedWars UI strings — shop menus, upgrades, traps, generator holograms, titles, broadcasts, `/bw` output, and auto-extracted English display names across all 139 arenas — switch automatically based on `ServerHandle::language()` (`language = "en"` or `"zh"`).

The sidebar scoreboard refreshes every second with the date, arena ID, next phase countdown, team bed/alive status (marking the viewer's team), match kills, final kills, beds broken, and footer (`test.rustmc.dev` and `by a05777`). External plugins can replace the sidebar completely via `ScoreboardProvider`.

On match start, the engine assigns colored team prefixes in the Tablist. Normal chat during `Playing` goes to team chat; `/bw shout <msg>` broadcasts to the entire arena.

`FileStatsStorage` saves per-UUID JSON stats. Coin and XP rewards live under `[rewards]` in `bedwars.toml` (defaults: kill `15 Coins / 25 XP`, final kill `30 Coins / 50 XP`, bed break `50 Coins / 75 XP`, win `100 Coins / 250 XP`, participation `25 XP`). Levels and 100-star prestige tiers are calculated automatically, and built-in placeholders expose `bw_level`, `bw_prestige`, `bw_wins`, `bw_kills`, `bw_final_kills`, `bw_beds`/`bw_beds_broken`, `bw_coins`, and `bw_winstreak`.

## 8. `/bw` (`/bedwars`) Command Reference

Subcommands and arena IDs support tab completion:

| Command | Permission | Description |
| :--- | :--- | :--- |
| `/bw join [mode\|arena]` | none | With no args, joins the fullest waiting arena. Accepts a mode (`solo`, `doubles`, `trios`, `quads`, `4v4`, `rush`) or any arena ID (case-insensitive, e.g. `speedway`, `rush_speedway`), falling back to `<prefix>_` matching if no exact ID matches. |
| `/bw leave` | none | Leave the current match or stop spectating, clear inventory, and return to `lobby_world`. |
| `/bw rejoin` | none | Rejoin an in-progress match within `reconnect_grace_seconds` and restore gear and match stats. |
| `/bw stats [player]` | none | Print your own or another player's stats (level, prestige, wins, kills, final kills, beds, FKDR, coins). |
| `/bw quickbuy` | none | Open the quick-buy layout editor (works in lobby or mid-match). |
| `/bw shop` | none | Open the 8-category item shop during a match. |
| `/bw upgrades` | none | Open the team upgrades and traps menu during a match. |
| `/bw shout <message>` | none | Send an arena-wide shout message during a match. |
| `/bw list [page\|mode]` | none | Paginate arenas 12 per page (e.g. `/bw list 2` or `/bw list rush 1`). |
| `/bw forcestart [arena]` | `a05777mc.bedwars.admin` | Ignore `min_players` and start immediately (needs at least 1 player). |
| `/bw forcestop [arena]` | `a05777mc.bedwars.admin` | End a match immediately and run block rollback. |
| `/bw admin reload` | `a05777mc.bedwars.admin` | Reload `bedwars.toml` and `arenas/*.toml` from disk. |
| `/bw admin enable <arena>` | `a05777mc.bedwars.admin` | Move an arena from `Disabled` back to `Waiting`. |
| `/bw admin disable <arena>` | `a05777mc.bedwars.admin` | Move a `Waiting` arena to `Disabled`. |
| `/bw admin setlobby [world]` | `a05777mc.bedwars.admin` | Change the BedWars return lobby world at runtime (defaults to caller's current world). |
