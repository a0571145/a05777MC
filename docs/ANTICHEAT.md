# Built-In Anticheat (`a05777mc-anticheat` v2)

**English** | [简体中文](zh-CN/ANTICHEAT.md)

`a05777mc-anticheat` ([crates/a05777mc-anticheat/src/lib.rs](../crates/a05777mc-anticheat/src/lib.rs)) is a **simulation-based in-process anticheat engine** wired directly into the server's packet decode and 20 TPS tick pipeline. Running in-process provides zero-IPC access to `WorldManager` chunks, player state, outbound packet timelines, and BedWars plugin events without an external protocol proxy.

Built as a clean-room `AGPL-3.0-only` Rust implementation inspired by GrimAC (`GPL-3.0-or-later`) and NoCheatPlus design principles, the engine combines **1:1 vanilla 3D movement prediction** (with dual-branch trig LUTs), **zero-allocation 3D multi-box collision & raycast occlusion**, **20Hz combat-scoped transaction-tracked entity history & FairReach**, **multi-layer Aim / local ML classification & statistical AutoClicker analysis**, and **exact tick-based world/protocol verification** across Minecraft `1.8.9–26.4.1+` (protocols `47..=779+`).

## 1. Core Architecture

### 1.1 1:1 Vanilla 3D Movement Prediction Engine (`prediction.rs` & `aabb.rs`)

Instead of checking loose gravity or speed bounds, [prediction.rs](../crates/a05777mc-anticheat/src/prediction.rs) replays vanilla Minecraft client physics every movement tick by searching the legal client input space (`forward, strafe ∈ {-1, 0, +1}`, sprint, sneak with edge-clamp, jump, item-use `0.2x` slowdown, melee hit `0.6x` slowdown, and `< 0.03` position-skip radial uncertainty) coupled with exact swept 3D entity collision (`resolve_entity_collision_versioned` in [aabb.rs](../crates/a05777mc-anticheat/src/aabb.rs)):

- **Dual-branch trig LUT precision:** Evaluates both the **Vanilla 65536 LUT** (`MathHelper`) and the **OptiFine FastMath 4096 LUT** per tick, tightening residual tolerances to `BASE_RESIDUAL_TOL = 0.003`, `KB_RESIDUAL_TOL = 0.005`, and `PRED_OFFSET_TRIGGER = 0.06` without false flags on FastMath clients.
- **Full medium & block-surface coverage (`47..=779+`):** Flat ground and airborne drag (`(vy - 0.08) * 0.98F`), water (shoreline exit and `1.13+` sprint-swim), lava, cobwebs, ladders/vines (including `1.9+` open trapdoors above ladders and `1.14+` jump-climb), soul sand, ice/packed ice slipperiness, slime bounce, `1.12+` bed bounce, Levitation, Slow Falling, and both replacing (`EntityVelocity`) and additive BedWars explosion (`Explosion 0x27` fireball/TNT) impulses.
- **Movement, Velocity & KeepSprint enforcement:**
  - **Movement:** Catches Fly, Glide, Jesus, WaterFly, LadderFastClimb, WebFly, micro-Speed/Strafe, OmniSprint, 180° AirStrafe, NoSlow, Step, and exact GroundSpoof/NoFall (including slabs, stairs, and block edges).
  - **Velocity:** Runs transaction-bracketed prediction with an active `velocity_pred_buffer` that catches subtle micro-AntiKB (`88%–98%` knockback taken), 0% AntiKB, and fake jump-reset, while enforcing the strict `1.8.9` `0.6x` sprint/Knockback-enchant melee slowdown rule (no free `0.36x` double-attack slowdown without Knockback enchant). Respects legitimate jump-reset and wall/ceiling clamping. Defaults to `punish_action = "kick"` (`setback_vl = 5.0`, `max_vl = 15.0`).
  - **KeepSprint:** Remains active during Speed potions and post-KB combat, excluding only the exact knockback-landing tick.

### 1.2 Zero-Allocation 3D Multi-Box Block Collision & Occlusion (`collision.rs`)

Treating non-air blocks as unit cubes causes both false flags on partial blocks and bypasses through narrow gaps. [collision.rs](../crates/a05777mc-anticheat/src/collision.rs) models protocol-aware 3D multi-box shapes on the stack:

- **Single-`sample_box` stack caches:**
  - Movement ticks populate a stack-allocated `LocalWorldCache` (`6 × 6 × 6 = 216` `BlockState` cells) in **1** `BlockLookup::sample_box` call with **0** fallback `get_block` lookups, resolving swept collisions into a fixed stack `BoxList` (`96` AABBs, zero heap allocation on the hot physics loop).
  - 3D occlusion raycasts (`WallHit`, `BedFucker`, and BedWars defense-shell checks) sample into a stack-allocated `RaycastWorldCache` (`1536` cells), executing zero-allocation multi-box DDA traversal without per-ray chunk lock amplification.
- **Exact multi-box geometry:** Models full cubes, slabs, stairs (2-box), fences and cobblestone walls (connected neighbor arms and `1.5`-tall posts), doors, trapdoors, fence gates, ladders, glass panes, iron bars, chests, beds, carpets, snow layers, cauldrons (5-box), hoppers (5-box), pistons, and more.
- **3D Phase & raycast occlusion:** Drives both 3D multi-box Phase / Tunneling detection (`check_phase_3d`, including partial blocks with non-minimum-axis escape and 1-RTT recent-place grace) and exact 3D multi-box DDA ray occlusion (`segment_blocked_by_3d_boxes`).

### 1.3 Cross-Version Transaction Ping-Pong & Entity Synchronization (`transaction.rs`, `a05777mc-protocol`, `connection.rs`)

Client-reported KeepAlive latency can be trivially delayed to inflate combat rewind or dodge velocity checks. [transaction.rs](../crates/a05777mc-anticheat/src/transaction.rs), paired with `PlayClientbound::TransactionPing` / `PlayServerbound::TransactionPong` in [a05777mc-protocol](../crates/a05777mc-protocol/src/multiversion/translator.rs) and [connection.rs](../crates/a05777mc-server/src/network/connection.rs), anchors server-to-client state transitions directly on the ordered TCP stream:

- **Transparent cross-version wire mapping:** Emits `ConfirmTransaction(window_id = 0, action_number < 0, accepted = false)` using strictly negative IDs (`-1..-32000`, avoiding collision with positive inventory clicks) on `1.8.9–1.16.5` (`< 755`) — validating the inbound `accepted` boolean — and Play `CommonPing` / `CommonPong` on `1.17–26.4.1+` (`>= 755`).
- **Bounded FIFO queue & 20Hz combat state bracketing:** Brackets outbound velocity, explosions, potion updates, abilities, gamemode switches, teleports, periodic ping markers, and **20Hz combat-scoped `EntityPosBatch`** snapshots inside a bounded per-player FIFO queue (`MAX_PENDING_TX = 1024`, with `512` evicted ID retention so late client pongs after burst stalls do not false-flag). Receiving pong `#N` proves the client processed every state update sent prior to `#N` and yields an EWMA-smoothed Transaction RTT (capped at `600 ms` for lag compensation).
- **Tamper & layered `TransactionFreeze` enforcement:** Flags `TransactionSpoof` (`UnknownOrDuplicateId`, `OutOfOrder`, and invalid `1.8.9–1.16.5` `accepted` flags) and `PingSpoof` (KeepAlive ping diverging persistently above real Transaction RTT). Unresponsive transaction confirmation escalates in four layers:
  - **`1.5 s`**: engages **FairReach** clamping to suppress Backtrack/FakeLag reach inflation.
  - **`3 s`**: emits an active soft alert during combat/movement.
  - **`8 s`**: triggers active hard freeze enforcement (downstream-RTO-safe).
  - **`18 s`**: triggers the idle fallback timeout.

### 1.4 Combat, Aim & AutoClicker Analysis (`checks_combat.rs`)

[checks_combat.rs](../crates/a05777mc-anticheat/src/checks_combat.rs) combines transaction-tracked entity history with geometric raycasting, quantization-residual aim math, local ML inference, and click-stream distribution analysis:

- **Transaction-Tracked Reach, Hitbox & FairReach:**
  - **Primary tracking (active tx-tracked entity):** Uses **20Hz combat-scoped transaction-tracked entity history** (`EntityPosBatch` with `1/32` fixed-point quantization + 3-tick `EntityOtherPlayerMP` linear interpolation) paired with **FairReach** anti-Backtrack clamping, tightening maximum Survival reach to **`3.01` blocks** (`5.25` Creative; immediate first-hit cancel on blatant reach).
  - **Fallback tracking (untracked entity / inactive tx):** Uses a bounded lag-compensation window `(attacker_rtt + victim_rtt / 2 + 200).min(lag_compensation_ms)` (default `lag_compensation_ms = 500`) over the `1000 ms` position ring buffer with a single bounded `prev_before` sample. Survival reach follows a 3-tier cap: **`3.01`** when tx-tracked entity history is active, **`3.05`** when transactions are active on an untracked entity fallback, and **`3.18 + ping_margin` (up to `3.30`)** when transactions are inactive.
  - **Protocol-aware hitbox expansion:** Applies `0.10` (`+0.03` position-skip uncertainty → `0.13`) on `1.8.9` or inactive tx tracking, and `0.02` (`+0.03` → `0.05`) on `1.9+` with active tx tracking, alongside exact eye-ray-to-AABB `Hitbox` expansion detection with 1-tick post-look refund.
- **Aim, KillAura & Local ML Suite:**
  - **Direct quantization-residual `Aim-GCD`:** Fits vanilla mouse-sensitivity quantization residuals directly on **both pitch and yaw** (`Q ∈ [0.008, 1.2]`), absorbing `f32` rounding error while catching non-mouse synthetic rotations.
  - **Full KillAura/Aim subchecks:** `Aim-GCD`, `Aim-Constant`, `Aim-Lock`, `Aim-Track`, `Aim-Reversal`, `Aim-SnapStop`, `SilentSnapBack`, `SilentExitSnap`, `SilentVReturn`, `SilentStrafe`, `FOV` (tightened `65°` 3D envelope with 1-tick post-look refund), `MultiAura` (ping-spoof-immune client-tick multi-target attacks), `SwitchAura` (rapid multi-target switching), `AutoBlock` (3-tier 1–2 tick cadence & active item-use attack state machine), `InvAttack` (container open attack with RTT + 200 ms grace), `WallHit` (stack `RaycastWorldCache` 3D multi-box DDA), and `NoSwing`.
  - **32-tick attack-centered pure-Rust local ML Aim classifier:** Executes in-process pure-Rust inference over 32-tick attack-centered combat rotation windows (zero external service or GC overhead) to catch GCD-fixed AimAssist and KillAura.
- **Multi-Layer Statistical & Entropy AutoClicker:**
  - Enforces client-tick (`> 22`) and wall-clock (`> 26`) CPS caps, sub-millisecond zero-variance / trimmed-outlier bot detection (`std_dev < 1.5 ms`), and Shannon-entropy constant-tick detection (`entropy < 0.15 bits` or `>= 95%` identical gaps across `>= 28` contiguous clicks).
  - Runs **50/100-click statistical distribution checks** — **Kurtosis**, **Skewness**, **Outliers**, **Duplicate ratio**, and **DoubleClick** intra-pair spacing — to catch jittered 12–20 CPS autoclickers without false positives on human butterfly clicking.
  - Includes an **RMB bridging AutoClicker detector** that explicitly excludes vanilla 4-tick hold auto-repeat.

### 1.5 World & Protocol Integrity (`checks_world.rs` & `checks_protocol.rs`)

- **Scaffold & Building (`checks_world.rs`):** Validates cursor hit-vector bounds & face planes (including `1.11+` Shulker Box Cursor Y up to `1.5` blocks), direct reference-block `AirPlace` (using transaction-RTT `effective_ping_ms` grace), `5.25` survival / `6.5` creative face-AABB reach, and `Aabb::ray_hit_face` + look-angle + face-side alignment (`150 ms` flick grace and 1-tick post-look refund for Ninja/Telly/Breezily bridging). Also detects **`FastPlace`**, **`Tower`**, and **`SafeWalk` / `Eagle`** edge-sneak timing.
- **Adaptive Tick-Based `FastBreak` & `Nuker` (`checks_world.rs`):** Enforces vanilla `expected_break_ticks` including `0.2x` airborne and `0.2x` underwater penalties, tool tiers, shears, Efficiency, Haste, and `START`-snapshotted Mining Fatigue (preventing mid-dig BedWars trap false flags) with **adaptive tiered timing ratios (`0.82 / 0.88 / 0.92`)**. Uses transaction-RTT `effective_ping_ms`, compares both client-tick and wall-clock elapsed time, blocks `No-START` breaks and same-tick/`50 ms` `Nuker` bursts, and performs zero `get_block` calls on `dig_status::CANCEL`.
- **3D-Occlusion `BedFucker` & Defense-Shell Protection (`checks_world.rs`):** Uses the stack-allocated `RaycastWorldCache` (`1536` cells) to cast 3D multi-box occlusion rays across 47 bed hitbox sample points (failing closed if all candidate eye positions lie inside solid 3D boxes) and across **BedWars 1–2 block defense-shell occlusion** layers around protected beds. Validates facing alignment (`dot > -0.15`) for exposed beds and `START -> FINISH` continuity so defenders placing wool over peepholes mid-break do not trigger false flags while walking `> 1.5` blocks behind an existing wall is rejected.
- **Exact `50.0 ms` `Timer` & `Blink` (`checks_protocol.rs`):** Runs a `50.0 ms` vanilla tick balance bucket (`[-350, +500] ms`, triggers at `+220 ms`, drains `140 ms`) with bounded pause credit (**`1900 ms` idle / `900 ms` active combat or bridging**, TTL **`3000 ms`**), `1.17+` right-click duplicate `PosRot` filtering, and Blink burst detection (`>= 25` unpaused packets in `100 ms`, **`55` paused moving packets** / **`28` during active combat or bridging**, or **`3000 ms`** instant excess burst).
- **Protocol `BadPackets`, `NoSlow` & Packet Privacy (`checks_protocol.rs`, `connection.rs`):**
  - Validates `NaN`/`Inf`/world-border coordinates, `yaw`/`pitch` (`±90.001°`), hotbar slot bounds & `DuplicateSlot`, unauthorized Survival flight-ability spoofing, self-attack, version-aware dig status/face (`1.21.11+` `dig_status::STAB = 7`), block-place face & `1.11+` Shulker Cursor Y (`<= 1.5`), and `ClickWindow` bounds & `InventoryMove`.
  - Runs protocol-level **`NoSlow`** checks: `NoSlow-SprintUse` and 1–2 tick `NoSlow-PacketCycle` run on `< 1.14` and `1.21.4` (respecting Mojang `MC-152728` and the `25w04a` revert on `1.14–1.21.3` and `1.21.5+`), while movement prediction `0.2x` item-use slowdown and `NoSlow-SprintStart` cover all versions.
  - Enforces **8-packet `PostPacket` ordering** globally on `< 1.20.5` (`< 766`) with per-packet scopes: `Animation`, `UseEntity`, `HeldItemChange`, `EntityAction`, and `PlayerDigging` (statuses `0..=2`) on `< 1.20.5`; `PlayerBlockPlacement` and `UseEntity(Interact)` on `< 1.17`; and `ClickWindow` on `< 1.13` (exempting stationary server-opened GUIs).
  - Validates `1.8.9–1.16.5` `ConfirmTransaction` `accepted` flags, `TransactionSpoof`, `PingSpoof`, and layered `TransactionFreeze`.
  - Supports optional **`hide_enemy_health_and_enchants`** (default `false`): when enabled, spoofs enemy players' outbound entity metadata (health → `20.0` while alive, absorption → `0.0`) and equipment (durability → `0`, stack count → `1`, exact enchantment levels replaced by a dummy glint) while preserving self, teammates, mobs, and dyed team leather armor colors.

## 2. Cross-Version Semantics, Runtime Concurrency, Self-Healing Setbacks & VL Escalation

Because clients from `1.8.9` through `26.4.1+` share the same BedWars arenas, the engine models version-specific client semantics: `1.8.9` (`0.005`) vs. `1.9+` (`0.003`) velocity zero-clamp, `1.8.9` (`0.10`) vs. `1.9+` active-tx (`0.02`) attack hitbox expansion, `1.11+` sneak edge-clamp & `1.5`-block Shulker Box cursor Y, `1.12+` bed bounce, `1.13+` water sprint-swim, swimming pose height & `ClickWindow` `PostPacket` exemption, `1.14+` `1.5`-block crouch height, jump-climb ladders & `MC-152728` / `25w04a` `NoSlow` gating (`NoSlow-SprintUse` / `NoSlow-PacketCycle` on `< 1.14` and `1.21.4`), `1.17+` right-click duplicate `PosRot` packets (`PlayerBlockPlacement` / `UseEntity(Interact)` `PostPacket` exempt) & `CommonPing`, `1.20.5+` packet-order changes (global `PostPacket` exempt), `1.21.11+` `dig_status::STAB`, and `26.3+` coordinate-bearing teleport confirmations.

The hot path minimizes lock contention and heap allocation under high player counts:

- **Lazy per-player VL decay:** VL decay is evaluated lazily per player on activity rather than locking every online player during a global tick sweep.
- **Zero-lock TLS config caching:** Packet handlers read compiled `[anticheat]` settings via a thread-local cached snapshot instead of taking a global `RwLock` per packet.
- **Zero-clone residual re-run:** Movement residual re-evaluation snapshots only minimal physics fields rather than cloning the full `PlayerCheckData` structure.

Potion transitions apply RTT-aware grace tails (positive effects linger briefly after expiry; negative effects wait for client receipt before tightening limits). When a movement setback triggers on `Fly`, `NoFall`, `Phase`, or `Step`, [anticheat_bridge.rs](../crates/a05777mc-server/src/anticheat_bridge.rs) resynchronizes the surrounding `3 × 3 × 3` block neighborhood to self-heal ghost-block desyncs and avoids resetting accumulated fall distance unless setting back onto server-verified solid ground.

Each player maintains an independent violation level (VL) per check. Every `vl_decay_interval_secs` (default `15 s`), lazy decay subtracts `vl_decay_amount` (default `1.5`) from active VL counters:

| VL Range | Action |
| :--- | :--- |
| `vl < setback_vl` | Sends a staff alert only; does not interrupt the player. |
| `setback_vl <= vl < max_vl` | Teleports the player back to their last safe ground on movement checks (when configured for `"setback"`, `"kick"`, or `"ban"`), or cancels the attack, dig, or placement on non-movement checks. |
| `vl >= max_vl` | Runs the configured `punish_action`: `"ban"`, `"kick"` (when `auto_kick_enabled = true`), or continues applying `"setback"`, `"cancel"`, or `"alert"`. |

Player-facing kick/ban disconnect messages and persisted anticheat ban reasons deliberately show only a generic reason (`Suspected cheating` / `疑似作弊`) without leaking the specific check name, VL, or diagnostic detail, while server console logs and staff `/ac alerts` continue to report full diagnostics.

## 3. Scope & Intentional Boundaries

`a05777mc-anticheat` v2 is engineered specifically for **1.8.9 BedWars & multi-version (`1.8.9–26.4.1+`) competitive minigames**:

- **Out-of-scope vanilla survival mechanics:** Non-1.8.9 survival movement systems — including Elytra gliding/firework rockets, Riptide tridents, Wind Charges, boat/horse/minecart vehicle physics, and full survival mob AI — are intentionally outside the simulation scope of BedWars arenas.
- **High-latency fallback behavior:** When a client has not established active transaction sync or exceeds `max_ping_for_strict_checks_ms` (default `250 ms`), jitter-sensitive fallbacks relax slightly to protect legitimate high-ping players, while transaction-backed checks (`Reach` with FairReach, `MultiAura`, `AutoClicker` entropy/statistics, `Timer`, `TransactionSpoof`, `PingSpoof`, `TransactionFreeze`, and world `effective_ping_ms` bounds) remain immune to KeepAlive ping spoofing.
- **Realistic security posture:** No server-side anticheat is universally unbypassable against arbitrary custom clients; combine `a05777mc-anticheat` with staff alert moderation and `AnticheatViolationEvent` / `AnticheatPunishEvent` auditing on high-stakes public servers.

## 4. All 14 Checks (`CheckType`)

Default `setback_vl`, `max_vl`, and `punish_action` values for every check are defined in `default_anticheat_checks()` and listed in [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-anticheatconfig).

| # | Check (`config_key`) | Category | What It Checks |
| :---: | :--- | :--- | :--- |
| 1 | `Fly` (`fly`) | Movement | 1:1 3D vertical movement prediction using dual-branch trig LUTs (`BASE_RESIDUAL_TOL = 0.003`, `PRED_OFFSET_TRIGGER = 0.06`) across vanilla gravity, water/lava/cobweb/ladder/vine/slime/bed-bounce/Levitation/Slow-Falling physics, and additive explosion impulses. Catches Fly, Glide, Jesus, WaterFly, LadderFastClimb, and WebFly. |
| 2 | `Speed` (`speed`) | Movement | 1:1 brute-force input-space horizontal prediction with Vanilla 65536 + OptiFine FastMath 4096 trig LUTs (`BASE_RESIDUAL_TOL = 0.003`, `PRED_OFFSET_TRIGGER = 0.06`), `KeepSprint` active during Speed potions & post-KB combat (excluding only the exact KB-landing tick), movement prediction `0.2x` item-use slowdown & `NoSlow-SprintStart` across all versions, plus `NoSlow-SprintUse` & 1–2 tick `NoSlow-PacketCycle` on `< 1.14` and `1.21.4` (`MC-152728` / `25w04a`). Catches micro-Speed/Strafe, OmniSprint, 180° AirStrafe, NoSlow, and KeepSprint. |
| 3 | `NoFall` (`nofall`) | Movement | Exact 3D multi-box `GroundSpoof` verification comparing client `on_ground` claims against swept collision support across full blocks, slabs, stairs, edges, bounce blocks, and recent-place RTT grace. |
| 4 | `Phase` (`phase`) | Movement | Zero-allocation 3D multi-box penetration and swept-tunneling check (`check_phase_3d`) covering full cubes and partial blocks (doors, trapdoors, fences, walls, ladders, panes, bars, chests, stairs, slabs, beds, cauldrons, hoppers) with non-minimum-axis escape and 1-RTT recent-place grace. |
| 5 | `Timer` (`timer`) | Timing | Exact `50.0 ms` bounded balance bucket (`[-350, +500] ms`, triggers at `+220 ms`, drains `140 ms`) with bounded pause credit (`1900 ms` idle / `900 ms` active combat/bridging, `3000 ms` TTL), `1.17+` right-click duplicate `PosRot` filtering, and Blink burst detection (`3000 ms` instant excess burst, `>= 25` unpaused or `55` paused / `28` active moving packets in `100 ms`). |
| 6 | `Step` (`step`) | Movement | Verifies single-tick and multi-tick upward displacements through exact `step_height = 0.6` swept 3D multi-box collision against real stairs, slabs, beds, jump boost, ladders, liquids, bounces, and knockback. |
| 7 | `Velocity` (`velocity`) | Knockback | Transaction-bracketed prediction (`KB_RESIDUAL_TOL = 0.005`) of `EntityVelocity` and additive `Explosion 0x27` with active `velocity_pred_buffer` micro-AntiKB (`88%–98%`), 0% AntiKB, fake jump-reset, and strict `1.8.9` `0.6x` sprint/Knockback-enchant rule (no free `0.36x` double-attack slowdown). Defaults to `"kick"` (`setback_vl = 5.0`, `max_vl = 15.0`). |
| 8 | `Reach` (`reach`) | Combat | Primary 20Hz combat-scoped transaction-tracked entity history (`EntityPosBatch` `1/32` fixed-point + 3-tick `EntityOtherPlayerMP` lerp + FairReach anti-Backtrack) with a 3-tier Survival reach cap (`3.01` tx-tracked entity, `3.05` active-tx untracked fallback, `3.18 + ping_margin` up to `3.30` when tx inactive; `5.25` Creative; `+200 ms` fallback window capped by `lag_compensation_ms = 500`), protocol hitbox expansion (`0.10`/`0.13` on `1.8.9`/inactive tx; `0.02`/`0.05` on `1.9+` active tx), and eye-ray `Hitbox` check with 1-tick post-look refund. |
| 9 | `KillAura` (`killaura`) | Combat | Direct pitch & yaw quantization-residual `Aim-GCD` (`Q ∈ [0.008, 1.2]`), `Aim-Constant`, `Aim-Lock`, `Aim-Track`, `Aim-Reversal`, `Aim-SnapStop`, `SilentSnapBack`, `SilentExitSnap`, `SilentVReturn`, `SilentStrafe`, `FOV` (`65°`), `MultiAura`, `SwitchAura`, `AutoBlock` (3-tier 1–2 tick cadence), `InvAttack`, `WallHit` (`RaycastWorldCache` 3D DDA), `NoSwing`, and a 32-tick attack-centered pure-Rust local ML Aim classifier. |
| 10 | `AutoClicker` (`autoclicker`) | Combat | Client-tick (`> 22`) & wall (`> 26`) CPS caps, zero-variance/trimmed-outlier bot check (`std_dev < 1.5 ms`), Shannon-entropy constant-tick detector (`>= 28` clicks), 50/100-click Kurtosis, Skewness, Outliers, Duplicate ratio & DoubleClick intra-pair spacing, plus an RMB bridging detector (excluding vanilla 4-tick hold auto-repeat). |
| 11 | `Scaffold` (`scaffold`) | Building | Validates cursor hit-vector bounds & face planes (supporting `1.11+` Shulker Cursor Y `<= 1.5`), `AirPlace` (with transaction-RTT `effective_ping_ms` grace), `5.25` survival / `6.5` creative reach, `Aabb::ray_hit_face` + look/face-side alignment (`150 ms` flick grace + 1-tick post-look refund), plus `FastPlace`, `Tower`, and `SafeWalk` / `Eagle`. |
| 12 | `FastBreak` (`fastbreak`) | Digging | Exact vanilla `expected_break_ticks` (`0.2x` airborne & underwater penalties, tools, shears, Efficiency, Haste, `START`-snapshotted Mining Fatigue), adaptive tiered thresholds (`0.82 / 0.88 / 0.92`), transaction-RTT `effective_ping_ms`, dual client-tick/wall-clock timing, `No-START`, and `Nuker` burst detection. |
| 13 | `BedFucker` (`bedfucker`) | BedWars | Stack `RaycastWorldCache` (`1536` cells) 3D multi-box occlusion across 47 bed hitbox sample points (failing closed inside solid boxes) plus BedWars 1–2 block defense-shell occlusion, exposed-bed facing (`dot > -0.15`), and `START -> FINISH` continuity. Defaults to `"kick"` (`setback_vl = 1.0`, `max_vl = 10.0`). |
| 14 | `BadPackets` (`badpackets`) | Protocol | Rejects `NaN`/`Inf`/OOB coords, invalid `yaw`/`pitch` (`±90.001°`), invalid/duplicate hotbar slots, unauthorized Survival flight, self-attack, invalid dig status/face (`1.21.11+` `STAB = 7`), invalid place face/cursor (`1.11+` Shulker Cursor Y `<= 1.5`), `ClickWindow` bounds & `InventoryMove`, 8-packet `PostPacket` (global `< 1.20.5`: `Animation`, `UseEntity`, `HeldItemChange`, `EntityAction`, `PlayerDigging` statuses `0..=2`; `< 1.17`: `PlayerBlockPlacement`, `UseEntity(Interact)`; `< 1.13`: `ClickWindow` with stationary server GUI exempt), `1.8.9–1.16.5` `ConfirmTransaction` `accepted` validation, `TransactionSpoof`, `PingSpoof`, and layered `TransactionFreeze` (`1.5 s` / `3 s` / `8 s` / `18 s`). |

## 5. Configuration, Permissions, and `/ac`

### 5.1 `server.toml` Example

```toml
[anticheat]
enabled = true
alert_permission = "a05777mc.anticheat.alerts"
bypass_permission = "a05777mc.anticheat.bypass"
vl_decay_interval_secs = 15
vl_decay_amount = 1.5
lag_compensation_ms = 500
max_ping_for_strict_checks_ms = 250
auto_kick_enabled = true
hide_enemy_health_and_enchants = false
disabled_worlds = []

[anticheat.checks.velocity]
enabled = true
max_vl = 15.0
setback_vl = 5.0
punish_action = "kick"

[anticheat.checks.bedfucker]
enabled = true
max_vl = 10.0
setback_vl = 1.0
punish_action = "kick"
```

Every check accepts `enabled`, `max_vl`, `setback_vl`, and `punish_action` (`"alert"`, `"cancel"`, `"setback"`, `"kick"`, or `"ban"`) under `[anticheat.checks.<config_key>]`. Set `hide_enemy_health_and_enchants = true` to enable packet-level spoofing of enemy health, absorption, armor durability, stack counts, and exact enchant levels. Use `disabled_worlds` to list world names where checks are bypassed (e.g., build lobbies).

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

`a05777mc-anticheat` is a **100% clean-room Rust implementation** licensed under **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)** (see [LICENSE](../LICENSE)). Its architecture is inspired by publicly observable vanilla Minecraft client physics and GPLv3/AGPLv3/MIT/Apache-2.0-compatible open-source anticheat design principles — including [GrimAC](https://github.com/GrimAnticheat/Grim) (`GPL-3.0-or-later`, compatible with `AGPL-3.0` under GPLv3 §13) and NoCheatPlus. Zero proprietary, closed-source, or license-incompatible code was copied or translated.
