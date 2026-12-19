# Built-In Anticheat (`a05777mc-anticheat` v2)

**English** | [简体中文](zh-CN/ANTICHEAT.md)

`a05777mc-anticheat` ([crates/a05777mc-anticheat/src/lib.rs](../crates/a05777mc-anticheat/src/lib.rs)) is a rewritten, **v2 simulation-based in-process anticheat engine** wired directly into the server's packet decode and 20 TPS tick pipeline. Running in-process gives it zero-IPC access to `WorldManager` chunks, player state, outbound packet timelines, and BedWars plugin events without an external protocol proxy.

Built as a clean-room `AGPL-3.0-only` Rust implementation inspired by GrimAC (`GPL-3.0-or-later`) and NoCheatPlus design principles, the v2 engine replaces threshold heuristics with **1:1 vanilla 3D movement prediction**, **zero-allocation 3D multi-box collision & occlusion**, **cross-version transaction ping-pong lag compensation**, **raycast Reach/Hitbox & mouse-GCD aim analysis**, and **exact tick-based world/protocol verification** across Minecraft `1.8.9–26.4.1+` (protocols `47..=779+`).

## 1. Core Architecture

### 1.1 1:1 Vanilla 3D Movement Prediction Engine (`prediction.rs` & `aabb.rs`)

Instead of checking loose gravity or speed bounds, [prediction.rs](../crates/a05777mc-anticheat/src/prediction.rs) replays vanilla Minecraft client physics every movement tick by searching the legal client input space (`forward, strafe ∈ {-1, 0, +1}`, sprint, sneak with edge-clamp, jump, item-use `0.2x` slowdown, melee hit `0.6x` slowdown, and `< 0.03` position-skip radial uncertainty) coupled with exact swept 3D entity collision (`resolve_entity_collision_versioned` in [aabb.rs](../crates/a05777mc-anticheat/src/aabb.rs)):

- **Full medium & block-surface coverage (`47..=779+`):** Flat ground and airborne drag (`(vy - 0.08) * 0.98F`), water (shoreline exit and `1.13+` sprint-swim), lava, cobwebs, ladders/vines (including `1.9+` open trapdoors above ladders and `1.14+` jump-climb), soul sand, ice/packed ice slipperiness, slime bounce, `1.12+` bed bounce, Levitation, Slow Falling, and both replacing (`EntityVelocity`) and additive BedWars explosion (`Explosion 0x27` fireball/TNT) impulses.
- **High-precision movement & knockback detection:** Catches Fly, Glide, Jesus, WaterFly, LadderFastClimb, WebFly, subtle Speed (`+10%`), OmniSprint, 180° AirStrafe, NoSlow, KeepSprint, Step, exact GroundSpoof/NoFall (including slabs, stairs, and block edges), and strict prediction-based Velocity/AntiKB (catching down to 15–20% knockback reduction and fake jump-reset while respecting legitimate jump-reset, wall/ceiling clamping, and `0.6x` sprint hit slowdown).

### 1.2 Zero-Allocation 3D Multi-Box Block Collision & Occlusion (`collision.rs`)

Treating non-air blocks as unit cubes causes both false flags on partial blocks and bypasses through narrow gaps. [collision.rs](../crates/a05777mc-anticheat/src/collision.rs) models protocol-aware 3D multi-box shapes completely on the stack:

- **Single-`sample_box` stack cache:** Each movement tick populates a stack-allocated `LocalWorldCache` (`6 × 6 × 6 = 216` `BlockState` cells) in **1** `BlockLookup::sample_box` call with **0** fallback `get_block` lookups, resolving swept collisions into a fixed stack `BoxList` (`96` AABBs, zero heap allocation on the hot physics loop).
- **Exact multi-box geometry:** Models full cubes, slabs, stairs (2-box), fences and cobblestone walls (connected neighbor arms and `1.5`-tall posts), doors, trapdoors, fence gates, glass panes, iron bars, chests, beds, carpets, snow layers, cauldrons (5-box), hoppers (5-box), pistons, and more.
- **3D Phase & raycast occlusion:** Drives both 3D multi-box Phase / Tunneling detection (`check_phase_3d`, including partial blocks with non-minimum-axis escape and 1-RTT recent-place grace) and exact 3D multi-box DDA ray occlusion (`segment_blocked_by_3d_boxes`) for KillAura Wall and BedFucker.

### 1.3 Cross-Version Transaction Ping-Pong Lag Compensation (`transaction.rs`, `a05777mc-protocol`, `connection.rs`)

Client-reported KeepAlive latency can be trivially delayed to inflate combat rewind or dodge velocity checks. [transaction.rs](../crates/a05777mc-anticheat/src/transaction.rs), paired with `PlayClientbound::TransactionPing` / `PlayServerbound::TransactionPong` in [a05777mc-protocol](../crates/a05777mc-protocol/src/multiversion/translator.rs) and [connection.rs](../crates/a05777mc-server/src/network/connection.rs), anchors server-to-client state transitions directly on the ordered TCP stream:

- **Transparent cross-version wire mapping:** Emits `ConfirmTransaction(window_id = 0, action_number < 0, accepted = false)` using strictly negative IDs (`-1..-32000`, avoiding collision with positive inventory clicks) on `1.8.9–1.16.5` (`< 755`), and Play `CommonPing` / `CommonPong` on `1.17–26.4.1+` (`>= 755`).
- **State bracketing & unspoofable RTT:** Brackets outbound velocity, explosions, potion updates, abilities, gamemode switches, teleports, and periodic ping markers inside a bounded per-player FIFO queue (`MAX_PENDING_TX = 256`). Receiving pong `#N` proves the client processed every state update sent prior to `#N` and yields an EWMA-smoothed Transaction RTT (capped at `600 ms` for lag compensation).
- **Protocol tamper detection:** Flags `TransactionSpoof` (`UnknownOrDuplicateId` and `OutOfOrder` pongs impossible on unmodified TCP clients) and `PingSpoof` (KeepAlive ping diverging persistently above real Transaction RTT).

### 1.4 Combat & Aim Analysis (`checks_combat.rs`)

[checks_combat.rs](../crates/a05777mc-anticheat/src/checks_combat.rs) combines transaction-bounded lag compensation with geometric raycasting, mouse-quantization math, and click-stream entropy:

- **Transaction-RTT Raycast Reach & Hitbox:** Computes a tight rewind window `(attacker_rtt + victim_rtt / 2 + 150).min(lag_compensation_ms)` over the 1000 ms position ring buffer with a single bounded `prev_before` sample for stationary victims and sub-step interpolation. Enforces a `3.05`-block survival closest-point `Reach` cap when transaction sync is active (`5.25` creative; `+0.10` / `+0.13` vanilla hitbox expansion; immediate first-hit cancel on blatant reach) plus exact eye-ray-to-AABB `Hitbox` expansion detection with 1-tick post-look refund.
- **Mouse-Sensitivity GCD & Constant Aimbot:** Runs Euclidean floating-point GCD analysis on combat pitch deltas against vanilla mouse quantization (`f³ × 1.2`, flagging sub-quantum synthetic rotations below `0.005` while absorbing `f32` error) alongside constant-linear aimbot detection.
- **KillAura Suite:** Combines a tightened `65°` 3D FOV envelope, cross-tick snap rotation detection, ping-spoof-immune client-tick `MultiAura`, exact 3D multi-box DDA wall occlusion (closed doors, slabs, stairs, chests, glass, walls), and `NoSwing` verification.
- **3-Layer Client-Tick & Entropy AutoClicker:** Enforces client-tick (`> 22`) and wall-clock (`> 26`) CPS caps, sub-millisecond zero-variance bot detection (`std_dev < 1.5 ms`), and Shannon-entropy constant-tick bot detection (`entropy < 0.15 bits` or `>= 95%` identical gaps across `>= 28` contiguous clicks) — catching constant-tick 10/20 CPS bots and `50 ms`-multiple macros while keeping legitimate 16–20 CPS human butterfly clicking false-positive-free.

### 1.5 World & Protocol Integrity (`checks_world.rs` & `checks_protocol.rs`)

- **Scaffold (`checks_world.rs`):** Validates cursor hit-vector bounds and face planes, direct reference-block `AirPlace` (with 1-RTT break/cancelled-place grace), `5.25` survival / `6.5` creative face-AABB reach, and combined `Aabb::ray_hit_face` + look-angle + face-side alignment with `150 ms` flick grace and 1-tick post-look refund for Ninja/Telly/Breezily bridging.
- **Exact Tick-Based FastBreak & Nuker (`checks_world.rs`):** Enforces vanilla `expected_break_ticks` including the `0.2x` airborne and `0.2x` underwater penalties, tool tiers, shears, Efficiency, Haste, and `START`-snapshotted Mining Fatigue (preventing mid-dig BedWars trap false flags). Compares both client-tick and wall-clock elapsed time, blocks `No-START` breaks and same-tick/`50 ms` `Nuker` bursts, and performs zero `get_block` calls on `dig_status::CANCEL`.
- **3D-Occlusion & Facing BedFucker (`checks_world.rs`):** Casts 3D multi-box occlusion rays across 47 bed hitbox sample points (failing closed if all candidate eye positions lie inside solid 3D boxes), checks facing alignment (`dot > -0.15`) for exposed beds, and validates `START -> FINISH` continuity so defenders placing wool over peepholes mid-break do not trigger false flags while walking `> 1.5` blocks behind an existing wall is rejected.
- **Exact `50.0 ms` Timer & Blink (`checks_protocol.rs`):** Replaces loose token buckets with an exact `50.0 ms` vanilla tick balance bucket (`[-350, +500] ms`, triggers at `+220 ms`, drains `140 ms`) and bounded GC-freeze pause credit (max `2500 ms`, `2500 ms` TTL), closing the `46.5 ms` (`1.075x`) permanent Timer bypass and multi-second Blink banking. Includes a `1.17+` right-click duplicate `PosRot` filter and Blink burst detection (`>= 25` unpaused packets in `100 ms` or `> 2500 ms` excess burst).
- **Protocol BadPackets (`checks_protocol.rs`):** Validates `NaN`/`Inf`/world-border coordinates, `yaw`/`pitch` (`±90.001°`), hotbar slot bounds & `DuplicateSlot`, unauthorized Survival flight-ability spoofing, self-attack, version-aware dig status/face (supporting `1.21.11+` `dig_status::STAB = 7`), block-place face & cursor vectors, `ClickWindow` bounds & `InventoryMove`, `1.8.9–1.20.4` `PostPacket` ordering, `NoSlow-SprintUse`, and `TransactionSpoof` / `PingSpoof`.

## 2. Cross-Version Quirks, Self-Healing Setbacks & VL Escalation

Because clients from `1.8.9` through `26.4.1+` share the same BedWars arenas, the engine accounts for version-specific client semantics: `1.8.9` (`0.005`) vs. `1.9+` (`0.003`) velocity zero-clamp, `1.11+` sneak edge-clamp, `1.12+` bed bounce, `1.13+` water sprint-swim & swimming pose height, `1.14+` `1.5`-block crouch height & jump-climb ladders, `1.17+` right-click duplicate `PosRot` packets, `1.20.5+` packet-order changes (`PostPacket` exempt), `1.21.11+` `dig_status::STAB`, and `26.3+` coordinate-bearing teleport confirmations.

Potion transitions apply RTT-aware grace tails (positive effects linger briefly after expiry; negative effects wait for client receipt before tightening limits). When a movement setback triggers on `Fly`, `NoFall`, `Phase`, or `Step`, [anticheat_bridge.rs](../crates/a05777mc-server/src/anticheat_bridge.rs) resynchronizes the surrounding `3 × 3 × 3` block neighborhood to self-heal ghost-block desyncs and avoids resetting accumulated fall distance unless setting back onto server-verified solid ground.

Each player maintains an independent violation level (VL) per check. Every `vl_decay_interval_secs` (default `30 s`), the tick loop subtracts `vl_decay_amount` (default `1.0`) from active VL counters:

| VL Range | Action |
| :--- | :--- |
| `vl < setback_vl` | Sends a staff alert only; does not interrupt the player. |
| `setback_vl <= vl < max_vl` | Teleports the player back to their last safe ground on movement checks (when configured for `"setback"`, `"kick"`, or `"ban"`), or cancels the attack, dig, or placement on non-movement checks. |
| `vl >= max_vl` | Runs the configured `punish_action`: `"ban"`, `"kick"` (when `auto_kick_enabled = true`), or continues applying `"setback"`, `"cancel"`, or `"alert"`. |

Player-facing kick/ban disconnect messages and persisted anticheat ban reasons deliberately show only a generic reason (`Suspected cheating` / `疑似作弊`) without leaking the specific check name, VL, or diagnostic detail, while server console logs and staff `/ac alerts` continue to report full diagnostics.

## 3. Scope & Intentional Boundaries

`a05777mc-anticheat` v2 is engineered specifically for **1.8.9 BedWars & multi-version (`1.8.9–26.4.1+`) competitive minigames**:

- **Out-of-scope vanilla survival mechanics:** Non-1.8.9 survival movement systems — including Elytra gliding/firework rockets, Riptide tridents, Wind Charges, boat/horse/minecart vehicle physics, and full survival mob AI — are intentionally outside the simulation scope of BedWars arenas.
- **High-latency fallback behavior:** When a client has not established active transaction sync or exceeds `max_ping_for_strict_checks_ms` (default `250 ms`), jitter-sensitive legacy fallbacks relax slightly to protect legitimate high-ping players, while transaction-backed checks (`Reach`, `MultiAura`, `AutoClicker` Shannon entropy, `Timer`, `TransactionSpoof`, `PingSpoof`) remain immune to KeepAlive ping spoofing.
- **Realistic security posture:** No server-side anticheat is universally unbypassable against arbitrary custom clients; combine `a05777mc-anticheat` with staff alert moderation and `AnticheatViolationEvent` / `AnticheatPunishEvent` auditing on high-stakes public servers.

## 4. All 14 Checks (`CheckType`)

Default `setback_vl`, `max_vl`, and `punish_action` values for every check are listed in [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-anticheatconfig).

| # | Check (`config_key`) | Category | What It Checks |
| :---: | :--- | :--- | :--- |
| 1 | `Fly` (`fly`) | Movement | 1:1 3D vertical movement prediction against exact vanilla gravity, water/lava/cobweb/ladder/vine/slime/bed-bounce/Levitation/Slow-Falling physics, and additive explosion impulses. Catches Fly, Glide, Jesus, WaterFly, LadderFastClimb, and WebFly. |
| 2 | `Speed` (`speed`) | Movement | 1:1 brute-force input-space horizontal prediction (`forward/strafe`, sprint, sneak, item-use, hit-slowdown, ice/soul-sand slipperiness, `< 0.03` uncertainty) plus `NoSlow-SprintUse` protocol enforcement. Catches subtle Speed (`+10%`), OmniSprint, 180° AirStrafe, NoSlow, and KeepSprint. |
| 3 | `NoFall` (`nofall`) | Movement | Exact 3D multi-box `GroundSpoof` verification comparing client `on_ground` claims against swept collision support across full blocks, slabs, stairs, edges, bounce blocks, and recent-place RTT grace. |
| 4 | `Phase` (`phase`) | Movement | Zero-allocation 3D multi-box penetration and swept-tunneling check (`check_phase_3d`) covering full cubes and partial blocks (doors, trapdoors, fences, walls, panes, bars, chests, stairs, slabs, beds, cauldrons, hoppers) with non-minimum-axis escape and 1-RTT recent-place grace. |
| 5 | `Timer` (`timer`) | Timing | Exact `50.0 ms` bounded balance bucket (`[-350, +500] ms`, triggers at `+220 ms`) with bounded GC-freeze pause credit, `1.17+` right-click duplicate `PosRot` filtering, and Blink flood/excess-burst detection (`>= 25` unpaused packets in `100 ms` or `> 2500 ms` burst). |
| 6 | `Step` (`step`) | Movement | Verifies single-tick and multi-tick upward displacements through exact `step_height = 0.6` swept 3D multi-box collision against real stairs, slabs, beds, jump boost, ladders, liquids, bounces, and knockback. |
| 7 | `Velocity` (`velocity`) | Knockback | Transaction-bracketed prediction verification of both `EntityVelocity` and additive BedWars explosions (`Explosion 0x27`). Catches 0% AntiKB, subtle 15–20% knockback reduction, and fake jump-reset while respecting real jump-reset, wall/ceiling clamping, and `0.6x` hit slowdown. |
| 8 | `Reach` (`reach`) | Combat | Transaction-RTT bounded lag-compensated closest-point distance (`3.05` survival with active tx sync, `5.25` creative, `+0.10`/`+0.13` expansion, instant cancel on blatant reach) plus exact eye-ray-to-AABB `Hitbox` expansion detection with 1-tick post-look refund. |
| 9 | `KillAura` (`killaura`) | Combat | Combines vanilla mouse-sensitivity GCD (`f³ × 1.2`) & constant-linear aimbot analysis, tightened `65°` 3D FOV envelope, snap rotations, ping-spoof-immune client-tick `MultiAura`, 3D multi-box DDA wall occlusion, and `NoSwing`. |
| 10 | `AutoClicker` (`autoclicker`) | Combat | 3-layer click analyzer: client-tick (`> 22`) & wall (`> 26`) CPS caps, sub-millisecond zero-variance bot check (`std_dev < 1.5 ms`), and Shannon-entropy constant-tick bot detector (`>= 28` clicks, immune to ping spoofing and `50 ms` quantization bypasses; 0 FP on human butterfly clicking). |
| 11 | `Scaffold` (`scaffold`) | Building | Validates cursor hit-vector bounds & face planes, direct reference-block `AirPlace`, `5.25` survival / `6.5` creative face-AABB reach, and `Aabb::ray_hit_face` + look-angle + face-side alignment with `150 ms` flick grace and 1-tick post-look refund. |
| 12 | `FastBreak` (`fastbreak`) | Digging | Exact vanilla tick-based `expected_break_ticks` (enforcing `0.2x` airborne and `0.2x` underwater penalties, tools, shears, Efficiency, Haste, `START`-snapshotted Mining Fatigue), dual client-tick/wall-clock timing, `No-START` check, and `Nuker` burst detection. |
| 13 | `BedFucker` (`bedfucker`) | BedWars | Exact 3D multi-box ray occlusion across 47 bed hitbox sample points (failing closed inside solid boxes), exposed-bed facing validation (`dot > -0.15`), and `START -> FINISH` continuity blocking `> 1.5`-block walk-behind-wall bypasses while tolerating mid-break wool over peepholes. |
| 14 | `BadPackets` (`badpackets`) | Protocol | Rejects `NaN`/`Inf`/OOB coordinates, invalid `yaw`/`pitch` (`±90.001°`), invalid/duplicate hotbar slots, unauthorized Survival flight, self-attack, invalid dig status/face (allowing `1.21.11+` `dig_status::STAB = 7`), invalid place face/cursor, `ClickWindow` bounds & `InventoryMove`, `1.8.9–1.20.4` `PostPacket`, `TransactionSpoof`, and `PingSpoof`. |

## 5. Configuration, Permissions, and `/ac`

### 5.1 `server.toml` Example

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

### 5.2 Permission Nodes

- `a05777mc.anticheat.alerts` — receive live staff alerts; can be muted per player via `/ac alerts` or `AnticheatEngine::toggle_alerts`.
- `a05777mc.anticheat.bypass` — skip strict anticheat checks.
- `a05777mc.anticheat.admin` — run `/ac` management subcommands.

### 5.3 Admin Command `/ac` (Alias `/anticheat`)

Handled by [crates/a05777mc-server/src/anticheat_bridge.rs](../crates/a05777mc-server/src/anticheat_bridge.rs). Staff alerts and `/ac` output follow the server language (`ServerConfig.language`): `CheckType::localized_name(lang)` and `CheckViolation::format_staff_alert_localized(lang)` emit `[AntiCheat]` English alerts when `language = "en"` and `[反作弊]` Chinese alerts when `language = "zh"`.

- `/ac status` — show master toggle, enabled check count, lag compensation window, high-ping cutoff, and auto-kick state.
- `/ac alerts` — mute or unmute live staff alerts for yourself (console always logs them).
- `/ac violations <player>` (alias `vl`) — print a player's current VL per check.
- `/ac exempt <player> [on|off]` — toggle temporary anticheat exemption (omitting the third argument enables exemption).
- `/ac reset <player>` — zero out a player's VL and internal check buffers.
- `/ac toggle <check>` — enable or disable a single check by `config_key` at runtime.
- `/ac reload` — reload and validate `[anticheat]` from the startup config path (`server.toml` or `--config`) without touching other settings; falls back to the initial config if the file was removed.

## 6. Plugin Exemptions and Event Hooks

Minigames frequently apply movement bursts — fireball jumps, TNT launches, world transfers — that look like cheats unless the anticheat knows they were server-initiated. Plugins communicate with the engine through `ServerHandle` and `EventBus`.

### 6.1 Registering Knockback and Temporary Grace

```rust
// Register expected knockback and grant 20 ticks (1s) of grace before launching a player
ctx.server.anticheat_register_knockback(player_uuid, vx, vy, vz);
ctx.server.anticheat_exempt_ticks(player_uuid, 20);
```

### 6.2 Intercepting Violations and Punishments

Two cancellable events let external plugins filter flags or plug in custom ban handling:

- `AnticheatViolationEvent` (`uuid`, `username`, `check_name`, `vl`, `max_vl`, `detail`, `cancelled`) — fires before recording VL or alerting staff. Calling `ev.set_cancelled(true)` refunds the added VL, drops the flag, and reverts any pending setback.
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

## 7. License Compliance Notice

`a05777mc-anticheat` is a **100% clean-room Rust implementation** licensed under **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)** (see [LICENSE](../LICENSE)). Its architecture is inspired by publicly observable vanilla Minecraft client physics and GPLv3-compatible open-source anticheat design principles — including [GrimAC](https://github.com/GrimAnticheat/Grim) (`GPL-3.0-or-later`, compatible with `AGPL-3.0` under GPLv3 §13) and NoCheatPlus. Zero proprietary, closed-source, or license-incompatible code was copied or translated.
