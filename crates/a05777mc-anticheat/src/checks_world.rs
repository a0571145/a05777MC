//! Grim-grade world interaction checks (`AGPL-3.0-only`):
//!
//! 1. **Scaffold & Block Placement (`check_scaffold_place`, `verify_pending_scaffold_place`)**:
//!    - Cursor hit-vector bounds & face-plane validation (zero FP on slabs/stairs/ladders/torches/chests/fire/tallgrass).
//!    - Direct reference-block AirPlace validation (with 1-RTT other-player/explosion break & cancelled-place grace).
//!    - Strict Survival (`5.25`) / Creative (`6.5`) face-AABB reach with instant cancel on blatant reach.
//!    - Combined `Aabb::ray_hit_face` + look-angle dot-product + face-side validation with 150ms flick
//!      grace and 1-tick `PendingScaffoldPlace` post-look refund for Telly/Ninja/Breezily bridging.
//! 2. **Exact Vanilla Tick-Based FastBreak (`check_fastbreak_dig`, `check_fastbreak_dig_ext`)**:
//!    - Zero `BlockLookup::get_block` calls on `dig_status::CANCEL` (strict perf invariant).
//!    - Survival (`5.2`) / Creative (`7.5`) block-break reach & unbreakable block rejection.
//!    - Exact vanilla break ticks via [`crate::blocks::expected_break_ticks`], enforcing the `0.2x`
//!      airborne and `0.2x` underwater penalties on sustained mid-air/submerged digs, Haste, and
//!      Mining Fatigue (with mid-dig activation delay & expiry protection).
//!    - Dual client-tick + wall-clock comparison (immune to TCP bursts and packet-spam bypasses),
//!      No-START check, and same-tick / 50ms Nuker burst detection.
//! 3. **3D-Occlusion & Facing BedFucker (`check_bedfucker`)**:
//!    - Exact 3D multi-box occlusion across 47 bed hitbox sample points using
//!      [`crate::collision::segment_blocked_by_3d_boxes`] (catches stone, wood, endstone, wool,
//!      obsidian, glass, stained glass, stairs, slabs, chests, walls, fences, and closed doors).
//!    - Fails closed as occluded if all candidate eye positions lie inside solid 3D block boxes.
//!    - Look-vector facing validation (`dot > -0.15`) for exposed beds.
//!    - `START -> FINISH` continuity that honors newly placed blocks over peepholes while
//!      invalidating walk-behind-old-wall bypasses (`> 1.5` blocks from dig start behind old wall).

use crate::aabb::{dda_segment_clear, eye_position, look_vector, Aabb};
use crate::blocks::{
    block_hardness, expected_break_ticks, is_full_cube, is_liquid, is_placeable_against,
    is_vanilla_instant_break, BlockLookup,
};
use crate::checks::{dig_status, CheckType};
use crate::collision::{
    push_block_collision_boxes, segment_blocked_by_3d_boxes, BoxList, ExemptBlockOverlayLookup,
    FixedWorldCache, LocalWorldCache, OverlayCacheLookup, RaycastWorldCache,
};
use crate::player::{
    PendingBedBreak, PendingScaffoldPlace, PlayerCheckData, MAX_RECENT_PLACE_EVENTS,
};
use a05777mc_types::{BlockPos, BlockState, Direction, GameMode, Location};
use a05777mc_world::block;
use uuid::Uuid;

/// Maximum compensated RTT (ms) used for 1-RTT world-sync grace windows.
const MAX_COMPENSATED_PING_MS: u64 = 400;

/// Strict Survival block placement reach cap (4.5 vanilla + 1-tick sprint corner cushion).
const SURVIVAL_PLACE_REACH: f64 = 5.25;
/// Creative block placement reach cap.
const CREATIVE_PLACE_REACH: f64 = 6.5;
/// Blatant reach overshoot above the active reach cap that immediately cancels on 1st attempt.
const BLATANT_PLACE_REACH_OVER: f64 = 1.5;

/// Survival block break / bed break reach cap (4.5 vanilla + 0.7 lag/eye-to-AABB margin).
const SURVIVAL_DIG_REACH: f64 = 5.2;
/// Creative block break reach cap.
const CREATIVE_DIG_REACH: f64 = 7.5;

/// Minimum look-vector dot product for valid block placement.
const SCAFFOLD_MIN_DOT: f64 = 0.35;
/// Base minimum eye-to-face signed distance for placing against a full cube face.
const SCAFFOLD_BASE_MIN_FACE_SIDE: f64 = -0.50;
/// Threshold on `scaffold_angle_buffer` that emits a `Scaffold` violation.
const SCAFFOLD_ANGLE_BUFFER_LIMIT: f64 = 2.5;
/// Clean placement decay applied to `scaffold_angle_buffer`.
const SCAFFOLD_ANGLE_BUFFER_DECAY: f64 = 0.20;
/// Maximum time gap (ms) for post-look refund of `PendingScaffoldPlace`.
const SCAFFOLD_POST_LOOK_WINDOW_MS: u64 = 200;
/// Maximum number of buffered pre-look placements kept in `pending_scaffold_places`.
const PENDING_SCAFFOLD_PLACES_CAP: usize = 4;
/// Maximum number of recently cancelled placement positions retained for cascaded AirPlace grace.
const RECENT_CANCELLED_PLACE_CAP: usize = 16;
/// Recent-angle flick grace window (ms) for Scaffold placement.
const SCAFFOLD_FLICK_GRACE_MS: u64 = 150;
/// Minimum downward pitch (degrees) required when placing a block strictly below the player's feet.
const SCAFFOLD_BELOW_FEET_MIN_PITCH: f32 = 12.0;

/// FastBreak timing ratio below which a break is considered blatant (immediate flag & cancel).
const FASTBREAK_BLATANT_RATIO: f64 = 0.45;
/// Threshold on `fastbreak_buffer` for subtle FastBreak / soft-block No-START violations.
const FASTBREAK_BUFFER_LIMIT: f64 = 1.8;

/// Minimum look-vector dot product for breaking an exposed (unoccluded) bed.
const BEDFUCKER_MIN_FACING_DOT: f64 = -0.15;
/// Severe backwards look-vector dot threshold for exposed BedWars defense blocks.
const DEFENSE_MIN_FACING_DOT: f64 = -0.35;
/// Maximum number of `(sneak_dur, post_place_hold)` samples retained for `Eagle/AutoSneak`.
const EAGLE_SAMPLES_CAP: usize = 16;
/// Maximum time gap (ms) for 1-tick post-look confirmation of a deferred [`PendingBedBreak`].
const BEDFUCKER_POST_LOOK_WINDOW_MS: u64 = 200;
/// Cosine of `18°`: when a bed's center is occluded (e.g. behind a chest or peephole wall), the
/// player's look ray must either hit the bed AABB unobstructed or pass within `18°` of a visible
/// sample point.
const BEDFUCKER_PARTIAL_LOOK_COS: f64 = 0.951_056_516_295_153_5;
/// Maximum distance (blocks) a player may move from `START` position behind an OLD pre-existing
/// solid wall before `start_verified` BedFucker continuity is invalidated.
const BEDFUCKER_WALK_BEHIND_WALL_DIST: f64 = 1.5;

/// Default Scaffold setback VL threshold (2 AirPlace hits at `2.5` VL cross `4.0`).
const DEFAULT_SCAFFOLD_SETBACK_VL: f64 = 4.0;

/// Fastest possible survival tool IDs (+ bare hand) used only when caller omits `held_item_id`.
const BEST_SURVIVAL_TOOLS: [i16; 7] = [
    0,   // Bare hand
    285, // Gold Pickaxe (12.0, tier 0)
    278, // Diamond Pickaxe (8.0, tier 3 — harvests obsidian/diamond/iron)
    286, // Gold Axe (12.0)
    284, // Gold Shovel (12.0)
    294, // Gold Hoe (12.0)
    359, // Shears (5.0 wool/vine, 15.0 leaves/web)
];

/// Violation finding produced by clean-room world interaction checks.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldFinding {
    pub check: CheckType,
    pub vl: f64,
    pub detail_en: String,
    pub detail_zh: String,
    pub force_cancel: bool,
}

/// Zero-allocation stack buffer holding up to 16 deduplicated candidate eye positions.
struct EyeList {
    eyes: [(f64, f64, f64); 16],
    len: usize,
}

impl EyeList {
    #[inline]
    const fn new() -> Self {
        Self {
            eyes: [(0.0, 0.0, 0.0); 16],
            len: 0,
        }
    }

    #[inline]
    fn push_dedup(&mut self, e: (f64, f64, f64)) {
        if self.len >= self.eyes.len()
            || !e.0.is_finite()
            || !e.1.is_finite()
            || !e.2.is_finite()
        {
            return;
        }
        for &o in &self.eyes[..self.len] {
            if (o.0 - e.0).abs() < 1e-4 && (o.1 - e.1).abs() < 1e-4 && (o.2 - e.2).abs() < 1e-4 {
                return;
            }
        }
        self.eyes[self.len] = e;
        self.len += 1;
    }

    #[inline]
    fn as_slice(&self) -> &[(f64, f64, f64)] {
        &self.eyes[..self.len]
    }

    #[inline]
    const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Records `pos` in `player.recent_cancelled_place` (up to [`RECENT_CANCELLED_PLACE_CAP`] = 16)
/// using the originating cancellation timestamp `orig_ts` so drag-click chains against a cancelled
/// block expire strictly with the original 1-RTT window.
#[inline]
fn push_cascaded_cancelled_place(player: &mut PlayerCheckData, pos: BlockPos, orig_ts: u64) {
    if player
        .recent_cancelled_place
        .iter()
        .any(|&(existing, ts)| existing == pos && ts >= orig_ts)
    {
        return;
    }
    player.recent_cancelled_place.retain(|&(existing, _)| existing != pos);
    player.recent_cancelled_place.push_back((pos, orig_ts));
    while player.recent_cancelled_place.len() > RECENT_CANCELLED_PLACE_CAP {
        player.recent_cancelled_place.pop_front();
    }
}

/// Evaluates block placements against `BadPackets` (invalid face / malformed cursor) and
/// `Scaffold` (invalid full-cube cursor plane, AirPlace, strict reach, eye-ray/look-angle,
/// `FastPlace`, and `Tower`).
///
/// - `cursor`: normalized hit coordinates in `[0.0, 1.0]` (caller normalizes 1.8.9 `0..=16` bytes
///   by dividing by `16.0`; `1.11+` non-full-cube blocks such as open Shulker Boxes permit `cy`
///   up to `1.51`).
/// - `recent_world_breaks`: returns `Some((break_ms, breaker_uuid))` ONLY when a placeable block
///   was recently broken at `pos` (caller excludes non-placeable blocks such as liquids).
/// - Clean placements decay `player.scaffold_angle_buffer` by `0.20`; callers should decay
///   `CheckType::Scaffold` VL slightly when this returns `None` and `pending_scaffold_place` is
///   `None`.
#[allow(clippy::too_many_arguments)]
pub fn check_scaffold_place<F>(
    player: &mut PlayerCheckData,
    world: &str,
    placed_pos: BlockPos,
    face: u8,
    replacing_in_place: bool,
    cursor: Option<(f32, f32, f32)>,
    blocks: &dyn BlockLookup,
    recent_world_breaks: F,
    recent_cancelled_place: bool,
    now_ms: u64,
) -> Option<WorldFinding>
where
    F: Fn(BlockPos) -> Option<(u64, Option<Uuid>)>,
{
    player.last_seen_now_ms = player.last_seen_now_ms.max(now_ms);
    player.last_right_click_ms = now_ms;
    player.unconfirmed_dup_posrot_ms = None;
    player.last_dup_posrot_ms = None;

    // 1. Validate face encoding: 0..=5 (block face) or 255 (use item in air).
    if face > 5 && face != 255 {
        if player.exempt {
            return None;
        }
        return Some(WorldFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!("Invalid block place face={face}"),
            detail_zh: format!("非法放置朝向 face={face}"),
            force_cancel: true,
        });
    }
    if face == 255 {
        return None;
    }

    if player.exempt
        || player.exempt_ticks > 0
        || player.world.as_ref() != world
        || player.gamemode == GameMode::Spectator
    {
        return None;
    }

    let is_creative = player.gamemode == GameMode::Creative;
    let pending_tp = player.pending_teleport.is_some() && player.pending_teleport_ticks > 0;
    let dir = Direction::from_u8(face)?;
    let ref_pos = if replacing_in_place {
        placed_pos
    } else {
        placed_pos.offset(dir.opposite())
    };
    let ref_state = blocks.get_block(world, ref_pos);
    let eff_ping_ms = effective_ping_ms(player, 150);

    // 2. Cursor hit-vector bounds & full-cube face-plane alignment (Grim InvalidPlace).
    let ref_is_full_cube_cursor = is_full_cube_for_cursor(blocks, ref_state);
    if let Some((cx, cy, cz)) = cursor {
        let max_cy = if player.protocol_version >= 315 && !ref_is_full_cube_cursor {
            1.51
        } else {
            1.001
        };
        if !cx.is_finite()
            || !cy.is_finite()
            || !cz.is_finite()
            || !(-0.01..=1.01).contains(&cx)
            || !(-0.01..=max_cy).contains(&cy)
            || !(-0.01..=1.01).contains(&cz)
        {
            return Some(WorldFinding {
                check: CheckType::BadPackets,
                vl: 2.5,
                detail_en: format!("Out-of-range block place cursor=({cx:.3},{cy:.3},{cz:.3})"),
                detail_zh: format!("非法放置点击坐标 cursor=({cx:.3},{cy:.3},{cz:.3})"),
                force_cancel: true,
            });
        }

        // Strict face-plane alignment across ALL protocols (`1.8.9` through `26.4.1`) for static
        // full cubes only, preserving 0 FP on slabs, stairs, ladders, torches, chests, fire,
        // tallgrass, open 1.11+ shulker boxes, and quantized `15/16` (`0.9375`) / `1/16` (`0.0625`)
        // hit vectors.
        if !is_creative && !replacing_in_place && ref_is_full_cube_cursor {
            let plane_valid = match face {
                0 => cy <= 0.10 || cy >= 0.99, // -Y Bottom
                1 => cy >= 0.90,               // +Y Top
                2 => cz <= 0.10 || cz >= 0.99, // -Z North
                3 => cz >= 0.90,               // +Z South
                4 => cx <= 0.10 || cx >= 0.99, // -X West
                5 => cx >= 0.90,               // +X East
                _ => true,
            };
            if !plane_valid {
                let ref_recently_changed = recent_world_breaks(ref_pos).is_some_and(|(ts, _)| {
                    within_window(now_ms, ts, eff_ping_ms + 300)
                });
                if !ref_recently_changed {
                    return Some(WorldFinding {
                        check: CheckType::Scaffold,
                        vl: 2.5,
                        detail_en: format!(
                            "Invalid cursor plane on full cube face={face} cursor=({cx:.3},{cy:.3},{cz:.3})"
                        ),
                        detail_zh: format!(
                            "放置点击坐标与方块朝向不符 face={face} cursor=({cx:.3},{cy:.3},{cz:.3})"
                        ),
                        force_cancel: true,
                    });
                }
            }
        }
    }

    // 3. AirPlace Check (Survival / Adventure; enforced even during pending_teleport).
    if !is_creative {
        let support_ok = is_placeable_against(blocks, ref_state)
            || (replacing_in_place && ref_state.block_id() == block::FIRE);
        if !support_ok {
            let break_grace_ts = recent_world_breaks(ref_pos).and_then(|(ts, breaker)| {
                (breaker != Some(player.uuid) && within_window(now_ms, ts, eff_ping_ms + 300))
                    .then_some(ts)
            });
            let cancelled_grace_ts = if recent_cancelled_place {
                Some(now_ms)
            } else {
                player
                    .recent_cancelled_place
                    .iter()
                    .rev()
                    .find(|&&(cpos, ts)| {
                        cpos == ref_pos && within_window(now_ms, ts, eff_ping_ms + 300)
                    })
                    .map(|&(_, ts)| ts)
            };
            if let Some(orig_ts) = cancelled_grace_ts.or(break_grace_ts) {
                // Propagate the originating timestamp to `placed_pos` (cap 16) so drag-click
                // chains against a cancelled/broken block do not cascade into AirPlace FPs.
                push_cascaded_cancelled_place(player, placed_pos, orig_ts);
                return None;
            }
            let force_cancel = player.vl(CheckType::Scaffold) > 0.0
                || player.vl(CheckType::Scaffold) + 2.5 >= DEFAULT_SCAFFOLD_SETBACK_VL;
            return Some(WorldFinding {
                check: CheckType::Scaffold,
                vl: 2.5,
                detail_en: format!(
                    "Air-placed block ({},{},{}) against non-solid support",
                    placed_pos.x, placed_pos.y, placed_pos.z
                ),
                detail_zh: format!(
                    "凌空放置方块 ({},{},{}) 目标依附面无有效方块",
                    placed_pos.x, placed_pos.y, placed_pos.z
                ),
                force_cancel,
            });
        }
    }

    // Skip position/angle-dependent checks while awaiting teleport confirmation.
    if pending_tp {
        return None;
    }

    // 4. Strict Survival (5.25) / Creative (6.5) Face-AABB Place Reach.
    let eyes = build_interaction_eyes(player, world, blocks, now_ms);
    let (nx, ny, nz) = dir.offset();
    let rx = ref_pos.x as f64;
    let ry = ref_pos.y as f64;
    let rz = ref_pos.z as f64;
    let face_center = (
        rx + 0.5 + f64::from(nx) * 0.5,
        ry + 0.5 + f64::from(ny) * 0.5,
        rz + 0.5 + f64::from(nz) * 0.5,
    );
    let face_aabb = if replacing_in_place {
        Aabb::from_block_pos(placed_pos)
    } else {
        Aabb::new(
            if nx > 0 { rx + 1.0 } else { rx },
            if ny > 0 { ry + 1.0 } else { ry },
            if nz > 0 { rz + 1.0 } else { rz },
            if nx < 0 { rx } else { rx + 1.0 },
            if ny < 0 { ry } else { ry + 1.0 },
            if nz < 0 { rz } else { rz + 1.0 },
        )
    };
    let block_center = (
        placed_pos.x as f64 + 0.5,
        placed_pos.y as f64 + 0.5,
        placed_pos.z as f64 + 0.5,
    );

    let face_dist = eyes
        .as_slice()
        .iter()
        .map(|eye| face_aabb.distance_to_point(eye.0, eye.1, eye.2))
        .fold(f64::INFINITY, f64::min);

    let reach_cap = if is_creative {
        CREATIVE_PLACE_REACH
    } else {
        SURVIVAL_PLACE_REACH
    };
    if face_dist > reach_cap + BLATANT_PLACE_REACH_OVER {
        return Some(WorldFinding {
            check: CheckType::Scaffold,
            vl: 4.5,
            detail_en: format!(
                "Blatant block place reach={face_dist:.2} > max {reach_cap:.2}"
            ),
            detail_zh: format!(
                "严重超距放置方块 距离={face_dist:.2} > 上限 {reach_cap:.2}"
            ),
            force_cancel: true,
        });
    }
    if face_dist > reach_cap {
        let force_cancel = player.vl(CheckType::Scaffold) + 2.5 >= DEFAULT_SCAFFOLD_SETBACK_VL;
        return Some(WorldFinding {
            check: CheckType::Scaffold,
            vl: 2.5,
            detail_en: format!("Block place reach={face_dist:.2} > max {reach_cap:.2}"),
            detail_zh: format!("放置方块距离={face_dist:.2} > 上限 {reach_cap:.2}"),
            force_cancel,
        });
    }

    if is_creative {
        return None;
    }

    // 5. Eye-Ray-to-Face (`Aabb::ray_hit_face`) & Look-Angle / Face-Side Validation.
    let center_dist = eyes
        .as_slice()
        .iter()
        .map(|eye| {
            let dx = block_center.0 - eye.0;
            let dy = block_center.1 - eye.1;
            let dz = block_center.2 - eye.2;
            (dx * dx + dy * dy + dz * dz).sqrt()
        })
        .fold(f64::INFINITY, f64::min);

    let mut angle_buffered = false;
    if center_dist > 0.75 {
        let prev_angles = player
            .prev_tick_angles
            .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= SCAFFOLD_FLICK_GRACE_MS)
            .map(|(y, p, _)| (y, p));
        let angles: [Option<(f32, f32)>; 2] = [
            Some((player.location.yaw, player.location.pitch)),
            prev_angles,
        ];

        let check_face_side = !replacing_in_place && is_full_cube(blocks, ref_state);
        let kb_active = player.kb_grace_ticks > 0 || !player.pending_knockbacks.is_empty();
        let kb_side_slack = if kb_active {
            player.kb_horiz_allowance.max(0.65)
        } else {
            0.0
        };
        let min_face_side = SCAFFOLD_BASE_MIN_FACE_SIDE
            * (1.0 + 0.25 * f64::from(player.speed_amplifier))
            - kb_side_slack;

        let ref_box_expanded = Aabb::from_block_pos(ref_pos).expanded(0.15, 0.15, 0.15);
        let max_ray_t = reach_cap + 1.0;

        let mut dot_best = f64::NEG_INFINITY;
        let mut best_face_side = f64::NEG_INFINITY;
        let mut any_joint_ok = false;

        // Evaluate `(face_side, dot)` JOINTLY per candidate eye so `pred_eye` cannot satisfy
        // `face_side` while `prev_eye` independently satisfies `dot` (closes zero-turn sprint-bridge).
        for &eye in eyes.as_slice() {
            let face_side = (eye.0 - face_center.0) * f64::from(nx)
                + (eye.1 - face_center.1) * f64::from(ny)
                + (eye.2 - face_center.2) * f64::from(nz);
            best_face_side = best_face_side.max(face_side);

            let quad_eye = face_aabb.closest_point(eye.0, eye.1, eye.2);
            let mut eye_dot_best = f64::NEG_INFINITY;
            let mut eye_ray_hit_valid_face = false;

            for &(yaw, pitch) in angles.iter().flatten() {
                let look = look_vector(yaw, pitch);

                if !eye_ray_hit_valid_face {
                    if let Some((_t, hit_face)) =
                        ref_box_expanded.ray_hit_face(eye, look, max_ray_t)
                    {
                        if replacing_in_place || hit_face == face {
                            eye_ray_hit_valid_face = true;
                        }
                    }
                }

                eye_dot_best = eye_dot_best
                    .max(look_dot_to_point(eye, look, face_center))
                    .max(look_dot_to_point(eye, look, quad_eye));
                if replacing_in_place {
                    eye_dot_best = eye_dot_best.max(look_dot_to_point(eye, look, block_center));
                }

                let denom =
                    look.0 * f64::from(nx) + look.1 * f64::from(ny) + look.2 * f64::from(nz);
                if denom.abs() > 1e-6 {
                    let t = ((face_center.0 - eye.0) * f64::from(nx)
                        + (face_center.1 - eye.1) * f64::from(ny)
                        + (face_center.2 - eye.2) * f64::from(nz))
                        / denom;
                    if t > 0.0 && t <= 8.0 {
                        let hit = (
                            eye.0 + look.0 * t,
                            eye.1 + look.1 * t,
                            eye.2 + look.2 * t,
                        );
                        let quad_ray = face_aabb.closest_point(hit.0, hit.1, hit.2);
                        eye_dot_best = eye_dot_best.max(look_dot_to_point(eye, look, quad_ray));
                    }
                }
            }

            dot_best = dot_best.max(eye_dot_best);
            let eye_face_side_ok = !check_face_side || face_side >= min_face_side;
            let eye_dot_ok = eye_ray_hit_valid_face || eye_dot_best >= SCAFFOLD_MIN_DOT;
            if eye_face_side_ok && eye_dot_ok {
                any_joint_ok = true;
            }
        }

        // Reject placing a block strictly below feet while looking level or upward (`pitch < 12°`
        // on both current and previous tick angles), feeding through the 1-tick Telly buffer so
        // legitimate Telly pre-look placements refund cleanly on the following downward look tick.
        // Exempt 1.13+ crawling under low ceilings and 1.13+ open-water sprint-swimming.
        let below_feet = placed_pos.y < (player.location.y.floor() as i32);
        let crawling = player.protocol_version >= 393
            && is_crawling_under_ceiling(world, &player.location, blocks, player.protocol_version);
        let open_water_swim =
            player.protocol_version >= 393 && player.sprinting && player.pred_was_in_water;
        let below_feet_level_pitch = below_feet
            && !crawling
            && !open_water_swim
            && angles
                .iter()
                .flatten()
                .all(|&(_, pitch)| pitch < SCAFFOLD_BELOW_FEET_MIN_PITCH);

        let blatant_face_side = check_face_side && best_face_side < (min_face_side - 0.85);

        if !any_joint_ok || below_feet_level_pitch {
            let trigger_scaffold = if blatant_face_side || !player.has_received_movement {
                true
            } else {
                // 180-degree clutch / Telly / Ninja / Breezily Action-before-Move/Look grace:
                // queue up to 4 pre-look placements and deduplicate same-tick increments to at
                // most +1.0 per `client_tick_counter`, refunding via `verify_pending_scaffold_place`
                // within `SCAFFOLD_POST_LOOK_WINDOW_MS` (200ms).
                angle_buffered = true;
                let same_tick_pre_look = player.pending_scaffold_places.back().is_some_and(|prev| {
                    now_ms >= prev.placed_at_ms
                        && now_ms - prev.placed_at_ms < 45
                        && player.last_move_packet_ms.is_none_or(|m| m <= prev.placed_at_ms)
                        && player.last_movement_packet_ms <= prev.placed_at_ms
                });
                if !same_tick_pre_look {
                    player.scaffold_angle_buffer += 1.0;
                }
                if player.scaffold_angle_buffer >= SCAFFOLD_ANGLE_BUFFER_LIMIT {
                    player.scaffold_angle_buffer = 1.5;
                    player.pending_scaffold_places.clear();
                    player.pending_scaffold_place = None;
                    true
                } else {
                    let pending = PendingScaffoldPlace {
                        face_aabb,
                        face_center,
                        block_center,
                        normal: (nx, ny, nz),
                        check_face_side,
                        min_face_side,
                        placed_at_ms: now_ms,
                    };
                    while player.pending_scaffold_places.len() >= PENDING_SCAFFOLD_PLACES_CAP {
                        player.pending_scaffold_places.pop_front();
                    }
                    player.pending_scaffold_places.push_back(pending.clone());
                    player.pending_scaffold_place = Some(pending);
                    false
                }
            };

            if trigger_scaffold {
                let pitch = player.location.pitch;
                return Some(WorldFinding {
                    check: CheckType::Scaffold,
                    vl: 2.5,
                    detail_en: format!(
                        "Abnormal placement angle dot={dot_best:.2} face_side={best_face_side:.2} pitch={pitch:.1}"
                    ),
                    detail_zh: format!(
                        "放置视角或朝向异常 dot={dot_best:.2} face_side={best_face_side:.2} pitch={pitch:.1}"
                    ),
                    force_cancel: true,
                });
            }
        }
    }

    if !angle_buffered {
        player.scaffold_angle_buffer =
            (player.scaffold_angle_buffer - SCAFFOLD_ANGLE_BUFFER_DECAY).max(0.0);
    }

    // 6. FastPlace (Survival / Adventure):
    //    - Burst: >= 6 placements in 1 client tick (or >= 5 across >= 2 distinct ticks via
    //      `fastplace_buffer >= 3.0`), gated on active recent movement (`<= 65ms`) and wall-clock
    //      burst span `< 45ms` to eliminate stationary 1.9+ false positives.
    //    - Rate: >= 24 committed placements in `recent_place_events` spanning `<= 20` client ticks
    //      AND wall-clock span `<= 1_050ms`.
    //    - Per-tick dedup: `fastplace_buffer` increments at most ONCE per `cur_tick` via
    //      `player.last_fastplace_counted_tick != cur_tick`.
    let active_pause_credit_ms = if player.timer_pause_credit_expires_ms == 0
        || now_ms <= player.timer_pause_credit_expires_ms
    {
        player.timer_pause_credit_ms
    } else {
        0.0
    };
    if !is_creative
        && face <= 5
        && player.has_received_movement
        && player.client_tick_counter > 0
        && player.timer_stall_grace_ticks == 0
        && active_pause_credit_ms < 50.0
    {
        let cur_tick = player.client_tick_counter;
        let prev_tick = player.last_place_client_tick;
        let prev_count = player.places_this_client_tick;
        let advanced_tick = cur_tick != prev_tick;
        if advanced_tick {
            player.last_place_client_tick = cur_tick;
            player.places_this_client_tick = 1;
        } else {
            player.places_this_client_tick = player.places_this_client_tick.saturating_add(1);
        }

        player.recent_place_events.push_back((cur_tick, now_ms));
        while let Some(&(front_tick, front_ms)) = player.recent_place_events.front() {
            if cur_tick.saturating_sub(front_tick) > 20 || now_ms.saturating_sub(front_ms) > 1_050 {
                player.recent_place_events.pop_front();
            } else {
                break;
            }
        }
        while player.recent_place_events.len() > MAX_RECENT_PLACE_EVENTS {
            player.recent_place_events.pop_front();
        }

        let active_recent_move = player
            .last_move_packet_ms
            .is_some_and(|m| now_ms.saturating_sub(m) <= 65);
        let first_cur_tick_ms = player
            .recent_place_events
            .iter()
            .find(|&&(t, _)| t == cur_tick)
            .map(|&(_, ms)| ms);
        let burst_span_ms = first_cur_tick_ms.map_or(u64::MAX, |first_ms| {
            if now_ms >= first_ms {
                now_ms - first_ms
            } else {
                u64::MAX
            }
        });
        let burst_window_ok = active_recent_move && burst_span_ms < 45;
        let blatant_burst_hit = burst_window_ok && player.places_this_client_tick >= 6;
        let burst_hit = burst_window_ok && player.places_this_client_tick >= 5;

        let rate_window = if player.recent_place_events.len() >= 24 {
            let idx = player.recent_place_events.len() - 24;
            let (first_tick, first_ms) = player.recent_place_events[idx];
            let tick_span = cur_tick.saturating_sub(first_tick);
            let ms_span = now_ms.saturating_sub(first_ms);
            (tick_span <= 20 && now_ms >= first_ms && ms_span <= 1_050)
                .then_some((tick_span, ms_span))
        } else {
            None
        };

        if blatant_burst_hit {
            if player.last_fastplace_counted_tick != cur_tick {
                player.last_fastplace_counted_tick = cur_tick;
                player.fastplace_buffer = 1.5;
            }
            return Some(WorldFinding {
                check: CheckType::Scaffold,
                vl: 2.5,
                detail_en: format!(
                    "Scaffold (FastPlace-Burst) places={} in 1 client tick ({burst_span_ms}ms)",
                    player.places_this_client_tick
                ),
                detail_zh: format!(
                    "极速放置方块 FastPlace-Burst 单Tick放置 {} 个 ({burst_span_ms}ms)",
                    player.places_this_client_tick
                ),
                force_cancel: true,
            });
        } else if burst_hit {
            if player.last_fastplace_counted_tick != cur_tick {
                player.last_fastplace_counted_tick = cur_tick;
                player.fastplace_buffer += 1.5;
                if player.fastplace_buffer >= 3.0 {
                    player.fastplace_buffer = 1.5;
                    return Some(WorldFinding {
                        check: CheckType::Scaffold,
                        vl: 2.5,
                        detail_en: format!(
                            "Scaffold (FastPlace-Burst) places={} in 1 client tick ({burst_span_ms}ms)",
                            player.places_this_client_tick
                        ),
                        detail_zh: format!(
                            "极速放置方块 FastPlace-Burst 单Tick放置 {} 个 ({burst_span_ms}ms)",
                            player.places_this_client_tick
                        ),
                        force_cancel: true,
                    });
                }
            }
        } else if let Some((tick_span, ms_span)) = rate_window {
            if player.last_fastplace_counted_tick != cur_tick {
                player.last_fastplace_counted_tick = cur_tick;
                player.fastplace_buffer += 1.5;
                if player.fastplace_buffer >= 3.0 {
                    player.fastplace_buffer = 1.5;
                    return Some(WorldFinding {
                        check: CheckType::Scaffold,
                        vl: 2.0,
                        detail_en: format!(
                            "Scaffold (FastPlace-Rate) places=24 in {tick_span} client ticks ({ms_span}ms)"
                        ),
                        detail_zh: format!(
                            "持续高速放置方块 FastPlace-Rate {tick_span}t/{ms_span}ms 内放置 24 个"
                        ),
                        force_cancel: true,
                    });
                }
            }
        } else if advanced_tick && prev_count < 5 {
            player.fastplace_buffer = (player.fastplace_buffer - 0.25).max(0.0);
        }
    }

    // 7. Tower (Survival / Adventure, face == +Y directly beneath player's (x, z) footprint
    //    with verified vertical climb from `tower_start_y`).
    let tower_exempt = player.jump_amplifier > 0
        || player.levitation_amplifier > 0
        || player.kb_grace_ticks > 0
        || !player.pending_knockbacks.is_empty()
        || player.slime_grace_ticks > 0
        || player.pred_was_in_water
        || player.pred_was_in_ladder
        || player.timer_stall_grace_ticks > 0
        || player.is_flying
        || player.movement_exempt_ticks > 0
        || player.plugin_movement_exempt_ticks > 0
        || !player.has_received_movement;
    if !is_creative && face == 1 && !replacing_in_place {
        let under_footprint = player.location.x + 0.3 >= (placed_pos.x as f64)
            && player.location.x - 0.3 <= ((placed_pos.x + 1) as f64)
            && player.location.z + 0.3 >= (placed_pos.z as f64)
            && player.location.z - 0.3 <= ((placed_pos.z + 1) as f64)
            && (placed_pos.y as f64) <= player.location.y - 0.1
            && (placed_pos.y as f64) >= player.location.y - 2.5;
        if tower_exempt || !under_footprint {
            player.tower_last_pos = None;
            player.tower_streak = 0;
            player.tower_start_y = 0.0;
            player.tower_buffer = (player.tower_buffer - 0.5).max(0.0);
        } else {
            let max_pillar_span_ms = u64::from(player.tower_streak).saturating_mul(1500).max(2000);
            let continues_pillar = player.tower_last_pos.is_some_and(|prev| {
                prev.x == placed_pos.x
                    && prev.z == placed_pos.z
                    && prev.y.checked_add(1) == Some(placed_pos.y)
                    && now_ms.saturating_sub(player.tower_start_ms) <= max_pillar_span_ms
            });
            if continues_pillar {
                player.tower_last_pos = Some(placed_pos);
                player.tower_streak = player.tower_streak.saturating_add(1);
            } else {
                player.tower_last_pos = Some(placed_pos);
                player.tower_streak = 1;
                player.tower_start_tick = player.client_tick_counter;
                player.tower_start_ms = now_ms;
                player.tower_start_y = player.location.y;
            }

            if player.tower_streak >= 4 {
                let intervals = u64::from(player.tower_streak - 1);
                let dt_ticks = player
                    .client_tick_counter
                    .saturating_sub(player.tower_start_tick);
                let dt_ms = now_ms.saturating_sub(player.tower_start_ms);
                let actual_climb = player.location.y - player.tower_start_y
                    >= f64::from(player.tower_streak - 1) - 0.5
                    && (placed_pos.y as f64) <= player.location.y - 0.1;
                if actual_climb
                    && dt_ticks < intervals.saturating_mul(6)
                    && dt_ms < intervals.saturating_mul(270)
                {
                    player.tower_buffer += 1.0;
                    if player.tower_buffer >= 2.0 {
                        player.tower_buffer = 1.0;
                        return Some(WorldFinding {
                            check: CheckType::Scaffold,
                            vl: 2.5,
                            detail_en: format!(
                                "Scaffold (Tower) streak={} dt={}t/{}ms",
                                player.tower_streak, dt_ticks, dt_ms
                            ),
                            detail_zh: format!(
                                "异常极速搭高 Tower 连搭={} 用时={}t/{}ms",
                                player.tower_streak, dt_ticks, dt_ms
                            ),
                            force_cancel: true,
                        });
                    }
                } else {
                    player.tower_buffer = (player.tower_buffer - 0.5).max(0.0);
                }
            }
        }
    } else {
        player.tower_last_pos = None;
        player.tower_streak = 0;
        player.tower_start_y = 0.0;
        player.tower_buffer = (player.tower_buffer - 0.25).max(0.0);
    }

    // 8. Record committed bridging placement context (consumed by bridging rotation, contextual
    //    Blink, Eagle/AutoSneak, and SafeWalk checks).
    let feet_y = player.location.y.floor() as i32;
    if placed_pos.y <= feet_y {
        if player.last_bridge_place_tick > 0
            && player
                .client_tick_counter
                .saturating_sub(player.last_bridge_place_tick)
                > 60
        {
            player.eagle_samples.clear();
        }
        if now_ms.saturating_sub(player.last_bridge_place_ms) > 2_000 {
            player.recent_bridge_places = 0;
        }
        player.last_bridge_place_ms = now_ms;
        player.last_bridge_place_tick = player.client_tick_counter;
        player.recent_bridge_places = player.recent_bridge_places.saturating_add(1).min(20);
    }

    None
}

/// Tracks sneak/unsneak transitions around bridging placements to detect sub-human 1-tick robotic
/// `Eagle / AutoSneak` cheats (`>= 14` bridge cycles with `mean <= 1.25t`, `std < 0.15`, and
/// `>= 92%` identical `(sneak_dur, post_hold)` cadence), while keeping skilled 2-tick Ninja
/// bridgers strictly 0 FP.
///
/// Also clears `player.last_bed_occ_check` on every sneak toggle because sneaking changes eye height.
pub fn on_sneak_change_for_eagle(
    player: &mut PlayerCheckData,
    sneaking: bool,
) -> Option<WorldFinding> {
    player.last_bed_occ_check = None;

    if player.last_bridge_place_tick > 0
        && player
            .client_tick_counter
            .saturating_sub(player.last_bridge_place_tick)
            > 60
    {
        player.eagle_samples.clear();
    }

    if sneaking {
        player.last_sneak_start_tick = player.client_tick_counter;
        return None;
    }

    if player.exempt
        || player.exempt_ticks > 0
        || matches!(player.gamemode, GameMode::Creative | GameMode::Spectator)
        || !player.has_received_movement
        || player.client_tick_counter == 0
        || player.last_bridge_place_tick == 0
    {
        return None;
    }

    let cur_tick = player.client_tick_counter;
    if player.last_bridge_place_tick < player.last_sneak_start_tick
        || cur_tick < player.last_bridge_place_tick
        || cur_tick.saturating_sub(player.last_bridge_place_tick) > 6
    {
        return None;
    }

    let sneak_dur = cur_tick.saturating_sub(player.last_sneak_start_tick);
    if !(1..=12).contains(&sneak_dur) {
        return None;
    }
    let post_place_hold = cur_tick.saturating_sub(player.last_bridge_place_tick);

    while player.eagle_samples.len() >= EAGLE_SAMPLES_CAP {
        player.eagle_samples.pop_front();
    }
    player
        .eagle_samples
        .push_back((sneak_dur as u8, post_place_hold as u8));

    if player.eagle_samples.len() < 14 {
        return None;
    }

    let n = player.eagle_samples.len() as f64;
    let mut sum_s = 0.0;
    let mut sum_p = 0.0;
    for &(s, p) in &player.eagle_samples {
        sum_s += f64::from(s);
        sum_p += f64::from(p);
    }
    let mean_sneak_dur = sum_s / n;
    let mean_post_hold = sum_p / n;

    let mut var_s = 0.0;
    let mut var_p = 0.0;
    for &(s, p) in &player.eagle_samples {
        let ds = f64::from(s) - mean_sneak_dur;
        let dp = f64::from(p) - mean_post_hold;
        var_s += ds * ds;
        var_p += dp * dp;
    }
    let std_dev_sneak = (var_s / n).sqrt();
    let std_dev_post = (var_p / n).sqrt();

    let mut max_pair_count = 0usize;
    for &pair in &player.eagle_samples {
        let count = player.eagle_samples.iter().filter(|&&x| x == pair).count();
        if count > max_pair_count {
            max_pair_count = count;
        }
    }
    let dominant_pair_ratio = (max_pair_count as f64) / n;

    if mean_sneak_dur <= 1.25
        && std_dev_sneak < 0.15
        && std_dev_post < 0.15
        && dominant_pair_ratio >= 0.92
    {
        player.eagle_buffer += 1.0;
        if player.eagle_buffer >= 3.0 {
            player.eagle_buffer = 2.0;
            return Some(WorldFinding {
                check: CheckType::Scaffold,
                vl: 2.0,
                detail_en: format!(
                    "Scaffold (Eagle/AutoSneak) mean={mean_sneak_dur:.2}t std=({std_dev_sneak:.2},{std_dev_post:.2}) dom={dominant_pair_ratio:.2}"
                ),
                detail_zh: format!(
                    "自动蹲桥 Eagle/AutoSneak 均值={mean_sneak_dur:.2}t 离散=({std_dev_sneak:.2},{std_dev_post:.2}) 一致率={dominant_pair_ratio:.2}"
                ),
                force_cancel: false,
            });
        }
    } else {
        player.eagle_buffer = (player.eagle_buffer - 0.5).max(0.0);
    }

    None
}

/// Detects non-sneaking `SafeWalk` edge hard-clamps during active bridging (`>= 5` consecutive
/// abrupt stops `prev_horiz > 0.12 -> cur_horiz < 0.005` on position-carrying packets at the
/// `0.245..=0.305` block-edge overhang directly above a verified air drop-off without sneaking
/// or horizontal wall collision).
pub fn check_safewalk_edge_clamp(
    player: &mut PlayerCheckData,
    cache: &crate::collision::LocalWorldCache,
    has_position: bool,
    prev_horiz: f64,
    cur_horiz: f64,
    now_ms: u64,
) -> Option<WorldFinding> {
    if !has_position
        || cache.is_empty()
        || player.exempt
        || player.exempt_ticks > 0
        || matches!(player.gamemode, GameMode::Creative | GameMode::Spectator)
        || !player.has_received_movement
        || !prev_horiz.is_finite()
        || !cur_horiz.is_finite()
        || !player.location.x.is_finite()
        || !player.location.y.is_finite()
        || !player.location.z.is_finite()
    {
        return None;
    }

    let recently_sneaked =
        player.sneaking || now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 250;
    let actively_bridging = player.last_bridge_place_ms > 0
        && now_ms.saturating_sub(player.last_bridge_place_ms) <= 1500;
    if recently_sneaked || !actively_bridging || !player.location.on_ground {
        player.safewalk_edge_streak = 0;
        if !actively_bridging || recently_sneaked {
            player.safewalk_buffer = (player.safewalk_buffer - 0.25).max(0.0);
        }
        return None;
    }

    if player.pred_collided_horizontally {
        player.safewalk_edge_streak = 0;
        return None;
    }

    if prev_horiz > 0.12 && cur_horiz < 0.005 {
        let fx = player.location.x.rem_euclid(1.0);
        let fz = player.location.z.rem_euclid(1.0);
        let dist_x = fx.min(1.0 - fx);
        let dist_z = fz.min(1.0 - fz);
        let x_edge = (0.245..=0.305).contains(&dist_x);
        let z_edge = (0.245..=0.305).contains(&dist_z);

        let bx = player.location.x.floor() as i32;
        let below_y = (player.location.y - 0.05).floor() as i32;
        let bz = player.location.z.floor() as i32;

        // When overhanging a block edge by `0.245..=0.305` (vanilla `0.05`-step SafeWalk clamp),
        // the cell beneath the player's center `(bx, below_y, bz)` is an air drop-off while a
        // solid block across the clamped edge supports the player's trailing hitbox edge.
        let center_dropoff =
            !block::is_solid(cache.get_or_air(BlockPos::new(bx, below_y, bz)).block_id());
        let x_dropoff = if x_edge && center_dropoff {
            let support_x = if fx <= 0.5 {
                bx.saturating_sub(1)
            } else {
                bx.saturating_add(1)
            };
            let bz0 = (player.location.z - 0.31).floor() as i32;
            let bz1 = (player.location.z + 0.31).floor() as i32;
            (bz0..=bz1).any(|z| {
                block::is_solid(cache.get_or_air(BlockPos::new(support_x, below_y, z)).block_id())
            })
        } else {
            false
        };
        let z_dropoff = if z_edge && center_dropoff {
            let support_z = if fz <= 0.5 {
                bz.saturating_sub(1)
            } else {
                bz.saturating_add(1)
            };
            let bx0 = (player.location.x - 0.31).floor() as i32;
            let bx1 = (player.location.x + 0.31).floor() as i32;
            (bx0..=bx1).any(|x| {
                block::is_solid(cache.get_or_air(BlockPos::new(x, below_y, support_z)).block_id())
            })
        } else {
            false
        };
        let at_edge_overhang = x_dropoff || z_dropoff;

        if at_edge_overhang {
            player.safewalk_edge_streak = player.safewalk_edge_streak.saturating_add(1);
            if player.safewalk_edge_streak >= 5 {
                player.safewalk_buffer += 1.0;
                if player.safewalk_buffer >= 2.0 {
                    player.safewalk_buffer = 1.0;
                    return Some(WorldFinding {
                        check: CheckType::Scaffold,
                        vl: 2.0,
                        detail_en: format!(
                            "Scaffold (SafeWalk) streak={} overhang=({dist_x:.3},{dist_z:.3})",
                            player.safewalk_edge_streak
                        ),
                        detail_zh: format!(
                            "防掉落搭路 SafeWalk 连续边缘截停 streak={}",
                            player.safewalk_edge_streak
                        ),
                        force_cancel: false,
                    });
                }
            }
        } else {
            player.safewalk_edge_streak = 0;
            player.safewalk_buffer = (player.safewalk_buffer - 0.5).max(0.0);
        }
    }

    None
}

/// Evaluates a single [`PendingScaffoldPlace`] entry against post-placement eyes and look vector.
fn evaluate_pending_scaffold_entry(
    pending: &PendingScaffoldPlace,
    to: &Location,
    post_eyes: &[(f64, f64, f64)],
    post_look: (f64, f64, f64),
    to_crawling: bool,
    to_open_water_swim: bool,
) -> bool {
    let (nx, ny, nz) = pending.normal;
    let mut post_any_joint_ok = false;

    for &eye in post_eyes {
        let face_side = (eye.0 - pending.face_center.0) * f64::from(nx)
            + (eye.1 - pending.face_center.1) * f64::from(ny)
            + (eye.2 - pending.face_center.2) * f64::from(nz);

        let quad_eye = pending.face_aabb.closest_point(eye.0, eye.1, eye.2);
        let mut eye_dot = look_dot_to_point(eye, post_look, pending.face_center)
            .max(look_dot_to_point(eye, post_look, quad_eye));
        if !pending.check_face_side {
            eye_dot = eye_dot.max(look_dot_to_point(eye, post_look, pending.block_center));
        }

        let denom =
            post_look.0 * f64::from(nx) + post_look.1 * f64::from(ny) + post_look.2 * f64::from(nz);
        if denom.abs() > 1e-6 {
            let t = ((pending.face_center.0 - eye.0) * f64::from(nx)
                + (pending.face_center.1 - eye.1) * f64::from(ny)
                + (pending.face_center.2 - eye.2) * f64::from(nz))
                / denom;
            if t > 0.0 && t <= 8.0 {
                let hit = (
                    eye.0 + post_look.0 * t,
                    eye.1 + post_look.1 * t,
                    eye.2 + post_look.2 * t,
                );
                let quad_ray = pending.face_aabb.closest_point(hit.0, hit.1, hit.2);
                eye_dot = eye_dot.max(look_dot_to_point(eye, post_look, quad_ray));
            }
        }

        let face_side_ok = !pending.check_face_side || face_side >= pending.min_face_side;
        if eye_dot >= SCAFFOLD_MIN_DOT && face_side_ok {
            post_any_joint_ok = true;
            break;
        }
    }

    let to_below_feet = (pending.block_center.1.floor() as i32) < (to.y.floor() as i32);
    let pitch_ok = !(to_below_feet
        && !to_crawling
        && !to_open_water_swim
        && to.pitch < SCAFFOLD_BELOW_FEET_MIN_PITCH);

    post_any_joint_ok && pitch_ok
}

/// Evaluates and consumes all buffered [`PendingScaffoldPlace`] entries in
/// `player.pending_scaffold_places` (as well as any legacy `player.pending_scaffold_place`) on the
/// immediately following movement/look packet (within `200ms`), refunding `1.0` per passing billed
/// tick from `player.scaffold_angle_buffer` (Telly / Ninja / drag-click clutches).
///
/// Returns `true` if at least one pending placement tick was refunded.
pub fn verify_pending_scaffold_place(
    player: &mut PlayerCheckData,
    to: &Location,
    world: &str,
    blocks: &dyn BlockLookup,
    now_ms: u64,
) -> bool {
    if player.pending_scaffold_places.is_empty() {
        if let Some(legacy) = player.pending_scaffold_place.take() {
            player.pending_scaffold_places.push_back(legacy);
        } else {
            return false;
        }
    } else {
        player.pending_scaffold_place = None;
    }

    let recent_sneak_toggle = now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 250;
    let mut post_eyes = EyeList::new();
    push_pose_eyes_for_loc(
        &mut post_eyes,
        to,
        player.sneaking,
        recent_sneak_toggle,
        player.protocol_version,
        world,
        blocks,
    );

    let post_look = look_vector(to.yaw, to.pitch);
    let to_crawling = player.protocol_version >= 393
        && is_crawling_under_ceiling(world, to, blocks, player.protocol_version);
    let to_open_water_swim =
        player.protocol_version >= 393 && player.sprinting && player.pred_was_in_water;

    let mut any_refunded = false;
    let mut group_start_ms: Option<u64> = None;
    let mut group_all_ok = true;
    let mut group_any_unexpired_fail = false;

    let finalize_group = |all_ok: bool,
                          any_unexpired_fail: bool,
                          buf: &mut f64,
                          refunded: &mut bool| {
        if all_ok {
            *buf = (*buf - 1.0).max(0.0);
            *refunded = true;
        } else if any_unexpired_fail {
            // Post-look arrived within the confirmation window and still did not face the block:
            // confirm non-flick placement so repeated backwards Scaffold still flags cleanly.
            *buf = (*buf + 0.50).min(SCAFFOLD_ANGLE_BUFFER_LIMIT);
        }
    };

    while let Some(pending) = player.pending_scaffold_places.pop_front() {
        let same_group = group_start_ms.is_some_and(|start| {
            pending.placed_at_ms >= start && pending.placed_at_ms - start < 45
        });
        if !same_group {
            if group_start_ms.is_some() {
                finalize_group(
                    group_all_ok,
                    group_any_unexpired_fail,
                    &mut player.scaffold_angle_buffer,
                    &mut any_refunded,
                );
            }
            group_start_ms = Some(pending.placed_at_ms);
            group_all_ok = true;
            group_any_unexpired_fail = false;
        }

        let in_window = now_ms >= pending.placed_at_ms
            && now_ms - pending.placed_at_ms <= SCAFFOLD_POST_LOOK_WINDOW_MS;
        if !in_window {
            group_all_ok = false;
            continue;
        }

        if !evaluate_pending_scaffold_entry(
            &pending,
            to,
            post_eyes.as_slice(),
            post_look,
            to_crawling,
            to_open_water_swim,
        ) {
            group_all_ok = false;
            group_any_unexpired_fail = true;
        }
    }

    if group_start_ms.is_some() {
        finalize_group(
            group_all_ok,
            group_any_unexpired_fail,
            &mut player.scaffold_angle_buffer,
            &mut any_refunded,
        );
    }

    player.pending_scaffold_place = None;
    any_refunded
}

/// Integrates per-tick mining progress on each movement tick while an active dig
/// (`player.digging_target.is_some()`) is underway, matching vanilla Minecraft's `0.2x` airborne
/// and `0.2x` underwater speed penalties.
///
/// `in_water` should indicate eye submersion (vanilla `isInsideOfMaterial(WATER)`), not shallow
/// ankle-deep water.
#[inline]
pub fn tick_active_dig_progress(player: &mut PlayerCheckData, on_ground: bool, in_water: bool) {
    if player.digging_target.is_none() && player.digging_start_ms.is_none() {
        return;
    }
    player.dig_total_ticks = player.dig_total_ticks.saturating_add(1);
    if !on_ground {
        player.dig_airborne_ticks = player.dig_airborne_ticks.saturating_add(1);
        player.dig_saw_airborne = true;
    }
    if in_water {
        player.dig_saw_water = true;
    }
    player.dig_accum_progress += if on_ground && !in_water { 1.0 } else { 0.2 };
}

/// Evaluates `PlayerDigging` packets (`START`, `CANCEL`, `FINISH`) against `BadPackets` and
/// exact vanilla tick-based `FastBreak` / `Nuker` checks (assuming `has_aqua_affinity = false`).
///
/// **Call ordering with [`check_bedfucker`]**: when `block_id == block::BED` (`26`), call
/// [`check_bedfucker`] BEFORE `check_fastbreak_dig` on both `START` and `FINISH` so bed-specific
/// LOS continuity state is read prior to `FINISH` dig-state cleanup.
///
/// **Perf invariant**: `dig_status::CANCEL (1)` performs **zero** `blocks.get_block()` queries.
#[allow(clippy::too_many_arguments)]
pub fn check_fastbreak_dig(
    player: &mut PlayerCheckData,
    world: &str,
    pos: BlockPos,
    status: u8,
    face: u8,
    held_item_id: Option<i16>,
    efficiency_level: u8,
    blocks: &dyn BlockLookup,
    now_ms: u64,
    current_tick: u64,
) -> Vec<WorldFinding> {
    check_fastbreak_dig_ext(
        player,
        world,
        pos,
        status,
        face,
        held_item_id,
        efficiency_level,
        false,
        blocks,
        now_ms,
        current_tick,
    )
}

/// Extended variant of [`check_fastbreak_dig`] accepting explicit `has_aqua_affinity` status.
#[allow(clippy::too_many_arguments)]
pub fn check_fastbreak_dig_ext(
    player: &mut PlayerCheckData,
    world: &str,
    pos: BlockPos,
    status: u8,
    face: u8,
    held_item_id: Option<i16>,
    efficiency_level: u8,
    has_aqua_affinity: bool,
    blocks: &dyn BlockLookup,
    now_ms: u64,
    current_tick: u64,
) -> Vec<WorldFinding> {
    let mut findings = Vec::new();
    player.last_seen_now_ms = player.last_seen_now_ms.max(now_ms);

    // 1. Validate digging status & face (allow status 6 = SwapOffhand, status 7 = 26.1+ STAB).
    let max_valid_status = if player.protocol_version >= 774 {
        dig_status::STAB
    } else {
        dig_status::SWAP_ITEM_WITH_OFFHAND
    };
    if status > max_valid_status || (status <= dig_status::FINISH && face > 5) {
        if !player.exempt {
            findings.push(WorldFinding {
                check: CheckType::BadPackets,
                vl: 2.0,
                detail_en: format!("Invalid digging packet status={status} face={face}"),
                detail_zh: format!("非法挖掘包 status={status} face={face}"),
                force_cancel: true,
            });
        }
        return findings;
    }
    if status > dig_status::FINISH
        || player.world.as_ref() != world
        || player.gamemode == GameMode::Spectator
    {
        return findings;
    }

    // 2. Fast path for CANCEL (1): strictly ZERO `blocks.get_block()` queries!
    if status == dig_status::CANCEL {
        player.last_bed_occ_check = None;
        if player.gamemode != GameMode::Creative && player.digging_target == Some(pos) {
            player.last_cancelled_dig = Some((pos, now_ms));
            clear_all_dig_state(player);
        }
        return findings;
    }

    let target_state = blocks.get_block(world, pos);
    let block_id = target_state.block_id();
    let is_creative = player.gamemode == GameMode::Creative;
    let pending_tp = player.pending_teleport.is_some() && player.pending_teleport_ticks > 0;

    // 3. Candidate eyes & block-AABB reach validation on both START & FINISH.
    let eyes = build_interaction_eyes(player, world, blocks, now_ms);
    let block_aabb = Aabb::from_block_pos(pos);
    let dig_aabb_dist = eyes
        .as_slice()
        .iter()
        .map(|eye| block_aabb.distance_to_point(eye.0, eye.1, eye.2))
        .fold(f64::INFINITY, f64::min);

    if is_creative {
        if !player.exempt && player.exempt_ticks == 0 && !pending_tp && dig_aabb_dist > CREATIVE_DIG_REACH
        {
            findings.push(WorldFinding {
                check: CheckType::FastBreak,
                vl: 3.0,
                detail_en: format!(
                    "Creative block break reach id={block_id} dist={dig_aabb_dist:.2} > {CREATIVE_DIG_REACH:.2}"
                ),
                detail_zh: format!(
                    "创造模式超距挖掘方块 id={block_id} 距离={dig_aabb_dist:.2} > {CREATIVE_DIG_REACH:.2}"
                ),
                force_cancel: true,
            });
        }
        return findings;
    }

    if status == dig_status::START {
        // Record START state even during grace ticks so finishing after grace expiry never FPs.
        let eyes_in_water_now = is_eyes_in_water(
            world,
            &player.location,
            player.sneaking,
            player.protocol_version,
            blocks,
        );
        player.digging_start_ms = Some(now_ms);
        player.digging_target = Some(pos);
        player.digging_block_id = Some(block_id);
        player.dig_start_client_tick = Some(player.client_tick_counter);
        player.haste_at_dig_start = player.haste_amplifier;
        player.mining_fatigue_at_dig_start = if player.mining_fatigue_amplifier > 0
            && now_ms >= player.mining_fatigue_active_after_ms
        {
            player.mining_fatigue_amplifier
        } else {
            0
        };
        player.dig_saw_airborne = !player.location.on_ground;
        player.dig_saw_water = eyes_in_water_now;
        player.dig_airborne_ticks = 0;
        player.dig_total_ticks = 0;
        player.dig_accum_progress = 0.0;
        if block_id != block::BED {
            clear_bed_dig_state(player);
        }
        if player.dig_start_defense_pos != Some(pos) {
            clear_defense_dig_state(player);
        }

        if player.exempt || player.exempt_ticks > 0 {
            return findings;
        }

        let horiz_leeway = if player.prev_horiz_disp.is_finite() {
            player.prev_horiz_disp.clamp(0.0, 0.8)
        } else {
            0.0
        };
        let start_reach_cap = SURVIVAL_DIG_REACH + horiz_leeway + 0.35;
        if !pending_tp && dig_aabb_dist > start_reach_cap {
            findings.push(WorldFinding {
                check: CheckType::FastBreak,
                vl: 3.0,
                detail_en: format!(
                    "Block break reach id={block_id} dist={dig_aabb_dist:.2} > {start_reach_cap:.2}"
                ),
                detail_zh: format!(
                    "超距挖掘方块 id={block_id} 距离={dig_aabb_dist:.2} > {start_reach_cap:.2}"
                ),
                force_cancel: true,
            });
            // Preserve the START timestamp so a subsequent valid-reach FINISH evaluates timing
            // against it instead of falsely firing FastBreak (No-START).
            player.last_ignored_dig_start = Some((pos, now_ms));
            clear_fastbreak_dig_state(player, block_id != block::BED);
        }
        return findings;
    }

    // status == dig_status::FINISH
    player.last_bed_occ_check = None;
    if player.exempt || player.exempt_ticks > 0 {
        clear_fastbreak_dig_state(player, block_id != block::BED);
        return findings;
    }

    // Reach check on FINISH.
    if !pending_tp && dig_aabb_dist > SURVIVAL_DIG_REACH {
        findings.push(WorldFinding {
            check: CheckType::FastBreak,
            vl: 3.0,
            detail_en: format!(
                "Block break reach id={block_id} dist={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2}"
            ),
            detail_zh: format!(
                "超距挖掘方块 id={block_id} 距离={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2}"
            ),
            force_cancel: true,
        });
        clear_fastbreak_dig_state(player, block_id != block::BED);
        return findings;
    }

    // Unbreakable block check (bedrock, barrier, portals, liquids, etc.).
    let block_swapped_mid_dig = player.digging_target == Some(pos)
        && player.digging_block_id.is_some_and(|id| id != block_id);
    let hardness = block_hardness(block_id);
    if hardness < 0.0 {
        if !block_swapped_mid_dig {
            findings.push(WorldFinding {
                check: CheckType::FastBreak,
                vl: 3.0,
                detail_en: format!("Attempted to break unbreakable block id={block_id}"),
                detail_zh: format!("尝试破坏不可破坏方块 id={block_id}"),
                force_cancel: true,
            });
        }
        clear_fastbreak_dig_state(player, block_id != block::BED);
        return findings;
    }

    // Effective Haste & Mining Fatigue:
    // - Haste takes max(START, FINISH) for zero FP when Haste activates or expires mid-dig.
    // - Mining Fatigue takes min(START, active FINISH) so neither mid-dig BedWars traps
    //   (within RTT + 150ms) nor expiring Mining Fatigue can retroactively false-flag.
    let effective_haste = player.haste_at_dig_start.max(player.haste_amplifier);
    let cur_fatigue_active = if player.mining_fatigue_amplifier > 0
        && now_ms >= player.mining_fatigue_active_after_ms
    {
        player.mining_fatigue_amplifier
    } else {
        0
    };
    let effective_fatigue = player.mining_fatigue_at_dig_start.min(cur_fatigue_active);
    let haste_raw = effective_haste.checked_sub(1);
    let fatigue_raw = effective_fatigue.checked_sub(1);

    let mut matched_from_ignored_start = false;
    let matched_start = match (player.digging_start_ms, player.digging_target) {
        (Some(start_ms), Some(start_pos)) if start_pos == pos => Some(start_ms),
        _ => match player.last_ignored_dig_start {
            Some((ipos, ts)) if ipos == pos && now_ms.saturating_sub(ts) <= 30_000 => {
                player.last_ignored_dig_start = None;
                matched_from_ignored_start = true;
                Some(ts)
            }
            _ => None,
        },
    };

    let movement_active = player.has_received_movement
        && player
            .last_move_packet_ms
            .is_some_and(|m| now_ms.saturating_sub(m) <= 250);

    // Compute elapsed wall-clock ms & elapsed client ticks (if START matched).
    let (wall_elapsed, elapsed_client_ticks, moved_during_dig, stationary_sparse_ticks) =
        if let Some(start_ms) = matched_start {
            let wall = now_ms.saturating_sub(start_ms);
            let raw_client_ticks = if matched_from_ignored_start {
                0
            } else {
                player
                    .dig_start_client_tick
                    .map(|st| player.client_tick_counter.saturating_sub(st))
                    .unwrap_or(0)
            };
            let moved = player
                .last_move_packet_ms
                .is_some_and(|m| m > start_ms && m <= now_ms);
            let wall_ticks = wall / 50;
            let wall_ticks_f = (wall as f64) / 50.0;
            // On MC 1.9+ (`protocol_version >= 107`), stationary clients only transmit 1 movement
            // packet per 20 ticks (`raw_client_ticks = 1` across a 14-tick break). Do not treat
            // sparse `raw_client_ticks` as authoritative; fall back to `wall_ticks` + RTT jitter margin.
            let sparse = !matched_from_ignored_start
                && player.protocol_version >= 107
                && (raw_client_ticks as f64) < (wall_ticks_f / 2.0).max(2.0);
            let ticks = if movement_active && raw_client_ticks > 0 && !sparse {
                // Allow up to 300ms (6 ticks) of TCP burst cushion above wall time, tightening to
                // +3 ticks when wall time is tiny (< 100ms) to stop dummy packet-spam FastBreak.
                let cushion = if wall < 100 { 3 } else { 6 };
                raw_client_ticks.min(wall_ticks + cushion)
            } else if sparse {
                let rtt_jitter_ticks = if wall_ticks >= 4 {
                    (effective_ping_ms(player, 100) / 100).clamp(1, 2)
                } else if wall_ticks >= 2 {
                    1
                } else {
                    0
                };
                wall_ticks.saturating_add(rtt_jitter_ticks)
            } else {
                wall_ticks
            };
            (wall, ticks, moved, sparse)
        } else {
            (0, 0, false, false)
        };

    // Determine exact vanilla expected break duration using per-tick airborne/water progress
    // integration when movement ticks were observed during the dig, falling back to legacy
    // sustained airborne/water checks when `dig_total_ticks == 0` (no intervening move ticks).
    let eyes_in_water_now = is_eyes_in_water(
        world,
        &player.location,
        player.sneaking,
        player.protocol_version,
        blocks,
    );
    let sustained_in_water = matched_start.is_some_and(|start_ms| {
        !matched_from_ignored_start
            && eyes_in_water_now
            && player.dig_saw_water
            && !has_dry_eye_sample_during(player, world, blocks, start_ms, now_ms)
    });
    let use_tick_integration =
        matched_start.is_some() && !matched_from_ignored_start && player.dig_total_ticks > 0;

    let (expected_ticks, effective_on_ground, effective_in_water, integrated_avg_rate) =
        if use_tick_integration {
            let grounded_ticks = player
                .dig_total_ticks
                .saturating_sub(player.dig_airborne_ticks);
            let airborne_only_accum =
                f64::from(grounded_ticks) + 0.2 * f64::from(player.dig_airborne_ticks);
            let base_accum = if has_aqua_affinity {
                airborne_only_accum
            } else if player.dig_accum_progress > 0.0 {
                player.dig_accum_progress
            } else if sustained_in_water {
                airborne_only_accum * 0.2
            } else {
                airborne_only_accum
            };
            // On MC 1.9+ (`protocol_version >= 107`), standing still after jumping suppresses
            // movement packets (1 per 20 ticks), leaving stationary grounded ticks untracked in
            // `dig_total_ticks`. Credit those untracked ticks at the player's current steady rate
            // so jump-2-ticks-then-stand-still never deflates `avg_rate` into a FastBreak FP.
            let missing = if stationary_sparse_ticks || player.protocol_version >= 107 {
                elapsed_client_ticks.saturating_sub(u64::from(player.dig_total_ticks))
            } else {
                0
            };
            let steady_rate = if player.location.on_ground
                && (!eyes_in_water_now || has_aqua_affinity)
            {
                1.0
            } else {
                0.2
            };
            let total_ticks = f64::from(player.dig_total_ticks) + (missing as f64);
            let accum = base_accum + (missing as f64) * steady_rate;
            let avg_rate = (accum / total_ticks).clamp(0.2, 1.0);
            let base_grounded_ticks = compute_expected_break_ticks(
                block_id,
                held_item_id,
                efficiency_level,
                effective_haste,
                effective_fatigue,
                true,
                false,
                has_aqua_affinity,
            );
            // If grounded mining is instant (`0` ticks) on a non-zero hardness block (e.g.
            // Wool + Shears Eff V) yet 100% of tracked ticks were penalized (`avg_rate <= 0.2`),
            // compute the penalized tick count directly so pure-airborne instant cheats still flag.
            if base_grounded_ticks == 0 && hardness > 0.0 && avg_rate <= 0.2001 {
                let penalized_ticks = compute_expected_break_ticks(
                    block_id,
                    held_item_id,
                    efficiency_level,
                    effective_haste,
                    effective_fatigue,
                    false,
                    false,
                    has_aqua_affinity,
                );
                (penalized_ticks, false, false, 1.0)
            } else {
                (base_grounded_ticks, true, false, avg_rate)
            }
        } else {
            let fully_airborne_legacy = matched_start.is_some_and(|start_ms| {
                !matched_from_ignored_start
                    && !player.location.on_ground
                    && player.dig_saw_airborne
                    && !has_grounded_sample_during(player, start_ms, now_ms)
                    && (!moved_during_dig
                        || u64::from(player.air_ticks) >= elapsed_client_ticks.saturating_sub(1))
            });
            let eff_ground = !fully_airborne_legacy;
            let eff_water = sustained_in_water;
            let ticks = compute_expected_break_ticks(
                block_id,
                held_item_id,
                efficiency_level,
                effective_haste,
                effective_fatigue,
                eff_ground,
                eff_water,
                has_aqua_affinity,
            );
            (ticks, eff_ground, eff_water, 1.0)
        };

    let is_instant_for_timing = if hardness == 0.0 {
        true
    } else if let Some(item_id) = held_item_id {
        is_vanilla_instant_break(
            block_id,
            item_id,
            efficiency_level,
            haste_raw,
            fatigue_raw,
            effective_on_ground,
            effective_in_water && !has_aqua_affinity,
        )
    } else {
        expected_ticks == 0
    };

    // For Nuker, unknown tool (`None`) only exempts 0-hardness instant blocks (preserving 3-wool
    // Nuker detection when tool is omitted), whereas known Shears+Eff V / Haste II instant breaks
    // are cleanly exempted.
    let is_instant_for_nuker = if hardness == 0.0 {
        true
    } else if let Some(item_id) = held_item_id {
        is_vanilla_instant_break(
            block_id,
            item_id,
            efficiency_level,
            haste_raw,
            fatigue_raw,
            effective_on_ground,
            effective_in_water && !has_aqua_affinity,
        )
    } else {
        false
    };

    let mut flagged_or_buffered = false;

    // 4. Nuker Check: >= 3 non-instant blocks in 1 client tick, or wall-time burst without WiFi
    //    TCP coalescing pause credit (`timer_pause_credit_ms`).
    if !is_instant_for_nuker {
        if now_ms.saturating_sub(player.last_dig_finish_ms) >= 45 {
            player.blocks_broken_this_client_tick = 0;
        }
        let broken_count = if movement_active {
            if player.last_dig_client_tick == player.client_tick_counter {
                player.blocks_broken_this_client_tick += 1;
            } else {
                player.last_dig_client_tick = player.client_tick_counter;
                player.blocks_broken_this_client_tick = 1;
            }
            player.blocks_broken_this_client_tick
        } else {
            if player.last_dig_tick == current_tick {
                player.blocks_broken_this_tick += 1;
            } else {
                player.last_dig_tick = current_tick;
                player.blocks_broken_this_tick = 1;
            }
            player.blocks_broken_this_tick
        };
        player.last_dig_finish_ms = now_ms;

        player.recent_dig_finishes_ms.push_back(now_ms);
        while let Some(&front) = player.recent_dig_finishes_ms.front() {
            if now_ms.saturating_sub(front) > 50 {
                player.recent_dig_finishes_ms.pop_front();
            } else {
                break;
            }
        }
        while player.recent_dig_finishes_ms.len() > 16 {
            player.recent_dig_finishes_ms.pop_front();
        }
        let wall_burst_count = player.recent_dig_finishes_ms.len() as u32;
        let wall_burst_span_ms = player
            .recent_dig_finishes_ms
            .front()
            .map_or(u64::MAX, |&front| now_ms.saturating_sub(front));

        let has_pause_credit = player.timer_pause_credit_ms > 0.0
            && (player.timer_pause_credit_expires_ms == 0
                || now_ms <= player.timer_pause_credit_expires_ms);
        // Same-tick burst: >= 3 FINISH packets in 1 client tick (without intervening moves), or
        // >= 3 in 1 server tick when movement is inactive and no WiFi TCP stall credit is active.
        let same_tick_burst = if movement_active {
            player.blocks_broken_this_client_tick >= 3
        } else {
            !has_pause_credit && broken_count >= 3
        };
        // Wall-time burst: exempt whenever WiFi TCP stall pause credit is active; require >= 5
        // inside 50ms (or >= 4 within <= 15ms) with no pause credit so 3-tick TCP coalescing never
        // cancels legitimate rapid breaks.
        let wall_burst_nuker = !has_pause_credit
            && (wall_burst_count >= 5 || (wall_burst_count >= 4 && wall_burst_span_ms <= 15));

        if player.timer_stall_grace_ticks == 0 && (same_tick_burst || wall_burst_nuker) {
            flagged_or_buffered = true;
            let burst_n = broken_count.max(wall_burst_count);
            findings.push(WorldFinding {
                check: CheckType::FastBreak,
                vl: 4.0,
                detail_en: format!(
                    "Nuker burst broke {burst_n} blocks in 1 tick (tick={current_tick})"
                ),
                detail_zh: format!(
                    "范围秒挖 单Tick破坏 {burst_n} 个方块 (tick={current_tick})"
                ),
                force_cancel: true,
            });
        }
    }

    // 5. No-START Check & Exact Vanilla Break-Time Check.
    // Note: when `held_item_id` is omitted (`None`), only true 0-hardness blocks exempt No-START
    // (preventing wool/bed No-START bypasses while still honoring known Eff V / Haste II tools).
    let is_instant_for_no_start = if held_item_id.is_some() {
        is_instant_for_timing
    } else {
        hardness == 0.0
    };
    if !block_swapped_mid_dig {
        if matched_start.is_some() && !is_instant_for_timing {
            // In vanilla MC, tick 0 applies damage on START, so FINISH is legitimately sent after
            // `expected_ticks - 1` grounded-equivalent ticks (`base_vanilla_elapsed / avg_rate`).
            let base_vanilla_elapsed = u64::from(expected_ticks.saturating_sub(1));
            let vanilla_elapsed_ticks = if integrated_avg_rate < 0.999_999 {
                ((base_vanilla_elapsed as f64) / integrated_avg_rate).round() as u64
            } else {
                base_vanilla_elapsed
            };
            if vanilla_elapsed_ticks >= 2 && player.timer_stall_grace_ticks == 0 {
                let max_ratio = if stationary_sparse_ticks {
                    fastbreak_max_ratio(vanilla_elapsed_ticks).min(0.85)
                } else {
                    fastbreak_max_ratio(vanilla_elapsed_ticks)
                };
                let expected_ms = vanilla_elapsed_ticks.saturating_mul(50);
                let tick_threshold = ((vanilla_elapsed_ticks as f64) * max_ratio).floor() as u64;
                let ms_threshold = ((expected_ms as f64) * max_ratio - 50.0).max(0.0) as u64;

                if elapsed_client_ticks < tick_threshold && wall_elapsed < ms_threshold {
                    flagged_or_buffered = true;
                    let tick_ratio =
                        (elapsed_client_ticks as f64) / (vanilla_elapsed_ticks as f64);
                    let ms_ratio = (wall_elapsed as f64) / (expected_ms.max(1) as f64);
                    let ratio = tick_ratio.max(ms_ratio);

                    if ratio < FASTBREAK_BLATANT_RATIO {
                        player.fastbreak_buffer = 0.0;
                        findings.push(WorldFinding {
                            check: CheckType::FastBreak,
                            vl: 3.5,
                            detail_en: format!(
                                "Blatant FastBreak id={block_id} ticks={elapsed_client_ticks}/{vanilla_elapsed_ticks} ms={wall_elapsed}/{expected_ms} (ratio={ratio:.2})"
                            ),
                            detail_zh: format!(
                                "极速破坏方块 id={block_id} 用时 {wall_elapsed}ms ({elapsed_client_ticks}t) < 预期 {expected_ms}ms ({vanilla_elapsed_ticks}t)"
                            ),
                            force_cancel: true,
                        });
                    } else {
                        player.fastbreak_buffer += 1.0;
                        if player.fastbreak_buffer >= FASTBREAK_BUFFER_LIMIT {
                            player.fastbreak_buffer = 1.0;
                            findings.push(WorldFinding {
                                check: CheckType::FastBreak,
                                vl: 2.5,
                                detail_en: format!(
                                    "FastBreak id={block_id} ticks={elapsed_client_ticks}/{vanilla_elapsed_ticks} ms={wall_elapsed}/{expected_ms} (ratio={ratio:.2})"
                                ),
                                detail_zh: format!(
                                    "破坏方块过快 id={block_id} 用时 {wall_elapsed}ms ({elapsed_client_ticks}t) < 预期 {expected_ms}ms ({vanilla_elapsed_ticks}t)"
                                ),
                                force_cancel: true,
                            });
                        }
                    }
                }
            }
        } else if matched_start.is_none() && !is_instant_for_no_start && hardness >= 0.2 {
            // Finished breaking a non-instant block without a matching START at `pos`.
            flagged_or_buffered = true;
            let trigger_no_start = if hardness >= 1.5 {
                true
            } else {
                player.fastbreak_buffer += 1.0;
                if player.fastbreak_buffer >= FASTBREAK_BUFFER_LIMIT {
                    player.fastbreak_buffer = 1.0;
                    true
                } else {
                    false
                }
            };
            if trigger_no_start {
                findings.push(WorldFinding {
                    check: CheckType::FastBreak,
                    vl: 2.5,
                    detail_en: format!("Broke block without sending START_DIGGING id={block_id}"),
                    detail_zh: format!("未发送开始挖掘即破坏方块 id={block_id}"),
                    force_cancel: true,
                });
            }
        }
    }

    if !flagged_or_buffered {
        player.fastbreak_buffer = (player.fastbreak_buffer - 0.5).max(0.0);
    }

    if block_id != block::BED
        && player.digging_target == Some(pos)
        && findings.iter().any(|f| f.force_cancel)
    {
        player.last_cancelled_dig_finish = Some((pos, now_ms));
    }
    clear_fastbreak_dig_state(player, block_id != block::BED);
    findings
}

/// Evaluates Bed (`block_id == 26`) digging packets (`START` and `FINISH`) for `BedFucker`:
///
/// - Survival reach (`> 5.2`)
/// - 3D multi-box occlusion across 47 bed hitbox points via
///   [`crate::collision::segment_blocked_by_3d_boxes`] (stone, wood, endstone, wool, obsidian,
///   glass, stained glass, stairs, slabs, chests, walls, fences, closed doors)
/// - Fail-closed when all candidate eyes lie inside solid blocks (fixes `eyes.is_empty()` bypass)
/// - Look-vector facing check (`dot > -0.15`) for exposed beds
/// - `START -> FINISH` LOS continuity with walk-behind-old-wall invalidation (`> 1.5` blocks away
///   from `START` location behind a pre-existing solid wall)
/// - Zero double-VL on `FINISH` when `START` already charged VL for the same bed (emits
///   `vl = 0.0, force_cancel = true`).
/// - Per-tick `FullySealed`-only dedup cache invalidated on `< 40ms` expiry, sneak toggle, reach
///   violation, `CANCEL`/`FINISH`, or any recent world place/break within Chebyshev distance `<= 2`.
#[allow(clippy::too_many_arguments)]
pub fn check_bedfucker<FP, FB>(
    player: &mut PlayerCheckData,
    world: &str,
    pos: BlockPos,
    status: u8,
    blocks: &dyn BlockLookup,
    recent_world_places: FP,
    recent_world_breaks: FB,
    now_ms: u64,
) -> Option<WorldFinding>
where
    FP: Fn(BlockPos) -> Option<u64>,
    FB: Fn(BlockPos) -> Option<u64>,
{
    if status == dig_status::CANCEL {
        player.last_bed_occ_check = None;
        return None;
    }
    if (status != dig_status::START && status != dig_status::FINISH)
        || player.world.as_ref() != world
        || matches!(player.gamemode, GameMode::Creative | GameMode::Spectator)
    {
        return None;
    }

    let state = blocks.get_block(world, pos);
    if state.block_id() != block::BED {
        return None;
    }

    player.last_seen_now_ms = player.last_seen_now_ms.max(now_ms);
    let pending_tp = player.pending_teleport.is_some() && player.pending_teleport_ticks > 0;
    if pending_tp {
        player.last_bed_occ_check = None;
        if status == dig_status::START {
            player.dig_start_bed_pos = Some(pos);
            player.dig_start_bed_los_clear = false;
            player.dig_start_bed_flagged = false;
        } else {
            clear_bed_dig_state(player);
        }
        return None;
    }

    let eff_ping_ms = effective_ping_ms(player, 100);
    let recent_grace_ms = eff_ping_ms + 250;

    // Coarse reach guard: skip 1,536-cell `RaycastWorldCache` sampling (and dedup) on blatant > 12-block reach.
    let coarse_far = !player.location.x.is_finite()
        || !player.location.y.is_finite()
        || !player.location.z.is_finite()
        || (player.location.x - (f64::from(pos.x) + 0.5)).abs() > 12.0
        || (player.location.y - (f64::from(pos.y) + 0.5)).abs() > 12.0
        || (player.location.z - (f64::from(pos.z) + 0.5)).abs() > 12.0;

    // Per-tick dedup for repeated `START` packets hitting the same `FullySealed` bed on the same
    // client tick (< 40ms wall-clock, identical sneak pose, and zero nearby block breaks/places
    // within Chebyshev distance <= 2 since caching). NEVER caches `Exposed` or `PeepholeAligned`.
    let dedup_fully_sealed = !coarse_far
        && status == dig_status::START
        && player.has_received_movement
        && player.client_tick_counter > 0
        && player.last_bed_occ_check.is_some_and(
            |(cached_tick, cached_ms, cached_sneaking, cached_pos, cached_status)| {
                cached_tick == player.client_tick_counter
                    && now_ms >= cached_ms
                    && now_ms - cached_ms < 40
                    && cached_sneaking == player.sneaking
                    && cached_pos == pos
                    && cached_status == status
                    && !has_recent_world_change_near(
                        pos,
                        cached_ms,
                        &recent_world_places,
                        &recent_world_breaks,
                    )
            },
        );

    if dedup_fully_sealed {
        // Run reach validation BEFORE the dedup early return.
        let reach_eyes = build_interaction_eyes(player, world, blocks, now_ms);
        let bed_block_aabb = Aabb::from_block_pos(pos);
        let dig_aabb_dist = reach_eyes
            .as_slice()
            .iter()
            .map(|eye| bed_block_aabb.distance_to_point(eye.0, eye.1, eye.2))
            .fold(f64::INFINITY, f64::min);

        let can_push_hist = player
            .position_history
            .back()
            .is_none_or(|b| now_ms >= b.timestamp_ms);
        if can_push_hist {
            player.push_position_sample(world, player.location, now_ms);
        }
        player.digging_start_ms = Some(now_ms);
        player.dig_start_bed_pos = Some(pos);
        player.dig_start_bed_flagged = false;
        player.pending_bed_break = None;

        if dig_aabb_dist > SURVIVAL_DIG_REACH {
            player.dig_start_bed_los_clear = false;
            player.last_bed_occ_check = None;
            if player.exempt || player.exempt_ticks > 0 {
                return None;
            }
            player.dig_start_bed_flagged = true;
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 3.0,
                detail_en: format!(
                    "Bed break reach dist={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2} ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!(
                    "超距挖掘床 距离={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2} ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                force_cancel: true,
            });
        }

        let recent_adj_cancel_dig = player.last_cancelled_dig.is_some_and(|(cpos, ts)| {
            now_ms.saturating_sub(ts) <= eff_ping_ms + 250 && chebyshev_dist(cpos, pos) <= 1
        }) || player.last_cancelled_dig_finish.is_some_and(|(cpos, ts)| {
            now_ms.saturating_sub(ts) <= eff_ping_ms + 300 && chebyshev_dist(cpos, pos) <= 2
        });
        player.dig_start_bed_los_clear = recent_adj_cancel_dig;

        if player.exempt || player.exempt_ticks > 0 {
            return None;
        }
        if !recent_adj_cancel_dig {
            player.dig_start_bed_flagged = true;
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 2.5,
                detail_en: format!(
                    "Attempted to dig bed without line of sight ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!("无视线尝试挖掘床 ({},{},{})", pos.x, pos.y, pos.z),
                force_cancel: true,
            });
        }
        return None;
    }

    // Sample the union of `bed_pos ± 2` (covers `bed ± 1` encasing blocks + their `±1` neighbor
    // lookups for stairs/fences/chests/doors) and `{location, prev_location, pred_loc} ± 1` ONCE
    // into a 3 KB stack `RaycastWorldCache` (1,536 cells -> 1 `sample_box` call total) and wrap
    // with `OverlayCacheLookup` for `build_interaction_eyes` and ALL START/FINISH occlusion checks.
    let cache = if coarse_far {
        RaycastWorldCache::empty()
    } else {
        sample_raycast_cache_for_target(player, pos, 2, 1, 2, blocks, world)
    };
    let overlay = OverlayCacheLookup {
        cache: &cache,
        fallback: blocks,
    };
    let cached_blocks: &dyn BlockLookup = if coarse_far { blocks } else { &overlay };

    // Candidate eyes for reach (includes standing/sneak/crawl/prev/pred).
    let reach_eyes = build_interaction_eyes(player, world, cached_blocks, now_ms);
    let bed_block_aabb = Aabb::from_block_pos(pos);
    let dig_aabb_dist = reach_eyes
        .as_slice()
        .iter()
        .map(|eye| bed_block_aabb.distance_to_point(eye.0, eye.1, eye.2))
        .fold(f64::INFINITY, f64::min);

    if status == dig_status::START {
        // Record the player's START position in `position_history` (monotonic timestamp guard) so
        // FINISH can always measure walk-behind-old-wall displacement accurately.
        let can_push_hist = player
            .position_history
            .back()
            .is_none_or(|b| now_ms >= b.timestamp_ms);
        if can_push_hist {
            player.push_position_sample(world, player.location, now_ms);
        }
        player.digging_start_ms = Some(now_ms);
        player.dig_start_bed_pos = Some(pos);
        player.dig_start_bed_flagged = false;
        player.pending_bed_break = None;

        if dig_aabb_dist > SURVIVAL_DIG_REACH {
            player.dig_start_bed_los_clear = false;
            player.last_bed_occ_check = None;
            if player.exempt || player.exempt_ticks > 0 {
                return None;
            }
            player.dig_start_bed_flagged = true;
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 3.0,
                detail_en: format!(
                    "Bed break reach dist={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2} ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!(
                    "超距挖掘床 距离={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2} ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                force_cancel: true,
            });
        }

        let start_vis = classify_bed_visibility_3d(
            player,
            world,
            pos,
            now_ms,
            cached_blocks,
            &recent_world_places,
            true,
            |ts| within_window(now_ms, ts, recent_grace_ms),
        );
        // Cache `FullySealed` ONLY (never `Exposed` or `PeepholeAligned`).
        if start_vis == BedVisibility::FullySealed
            && player.has_received_movement
            && player.client_tick_counter > 0
        {
            player.last_bed_occ_check = Some((
                player.client_tick_counter,
                now_ms,
                player.sneaking,
                pos,
                status,
            ));
        } else {
            player.last_bed_occ_check = None;
        }
        let bed_occluded = !is_visibility_clear(start_vis);
        let (facing_ok, best_dot) = if start_vis == BedVisibility::Exposed {
            check_bed_facing(player, pos, reach_eyes.as_slice(), now_ms)
        } else {
            (true, 1.0)
        };

        let recent_adj_cancel_dig = player.last_cancelled_dig.is_some_and(|(cpos, ts)| {
            now_ms.saturating_sub(ts) <= eff_ping_ms + 250 && chebyshev_dist(cpos, pos) <= 1
        }) || player.last_cancelled_dig_finish.is_some_and(|(cpos, ts)| {
            now_ms.saturating_sub(ts) <= eff_ping_ms + 300 && chebyshev_dist(cpos, pos) <= 2
        });

        player.dig_start_bed_los_clear =
            (!bed_occluded || recent_adj_cancel_dig) && (bed_occluded || facing_ok);

        if player.exempt || player.exempt_ticks > 0 {
            return None;
        }

        if bed_occluded && !recent_adj_cancel_dig {
            let detail_en = format!(
                "Attempted to dig bed without line of sight ({},{},{})",
                pos.x, pos.y, pos.z
            );
            // If the bed IS physically accessible through a peephole/gap and only the pre-Look
            // rotation has not caught up yet, defer 1 tick for post-Look confirmation.
            // A 100% sealed bed (`FullySealed`) is NEVER deferred and flags immediately.
            if start_vis == BedVisibility::PeepholeLookMissed && player.has_received_movement {
                let pre_eye_pos = eye_position_for_protocol(
                    &player.location,
                    player.sneaking,
                    player.protocol_version,
                );
                player.pending_bed_break = Some(PendingBedBreak {
                    bed_pos: pos,
                    dig_started_at_ms: now_ms,
                    pre_yaw: player.location.yaw,
                    pre_pitch: player.location.pitch,
                    pre_eye_pos,
                    detail: detail_en,
                    vl: 2.5,
                });
                return None;
            }
            player.dig_start_bed_flagged = true;
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 2.5,
                detail_en,
                detail_zh: format!("无视线尝试挖掘床 ({},{},{})", pos.x, pos.y, pos.z),
                force_cancel: true,
            });
        }

        if !bed_occluded && !facing_ok {
            let detail_en = format!(
                "Attempted to dig exposed bed while facing away dot={best_dot:.2} ({},{},{})",
                pos.x, pos.y, pos.z
            );
            // Exposed bed whose current pre-Look angle hasn't caught up yet: defer 1 tick for
            // post-Look confirmation on active players.
            if player.has_received_movement {
                let pre_eye_pos = eye_position_for_protocol(
                    &player.location,
                    player.sneaking,
                    player.protocol_version,
                );
                player.pending_bed_break = Some(PendingBedBreak {
                    bed_pos: pos,
                    dig_started_at_ms: now_ms,
                    pre_yaw: player.location.yaw,
                    pre_pitch: player.location.pitch,
                    pre_eye_pos,
                    detail: detail_en,
                    vl: 2.5,
                });
                return None;
            }
            player.dig_start_bed_flagged = true;
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 2.5,
                detail_en,
                detail_zh: format!(
                    "背对床尝试挖掘 dot={best_dot:.2} ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                force_cancel: true,
            });
        }

        return None;
    }

    // status == dig_status::FINISH
    player.last_bed_occ_check = None;
    if player.exempt || player.exempt_ticks > 0 {
        clear_bed_dig_state(player);
        return None;
    }

    let already_flagged_on_start =
        player.dig_start_bed_flagged && player.dig_start_bed_pos == Some(pos);

    if dig_aabb_dist > SURVIVAL_DIG_REACH {
        clear_bed_dig_state(player);
        if already_flagged_on_start {
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 0.0,
                detail_en: format!(
                    "Cancelled bed break already flagged on dig start ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!(
                    "拦截已在开始挖掘时标记的床破坏 ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                force_cancel: true,
            });
        }
        return Some(WorldFinding {
            check: CheckType::BedFucker,
            vl: 3.0,
            detail_en: format!(
                "Bed break reach dist={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2} ({},{},{})",
                pos.x, pos.y, pos.z
            ),
            detail_zh: format!(
                "超距挖掘床 距离={dig_aabb_dist:.2} > {SURVIVAL_DIG_REACH:.2} ({},{},{})",
                pos.x, pos.y, pos.z
            ),
            force_cancel: true,
        });
    }

    // Strict 3D occlusion check at FINISH (without exempting old blocks).
    let bed_occluded_strict = is_bed_occluded_3d(
        player,
        world,
        pos,
        now_ms,
        cached_blocks,
        &recent_world_places,
        false,
        |_| false,
    );

    // Compute dynamic START->FINISH continuity window (accounts for Miner Fatigue / water / air).
    let bed_fatigue = player
        .mining_fatigue_at_dig_start
        .max(player.mining_fatigue_amplifier);
    let in_water_now = is_body_in_liquid(world, &player.location, cached_blocks)
        || player
            .prev_location
            .is_some_and(|p| is_body_in_liquid(world, &p, cached_blocks));
    let bed_ticks = expected_break_ticks(
        block::BED,
        Some(0),
        0,
        0,
        bed_fatigue,
        player.location.on_ground && !player.dig_saw_airborne,
        in_water_now || player.dig_saw_water,
        false,
    );
    let est_bed_ms = u64::from(bed_ticks).saturating_mul(70);
    let max_start_verified_ms = est_bed_ms.saturating_add(1500).clamp(1500, 30_000);

    let start_ms_opt = player.digging_start_ms;
    let has_verified_start_los =
        player.dig_start_bed_los_clear && player.dig_start_bed_pos == Some(pos);
    let start_within_window = has_verified_start_los
        && start_ms_opt.is_some_and(|st| now_ms.saturating_sub(st) <= max_start_verified_ms);

    // Even if a slow dig lasted past `max_start_verified_ms`, if START had verified clear LOS
    // and the ONLY obstruction at FINISH was freshly placed within 1-RTT (`recent_grace_ms`),
    // honor the 1-RTT recent-place exemption (raw FINISH without verified START still flags!).
    let recent_wall_only_with_verified_start = has_verified_start_los
        && bed_occluded_strict
        && !is_bed_occluded_3d(
            player,
            world,
            pos,
            now_ms,
            cached_blocks,
            &recent_world_places,
            true,
            |ts| within_window(now_ms, ts, recent_grace_ms),
        );

    // Fix walk-behind-old-wall bypass:
    // If START had clear LOS, defender placing a NEW block over the peephole keeps `start_verified`
    // valid; however, if the player walked > 1.5 blocks away from `dig_start_loc` behind an OLD
    // pre-existing solid wall (not placed after START, and not knocked back by KB), invalidate
    // `start_verified` and flag BedFucker!
    let mut walked_behind_old_wall = false;
    let start_verified = if recent_wall_only_with_verified_start {
        true
    } else if start_within_window && bed_occluded_strict {
        let start_ms = start_ms_opt.unwrap_or(now_ms);
        let moved_dist = find_dig_start_location(player, world, start_ms)
            .map_or(0.0, |sl| sl.distance_squared(&player.location).sqrt());
        if moved_dist > BEDFUCKER_WALK_BEHIND_WALL_DIST {
            let kb_active = player.kb_grace_ticks > 0 || !player.pending_knockbacks.is_empty();
            let place_cutoff = start_ms.saturating_sub(recent_grace_ms);
            let occluded_even_without_new_blocks = is_bed_occluded_3d(
                player,
                world,
                pos,
                now_ms,
                cached_blocks,
                &recent_world_places,
                true,
                |ts| ts >= place_cutoff && ts <= now_ms.saturating_add(100),
            );
            if occluded_even_without_new_blocks && !kb_active {
                walked_behind_old_wall = true;
                false
            } else {
                true
            }
        } else {
            true
        }
    } else {
        start_within_window
    };

    let (facing_ok, best_dot) = if !bed_occluded_strict {
        check_bed_facing(player, pos, reach_eyes.as_slice(), now_ms)
    } else {
        (true, 1.0)
    };

    clear_bed_dig_state(player);

    if (!start_verified && bed_occluded_strict) || (!bed_occluded_strict && !facing_ok) {
        if already_flagged_on_start {
            // Preserve `fp_remediation_regressions` contract: START already charged VL for this
            // exact bed dig, so emit 0 VL + force_cancel without double-charging!
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 0.0,
                detail_en: format!(
                    "Cancelled bed break already flagged on dig start ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!(
                    "拦截已在开始挖掘时标记的床破坏 ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                force_cancel: true,
            });
        }

        if walked_behind_old_wall {
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 2.5,
                detail_en: format!(
                    "Walked behind solid wall mid-dig while breaking bed ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!(
                    "挖床中途移动至实心墙后隔墙破坏床 ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                force_cancel: true,
            });
        }

        if bed_occluded_strict {
            return Some(WorldFinding {
                check: CheckType::BedFucker,
                vl: 2.5,
                detail_en: format!(
                    "Broke encased bed through wall ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!("隔墙挖破被包裹的床 ({},{},{})", pos.x, pos.y, pos.z),
                force_cancel: true,
            });
        }

        return Some(WorldFinding {
            check: CheckType::BedFucker,
            vl: 2.5,
            detail_en: format!(
                "Broke exposed bed while facing away dot={best_dot:.2} ({},{},{})",
                pos.x, pos.y, pos.z
            ),
            detail_zh: format!(
                "背对床破坏床方块 dot={best_dot:.2} ({},{},{})",
                pos.x, pos.y, pos.z
            ),
            force_cancel: true,
        });
    }

    None
}

/// Returns `true` if `block_id` is a standard BedWars bed defense material.
#[inline]
pub const fn is_bedwars_defense_block(block_id: u16) -> bool {
    matches!(
        block_id,
        block::WOOL
            | block::PLANKS
            | block::END_STONE
            | block::HARDENED_CLAY
            | block::STAINED_HARDENED_CLAY
            | block::GLASS
            | block::STAINED_GLASS
            | block::OBSIDIAN
    )
}

/// Returns `true` if any cell within the `5×4×5 = 100`-cell BedWars defense radius
/// `[x-2..=x+2] × [y-2..=y+1] × [z-2..=z+2]` around `pos` contains `block::BED`, sampled in a
/// single stack [`LocalWorldCache`] `sample_box` call (zero overhead on normal mining away from beds).
pub fn has_bed_within_defense_radius(
    blocks: &dyn BlockLookup,
    world: &str,
    pos: BlockPos,
) -> bool {
    let min_x = pos.x.saturating_sub(2);
    let max_x = pos.x.saturating_add(2);
    let min_y = pos.y.saturating_sub(2);
    let max_y = pos.y.saturating_add(1);
    let min_z = pos.z.saturating_sub(2);
    let max_z = pos.z.saturating_add(2);
    let cache =
        LocalWorldCache::sample_bounds(blocks, world, min_x, min_y, min_z, max_x, max_y, max_z);
    if cache.is_empty() {
        return false;
    }
    lookup_has_bed_within_defense_radius(&cache, world, pos)
}

/// Evaluates BedWars 1–2 block defense shell layers around a bed (`WOOL`, `PLANKS`, `END_STONE`,
/// `HARDENED_CLAY`, `STAINED_HARDENED_CLAY`, `GLASS`, `STAINED_GLASS`, `OBSIDIAN`) for 3D
/// multi-box occlusion (`BedFucker (DefenseOccluded)`) across the player's actual look rays and
/// 47 full-cube sample points using a single [`RaycastWorldCache`] `sample_box` call (which also
/// performs the `5×4×5` bed-proximity scan — callers such as `engine.rs` should NOT pre-call
/// [`has_bed_within_defense_radius`] to avoid duplicate `sample_box` work).
///
/// - `recent_world_places`: returns `Some(place_ms)` for recently placed blocks in `world`.
/// - `recent_world_breaks`: returns `Some(break_ms)` for ANY recently broken block in `world`
///   (**including self-breaks** — callers MUST NOT filter out `breaker == player.uuid`!) so
///   breaking outer wool and immediately starting inner endstone on the next tick stays 0 FP.
/// - Flags `CheckType::BedFucker` (`vl = 3.0, force_cancel = true`) ONLY on `FullySealed` (zero
///   unobstructed ray even after `eff_ping_ms + 300ms` place+break exemptions) or severe backwards
///   facing (`dot < -0.35`, skipping 1st tick / respecting post-look).
/// - Tracks `START -> FINISH` continuity via `dig_start_defense_pos / los_clear / flagged` so
///   `FINISH` never double-charges VL (`vl = 0.0, force_cancel = true`).
#[allow(clippy::too_many_arguments)]
pub fn check_bed_defense_occlusion<FP, FB>(
    player: &mut PlayerCheckData,
    blocks: &dyn BlockLookup,
    world: &str,
    pos: BlockPos,
    status: u8,
    face: u8,
    now_ms: u64,
    recent_world_places: FP,
    recent_world_breaks: FB,
) -> Vec<WorldFinding>
where
    FP: Fn(BlockPos) -> Option<u64>,
    FB: Fn(BlockPos) -> Option<u64>,
{
    let mut findings = Vec::new();
    if (status != dig_status::START && status != dig_status::FINISH)
        || face > 5
        || player.world.as_ref() != world
        || matches!(player.gamemode, GameMode::Creative | GameMode::Spectator)
    {
        return findings;
    }

    let state = blocks.get_block(world, pos);
    if !is_bedwars_defense_block(state.block_id()) {
        if status == dig_status::FINISH && player.dig_start_defense_pos == Some(pos) {
            clear_defense_dig_state(player);
        }
        return findings;
    }

    player.last_seen_now_ms = player.last_seen_now_ms.max(now_ms);
    let pending_tp = player.pending_teleport.is_some() && player.pending_teleport_ticks > 0;
    if pending_tp {
        if status == dig_status::START {
            player.dig_start_defense_pos = Some(pos);
            player.dig_start_defense_los_clear = false;
            player.dig_start_defense_flagged = false;
        } else {
            clear_defense_dig_state(player);
        }
        return findings;
    }

    let coarse_far = !player.location.x.is_finite()
        || !player.location.y.is_finite()
        || !player.location.z.is_finite()
        || (player.location.x - (f64::from(pos.x) + 0.5)).abs() > 12.0
        || (player.location.y - (f64::from(pos.y) + 0.5)).abs() > 12.0
        || (player.location.z - (f64::from(pos.z) + 0.5)).abs() > 12.0;
    if coarse_far {
        if status == dig_status::START {
            player.dig_start_defense_pos = Some(pos);
            player.dig_start_defense_los_clear = false;
            player.dig_start_defense_flagged = false;
        } else {
            clear_defense_dig_state(player);
        }
        return findings;
    }

    // Single `sample_box` call covering BOTH the 5×4×5 bed defense radius and the full 3D raycast
    // span `{pos, location, prev_location, pred_loc}` + neighbor borders.
    let cache = sample_raycast_cache_for_target(player, pos, 2, 2, 1, blocks, world);
    let overlay = OverlayCacheLookup {
        cache: &cache,
        fallback: blocks,
    };
    if !lookup_has_bed_within_defense_radius(&overlay, world, pos) {
        if status == dig_status::FINISH && player.dig_start_defense_pos == Some(pos) {
            clear_defense_dig_state(player);
        }
        return findings;
    }

    let reach_eyes = build_interaction_eyes(player, world, &overlay, now_ms);
    let block_aabb = Aabb::from_block_pos(pos);
    let dig_aabb_dist = reach_eyes
        .as_slice()
        .iter()
        .map(|eye| block_aabb.distance_to_point(eye.0, eye.1, eye.2))
        .fold(f64::INFINITY, f64::min);
    if dig_aabb_dist > SURVIVAL_DIG_REACH {
        // Defer reach enforcement to `check_fastbreak_dig_ext` to prevent double-reporting.
        if status == dig_status::START {
            player.dig_start_defense_pos = Some(pos);
            player.dig_start_defense_los_clear = false;
            player.dig_start_defense_flagged = false;
        } else {
            clear_defense_dig_state(player);
        }
        return findings;
    }

    let eff_ping_ms = effective_ping_ms(player, 100);
    let recent_grace_ms = eff_ping_ms + 300;
    let sample_points = full_cube_sample_points(pos);

    if status == dig_status::START {
        let can_push_hist = player
            .position_history
            .back()
            .is_none_or(|b| now_ms >= b.timestamp_ms);
        if can_push_hist {
            player.push_position_sample(world, player.location, now_ms);
        }
        player.digging_start_ms = Some(now_ms);
        player.dig_start_client_tick = Some(player.client_tick_counter);
        player.dig_start_defense_pos = Some(pos);
        player.dig_start_defense_flagged = false;

        let sealed = is_full_cube_sealed_3d(
            player,
            world,
            pos,
            now_ms,
            &overlay,
            &sample_points,
            &recent_world_places,
            &recent_world_breaks,
            true,
            |ts| within_window(now_ms, ts, recent_grace_ms),
        );
        let recent_adj_cancel_dig = player.last_cancelled_dig.is_some_and(|(cpos, ts)| {
            now_ms.saturating_sub(ts) <= recent_grace_ms && chebyshev_dist(cpos, pos) <= 2
        }) || player.last_cancelled_dig_finish.is_some_and(|(cpos, ts)| {
            now_ms.saturating_sub(ts) <= recent_grace_ms && chebyshev_dist(cpos, pos) <= 2
        });
        let occluded = sealed && !recent_adj_cancel_dig;
        player.dig_start_defense_los_clear = !occluded;

        if player.exempt || player.exempt_ticks > 0 {
            return findings;
        }
        if occluded {
            player.dig_start_defense_flagged = true;
            findings.push(WorldFinding {
                check: CheckType::BedFucker,
                vl: 3.0,
                detail_en: format!(
                    "BedFucker (DefenseOccluded) ({},{},{})",
                    pos.x, pos.y, pos.z
                ),
                detail_zh: format!("隔墙挖掘床防御层 ({},{},{})", pos.x, pos.y, pos.z),
                force_cancel: true,
            });
        }
        return findings;
    }

    // status == dig_status::FINISH
    if player.exempt || player.exempt_ticks > 0 {
        clear_defense_dig_state(player);
        return findings;
    }

    let already_flagged_on_start =
        player.dig_start_defense_flagged && player.dig_start_defense_pos == Some(pos);
    let has_verified_start_los =
        player.dig_start_defense_los_clear && player.dig_start_defense_pos == Some(pos);

    let sealed_strict = is_full_cube_sealed_3d(
        player,
        world,
        pos,
        now_ms,
        &overlay,
        &sample_points,
        &recent_world_places,
        &recent_world_breaks,
        false,
        |_| false,
    );

    if sealed_strict {
        // Match `check_bedfucker`: require `has_verified_start_los` BEFORE honoring recent
        // place/break exemptions so raw-FINISH and flagged-START bypasses are always closed.
        let start_verified = if has_verified_start_los {
            let sealed_with_recent = is_full_cube_sealed_3d(
                player,
                world,
                pos,
                now_ms,
                &overlay,
                &sample_points,
                &recent_world_places,
                &recent_world_breaks,
                true,
                |ts| within_window(now_ms, ts, recent_grace_ms),
            );
            if !sealed_with_recent {
                true
            } else {
                let start_ms = player.digging_start_ms.unwrap_or(now_ms);
                let moved_dist = find_dig_start_location(player, world, start_ms)
                    .map_or(0.0, |sl| sl.distance_squared(&player.location).sqrt());
                if moved_dist > BEDFUCKER_WALK_BEHIND_WALL_DIST {
                    let kb_active =
                        player.kb_grace_ticks > 0 || !player.pending_knockbacks.is_empty();
                    let cutoff = start_ms.saturating_sub(recent_grace_ms);
                    let sealed_without_new_changes = is_full_cube_sealed_3d(
                        player,
                        world,
                        pos,
                        now_ms,
                        &overlay,
                        &sample_points,
                        &recent_world_places,
                        &recent_world_breaks,
                        true,
                        |ts| ts >= cutoff && ts <= now_ms.saturating_add(100),
                    );
                    !(sealed_without_new_changes && !kb_active)
                } else {
                    true
                }
            }
        } else {
            false
        };

        clear_defense_dig_state(player);

        if !start_verified {
            if already_flagged_on_start {
                findings.push(WorldFinding {
                    check: CheckType::BedFucker,
                    vl: 0.0,
                    detail_en: format!(
                        "BedFucker (DefenseOccluded) cancelled finish already flagged on start ({},{},{})",
                        pos.x, pos.y, pos.z
                    ),
                    detail_zh: format!(
                        "拦截已在开始挖掘时标记的床防御层破坏 ({},{},{})",
                        pos.x, pos.y, pos.z
                    ),
                    force_cancel: true,
                });
            } else {
                findings.push(WorldFinding {
                    check: CheckType::BedFucker,
                    vl: 3.0,
                    detail_en: format!(
                        "BedFucker (DefenseOccluded) ({},{},{})",
                        pos.x, pos.y, pos.z
                    ),
                    detail_zh: format!("隔墙破坏床防御层 ({},{},{})", pos.x, pos.y, pos.z),
                    force_cancel: true,
                });
            }
        }
        return findings;
    }

    // Exposed defense block: flag severe backwards facing (`dot < -0.35`) only after the 1st tick
    // so legitimate Action-before-Look flicks (including instant Shears+Eff V) stay 0 FP.
    let past_first_tick = if player.has_received_movement {
        player
            .dig_start_client_tick
            .is_none_or(|st| player.client_tick_counter.saturating_sub(st) >= 1)
    } else {
        player
            .digging_start_ms
            .is_none_or(|st| now_ms.saturating_sub(st) >= 50)
    };
    if past_first_tick {
        let (facing_ok, best_dot) =
            check_full_cube_facing(player, pos, reach_eyes.as_slice(), now_ms);
        if !facing_ok {
            clear_defense_dig_state(player);
            if already_flagged_on_start {
                findings.push(WorldFinding {
                    check: CheckType::BedFucker,
                    vl: 0.0,
                    detail_en: format!(
                        "BedFucker (DefenseOccluded) cancelled finish already flagged on start ({},{},{})",
                        pos.x, pos.y, pos.z
                    ),
                    detail_zh: format!(
                        "拦截已在开始挖掘时标记的床防御层破坏 ({},{},{})",
                        pos.x, pos.y, pos.z
                    ),
                    force_cancel: true,
                });
            } else {
                findings.push(WorldFinding {
                    check: CheckType::BedFucker,
                    vl: 3.0,
                    detail_en: format!(
                        "BedFucker (DefenseOccluded) facing away dot={best_dot:.2} ({},{},{})",
                        pos.x, pos.y, pos.z
                    ),
                    detail_zh: format!(
                        "背对破坏床防御层 dot={best_dot:.2} ({},{},{})",
                        pos.x, pos.y, pos.z
                    ),
                    force_cancel: true,
                });
            }
            return findings;
        }
    }

    clear_defense_dig_state(player);
    findings
}

/// Evaluates and consumes a deferred [`PendingBedBreak`] on the immediately following
/// `Move`/`Look` packet (within `200ms`).
///
/// Generic over [`FixedWorldCache`] capacity `CAP` so callers can pass either a 1,536-cell
/// [`RaycastWorldCache`] or a 216-cell [`LocalWorldCache`].
///
/// - If `(new_yaw, new_pitch)` passes the bed facing / peephole check within `200ms`, refunds
///   silently (`None`) and marks `player.dig_start_bed_los_clear = true`.
/// - If it still fails or has expired (`> 200ms`), marks `player.dig_start_bed_flagged = true`
///   and returns `Some((vl, detail))`.
pub fn resolve_pending_bed_break<const CAP: usize>(
    player: &mut PlayerCheckData,
    world: &FixedWorldCache<CAP>,
    new_yaw: f32,
    new_pitch: f32,
    now_ms: u64,
) -> Option<(f64, String)> {
    let pending = player.pending_bed_break.take()?;
    if now_ms < pending.dig_started_at_ms
        || now_ms - pending.dig_started_at_ms > BEDFUCKER_POST_LOOK_WINDOW_MS
        || !new_yaw.is_finite()
        || !new_pitch.is_finite()
    {
        player.dig_start_bed_los_clear = false;
        player.dig_start_bed_flagged = true;
        return Some((pending.vl, pending.detail));
    }

    let protocol = player.protocol_version;
    let recent_sneak_toggle = now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 250;

    let mut raw_eyes = EyeList::new();
    raw_eyes.push_dedup(pending.pre_eye_pos);
    push_pose_eyes_for_loc(
        &mut raw_eyes,
        &player.location,
        player.sneaking,
        recent_sneak_toggle,
        protocol,
        "",
        world,
    );

    let mut clear_eyes = EyeList::new();
    for &eye in raw_eyes.as_slice() {
        if !eye_inside_solid_box(eye, pending.bed_pos, world, "", protocol) {
            clear_eyes.push_dedup(eye);
        }
    }
    if clear_eyes.is_empty() {
        player.dig_start_bed_los_clear = false;
        player.dig_start_bed_flagged = true;
        return Some((pending.vl, pending.detail));
    }

    let is_exposed_facing = pending.detail.starts_with("Attempted to dig exposed bed");
    let passed = if is_exposed_facing {
        let (facing_ok, _) = check_bed_facing_for_angles(
            pending.bed_pos,
            clear_eyes.as_slice(),
            &[(new_yaw, new_pitch)],
        );
        facing_ok
    } else {
        let sample_points = bed_sample_points(pending.bed_pos);
        let new_look = look_vector(new_yaw, new_pitch);
        let x = pending.bed_pos.x as f64;
        let y = pending.bed_pos.y as f64;
        let z = pending.bed_pos.z as f64;
        let bed_aabb = Aabb::new(x, y, z, x + 1.0, y + 0.5625, z + 1.0);
        let max_ray_t = SURVIVAL_DIG_REACH + 1.0;

        let mut ok = false;
        'eye_loop: for &eye in clear_eyes.as_slice() {
            if let Some(t) = bed_aabb.ray_distance(eye, new_look, max_ray_t) {
                let hit_pt = (
                    (eye.0 + new_look.0 * (t + 1e-3))
                        .clamp(bed_aabb.min_x + 1e-4, bed_aabb.max_x - 1e-4),
                    (eye.1 + new_look.1 * (t + 1e-3))
                        .clamp(bed_aabb.min_y + 1e-4, bed_aabb.max_y - 1e-4),
                    (eye.2 + new_look.2 * (t + 1e-3))
                        .clamp(bed_aabb.min_z + 1e-4, bed_aabb.max_z - 1e-4),
                );
                if !bed_segment_blocked_3d(eye, hit_pt, pending.bed_pos, world, "", protocol) {
                    ok = true;
                    break 'eye_loop;
                }
            }
            for &pt in &sample_points[1..] {
                if look_dot_to_point(eye, new_look, pt) >= BEDFUCKER_PARTIAL_LOOK_COS
                    && !bed_segment_blocked_3d(eye, pt, pending.bed_pos, world, "", protocol)
                {
                    ok = true;
                    break 'eye_loop;
                }
            }
        }
        ok
    };

    if passed {
        player.dig_start_bed_los_clear = true;
        player.dig_start_bed_flagged = false;
        None
    } else {
        player.dig_start_bed_los_clear = false;
        player.dig_start_bed_flagged = true;
        Some((pending.vl, pending.detail))
    }
}

// ============================================================================
// Internal geometry, pose, occlusion, and timing helpers (zero heap alloc)
// ============================================================================

/// Adaptive tiered `FastBreak` ratio threshold based on exact `vanilla_elapsed_ticks`:
/// - `<= 6` ticks: `0.82` (preserves Bed / Shears / Eff III + Haste II jitter tolerance)
/// - `7..=20` ticks: `0.88` (Stone / Wood / End Stone / Clay)
/// - `> 20` ticks: `0.92` (Obsidian / Mining Fatigue — cuts cheat headroom by >55%)
#[inline]
const fn fastbreak_max_ratio(vanilla_elapsed_ticks: u64) -> f64 {
    if vanilla_elapsed_ticks <= 6 {
        0.82
    } else if vanilla_elapsed_ticks <= 20 {
        0.88
    } else {
        0.92
    }
}

/// Returns `true` if `state` is strictly a static full 1×1×1 cube for cursor hit-vector upper-bound
/// and face-plane validation (excludes 1.11+ Shulker Boxes `219..=234` whose open hitbox reaches
/// `y = 1.5`, as well as all non-full-cube blocks).
#[inline]
fn is_full_cube_for_cursor(blocks: &dyn BlockLookup, state: BlockState) -> bool {
    if (219..=234).contains(&state.block_id()) {
        return false;
    }
    is_full_cube(blocks, state)
}

#[inline]
fn effective_ping_ms(player: &PlayerCheckData, default_ms: u64) -> u64 {
    if player.tx_tracker.is_active() || player.has_ping_sample {
        u64::from(player.tx_tracker.effective_rtt_ms(player.ping_ms)).min(MAX_COMPENSATED_PING_MS)
    } else {
        default_ms
    }
}

/// Samples a single stack [`RaycastWorldCache`] covering the union of `target_pos` (expanded by
/// `target_pad_xz`, `target_pad_y_below`, `target_pad_y_above`) and `{location, prev_location,
/// physics_predicted_location}` expanded by a 1-block border.
#[allow(clippy::too_many_arguments)]
fn sample_raycast_cache_for_target(
    player: &PlayerCheckData,
    target_pos: BlockPos,
    target_pad_xz: i32,
    target_pad_y_below: i32,
    target_pad_y_above: i32,
    blocks: &dyn BlockLookup,
    world: &str,
) -> RaycastWorldCache {
    let mut min_x = target_pos.x.saturating_sub(target_pad_xz);
    let mut max_x = target_pos.x.saturating_add(target_pad_xz);
    let mut min_y = target_pos.y.saturating_sub(target_pad_y_below);
    let mut max_y = target_pos.y.saturating_add(target_pad_y_above);
    let mut min_z = target_pos.z.saturating_sub(target_pad_xz);
    let mut max_z = target_pos.z.saturating_add(target_pad_xz);

    let pred_loc = physics_predicted_location(player);
    let prev_loc = player
        .prev_location
        .filter(|prev| prev.distance_squared(&player.location) <= 4.0);

    for loc in [Some(player.location), prev_loc, Some(pred_loc)]
        .into_iter()
        .flatten()
    {
        if !loc.x.is_finite()
            || !loc.y.is_finite()
            || !loc.z.is_finite()
            || loc.x.abs() > 30_000_000.0
            || loc.y.abs() > 30_000_000.0
            || loc.z.abs() > 30_000_000.0
        {
            continue;
        }
        let lx0 = ((loc.x - 0.3).floor() as i32).saturating_sub(1);
        let lx1 = ((loc.x + 0.3).floor() as i32).saturating_add(1);
        let ly0 = (loc.y.floor() as i32).saturating_sub(1);
        let ly1 = ((loc.y + 1.8).floor() as i32).saturating_add(1);
        let lz0 = ((loc.z - 0.3).floor() as i32).saturating_sub(1);
        let lz1 = ((loc.z + 0.3).floor() as i32).saturating_add(1);

        min_x = min_x.min(lx0);
        max_x = max_x.max(lx1);
        min_y = min_y.min(ly0);
        max_y = max_y.max(ly1);
        min_z = min_z.min(lz0);
        max_z = max_z.max(lz1);
    }

    RaycastWorldCache::sample_bounds(blocks, world, min_x, min_y, min_z, max_x, max_y, max_z)
}

/// Returns `true` if any cell within Chebyshev distance `<= 2` of `pos` has a recorded block
/// break or block placement at timestamp `>= since_ms`.
fn has_recent_world_change_near<FP, FB>(
    pos: BlockPos,
    since_ms: u64,
    recent_world_places: &FP,
    recent_world_breaks: &FB,
) -> bool
where
    FP: Fn(BlockPos) -> Option<u64>,
    FB: Fn(BlockPos) -> Option<u64>,
{
    for dy in -2..=2 {
        let Some(y) = pos.y.checked_add(dy) else {
            continue;
        };
        for dz in -2..=2 {
            let Some(z) = pos.z.checked_add(dz) else {
                continue;
            };
            for dx in -2..=2 {
                let Some(x) = pos.x.checked_add(dx) else {
                    continue;
                };
                let cell = BlockPos::new(x, y, z);
                if recent_world_breaks(cell).is_some_and(|ts| ts >= since_ms)
                    || recent_world_places(cell).is_some_and(|ts| ts >= since_ms)
                {
                    return true;
                }
            }
        }
    }
    false
}

#[inline]
fn lookup_has_bed_within_defense_radius(
    blocks: &dyn BlockLookup,
    world: &str,
    pos: BlockPos,
) -> bool {
    for dy in -2..=1 {
        let Some(y) = pos.y.checked_add(dy) else {
            continue;
        };
        for dz in -2..=2 {
            let Some(z) = pos.z.checked_add(dz) else {
                continue;
            };
            for dx in -2..=2 {
                let Some(x) = pos.x.checked_add(dx) else {
                    continue;
                };
                if blocks.get_block(world, BlockPos::new(x, y, z)).block_id() == block::BED {
                    return true;
                }
            }
        }
    }
    false
}

#[inline]
fn within_window(now_ms: u64, ts: u64, window_ms: u64) -> bool {
    if now_ms >= ts {
        now_ms - ts <= window_ms
    } else {
        ts - now_ms <= 100
    }
}

#[inline]
const fn chebyshev_dist(a: BlockPos, b: BlockPos) -> u32 {
    let dx = a.x.abs_diff(b.x);
    let dy = a.y.abs_diff(b.y);
    let dz = a.z.abs_diff(b.z);
    let m = if dx > dy { dx } else { dy };
    if m > dz { m } else { dz }
}

#[inline]
fn eye_position_for_protocol(loc: &Location, sneaking: bool, protocol: i32) -> (f64, f64, f64) {
    if sneaking && protocol >= 477 {
        (loc.x, loc.y + 1.27, loc.z)
    } else {
        eye_position(loc, sneaking)
    }
}

#[inline]
fn look_dot_to_point(
    eye: (f64, f64, f64),
    look: (f64, f64, f64),
    target: (f64, f64, f64),
) -> f64 {
    let dx = target.0 - eye.0;
    let dy = target.1 - eye.1;
    let dz = target.2 - eye.2;
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len < 1e-6 {
        1.0
    } else {
        (look.0 * dx + look.1 * dy + look.2 * dz) / len
    }
}

/// Computes a conservative 1-tick clamped physics prediction from `player.location` & `velocity`.
///
/// Lifts the horizontal (`2.5`) and vertical (`[-3.92, 2.0]`) clamps during active knockback grace
/// or fast falling (`vy < -0.9`) so Fireball/TNT-jump clutches and void-fall clutches match the
/// client's next-tick eye position without false-flagging reach or face-side checks.
#[inline]
fn physics_predicted_location(player: &PlayerCheckData) -> Location {
    let (vx, vy, vz) = player.velocity;
    let high_impulse =
        player.kb_grace_ticks > 0 || !player.pending_knockbacks.is_empty() || vy < -0.9;
    let base_max_h = 0.70_f64 * (1.0 + 0.20 * f64::from(player.speed_amplifier));
    let max_h = if high_impulse {
        2.5_f64.max(base_max_h)
    } else {
        base_max_h
    };
    let h = (vx * vx + vz * vz).sqrt();
    let (cx, cz) = if !vx.is_finite() || !vz.is_finite() {
        (0.0, 0.0)
    } else if h > max_h && h > 1e-9 {
        let s = max_h / h;
        (vx * s, vz * s)
    } else {
        (vx, vz)
    };
    let cy = if !vy.is_finite() {
        0.0
    } else if high_impulse {
        vy.clamp(-3.92, 2.0)
    } else {
        vy.clamp(-0.90, 0.65)
    };
    Location::new(
        player.location.x + cx,
        player.location.y + cy,
        player.location.z + cz,
        player.location.yaw,
        player.location.pitch,
        player.location.on_ground,
    )
}

/// Returns `true` if any 3D block collision box in `world` intersects `query`.
fn has_solid_box_intersecting(
    world: &str,
    query: Aabb,
    blocks: &dyn BlockLookup,
    protocol: i32,
) -> bool {
    let min_x = query.min_x.floor() as i32;
    let max_x = query.max_x.floor() as i32;
    let min_y = (query.min_y.floor() as i32).saturating_sub(1);
    let max_y = query.max_y.floor() as i32;
    let min_z = query.min_z.floor() as i32;
    let max_z = query.max_z.floor() as i32;

    let get_neighbor = |np: BlockPos| blocks.get_block(world, np);
    let mut boxes = BoxList::new();

    for by in min_y..=max_y {
        for bz in min_z..=max_z {
            for bx in min_x..=max_x {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state.is_air() {
                    continue;
                }
                boxes.clear();
                push_block_collision_boxes(pos, state, protocol, get_neighbor, &mut boxes);
                if boxes.iter().any(|b| query.intersects(b)) {
                    return true;
                }
            }
        }
    }
    false
}

/// Returns `true` if a MC 1.14+ (`protocol >= 477`) player at `loc` is forced into 0.6-tall
/// crawling pose (`eye_h = 0.40`) by a solid ceiling overlapping `[y + 0.65 .. y + 1.48]`.
#[inline]
fn is_crawling_under_ceiling(
    world: &str,
    loc: &Location,
    blocks: &dyn BlockLookup,
    protocol: i32,
) -> bool {
    if protocol < 477 {
        return false;
    }
    let query = Aabb::new(
        loc.x - 0.28,
        loc.y + 0.65,
        loc.z - 0.28,
        loc.x + 0.28,
        loc.y + 1.48,
        loc.z + 0.28,
    );
    has_solid_box_intersecting(world, query, blocks, protocol)
}

/// Returns `true` if a MC 1.14+ (`protocol >= 477`) player at `loc` is forced into 1.5-tall
/// crouch pose (`eye_h = 1.27`) by a low ceiling overlapping `[y + 1.48 .. y + 1.79]`.
#[inline]
fn has_low_ceiling(
    world: &str,
    loc: &Location,
    blocks: &dyn BlockLookup,
    protocol: i32,
) -> bool {
    if protocol < 477 {
        return false;
    }
    let query = Aabb::new(
        loc.x - 0.28,
        loc.y + 1.48,
        loc.z - 0.28,
        loc.x + 0.28,
        loc.y + 1.79,
        loc.z + 0.28,
    );
    has_solid_box_intersecting(world, query, blocks, protocol)
}

/// Returns `true` if the player's body AABB at `loc` touches any liquid (water or lava).
fn is_body_in_liquid(world: &str, loc: &Location, blocks: &dyn BlockLookup) -> bool {
    let min_x = (loc.x - 0.29).floor() as i32;
    let max_x = (loc.x + 0.29).floor() as i32;
    let min_y = (loc.y + 0.05).floor() as i32;
    let max_y = (loc.y + 1.75).floor() as i32;
    let min_z = (loc.z - 0.29).floor() as i32;
    let max_z = (loc.z + 0.29).floor() as i32;

    for by in min_y..=max_y {
        for bz in min_z..=max_z {
            for bx in min_x..=max_x {
                if is_liquid(blocks.get_block(world, BlockPos::new(bx, by, bz))) {
                    return true;
                }
            }
        }
    }
    false
}

/// Exact vanilla `EntityPlayer::isInsideOfMaterial(Material.water)` eye-submersion check.
///
/// Only WATER / FLOWING_WATER overlapping the player's eye position applies the `0.2x` underwater
/// mining penalty (standing in shallow 1-deep water with dry head, or standing in lava, returns
/// `false`).
fn is_eyes_in_water(
    world: &str,
    loc: &Location,
    sneaking: bool,
    protocol: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let eye = eye_position_for_protocol(loc, sneaking, protocol);
    if !eye.0.is_finite() || !eye.1.is_finite() || !eye.2.is_finite() {
        return false;
    }
    let cell = BlockPos::new(
        eye.0.floor() as i32,
        eye.1.floor() as i32,
        eye.2.floor() as i32,
    );
    let state = blocks.get_block(world, cell);
    let id = state.block_id();
    if id != block::WATER && id != block::FLOWING_WATER {
        return false;
    }
    let above = blocks.get_block(world, BlockPos::new(cell.x, cell.y + 1, cell.z));
    let above_is_water = matches!(above.block_id(), block::WATER | block::FLOWING_WATER);
    let surface_y = if above_is_water || (state.metadata() & 0x08) != 0 {
        (cell.y as f64) + 1.0
    } else {
        let level = f64::from(state.metadata() & 0x07);
        (cell.y as f64) + 1.0 - (level + 1.0) / 9.0
    };
    eye.1 < surface_y
}

/// Appends valid protocol-aware pose eye heights for `loc` into `out` (zero heap allocation).
fn push_pose_eyes_for_loc(
    out: &mut EyeList,
    loc: &Location,
    sneaking: bool,
    recent_sneak_toggle: bool,
    protocol: i32,
    world: &str,
    blocks: &dyn BlockLookup,
) {
    out.push_dedup(eye_position_for_protocol(loc, sneaking, protocol));
    if sneaking {
        // Include 1.14+ 1.27 sneak eye height when sneaking (cross-version proxy compat).
        out.push_dedup((loc.x, loc.y + 1.27, loc.z));
    }
    if recent_sneak_toggle {
        out.push_dedup((loc.x, loc.y + 1.62, loc.z));
        if protocol < 477 {
            out.push_dedup((loc.x, loc.y + 1.54, loc.z));
        } else {
            out.push_dedup((loc.x, loc.y + 1.27, loc.z));
        }
    }
    if protocol >= 477 && !sneaking && has_low_ceiling(world, loc, blocks, protocol) {
        out.push_dedup((loc.x, loc.y + 1.27, loc.z));
    }
    if protocol >= 393
        && (is_body_in_liquid(world, loc, blocks)
            || is_crawling_under_ceiling(world, loc, blocks, protocol))
    {
        out.push_dedup((loc.x, loc.y + 0.40, loc.z));
    }
}

/// Builds candidate interaction eye positions from `location`, physics-predicted 1-tick location,
/// and `prev_location` (stack-allocated, zero heap allocations).
fn build_interaction_eyes(
    player: &PlayerCheckData,
    world: &str,
    blocks: &dyn BlockLookup,
    now_ms: u64,
) -> EyeList {
    let mut eyes = EyeList::new();
    let recent_sneak_toggle = now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 250;
    let pred_loc = physics_predicted_location(player);
    let pred_differs = player.location.distance_squared(&pred_loc) > 1e-9;
    let prev_loc = player.prev_location.filter(|prev| {
        let d2 = player.location.distance_squared(prev);
        d2 > 1e-9 && d2 <= 4.0 && (!pred_differs || pred_loc.distance_squared(prev) > 1e-9)
    });

    for loc in [
        Some(player.location),
        pred_differs.then_some(pred_loc),
        prev_loc,
    ]
    .into_iter()
    .flatten()
    {
        push_pose_eyes_for_loc(
            &mut eyes,
            &loc,
            player.sneaking,
            recent_sneak_toggle,
            player.protocol_version,
            world,
            blocks,
        );
    }
    eyes
}

/// Computes exact expected vanilla break ticks, falling back to the fastest legitimate survival
/// tool + Efficiency V only when `held_item_id` is `None` (caller omitted tool information).
#[allow(clippy::too_many_arguments)]
fn compute_expected_break_ticks(
    block_id: u16,
    held_item_id: Option<i16>,
    efficiency_level: u8,
    haste_amp: u8,
    fatigue_amp: u8,
    on_ground: bool,
    in_water: bool,
    has_aqua_affinity: bool,
) -> u32 {
    if let Some(item_id) = held_item_id {
        return expected_break_ticks(
            block_id,
            Some(item_id),
            efficiency_level,
            haste_amp,
            fatigue_amp,
            on_ground,
            in_water,
            has_aqua_affinity,
        );
    }

    let mut best = u32::MAX;
    for tool_id in BEST_SURVIVAL_TOOLS {
        let eff = if tool_id == 0 { 0 } else { 5 };
        let t = expected_break_ticks(
            block_id,
            Some(tool_id),
            eff,
            haste_amp,
            fatigue_amp,
            on_ground,
            in_water,
            has_aqua_affinity,
        );
        if t < best {
            best = t;
            if best == 0 {
                break;
            }
        }
    }
    best
}

/// Returns `true` if `player.position_history` recorded any grounded sample during `[start_ms, now_ms]`.
fn has_grounded_sample_during(player: &PlayerCheckData, start_ms: u64, now_ms: u64) -> bool {
    player.position_history.iter().any(|s| {
        s.timestamp_ms >= start_ms && s.timestamp_ms <= now_ms && s.location.on_ground
    })
}

/// Returns `true` if `player.position_history` recorded any dry-eye sample during `[start_ms, now_ms]`.
fn has_dry_eye_sample_during(
    player: &PlayerCheckData,
    world: &str,
    blocks: &dyn BlockLookup,
    start_ms: u64,
    now_ms: u64,
) -> bool {
    for sample in &player.position_history {
        if sample.timestamp_ms >= start_ms
            && sample.timestamp_ms <= now_ms
            && sample.world.as_ref() == world
            && !is_eyes_in_water(
                world,
                &sample.location,
                player.sneaking,
                player.protocol_version,
                blocks,
            )
        {
            return true;
        }
    }
    false
}

/// Recovers the player's location at `start_ms` from `player.position_history` (or falls back to
/// the earliest retained sample in `world` if `start_ms` aged out of the 1000ms history ring).
fn find_dig_start_location(
    player: &PlayerCheckData,
    world: &str,
    start_ms: u64,
) -> Option<Location> {
    let mut best_before: Option<(u64, Location)> = None;
    let mut earliest_after: Option<(u64, Location)> = None;
    for s in &player.position_history {
        if s.world.as_ref() != world {
            continue;
        }
        if s.timestamp_ms <= start_ms {
            if best_before.is_none_or(|(ts, _)| s.timestamp_ms >= ts) {
                best_before = Some((s.timestamp_ms, s.location));
            }
        } else if earliest_after.is_none_or(|(ts, _)| s.timestamp_ms < ts) {
            earliest_after = Some((s.timestamp_ms, s.location));
        }
    }
    best_before
        .or(earliest_after)
        .map(|(_, loc)| loc)
        .or(player.prev_location)
}

/// Checks whether a point `e` lies strictly inside any 3D block collision box at its voxel cell
/// (skipping `bed_pos` itself).
fn eye_inside_solid_box(
    e: (f64, f64, f64),
    bed_pos: BlockPos,
    blocks: &dyn BlockLookup,
    world: &str,
    protocol: i32,
) -> bool {
    if !e.0.is_finite() || !e.1.is_finite() || !e.2.is_finite() {
        return true;
    }
    let cell = BlockPos::new(e.0.floor() as i32, e.1.floor() as i32, e.2.floor() as i32);
    if cell == bed_pos {
        return false;
    }
    let state = blocks.get_block(world, cell);
    if state.is_air() {
        return false;
    }
    let mut boxes = BoxList::new();
    push_block_collision_boxes(
        cell,
        state,
        protocol,
        |np| blocks.get_block(world, np),
        &mut boxes,
    );
    boxes.iter().any(|b| b.contains_point(e.0, e.1, e.2))
}

/// Returns the 47 sample points spanning the exact `1.0 x 0.5625 x 1.0` bed bounding box
/// (center, 6 face centers, 8 corners, 12 edge midpoints, 4 top quarter-points, and 16 side
/// quarter-points).
#[inline]
fn bed_sample_points(bed_pos: BlockPos) -> [(f64, f64, f64); 47] {
    let x = bed_pos.x as f64;
    let y = bed_pos.y as f64;
    let z = bed_pos.z as f64;
    [
        // Center & 6 face centers (7)
        (x + 0.5, y + 0.28, z + 0.5),
        (x + 0.5, y + 0.5625, z + 0.5),
        (x + 0.5, y + 0.005, z + 0.5),
        (x + 0.5, y + 0.28, z + 0.005),
        (x + 0.5, y + 0.28, z + 0.995),
        (x + 0.005, y + 0.28, z + 0.5),
        (x + 0.995, y + 0.28, z + 0.5),
        // All 8 corners (inset to 0.06/0.94 so rays cannot slip across 1D diagonal corner seams)
        (x + 0.06, y + 0.5625, z + 0.06),
        (x + 0.94, y + 0.5625, z + 0.06),
        (x + 0.06, y + 0.5625, z + 0.94),
        (x + 0.94, y + 0.5625, z + 0.94),
        (x + 0.06, y + 0.06, z + 0.06),
        (x + 0.94, y + 0.06, z + 0.06),
        (x + 0.06, y + 0.06, z + 0.94),
        (x + 0.94, y + 0.06, z + 0.94),
        // All 12 edge midpoints (4 bottom kept at 0.005 for 1.21.4 sneak peephole clearance;
        // 4 top and 4 vertical corner edges inset to 0.06/0.94 against corner-seam exploits)
        (x + 0.5, y + 0.005, z + 0.005),
        (x + 0.5, y + 0.005, z + 0.995),
        (x + 0.005, y + 0.005, z + 0.5),
        (x + 0.995, y + 0.005, z + 0.5),
        (x + 0.5, y + 0.5625, z + 0.06),
        (x + 0.5, y + 0.5625, z + 0.94),
        (x + 0.06, y + 0.5625, z + 0.5),
        (x + 0.94, y + 0.5625, z + 0.5),
        (x + 0.06, y + 0.28, z + 0.06),
        (x + 0.94, y + 0.28, z + 0.06),
        (x + 0.06, y + 0.28, z + 0.94),
        (x + 0.94, y + 0.28, z + 0.94),
        // Quarter-points on top face (4)
        (x + 0.25, y + 0.5625, z + 0.25),
        (x + 0.75, y + 0.5625, z + 0.25),
        (x + 0.25, y + 0.5625, z + 0.75),
        (x + 0.75, y + 0.5625, z + 0.75),
        // Quarter-points on all 4 side faces (16)
        (x + 0.25, y + 0.14, z + 0.005),
        (x + 0.75, y + 0.14, z + 0.005),
        (x + 0.25, y + 0.42, z + 0.005),
        (x + 0.75, y + 0.42, z + 0.005),
        (x + 0.25, y + 0.14, z + 0.995),
        (x + 0.75, y + 0.14, z + 0.995),
        (x + 0.25, y + 0.42, z + 0.995),
        (x + 0.75, y + 0.42, z + 0.995),
        (x + 0.005, y + 0.14, z + 0.25),
        (x + 0.005, y + 0.14, z + 0.75),
        (x + 0.005, y + 0.42, z + 0.25),
        (x + 0.005, y + 0.42, z + 0.75),
        (x + 0.995, y + 0.14, z + 0.25),
        (x + 0.995, y + 0.14, z + 0.75),
        (x + 0.995, y + 0.42, z + 0.25),
        (x + 0.995, y + 0.42, z + 0.75),
    ]
}

/// Returns the 47 sample points spanning a full `1.0 × 1.0 × 1.0` defense cube bounding box
/// (`y + 0.995` top face, edges and corners inset by `0.04` against 1D diagonal corner seams).
#[inline]
fn full_cube_sample_points(pos: BlockPos) -> [(f64, f64, f64); 47] {
    let x = pos.x as f64;
    let y = pos.y as f64;
    let z = pos.z as f64;
    [
        // Center & 6 face centers (7)
        (x + 0.5, y + 0.5, z + 0.5),
        (x + 0.5, y + 0.995, z + 0.5),
        (x + 0.5, y + 0.005, z + 0.5),
        (x + 0.5, y + 0.5, z + 0.005),
        (x + 0.5, y + 0.5, z + 0.995),
        (x + 0.005, y + 0.5, z + 0.5),
        (x + 0.995, y + 0.5, z + 0.5),
        // All 8 corners (inset to 0.04 / 0.96)
        (x + 0.04, y + 0.96, z + 0.04),
        (x + 0.96, y + 0.96, z + 0.04),
        (x + 0.04, y + 0.96, z + 0.96),
        (x + 0.96, y + 0.96, z + 0.96),
        (x + 0.04, y + 0.04, z + 0.04),
        (x + 0.96, y + 0.04, z + 0.04),
        (x + 0.04, y + 0.04, z + 0.96),
        (x + 0.96, y + 0.04, z + 0.96),
        // All 12 edge midpoints (inset to 0.04 / 0.96)
        (x + 0.5, y + 0.04, z + 0.04),
        (x + 0.5, y + 0.04, z + 0.96),
        (x + 0.04, y + 0.04, z + 0.5),
        (x + 0.96, y + 0.04, z + 0.5),
        (x + 0.5, y + 0.96, z + 0.04),
        (x + 0.5, y + 0.96, z + 0.96),
        (x + 0.04, y + 0.96, z + 0.5),
        (x + 0.96, y + 0.96, z + 0.5),
        (x + 0.04, y + 0.5, z + 0.04),
        (x + 0.96, y + 0.5, z + 0.04),
        (x + 0.04, y + 0.5, z + 0.96),
        (x + 0.96, y + 0.5, z + 0.96),
        // Quarter-points on top face (4)
        (x + 0.25, y + 0.995, z + 0.25),
        (x + 0.75, y + 0.995, z + 0.25),
        (x + 0.25, y + 0.995, z + 0.75),
        (x + 0.75, y + 0.995, z + 0.75),
        // Quarter-points on all 4 side faces (16)
        (x + 0.25, y + 0.25, z + 0.005),
        (x + 0.75, y + 0.25, z + 0.005),
        (x + 0.25, y + 0.75, z + 0.005),
        (x + 0.75, y + 0.75, z + 0.005),
        (x + 0.25, y + 0.25, z + 0.995),
        (x + 0.75, y + 0.25, z + 0.995),
        (x + 0.25, y + 0.75, z + 0.995),
        (x + 0.75, y + 0.75, z + 0.995),
        (x + 0.005, y + 0.25, z + 0.25),
        (x + 0.005, y + 0.25, z + 0.75),
        (x + 0.005, y + 0.75, z + 0.25),
        (x + 0.005, y + 0.75, z + 0.75),
        (x + 0.995, y + 0.25, z + 0.25),
        (x + 0.995, y + 0.25, z + 0.75),
        (x + 0.995, y + 0.75, z + 0.25),
        (x + 0.995, y + 0.75, z + 0.75),
    ]
}

/// Classification of a bed's 3D visibility from a player's valid eye positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BedVisibility {
    /// Bed center is directly visible (exposed bed); still validated by `check_bed_facing`.
    Exposed,
    /// Bed center is occluded, but a peephole/gap is unobstructed AND current/prev look aims at it.
    PeepholeAligned,
    /// Bed center is occluded, at least one bed sample point IS physically visible through a
    /// peephole/gap, but the player's current/prev look angle has not yet rotated onto it.
    PeepholeLookMissed,
    /// 100% physically sealed (zero geometric LOS to any of the 47 bed sample points, or all eyes
    /// lie inside solid block geometry).
    FullySealed,
}

impl BedVisibility {
    #[inline]
    const fn rank(self) -> u8 {
        match self {
            Self::FullySealed => 0,
            Self::PeepholeLookMissed => 1,
            Self::PeepholeAligned => 2,
            Self::Exposed => 3,
        }
    }
}

#[inline]
const fn is_visibility_clear(vis: BedVisibility) -> bool {
    matches!(vis, BedVisibility::Exposed | BedVisibility::PeepholeAligned)
}

/// Tests whether `bed_pos` is occluded from every valid candidate eye position of `player` using
/// exact 3D multi-box raycast occlusion (`collision::segment_blocked_by_3d_boxes`).
#[allow(clippy::too_many_arguments)]
fn is_bed_occluded_3d<F, P>(
    player: &PlayerCheckData,
    world: &str,
    bed_pos: BlockPos,
    now_ms: u64,
    blocks: &dyn BlockLookup,
    recent_world_places: &F,
    exempt_recent_places: bool,
    ts_exempt: P,
) -> bool
where
    F: Fn(BlockPos) -> Option<u64>,
    P: Fn(u64) -> bool,
{
    !is_visibility_clear(classify_bed_visibility_3d(
        player,
        world,
        bed_pos,
        now_ms,
        blocks,
        recent_world_places,
        exempt_recent_places,
        ts_exempt,
    ))
}

/// Classifies `bed_pos`'s 3D visibility from every valid candidate eye position of `player` using
/// exact 3D multi-box raycast occlusion (`collision::segment_blocked_by_3d_boxes`).
///
/// Fails closed (`BedVisibility::FullySealed`) if all candidate eyes lie inside solid 3D geometry.
#[allow(clippy::too_many_arguments)]
fn classify_bed_visibility_3d<F, P>(
    player: &PlayerCheckData,
    world: &str,
    bed_pos: BlockPos,
    now_ms: u64,
    blocks: &dyn BlockLookup,
    recent_world_places: &F,
    exempt_recent_places: bool,
    ts_exempt: P,
) -> BedVisibility
where
    F: Fn(BlockPos) -> Option<u64>,
    P: Fn(u64) -> bool,
{
    let sample_points = bed_sample_points(bed_pos);

    // Fast path: test directly against `blocks` with zero filtering overhead.
    let fast_vis =
        classify_bed_visibility_with_lookup(player, world, bed_pos, now_ms, blocks, &sample_points);
    if is_visibility_clear(fast_vis) || !exempt_recent_places {
        return fast_vis;
    }

    // Slow path (only reached when not clearly visible AND recent-place exemption is enabled):
    // collect any recently placed cells along representative rays into a stack-allocated array
    // (zero heap allocation and no `Send + Sync` requirement on caller closure `F`).
    let mut exempt_buf = [BlockPos::new(0, 0, 0); 32];
    let mut exempt_len = 0usize;
    let mut push_exempt = |cell: BlockPos| {
        if cell == bed_pos || exempt_len >= exempt_buf.len() {
            return;
        }
        if exempt_buf[..exempt_len].contains(&cell) {
            return;
        }
        if recent_world_places(cell).is_some_and(&ts_exempt) {
            exempt_buf[exempt_len] = cell;
            exempt_len += 1;
        }
    };

    // Scan eye voxels + rays from current/prev eyes to center, 6 face centers, and 8 corners (15 pts).
    let raw_eyes = build_interaction_eyes(player, world, blocks, now_ms);
    for &eye in raw_eyes.as_slice() {
        let eye_cell = BlockPos::new(
            eye.0.floor() as i32,
            eye.1.floor() as i32,
            eye.2.floor() as i32,
        );
        push_exempt(eye_cell);
        for &pt in &sample_points[..15] {
            let _ = dda_segment_clear(eye, pt, Some(bed_pos), |cell| {
                push_exempt(cell);
                false
            });
        }
    }

    if exempt_len == 0 {
        return fast_vis;
    }

    let filtered = ExemptBlockOverlayLookup {
        inner: blocks,
        exempt: &exempt_buf[..exempt_len],
    };
    let filtered_vis = classify_bed_visibility_with_lookup(
        player,
        world,
        bed_pos,
        now_ms,
        &filtered,
        &sample_points,
    );
    if filtered_vis.rank() >= fast_vis.rank() {
        filtered_vis
    } else {
        fast_vis
    }
}

/// Tests whether a full-cube defense block at `target_pos` is 100% geometrically sealed (`FullySealed`,
/// zero unobstructed rays to any of the 47 full-cube sample points), optionally exempting BOTH
/// recently placed AND recently broken blocks (including self-breaks!) via
/// [`ExemptBlockOverlayLookup`] with zero extra chunk locks.
#[allow(clippy::too_many_arguments)]
fn is_full_cube_sealed_3d<FP, FB, P>(
    player: &PlayerCheckData,
    world: &str,
    target_pos: BlockPos,
    now_ms: u64,
    blocks: &dyn BlockLookup,
    sample_points: &[(f64, f64, f64); 47],
    recent_world_places: &FP,
    recent_world_breaks: &FB,
    exempt_recent_changes: bool,
    ts_exempt: P,
) -> bool
where
    FP: Fn(BlockPos) -> Option<u64>,
    FB: Fn(BlockPos) -> Option<u64>,
    P: Fn(u64) -> bool,
{
    let fast_sealed =
        is_full_cube_sealed_with_lookup(player, world, target_pos, now_ms, blocks, sample_points);
    if !fast_sealed || !exempt_recent_changes {
        return fast_sealed;
    }

    let mut exempt_buf = [BlockPos::new(0, 0, 0); 32];
    let mut exempt_len = 0usize;
    let mut push_exempt = |cell: BlockPos| {
        if cell == target_pos || exempt_len >= exempt_buf.len() {
            return;
        }
        if exempt_buf[..exempt_len].contains(&cell) {
            return;
        }
        let place_ok = recent_world_places(cell).is_some_and(&ts_exempt);
        let break_ok = !place_ok && recent_world_breaks(cell).is_some_and(&ts_exempt);
        if place_ok || break_ok {
            exempt_buf[exempt_len] = cell;
            exempt_len += 1;
        }
    };

    // Always inspect the 6 orthogonal face neighbors of `target_pos` plus eye voxels and rays to
    // the 15 primary cube points (center, 6 face centers, 8 corners).
    for (dx, dy, dz) in [
        (-1, 0, 0),
        (1, 0, 0),
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
    ] {
        if let (Some(nx), Some(ny), Some(nz)) = (
            target_pos.x.checked_add(dx),
            target_pos.y.checked_add(dy),
            target_pos.z.checked_add(dz),
        ) {
            push_exempt(BlockPos::new(nx, ny, nz));
        }
    }

    let raw_eyes = build_interaction_eyes(player, world, blocks, now_ms);
    let prev_angles = player
        .prev_tick_angles
        .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 200)
        .map(|(yaw, pitch, _)| (yaw, pitch));
    let mut looks = [look_vector(player.location.yaw, player.location.pitch); 2];
    let mut looks_len = 1usize;
    if let Some((py, pp)) = prev_angles {
        looks[1] = look_vector(py, pp);
        looks_len = 2;
    }
    let cand_looks = &looks[..looks_len];
    let target_aabb = Aabb::from_block_pos(target_pos);
    let max_ray_t = SURVIVAL_DIG_REACH + 1.0;

    for &eye in raw_eyes.as_slice() {
        let eye_cell = BlockPos::new(
            eye.0.floor() as i32,
            eye.1.floor() as i32,
            eye.2.floor() as i32,
        );
        push_exempt(eye_cell);
        for &look in cand_looks {
            if let Some(t) = target_aabb.ray_distance(eye, look, max_ray_t) {
                let hit_pt = (
                    (eye.0 + look.0 * (t + 1e-3))
                        .clamp(target_aabb.min_x + 1e-4, target_aabb.max_x - 1e-4),
                    (eye.1 + look.1 * (t + 1e-3))
                        .clamp(target_aabb.min_y + 1e-4, target_aabb.max_y - 1e-4),
                    (eye.2 + look.2 * (t + 1e-3))
                        .clamp(target_aabb.min_z + 1e-4, target_aabb.max_z - 1e-4),
                );
                let _ = dda_segment_clear(eye, hit_pt, Some(target_pos), |cell| {
                    push_exempt(cell);
                    false
                });
            }
        }
        for &pt in &sample_points[..15] {
            let _ = dda_segment_clear(eye, pt, Some(target_pos), |cell| {
                push_exempt(cell);
                false
            });
        }
    }

    if exempt_len == 0 {
        return true;
    }

    let filtered = ExemptBlockOverlayLookup {
        inner: blocks,
        exempt: &exempt_buf[..exempt_len],
    };
    is_full_cube_sealed_with_lookup(player, world, target_pos, now_ms, &filtered, sample_points)
}

/// Returns `true` iff every candidate eye of `player` is either embedded in solid geometry or
/// blocked along the player's actual current/previous look rays AND all 47 full-cube sample rays
/// to `target_pos`.
fn is_full_cube_sealed_with_lookup(
    player: &PlayerCheckData,
    world: &str,
    target_pos: BlockPos,
    now_ms: u64,
    blocks: &dyn BlockLookup,
    sample_points: &[(f64, f64, f64); 47],
) -> bool {
    let protocol = player.protocol_version;
    let cur_eye = eye_position_for_protocol(&player.location, player.sneaking, protocol);

    let mut cand_locs = [player.location; 3];
    let mut cand_len = 1usize;

    if let Some(prev) = player.prev_location {
        let d2 = prev.distance_squared(&player.location);
        if d2 > 1e-6 && d2 <= 2.25 {
            let prev_eye = eye_position_for_protocol(&prev, player.sneaking, protocol);
            if !eye_inside_solid_box(prev_eye, target_pos, blocks, world, protocol)
                && !segment_blocked_by_3d_boxes(
                    cur_eye,
                    prev_eye,
                    Some(target_pos),
                    blocks,
                    world,
                    protocol,
                )
            {
                cand_locs[cand_len] = prev;
                cand_len += 1;
            }
        }
    }

    let pred_loc = physics_predicted_location(player);
    if player.location.distance_squared(&pred_loc) > 1e-6
        && cand_locs[..cand_len]
            .iter()
            .all(|l| l.distance_squared(&pred_loc) > 1e-6)
    {
        let pred_eye = eye_position_for_protocol(&pred_loc, player.sneaking, protocol);
        if !eye_inside_solid_box(pred_eye, target_pos, blocks, world, protocol)
            && !segment_blocked_by_3d_boxes(
                cur_eye,
                pred_eye,
                Some(target_pos),
                blocks,
                world,
                protocol,
            )
        {
            cand_locs[cand_len] = pred_loc;
            cand_len += 1;
        }
    }

    let recent_sneak_toggle = now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 250;
    let mut raw_eyes = EyeList::new();
    for loc in &cand_locs[..cand_len] {
        push_pose_eyes_for_loc(
            &mut raw_eyes,
            loc,
            player.sneaking,
            recent_sneak_toggle,
            protocol,
            world,
            blocks,
        );
    }

    let mut clear_eyes = EyeList::new();
    for &eye in raw_eyes.as_slice() {
        if !eye_inside_solid_box(eye, target_pos, blocks, world, protocol) {
            clear_eyes.push_dedup(eye);
        }
    }
    if clear_eyes.is_empty() {
        return true;
    }

    // Cast the player's actual current & previous `look` rays against `Aabb::from_block_pos(target_pos)`
    // (matching `classify_bed_visibility_with_lookup`) so narrow diagonal corner/edge peeks where
    // the crosshair hits an exposed edge strip outside the inset 47 sample points stay 0 FP.
    let prev_angles = player
        .prev_tick_angles
        .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 200)
        .map(|(yaw, pitch, _)| (yaw, pitch));
    let mut looks = [look_vector(player.location.yaw, player.location.pitch); 2];
    let mut looks_len = 1usize;
    if let Some((py, pp)) = prev_angles {
        looks[1] = look_vector(py, pp);
        looks_len = 2;
    }
    let cand_looks = &looks[..looks_len];
    let target_aabb = Aabb::from_block_pos(target_pos);
    let max_ray_t = SURVIVAL_DIG_REACH + 1.0;

    for &eye in clear_eyes.as_slice() {
        for &look in cand_looks {
            if let Some(t) = target_aabb.ray_distance(eye, look, max_ray_t) {
                let hit_pt = (
                    (eye.0 + look.0 * (t + 1e-3))
                        .clamp(target_aabb.min_x + 1e-4, target_aabb.max_x - 1e-4),
                    (eye.1 + look.1 * (t + 1e-3))
                        .clamp(target_aabb.min_y + 1e-4, target_aabb.max_y - 1e-4),
                    (eye.2 + look.2 * (t + 1e-3))
                        .clamp(target_aabb.min_z + 1e-4, target_aabb.max_z - 1e-4),
                );
                if !bed_segment_blocked_3d(eye, hit_pt, target_pos, blocks, world, protocol) {
                    return false;
                }
            }
        }
        for &pt in sample_points {
            if !bed_segment_blocked_3d(eye, pt, target_pos, blocks, world, protocol) {
                return false;
            }
        }
    }

    true
}

/// Tests whether `eye -> pt` is blocked by exact 3D block collision boxes (zero flanking inflation).
#[inline]
fn bed_segment_blocked_3d(
    eye: (f64, f64, f64),
    pt: (f64, f64, f64),
    bed_pos: BlockPos,
    blocks: &dyn BlockLookup,
    world: &str,
    protocol: i32,
) -> bool {
    segment_blocked_by_3d_boxes(eye, pt, Some(bed_pos), blocks, world, protocol)
}

/// Core 3D multi-box bed visibility classification against an arbitrary [`BlockLookup`].
fn classify_bed_visibility_with_lookup(
    player: &PlayerCheckData,
    world: &str,
    bed_pos: BlockPos,
    now_ms: u64,
    blocks: &dyn BlockLookup,
    sample_points: &[(f64, f64, f64); 47],
) -> BedVisibility {
    let protocol = player.protocol_version;
    let cur_eye = eye_position_for_protocol(&player.location, player.sneaking, protocol);

    // Build validated candidate locations: current `location`, plus `prev_location` (only if
    // <= 1.5 blocks away and not separated by a solid wall!), plus physics-predicted 1-tick
    // location (only if its eye is clear and unoccluded from `cur_eye`).
    let mut cand_locs = [player.location; 3];
    let mut cand_len = 1usize;

    if let Some(prev) = player.prev_location {
        let d2 = prev.distance_squared(&player.location);
        if d2 > 1e-6 && d2 <= 2.25 {
            let prev_eye = eye_position_for_protocol(&prev, player.sneaking, protocol);
            if !eye_inside_solid_box(prev_eye, bed_pos, blocks, world, protocol)
                && !segment_blocked_by_3d_boxes(
                    cur_eye,
                    prev_eye,
                    Some(bed_pos),
                    blocks,
                    world,
                    protocol,
                )
            {
                cand_locs[cand_len] = prev;
                cand_len += 1;
            }
        }
    }

    let pred_loc = physics_predicted_location(player);
    if player.location.distance_squared(&pred_loc) > 1e-6
        && cand_locs[..cand_len]
            .iter()
            .all(|l| l.distance_squared(&pred_loc) > 1e-6)
    {
        let pred_eye = eye_position_for_protocol(&pred_loc, player.sneaking, protocol);
        if !eye_inside_solid_box(pred_eye, bed_pos, blocks, world, protocol)
            && !segment_blocked_by_3d_boxes(
                cur_eye,
                pred_eye,
                Some(bed_pos),
                blocks,
                world,
                protocol,
            )
        {
            cand_locs[cand_len] = pred_loc;
            cand_len += 1;
        }
    }

    let recent_sneak_toggle = now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 250;
    let mut raw_eyes = EyeList::new();
    for loc in &cand_locs[..cand_len] {
        push_pose_eyes_for_loc(
            &mut raw_eyes,
            loc,
            player.sneaking,
            recent_sneak_toggle,
            protocol,
            world,
            blocks,
        );
    }

    // Filter out eyes embedded inside solid 3D collision boxes.
    let mut clear_eyes = EyeList::new();
    for &eye in raw_eyes.as_slice() {
        if !eye_inside_solid_box(eye, bed_pos, blocks, world, protocol) {
            clear_eyes.push_dedup(eye);
        }
    }

    // CRITICAL: Fail CLOSED when no valid unoccluded eye remains (fixes old `eyes.is_empty()` bypass!).
    if clear_eyes.is_empty() {
        return BedVisibility::FullySealed;
    }

    // Fast path: if the bed center itself (`sample_points[0]`) is directly visible (exposed bed or
    // open-top defense), line of sight is unobstructed (facing check runs separately in `check_bed_facing`).
    let bed_center = sample_points[0];
    for &eye in clear_eyes.as_slice() {
        if !bed_segment_blocked_3d(eye, bed_center, bed_pos, blocks, world, protocol) {
            return BedVisibility::Exposed;
        }
    }

    // Partially occluded bed (e.g. behind a Chest, Slab, Stairs, or Peephole wall):
    // require that in addition to an unobstructed sample point, the player's actual look ray
    // either reaches `bed_aabb` unobstructed OR passes within `18°` (`BEDFUCKER_PARTIAL_LOOK_COS`)
    // of an unobstructed visible sample point.
    let prev_angles = player
        .prev_tick_angles
        .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 200)
        .map(|(yaw, pitch, _)| (yaw, pitch));
    let mut looks = [look_vector(player.location.yaw, player.location.pitch); 2];
    let mut looks_len = 1usize;
    if let Some((py, pp)) = prev_angles {
        looks[1] = look_vector(py, pp);
        looks_len = 2;
    }
    let cand_looks = &looks[..looks_len];

    let x = bed_pos.x as f64;
    let y = bed_pos.y as f64;
    let z = bed_pos.z as f64;
    let bed_aabb = Aabb::new(x, y, z, x + 1.0, y + 0.5625, z + 1.0);
    let max_ray_t = SURVIVAL_DIG_REACH + 1.0;

    let mut any_peephole_clear = false;
    for &eye in clear_eyes.as_slice() {
        for &look in cand_looks {
            if let Some(t) = bed_aabb.ray_distance(eye, look, max_ray_t) {
                let hit_pt = (
                    (eye.0 + look.0 * (t + 1e-3)).clamp(bed_aabb.min_x + 1e-4, bed_aabb.max_x - 1e-4),
                    (eye.1 + look.1 * (t + 1e-3)).clamp(bed_aabb.min_y + 1e-4, bed_aabb.max_y - 1e-4),
                    (eye.2 + look.2 * (t + 1e-3)).clamp(bed_aabb.min_z + 1e-4, bed_aabb.max_z - 1e-4),
                );
                if !bed_segment_blocked_3d(eye, hit_pt, bed_pos, blocks, world, protocol) {
                    return BedVisibility::PeepholeAligned;
                }
            }
        }
        for &pt in &sample_points[1..] {
            if !bed_segment_blocked_3d(eye, pt, bed_pos, blocks, world, protocol) {
                any_peephole_clear = true;
                if cand_looks
                    .iter()
                    .any(|&look| look_dot_to_point(eye, look, pt) >= BEDFUCKER_PARTIAL_LOOK_COS)
                {
                    return BedVisibility::PeepholeAligned;
                }
            }
        }
    }

    if any_peephole_clear {
        BedVisibility::PeepholeLookMissed
    } else {
        BedVisibility::FullySealed
    }
}

/// Verifies that the player's current or previous-tick look vector is at least roughly facing the
/// exposed bed (`dot > -0.15`), catching 180-degree backwards BedFucker cheats while keeping 0 FP.
fn check_bed_facing(
    player: &PlayerCheckData,
    bed_pos: BlockPos,
    eyes: &[(f64, f64, f64)],
    now_ms: u64,
) -> (bool, f64) {
    let prev_angles = player
        .prev_tick_angles
        .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 200)
        .map(|(yaw, pitch, _)| (yaw, pitch));
    let mut angles = [(player.location.yaw, player.location.pitch); 2];
    let mut len = 1usize;
    if let Some(prev) = prev_angles {
        angles[1] = prev;
        len = 2;
    }
    check_bed_facing_for_angles(bed_pos, eyes, &angles[..len])
}

/// Core exposed-bed facing check for an arbitrary slice of `(yaw, pitch)` candidates.
fn check_bed_facing_for_angles(
    bed_pos: BlockPos,
    eyes: &[(f64, f64, f64)],
    angles: &[(f32, f32)],
) -> (bool, f64) {
    let x = bed_pos.x as f64;
    let y = bed_pos.y as f64;
    let z = bed_pos.z as f64;
    let bed_aabb = Aabb::new(x, y, z, x + 1.0, y + 0.5625, z + 1.0);
    let bed_center = (x + 0.5, y + 0.28125, z + 0.5);

    // If eye is essentially inside/touching the bed center, skip facing rejection.
    let min_center_dist = eyes
        .iter()
        .map(|eye| {
            let dx = bed_center.0 - eye.0;
            let dy = bed_center.1 - eye.1;
            let dz = bed_center.2 - eye.2;
            (dx * dx + dy * dy + dz * dz).sqrt()
        })
        .fold(f64::INFINITY, f64::min);
    if min_center_dist <= 0.65 {
        return (true, 1.0);
    }

    let sample_targets = [
        bed_center,
        (x + 0.5, y + 0.5625, z + 0.5),
        (x + 0.005, y + 0.005, z + 0.005),
        (x + 0.995, y + 0.005, z + 0.005),
        (x + 0.005, y + 0.005, z + 0.995),
        (x + 0.995, y + 0.005, z + 0.995),
        (x + 0.005, y + 0.5625, z + 0.005),
        (x + 0.995, y + 0.5625, z + 0.005),
        (x + 0.005, y + 0.5625, z + 0.995),
        (x + 0.995, y + 0.5625, z + 0.995),
    ];

    let mut best_dot = f64::NEG_INFINITY;
    for &eye in eyes {
        let closest = bed_aabb.closest_point(eye.0, eye.1, eye.2);
        for &(yaw, pitch) in angles {
            let look = look_vector(yaw, pitch);
            best_dot = best_dot.max(look_dot_to_point(eye, look, closest));
            for &target in &sample_targets {
                best_dot = best_dot.max(look_dot_to_point(eye, look, target));
            }
            if best_dot > BEDFUCKER_MIN_FACING_DOT {
                return (true, best_dot);
            }
        }
    }

    (best_dot > BEDFUCKER_MIN_FACING_DOT, best_dot)
}

/// Verifies that the player is not severely facing away (`dot < -0.35`) when breaking an exposed
/// full-cube BedWars defense block, evaluating current and previous-tick look angles.
fn check_full_cube_facing(
    player: &PlayerCheckData,
    pos: BlockPos,
    eyes: &[(f64, f64, f64)],
    now_ms: u64,
) -> (bool, f64) {
    let prev_angles = player
        .prev_tick_angles
        .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 200)
        .map(|(yaw, pitch, _)| (yaw, pitch));
    let mut angles = [(player.location.yaw, player.location.pitch); 2];
    let mut len = 1usize;
    if let Some(prev) = prev_angles {
        angles[1] = prev;
        len = 2;
    }

    let x = pos.x as f64;
    let y = pos.y as f64;
    let z = pos.z as f64;
    let block_aabb = Aabb::from_block_pos(pos);
    let center = (x + 0.5, y + 0.5, z + 0.5);

    let min_aabb_dist = eyes
        .iter()
        .map(|eye| block_aabb.distance_to_point(eye.0, eye.1, eye.2))
        .fold(f64::INFINITY, f64::min);
    if min_aabb_dist <= 0.35 {
        return (true, 1.0);
    }

    let sample_targets = [
        center,
        (x + 0.5, y + 0.995, z + 0.5),
        (x + 0.5, y + 0.005, z + 0.5),
        (x + 0.005, y + 0.005, z + 0.005),
        (x + 0.995, y + 0.005, z + 0.005),
        (x + 0.005, y + 0.005, z + 0.995),
        (x + 0.995, y + 0.005, z + 0.995),
        (x + 0.005, y + 0.995, z + 0.005),
        (x + 0.995, y + 0.995, z + 0.005),
        (x + 0.005, y + 0.995, z + 0.995),
        (x + 0.995, y + 0.995, z + 0.995),
    ];

    let mut best_dot = f64::NEG_INFINITY;
    for &eye in eyes {
        let closest = block_aabb.closest_point(eye.0, eye.1, eye.2);
        for &(yaw, pitch) in &angles[..len] {
            let look = look_vector(yaw, pitch);
            best_dot = best_dot.max(look_dot_to_point(eye, look, closest));
            for &target in &sample_targets {
                best_dot = best_dot.max(look_dot_to_point(eye, look, target));
            }
            if best_dot >= DEFENSE_MIN_FACING_DOT {
                return (true, best_dot);
            }
        }
    }

    (best_dot >= DEFENSE_MIN_FACING_DOT, best_dot)
}

#[inline]
fn clear_bed_dig_state(player: &mut PlayerCheckData) {
    player.dig_start_bed_pos = None;
    player.dig_start_bed_los_clear = false;
    player.dig_start_bed_flagged = false;
    player.pending_bed_break = None;
    player.last_bed_occ_check = None;
}

#[inline]
fn clear_defense_dig_state(player: &mut PlayerCheckData) {
    player.dig_start_defense_pos = None;
    player.dig_start_defense_los_clear = false;
    player.dig_start_defense_flagged = false;
}

#[inline]
fn clear_fastbreak_dig_state(player: &mut PlayerCheckData, clear_bed: bool) {
    player.digging_start_ms = None;
    player.digging_target = None;
    player.digging_block_id = None;
    player.dig_start_client_tick = None;
    player.haste_at_dig_start = 0;
    player.mining_fatigue_at_dig_start = 0;
    player.dig_saw_airborne = false;
    player.dig_saw_water = false;
    player.dig_airborne_ticks = 0;
    player.dig_total_ticks = 0;
    player.dig_accum_progress = 0.0;
    if clear_bed {
        clear_bed_dig_state(player);
    }
}

#[inline]
fn clear_all_dig_state(player: &mut PlayerCheckData) {
    clear_fastbreak_dig_state(player, true);
    clear_defense_dig_state(player);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const IRON_PICKAXE: i16 = 257;
    const DIAMOND_PICKAXE: i16 = 278;
    const GOLD_PICKAXE: i16 = 285;
    const SHEARS: i16 = 359;

    struct MapWorld {
        blocks: HashMap<BlockPos, BlockState>,
        get_calls: AtomicUsize,
    }

    impl MapWorld {
        fn new() -> Self {
            Self {
                blocks: HashMap::new(),
                get_calls: AtomicUsize::new(0),
            }
        }

        fn set(&mut self, x: i32, y: i32, z: i32, state: BlockState) {
            self.blocks.insert(BlockPos::new(x, y, z), state);
        }
    }

    impl BlockLookup for MapWorld {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            self.get_calls.fetch_add(1, Ordering::Relaxed);
            self.blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
        }
    }

    fn make_player(loc: Location) -> PlayerCheckData {
        let mut p = PlayerCheckData::new(
            Uuid::from_u128(1),
            "TestPlayer".to_string(),
            "world".to_string(),
            loc,
            GameMode::Survival,
        );
        p.exempt_ticks = 0;
        p
    }

    fn no_breaks(_: BlockPos) -> Option<(u64, Option<Uuid>)> {
        None
    }

    fn no_places(_: BlockPos) -> Option<u64> {
        None
    }

    // ========================================================================
    // Legitimate Gameplay — Zero False Positives
    // ========================================================================

    #[test]
    fn legit_ninja_and_telly_bridge_zero_fp() {
        let mut world = MapWorld::new();
        world.set(0, 63, 0, BlockState::new(block::WOOL, 0));
        world.set(0, 63, 1, BlockState::new(block::WOOL, 0));

        // 1. Ninja bridge (sneaking near block edge looking back/down at South face of (0,63,0))
        let mut ninja = make_player(Location::new(0.5, 64.0, 1.15, 180.0, 70.0, true));
        ninja.sneaking = true;
        ninja.protocol_version = 769;
        let f_ninja = check_scaffold_place(
            &mut ninja,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            1000,
        );
        assert!(f_ninja.is_none(), "legit Ninja bridge false-flagged: {:?}", f_ninja);

        // 2. Telly bridge (Action-before-Look 180-deg flick: player jumps forward looking up/ahead
        //    away from the clicked South face of (0,63,1), places block, then Look packet arrives
        //    25ms later facing the placed block -> refunded!)
        let mut telly = make_player(Location::new(0.5, 64.5, 2.35, 0.0, -10.0, false));
        telly.has_received_movement = true;
        telly.protocol_version = 47;
        let f_telly = check_scaffold_place(
            &mut telly,
            "world",
            BlockPos::new(0, 63, 2),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            2000,
        );
        assert!(f_telly.is_none(), "Telly 1st flick should buffer cleanly: {:?}", f_telly);
        assert!(telly.pending_scaffold_place.is_some());
        assert!((telly.scaffold_angle_buffer - 1.0).abs() < 1e-6);

        // Next Move/Look arrives 25ms later looking down/back at the South face of (0,63,1)
        let post_loc = Location::new(0.5, 64.4, 2.45, 180.0, 74.0, false);
        assert!(verify_pending_scaffold_place(
            &mut telly,
            &post_loc,
            "world",
            &world,
            2025,
        ));
        assert!(
            telly.scaffold_angle_buffer.abs() < 1e-9,
            "Telly post-look confirmation must refund scaffold_angle_buffer"
        );
    }

    #[test]
    fn legit_replacing_tallgrass_fire_and_placing_against_cobweb_and_partials() {
        let mut world = MapWorld::new();
        world.set(0, 64, 1, BlockState::new(block::TALLGRASS, 1));
        world.set(1, 64, 1, BlockState::new(block::FIRE, 0));
        world.set(2, 64, 1, BlockState::new(block::WEB, 0));
        world.set(3, 64, 1, BlockState::new(block::STONE_SLAB, 0)); // bottom slab (top y=0.5)
        world.set(4, 64, 1, BlockState::new(block::CHEST, 2));
        world.set(5, 64, 1, BlockState::new(block::TORCH, 5));

        let mut p = make_player(Location::new(0.5, 64.0, 0.2, 0.0, 45.0, true));
        p.protocol_version = 769;

        // Replacing tallgrass in place (cursor cy=0.3 valid!)
        assert!(check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(0, 64, 1),
            Direction::Up.to_u8(),
            true,
            Some((0.5, 0.3, 0.5)),
            &world,
            no_breaks,
            false,
            1000,
        )
        .is_none());

        // Replacing FIRE in place
        p.location = Location::new(1.5, 64.0, 0.2, 0.0, 45.0, true);
        assert!(check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(1, 64, 1),
            Direction::Up.to_u8(),
            true,
            Some((0.5, 0.2, 0.5)),
            &world,
            no_breaks,
            false,
            1050,
        )
        .is_none());

        // Placing against COBWEB
        p.location = Location::new(2.5, 64.0, 0.2, 0.0, 45.0, true);
        assert!(check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(2, 65, 1),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 0.5, 0.5)),
            &world,
            no_breaks,
            false,
            1100,
        )
        .is_none());

        // Placing on top of bottom STONE_SLAB with cy=0.5 (partial block!)
        p.location = Location::new(3.5, 64.0, 0.2, 0.0, 50.0, true);
        assert!(check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(3, 65, 1),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 0.5, 0.5)),
            &world,
            no_breaks,
            false,
            1150,
        )
        .is_none());

        // Placing on top of CHEST with cy=0.875 and TORCH with cy=0.6
        p.location = Location::new(4.5, 64.0, 0.2, 0.0, 45.0, true);
        assert!(check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(4, 65, 1),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 0.875, 0.5)),
            &world,
            no_breaks,
            false,
            1200,
        )
        .is_none());

        p.location = Location::new(5.5, 64.0, 0.2, 0.0, 45.0, true);
        assert!(check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(5, 65, 1),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 0.6, 0.5)),
            &world,
            no_breaks,
            false,
            1250,
        )
        .is_none());
    }

    #[test]
    fn legit_bed_peephole_1_8_9_and_1_21_4_sneak_zero_fp() {
        let mut world = MapWorld::new();
        let bed = BlockPos::new(0, 64, 0);
        world.set(0, 64, 0, BlockState::new(block::BED, 0));
        // Encase bed completely EXCEPT a 1-block peephole at (0, 64, 1); overhang solid at (0, 65, 1)
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if (dx == 0 && dy == 0 && dz == 0) || (dx == 0 && dy == 0 && dz == 1) {
                        continue;
                    }
                    world.set(dx, 64 + dy, dz, BlockState::new(block::STONE, 0));
                }
            }
        }

        // 1.8.9 sneaking player peeking under (0,65,1) through 1-block peephole (0,64,1) from z=3.5
        let mut p18 = make_player(Location::new(0.5, 64.0, 3.5, 180.0, 22.0, true));
        p18.protocol_version = 47;
        p18.sneaking = true;
        let f18 = check_bedfucker(
            &mut p18,
            "world",
            bed,
            dig_status::START,
            &world,
            no_places,
            no_places,
            1000,
        );
        assert!(f18.is_none(), "1.8.9 peephole sneak false-flagged BedFucker: {:?}", f18);

        // 1.21.4 sneaking player (1.27 eye height) peeking close at z=2.3 under (0,65,1)
        let mut p121 = make_player(Location::new(0.5, 64.0, 2.3, 180.0, 42.0, true));
        p121.protocol_version = 769;
        p121.sneaking = true;
        let f121 = check_bedfucker(
            &mut p121,
            "world",
            bed,
            dig_status::START,
            &world,
            no_places,
            no_places,
            1000,
        );
        assert!(f121.is_none(), "1.21.4 peephole sneak false-flagged BedFucker: {:?}", f121);
    }

    #[test]
    fn legit_fastbreak_shears_eff5_wool_endstone_haste2_tnt_and_mid_dig_fatigue() {
        let mut world = MapWorld::new();
        let wool = BlockPos::new(0, 64, 1);
        let endstone = BlockPos::new(1, 64, 1);
        let tnt = BlockPos::new(2, 64, 1);
        let bed = BlockPos::new(3, 64, 1);
        world.set(0, 64, 1, BlockState::new(block::WOOL, 0));
        world.set(1, 64, 1, BlockState::new(block::END_STONE, 0));
        world.set(2, 64, 1, BlockState::new(block::TNT, 0));
        world.set(3, 64, 1, BlockState::new(block::BED, 0));

        let mut p = make_player(Location::new(1.5, 64.0, 0.0, 0.0, 10.0, true));

        // 1. Shears + Eff V on Wool -> instant break (0ms, even 4 in 1 tick) -> 0 FP!
        for _ in 0..4 {
            assert!(check_fastbreak_dig(
                &mut p, "world", wool, dig_status::START, 2, Some(SHEARS), 5, &world, 1000, 20
            )
            .is_empty());
            assert!(check_fastbreak_dig(
                &mut p, "world", wool, dig_status::FINISH, 2, Some(SHEARS), 5, &world, 1000, 20
            )
            .is_empty());
        }

        // 2. Diamond Pickaxe + Eff III + Haste II on End Stone (4 ticks -> 3 elapsed = 150ms) -> 0 FP!
        p.haste_amplifier = 2;
        assert!(check_fastbreak_dig(
            &mut p, "world", endstone, dig_status::START, 2, Some(DIAMOND_PICKAXE), 3, &world, 2000, 40
        )
        .is_empty());
        assert!(check_fastbreak_dig(
            &mut p, "world", endstone, dig_status::FINISH, 2, Some(DIAMOND_PICKAXE), 3, &world, 2150, 43
        )
        .is_empty());

        // 3. Gold Pickaxe + Eff III + Haste II on End Stone (3 ticks -> 2 elapsed = 100ms) -> 0 FP!
        assert!(check_fastbreak_dig(
            &mut p, "world", endstone, dig_status::START, 2, Some(GOLD_PICKAXE), 3, &world, 2500, 50
        )
        .is_empty());
        assert!(check_fastbreak_dig(
            &mut p, "world", endstone, dig_status::FINISH, 2, Some(GOLD_PICKAXE), 3, &world, 2600, 52
        )
        .is_empty());
        p.haste_amplifier = 0;

        // 4. TNT instant break (0ms, even airborne & fatigued) -> 0 FP!
        p.location.on_ground = false;
        p.mining_fatigue_amplifier = 3;
        p.mining_fatigue_active_after_ms = 0;
        assert!(check_fastbreak_dig(
            &mut p, "world", tnt, dig_status::START, 2, Some(0), 0, &world, 3000, 60
        )
        .is_empty());
        assert!(check_fastbreak_dig(
            &mut p, "world", tnt, dig_status::FINISH, 2, Some(0), 0, &world, 3000, 60
        )
        .is_empty());
        p.location.on_ground = true;
        p.mining_fatigue_amplifier = 0;

        // 5. Mining Fatigue activating MID-DIG (BedWars trap) -> 0 FP!
        assert!(check_fastbreak_dig(
            &mut p, "world", bed, dig_status::START, 2, Some(0), 0, &world, 4000, 80
        )
        .is_empty());
        p.mining_fatigue_amplifier = 1;
        p.mining_fatigue_active_after_ms = 4200; // active before FINISH at 4250
        let f_mid = check_fastbreak_dig(
            &mut p, "world", bed, dig_status::FINISH, 2, Some(0), 0, &world, 4250, 85,
        );
        assert!(f_mid.is_empty(), "mid-dig Miner Fatigue trap false-flagged: {:?}", f_mid);

        // 6. Perf invariant: CANCEL does 0 `blocks.get_block()` calls!
        world.get_calls.store(0, Ordering::Relaxed);
        assert!(check_fastbreak_dig(
            &mut p, "world", endstone, dig_status::CANCEL, 2, Some(0), 0, &world, 4500, 90
        )
        .is_empty());
        assert_eq!(world.get_calls.load(Ordering::Relaxed), 0);
    }

    // ========================================================================
    // Cheats — True Positives
    // ========================================================================

    #[test]
    fn cheat_airplace_reach_backwards_scaffold_and_bad_cursor() {
        let mut world = MapWorld::new();
        world.set(0, 63, 0, BlockState::new(block::STONE, 0));
        world.set(0, 63, 1, BlockState::new(block::STONE, 0));
        world.set(0, 63, 2, BlockState::new(block::STONE, 0));

        // 1. AirPlace (2 attempts cross setback_vl = 4.0, detail_zh contains "凌空")
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 45.0, true));
        let f_air1 = check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(0, 75, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.0, 0.5)),
            &world,
            no_breaks,
            false,
            1000,
        )
        .expect("1st AirPlace must flag");
        assert_eq!(f_air1.check, CheckType::Scaffold);
        assert!((f_air1.vl - 2.5).abs() < 1e-9);
        assert!(f_air1.detail_zh.contains("凌空"));
        p.vl_map[CheckType::Scaffold.index()] += f_air1.vl;

        let f_air2 = check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(0, 76, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.0, 0.5)),
            &world,
            no_breaks,
            false,
            1050,
        )
        .expect("2nd AirPlace must flag");
        assert_eq!(f_air2.check, CheckType::Scaffold);
        assert!(f_air2.force_cancel);
        assert!(f_air2.detail_zh.contains("凌空"));
        p.vl_map[CheckType::Scaffold.index()] += f_air2.vl;
        assert!(p.vl(CheckType::Scaffold) >= 4.0);

        // 2. 7.5-block & 50-block place reach -> immediate blatant cancel, detail_zh contains "距离"
        let mut p_reach75 = make_player(Location::new(0.5, 64.0, -7.5, 0.0, 10.0, true));
        let f_r75 = check_scaffold_place(
            &mut p_reach75,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            1100,
        )
        .expect("7.5-block place reach must flag");
        assert_eq!(f_r75.check, CheckType::Scaffold);
        assert!((f_r75.vl - 4.5).abs() < 1e-9);
        assert!(f_r75.force_cancel);
        assert!(f_r75.detail_zh.contains("距离"));

        let mut p_reach50 = make_player(Location::new(0.5, 64.0, -50.0, 0.0, 0.0, true));
        let f_r50 = check_scaffold_place(
            &mut p_reach50,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            1100,
        )
        .expect("50-block place reach must flag");
        assert_eq!(f_r50.check, CheckType::Scaffold);
        assert!(f_r50.force_cancel);
        assert!(f_r50.detail_zh.contains("距离"));

        // 3. Backwards Scaffold (moving forward looking straight ahead yaw=0, pitch=0) -> "视角"
        let mut p_back = make_player(Location::new(0.5, 64.0, 1.0, 0.0, 0.0, true));
        p_back.has_received_movement = true;
        let _buf1 = check_scaffold_place(
            &mut p_back,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            1200,
        );
        let back_loc = Location::new(0.5, 64.0, 2.0, 0.0, 0.0, true);
        p_back.location = back_loc;
        assert!(!verify_pending_scaffold_place(
            &mut p_back,
            &back_loc,
            "world",
            &world,
            1240,
        ));
        let f_back = check_scaffold_place(
            &mut p_back,
            "world",
            BlockPos::new(0, 63, 2),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            1250,
        )
        .expect("2nd backwards Scaffold placement after failed post-look must flag");
        assert_eq!(f_back.check, CheckType::Scaffold);
        assert!(f_back.force_cancel);
        assert!(f_back.detail_zh.contains("视角"));

        // 4. Bad cursor bounds (NaN, >1.001, and impossible full-cube plane on protocol >= 107)
        let mut p_cur = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 80.0, true));
        p_cur.protocol_version = 769;
        let f_nan = check_scaffold_place(
            &mut p_cur,
            "world",
            BlockPos::new(0, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((f32::NAN, 1.0, 0.5)),
            &world,
            no_breaks,
            false,
            1300,
        )
        .expect("NaN cursor must flag");
        assert_eq!(f_nan.check, CheckType::BadPackets);
        assert!(f_nan.force_cancel);

        let f_oob = check_scaffold_place(
            &mut p_cur,
            "world",
            BlockPos::new(0, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.25, 0.5)),
            &world,
            no_breaks,
            false,
            1350,
        )
        .expect("out-of-range cursor must flag");
        assert_eq!(f_oob.check, CheckType::BadPackets);
        assert!(f_oob.force_cancel);

        let f_plane = check_scaffold_place(
            &mut p_cur,
            "world",
            BlockPos::new(0, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 0.02, 0.5)),
            &world,
            no_breaks,
            false,
            1400,
        )
        .expect("impossible +Y cursor on full cube must flag");
        assert_eq!(f_plane.check, CheckType::Scaffold);
        assert!(f_plane.force_cancel);
    }

    #[test]
    fn cheat_fastbreak_obsidian_subtle_airborne_underwater_and_nuker() {
        let mut world = MapWorld::new();
        let obs = BlockPos::new(0, 64, 1);
        let stone = BlockPos::new(1, 64, 1);
        let wool1 = BlockPos::new(0, 64, 2);
        let wool2 = BlockPos::new(1, 64, 2);
        let wool3 = BlockPos::new(2, 64, 2);
        world.set(0, 64, 1, BlockState::new(block::OBSIDIAN, 0));
        world.set(1, 64, 1, BlockState::new(block::STONE, 0));
        world.set(0, 64, 2, BlockState::new(block::WOOL, 0));
        world.set(1, 64, 2, BlockState::new(block::WOOL, 0));
        world.set(2, 64, 2, BlockState::new(block::WOOL, 0));

        // 1. 1-tick Obsidian FastBreak (Diamond Pickaxe = 188 ticks -> 187 elapsed = 9350ms)
        let mut p = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        assert!(check_fastbreak_dig(
            &mut p, "world", obs, dig_status::START, 2, Some(DIAMOND_PICKAXE), 0, &world, 1000, 20
        )
        .is_empty());
        let f_obs1 = check_fastbreak_dig(
            &mut p, "world", obs, dig_status::FINISH, 2, Some(DIAMOND_PICKAXE), 0, &world, 1050, 21,
        );
        assert!(f_obs1
            .iter()
            .any(|f| f.check == CheckType::FastBreak && f.force_cancel && (f.vl - 3.5).abs() < 1e-9));

        // 2. 30% Subtle FastBreak on Obsidian (187 * 0.70 = 131 ticks = 6550ms -> 2nd hit flags!)
        let mut p_sub = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        assert!(check_fastbreak_dig(
            &mut p_sub, "world", obs, dig_status::START, 2, Some(DIAMOND_PICKAXE), 0, &world, 2000, 40
        )
        .is_empty());
        let _f_sub1 = check_fastbreak_dig(
            &mut p_sub, "world", obs, dig_status::FINISH, 2, Some(DIAMOND_PICKAXE), 0, &world, 8550, 171,
        );
        assert!(check_fastbreak_dig(
            &mut p_sub, "world", obs, dig_status::START, 2, Some(DIAMOND_PICKAXE), 0, &world, 9000, 180
        )
        .is_empty());
        let f_sub2 = check_fastbreak_dig(
            &mut p_sub, "world", obs, dig_status::FINISH, 2, Some(DIAMOND_PICKAXE), 0, &world, 15550, 311,
        );
        assert!(
            f_sub2.iter().any(|f| f.check == CheckType::FastBreak && f.force_cancel),
            "30% subtle FastBreak must flag after buffer: {:?}",
            f_sub2
        );

        // 3. 5x Airborne FastBreak (Stone + Iron Pickaxe: 8 ticks grounded vs 40 ticks airborne;
        //    cheater finishes in grounded time 350ms while airborne!)
        let mut p_air = make_player(Location::new(1.5, 64.0, 0.0, 0.0, 0.0, false));
        assert!(check_fastbreak_dig(
            &mut p_air, "world", stone, dig_status::START, 2, Some(IRON_PICKAXE), 0, &world, 1000, 20
        )
        .is_empty());
        let f_air = check_fastbreak_dig(
            &mut p_air, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, 1350, 27,
        );
        assert!(
            f_air.iter().any(|f| f.check == CheckType::FastBreak && f.force_cancel),
            "5x airborne FastBreak must flag: {:?}",
            f_air
        );

        // 4. 5x Underwater FastBreak (eyes submerged in 2-deep water; finishes in grounded time 350ms!)
        world.set(1, 64, 0, BlockState::new(block::WATER, 0));
        world.set(1, 65, 0, BlockState::new(block::WATER, 0));
        let mut p_water = make_player(Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(check_fastbreak_dig(
            &mut p_water, "world", stone, dig_status::START, 2, Some(IRON_PICKAXE), 0, &world, 1000, 20
        )
        .is_empty());
        let f_water = check_fastbreak_dig(
            &mut p_water, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, 1350, 27,
        );
        assert!(
            f_water.iter().any(|f| f.check == CheckType::FastBreak && f.force_cancel),
            "5x underwater FastBreak must flag: {:?}",
            f_water
        );

        // 5. 3-block/tick Nuker -> detail_zh MUST contain "范围秒挖"
        let mut p_nuke = make_player(Location::new(1.0, 64.0, 0.5, 0.0, 0.0, true));
        let mut saw_nuker = false;
        for pos in [wool1, wool2, wool3] {
            let _ = check_fastbreak_dig(
                &mut p_nuke, "world", pos, dig_status::START, 2, None, 0, &world, 5000, 100,
            );
            let f = check_fastbreak_dig(
                &mut p_nuke, "world", pos, dig_status::FINISH, 2, None, 0, &world, 5100, 102,
            );
            if f.iter().any(|x| {
                x.check == CheckType::FastBreak && x.force_cancel && x.detail_zh.contains("范围秒挖")
            }) {
                saw_nuker = true;
            }
        }
        assert!(saw_nuker, "3-block/tick Nuker must flag with '范围秒挖'");
    }

    #[test]
    fn cheat_bedfucker_through_stone_glass_stairs_slabs_chests_backwards_and_walk_behind_wall() {
        let bed = BlockPos::new(0, 64, 0);

        // Helper: fully encase bed in 3x2x3 shell using `shell_state`
        let make_encased_world = |shell_state: BlockState| {
            let mut w = MapWorld::new();
            w.set(0, 64, 0, BlockState::new(block::BED, 0));
            for dx in -1..=1 {
                for dz in -1..=1 {
                    for dy in 0..=1 {
                        if dx == 0 && dy == 0 && dz == 0 {
                            continue;
                        }
                        w.set(dx, 64 + dy, dz, shell_state);
                    }
                }
            }
            w
        };

        // 1. Stone, Glass (20), Stained Glass (95), Upright Stairs facing -Z (tall side toward +Z)
        for (label, state) in [
            ("stone", BlockState::new(block::STONE, 0)),
            ("glass", BlockState::new(block::GLASS, 0)),
            ("stained_glass", BlockState::new(block::STAINED_GLASS, 14)),
            ("stairs", BlockState::new(block::OAK_STAIRS, 2)), // +Z step half is full 0..1 height
        ] {
            let w = make_encased_world(state);
            let mut cheater = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
            let f_start = check_bedfucker(
                &mut cheater,
                "world",
                bed,
                dig_status::START,
                &w,
                no_places,
                no_places,
                1000,
            )
            .unwrap_or_else(|| panic!("BedFucker through {label} must flag on START"));
            assert_eq!(f_start.check, CheckType::BedFucker);
            assert!((f_start.vl - 2.5).abs() < 1e-9);
            assert!(f_start.force_cancel);

            // FINISH on the same encased bed emits 0 VL + force_cancel (no double VL charge!)
            let f_fin = check_bedfucker(
                &mut cheater,
                "world",
                bed,
                dig_status::FINISH,
                &w,
                no_places,
                no_places,
                1300,
            )
            .unwrap_or_else(|| panic!("BedFucker FINISH on {label} must cancel"));
            assert_eq!(f_fin.check, CheckType::BedFucker);
            assert!(f_fin.vl.abs() < 1e-9);
            assert!(f_fin.force_cancel);
        }

        // 2. Top Slabs wrapping bed (top slab at y=64 [64.5..65.0] + stone above + solid floor):
        //    player standing at y=64.0 (eye 65.62) looking down through top slab at (0,64,1)
        let mut slab_world = make_encased_world(BlockState::new(block::STONE, 0));
        slab_world.set(0, 64, 1, BlockState::new(block::STONE_SLAB, 0x08)); // top half slab!
        let mut p_slab = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 25.0, true));
        let f_slab = check_bedfucker(
            &mut p_slab,
            "world",
            bed,
            dig_status::START,
            &slab_world,
            no_places,
            no_places,
            1000,
        );
        assert!(
            f_slab.as_ref().is_some_and(|f| f.check == CheckType::BedFucker && f.force_cancel),
            "BedFucker through top slab must flag: {:?}",
            f_slab
        );

        // 3. Chest occluding bed inside a stone corridor
        let mut chest_world = make_encased_world(BlockState::new(block::STONE, 0));
        chest_world.set(0, 64, 1, BlockState::new(block::CHEST, 3));
        let mut p_chest = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 25.0, true));
        let f_chest = check_bedfucker(
            &mut p_chest,
            "world",
            bed,
            dig_status::START,
            &chest_world,
            no_places,
            no_places,
            1000,
        );
        assert!(
            f_chest.as_ref().is_some_and(|f| f.check == CheckType::BedFucker && f.force_cancel),
            "BedFucker through chest must flag: {:?}",
            f_chest
        );

        // 4. Eyes inside solid wall (fixes old `eyes.is_empty()` bypass!)
        let mut solid_eye_world = MapWorld::new();
        solid_eye_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        solid_eye_world.set(0, 65, 2, BlockState::new(block::STONE, 0)); // eye cell at (0,65,2) is solid!
        solid_eye_world.set(0, 64, 2, BlockState::new(block::STONE, 0));
        let mut p_phase = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        let f_phase = check_bedfucker(
            &mut p_phase,
            "world",
            bed,
            dig_status::START,
            &solid_eye_world,
            no_places,
            no_places,
            1000,
        );
        assert!(
            f_phase.as_ref().is_some_and(|f| f.check == CheckType::BedFucker && f.force_cancel),
            "Eye inside solid block must fail closed as occluded: {:?}",
            f_phase
        );

        // 5. Exposed bed broken while facing 180 degrees away (yaw=0 faces +Z, bed is at -Z)
        let mut open_world = MapWorld::new();
        open_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        let mut p_away = make_player(Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true));
        let f_away = check_bedfucker(
            &mut p_away,
            "world",
            bed,
            dig_status::START,
            &open_world,
            no_places,
            no_places,
            1000,
        );
        assert!(
            f_away.as_ref().is_some_and(|f| f.check == CheckType::BedFucker && f.force_cancel),
            "Breaking exposed bed while facing 180 deg away must flag: {:?}",
            f_away
        );

        // 6. Walk-behind-OLD-wall bypass after verified START:
        //    Pre-existing wall at x=1..=4, z=1 (y=64..=65); opening at x=0, z=1!
        let mut wall_world = MapWorld::new();
        wall_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        for x in 1..=4 {
            for y in 64..=65 {
                wall_world.set(x, y, 1, BlockState::new(block::STONE, 0));
            }
        }
        // Also seal side at x=1, z=0 so behind the wall at x=3.5 there is zero LOS to bed
        wall_world.set(1, 64, 0, BlockState::new(block::STONE, 0));
        wall_world.set(1, 65, 0, BlockState::new(block::STONE, 0));

        let mut p_walk = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        assert!(
            check_bedfucker(
                &mut p_walk,
                "world",
                bed,
                dig_status::START,
                &wall_world,
                no_places,
                no_places,
                1000,
            )
            .is_none(),
            "START through opening must pass cleanly"
        );
        // Cheater walks 3 blocks behind the OLD solid wall to x=3.5 and sends FINISH
        p_walk.prev_location = Some(Location::new(3.0, 64.0, 2.5, 180.0, 20.0, true));
        p_walk.location = Location::new(3.5, 64.0, 2.5, 180.0, 20.0, true);
        let f_walk = check_bedfucker(
            &mut p_walk,
            "world",
            bed,
            dig_status::FINISH,
            &wall_world,
            no_places,
            no_places,
            1300,
        );
        assert!(
            f_walk.as_ref().is_some_and(|f| f.check == CheckType::BedFucker && f.force_cancel),
            "Walking >1.5 blocks behind pre-existing wall after START must flag BedFucker: {:?}",
            f_walk
        );

        // Contrast: Defender placing NEW wool over peephole after START while attacker stays put -> 0 FP!
        let mut def_world = MapWorld::new();
        def_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        let mut p_legit = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        assert!(
            check_bedfucker(
                &mut p_legit,
                "world",
                bed,
                dig_status::START,
                &def_world,
                no_places,
                no_places,
                2000,
            )
            .is_none()
        );
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    def_world.set(dx, 64 + dy, dz, BlockState::new(block::WOOL, 0));
                }
            }
        }
        let f_def = check_bedfucker(
            &mut p_legit,
            "world",
            bed,
            dig_status::FINISH,
            &def_world,
            |_| Some(2100),
            no_places,
            2300,
        );
        assert!(
            f_def.is_none(),
            "Defender placing new wool over peephole mid-break must not FP BedFucker: {:?}",
            f_def
        );
    }

    #[test]
    fn edge_cases_airplace_grace_shallow_water_unbreakable_no_start_crawl_and_bed_reach() {
        let mut world = MapWorld::new();
        let ref_pos = BlockPos::new(0, 63, 0);
        let target_pos = BlockPos::new(0, 64, 0);
        let stone = BlockPos::new(1, 64, 1);
        let bedrock = BlockPos::new(2, 64, 1);
        world.set(1, 64, 1, BlockState::new(block::STONE, 0));
        world.set(2, 64, 1, BlockState::new(block::BEDROCK, 0));

        // 1. AirPlace 1-RTT grace: broken by ANOTHER player or EXPLOSION exempts; SELF-break flags!
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        let other = Uuid::from_u128(99);
        assert!(check_scaffold_place(
            &mut p,
            "world",
            target_pos,
            Direction::Up.to_u8(),
            false,
            None,
            &world,
            |bp| (bp == ref_pos).then_some((1000, Some(other))),
            false,
            1200,
        )
        .is_none());
        assert!(check_scaffold_place(
            &mut p,
            "world",
            target_pos,
            Direction::Up.to_u8(),
            false,
            None,
            &world,
            |bp| (bp == ref_pos).then_some((1000, None)),
            false,
            1200,
        )
        .is_none());
        assert!(check_scaffold_place(
            &mut p,
            "world",
            target_pos,
            Direction::Up.to_u8(),
            false,
            None,
            &world,
            no_breaks,
            true,
            1200,
        )
        .is_none());
        let self_id = p.uuid;
        let f_self = check_scaffold_place(
            &mut p,
            "world",
            target_pos,
            Direction::Up.to_u8(),
            false,
            None,
            &world,
            |bp| (bp == ref_pos).then_some((1000, Some(self_id))),
            false,
            1050,
        )
        .expect("self-broken reference block must NOT exempt AirPlace");
        assert_eq!(f_self.check, CheckType::Scaffold);
        assert!(f_self.detail_zh.contains("凌空"));

        // 2. Creative place reach: ~6.0 allowed (z=-4.8 -> face z=1.0, dist=6.02 <= 6.5), >6.5 flagged
        world.set(0, 63, 0, BlockState::new(block::STONE, 0));
        let mut creative = make_player(Location::new(0.5, 64.0, -4.8, 0.0, 0.0, true));
        creative.gamemode = GameMode::Creative;
        assert!(check_scaffold_place(
            &mut creative,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            1000,
        )
        .is_none());
        creative.location = Location::new(0.5, 64.0, -7.2, 0.0, 0.0, true);
        let f_cr = check_scaffold_place(
            &mut creative,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            1050,
        )
        .expect("Creative reach >6.5 must flag");
        assert_eq!(f_cr.check, CheckType::Scaffold);
        assert!(f_cr.detail_zh.contains("距离"));

        // 3. Bedrock: START allowed (accidental left-click), FINISH flags FastBreak immediately!
        let mut miner = make_player(Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(check_fastbreak_dig(
            &mut miner, "world", bedrock, dig_status::START, 2, Some(DIAMOND_PICKAXE), 5, &world, 1000, 20
        )
        .is_empty());
        let f_bedr = check_fastbreak_dig(
            &mut miner, "world", bedrock, dig_status::FINISH, 2, Some(DIAMOND_PICKAXE), 5, &world, 1500, 30,
        );
        assert!(f_bedr.iter().any(|f| f.check == CheckType::FastBreak && f.force_cancel));

        // 4. Hard-block No-START (Stone hardness=1.5) flags immediately without START
        let f_nostart = check_fastbreak_dig(
            &mut miner, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, 2000, 40,
        );
        assert!(f_nostart.iter().any(|f| f.check == CheckType::FastBreak && f.force_cancel));

        // 5. Shallow 1-deep water (feet in water, head dry) + Aqua Affinity underwater -> 0 FP!
        world.set(1, 64, 0, BlockState::new(block::WATER, 0));
        let mut shallow = make_player(Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(check_fastbreak_dig(
            &mut shallow, "world", stone, dig_status::START, 2, Some(IRON_PICKAXE), 0, &world, 3000, 60
        )
        .is_empty());
        assert!(check_fastbreak_dig(
            &mut shallow, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, 3350, 67
        )
        .is_empty());

        world.set(1, 65, 0, BlockState::new(block::WATER, 0)); // now eyes ARE submerged
        assert!(check_fastbreak_dig_ext(
            &mut shallow, "world", stone, dig_status::START, 2, Some(IRON_PICKAXE), 0, true, &world, 4000, 80
        )
        .is_empty());
        assert!(check_fastbreak_dig_ext(
            &mut shallow, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, true, &world, 4350, 87
        )
        .is_empty());

        // 6. Grounded at START, jumped on last tick before FINISH -> 0 FP (no false 5x penalty!)
        world.set(1, 64, 0, BlockState::AIR);
        world.set(1, 65, 0, BlockState::AIR);
        let mut jumper = make_player(Location::new(1.5, 64.0, 0.0, 0.0, 0.0, true));
        jumper.has_received_movement = true;
        jumper.client_tick_counter = 100;
        jumper.last_move_packet_ms = Some(5000);
        assert!(check_fastbreak_dig(
            &mut jumper, "world", stone, dig_status::START, 2, Some(IRON_PICKAXE), 0, &world, 5000, 100
        )
        .is_empty());
        jumper.client_tick_counter = 107;
        jumper.last_move_packet_ms = Some(5350);
        jumper.location.on_ground = false;
        jumper.air_ticks = 1;
        jumper.dig_saw_airborne = true;
        assert!(check_fastbreak_dig(
            &mut jumper, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, 5350, 107
        )
        .is_empty());

        // 7. 1.14+ dry-land crawler digging exposed bed through 1-block crawl tunnel -> 0 FP!
        let mut crawl_world = MapWorld::new();
        let crawl_bed = BlockPos::new(0, 64, 2);
        crawl_world.set(0, 64, 2, BlockState::new(block::BED, 0));
        for z in 0..=2 {
            crawl_world.set(0, 65, z, BlockState::new(block::STONE, 0));
        }
        let mut crawler = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        crawler.protocol_version = 769;
        assert!(check_bedfucker(
            &mut crawler,
            "world",
            crawl_bed,
            dig_status::START,
            &crawl_world,
            no_places,
            no_places,
            1000,
        )
        .is_none());

        // 8. BedFucker reach > 6.2 -> caught!
        let mut far_bf = make_player(Location::new(0.5, 64.0, 10.0, 180.0, 0.0, true));
        let f_far_bed = check_bedfucker(
            &mut far_bf,
            "world",
            crawl_bed,
            dig_status::START,
            &crawl_world,
            no_places,
            no_places,
            1000,
        )
        .expect("Bed reach > 6.2 must flag BedFucker");
        assert_eq!(f_far_bed.check, CheckType::BedFucker);
        assert!((f_far_bed.vl - 3.0).abs() < 1e-9);
        assert!(f_far_bed.force_cancel);

        // 9. BedFucker through closed wooden door in a stone doorway -> caught!
        let mut door_world = MapWorld::new();
        let door_bed = BlockPos::new(0, 64, 0);
        door_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    door_world.set(dx, 64 + dy, dz, BlockState::new(block::STONE, 0));
                }
            }
        }
        // Closed wooden door at (0, 64, 1) lower half (meta=3 -> South edge, closed) & (0, 65, 1) upper half
        door_world.set(0, 64, 1, BlockState::new(block::WOODEN_DOOR, 3));
        door_world.set(0, 65, 1, BlockState::new(block::WOODEN_DOOR, 0x08));
        let mut p_door = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        let f_door = check_bedfucker(
            &mut p_door,
            "world",
            door_bed,
            dig_status::START,
            &door_world,
            no_places,
            no_places,
            1000,
        );
        assert!(
            f_door.as_ref().is_some_and(|f| f.check == CheckType::BedFucker && f.force_cancel),
            "BedFucker through closed wooden door must flag: {:?}",
            f_door
        );

        // 10. Forward-looking Scaffold cheat (pitch=0, yaw=0 at z=1.65 placing (0,63,2) under feet) -> caught!
        let mut scaf_world = MapWorld::new();
        scaf_world.set(0, 63, 1, BlockState::new(block::WOOL, 0));
        let mut p_fwd = make_player(Location::new(0.5, 64.0, 1.65, 0.0, 0.0, true));
        let f_fwd = check_scaffold_place(
            &mut p_fwd,
            "world",
            BlockPos::new(0, 63, 2),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &scaf_world,
            no_breaks,
            false,
            1000,
        )
        .expect("forward-looking pitch=0 Scaffold must flag");
        assert_eq!(f_fwd.check, CheckType::Scaffold);
        assert!(f_fwd.detail_zh.contains("视角"));

        // 11. Expiring Mining Fatigue mid-dig must NOT false-flag FastBreak!
        let mut exp_world = MapWorld::new();
        let exp_wool = BlockPos::new(0, 64, 1);
        exp_world.set(0, 64, 1, BlockState::new(block::WOOL, 0));
        let mut p_exp = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        p_exp.mining_fatigue_amplifier = 1;
        p_exp.mining_fatigue_active_after_ms = 0;
        assert!(check_fastbreak_dig(
            &mut p_exp, "world", exp_wool, dig_status::START, 2, Some(SHEARS), 0, &exp_world, 1000, 20
        )
        .is_empty());
        // Mining Fatigue expires mid-dig!
        p_exp.mining_fatigue_amplifier = 0;
        assert!(check_fastbreak_dig(
            &mut p_exp, "world", exp_wool, dig_status::FINISH, 2, Some(SHEARS), 0, &exp_world, 1200, 24
        )
        .is_empty());
    }

    #[test]
    fn bedfucker_5_2_reach_diagonal_endstone_seam_and_through_chest_stare() {
        // 1. 5.6b Survival BedFucker reach exceeds tightened 5.2 cap -> CAUGHT!
        let mut reach_world = MapWorld::new();
        let bed_56 = BlockPos::new(46, 4, 26);
        reach_world.set(46, 4, 26, BlockState::new(block::BED, 0));
        let mut p_56 = make_player(Location::new(40.4, 4.0, 26.5, -90.0, 10.0, true));
        let f_56 = check_bedfucker(
            &mut p_56,
            "world",
            bed_56,
            dig_status::START,
            &reach_world,
            no_places,
            no_places,
            1000,
        )
        .expect("5.6b Survival bed reach must exceed 5.2 cap and flag BedFucker");
        assert_eq!(f_56.check, CheckType::BedFucker);
        assert!(f_56.force_cancel);

        // 4.5b legitimate Survival reach passes cleanly -> 0 FP!
        let mut p_45 = make_player(Location::new(41.5, 4.0, 26.5, -90.0, 15.0, true));
        assert!(
            check_bedfucker(
                &mut p_45,
                "world",
                bed_56,
                dig_status::START,
                &reach_world,
                no_places,
                no_places,
                1000,
            )
            .is_none(),
            "legitimate 4.5b Survival bed dig must not false-flag"
        );

        // 2. Diagonal corner seam on 5-block Endstone shell -> CAUGHT!
        let mut diag_world = MapWorld::new();
        let bed_end = BlockPos::new(10, 4, 26);
        diag_world.set(10, 4, 26, BlockState::new(block::BED, 0));
        for (dx, dy, dz) in [(-1, 0, 0), (1, 0, 0), (0, 0, -1), (0, 0, 1), (0, 1, 0)] {
            diag_world.set(
                bed_end.x + dx,
                bed_end.y + dy,
                bed_end.z + dz,
                BlockState::new(block::END_STONE, 0),
            );
        }
        let mut p_diag = make_player(Location::new(8.5, 4.0, 24.5, -45.0, 20.0, true));
        let f_diag = check_bedfucker(
            &mut p_diag,
            "world",
            bed_end,
            dig_status::START,
            &diag_world,
            no_places,
            no_places,
            1000,
        )
        .expect("diagonal corner seam on 5-block Endstone shell must flag BedFucker");
        assert_eq!(f_diag.check, CheckType::BedFucker);
        assert!(f_diag.force_cancel);

        // Open-top 4-side Endstone ring viewed diagonally from above the wall -> 0 FP!
        diag_world.set(10, 5, 26, BlockState::AIR);
        let mut p_open_top = make_player(Location::new(9.2, 4.0, 25.2, -45.0, 26.0, true));
        assert!(
            check_bedfucker(
                &mut p_open_top,
                "world",
                bed_end,
                dig_status::START,
                &diag_world,
                no_places,
                no_places,
                1000,
            )
            .is_none(),
            "diagonal view into open-top bed defense must stay 0 FP"
        );

        // 3. Through-chest BedFucker: staring straight at the center of a Chest blocking the bed
        //    (pitch=42°, >18° away from the hairline top gap) -> CAUGHT!
        let mut chest_world = MapWorld::new();
        let bed_c = BlockPos::new(34, 4, 26);
        chest_world.set(34, 4, 26, BlockState::new(block::BED, 0));
        for (dx, dy, dz) in [(-1, 0, 0), (1, 0, 0), (0, 0, -1), (0, 0, 1), (0, 1, 0)] {
            chest_world.set(
                bed_c.x + dx,
                bed_c.y + dy,
                bed_c.z + dz,
                BlockState::new(block::CHEST, 2),
            );
        }
        let mut p_chest_stare = make_player(Location::new(32.0, 4.0, 26.5, -90.0, 42.0, true));
        let f_chest_stare = check_bedfucker(
            &mut p_chest_stare,
            "world",
            bed_c,
            dig_status::START,
            &chest_world,
            no_places,
            no_places,
            1000,
        )
        .expect("staring at center of Chest blocking bed must flag BedFucker");
        assert_eq!(f_chest_stare.check, CheckType::BedFucker);
        assert!(f_chest_stare.force_cancel);
    }

    #[test]
    fn scaffold_pitch_0_forward_sprint_bridge_and_all_protocol_cursor_plane() {
        // 1. Face-plane cursor alignment enforced on BOTH 1.8.9 (proto 47) AND 1.21.4 (proto 769)
        let mut world = MapWorld::new();
        world.set(0, 63, 0, BlockState::new(block::STONE, 0));
        for proto in [47, 769] {
            let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 80.0, true));
            p.protocol_version = proto;
            // Out-of-plane cursor (0.5, 0.5, 0.5) on face=+Y (1) -> CAUGHT on ALL protocols!
            let f_bad = check_scaffold_place(
                &mut p,
                "world",
                BlockPos::new(0, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 0.5, 0.5)),
                &world,
                no_breaks,
                false,
                1000,
            )
            .expect("out-of-plane cursor (0.5,0.5,0.5) on +Y must flag Scaffold on all protocols");
            assert_eq!(f_bad.check, CheckType::Scaffold);
            assert!(f_bad.force_cancel);

            // Quantized 15/16 (= 0.9375) cursor on +Y passes cleanly -> 0 FP!
            let f_ok = check_scaffold_place(
                &mut p,
                "world",
                BlockPos::new(0, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 15.0 / 16.0, 0.5)),
                &world,
                no_breaks,
                false,
                1050,
            );
            assert!(
                f_ok.is_none(),
                "15/16 quantized valid cursor on proto={proto} must stay 0 FP: {f_ok:?}"
            );
        }

        // 2. Zero-turn forward sprint-bridging (`pitch = 0°`, placing under/ahead of feet)
        //    with `has_received_movement = true` and `prev_location` + velocity prediction:
        //    joint `(face_side, dot)` + below-feet `pitch < 12°` catches on block #2!
        let mut bridge_world = MapWorld::new();
        bridge_world.set(10, 6, 10, BlockState::new(block::WOOL, 0));
        let mut sprinter = make_player(Location::new(10.5, 7.0, 10.75, 0.0, 0.0, true));
        sprinter.has_received_movement = true;
        sprinter.prev_location = Some(Location::new(10.5, 7.0, 10.45, 0.0, 0.0, true));
        sprinter.velocity = (0.0, 0.0, 0.28);

        let f1 = check_scaffold_place(
            &mut sprinter,
            "world",
            BlockPos::new(10, 6, 11),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &bridge_world,
            no_breaks,
            false,
            2000,
        );
        assert!(f1.is_none(), "1st placement buffers 1 tick for Telly refund");
        // Next tick stays at pitch=0° -> verify_pending_scaffold_place MUST NOT refund!
        let refunded = verify_pending_scaffold_place(
            &mut sprinter,
            &Location::new(10.5, 7.0, 11.03, 0.0, 0.0, true),
            "world",
            &bridge_world,
            2050,
        );
        assert!(!refunded, "pitch=0° below-feet post-look must NOT refund scaffold buffer");

        // Advance 4 ticks (-0.20 decay) and continue placing bridge blocks while still at pitch=0°
        bridge_world.set(10, 6, 11, BlockState::new(block::WOOL, 0));
        sprinter.scaffold_angle_buffer = (sprinter.scaffold_angle_buffer - 0.20).max(0.0);
        sprinter.prev_location = Some(Location::new(10.5, 7.0, 11.45, 0.0, 0.0, true));
        sprinter.location = Location::new(10.5, 7.0, 11.75, 0.0, 0.0, true);
        let _f2 = check_scaffold_place(
            &mut sprinter,
            "world",
            BlockPos::new(10, 6, 12),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &bridge_world,
            no_breaks,
            false,
            2200,
        );
        assert!(!verify_pending_scaffold_place(
            &mut sprinter,
            &Location::new(10.5, 7.0, 12.03, 0.0, 0.0, true),
            "world",
            &bridge_world,
            2250,
        ));
        bridge_world.set(10, 6, 12, BlockState::new(block::WOOL, 0));
        sprinter.prev_location = Some(Location::new(10.5, 7.0, 12.45, 0.0, 0.0, true));
        sprinter.location = Location::new(10.5, 7.0, 12.75, 0.0, 0.0, true);
        let f3 = check_scaffold_place(
            &mut sprinter,
            "world",
            BlockPos::new(10, 6, 13),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &bridge_world,
            no_breaks,
            false,
            2400,
        )
        .expect("continued zero-turn pitch=0° forward sprint-bridge must flag Scaffold");
        assert_eq!(f3.check, CheckType::Scaffold);
        assert!(f3.force_cancel);
    }

    #[test]
    fn fastbreak_start_grounded_jump_mine_5e_zero_fp_and_consecutive_0_5x() {
        let mut world = MapWorld::new();
        let stone = BlockPos::new(0, 64, 1);
        world.set(0, 64, 1, BlockState::new(block::STONE, 0));

        // 1. START-grounded jump-mine FastBreak: starts on ground, jumps immediately and mines
        //    mid-air for 8 ticks, finishes mid-air at grounded speed (7 ticks vs 38 airborne) -> CAUGHT!
        let mut jm = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        jm.has_received_movement = true;
        jm.client_tick_counter = 10;
        jm.last_move_packet_ms = Some(1000);
        assert!(check_fastbreak_dig(
            &mut jm, "world", stone, dig_status::START, 2, Some(IRON_PICKAXE), 0, &world, 1000, 10
        )
        .is_empty());
        // Simulate 7 mid-air ticks during dig
        jm.location.on_ground = false;
        jm.dig_saw_airborne = true;
        jm.dig_airborne_ticks = 7;
        jm.dig_total_ticks = 8;
        jm.client_tick_counter = 17;
        jm.last_move_packet_ms = Some(1350);
        let f_jm = check_fastbreak_dig(
            &mut jm, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, 1350, 17
        );
        assert!(
            f_jm.iter().any(|x| x.check == CheckType::FastBreak && x.force_cancel),
            "START-grounded jump-mine finishing mid-air at grounded speed must flag FastBreak: {f_jm:?}"
        );

        // 2. QA-1 5E legit: START airborne -> 9 air ticks -> land + 6 grounded ticks -> FINISH grounded -> 0 FP!
        let mut q5e = make_player(Location::new(0.5, 65.0, 0.0, 0.0, 0.0, false));
        q5e.has_received_movement = true;
        q5e.client_tick_counter = 10;
        q5e.last_move_packet_ms = Some(2000);
        assert!(check_fastbreak_dig(
            &mut q5e, "world", stone, dig_status::START, 2, Some(IRON_PICKAXE), 0, &world, 2000, 10
        )
        .is_empty());
        q5e.dig_airborne_ticks = 9;
        q5e.dig_total_ticks = 15;
        q5e.location = Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true);
        q5e.client_tick_counter = 25;
        q5e.last_move_packet_ms = Some(2750);
        assert!(
            check_fastbreak_dig(
                &mut q5e, "world", stone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, 2750, 25
            )
            .is_empty(),
            "airborne-START -> grounded-FINISH (QA-1 5E) must stay 0 FP"
        );

        // 3. Consecutive 0.5x subtle FastBreak on End Stone (Iron Pickaxe: 15t expected -> 14t elapsed;
        //    8t / 400ms = 0.57 ratio): buffer resets to 1.0 so B2, B3, B4 ALL flag without alternating!
        let endstone = BlockPos::new(1, 64, 1);
        world.set(1, 64, 1, BlockState::new(block::END_STONE, 0));
        let mut fb = make_player(Location::new(1.5, 64.0, 0.0, 0.0, 0.0, true));
        fb.has_received_movement = true;
        let mut t = 5_000u64;
        let mut tick = 100u64;
        for blk in 1..=4u64 {
            fb.client_tick_counter = tick;
            fb.last_move_packet_ms = Some(t);
            assert!(check_fastbreak_dig(
                &mut fb, "world", endstone, dig_status::START, 2, Some(IRON_PICKAXE), 0, &world, t, tick
            )
            .is_empty());
            // 8 ticks elapsed + slight engine tick decay (-0.016)
            fb.fastbreak_buffer = (fb.fastbreak_buffer - 0.016).max(0.0);
            t += 400;
            tick += 8;
            fb.client_tick_counter = tick;
            fb.last_move_packet_ms = Some(t);
            let res = check_fastbreak_dig(
                &mut fb, "world", endstone, dig_status::FINISH, 2, Some(IRON_PICKAXE), 0, &world, t, tick
            );
            if blk == 1 {
                assert!(res.is_empty(), "block #1 of 0.57x FastBreak buffers cleanly");
            } else {
                assert!(
                    res.iter().any(|x| x.check == CheckType::FastBreak && x.force_cancel),
                    "block #{blk} of consecutive 0.57x FastBreak must flag without alternating: {res:?}"
                );
            }
            t += 100;
            tick += 2;
        }
    }

    #[test]
    fn chebyshev_dist_extreme_coordinates_no_signed_overflow() {
        let a = BlockPos::new(i32::MIN, 0, i32::MAX);
        let b = BlockPos::new(i32::MAX, 0, i32::MIN);
        assert_eq!(chebyshev_dist(a, b), u32::MAX);
        assert_eq!(chebyshev_dist(BlockPos::new(10, 64, 20), BlockPos::new(11, 63, 19)), 1);
    }

    // ========================================================================
    // Real-Client False-Positive Remediation Tests (C11, C12, H8, H9)
    // ========================================================================

    #[test]
    fn c11_fastbreak_airborne_integration_stationary_1_9_and_early_reach_start() {
        let mut world = MapWorld::new();
        let bed = BlockPos::new(0, 64, 1);
        let stone = BlockPos::new(1, 64, 1);
        let endstone = BlockPos::new(2, 64, 1);
        let obsidian = BlockPos::new(3, 64, 1);
        world.set(0, 64, 1, BlockState::new(block::BED, 0));
        world.set(1, 64, 1, BlockState::new(block::STONE, 0));
        world.set(2, 64, 1, BlockState::new(block::END_STONE, 0));
        world.set(3, 64, 1, BlockState::new(block::OBSIDIAN, 0));

        // 1. Bed mining with 6 grounded ticks + 4 jumping ticks (finishing mid-air) -> ZERO FP!
        let mut p_bed = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 20.0, true));
        p_bed.has_received_movement = true;
        p_bed.client_tick_counter = 100;
        p_bed.last_move_packet_ms = Some(1000);
        assert!(check_fastbreak_dig(
            &mut p_bed, "world", bed, dig_status::START, 2, Some(0), 0, &world, 1000, 100
        )
        .is_empty());
        for i in 1..=6u64 {
            p_bed.client_tick_counter = 100 + i;
            p_bed.last_move_packet_ms = Some(1000 + i * 50);
            p_bed.location.on_ground = true;
            tick_active_dig_progress(&mut p_bed, true, false);
        }
        for i in 7..=10u64 {
            p_bed.client_tick_counter = 100 + i;
            p_bed.last_move_packet_ms = Some(1000 + i * 50);
            p_bed.location.on_ground = false;
            tick_active_dig_progress(&mut p_bed, false, false);
        }
        assert_eq!(p_bed.dig_total_ticks, 10);
        assert_eq!(p_bed.dig_airborne_ticks, 4);
        assert!((p_bed.dig_accum_progress - 6.8).abs() < 1e-9);
        let f_bed_ok = check_fastbreak_dig(
            &mut p_bed, "world", bed, dig_status::FINISH, 2, Some(0), 0, &world, 1500, 110,
        );
        assert!(
            f_bed_ok.is_empty(),
            "Bed mining with 6 grounded + 4 jump ticks must not false-flag FastBreak: {f_bed_ok:?}"
        );

        // 2. Pure airborne fast-break cheat on Bed & Stone -> STILL FLAGGED!
        let mut p_air_cheat = make_player(Location::new(0.5, 65.0, 0.0, 0.0, 20.0, false));
        p_air_cheat.has_received_movement = true;
        p_air_cheat.client_tick_counter = 200;
        p_air_cheat.last_move_packet_ms = Some(2000);
        assert!(check_fastbreak_dig(
            &mut p_air_cheat, "world", bed, dig_status::START, 2, Some(0), 0, &world, 2000, 200
        )
        .is_empty());
        for i in 1..=5u64 {
            p_air_cheat.client_tick_counter = 200 + i;
            p_air_cheat.last_move_packet_ms = Some(2000 + i * 50);
            tick_active_dig_progress(&mut p_air_cheat, false, false);
        }
        let f_air_bed = check_fastbreak_dig(
            &mut p_air_cheat, "world", bed, dig_status::FINISH, 2, Some(0), 0, &world, 2250, 205,
        );
        assert!(
            f_air_bed.iter().any(|f| f.check == CheckType::FastBreak && f.force_cancel),
            "Pure airborne Bed fast-break cheat must still flag: {f_air_bed:?}"
        );

        // 3. Stationary 1.9+ client (`raw_client_ticks = 1`, `wall_ticks = 16` = 800ms) -> ZERO FP!
        let mut p_stat = make_player(Location::new(2.5, 64.0, 0.0, 0.0, 10.0, true));
        p_stat.protocol_version = 769;
        p_stat.has_received_movement = true;
        p_stat.client_tick_counter = 300;
        p_stat.last_move_packet_ms = Some(3000);
        assert!(check_fastbreak_dig(
            &mut p_stat,
            "world",
            endstone,
            dig_status::START,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            3000,
            300,
        )
        .is_empty());
        // Only 1 stationary heartbeat packet arrives across the entire 800ms (16-tick) break!
        p_stat.client_tick_counter = 301;
        p_stat.last_move_packet_ms = Some(3750);
        tick_active_dig_progress(&mut p_stat, true, false);
        let f_stat = check_fastbreak_dig(
            &mut p_stat,
            "world",
            endstone,
            dig_status::FINISH,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            3800,
            316,
        );
        assert!(
            f_stat.is_empty(),
            "Stationary 1.9+ client (raw_client_ticks=1, wall_ticks=16) must not FP FastBreak: {f_stat:?}"
        );

        // 4. Sprint-jump into reach START (dist ~5.5 with prev_horiz_disp = 0.5) -> ZERO FP!
        let mut p_sprint = make_player(Location::new(1.5, 64.0, -4.5, 0.0, 10.0, false));
        p_sprint.prev_horiz_disp = 0.5;
        assert!(
            check_fastbreak_dig(
                &mut p_sprint,
                "world",
                stone,
                dig_status::START,
                2,
                Some(IRON_PICKAXE),
                0,
                &world,
                4000,
                400,
            )
            .is_empty(),
            "Sprint-jumping into reach START must be granted 1-tick horizontal leeway"
        );

        // 5. Over-reach START rejected -> stores `last_ignored_dig_start` so subsequent valid-reach
        //    FINISH at legit break time does NOT emit FastBreak (No-START), while instant cheat DOES!
        let mut p_early = make_player(Location::new(1.5, 64.0, -6.5, 0.0, 10.0, true));
        let f_early_start = check_fastbreak_dig(
            &mut p_early,
            "world",
            stone,
            dig_status::START,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            5000,
            500,
        );
        assert!(f_early_start.iter().any(|f| f.check == CheckType::FastBreak));
        assert_eq!(p_early.last_ignored_dig_start, Some((stone, 5000)));
        // Player moves into reach and finishes at legit Stone+IronPick time (400ms later) -> ZERO FP!
        p_early.location = Location::new(1.5, 64.0, 0.0, 0.0, 10.0, true);
        let f_early_fin = check_fastbreak_dig(
            &mut p_early,
            "world",
            stone,
            dig_status::FINISH,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            5400,
            508,
        );
        assert!(
            f_early_fin.is_empty(),
            "Valid-reach FINISH after early-reach START must not emit FastBreak (No-START): {f_early_fin:?}"
        );

        // Contrast: over-reach START on Obsidian + instant 50ms valid-reach FINISH MUST still flag timing!
        let mut p_abuse = make_player(Location::new(3.5, 64.0, -6.5, 0.0, 10.0, true));
        let _ = check_fastbreak_dig(
            &mut p_abuse,
            "world",
            obsidian,
            dig_status::START,
            2,
            Some(DIAMOND_PICKAXE),
            0,
            &world,
            6000,
            600,
        );
        p_abuse.location = Location::new(3.5, 64.0, 0.0, 0.0, 10.0, true);
        let f_abuse = check_fastbreak_dig(
            &mut p_abuse,
            "world",
            obsidian,
            dig_status::FINISH,
            2,
            Some(DIAMOND_PICKAXE),
            0,
            &world,
            6050,
            601,
        );
        assert!(
            f_abuse.iter().any(|f| f.check == CheckType::FastBreak && f.force_cancel),
            "Early-reach START + 50ms Obsidian FINISH must still be caught by timing check: {f_abuse:?}"
        );
    }

    #[test]
    fn c12_scaffold_multi_slot_telly_swim_cascade_and_fireball_clutch() {
        let mut world = MapWorld::new();
        world.set(0, 63, 1, BlockState::new(block::WOOL, 0));

        // 1. Telly / drag-click double-place before PosLook (same tick) -> ZERO FP & full refund!
        let mut telly = make_player(Location::new(0.5, 64.5, 2.35, 0.0, -10.0, false));
        telly.has_received_movement = true;
        telly.client_tick_counter = 50;
        telly.last_move_packet_ms = Some(1960);
        let f1 = check_scaffold_place(
            &mut telly,
            "world",
            BlockPos::new(0, 63, 2),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            2000,
        );
        assert!(f1.is_none());
        world.set(0, 63, 2, BlockState::new(block::WOOL, 0));
        // Second drag-click block 4ms later BEFORE PosLook arrives!
        let f2 = check_scaffold_place(
            &mut telly,
            "world",
            BlockPos::new(0, 64, 2),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.0, 0.5)),
            &world,
            no_breaks,
            false,
            2004,
        );
        assert!(f2.is_none(), "Same-tick Telly double-place must not false-flag: {f2:?}");
        assert_eq!(telly.pending_scaffold_places.len(), 2);
        assert!(
            (telly.scaffold_angle_buffer - 1.0).abs() < 1e-9,
            "Same-tick pre-look buffer increments must deduplicate to +1.0"
        );
        // PosLook arrives 120ms later (within 200ms window!) facing down/back at BOTH blocks -> refunds to 0.0!
        let post_loc = Location::new(0.5, 64.4, 2.45, 180.0, 74.0, false);
        assert!(verify_pending_scaffold_place(
            &mut telly,
            &post_loc,
            "world",
            &world,
            2120,
        ));
        assert!(telly.pending_scaffold_places.is_empty());
        assert!(telly.scaffold_angle_buffer.abs() < 1e-9);

        // 2. Real backwards-facing Scaffold without looking -> STILL FLAGGED!
        let mut back = make_player(Location::new(0.5, 64.0, 1.0, 0.0, 0.0, true));
        back.has_received_movement = true;
        back.client_tick_counter = 10;
        let _ = check_scaffold_place(
            &mut back,
            "world",
            BlockPos::new(0, 63, 2),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            3000,
        );
        back.client_tick_counter = 11;
        let back_loc2 = Location::new(0.5, 64.0, 2.0, 0.0, 0.0, true);
        back.location = back_loc2;
        assert!(!verify_pending_scaffold_place(
            &mut back,
            &back_loc2,
            "world",
            &world,
            3050,
        ));
        let f_back = check_scaffold_place(
            &mut back,
            "world",
            BlockPos::new(0, 63, 3),
            Direction::South.to_u8(),
            false,
            Some((0.5, 0.5, 1.0)),
            &world,
            no_breaks,
            false,
            3100,
        )
        .expect("Real backwards Scaffold without post-look confirmation must still flag");
        assert_eq!(f_back.check, CheckType::Scaffold);
        assert!(f_back.force_cancel);

        // 3. 1.13+ open-water swimming placing below feet with level pitch (pitch = 5°) -> ZERO FP!
        let mut swim_world = MapWorld::new();
        swim_world.set(5, 63, 5, BlockState::new(block::STONE, 0));
        swim_world.set(5, 64, 5, BlockState::new(block::WATER, 0));
        swim_world.set(5, 64, 4, BlockState::new(block::WATER, 0));
        let mut swimmer = make_player(Location::new(5.5, 64.0, 3.6, 0.0, 5.0, false));
        swimmer.protocol_version = 769;
        swimmer.sprinting = true;
        swimmer.pred_was_in_water = true;
        let f_swim = check_scaffold_place(
            &mut swimmer,
            "world",
            BlockPos::new(5, 63, 4),
            Direction::North.to_u8(),
            false,
            Some((0.5, 0.5, 0.0)),
            &swim_world,
            no_breaks,
            false,
            4000,
        );
        assert!(
            f_swim.is_none(),
            "1.13+ open-water swimming below-feet placement must be exempt from pitch < 12°: {f_swim:?}"
        );

        // 4. Cascaded drag-click chain of 10 blocks against a cancelled block (cap 16) -> ZERO AirPlace FP!
        let empty_world = MapWorld::new();
        let mut cascade = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 60.0, true));
        cascade.recent_cancelled_place.push_back((BlockPos::new(0, 63, 0), 5000));
        for step in 1..=10i32 {
            let f_cas = check_scaffold_place(
                &mut cascade,
                "world",
                BlockPos::new(0, 63 + step, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &empty_world,
                no_breaks,
                false,
                5000 + (step as u64) * 5,
            );
            assert!(
                f_cas.is_none(),
                "Cascaded drag-click step {step} against cancelled block must not FP AirPlace: {f_cas:?}"
            );
        }
        assert_eq!(cascade.recent_cancelled_place.len(), 11);
        // Once the originating cancellation window expires (> 450ms), AirPlace MUST still flag!
        let f_expired = check_scaffold_place(
            &mut cascade,
            "world",
            BlockPos::new(0, 74, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.0, 0.5)),
            &empty_world,
            no_breaks,
            false,
            6000,
        )
        .expect("Expired cascaded cancelled-place chain must still flag AirPlace");
        assert_eq!(f_expired.check, CheckType::Scaffold);

        // 5. Fireball/TNT-jump & void-fall clutch unclamped predicted location -> ZERO reach/face-side FP!
        let mut fb_world = MapWorld::new();
        fb_world.set(0, 63, 7, BlockState::new(block::WOOL, 0));
        let mut fb_player = make_player(Location::new(0.5, 64.0, 0.8, 0.0, 20.0, false));
        fb_player.kb_grace_ticks = 5;
        fb_player.velocity = (0.0, 1.2, 2.2); // Fireball jump moving +2.2 in +Z -> pred z = 3.0 (dist to z=7 is 4.0 <= 5.25!)
        let f_fb = check_scaffold_place(
            &mut fb_player,
            "world",
            BlockPos::new(0, 63, 6),
            Direction::North.to_u8(),
            false,
            Some((0.5, 0.5, 0.0)),
            &fb_world,
            no_breaks,
            false,
            7000,
        );
        assert!(
            f_fb.is_none(),
            "Fireball-jump clutch with kb_grace_ticks > 0 must lift 0.70 clamp: {f_fb:?}"
        );

        let mut fall_world = MapWorld::new();
        fall_world.set(0, 56, 1, BlockState::new(block::WOOL, 0));
        let mut faller = make_player(Location::new(0.5, 63.0, 0.5, 0.0, 75.0, false));
        faller.velocity = (0.0, -3.2, 0.0); // Fast void fall -> pred y = 59.8 (eye 61.42, dist to y=57 is 4.42 <= 5.25!)
        let f_fall = check_scaffold_place(
            &mut faller,
            "world",
            BlockPos::new(0, 57, 1),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.0, 0.5)),
            &fall_world,
            no_breaks,
            false,
            7500,
        );
        assert!(
            f_fall.is_none(),
            "Fast void-fall clutch (vy < -0.9) must lift -0.90 clamp: {f_fall:?}"
        );
    }

    #[test]
    fn h8_nuker_wifi_tcp_coalescing_pause_credit_zero_fp() {
        let mut world = MapWorld::new();
        let blocks_pos = [
            BlockPos::new(0, 64, 1),
            BlockPos::new(1, 64, 1),
            BlockPos::new(2, 64, 1),
            BlockPos::new(0, 65, 1),
            BlockPos::new(1, 65, 1),
        ];
        for pos in blocks_pos {
            world.set(pos.x, pos.y, pos.z, BlockState::new(block::WOOL, 0));
        }

        // 1. 3 coalesced FINISH packets arriving with `timer_pause_credit_ms > 0.0` -> ZERO Nuker FP!
        let mut wifi = make_player(Location::new(1.0, 64.0, 0.0, 0.0, 0.0, true));
        wifi.has_received_movement = true;
        wifi.timer_pause_credit_ms = 150.0;
        wifi.timer_pause_credit_expires_ms = 5000;
        for (i, pos) in blocks_pos[..3].iter().enumerate() {
            let ts = 1000 + i as u64;
            wifi.client_tick_counter = 10 + i as u64;
            wifi.last_move_packet_ms = Some(ts);
            assert!(check_fastbreak_dig(
                &mut wifi, "world", *pos, dig_status::START, 2, None, 0, &world, ts, 20
            )
            .is_empty());
            let f = check_fastbreak_dig(
                &mut wifi, "world", *pos, dig_status::FINISH, 2, None, 0, &world, ts + 1, 20,
            );
            assert!(
                f.is_empty(),
                "WiFi TCP coalescing burst with timer_pause_credit_ms > 0 must not FP Nuker: {f:?}"
            );
        }

        // 2. 3-tick TCP coalescing across 3 client ticks even WITHOUT pause credit -> ZERO Nuker FP!
        let mut coal = make_player(Location::new(1.0, 64.0, 0.0, 0.0, 0.0, true));
        coal.has_received_movement = true;
        for (i, pos) in blocks_pos[..3].iter().enumerate() {
            let ts = 2000 + (i as u64) * 5;
            coal.client_tick_counter = 20 + i as u64;
            coal.last_move_packet_ms = Some(ts);
            let _ = check_fastbreak_dig(
                &mut coal, "world", *pos, dig_status::START, 2, None, 0, &world, ts, 40,
            );
            let f = check_fastbreak_dig(
                &mut coal, "world", *pos, dig_status::FINISH, 2, None, 0, &world, ts + 1, 40,
            );
            assert!(
                f.is_empty(),
                "3-tick coalesced FINISH burst across distinct client ticks must not FP Nuker: {f:?}"
            );
        }

        // 3. Real same-tick Nuker (3 FINISH packets in the SAME client tick) -> STILL FLAGGED!
        let mut same_tick = make_player(Location::new(1.0, 64.0, 0.0, 0.0, 0.0, true));
        same_tick.has_received_movement = true;
        same_tick.client_tick_counter = 30;
        same_tick.last_move_packet_ms = Some(3000);
        let mut saw_same_tick_nuker = false;
        for (i, pos) in blocks_pos[..3].iter().enumerate() {
            let ts = 3000 + i as u64;
            let _ = check_fastbreak_dig(
                &mut same_tick, "world", *pos, dig_status::START, 2, None, 0, &world, ts, 60,
            );
            let f = check_fastbreak_dig(
                &mut same_tick, "world", *pos, dig_status::FINISH, 2, None, 0, &world, ts + 1, 60,
            );
            if f.iter().any(|x| x.check == CheckType::FastBreak && x.force_cancel) {
                saw_same_tick_nuker = true;
            }
        }
        assert!(saw_same_tick_nuker, "3 breaks in the same client tick must still flag Nuker");

        // 4. 5 non-instant breaks inside 50ms with NO pause credit -> STILL FLAGGED!
        let mut burst5 = make_player(Location::new(1.0, 64.0, 0.0, 0.0, 0.0, true));
        burst5.has_received_movement = true;
        let mut saw_burst5 = false;
        for (i, pos) in blocks_pos.iter().enumerate() {
            let ts = 4000 + (i as u64) * 8;
            burst5.client_tick_counter = 40 + i as u64;
            burst5.last_move_packet_ms = Some(ts);
            let _ = check_fastbreak_dig(
                &mut burst5, "world", *pos, dig_status::START, 2, None, 0, &world, ts, 80,
            );
            let f = check_fastbreak_dig(
                &mut burst5, "world", *pos, dig_status::FINISH, 2, None, 0, &world, ts + 1, 80,
            );
            if f.iter().any(|x| x.check == CheckType::FastBreak && x.force_cancel) {
                saw_burst5 = true;
            }
        }
        assert!(saw_burst5, "5 non-instant breaks inside 50ms without pause credit must flag Nuker");
    }

    #[test]
    fn h9_bedfucker_post_look_peephole_confirm_and_buried_bed_flag() {
        let bed = BlockPos::new(0, 64, 0);

        // 1. 1x1 peephole at (0, 64, 1); player flicks onto peephole 25ms AFTER PlayerDigging(START)
        let mut peep_world = MapWorld::new();
        peep_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if (dx == 0 && dy == 0 && dz == 0) || (dx == 0 && dy == 0 && dz == 1) {
                        continue;
                    }
                    peep_world.set(dx, 64 + dy, dz, BlockState::new(block::STONE, 0));
                }
            }
        }
        let mut flick = make_player(Location::new(0.5, 64.0, 2.3, 0.0, 0.0, true));
        flick.has_received_movement = true;
        flick.protocol_version = 769;
        flick.sneaking = true;
        // START arrives BEFORE Look (still yaw=0, pitch=0) -> deferred into pending_bed_break!
        let f_start = check_bedfucker(
            &mut flick,
            "world",
            bed,
            dig_status::START,
            &peep_world,
            no_places,
            no_places,
            1000,
        );
        assert!(
            f_start.is_none(),
            "1-tick pre-Look flick onto 1x1 bed peephole must defer instead of instant-flagging: {f_start:?}"
        );
        assert!(flick.pending_bed_break.is_some());

        // Immediately following PosLook arrives 25ms later looking through the 1x1 peephole (yaw=180, pitch=42)
        let cache = LocalWorldCache::sample(
            &peep_world,
            "world",
            Aabb::new(-1.0, 63.0, 0.0, 2.0, 66.0, 3.0),
        );
        let res = resolve_pending_bed_break(&mut flick, &cache, 180.0, 42.0, 1025);
        assert!(
            res.is_none(),
            "Post-Look flick onto 1x1 bed peephole within 200ms must refund cleanly: {res:?}"
        );
        assert!(flick.dig_start_bed_los_clear);
        assert!(!flick.dig_start_bed_flagged);

        // Subsequent FINISH with the updated look passes cleanly!
        flick.location.yaw = 180.0;
        flick.location.pitch = 42.0;
        assert!(
            check_bedfucker(
                &mut flick,
                "world",
                bed,
                dig_status::FINISH,
                &peep_world,
                no_places,
                no_places,
                1300,
            )
            .is_none()
        );

        // 2. Cheater who sends START facing away from peephole and NEVER looks at it -> FLAGGED!
        let mut bad_flick = make_player(Location::new(0.5, 64.0, 2.3, 0.0, 0.0, true));
        bad_flick.has_received_movement = true;
        bad_flick.protocol_version = 769;
        bad_flick.sneaking = true;
        assert!(
            check_bedfucker(
                &mut bad_flick,
                "world",
                bed,
                dig_status::START,
                &peep_world,
                no_places,
                no_places,
                2000,
            )
            .is_none()
        );
        let bad_res = resolve_pending_bed_break(&mut bad_flick, &cache, 0.0, 0.0, 2040);
        assert!(
            bad_res.as_ref().is_some_and(|(vl, _)| (*vl - 2.5).abs() < 1e-9),
            "Failed post-Look peephole confirmation must emit 2.5 VL: {bad_res:?}"
        );
        assert!(bad_flick.dig_start_bed_flagged);

        // 3. Expired pending_bed_break (> 200ms without looking) -> FLAGGED!
        let mut exp_flick = make_player(Location::new(0.5, 64.0, 2.3, 0.0, 0.0, true));
        exp_flick.has_received_movement = true;
        exp_flick.protocol_version = 769;
        exp_flick.sneaking = true;
        assert!(
            check_bedfucker(
                &mut exp_flick,
                "world",
                bed,
                dig_status::START,
                &peep_world,
                no_places,
                no_places,
                3000,
            )
            .is_none()
        );
        let exp_res = resolve_pending_bed_break(&mut exp_flick, &cache, 180.0, 42.0, 3250);
        assert!(
            exp_res.as_ref().is_some_and(|(vl, _)| (*vl - 2.5).abs() < 1e-9),
            "Expired pending_bed_break (> 200ms) must emit 2.5 VL: {exp_res:?}"
        );

        // 4. Completely buried bed (sealed behind 6 solid faces) -> NEVER deferred, STILL FLAGGED IMMEDIATELY!
        let mut buried_world = MapWorld::new();
        buried_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        for (dx, dy, dz) in [
            (-1, 0, 0),
            (1, 0, 0),
            (0, 0, -1),
            (0, 0, 1),
            (0, 1, 0),
            (0, -1, 0),
        ] {
            buried_world.set(dx, 64 + dy, dz, BlockState::new(block::OBSIDIAN, 0));
        }
        let mut buried = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        buried.has_received_movement = true;
        let f_buried = check_bedfucker(
            &mut buried,
            "world",
            bed,
            dig_status::START,
            &buried_world,
            no_places,
            no_places,
            4000,
        )
        .expect("Completely buried bed must flag immediately on START without deferring");
        assert_eq!(f_buried.check, CheckType::BedFucker);
        assert!((f_buried.vl - 2.5).abs() < 1e-9);
        assert!(f_buried.force_cancel);
        assert!(buried.pending_bed_break.is_none());
    }

    // ========================================================================
    // Wave 3B Upgrade Tests: Raycast Cache, Defense Shell, Cursor Y,
    // PingSpoof-Immune RTT, FastPlace, Tower, Eagle/SafeWalk, Tiered FastBreak
    // ========================================================================

    struct CountingBoxWorld {
        blocks: HashMap<BlockPos, BlockState>,
        sample_box_calls: AtomicUsize,
        direct_get_calls: AtomicUsize,
    }

    impl CountingBoxWorld {
        fn new() -> Self {
            Self {
                blocks: HashMap::new(),
                sample_box_calls: AtomicUsize::new(0),
                direct_get_calls: AtomicUsize::new(0),
            }
        }

        fn set(&mut self, x: i32, y: i32, z: i32, state: BlockState) {
            self.blocks.insert(BlockPos::new(x, y, z), state);
        }
    }

    impl BlockLookup for CountingBoxWorld {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            self.direct_get_calls.fetch_add(1, Ordering::Relaxed);
            self.blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
        }

        fn sample_box(
            &self,
            _world: &str,
            min_x: i32,
            min_y: i32,
            min_z: i32,
            dx: usize,
            dy: usize,
            dz: usize,
            out: &mut [BlockState],
        ) {
            self.sample_box_calls.fetch_add(1, Ordering::Relaxed);
            for iy in 0..dy {
                let y = min_y + iy as i32;
                for iz in 0..dz {
                    let z = min_z + iz as i32;
                    let row = (iy * dz + iz) * dx;
                    for ix in 0..dx {
                        let x = min_x + ix as i32;
                        out[row + ix] = self
                            .blocks
                            .get(&BlockPos::new(x, y, z))
                            .copied()
                            .unwrap_or(BlockState::AIR);
                    }
                }
            }
        }
    }

    #[test]
    fn wave3b_bedfucker_single_sample_box_dedup_and_raycast_cache_pending() {
        let mut world = CountingBoxWorld::new();
        let bed = BlockPos::new(0, 64, 0);
        world.set(0, 64, 0, BlockState::new(block::BED, 0));
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    world.set(dx, 64 + dy, dz, BlockState::new(block::END_STONE, 0));
                }
            }
        }

        let mut p = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        p.has_received_movement = true;
        p.client_tick_counter = 50;

        // 1st START on sealed bed: exactly 1 `sample_box` call and only the 1 initial bed-id check!
        let f1 = check_bedfucker(
            &mut p,
            "world",
            bed,
            dig_status::START,
            &world,
            |pos| (pos == BlockPos::new(0, 64, 1)).then_some(500), // expired recent place -> exercises slow path too
            no_places,
            2000,
        )
        .expect("1st sealed bed START must flag BedFucker");
        assert_eq!(f1.check, CheckType::BedFucker);
        assert!(f1.force_cancel);
        assert_eq!(
            world.sample_box_calls.load(Ordering::Relaxed),
            1,
            "check_bedfucker must sample world ONCE into RaycastWorldCache"
        );
        assert_eq!(
            world.direct_get_calls.load(Ordering::Relaxed),
            1,
            "all raycasts and ExemptBlockOverlayLookup must hit stack cache with 0 fallback locks"
        );

        // Repeated START spam on the SAME sealed bed on the SAME client tick -> 0 extra sample_box calls!
        world.sample_box_calls.store(0, Ordering::Relaxed);
        world.direct_get_calls.store(0, Ordering::Relaxed);
        for _ in 0..10 {
            let f_dup = check_bedfucker(
                &mut p,
                "world",
                bed,
                dig_status::START,
                &world,
                no_places,
                no_places,
                2005,
            )
            .expect("deduplicated sealed START must still flag BedFucker");
            assert_eq!(f_dup.check, CheckType::BedFucker);
            assert!(f_dup.force_cancel);
        }
        assert_eq!(
            world.sample_box_calls.load(Ordering::Relaxed),
            0,
            "same-tick repeated START on sealed bed must reuse cached BedVisibility without sample_box"
        );

        // Active recent-place slow path (`ExemptBlockOverlayLookup` layered over stack cache):
        // 1 `sample_box` call and 0 fallback `get_block` calls beyond the initial bed-id lookup!
        world.sample_box_calls.store(0, Ordering::Relaxed);
        world.direct_get_calls.store(0, Ordering::Relaxed);
        let mut p_exempt = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 25.0, true));
        p_exempt.has_received_movement = true;
        p_exempt.client_tick_counter = 60;
        let f_exempt = check_bedfucker(
            &mut p_exempt,
            "world",
            bed,
            dig_status::START,
            &world,
            |pos| (pos == BlockPos::new(0, 64, 1) || pos == BlockPos::new(0, 65, 1)).then_some(1950),
            no_places,
            2000,
        );
        assert!(
            f_exempt.is_none(),
            "freshly placed wall over bed must exempt cleanly via ExemptBlockOverlayLookup: {f_exempt:?}"
        );
        assert_eq!(world.sample_box_calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            world.direct_get_calls.load(Ordering::Relaxed),
            1,
            "ExemptBlockOverlayLookup slow path must incur ZERO extra chunk/world locks"
        );

        // `resolve_pending_bed_break` accepts `RaycastWorldCache` directly via generic `FixedWorldCache<CAP>`!
        world.set(0, 64, 1, BlockState::AIR); // open 1x1 peephole
        let mut flick = make_player(Location::new(0.5, 64.0, 2.3, 0.0, 0.0, true));
        flick.has_received_movement = true;
        flick.protocol_version = 769;
        flick.sneaking = true;
        assert!(check_bedfucker(
            &mut flick,
            "world",
            bed,
            dig_status::START,
            &world,
            no_places,
            no_places,
            3000,
        )
        .is_none());
        assert!(flick.pending_bed_break.is_some());
        let ray_cache = RaycastWorldCache::sample_bounds(&world, "world", -2, 63, -2, 2, 67, 4);
        assert!(resolve_pending_bed_break(&mut flick, &ray_cache, 180.0, 42.0, 3025).is_none());
        assert!(flick.dig_start_bed_los_clear);
    }

    #[test]
    fn wave3b_bed_defense_occlusion_sealed_vs_recent_self_break_and_backwards() {
        assert!(is_bedwars_defense_block(block::WOOL));
        assert!(is_bedwars_defense_block(block::PLANKS));
        assert!(is_bedwars_defense_block(block::END_STONE));
        assert!(is_bedwars_defense_block(block::HARDENED_CLAY));
        assert!(is_bedwars_defense_block(block::STAINED_HARDENED_CLAY));
        assert!(is_bedwars_defense_block(block::GLASS));
        assert!(is_bedwars_defense_block(block::STAINED_GLASS));
        assert!(is_bedwars_defense_block(block::OBSIDIAN));
        assert!(!is_bedwars_defense_block(block::STONE));
        assert!(!is_bedwars_defense_block(block::BED));

        // 2-layer BedWars defense:
        // Bed at (0, 64, 0), inner END_STONE layer at (0, 64, 1) (plus rest of inner shell),
        // outer WOOL layer completely encasing (0, 64, 1) on all 6 faces (including floor at y=63).
        let mut world = CountingBoxWorld::new();
        let bed = BlockPos::new(0, 64, 0);
        let inner_endstone = BlockPos::new(0, 64, 1);
        let outer_wool = BlockPos::new(0, 64, 2);
        world.set(bed.x, bed.y, bed.z, BlockState::new(block::BED, 0));
        world.set(
            inner_endstone.x,
            inner_endstone.y,
            inner_endstone.z,
            BlockState::new(block::END_STONE, 0),
        );
        // Seal every face around `inner_endstone` = (0, 64, 1):
        // -Z=(0,64,0) is bed (not full height!), so seal around the bed + encase inner_endstone completely
        for dx in -1..=1 {
            for dz in -1..=2 {
                for dy in -1..=1 {
                    let bp = BlockPos::new(dx, 64 + dy, dz);
                    if bp == bed || bp == inner_endstone {
                        continue;
                    }
                    world.set(bp.x, bp.y, bp.z, BlockState::new(block::WOOL, 0));
                }
            }
        }
        // Floor under bed & inner_endstone
        world.set(0, 63, 0, BlockState::new(block::STONE, 0));
        world.set(0, 63, 1, BlockState::new(block::STONE, 0));

        assert!(has_bed_within_defense_radius(&world, "world", inner_endstone));
        assert!(!has_bed_within_defense_radius(
            &world,
            "world",
            BlockPos::new(20, 64, 20)
        ));

        // 1. Cheater mining fully sealed inner END_STONE through intact outer WOOL -> CAUGHT on START!
        let mut cheater = make_player(Location::new(0.5, 64.0, 4.0, 180.0, 20.0, true));
        cheater.has_received_movement = true;
        cheater.client_tick_counter = 20;
        world.sample_box_calls.store(0, Ordering::Relaxed);
        let f_start = check_bed_defense_occlusion(
            &mut cheater,
            &world,
            "world",
            inner_endstone,
            dig_status::START,
            Direction::South.to_u8(),
            1000,
            no_places,
            no_places,
        );
        assert_eq!(
            world.sample_box_calls.load(Ordering::Relaxed),
            1,
            "check_bed_defense_occlusion must use exactly 1 sample_box call"
        );
        assert_eq!(f_start.len(), 1);
        assert_eq!(f_start[0].check, CheckType::BedFucker);
        assert!((f_start[0].vl - 3.0).abs() < 1e-9);
        assert!(f_start[0].force_cancel);
        assert!(f_start[0].detail_en.contains("BedFucker (DefenseOccluded)"));

        // Subsequent FINISH on the same sealed defense block cancels with vl = 0.0 (no double-VL!)
        cheater.client_tick_counter = 30;
        let f_fin = check_bed_defense_occlusion(
            &mut cheater,
            &world,
            "world",
            inner_endstone,
            dig_status::FINISH,
            Direction::South.to_u8(),
            1500,
            no_places,
            no_places,
        );
        assert_eq!(f_fin.len(), 1);
        assert_eq!(f_fin[0].check, CheckType::BedFucker);
        assert!(f_fin[0].vl.abs() < 1e-9);
        assert!(f_fin[0].force_cancel);

        // 2. ZERO-FP GUARD: Player JUST broke outer wool at (0, 64, 2) themselves 50ms ago
        //    and immediately starts digging inner endstone at (0, 64, 1) -> ZERO FP!
        let mut legit = make_player(Location::new(0.5, 64.0, 4.0, 180.0, 20.0, true));
        legit.has_received_movement = true;
        legit.client_tick_counter = 40;
        let f_self_break = check_bed_defense_occlusion(
            &mut legit,
            &world,
            "world",
            inner_endstone,
            dig_status::START,
            Direction::South.to_u8(),
            2000,
            no_places,
            |bp| (bp == outer_wool).then_some(1950), // self-break of outer wool 50ms ago!
        );
        assert!(
            f_self_break.is_empty(),
            "recent self-break of outer wool must exempt inner endstone (0 FP): {f_self_break:?}"
        );
        assert!(legit.dig_start_defense_los_clear);

        // 3. Exposed defense block broken while severely facing backwards (dot < -0.35) after 1st tick -> CAUGHT!
        //    First-tick flick (START) is NOT flagged (respects post-look!).
        world.set(outer_wool.x, outer_wool.y, outer_wool.z, BlockState::AIR);
        let mut back = make_player(Location::new(0.5, 64.0, 4.0, 0.0, 0.0, true)); // yaw=0 faces +Z (away from z=1!)
        back.has_received_movement = true;
        back.client_tick_counter = 100;
        assert!(
            check_bed_defense_occlusion(
                &mut back,
                &world,
                "world",
                inner_endstone,
                dig_status::START,
                Direction::South.to_u8(),
                3000,
                no_places,
                no_places,
            )
            .is_empty(),
            "1st-tick START facing away must be skipped to respect post-look"
        );
        back.client_tick_counter = 108;
        let f_back = check_bed_defense_occlusion(
            &mut back,
            &world,
            "world",
            inner_endstone,
            dig_status::FINISH,
            Direction::South.to_u8(),
            3400,
            no_places,
            no_places,
        );
        assert_eq!(f_back.len(), 1);
        assert_eq!(f_back[0].check, CheckType::BedFucker);
        assert!((f_back[0].vl - 3.0).abs() < 1e-9);
        assert!(f_back[0].force_cancel);
        assert!(f_back[0].detail_en.contains("BedFucker (DefenseOccluded)"));
    }

    #[test]
    fn wave3b_cursor_y_upper_bound_shulker_vs_stone_full_cube() {
        let mut world = MapWorld::new();
        world.set(0, 63, 0, BlockState::new(block::STONE, 0));
        world.set(1, 63, 0, BlockState::new(219, 0)); // 1.11+ White Shulker Box (non-full cube when open)
        world.set(2, 63, 0, BlockState::new(block::CHEST, 2)); // Non-full cube

        // 1.11+ (proto 769) placing against open Shulker Box / Chest with cy = 1.45 -> PASSES (0 FP)!
        let mut p111 = make_player(Location::new(1.5, 64.0, 0.5, 0.0, 80.0, true));
        p111.protocol_version = 769;
        let f_shulker = check_scaffold_place(
            &mut p111,
            "world",
            BlockPos::new(1, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.45, 0.5)),
            &world,
            no_breaks,
            false,
            1000,
        );
        assert!(
            f_shulker.is_none(),
            "1.11+ open Shulker Box cursor cy=1.45 must pass: {f_shulker:?}"
        );

        p111.location = Location::new(2.5, 64.0, 0.5, 0.0, 80.0, true);
        let f_chest = check_scaffold_place(
            &mut p111,
            "world",
            BlockPos::new(2, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.45, 0.5)),
            &world,
            no_breaks,
            false,
            1050,
        );
        assert!(
            f_chest.is_none(),
            "1.11+ non-full-cube cursor cy=1.45 must pass: {f_chest:?}"
        );

        // Full cube STONE on proto 769 with cy = 1.25 -> STILL flags BadPackets!
        p111.location = Location::new(0.5, 64.0, 0.5, 0.0, 80.0, true);
        let f_stone = check_scaffold_place(
            &mut p111,
            "world",
            BlockPos::new(0, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.25, 0.5)),
            &world,
            no_breaks,
            false,
            1100,
        )
        .expect("STONE full cube cy=1.25 must still flag BadPackets");
        assert_eq!(f_stone.check, CheckType::BadPackets);
        assert!(f_stone.force_cancel);

        // 1.8.9 (proto 47 < 315) with cy = 1.45 even on non-full cube -> flags BadPackets!
        let mut p18 = make_player(Location::new(2.5, 64.0, 0.5, 0.0, 80.0, true));
        p18.protocol_version = 47;
        let f_18 = check_scaffold_place(
            &mut p18,
            "world",
            BlockPos::new(2, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.45, 0.5)),
            &world,
            no_breaks,
            false,
            1200,
        )
        .expect("1.8.9 cy=1.45 must flag BadPackets");
        assert_eq!(f_18.check, CheckType::BadPackets);
    }

    #[test]
    fn wave3b_effective_ping_ms_immune_to_pingspoof() {
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));

        // 1. Offline / pre-tx default & ping_ms fallback preserved
        assert_eq!(effective_ping_ms(&p, 150), 150);
        p.has_ping_sample = true;
        p.ping_ms = 120;
        assert_eq!(effective_ping_ms(&p, 150), 120);

        // 2. Once tx_tracker is active (real RTT = 30ms), spoofed KeepAlive ping_ms = 5000ms is IGNORED!
        let tx_id = p
            .tx_tracker
            .send_and_record(1000, crate::transaction::TxEvent::PingMarker);
        let _ = p.tx_tracker.on_pong(tx_id, 1030, 5000);
        p.ping_ms = 5000;
        assert!(p.tx_tracker.is_active());
        assert_eq!(
            effective_ping_ms(&p, 150),
            30,
            "active tx_tracker must override spoofed KeepAlive ping_ms"
        );

        // 3. End-to-end: AirPlace break-grace window uses real 30ms RTT (30 + 300 = 330ms),
        //    NOT spoofed 400ms cap (700ms), so a 500ms-old break does NOT exempt AirPlace!
        let empty = MapWorld::new();
        let ref_pos = BlockPos::new(0, 63, 0);
        let other = Uuid::from_u128(77);
        let f_air = check_scaffold_place(
            &mut p,
            "world",
            BlockPos::new(0, 64, 0),
            Direction::Up.to_u8(),
            false,
            None,
            &empty,
            |bp| (bp == ref_pos).then_some((2000, Some(other))),
            false,
            2500, // 500ms > 330ms real grace, < 700ms spoofed grace!
        )
        .expect("PingSpoofer must not inflate AirPlace break-grace window");
        assert_eq!(f_air.check, CheckType::Scaffold);
    }

    #[test]
    fn wave3b_fastplace_tower_eagle_safewalk_and_tiered_obsidian_fastbreak() {
        // ---- 1. FastPlace-Burst & FastPlace-Rate + Legit 0 FP ----
        let mut world = MapWorld::new();
        for x in 0..30 {
            world.set(x, 63, 0, BlockState::new(block::STONE, 0));
        }

        // FastPlace-Burst: 5 placements in 1 client tick across 2 distinct ticks (active move, <45ms) -> flags!
        let mut fp_burst = make_player(Location::new(2.5, 64.0, 0.5, 0.0, 75.0, true));
        fp_burst.has_received_movement = true;
        fp_burst.client_tick_counter = 10;
        let mut saw_burst = false;
        for tick_off in 0..2u64 {
            let base_ts = 1000 + tick_off * 50;
            fp_burst.client_tick_counter = 10 + tick_off;
            fp_burst.last_move_packet_ms = Some(base_ts);
            for i in 0..5i32 {
                let bx = (tick_off as i32) * 5 + i;
                fp_burst.location.x = bx as f64 + 0.5;
                let res = check_scaffold_place(
                    &mut fp_burst,
                    "world",
                    BlockPos::new(bx, 64, 0),
                    Direction::Up.to_u8(),
                    false,
                    Some((0.5, 1.0, 0.5)),
                    &world,
                    no_breaks,
                    false,
                    base_ts + i as u64,
                );
                if let Some(f) = res {
                    if f.check == CheckType::Scaffold
                        && f.force_cancel
                        && f.detail_en.contains("FastPlace-Burst")
                    {
                        saw_burst = true;
                    }
                }
            }
        }
        assert!(saw_burst, "5 placements/tick x2 distinct ticks must flag FastPlace-Burst");

        // FastPlace-Rate: 26 placements across 13 ticks (<= 20 ticks AND <= 1_050ms) -> flags FastPlace-Rate!
        let mut fp_rate = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        fp_rate.has_received_movement = true;
        let mut saw_rate = false;
        for i in 0..26i32 {
            let tick = 50 + (i as u64) / 2;
            let ts = 2000 + (i as u64) * 25;
            fp_rate.client_tick_counter = tick;
            fp_rate.last_move_packet_ms = Some(ts);
            fp_rate.location.x = i as f64 + 0.5;
            let res = check_scaffold_place(
                &mut fp_rate,
                "world",
                BlockPos::new(i, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &world,
                no_breaks,
                false,
                ts,
            );
            if let Some(f) = res {
                if f.check == CheckType::Scaffold
                    && f.force_cancel
                    && f.detail_en.contains("FastPlace-Rate")
                {
                    saw_rate = true;
                }
            }
        }
        assert!(saw_rate, ">= 24 placements within <= 20 ticks and <= 1050ms must flag FastPlace-Rate");

        // Legit normal bridging (1 block every 3 ticks = 6.6 blocks/sec) -> 0 FP & records bridge metadata!
        let mut legit_fp = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        legit_fp.has_received_movement = true;
        for i in 0..10i32 {
            let ts = 5000 + (i as u64) * 150;
            legit_fp.client_tick_counter = 100 + (i as u64) * 3;
            legit_fp.last_move_packet_ms = Some(ts);
            legit_fp.location.x = i as f64 + 0.5;
            assert!(check_scaffold_place(
                &mut legit_fp,
                "world",
                BlockPos::new(i, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &world,
                no_breaks,
                false,
                ts,
            )
            .is_none());
        }
        assert_eq!(legit_fp.recent_bridge_places, 10);
        assert_eq!(legit_fp.last_bridge_place_tick, 127);

        // ---- 2. Tower: Cheat Caught vs Legit Vanilla 9-Tick Tower & JumpBoost 0 FP ----
        let mut tower_world = MapWorld::new();
        tower_world.set(0, 63, 0, BlockState::new(block::WOOL, 0));
        let mut cheater_t = make_player(Location::new(0.5, 65.1, 0.5, 0.0, 88.0, false));
        cheater_t.has_received_movement = true;
        let mut saw_tower = false;
        for step in 0..5i32 {
            let y = 64 + step;
            let tick = 200 + (step as u64) * 4;
            let ts = 10_000 + (step as u64) * 200;
            cheater_t.client_tick_counter = tick;
            cheater_t.last_move_packet_ms = Some(ts);
            cheater_t.location = Location::new(0.5, y as f64 + 1.1, 0.5, 0.0, 88.0, false);
            let res = check_scaffold_place(
                &mut cheater_t,
                "world",
                BlockPos::new(0, y, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &tower_world,
                no_breaks,
                false,
                ts,
            );
            tower_world.set(0, y, 0, BlockState::new(block::WOOL, 0));
            if let Some(f) = res {
                if f.check == CheckType::Scaffold
                    && f.force_cancel
                    && f.detail_en.contains("Tower")
                {
                    saw_tower = true;
                }
            }
        }
        assert!(saw_tower, "fast 4-tick/block Tower cheat must flag Scaffold (Tower)");

        // Legit vanilla tower (9 ticks / 450ms per block) -> ZERO FP!
        let mut legit_tower_world = MapWorld::new();
        legit_tower_world.set(5, 63, 5, BlockState::new(block::WOOL, 0));
        let mut legit_t = make_player(Location::new(5.5, 65.1, 5.5, 0.0, 88.0, false));
        legit_t.has_received_movement = true;
        for step in 0..6i32 {
            let y = 64 + step;
            legit_t.client_tick_counter = 300 + (step as u64) * 9;
            legit_t.location = Location::new(5.5, y as f64 + 1.1, 5.5, 0.0, 88.0, false);
            let res = check_scaffold_place(
                &mut legit_t,
                "world",
                BlockPos::new(5, y, 5),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &legit_tower_world,
                no_breaks,
                false,
                20_000 + (step as u64) * 450,
            );
            assert!(res.is_none(), "legit 9-tick vanilla tower must stay 0 FP: {res:?}");
            legit_tower_world.set(5, y, 5, BlockState::new(block::WOOL, 0));
        }

        // Jump Boost II fast tower -> EXEMPT (0 FP)!
        let mut jb_world = MapWorld::new();
        jb_world.set(8, 63, 8, BlockState::new(block::WOOL, 0));
        let mut jb_t = make_player(Location::new(8.5, 65.1, 8.5, 0.0, 88.0, false));
        jb_t.has_received_movement = true;
        jb_t.jump_amplifier = 2;
        for step in 0..6i32 {
            let y = 64 + step;
            jb_t.client_tick_counter = 400 + (step as u64) * 4;
            jb_t.location = Location::new(8.5, y as f64 + 1.1, 8.5, 0.0, 88.0, false);
            assert!(check_scaffold_place(
                &mut jb_t,
                "world",
                BlockPos::new(8, y, 8),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &jb_world,
                no_breaks,
                false,
                30_000 + (step as u64) * 200,
            )
            .is_none());
            jb_world.set(8, y, 8, BlockState::new(block::WOOL, 0));
        }

        // ---- 3. Eagle / AutoSneak: Sub-human 1-tick Robotic Cheat vs Legit Human Ninja Bridger ----
        let mut eagle = make_player(Location::new(0.5, 64.0, 0.5, 180.0, 75.0, true));
        eagle.has_received_movement = true;
        let mut tick = 10u64;
        let mut saw_eagle = false;
        for _ in 0..16 {
            eagle.client_tick_counter = tick;
            assert!(on_sneak_change_for_eagle(&mut eagle, true).is_none());
            eagle.last_bridge_place_tick = tick + 1;
            eagle.client_tick_counter = tick + 1; // sub-human exact (1, 0) robotic cadence every time
            if let Some(f) = on_sneak_change_for_eagle(&mut eagle, false) {
                if f.check == CheckType::Scaffold && f.detail_en.contains("Eagle/AutoSneak") {
                    saw_eagle = true;
                }
            }
            tick += 6;
        }
        assert!(saw_eagle, "sub-human robotic (1,0) Eagle/AutoSneak cadence must flag");

        let mut human_ninja = make_player(Location::new(0.5, 64.0, 0.5, 180.0, 75.0, true));
        human_ninja.has_received_movement = true;
        let human_cycles: [(u64, u64); 12] = [
            (3, 1),
            (2, 1),
            (4, 2),
            (3, 2),
            (2, 0),
            (4, 1),
            (3, 1),
            (5, 2),
            (2, 1),
            (3, 2),
            (4, 1),
            (3, 1),
        ];
        tick = 10;
        for (dur, post) in human_cycles {
            human_ninja.client_tick_counter = tick;
            assert!(on_sneak_change_for_eagle(&mut human_ninja, true).is_none());
            human_ninja.last_bridge_place_tick = tick + dur - post;
            human_ninja.client_tick_counter = tick + dur;
            let res = on_sneak_change_for_eagle(&mut human_ninja, false);
            assert!(res.is_none(), "human Ninja bridger must stay 0 FP: {res:?}");
            tick += 8;
        }

        // ---- 4. SafeWalk Edge Hard-Clamp: Cheat Caught over Air Drop-Off vs Wall 0 FP ----
        let mut sw = make_player(Location::new(1.300, 64.0, 0.5, 180.0, 75.0, true));
        sw.has_received_movement = true;
        sw.last_bridge_place_ms = 1000;
        sw.prev_sneaking_changed_ms = 0;
        let mut sw_world = MapWorld::new();
        let mut saw_sw = false;
        for step in 0..6i32 {
            let now = 1100 + (step as u64) * 200;
            // Supporting bridge block at x = step, real air drop-off at x = step + 1!
            sw_world.set(step, 63, 0, BlockState::new(block::WOOL, 0));
            sw.last_bridge_place_ms = now;
            sw.location.x = (step as f64) + 1.300;
            let sw_cache =
                LocalWorldCache::sample(&sw_world, "world", Aabb::from_player_location(&sw.location));
            if let Some(f) = check_safewalk_edge_clamp(&mut sw, &sw_cache, true, 0.22, 0.0, now) {
                if f.check == CheckType::Scaffold && f.detail_en.contains("SafeWalk") {
                    saw_sw = true;
                }
            }
        }
        assert!(saw_sw, "6 consecutive non-sneaking edge clamps over air drop-off must flag SafeWalk");

        // Wall collision (`pred_collided_horizontally = true`) at dist 0.300 -> ZERO FP!
        let mut wall_p = make_player(Location::new(1.700, 64.0, 0.5, 180.0, 75.0, true));
        wall_p.has_received_movement = true;
        wall_p.pred_collided_horizontally = true;
        let wall_cache =
            LocalWorldCache::sample(&sw_world, "world", Aabb::from_player_location(&wall_p.location));
        for step in 0..8u64 {
            let now = 2000 + step * 100;
            wall_p.last_bridge_place_ms = now;
            assert!(
                check_safewalk_edge_clamp(&mut wall_p, &wall_cache, true, 0.22, 0.0, now).is_none()
            );
        }

        // ---- 5. Adaptive Tiered Obsidian FastBreak: 15% Speedhack Caught, Legit 100% Pass ----
        let mut fb_world = MapWorld::new();
        let obs = BlockPos::new(0, 64, 1);
        fb_world.set(0, 64, 1, BlockState::new(block::OBSIDIAN, 0));

        // Diamond Pickaxe on Obsidian: 188 ticks -> 187 elapsed = 9350ms (>20t tier => 0.92 ratio!).
        // 15% speedhack = 85% time (~158 ticks = 7900ms < 172t / 8552ms) -> caught on 2nd block!
        let mut fb_cheat = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        fb_cheat.has_received_movement = true;
        let mut t = 10_000u64;
        let mut ct = 200u64;
        let mut caught_15pct = false;
        for _ in 0..2 {
            fb_cheat.client_tick_counter = ct;
            fb_cheat.last_move_packet_ms = Some(t);
            assert!(check_fastbreak_dig(
                &mut fb_cheat,
                "world",
                obs,
                dig_status::START,
                2,
                Some(DIAMOND_PICKAXE),
                0,
                &fb_world,
                t,
                ct,
            )
            .is_empty());
            t += 7900;
            ct += 158;
            fb_cheat.client_tick_counter = ct;
            fb_cheat.last_move_packet_ms = Some(t);
            let res = check_fastbreak_dig(
                &mut fb_cheat,
                "world",
                obs,
                dig_status::FINISH,
                2,
                Some(DIAMOND_PICKAXE),
                0,
                &fb_world,
                t,
                ct,
            );
            if res
                .iter()
                .any(|f| f.check == CheckType::FastBreak && f.force_cancel)
            {
                caught_15pct = true;
            }
            t += 500;
            ct += 10;
        }
        assert!(
            caught_15pct,
            "15% Obsidian FastBreak speedhack must be caught by 0.92 long-block tier"
        );

        // Legit 100% Obsidian break (187 ticks / 9350ms) -> ZERO FP!
        let mut fb_legit = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        fb_legit.has_received_movement = true;
        fb_legit.client_tick_counter = 500;
        fb_legit.last_move_packet_ms = Some(50_000);
        assert!(check_fastbreak_dig(
            &mut fb_legit,
            "world",
            obs,
            dig_status::START,
            2,
            Some(DIAMOND_PICKAXE),
            0,
            &fb_world,
            50_000,
            500,
        )
        .is_empty());
        fb_legit.client_tick_counter = 687;
        fb_legit.last_move_packet_ms = Some(59_350);
        let legit_obs = check_fastbreak_dig(
            &mut fb_legit,
            "world",
            obs,
            dig_status::FINISH,
            2,
            Some(DIAMOND_PICKAXE),
            0,
            &fb_world,
            59_350,
            687,
        );
        assert!(
            legit_obs.is_empty(),
            "legit 100% Obsidian break must stay 0 FP: {legit_obs:?}"
        );
    }

    // ========================================================================
    // Hardening Wave B3 Tests (P0 #1, #2, #3 & P1 #8, #9, #10, #11, #12)
    // ========================================================================

    #[test]
    fn harden_fastplace_stationary_1_21_4_zero_fp_and_per_tick_dedup() {
        let mut world = MapWorld::new();
        for x in 0..35 {
            world.set(x, 63, 0, BlockState::new(block::STONE, 0));
        }

        // 1. Stationary 1.21.4 building at 5 CPS (no movement packets for 900ms, client_tick_counter
        //    unchanged) -> strictly ZERO FastPlace FP and 0 buffer!
        let mut stat = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        stat.protocol_version = 769;
        stat.has_received_movement = true;
        stat.client_tick_counter = 40;
        stat.last_move_packet_ms = Some(1_000);
        for i in 0..6i32 {
            // 200ms apart (5 CPS) over 1000ms while standing completely still (no move packets!)
            let ts = 1_100 + (i as u64) * 200;
            let res = check_scaffold_place(
                &mut stat,
                "world",
                BlockPos::new(0, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &world,
                no_breaks,
                false,
                ts,
            );
            assert!(
                res.is_none(),
                "Stationary 1.21.4 5-CPS placement #{i} must get 0 FastPlace FP: {res:?}"
            );
        }
        assert!(
            stat.fastplace_buffer.abs() < 1e-9,
            "Stationary 1.21.4 5-CPS building must not accumulate fastplace_buffer: {}",
            stat.fastplace_buffer
        );

        // 2. Legit 1.8.9 4-block drag-click wall-clutch / micro-stall in 1 tick -> ZERO FP!
        let mut drag = make_player(Location::new(2.5, 64.0, 0.5, 0.0, 75.0, true));
        drag.protocol_version = 47;
        drag.has_received_movement = true;
        for tick_off in 0..3u64 {
            let base_ts = 5_000 + tick_off * 50;
            drag.client_tick_counter = 100 + tick_off;
            drag.last_move_packet_ms = Some(base_ts);
            for i in 0..4i32 {
                let bx = (tick_off as i32) * 4 + i;
                drag.location.x = bx as f64 + 0.5;
                let res = check_scaffold_place(
                    &mut drag,
                    "world",
                    BlockPos::new(bx, 64, 0),
                    Direction::Up.to_u8(),
                    false,
                    Some((0.5, 1.0, 0.5)),
                    &world,
                    no_breaks,
                    false,
                    base_ts + i as u64,
                );
                assert!(
                    res.is_none(),
                    "4-block/tick drag-click wall-clutch must not FP FastPlace: {res:?}"
                );
            }
        }
        assert!(drag.fastplace_buffer.abs() < 1e-9);

        // 3. Per-tick dedup: single tick with 5 placements increments `fastplace_buffer` ONCE
        //    (1.5, no flag on 1 tick); 6th placement in the SAME tick triggers blatant burst!
        let mut p_dedup = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        p_dedup.has_received_movement = true;
        p_dedup.client_tick_counter = 200;
        p_dedup.last_move_packet_ms = Some(10_000);
        for i in 0..5i32 {
            p_dedup.location.x = i as f64 + 0.5;
            let res = check_scaffold_place(
                &mut p_dedup,
                "world",
                BlockPos::new(i, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &world,
                no_breaks,
                false,
                10_000 + (i as u64) * 5,
            );
            assert!(res.is_none(), "single tick of 5 placements should only buffer once");
        }
        assert!((p_dedup.fastplace_buffer - 1.5).abs() < 1e-9);
        assert_eq!(p_dedup.last_fastplace_counted_tick, 200);

        p_dedup.location.x = 5.5;
        let f_six = check_scaffold_place(
            &mut p_dedup,
            "world",
            BlockPos::new(5, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.0, 0.5)),
            &world,
            no_breaks,
            false,
            10_025,
        )
        .expect("6 placements in 1 active tick (< 45ms) must flag FastPlace-Burst");
        assert_eq!(f_six.check, CheckType::Scaffold);
        assert!(f_six.detail_en.contains("FastPlace-Burst"));
        assert!(f_six.force_cancel);

        // 4. FastPlace-Rate wall-clock gate: 25 placements spanning 1_250ms (> 1_050ms) across
        //    sparse stationary ticks (<= 20 ticks) -> ZERO FP!
        let mut p_slow_rate = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        p_slow_rate.protocol_version = 769;
        p_slow_rate.has_received_movement = true;
        for i in 0..25i32 {
            p_slow_rate.client_tick_counter = 300 + (i as u64) / 2;
            p_slow_rate.location.x = i as f64 + 0.5;
            let ts = 20_000 + (i as u64) * 55; // 24-placement window spans 23*55 = 1265ms > 1050ms
            let res = check_scaffold_place(
                &mut p_slow_rate,
                "world",
                BlockPos::new(i, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &world,
                no_breaks,
                false,
                ts,
            );
            assert!(
                res.is_none(),
                "placements spanning > 1050ms must not FP FastPlace-Rate: {res:?}"
            );
        }
    }

    #[test]
    fn harden_bedfucker_stationary_1_21_4_cache_invalidation_and_sealed_bypass() {
        let bed = BlockPos::new(0, 64, 0);
        let front_wool = BlockPos::new(0, 64, 1);
        let make_sealed = || {
            let mut w = MapWorld::new();
            w.set(0, 64, 0, BlockState::new(block::BED, 0));
            for dx in -1..=1 {
                for dz in -1..=1 {
                    for dy in 0..=1 {
                        if dx == 0 && dy == 0 && dz == 0 {
                            continue;
                        }
                        w.set(dx, 64 + dy, dz, BlockState::new(block::WOOL, 0));
                    }
                }
            }
            w
        };

        // 1. Stationary 1.21.4: sealed START -> wool broken 100ms later -> START on exposed bed
        //    with UNCHANGED `client_tick_counter` gets 0 BedFucker FP!
        let mut world = make_sealed();
        let mut p = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 22.0, true));
        p.protocol_version = 769;
        p.has_received_movement = true;
        p.client_tick_counter = 80;
        let f_sealed = check_bedfucker(
            &mut p,
            "world",
            bed,
            dig_status::START,
            &world,
            no_places,
            no_places,
            1_000,
        )
        .expect("initial sealed bed START must flag BedFucker");
        assert_eq!(f_sealed.check, CheckType::BedFucker);
        assert!(p.last_bed_occ_check.is_some());

        // 100ms later: wool broken, player still stationary (`client_tick_counter == 80` unchanged!)
        world.set(front_wool.x, front_wool.y, front_wool.z, BlockState::AIR);
        world.set(0, 65, 1, BlockState::AIR);
        let f_after_100ms = check_bedfucker(
            &mut p,
            "world",
            bed,
            dig_status::START,
            &world,
            no_places,
            |bp| (bp == front_wool).then_some(1_100),
            1_100,
        );
        assert!(
            f_after_100ms.is_none(),
            "Stationary 1.21.4 START 100ms after wool break must get 0 BedFucker FP: {f_after_100ms:?}"
        );
        assert_eq!(
            p.last_bed_occ_check, None,
            "Exposed bed must NEVER be cached in last_bed_occ_check"
        );

        // 2. Even within `< 40ms` (20ms later!), a `recent_world_breaks` entry within Chebyshev <= 2
        //    with `ts >= cached_ms` invalidates the cached `FullySealed` hit -> 0 FP!
        let mut world2 = make_sealed();
        let mut p2 = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 22.0, true));
        p2.protocol_version = 769;
        p2.has_received_movement = true;
        p2.client_tick_counter = 90;
        assert!(check_bedfucker(
            &mut p2,
            "world",
            bed,
            dig_status::START,
            &world2,
            no_places,
            no_places,
            2_000,
        )
        .is_some());
        world2.set(front_wool.x, front_wool.y, front_wool.z, BlockState::AIR);
        world2.set(0, 65, 1, BlockState::AIR);
        let f_after_20ms = check_bedfucker(
            &mut p2,
            "world",
            bed,
            dig_status::START,
            &world2,
            no_places,
            |bp| (bp == front_wool).then_some(2_015),
            2_020,
        );
        assert!(
            f_after_20ms.is_none(),
            "Recent wool break within Chebyshev <= 2 must invalidate <40ms cache: {f_after_20ms:?}"
        );

        // 3. Exposed -> Sealed stationary 1.21.4 bypass is CLOSED!
        let mut world3 = MapWorld::new();
        world3.set(0, 64, 0, BlockState::new(block::BED, 0));
        let mut cheater = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 22.0, true));
        cheater.protocol_version = 769;
        cheater.has_received_movement = true;
        cheater.client_tick_counter = 100;
        assert!(check_bedfucker(
            &mut cheater,
            "world",
            bed,
            dig_status::START,
            &world3,
            no_places,
            no_places,
            3_000,
        )
        .is_none());
        assert_eq!(
            cheater.last_bed_occ_check, None,
            "Exposed result must never populate last_bed_occ_check"
        );
        // Bed becomes completely sealed while cheater stands still (`client_tick_counter == 100`)
        let sealed_world3 = make_sealed();
        let f_bypass = check_bedfucker(
            &mut cheater,
            "world",
            bed,
            dig_status::START,
            &sealed_world3,
            no_places,
            no_places,
            3_015,
        )
        .expect("Stationary 1.21.4 exposed->sealed bypass must be caught immediately");
        assert_eq!(f_bypass.check, CheckType::BedFucker);
        assert!(f_bypass.force_cancel);

        // 4. Reach check runs BEFORE dedup early return (emits reach vl=3.0, not cached vl=2.5),
        //    and sneak change + CANCEL clear `last_bed_occ_check`!
        let mut p_reach = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 22.0, true));
        p_reach.has_received_movement = true;
        p_reach.client_tick_counter = 110;
        assert!(check_bedfucker(
            &mut p_reach,
            "world",
            bed,
            dig_status::START,
            &sealed_world3,
            no_places,
            no_places,
            4_000,
        )
        .is_some());
        assert!(p_reach.last_bed_occ_check.is_some());
        p_reach.location = Location::new(0.5, 64.0, 7.5, 180.0, 10.0, true); // > 5.2 reach!
        let f_reach = check_bedfucker(
            &mut p_reach,
            "world",
            bed,
            dig_status::START,
            &sealed_world3,
            no_places,
            no_places,
            4_010,
        )
        .expect("Out-of-reach START must fail reach check before dedup early return");
        assert!((f_reach.vl - 3.0).abs() < 1e-9);
        assert!(f_reach.detail_en.contains("reach"));
        assert_eq!(p_reach.last_bed_occ_check, None);

        // Sneak toggle clears `last_bed_occ_check`
        p_reach.location = Location::new(0.5, 64.0, 2.5, 180.0, 22.0, true);
        assert!(check_bedfucker(
            &mut p_reach,
            "world",
            bed,
            dig_status::START,
            &sealed_world3,
            no_places,
            no_places,
            4_100,
        )
        .is_some());
        assert!(p_reach.last_bed_occ_check.is_some());
        let _ = on_sneak_change_for_eagle(&mut p_reach, true);
        assert_eq!(p_reach.last_bed_occ_check, None);

        // CANCEL clears `last_bed_occ_check`
        assert!(check_bedfucker(
            &mut p_reach,
            "world",
            bed,
            dig_status::START,
            &sealed_world3,
            no_places,
            no_places,
            4_200,
        )
        .is_some());
        assert!(p_reach.last_bed_occ_check.is_some());
        let _ = check_fastbreak_dig(
            &mut p_reach,
            "world",
            bed,
            dig_status::CANCEL,
            2,
            Some(0),
            0,
            &sealed_world3,
            4_210,
            110,
        );
        assert_eq!(p_reach.last_bed_occ_check, None);
    }

    #[test]
    fn harden_fastbreak_stationary_1_21_4_jump_land_stand_and_jitter() {
        let mut world = MapWorld::new();
        let endstone = BlockPos::new(0, 64, 1);
        let obsidian = BlockPos::new(1, 64, 1);
        world.set(0, 64, 1, BlockState::new(block::END_STONE, 0));
        world.set(1, 64, 1, BlockState::new(block::OBSIDIAN, 0));

        // 1. Stationary 1.21.4 jump-2-ticks -> land -> stand still mining End Stone (Iron Pickaxe:
        //    15t expected -> 14t elapsed). Only 3 move ticks recorded (2 air + 1 ground); remaining
        //    13 stationary grounded ticks are credited at 1.0 -> ZERO FastBreak FP!
        let mut p_end = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 15.0, true));
        p_end.protocol_version = 769;
        p_end.has_received_movement = true;
        p_end.client_tick_counter = 100;
        p_end.last_move_packet_ms = Some(1_000);
        assert!(check_fastbreak_dig(
            &mut p_end,
            "world",
            endstone,
            dig_status::START,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            1_000,
            100,
        )
        .is_empty());
        // 2 airborne ticks + 1 grounded landing tick, then player stands still for 650ms (0 move packets)
        p_end.client_tick_counter = 101;
        p_end.last_move_packet_ms = Some(1_050);
        p_end.location.on_ground = false;
        tick_active_dig_progress(&mut p_end, false, false);
        p_end.client_tick_counter = 102;
        p_end.last_move_packet_ms = Some(1_100);
        tick_active_dig_progress(&mut p_end, false, false);
        p_end.client_tick_counter = 103;
        p_end.last_move_packet_ms = Some(1_150);
        p_end.location.on_ground = true;
        tick_active_dig_progress(&mut p_end, true, false);
        let f_end = check_fastbreak_dig(
            &mut p_end,
            "world",
            endstone,
            dig_status::FINISH,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            1_800, // 800ms total = 2 air (0.4) + 14 ground (14.0) = 14.4 >= 14.0 vanilla!
            116,
        );
        assert!(
            f_end.is_empty(),
            "Stationary 1.21.4 jump-2-ticks -> land -> stand End Stone dig must get 0 FastBreak FP: {f_end:?}"
        );

        // 2. Stationary 1.21.4 jump-2-ticks -> land -> stand still mining Obsidian (Diamond Pickaxe:
        //    188t -> 187t elapsed = 9350ms, sparse 20t heartbeats -> dig_total_ticks = 12) -> ZERO FP!
        let mut p_obs = make_player(Location::new(1.5, 64.0, 0.0, 0.0, 15.0, true));
        p_obs.protocol_version = 769;
        p_obs.has_received_movement = true;
        p_obs.client_tick_counter = 200;
        p_obs.last_move_packet_ms = Some(10_000);
        assert!(check_fastbreak_dig(
            &mut p_obs,
            "world",
            obsidian,
            dig_status::START,
            2,
            Some(DIAMOND_PICKAXE),
            0,
            &world,
            10_000,
            200,
        )
        .is_empty());
        tick_active_dig_progress(&mut p_obs, false, false);
        tick_active_dig_progress(&mut p_obs, false, false);
        for hb in 0..10u64 {
            p_obs.client_tick_counter = 203 + hb;
            p_obs.last_move_packet_ms = Some(10_150 + hb * 1_000);
            p_obs.location.on_ground = true;
            tick_active_dig_progress(&mut p_obs, true, false);
        }
        let f_obs = check_fastbreak_dig(
            &mut p_obs,
            "world",
            obsidian,
            dig_status::FINISH,
            2,
            Some(DIAMOND_PICKAXE),
            0,
            &world,
            19_450,
            389,
        );
        assert!(
            f_obs.is_empty(),
            "Stationary 1.21.4 jump-2-ticks -> land -> stand Obsidian dig must get 0 FastBreak FP: {f_obs:?}"
        );

        // 3. Stationary 1.21.4 21–25 tick block jitter headroom (`max_ratio` capped at <= 0.85):
        //    Cobblestone with bare-hand-equivalent Wooden Pickaxe (`270` -> 30t -> 29t = 1450ms;
        //    or Stone Pickaxe on End Stone = 23t -> 22t = 1100ms): 950ms (~86.4%) passes cleanly!
        const STONE_PICKAXE: i16 = 274;
        let mut p_jit = make_player(Location::new(0.5, 64.0, 0.0, 0.0, 15.0, true));
        p_jit.protocol_version = 769;
        p_jit.has_received_movement = true;
        p_jit.client_tick_counter = 400;
        p_jit.last_move_packet_ms = Some(30_000);
        // End Stone + Stone Pickaxe: hardness=3.0, speed=4.0, harvestable => ceil(3.0*30/4.0)=23t -> 22t = 1100ms (>20t tier!)
        for i in 0..3u64 {
            let start_ms = 30_000 + i * 1_500;
            let start_tick = 400 + i * 30;
            assert!(check_fastbreak_dig(
                &mut p_jit,
                "world",
                endstone,
                dig_status::START,
                2,
                Some(STONE_PICKAXE),
                0,
                &world,
                start_ms,
                start_tick,
            )
            .is_empty());
            // Stationary 1.21.4: 0 movement packets during dig; 920ms (wall_ticks=18,
            // elapsed_client_ticks=19 < 20 and 920 < 962) would fail the 0.92 tier without the
            // <= 0.85 stationary cap (tick_threshold=18, ms_threshold=885)!
            let f_jit = check_fastbreak_dig(
                &mut p_jit,
                "world",
                endstone,
                dig_status::FINISH,
                2,
                Some(STONE_PICKAXE),
                0,
                &world,
                start_ms + 920,
                start_tick + 18,
            );
            assert!(
                f_jit.is_empty(),
                "Stationary 1.21.4 22-tick dig with network jitter must stay 0 FP under 0.85 cap: {f_jit:?}"
            );
        }

        // 4. Stationary 1.21.4 pure-airborne cheat (floating mid-air, finishing End Stone in
        //    grounded time 700ms) STILL FLAGS because steady_rate == 0.2 when airborne!
        let mut p_air_stat = make_player(Location::new(0.5, 65.0, 0.0, 0.0, 15.0, false));
        p_air_stat.protocol_version = 769;
        p_air_stat.has_received_movement = true;
        p_air_stat.client_tick_counter = 500;
        p_air_stat.last_move_packet_ms = Some(40_000);
        assert!(check_fastbreak_dig(
            &mut p_air_stat,
            "world",
            endstone,
            dig_status::START,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            40_000,
            500,
        )
        .is_empty());
        tick_active_dig_progress(&mut p_air_stat, false, false);
        let f_air_stat = check_fastbreak_dig(
            &mut p_air_stat,
            "world",
            endstone,
            dig_status::FINISH,
            2,
            Some(IRON_PICKAXE),
            0,
            &world,
            40_700,
            514,
        );
        assert!(
            f_air_stat
                .iter()
                .any(|f| f.check == CheckType::FastBreak && f.force_cancel),
            "Stationary 1.21.4 airborne FastBreak cheat must still flag: {f_air_stat:?}"
        );
    }

    #[test]
    fn harden_bed_defense_narrow_diagonal_peek_zero_fp_and_raw_finish_caught() {
        let mut world = MapWorld::new();
        let bed = BlockPos::new(0, 64, 0);
        let inner_endstone = BlockPos::new(0, 64, 1);
        let outer_front_wool = BlockPos::new(0, 64, 2);

        world.set(bed.x, bed.y, bed.z, BlockState::new(block::BED, 0));
        world.set(
            inner_endstone.x,
            inner_endstone.y,
            inner_endstone.z,
            BlockState::new(block::END_STONE, 0),
        );
        // Encase inner_endstone on ALL sides EXCEPT `(1, 64, 1)` is AIR, leaving a razor-thin
        // diagonal peek past the `(1.0, y, 2.0)` corner of `outer_front_wool` at `(0, 64, 2)`.
        for dx in -1..=1 {
            for dz in -1..=2 {
                for dy in -1..=1 {
                    let bp = BlockPos::new(dx, 64 + dy, dz);
                    if bp == bed
                        || bp == inner_endstone
                        || bp == BlockPos::new(1, 64, 1)
                        || bp == BlockPos::new(1, 64, 2)
                        || bp == BlockPos::new(1, 65, 2)
                    {
                        continue;
                    }
                    world.set(bp.x, bp.y, bp.z, BlockState::new(block::WOOL, 0));
                }
            }
        }
        world.set(0, 63, 0, BlockState::new(block::STONE, 0));
        world.set(0, 63, 1, BlockState::new(block::STONE, 0));

        // Eye at (1.005, 64.62, 3.35) aiming directly at (1.0, 64.5, 1.1) on the exposed +X face:
        // Verify that ALL 47 inset discrete sample points are blocked by `(0, 64, 2)` while the
        // player's actual crosshair look ray reaches `inner_endstone` unobstructed!
        let eye = (1.005_f64, 64.62_f64, 3.35_f64);
        let dx: f64 = 1.0 - eye.0;
        let dy: f64 = 64.5 - eye.1;
        let dz: f64 = 1.1 - eye.2;
        let yaw = (-dx).atan2(dz).to_degrees() as f32;
        let pitch = (-dy).atan2(dx.hypot(dz)).to_degrees() as f32;

        let pts = full_cube_sample_points(inner_endstone);
        assert!(
            pts.iter()
                .all(|&pt| bed_segment_blocked_3d(eye, pt, inner_endstone, &world, "world", 769)),
            "Geometry precondition: all 47 discrete sample points must be occluded by (0,64,2)"
        );

        let mut peeker = make_player(Location::new(1.005, 63.0, 3.35, yaw, pitch, true));
        peeker.protocol_version = 769;
        peeker.has_received_movement = true;
        peeker.client_tick_counter = 20;
        let f_peek = check_bed_defense_occlusion(
            &mut peeker,
            &world,
            "world",
            inner_endstone,
            dig_status::START,
            Direction::East.to_u8(),
            1_000,
            no_places,
            no_places,
        );
        assert!(
            f_peek.is_empty(),
            "Narrow diagonal corner peek on inner bed defense must get 0 FP: {f_peek:?}"
        );
        assert!(peeker.dig_start_defense_los_clear);

        // 2. Raw FINISH without verified START LOS on sealed inner defense MUST be caught EVEN
        //    WHEN an outer wool block was recently placed/broken within `recent_grace_ms`!
        world.set(1, 64, 1, BlockState::new(block::WOOL, 0)); // completely seal inner_endstone
        let mut raw_cheater = make_player(Location::new(0.5, 64.0, 4.0, 180.0, 20.0, true));
        raw_cheater.has_received_movement = true;
        raw_cheater.client_tick_counter = 50;
        let f_raw = check_bed_defense_occlusion(
            &mut raw_cheater,
            &world,
            "world",
            inner_endstone,
            dig_status::FINISH,
            Direction::South.to_u8(),
            2_000,
            |bp| (bp == outer_front_wool).then_some(1_950),
            |bp| (bp == outer_front_wool).then_some(1_950),
        );
        assert_eq!(
            f_raw.len(),
            1,
            "Raw FINISH on sealed bed defense without verified START LOS must be caught: {f_raw:?}"
        );
        assert_eq!(f_raw[0].check, CheckType::BedFucker);
        assert!((f_raw[0].vl - 3.0).abs() < 1e-9);
        assert!(f_raw[0].force_cancel);

        // 3. Flagged START followed by FINISH when outer wool was recently placed -> still cancels!
        let mut flagged_cheater = make_player(Location::new(0.5, 64.0, 4.0, 180.0, 20.0, true));
        flagged_cheater.has_received_movement = true;
        flagged_cheater.client_tick_counter = 60;
        let f_st = check_bed_defense_occlusion(
            &mut flagged_cheater,
            &world,
            "world",
            inner_endstone,
            dig_status::START,
            Direction::South.to_u8(),
            3_000,
            no_places,
            no_places,
        );
        assert_eq!(f_st.len(), 1);
        assert!(flagged_cheater.dig_start_defense_flagged);
        assert!(!flagged_cheater.dig_start_defense_los_clear);
        flagged_cheater.client_tick_counter = 65;
        let f_fin = check_bed_defense_occlusion(
            &mut flagged_cheater,
            &world,
            "world",
            inner_endstone,
            dig_status::FINISH,
            Direction::South.to_u8(),
            3_250,
            |bp| (bp == outer_front_wool).then_some(3_200),
            no_places,
        );
        assert_eq!(f_fin.len(), 1);
        assert!(f_fin[0].vl.abs() < 1e-9);
        assert!(f_fin[0].force_cancel);
    }

    #[test]
    fn harden_tower_adjacent_ledge_zero_fp_and_bridge_staleness_reset() {
        // 1. Standing on an adjacent ledge/slab at x=1.25 (grazing column (0, y, 0) via 0.3
        //    hitbox half-width) and rapidly stacking a 5-block pillar beside your feet without
        //    matching 1:1 vertical climb (`y = 66.5 -> 68.5`, only +2.0 across 5 blocks!) -> 0 FP!
        let mut world = MapWorld::new();
        world.set(0, 63, 0, BlockState::new(block::WOOL, 0));
        world.set(1, 66, 0, BlockState::new(block::STONE_SLAB, 0)); // adjacent slab ledge
        let mut ledge_p = make_player(Location::new(1.25, 66.5, 0.5, 90.0, 65.0, true));
        ledge_p.has_received_movement = true;
        for step in 0..5i32 {
            let y = 64 + step;
            let tick = 100 + (step as u64) * 2;
            let ts = 1_000 + (step as u64) * 100;
            ledge_p.client_tick_counter = tick;
            ledge_p.last_move_packet_ms = Some(ts);
            ledge_p.location.y = 66.5 + (step as f64) * 0.5;
            let res = check_scaffold_place(
                &mut ledge_p,
                "world",
                BlockPos::new(0, y, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &world,
                no_breaks,
                false,
                ts,
            );
            assert!(
                res.is_none(),
                "Adjacent-ledge pillar stacking step {step} must get 0 Tower FP: {res:?}"
            );
            world.set(0, y, 0, BlockState::new(block::WOOL, 0));
        }

        // Also test completely stationary ledge stacking (`y` constant at 66.5, placing 64..67) -> 0 FP!
        let mut stat_ledge_world = MapWorld::new();
        stat_ledge_world.set(2, 63, 0, BlockState::new(block::WOOL, 0));
        let mut stat_ledge = make_player(Location::new(3.25, 66.5, 0.5, 90.0, 65.0, true));
        stat_ledge.has_received_movement = true;
        for step in 0..4i32 {
            let y = 64 + step;
            let tick = 150 + (step as u64) * 2;
            let ts = 2_000 + (step as u64) * 100;
            stat_ledge.client_tick_counter = tick;
            stat_ledge.last_move_packet_ms = Some(ts);
            let res = check_scaffold_place(
                &mut stat_ledge,
                "world",
                BlockPos::new(2, y, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &stat_ledge_world,
                no_breaks,
                false,
                ts,
            );
            assert!(
                res.is_none(),
                "Stationary adjacent-slab pillar stacking step {step} must get 0 Tower FP: {res:?}"
            );
            stat_ledge_world.set(2, y, 0, BlockState::new(block::WOOL, 0));
        }

        // 2. Flying / movement-exempt players towering rapidly -> ZERO Tower FP!
        for (flying, move_ex, plugin_ex) in [(true, 0, 0), (false, 5, 0), (false, 0, 5)] {
            let mut w = MapWorld::new();
            w.set(5, 63, 5, BlockState::new(block::WOOL, 0));
            let mut p = make_player(Location::new(5.5, 65.1, 5.5, 0.0, 88.0, false));
            p.has_received_movement = true;
            p.is_flying = flying;
            p.movement_exempt_ticks = move_ex;
            p.plugin_movement_exempt_ticks = plugin_ex;
            for step in 0..6i32 {
                let y = 64 + step;
                let ts = 5_000 + (step as u64) * 150;
                p.client_tick_counter = 200 + (step as u64) * 3;
                p.last_move_packet_ms = Some(ts);
                p.location = Location::new(5.5, y as f64 + 1.1, 5.5, 0.0, 88.0, false);
                let res = check_scaffold_place(
                    &mut p,
                    "world",
                    BlockPos::new(5, y, 5),
                    Direction::Up.to_u8(),
                    false,
                    Some((0.5, 1.0, 0.5)),
                    &w,
                    no_breaks,
                    false,
                    ts,
                );
                assert!(res.is_none(), "Tower-exempt player must stay 0 FP: {res:?}");
                w.set(5, y, 5, BlockState::new(block::WOOL, 0));
            }
        }

        // 3. `recent_bridge_places` staleness: > 2_000ms idle gap resets counter to 0 before ++!
        let mut bw = MapWorld::new();
        for x in 0..6 {
            bw.set(x, 63, 0, BlockState::new(block::STONE, 0));
        }
        let mut bp = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        bp.has_received_movement = true;
        for i in 0..4i32 {
            let ts = 10_000 + (i as u64) * 200;
            bp.client_tick_counter = 50 + (i as u64) * 4;
            bp.last_move_packet_ms = Some(ts);
            bp.location.x = i as f64 + 0.5;
            assert!(check_scaffold_place(
                &mut bp,
                "world",
                BlockPos::new(i, 64, 0),
                Direction::Up.to_u8(),
                false,
                Some((0.5, 1.0, 0.5)),
                &bw,
                no_breaks,
                false,
                ts,
            )
            .is_none());
        }
        assert_eq!(bp.recent_bridge_places, 4);
        // Gap of 2_500ms (> 2_000ms) -> resets `recent_bridge_places` to 0 then increments to 1!
        bp.client_tick_counter = 120;
        bp.last_move_packet_ms = Some(13_100);
        bp.location.x = 4.5;
        assert!(check_scaffold_place(
            &mut bp,
            "world",
            BlockPos::new(4, 64, 0),
            Direction::Up.to_u8(),
            false,
            Some((0.5, 1.0, 0.5)),
            &bw,
            no_breaks,
            false,
            13_100,
        )
        .is_none());
        assert_eq!(bp.recent_bridge_places, 1);
    }

    #[test]
    fn harden_eagle_2tick_ninja_zero_fp_and_safewalk_005_dropoff() {
        // 1. Skilled 2-tick Ninja bridger (consistent `(2, 1)` across 20 cycles) -> ZERO Eagle FP!
        let mut ninja = make_player(Location::new(0.5, 64.0, 0.5, 180.0, 75.0, true));
        ninja.has_received_movement = true;
        let mut tick = 10u64;
        for _ in 0..20 {
            ninja.client_tick_counter = tick;
            assert!(on_sneak_change_for_eagle(&mut ninja, true).is_none());
            ninja.last_bridge_place_tick = tick + 1;
            ninja.client_tick_counter = tick + 2; // exact 2-tick skilled Ninja bridge
            let res = on_sneak_change_for_eagle(&mut ninja, false);
            assert!(
                res.is_none(),
                "Skilled 2-tick Ninja bridger must get 0 Eagle FP: {res:?}"
            );
            tick += 6;
        }

        // 2. Idle gap > 60 ticks between bridges clears `eagle_samples`!
        let mut idle_p = make_player(Location::new(0.5, 64.0, 0.5, 180.0, 75.0, true));
        idle_p.has_received_movement = true;
        tick = 10;
        for _ in 0..10 {
            idle_p.client_tick_counter = tick;
            assert!(on_sneak_change_for_eagle(&mut idle_p, true).is_none());
            idle_p.last_bridge_place_tick = tick + 1;
            idle_p.client_tick_counter = tick + 1;
            assert!(on_sneak_change_for_eagle(&mut idle_p, false).is_none());
            tick += 6;
        }
        assert_eq!(idle_p.eagle_samples.len(), 10);
        // 70-tick idle gap (> 60) before next sneak clears stale samples!
        idle_p.client_tick_counter = tick + 70;
        assert!(on_sneak_change_for_eagle(&mut idle_p, true).is_none());
        assert!(
            idle_p.eagle_samples.is_empty(),
            "Idle gap > 60 ticks must clear stale eagle_samples"
        );

        // 3. `0.05`-step vanilla-style SafeWalk over real air drop-off (`0.245..=0.305` overhang)
        //    IS caught!
        let mut sw = make_player(Location::new(1.255, 64.0, 0.5, 180.0, 75.0, true));
        sw.has_received_movement = true;
        sw.prev_sneaking_changed_ms = 0;
        let mut bridge_world = MapWorld::new();
        let overhangs = [0.255, 0.275, 0.260, 0.285, 0.250, 0.295];
        let mut caught_sw = false;
        for (step, &oh) in overhangs.iter().enumerate() {
            let now = 1_000 + (step as u64) * 200;
            // Supporting bridge block at x = step, open air drop-off at x = step + 1
            bridge_world.set(step as i32, 63, 0, BlockState::new(block::WOOL, 0));
            sw.last_bridge_place_ms = now;
            sw.location.x = (step as f64) + 1.0 + oh;
            let cache = LocalWorldCache::sample(
                &bridge_world,
                "world",
                Aabb::from_player_location(&sw.location),
            );
            if let Some(f) = check_safewalk_edge_clamp(&mut sw, &cache, true, 0.20, 0.0, now) {
                if f.check == CheckType::Scaffold && f.detail_en.contains("SafeWalk") {
                    caught_sw = true;
                }
            }
        }
        assert!(
            caught_sw,
            "0.05-step SafeWalk over real air drop-off (0.245..=0.305) must be caught"
        );

        // 4. Flat solid floor (NO air drop-off) -> ZERO SafeWalk FP!
        let mut flat_world = MapWorld::new();
        for x in 0..10 {
            flat_world.set(x, 63, 0, BlockState::new(block::WOOL, 0));
        }
        let mut flat_p = make_player(Location::new(1.275, 64.0, 0.5, 180.0, 75.0, true));
        flat_p.has_received_movement = true;
        for (step, &oh) in overhangs.iter().enumerate() {
            let now = 3_000 + (step as u64) * 200;
            flat_p.last_bridge_place_ms = now;
            flat_p.location.x = (step as f64) + 1.0 + oh;
            let cache = LocalWorldCache::sample(
                &flat_world,
                "world",
                Aabb::from_player_location(&flat_p.location),
            );
            assert!(
                check_safewalk_edge_clamp(&mut flat_p, &cache, true, 0.20, 0.0, now).is_none(),
                "Stopping on flat solid floor must never FP SafeWalk"
            );
        }

        // 5. Non-position packet (`has_position == false`) over air drop-off -> ZERO SafeWalk FP!
        let mut nopos_p = make_player(Location::new(1.275, 64.0, 0.5, 180.0, 75.0, true));
        nopos_p.has_received_movement = true;
        let drop_cache = LocalWorldCache::sample(
            &bridge_world,
            "world",
            Aabb::from_player_location(&nopos_p.location),
        );
        for step in 0..8u64 {
            let now = 5_000 + step * 100;
            nopos_p.last_bridge_place_ms = now;
            assert!(
                check_safewalk_edge_clamp(&mut nopos_p, &drop_cache, false, 0.20, 0.0, now)
                    .is_none(),
                "Look-only packet (has_position == false) must never FP SafeWalk"
            );
        }
    }
}
