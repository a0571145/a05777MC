# Built-In Anticheat (`a05777mc-anticheat`)

**English** | [简体中文](zh-CN/ANTICHEAT.md)

`a05777mc-anticheat` ([crates/a05777mc-anticheat/src/lib.rs](../crates/a05777mc-anticheat/src/lib.rs)) is a basic anticheat wired directly into the server's packet decode and tick pipeline. Running in-process gives it direct read access to `WorldManager` chunks, player state, and packet timestamps without an external intercept plugin.

Be realistic about what it does: **this is a basic built-in anticheat, and it will not stop dedicated modern hacked clients.** It catches blatant cheats — vanilla flight, high speed, obvious reach/killaura, breaking beds through walls, malformed packets — while spending most of its complexity avoiding false setbacks during normal gameplay.

## 1. Known Limitations

If you wonder why it underperforms against serious cheats, the trade-offs are straightforward:

- **Threshold heuristics, not full client simulation.** Dedicated anticheats like Grim replay the exact Minecraft physics engine tick-by-tick against client inputs. `a05777mc-anticheat` instead checks simplified bounds (gravity curve, horizontal speed caps, token-bucket timing, raycasts), which leaves room for subtle bypasses.
- **Wide margins for lag and BedWars mechanics.** To avoid rubber-banding legitimate players across 1.8.9–26.4.1+ clients, high ping, fireball jumps, and TNT launches, the engine grants generous knockback grace windows, ping buffers, and skips strict timing/velocity checks above 250 ms RTT.
- **Weak against ghost clients.** Low-reach (3.1–3.2 blocks), subtle velocity reduction, legit-scaffold timing, and well-randomized autoclickers will generally slip past these checks.

## 2. How the Engine Works

### 2.1 Lag Compensation and Collision Modeling

Every position packet appends a timestamped player hitbox to a 1000 ms ring buffer. When checking melee attacks (`Reach` and `KillAura`), the engine looks back across a window sized from both players' RTT (`attacker_ping + victim_ping / 2 + 250 ms`, capped at `max(lag_compensation_ms, 600)`), interpolates the edge sample, adds Minecraft's `0.1`-block hitbox expansion, and tests both the attacker's current position and a 1-tick velocity projection.

Treating every non-air block as a full `1.0`-block cube triggers constant false flags on stairs, slabs, beds, and carpets. The engine models 1.8.9 partial-block top heights individually — carpets, lily pads, snow layers, repeaters, trapdoors, slabs, beds, chests, enchanting tables, farmland, fences, walls, fence gates, and stairs — and uses slightly narrowed horizontal footprints for ground and ceiling probes so brushing a side wall does not register as standing on or bonking a block.

### 2.2 Cross-Version Handling and Potion Grace

Because clients from 1.8.9 through 26.4.1+ share the same server, the engine accounts for version-specific movement quirks: duplicate same-position `PosRot` packets sent on `1.17+` interactions, `1.12+` bed bouncing, `1.13+` swimming height, `1.14+` sneak height, `1.21.11+` `dig_status::STAB`, and `26.3+` coordinate-bearing teleport confirmations.

Potion transitions use RTT-aware grace tails: positive effects (Speed, Haste, Jump Boost, Levitation, Slow Falling) linger briefly after expiring, while negative effects (Slowness, Mining Fatigue) wait `ping + 100 ms` before tightening limits. `FastBreak` snapshots Mining Fatigue at dig start so walking into a BedWars trap mid-break does not retroactively flag the player.

Jitter-sensitive checks (`Timer`, `Velocity`, and `AutoClicker` variance) automatically skip strict enforcement when a player's RTT exceeds `max_ping_for_strict_checks_ms` (default 250 ms).

### 2.3 VL Decay and Escalation

Each player has an independent violation level (VL) per check. Every `vl_decay_interval_secs` (default 30 s), the tick loop subtracts `vl_decay_amount` (default 1.0) from active VL counters.

When a check triggers, the response depends on where VL lands relative to that check's `setback_vl`, `max_vl`, and `punish_action` in `server.toml`:

| VL Range | Action |
| :--- | :--- |
| `vl < setback_vl` | Sends a staff alert only; does not interrupt the player. |
| `setback_vl <= vl < max_vl` | Teleports the player back to their last safe ground on movement checks (when configured for `"setback"`, `"kick"`, or `"ban"`), or cancels the attack, dig, or placement on non-movement checks. |
| `vl >= max_vl` | Runs the configured `punish_action`: `"ban"`, `"kick"` (when `auto_kick_enabled = true`), or continues applying `"setback"`, `"cancel"`, or `"alert"`. |

## 3. All 14 Checks (`CheckType`)

Default `setback_vl`, `max_vl`, and `punish_action` values for every check are listed in [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-anticheatconfig).

| # | Check (`config_key`) | Category | What It Checks |
| :---: | :--- | :--- | :--- |
| 1 | `Fly` (`fly`) | Movement | Compares airborne vertical velocity against vanilla gravity (`(prev_vy - 0.08) * 0.98`), accounting for ceiling clips and `1.17+` apex merging. Exempts creative/spectator/allowed flight, ladders, fluids, cobwebs, slime, bed bounces, Levitation/Slow Falling, and knockback windows. |
| 2 | `Speed` (`speed`) | Movement | Compares horizontal movement against vanilla ground sprint, landing air-friction carryover, water drag, cobwebs, ice momentum, head-hitter parkour, sneaking, and knockback grace. |
| 3 | `NoFall` (`nofall`) | Movement | Flags claiming `on_ground = true` for 2 consecutive falling ticks mid-air, or claiming `on_ground = false` while moving flat on solid ground. Exempts bounce blocks, Levitation/Slow Falling, and cancelled-placement grace. |
| 4 | `Phase` (`phase`) | Movement | Detects a shrunk player hitbox intersecting a newly entered full solid cube. For moves over `0.6` blocks, checks split-axis collision-free paths around corners while blocking wall clips. Exempts Spectator mode only. |
| 5 | `Timer` (`timer`) | Timing | Runs a `46.5 ms` token bucket (triggers at `200 ms` balance) with up to `1200 ms` of short-lived stall credit after gaps `>= 150 ms` to absorb GC freezes and TCP bursts while catching sustained game-speed hacks. |
| 6 | `Step` (`step`) | Movement | Flags single-tick or split-packet upward steps above `0.625 + jump_amplifier * 0.15` when no real stair, slab, or bed surface supports the intermediate height. Exempts ladders, fluids, cobwebs, bounces, Levitation, and knockback. |
| 7 | `Velocity` (`velocity`) | Knockback | Checks vertical (`>= 40%`) and horizontal compliance against pending knockback, accounting for ceiling/wall blocks, counter-strafing, and `1.8.9`'s `0.6x` sprint hit slowdown. Skipped above the high-ping threshold. |
| 8 | `Reach` (`reach`) | Combat | Measures attacker eye-to-hitbox distance against the lag-compensated AABB history (`+0.1` expansion), supporting both players and non-player mobs like iron golems. Caps at `3.15 + ping_buffer` in survival/adventure and `5.2` in creative. |
| 9 | `KillAura` (`killaura`) | Combat | Combines four sub-checks: hitting multiple targets within one client tick, ray-to-AABB angle over `75°`, snap rotations across ticks, and 3D DDA wall-hit checks across multiple height bands. |
| 10 | `AutoClicker` (`autoclicker`) | Combat | Tracks the last 45 clicks, caps estimated client CPS at 20 during active movement (ignoring TCP coalescing), and flags sustained zero-variance or non-`50 ms` periodic macros while allowing butterfly clicking. |
| 11 | `Scaffold` (`scaffold`) | Building | Rejects placing blocks in mid-air with no attachable neighbor, placements farther than `5.8` blocks from the clicked face, and invalid face angles (exempting in-place grass/snow replacement). |
| 12 | `FastBreak` (`fastbreak`) | Digging | Flags breaking 3+ non-instant blocks in one client tick (Nuker) and breaks faster than the 1.8.9 tool-speed formula (covering gold tools, shears, Efficiency, Haste, and `START`-snapshotted Mining Fatigue). |
| 13 | `BedFucker` (`bedfucker`) | BedWars | Casts 3D DDA rays to 27 sample points on a bed's hitbox from current, previous, and strafed eye positions. If `START` had clear line of sight, allows `FINISH` within `1500 ms` and `6.5` blocks so defenders placing wool mid-break do not cause false flags; blocks `FINISH` without `START` or breaking through solid walls. |
| 14 | `BadPackets` (`badpackets`) | Protocol | Rejects `NaN`/`Inf` or out-of-bounds coordinates (`±30,000,000`), `yaw` outside `±10,000,000`, `pitch` outside `±90.001°`, unauthorized flight packets, self-attacks, invalid dig status/face (allowing `dig_status::STAB = 7` on `1.21.11+`), invalid placement faces, and hotbar slots outside `0..=8`. |

## 4. Configuration, Permissions, and `/ac`

### 4.1 `server.toml` Example

```toml
[anticheat]
enabled = true
alert_permission = "a05777mc.anticheat.alerts"
bypass_permission = "a05777mc.anticheat.bypass"
vl_decay_interval_secs = 30
vl_decay_amount = 1.0
lag_compensation_ms = 500
max_ping_for_strict_checks_ms = 250
auto_kick_enabled = true

[anticheat.checks.bedfucker]
enabled = true
max_vl = 6.0
setback_vl = 1.0
punish_action = "kick"
```

Every check accepts `enabled`, `max_vl`, `setback_vl`, and `punish_action` (`"alert"`, `"cancel"`, `"setback"`, `"kick"`, or `"ban"`) under `[anticheat.checks.<config_key>]`.

### 4.2 Permission Nodes

- `a05777mc.anticheat.alerts` — receive live staff alerts; can be muted per player via `/ac alerts` or `AnticheatEngine::toggle_alerts`.
- `a05777mc.anticheat.bypass` — skip strict anticheat checks.
- `a05777mc.anticheat.admin` — run `/ac` management subcommands.

### 4.3 Admin Command `/ac` (Alias `/anticheat`)

Handled by [crates/a05777mc-server/src/anticheat_bridge.rs](../crates/a05777mc-server/src/anticheat_bridge.rs). Staff alerts and `/ac` output follow the server language (`ServerConfig.language`): `CheckType::localized_name(lang)` and `CheckViolation::format_staff_alert_localized(lang)` emit `[AntiCheat]` English alerts when `language = "en"` and `[反作弊]` Chinese alerts when `language = "zh"`.

- `/ac status` — show master toggle, enabled check count, lag compensation window, high-ping cutoff, and auto-kick state.
- `/ac alerts` — mute or unmute live staff alerts for yourself (console always logs them).
- `/ac violations <player>` (alias `vl`) — print a player's current VL per check.
- `/ac exempt <player> [on|off]` — toggle temporary anticheat exemption (omitting the third argument enables exemption).
- `/ac reset <player>` — zero out a player's VL and internal check buffers.
- `/ac toggle <check>` — enable or disable a single check by `config_key` at runtime.
- `/ac reload` — reload and validate `[anticheat]` from the startup config path (`server.toml` or `--config`) without touching other settings; falls back to the initial config if the file was removed.

## 5. Plugin Exemptions and Event Hooks

Minigames frequently apply movement bursts — fireball jumps, TNT launches, world transfers — that look like cheats unless the anticheat knows they were server-initiated. Plugins communicate with the engine through `ServerHandle` and `EventBus`.

### 5.1 Registering Knockback and Temporary Grace

```rust
// Register expected knockback and grant 20 ticks (1s) of grace before launching a player
ctx.server.anticheat_register_knockback(player_uuid, vx, vy, vz);
ctx.server.anticheat_exempt_ticks(player_uuid, 20);
```

### 5.2 Intercepting Violations and Punishments

Two cancellable events let external plugins filter flags or plug in custom ban handling:

- `AnticheatViolationEvent` (`uuid`, `username`, `check_name`, `vl`, `max_vl`, `detail`, `cancelled`) — fires before recording VL or alerting staff. Calling `ev.set_cancelled(true)` drops the flag and reverts any pending setback.
- `AnticheatPunishEvent` (`uuid`, `username`, `check_name`, `vl`, `action`, `cancelled`) — fires right before an automatic kick or ban.

```rust
use a05777mc_plugin::{AnticheatPunishEvent, EventPriority};

ctx.register_listener::<AnticheatPunishEvent, _>(EventPriority::Normal, |ev| {
    tracing::warn!(
        player = %ev.username,
        check = %ev.check_name,
        vl = ev.vl,
        action = %ev.action,
        "Auditing anticheat punishment"
    );
});
```
