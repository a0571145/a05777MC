//! Axis-aligned bounding boxes, 3D DDA voxel raycasting, and look-vector geometry helpers.

use a05777mc_types::{BlockPos, Location};

/// Standard Minecraft 1.8.9 player half-width (`0.3` -> total width `0.6`).
pub const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Standard Minecraft 1.8.9 standing player height.
pub const PLAYER_HEIGHT: f64 = 1.8;
/// Standard standing eye height (`1.62`).
pub const PLAYER_EYE_HEIGHT: f64 = 1.62;
/// Standard sneaking eye height (`1.54`).
pub const PLAYER_SNEAK_EYE_HEIGHT: f64 = 1.54;

/// 3D axis-aligned bounding box.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Aabb {
    pub min_x: f64,
    pub min_y: f64,
    pub min_z: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub max_z: f64,
}

impl Aabb {
    /// Creates a new [`Aabb`].
    pub const fn new(
        min_x: f64,
        min_y: f64,
        min_z: f64,
        max_x: f64,
        max_y: f64,
        max_z: f64,
    ) -> Self {
        Self {
            min_x,
            min_y,
            min_z,
            max_x,
            max_y,
            max_z,
        }
    }

    /// Constructs the Minecraft 1.8.9 player bounding box for `loc`.
    pub fn from_player_location(loc: &Location) -> Self {
        Self {
            min_x: loc.x - PLAYER_HALF_WIDTH,
            min_y: loc.y,
            min_z: loc.z - PLAYER_HALF_WIDTH,
            max_x: loc.x + PLAYER_HALF_WIDTH,
            max_y: loc.y + PLAYER_HEIGHT,
            max_z: loc.z + PLAYER_HALF_WIDTH,
        }
    }

    /// Constructs a player bounding box at `loc` with an explicit pose `height`
    /// (e.g. `1.8` standing, `1.5` MC 1.14+ crouch, `0.6` swim/crawl).
    #[inline]
    pub fn from_player_pose(loc: &Location, height: f64) -> Self {
        Self {
            min_x: loc.x - PLAYER_HALF_WIDTH,
            min_y: loc.y,
            min_z: loc.z - PLAYER_HALF_WIDTH,
            max_x: loc.x + PLAYER_HALF_WIDTH,
            max_y: loc.y + height,
            max_z: loc.z + PLAYER_HALF_WIDTH,
        }
    }

    /// Constructs a unit `1x1x1` block AABB at `pos`.
    pub fn from_block_pos(pos: BlockPos) -> Self {
        Self {
            min_x: pos.x as f64,
            min_y: pos.y as f64,
            min_z: pos.z as f64,
            max_x: (pos.x + 1) as f64,
            max_y: (pos.y + 1) as f64,
            max_z: (pos.z + 1) as f64,
        }
    }

    /// Returns a new [`Aabb`] translated by `(dx, dy, dz)`.
    #[inline]
    pub fn offset(&self, dx: f64, dy: f64, dz: f64) -> Self {
        Self {
            min_x: self.min_x + dx,
            min_y: self.min_y + dy,
            min_z: self.min_z + dz,
            max_x: self.max_x + dx,
            max_y: self.max_y + dy,
            max_z: self.max_z + dz,
        }
    }

    /// Returns a new [`Aabb`] extended along `(dx, dy, dz)` in the direction of motion
    /// (vanilla `AxisAlignedBB::addCoord` / `AABB::expandTowards`).
    ///
    /// Negative deltas decrease `min_*` and positive deltas increase `max_*`.
    #[inline]
    pub fn expand_coord(&self, dx: f64, dy: f64, dz: f64) -> Self {
        let mut min_x = self.min_x;
        let mut min_y = self.min_y;
        let mut min_z = self.min_z;
        let mut max_x = self.max_x;
        let mut max_y = self.max_y;
        let mut max_z = self.max_z;

        if dx < 0.0 {
            min_x += dx;
        } else if dx > 0.0 {
            max_x += dx;
        }
        if dy < 0.0 {
            min_y += dy;
        } else if dy > 0.0 {
            max_y += dy;
        }
        if dz < 0.0 {
            min_z += dz;
        } else if dz > 0.0 {
            max_z += dz;
        }

        Self {
            min_x,
            min_y,
            min_z,
            max_x,
            max_y,
            max_z,
        }
    }

    /// Vanilla `AxisAlignedBB::calculateXOffset`: clamps the X displacement `dx` of the moving
    /// box `other` against this stationary collider `self`.
    #[inline]
    pub fn calculate_x_offset(&self, other: &Aabb, mut dx: f64) -> f64 {
        const EPS: f64 = 1.0e-7;
        if other.max_y > self.min_y + EPS
            && other.min_y < self.max_y - EPS
            && other.max_z > self.min_z + EPS
            && other.min_z < self.max_z - EPS
        {
            if dx > 0.0 && other.max_x <= self.min_x + EPS {
                let d = (self.min_x - other.max_x).max(0.0);
                if d < dx {
                    dx = d;
                }
            } else if dx < 0.0 && other.min_x >= self.max_x - EPS {
                let d = (self.max_x - other.min_x).min(0.0);
                if d > dx {
                    dx = d;
                }
            }
        }
        dx
    }

    /// Vanilla `AxisAlignedBB::calculateYOffset`: clamps the Y displacement `dy` of the moving
    /// box `other` against this stationary collider `self`.
    #[inline]
    pub fn calculate_y_offset(&self, other: &Aabb, mut dy: f64) -> f64 {
        const EPS: f64 = 1.0e-7;
        if other.max_x > self.min_x + EPS
            && other.min_x < self.max_x - EPS
            && other.max_z > self.min_z + EPS
            && other.min_z < self.max_z - EPS
        {
            if dy > 0.0 && other.max_y <= self.min_y + EPS {
                let d = (self.min_y - other.max_y).max(0.0);
                if d < dy {
                    dy = d;
                }
            } else if dy < 0.0 && other.min_y >= self.max_y - EPS {
                let d = (self.max_y - other.min_y).min(0.0);
                if d > dy {
                    dy = d;
                }
            }
        }
        dy
    }

    /// Vanilla `AxisAlignedBB::calculateZOffset`: clamps the Z displacement `dz` of the moving
    /// box `other` against this stationary collider `self`.
    #[inline]
    pub fn calculate_z_offset(&self, other: &Aabb, mut dz: f64) -> f64 {
        const EPS: f64 = 1.0e-7;
        if other.max_x > self.min_x + EPS
            && other.min_x < self.max_x - EPS
            && other.max_y > self.min_y + EPS
            && other.min_y < self.max_y - EPS
        {
            if dz > 0.0 && other.max_z <= self.min_z + EPS {
                let d = (self.min_z - other.max_z).max(0.0);
                if d < dz {
                    dz = d;
                }
            } else if dz < 0.0 && other.min_z >= self.max_z - EPS {
                let d = (self.max_z - other.min_z).min(0.0);
                if d > dz {
                    dz = d;
                }
            }
        }
        dz
    }

    /// Returns a new [`Aabb`] expanded outward on each axis by `(dx, dy, dz)`.
    pub fn expanded(&self, dx: f64, dy: f64, dz: f64) -> Self {
        Self {
            min_x: self.min_x - dx,
            min_y: self.min_y - dy,
            min_z: self.min_z - dz,
            max_x: self.max_x + dx,
            max_y: self.max_y + dy,
            max_z: self.max_z + dz,
        }
    }

    /// Returns the center point `(cx, cy, cz)` of this [`Aabb`].
    pub fn center(&self) -> (f64, f64, f64) {
        (
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
            (self.min_z + self.max_z) * 0.5,
        )
    }

    /// Returns the closest point on or inside this [`Aabb`] to `(px, py, pz)`.
    ///
    /// Guards against `NaN`, infinite, or inverted bounds so this method can never panic.
    pub fn closest_point(&self, px: f64, py: f64, pz: f64) -> (f64, f64, f64) {
        (
            safe_clamp(px, self.min_x, self.max_x),
            safe_clamp(py, self.min_y, self.max_y),
            safe_clamp(pz, self.min_z, self.max_z),
        )
    }

    /// Returns the Euclidean distance from `(px, py, pz)` to the closest point on this [`Aabb`].
    pub fn distance_to_point(&self, px: f64, py: f64, pz: f64) -> f64 {
        let (cx, cy, cz) = self.closest_point(px, py, pz);
        let dx = px - cx;
        let dy = py - cy;
        let dz = pz - cz;
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    /// Returns the minimum Euclidean distance between `self` and `other`, or `0.0` if they
    /// overlap or touch.
    pub fn distance_to_aabb(&self, other: &Aabb) -> f64 {
        let dx = if self.max_x < other.min_x {
            other.min_x - self.max_x
        } else if other.max_x < self.min_x {
            self.min_x - other.max_x
        } else {
            0.0
        };
        let dy = if self.max_y < other.min_y {
            other.min_y - self.max_y
        } else if other.max_y < self.min_y {
            self.min_y - other.max_y
        } else {
            0.0
        };
        let dz = if self.max_z < other.min_z {
            other.min_z - self.max_z
        } else if other.max_z < self.min_z {
            self.min_z - other.max_z
        } else {
            0.0
        };
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    /// Returns `true` if `self` overlaps `other` (with strict interior overlap).
    pub fn intersects(&self, other: &Aabb) -> bool {
        self.max_x > other.min_x
            && self.min_x < other.max_x
            && self.max_y > other.min_y
            && self.min_y < other.max_y
            && self.max_z > other.min_z
            && self.min_z < other.max_z
    }

    /// Returns `true` if `(px, py, pz)` lies inside or on the boundary of this [`Aabb`].
    pub fn contains_point(&self, px: f64, py: f64, pz: f64) -> bool {
        px >= self.min_x
            && px <= self.max_x
            && py >= self.min_y
            && py <= self.max_y
            && pz >= self.min_z
            && pz <= self.max_z
    }

    /// Returns `true` if the ray `origin + t * dir` intersects this [`Aabb`] for any `t in [0, max_t]`.
    pub fn ray_intersects(
        &self,
        origin: (f64, f64, f64),
        dir: (f64, f64, f64),
        max_t: f64,
    ) -> bool {
        if !origin.0.is_finite()
            || !origin.1.is_finite()
            || !origin.2.is_finite()
            || !dir.0.is_finite()
            || !dir.1.is_finite()
            || !dir.2.is_finite()
            || !max_t.is_finite()
            || max_t < 0.0
        {
            return false;
        }
        if self.contains_point(origin.0, origin.1, origin.2) {
            return true;
        }

        let mut t_min = 0.0_f64;
        let mut t_max = max_t;
        for (orig, d, min_b, max_b) in [
            (origin.0, dir.0, self.min_x, self.max_x),
            (origin.1, dir.1, self.min_y, self.max_y),
            (origin.2, dir.2, self.min_z, self.max_z),
        ] {
            if d.abs() < 1e-12 {
                if orig < min_b || orig > max_b {
                    return false;
                }
            } else {
                let inv_d = 1.0 / d;
                let mut t1 = (min_b - orig) * inv_d;
                let mut t2 = (max_b - orig) * inv_d;
                if t1 > t2 {
                    std::mem::swap(&mut t1, &mut t2);
                }
                t_min = t_min.max(t1);
                t_max = t_max.min(t2);
                if t_min > t_max {
                    return false;
                }
            }
        }
        t_max >= 0.0 && t_min <= max_t
    }

    /// Exact slab-method ray-AABB intersection returning `Some(t)` where `t in [0, max_t]`
    /// (`Some(0.0)` if `origin` lies inside or on the boundary of `self`).
    ///
    /// Safely returns `None` if any input or bound is non-finite, `max_t < 0.0`, bounds are
    /// inverted, or the ray misses `self`.
    #[inline]
    pub fn ray_distance(
        &self,
        origin: (f64, f64, f64),
        dir: (f64, f64, f64),
        max_t: f64,
    ) -> Option<f64> {
        self.ray_hit_face(origin, dir, max_t).map(|(t, _)| t)
    }

    /// Exact slab-method ray-AABB intersection returning `Some((t, face))` for `t in [0, max_t]`.
    ///
    /// Minecraft face encoding:
    /// - `0`: `-Y` (Bottom / Down)
    /// - `1`: `+Y` (Top / Up)
    /// - `2`: `-Z` (North)
    /// - `3`: `+Z` (South)
    /// - `4`: `-X` (West)
    /// - `5`: `+X` (East)
    ///
    /// Returns `Some((0.0, face))` if `origin` lies inside or on the boundary of `self`.
    /// Safely returns `None` on `NaN`, infinite inputs, negative `max_t`, or inverted bounds.
    pub fn ray_hit_face(
        &self,
        origin: (f64, f64, f64),
        dir: (f64, f64, f64),
        max_t: f64,
    ) -> Option<(f64, u8)> {
        if !origin.0.is_finite()
            || !origin.1.is_finite()
            || !origin.2.is_finite()
            || !dir.0.is_finite()
            || !dir.1.is_finite()
            || !dir.2.is_finite()
            || !max_t.is_finite()
            || max_t < 0.0
            || !self.min_x.is_finite()
            || !self.min_y.is_finite()
            || !self.min_z.is_finite()
            || !self.max_x.is_finite()
            || !self.max_y.is_finite()
            || !self.max_z.is_finite()
            || self.min_x > self.max_x
            || self.min_y > self.max_y
            || self.min_z > self.max_z
        {
            return None;
        }

        let mut t_enter = f64::NEG_INFINITY;
        let mut t_exit = f64::INFINITY;
        let mut enter_face: Option<u8> = None;

        for (orig, d, min_b, max_b, neg_face, pos_face) in [
            (origin.0, dir.0, self.min_x, self.max_x, 4u8, 5u8),
            (origin.1, dir.1, self.min_y, self.max_y, 0u8, 1u8),
            (origin.2, dir.2, self.min_z, self.max_z, 2u8, 3u8),
        ] {
            if d.abs() < 1e-12 {
                if orig < min_b || orig > max_b {
                    return None;
                }
            } else {
                let inv_d = 1.0 / d;
                let (t1, t2, near_face) = if d > 0.0 {
                    ((min_b - orig) * inv_d, (max_b - orig) * inv_d, neg_face)
                } else {
                    ((max_b - orig) * inv_d, (min_b - orig) * inv_d, pos_face)
                };
                if !t1.is_finite() || !t2.is_finite() {
                    return if self.contains_point(origin.0, origin.1, origin.2) {
                        Some((0.0, self.closest_face_from_inside(origin.0, origin.1, origin.2)))
                    } else {
                        None
                    };
                }
                if t1 > t_enter {
                    t_enter = t1;
                    enter_face = Some(near_face);
                }
                if t2 < t_exit {
                    t_exit = t2;
                }
                if t_enter > t_exit {
                    return None;
                }
            }
        }

        if t_exit < 0.0 || t_enter > max_t {
            return None;
        }

        let t = if t_enter > 0.0 { t_enter } else { 0.0 };
        let face = enter_face
            .unwrap_or_else(|| self.closest_face_from_inside(origin.0, origin.1, origin.2));
        Some((t, face))
    }

    /// Picks the closest face (`0..=5`) when `origin` lies inside `self` with a near-zero ray dir.
    fn closest_face_from_inside(&self, ox: f64, oy: f64, oz: f64) -> u8 {
        let candidates = [
            ((oy - self.min_y).abs(), 0u8), // -Y Bottom
            ((self.max_y - oy).abs(), 1u8), // +Y Top
            ((oz - self.min_z).abs(), 2u8), // -Z North
            ((self.max_z - oz).abs(), 3u8), // +Z South
            ((ox - self.min_x).abs(), 4u8), // -X West
            ((self.max_x - ox).abs(), 5u8), // +X East
        ];
        let mut best_dist = f64::INFINITY;
        let mut best_face = 1u8;
        for (dist, face) in candidates {
            if dist < best_dist {
                best_dist = dist;
                best_face = face;
            }
        }
        best_face
    }

    /// Returns all 8 corners and 6 face centers of this [`Aabb`].
    pub fn corners_and_face_centers(&self) -> [(f64, f64, f64); 14] {
        let cx = (self.min_x + self.max_x) * 0.5;
        let cy = (self.min_y + self.max_y) * 0.5;
        let cz = (self.min_z + self.max_z) * 0.5;
        [
            // 8 corners
            (self.min_x, self.min_y, self.min_z),
            (self.max_x, self.min_y, self.min_z),
            (self.min_x, self.max_y, self.min_z),
            (self.max_x, self.max_y, self.min_z),
            (self.min_x, self.min_y, self.max_z),
            (self.max_x, self.min_y, self.max_z),
            (self.min_x, self.max_y, self.max_z),
            (self.max_x, self.max_y, self.max_z),
            // 6 face centers
            (self.min_x, cy, cz),
            (self.max_x, cy, cz),
            (cx, self.min_y, cz),
            (cx, self.max_y, cz),
            (cx, cy, self.min_z),
            (cx, cy, self.max_z),
        ]
    }
}

/// Protocol version threshold for Minecraft `1.14+` horizontal sweep ordering and step-down math.
const PROTOCOL_1_14: i32 = 477;

/// Outcome of resolving an entity's 3D swept AABB displacement against static collision boxes
/// (clean-room port of vanilla `Entity::moveEntity` / `Entity::collide`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollisionResult {
    pub dx: f64,
    pub dy: f64,
    pub dz: f64,
    pub collided_x: bool,
    pub collided_y: bool,
    pub collided_z: bool,
    pub collided_horizontally: bool,
    pub collided_ground: bool,
    pub collided_ceiling: bool,
    pub stepped: bool,
    pub final_aabb: Aabb,
}

#[inline]
fn sweep_x(aabb: &Aabb, mut dx: f64, boxes: &[Aabb]) -> f64 {
    if dx == 0.0 {
        return 0.0;
    }
    for b in boxes {
        dx = b.calculate_x_offset(aabb, dx);
    }
    dx
}

#[inline]
fn sweep_y(aabb: &Aabb, mut dy: f64, boxes: &[Aabb]) -> f64 {
    if dy == 0.0 {
        return 0.0;
    }
    for b in boxes {
        dy = b.calculate_y_offset(aabb, dy);
    }
    dy
}

#[inline]
fn sweep_z(aabb: &Aabb, mut dz: f64, boxes: &[Aabb]) -> f64 {
    if dz == 0.0 {
        return 0.0;
    }
    for b in boxes {
        dz = b.calculate_z_offset(aabb, dz);
    }
    dz
}

#[inline]
fn sweep_horizontal(
    mut aabb: Aabb,
    orig_dx: f64,
    orig_dz: f64,
    z_first: bool,
    boxes: &[Aabb],
) -> (f64, f64, Aabb) {
    if z_first {
        let dz = sweep_z(&aabb, orig_dz, boxes);
        aabb = aabb.offset(0.0, 0.0, dz);
        let dx = sweep_x(&aabb, orig_dx, boxes);
        aabb = aabb.offset(dx, 0.0, 0.0);
        (dx, dz, aabb)
    } else {
        let dx = sweep_x(&aabb, orig_dx, boxes);
        aabb = aabb.offset(dx, 0.0, 0.0);
        let dz = sweep_z(&aabb, orig_dz, boxes);
        aabb = aabb.offset(0.0, 0.0, dz);
        (dx, dz, aabb)
    }
}

/// Resolves entity movement against `boxes` using Minecraft `1.8.9` (protocol `47`) axis order
/// (`Y -> X -> Z`) and vanilla step-up physics.
pub fn resolve_entity_collision(
    start_aabb: Aabb,
    orig_dx: f64,
    orig_dy: f64,
    orig_dz: f64,
    step_height: f64,
    was_on_ground: bool,
    boxes: &[Aabb],
) -> CollisionResult {
    resolve_entity_collision_versioned(
        start_aabb,
        orig_dx,
        orig_dy,
        orig_dz,
        step_height,
        was_on_ground,
        boxes,
        47,
    )
}

/// Resolves entity movement against `boxes` with protocol-aware axis ordering and step-up physics.
///
/// - `protocol < 477` (MC `1.8.9`–`1.13.2`): sweeps `Y -> X -> Z` and snaps down by `-step_up`.
/// - `protocol >= 477` (MC `1.14+`): sweeps `Y`, then the larger horizontal axis first
///   (`|dz| > |dx|` sweeps `Z -> X`, else `X -> Z`), and steps down by `-step_up + orig_dy`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_entity_collision_versioned(
    start_aabb: Aabb,
    orig_dx: f64,
    orig_dy: f64,
    orig_dz: f64,
    step_height: f64,
    was_on_ground: bool,
    boxes: &[Aabb],
    protocol: i32,
) -> CollisionResult {
    let is_114_plus = protocol >= PROTOCOL_1_14;
    let z_first = is_114_plus && orig_dz.abs() > orig_dx.abs();

    // 1. Primary (non-stepped) swept pass: Y first, then horizontal axes.
    let mut dy = sweep_y(&start_aabb, orig_dy, boxes);
    let after_y = start_aabb.offset(0.0, dy, 0.0);
    let (mut dx, mut dz, mut final_aabb) =
        sweep_horizontal(after_y, orig_dx, orig_dz, z_first, boxes);

    let normal_collided_y = orig_dy != dy;
    let normal_landed = was_on_ground || (normal_collided_y && orig_dy < 0.0);
    let mut stepped = false;
    let mut stepped_hit_ground = false;

    // 2. Vanilla step-up pass (Entity::moveEntity / Entity::collide).
    if step_height > 0.0 && normal_landed && (orig_dx != dx || orig_dz != dz) {
        let normal_horiz_sq = dx * dx + dz * dz;

        // Candidate A: vertical headroom directly above `start_aabb`.
        let local_up = sweep_y(&start_aabb, step_height, boxes);
        let (mut best_dx, mut best_dz, mut best_aabb) = sweep_horizontal(
            start_aabb.offset(0.0, local_up, 0.0),
            orig_dx,
            orig_dz,
            z_first,
            boxes,
        );
        let mut best_up = local_up;
        let mut best_horiz_sq = best_dx * best_dx + best_dz * best_dz;

        // Candidate B: vertical headroom across the horizontally expanded footprint
        // (allows stepping onto a slab underneath a tight ceiling at the destination).
        let expanded_xz = start_aabb.expand_coord(orig_dx, 0.0, orig_dz);
        let expanded_up = sweep_y(&expanded_xz, step_height, boxes);
        if expanded_up < local_up {
            let (exp_dx, exp_dz, exp_aabb) = sweep_horizontal(
                start_aabb.offset(0.0, expanded_up, 0.0),
                orig_dx,
                orig_dz,
                z_first,
                boxes,
            );
            let exp_horiz_sq = exp_dx * exp_dx + exp_dz * exp_dz;
            if exp_horiz_sq > best_horiz_sq {
                best_dx = exp_dx;
                best_dz = exp_dz;
                best_aabb = exp_aabb;
                best_up = expanded_up;
                best_horiz_sq = exp_horiz_sq;
            }
        }

        if best_horiz_sq > normal_horiz_sq {
            let down_target = if is_114_plus {
                -best_up + orig_dy
            } else {
                -best_up
            };
            let down_dy = sweep_y(&best_aabb, down_target, boxes);
            best_aabb = best_aabb.offset(0.0, down_dy, 0.0);

            dx = best_dx;
            dz = best_dz;
            dy = if down_dy == down_target {
                if is_114_plus { orig_dy } else { 0.0 }
            } else {
                best_aabb.min_y - start_aabb.min_y
            };
            final_aabb = best_aabb;
            stepped = true;
            stepped_hit_ground = down_target < 0.0 && down_dy > down_target;
        }
    }

    let collided_x = orig_dx != dx;
    let collided_z = orig_dz != dz;
    let collided_horizontally = collided_x || collided_z;
    let collided_y = orig_dy != dy || stepped_hit_ground;
    let collided_ground = (orig_dy != dy && orig_dy < 0.0) || stepped_hit_ground;
    let collided_ceiling = orig_dy > 0.0 && dy < orig_dy;

    CollisionResult {
        dx,
        dy,
        dz,
        collided_x,
        collided_y,
        collided_z,
        collided_horizontally,
        collided_ground,
        collided_ceiling,
        stepped,
        final_aabb,
    }
}

/// Clamps `val` to `[lo, hi]` without ever panicking on `NaN`, infinite, or inverted bounds.
fn safe_clamp(val: f64, lo: f64, hi: f64) -> f64 {
    if !val.is_finite() || !lo.is_finite() || !hi.is_finite() {
        return if lo.is_finite() {
            lo
        } else if hi.is_finite() {
            hi
        } else {
            0.0
        };
    }
    let (min_b, max_b) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    val.clamp(min_b, max_b)
}

/// Computes the Minecraft eye position for a player at `loc`.
pub fn eye_position(loc: &Location, sneaking: bool) -> (f64, f64, f64) {
    let eye_h = if sneaking {
        PLAYER_SNEAK_EYE_HEIGHT
    } else {
        PLAYER_EYE_HEIGHT
    };
    (loc.x, loc.y + eye_h, loc.z)
}

/// Computes the unit look direction vector `(dx, dy, dz)` from Minecraft `(yaw, pitch)` in degrees.
pub fn look_vector(yaw: f32, pitch: f32) -> (f64, f64, f64) {
    let yaw_rad = (yaw as f64).to_radians();
    let pitch_rad = (pitch as f64).to_radians();
    let xz = pitch_rad.cos();
    (
        -yaw_rad.sin() * xz,
        -pitch_rad.sin(),
        yaw_rad.cos() * xz,
    )
}

/// Performs a 3D DDA voxel traversal (Amanatides-Woo) from `origin` to `target`.
///
/// Visits every integer voxel cell along the segment `[origin, target]` (including the
/// starting cell at `step == 0`, and stopping before `target_cell` if provided), calling
/// `is_blocked(BlockPos) -> bool` on each visited voxel.
/// Returns `true` if the segment is clear (not blocked), or `false` if any visited cell is blocked.
pub fn dda_segment_clear<F>(
    origin: (f64, f64, f64),
    target: (f64, f64, f64),
    target_cell: Option<BlockPos>,
    mut is_blocked: F,
) -> bool
where
    F: FnMut(BlockPos) -> bool,
{
    const MAX_COORD: f64 = 30_000_000.0;
    if !origin.0.is_finite()
        || !origin.1.is_finite()
        || !origin.2.is_finite()
        || !target.0.is_finite()
        || !target.1.is_finite()
        || !target.2.is_finite()
        || origin.0.abs() > MAX_COORD
        || origin.1.abs() > MAX_COORD
        || origin.2.abs() > MAX_COORD
        || target.0.abs() > MAX_COORD
        || target.1.abs() > MAX_COORD
        || target.2.abs() > MAX_COORD
    {
        return false;
    }

    let raw_dx = target.0 - origin.0;
    let raw_dy = target.1 - origin.1;
    let raw_dz = target.2 - origin.2;
    let total_dist = (raw_dx * raw_dx + raw_dy * raw_dy + raw_dz * raw_dz).sqrt();
    if !total_dist.is_finite() {
        return false;
    }
    if total_dist < 1e-9 {
        let origin_pos = BlockPos::new(
            origin.0.floor() as i32,
            origin.1.floor() as i32,
            origin.2.floor() as i32,
        );
        return Some(origin_pos) == target_cell || !is_blocked(origin_pos);
    }

    // Nudge the endpoint infinitesimally back toward `origin` so rays ending flush on a block
    // face (e.g. victim standing against a wall on -X/-Z/-Y) do not enter the neighboring wall cell.
    let eps = 1e-5_f64.min(total_dist * 0.25);
    let adj_target = (
        target.0 - (raw_dx / total_dist) * eps,
        target.1 - (raw_dy / total_dist) * eps,
        target.2 - (raw_dz / total_dist) * eps,
    );
    let dx = adj_target.0 - origin.0;
    let dy = adj_target.1 - origin.1;
    let dz = adj_target.2 - origin.2;

    let mut x = origin.0.floor() as i32;
    let mut y = origin.1.floor() as i32;
    let mut z = origin.2.floor() as i32;

    let end_x = adj_target.0.floor() as i32;
    let end_y = adj_target.1.floor() as i32;
    let end_z = adj_target.2.floor() as i32;

    let step_x = if dx > 0.0 { 1 } else if dx < 0.0 { -1 } else { 0 };
    let step_y = if dy > 0.0 { 1 } else if dy < 0.0 { -1 } else { 0 };
    let step_z = if dz > 0.0 { 1 } else if dz < 0.0 { -1 } else { 0 };

    let t_delta_x = if dx != 0.0 { (1.0 / dx).abs() } else { f64::INFINITY };
    let t_delta_y = if dy != 0.0 { (1.0 / dy).abs() } else { f64::INFINITY };
    let t_delta_z = if dz != 0.0 { (1.0 / dz).abs() } else { f64::INFINITY };

    let mut t_max_x = if dx > 0.0 {
        ((x + 1) as f64 - origin.0) * t_delta_x
    } else if dx < 0.0 {
        (origin.0 - x as f64) * t_delta_x
    } else {
        f64::INFINITY
    };

    let mut t_max_y = if dy > 0.0 {
        ((y + 1) as f64 - origin.1) * t_delta_y
    } else if dy < 0.0 {
        (origin.1 - y as f64) * t_delta_y
    } else {
        f64::INFINITY
    };

    let mut t_max_z = if dz > 0.0 {
        ((z + 1) as f64 - origin.2) * t_delta_z
    } else if dz < 0.0 {
        (origin.2 - z as f64) * t_delta_z
    } else {
        f64::INFINITY
    };

    let max_steps = 64;
    for _step in 0..max_steps {
        let pos = BlockPos::new(x, y, z);
        if Some(pos) == target_cell {
            return true;
        }
        if is_blocked(pos) {
            return false;
        }
        if x == end_x && y == end_y && z == end_z {
            return true;
        }

        if t_max_x <= t_max_y && t_max_x <= t_max_z {
            if t_max_x > 1.0 + 1e-9 {
                return true;
            }
            x += step_x;
            t_max_x += t_delta_x;
        } else if t_max_y <= t_max_z {
            if t_max_y > 1.0 + 1e-9 {
                return true;
            }
            y += step_y;
            t_max_y += t_delta_y;
        } else {
            if t_max_z > 1.0 + 1e-9 {
                return true;
            }
            z += step_z;
            t_max_z += t_delta_z;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aabb_closest_point_and_distance() {
        let box_a = Aabb::from_player_location(&Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true));
        assert!((box_a.distance_to_point(0.0, 65.0, 0.0) - 0.0).abs() < 1e-9);
        assert!((box_a.distance_to_point(3.3, 65.0, 0.0) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn dda_raycast_hits_wall_and_passes_air() {
        let wall = BlockPos::new(2, 65, 0);
        let clear = dda_segment_clear((0.5, 65.5, 0.5), (4.5, 65.5, 0.5), None, |p| p == wall);
        assert!(!clear);

        let pass = dda_segment_clear((0.5, 65.5, 0.5), (4.5, 65.5, 0.5), Some(wall), |p| p == wall);
        assert!(pass);
    }

    #[test]
    fn dda_raycast_negative_boundary_and_max_steps_limit() {
        // Victim standing flush on the East (+X) face of a wall at x=-2 ([-2.0, -1.0)):
        // victim boundary is at x = -1.0, ray from (0.5, 65.62, 0.5) to (-1.0, 65.4, 0.5) must be clear!
        let neg_wall = BlockPos::new(-2, 65, 0);
        let clear = dda_segment_clear((0.5, 65.62, 0.5), (-1.0, 65.4, 0.5), None, |p| p == neg_wall);
        assert!(clear, "ray ending flush on -X wall boundary must not enter wall voxel");

        // Segment exceeding max_steps (64 blocks) must return false, not silently clear
        let far_clear = dda_segment_clear((0.5, 65.5, 0.5), (100.5, 65.5, 0.5), None, |_| false);
        assert!(!far_clear, "segment exceeding max_steps must not return true");
    }

    #[test]
    fn aabb_ray_intersects_and_contains_point() {
        let b = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true));
        assert!(b.contains_point(0.5, 65.0, 2.5));
        assert!(!b.contains_point(0.5, 65.0, 0.5));

        // Direct forward hit along +Z
        assert!(b.ray_intersects((0.5, 65.62, 0.5), (0.0, 0.0, 1.0), 6.0));
        // Pointing away (-Z) misses
        assert!(!b.ray_intersects((0.5, 65.62, 0.5), (0.0, 0.0, -1.0), 6.0));
        // Origin inside AABB always intersects even looking away
        assert!(b.ray_intersects((0.5, 65.0, 2.5), (0.0, 0.0, -1.0), 6.0));
        // Beyond max_t misses
        assert!(!b.ray_intersects((0.5, 65.62, 0.5), (0.0, 0.0, 1.0), 1.0));
    }

    #[test]
    fn dda_blocks_origin_voxel_and_extreme_coords_and_closest_point_never_panics() {
        // H4: ray originating inside a solid voxel must be rejected at step == 0
        let origin_cell = BlockPos::new(0, 65, 0);
        assert!(
            !dda_segment_clear((0.5, 65.5, 0.5), (3.5, 65.5, 0.5), None, |p| p == origin_cell),
            "ray starting inside a solid voxel must return false"
        );
        // Zero-length segment inside a solid voxel must also be rejected unless it is target_cell
        assert!(!dda_segment_clear(
            (0.5, 65.5, 0.5),
            (0.5, 65.5, 0.5),
            None,
            |p| p == origin_cell
        ));
        assert!(dda_segment_clear(
            (0.5, 65.5, 0.5),
            (0.5, 65.5, 0.5),
            Some(origin_cell),
            |p| p == origin_cell
        ));

        // L1: extreme coordinates (> 30_000_000) or non-finite values must safely return false
        assert!(!dda_segment_clear(
            (31_000_000.0, 65.0, 0.0),
            (31_000_002.0, 65.0, 0.0),
            None,
            |_| false
        ));
        assert!(!dda_segment_clear(
            (f64::NAN, 65.0, 0.0),
            (1.0, 65.0, 0.0),
            None,
            |_| false
        ));
        assert!(!dda_segment_clear(
            (f64::INFINITY, 65.0, 0.0),
            (1.0, 65.0, 0.0),
            None,
            |_| false
        ));

        // M6: Aabb::closest_point must never panic on NaN, infinity, or inverted min > max bounds
        let inverted = Aabb::new(5.0, 10.0, 3.0, 1.0, 2.0, -4.0);
        let cp = inverted.closest_point(2.5, 6.0, 0.0);
        assert_eq!(cp, (2.5, 6.0, 0.0));
        let cp_clamped = inverted.closest_point(100.0, -50.0, -10.0);
        assert_eq!(cp_clamped, (5.0, 2.0, -4.0));

        let nan_box = Aabb::new(f64::NAN, 0.0, 0.0, 1.0, f64::INFINITY, 1.0);
        let cp_nan = nan_box.closest_point(f64::NAN, 0.5, 0.5);
        assert!(cp_nan.0.is_finite() && cp_nan.1.is_finite() && cp_nan.2.is_finite());
    }

    #[test]
    fn aabb_offset_expand_coord_pose_and_distance_to_aabb() {
        let base = Aabb::new(1.0, 2.0, 3.0, 4.0, 5.0, 6.0);
        let moved = base.offset(0.5, -1.0, 2.5);
        assert_eq!(moved, Aabb::new(1.5, 1.0, 5.5, 4.5, 4.0, 8.5));

        let exp_pos = base.expand_coord(1.0, 2.0, 0.0);
        assert_eq!(exp_pos, Aabb::new(1.0, 2.0, 3.0, 5.0, 7.0, 6.0));
        let exp_neg = base.expand_coord(-1.5, 0.0, -2.0);
        assert_eq!(exp_neg, Aabb::new(-0.5, 2.0, 1.0, 4.0, 5.0, 6.0));

        let loc = Location::new(10.0, 64.0, -5.0, 0.0, 0.0, true);
        let standing = Aabb::from_player_pose(&loc, PLAYER_HEIGHT);
        assert_eq!(standing, Aabb::from_player_location(&loc));
        let crouch = Aabb::from_player_pose(&loc, 1.5);
        assert!((crouch.max_y - crouch.min_y - 1.5).abs() < 1e-12);
        assert!((crouch.max_x - crouch.min_x - 2.0 * PLAYER_HALF_WIDTH).abs() < 1e-12);
        let crawl = Aabb::from_player_pose(&loc, 0.6);
        assert!((crawl.max_y - crawl.min_y - 0.6).abs() < 1e-12);

        // distance_to_aabb: overlapping, touching, 1D/2D/3D separation
        let unit = Aabb::new(0.0, 0.0, 0.0, 1.0, 1.0, 1.0);
        assert_eq!(unit.distance_to_aabb(&Aabb::new(0.5, 0.5, 0.5, 1.5, 1.5, 1.5)), 0.0);
        assert_eq!(unit.distance_to_aabb(&Aabb::new(1.0, 0.0, 0.0, 2.0, 1.0, 1.0)), 0.0);
        assert!((unit.distance_to_aabb(&Aabb::new(4.0, 0.0, 0.0, 5.0, 1.0, 1.0)) - 3.0).abs() < 1e-12);
        assert!((unit.distance_to_aabb(&Aabb::new(4.0, 5.0, 0.0, 5.0, 6.0, 1.0)) - 5.0).abs() < 1e-12);
        let far = Aabb::new(-2.0, -3.0, -3.0, -1.0, -2.0, -2.0); // gaps (1, 2, 2) -> dist 3
        assert!((unit.distance_to_aabb(&far) - 3.0).abs() < 1e-12);
        assert!((far.distance_to_aabb(&unit) - 3.0).abs() < 1e-12);
    }

    #[test]
    fn calculate_xyz_offset_edge_cases() {
        let block = Aabb::new(1.0, 0.0, 1.0, 2.0, 1.0, 2.0);

        // Exact flush boundary on -X face (other.max_x == block.min_x): +X blocked to 0, -X free
        let flush_neg_x = Aabb::new(0.4, 0.0, 1.2, 1.0, 1.8, 1.8);
        assert_eq!(block.calculate_x_offset(&flush_neg_x, 0.5), 0.0);
        assert_eq!(block.calculate_x_offset(&flush_neg_x, -0.5), -0.5);

        // Exact flush boundary on +X face (other.min_x == block.max_x): -X blocked to 0, +X free
        let flush_pos_x = Aabb::new(2.0, 0.0, 1.2, 2.6, 1.8, 1.8);
        assert_eq!(block.calculate_x_offset(&flush_pos_x, -0.5), 0.0);
        assert_eq!(block.calculate_x_offset(&flush_pos_x, 0.5), 0.5);

        // Gap smaller vs larger than movement
        let left = Aabb::new(0.2, 0.0, 1.2, 0.8, 1.8, 1.8);
        assert!((block.calculate_x_offset(&left, 0.5) - 0.2).abs() < 1e-12);
        assert!((block.calculate_x_offset(&left, 0.1) - 0.1).abs() < 1e-12);

        // Non-overlapping perpendicular axes (standing flush on top: other.min_y == block.max_y)
        let on_top = Aabb::new(0.2, 1.0, 1.2, 0.8, 2.8, 1.8);
        assert_eq!(block.calculate_x_offset(&on_top, 1.0), 1.0);
        // Touching flush along Z (other.max_z == block.min_z) must NOT block X
        let beside_z = Aabb::new(0.2, 0.0, 0.4, 0.8, 1.8, 1.0);
        assert_eq!(block.calculate_x_offset(&beside_z, 1.0), 1.0);

        // Already penetrating along X: vanilla returns delta unchanged
        let penetrating = Aabb::new(0.8, 0.0, 1.2, 1.4, 1.8, 1.8);
        assert_eq!(block.calculate_x_offset(&penetrating, 0.5), 0.5);
        assert_eq!(block.calculate_x_offset(&penetrating, -0.5), -0.5);

        // Y offset: flush top/bottom and gap clamping
        let above_flush = Aabb::new(1.2, 1.0, 1.2, 1.8, 2.8, 1.8);
        assert_eq!(block.calculate_y_offset(&above_flush, -0.2), 0.0);
        assert_eq!(block.calculate_y_offset(&above_flush, 0.42), 0.42);
        let above_gap = Aabb::new(1.2, 1.25, 1.2, 1.8, 3.05, 1.8);
        assert!((block.calculate_y_offset(&above_gap, -0.5) - (-0.25)).abs() < 1e-12);
        let below_gap = Aabb::new(1.2, -2.0, 1.2, 1.8, -0.2, 1.8);
        assert!((block.calculate_y_offset(&below_gap, 0.5) - 0.2).abs() < 1e-12);
        let below_flush = Aabb::new(1.2, -1.8, 1.2, 1.8, 0.0, 1.8);
        assert_eq!(block.calculate_y_offset(&below_flush, 0.5), 0.0);
        // Non-overlapping on X does not collide on Y
        let shifted_x = Aabb::new(2.0, 1.0, 1.2, 2.6, 2.8, 1.8);
        assert_eq!(block.calculate_y_offset(&shifted_x, -0.5), -0.5);

        // Z offset: flush north/south, negative/positive gap, non-overlapping perpendicular
        let north_flush = Aabb::new(1.2, 0.0, 0.4, 1.8, 1.8, 1.0);
        assert_eq!(block.calculate_z_offset(&north_flush, 0.4), 0.0);
        assert_eq!(block.calculate_z_offset(&north_flush, -0.4), -0.4);
        let south_gap = Aabb::new(1.2, 0.0, 2.3, 1.8, 1.8, 2.9);
        assert!((block.calculate_z_offset(&south_gap, -0.6) - (-0.3)).abs() < 1e-12);
        assert!((block.calculate_z_offset(&south_gap, -0.1) - (-0.1)).abs() < 1e-12);
        let above_z = Aabb::new(1.2, 1.0, 0.4, 1.8, 2.8, 1.0);
        assert_eq!(block.calculate_z_offset(&above_z, 0.4), 0.4);
    }

    #[test]
    fn resolve_collision_flat_floor_ceiling_and_wall_slide() {
        let floor = Aabb::new(-10.0, -1.0, -10.0, 10.0, 0.0, 10.0);
        let ceiling = Aabb::new(-10.0, 2.0, -10.0, 10.0, 3.0, 10.0);
        let wall_x = Aabb::new(1.0, 0.0, -10.0, 2.0, 3.0, 10.0);

        // 1. Landing on flat floor from y = 0.1
        let falling = Aabb::from_player_location(&Location::new(0.0, 0.1, 0.0, 0.0, 0.0, false));
        let land = resolve_entity_collision(falling, 0.2, -0.3, 0.15, 0.6, false, &[floor]);
        assert!((land.dx - 0.2).abs() < 1e-12);
        assert!((land.dy - (-0.1)).abs() < 1e-12);
        assert!((land.dz - 0.15).abs() < 1e-12);
        assert!(land.collided_y);
        assert!(land.collided_ground);
        assert!(!land.collided_ceiling);
        assert!(!land.collided_horizontally);
        assert!(!land.stepped);
        assert!((land.final_aabb.min_y - 0.0).abs() < 1e-12);

        // 2. Ceiling clamp: player at y = 0.0 (max_y = 1.8) jumps +0.42 under ceiling at y = 2.0
        let standing = Aabb::from_player_location(&Location::new(0.0, 0.0, 0.0, 0.0, 0.0, true));
        let bonk = resolve_entity_collision(standing, 0.0, 0.42, 0.0, 0.6, true, &[floor, ceiling]);
        assert!((bonk.dy - 0.2).abs() < 1e-12);
        assert!(bonk.collided_y);
        assert!(bonk.collided_ceiling);
        assert!(!bonk.collided_ground);
        assert!(!bonk.stepped);
        assert!((bonk.final_aabb.max_y - 2.0).abs() < 1e-12);

        // 3. Wall slide: player at x = 0.6 (max_x = 0.9) moving diagonally (+0.3, -0.0784, +0.4)
        // against wall at x = 1.0 slides cleanly along Z while clamping X to 0.1.
        let near_wall = Aabb::from_player_location(&Location::new(0.6, 0.0, 0.0, 0.0, 0.0, true));
        let slide =
            resolve_entity_collision(near_wall, 0.3, -0.0784, 0.4, 0.6, true, &[floor, wall_x]);
        assert!((slide.dx - 0.1).abs() < 1e-12);
        assert!((slide.dy - 0.0).abs() < 1e-12);
        assert!((slide.dz - 0.4).abs() < 1e-12);
        assert!(slide.collided_x);
        assert!(!slide.collided_z);
        assert!(slide.collided_horizontally);
        assert!(slide.collided_ground);
        assert!(!slide.stepped);
        assert!((slide.final_aabb.max_x - 1.0).abs() < 1e-12);
    }

    #[test]
    fn resolve_collision_step_up_slab_max_step_wall_and_low_ceiling() {
        let floor = Aabb::new(-5.0, -1.0, -5.0, 5.0, 0.0, 5.0);
        let player = Aabb::from_player_location(&Location::new(0.7, 0.0, 0.0, 0.0, 0.0, true));

        // 1. 0.5-block slab step-up
        let slab_half = Aabb::new(1.0, 0.0, -2.0, 2.0, 0.5, 2.0);
        let r_half =
            resolve_entity_collision(player, 0.25, -0.0784, 0.0, 0.6, true, &[floor, slab_half]);
        assert!(r_half.stepped);
        assert!((r_half.dx - 0.25).abs() < 1e-12);
        assert!((r_half.dy - 0.5).abs() < 1e-12);
        assert!((r_half.final_aabb.min_y - 0.5).abs() < 1e-12);
        assert!(!r_half.collided_horizontally);
        assert!(r_half.collided_ground);
        assert!(!r_half.collided_ceiling);

        // 2. Exact 0.6-block max step-up (with orig_dy = 0.0, was_on_ground = true)
        let slab_max = Aabb::new(1.0, 0.0, -2.0, 2.0, 0.6, 2.0);
        let r_max =
            resolve_entity_collision(player, 0.25, 0.0, 0.0, 0.6, true, &[floor, slab_max]);
        assert!(r_max.stepped);
        assert!((r_max.dx - 0.25).abs() < 1e-12);
        assert!((r_max.dy - 0.6).abs() < 1e-12);
        assert!((r_max.final_aabb.min_y - 0.6).abs() < 1e-12);
        assert!(r_max.collided_ground);

        // 3. 0.61-block ledge and 1.0-block wall: blocked, no step
        let ledge_too_tall = Aabb::new(1.0, 0.0, -2.0, 2.0, 0.61, 2.0);
        let r_tall = resolve_entity_collision(
            player,
            0.25,
            -0.0784,
            0.0,
            0.6,
            true,
            &[floor, ledge_too_tall],
        );
        assert!(!r_tall.stepped);
        assert_eq!(r_tall.dx, 0.0);
        assert!(r_tall.collided_x);
        assert!(r_tall.collided_horizontally);

        let full_wall = Aabb::new(1.0, 0.0, -2.0, 2.0, 1.0, 2.0);
        let r_wall =
            resolve_entity_collision(player, 0.25, -0.0784, 0.0, 0.6, true, &[floor, full_wall]);
        assert!(!r_wall.stepped);
        assert_eq!(r_wall.dx, 0.0);
        assert!((r_wall.final_aabb.min_y - 0.0).abs() < 1e-12);
        assert!(r_wall.collided_x);
        assert!(r_wall.collided_horizontally);

        // 4. Mid-air (not on ground and not landing): must NOT step onto 0.5-block slab
        let airborne = Aabb::from_player_location(&Location::new(0.7, 0.05, 0.0, 0.0, 0.0, false));
        let r_air = resolve_entity_collision(airborne, 0.25, 0.0, 0.0, 0.6, false, &[floor, slab_half]);
        assert!(!r_air.stepped);
        assert_eq!(r_air.dx, 0.0);

        // 5. Landing on floor during same tick enables step-up
        let r_land_step =
            resolve_entity_collision(airborne, 0.25, -0.1, 0.0, 0.6, false, &[floor, slab_half]);
        assert!(r_land_step.stepped);
        assert!((r_land_step.dx - 0.25).abs() < 1e-12);
        assert!((r_land_step.final_aabb.min_y - 0.5).abs() < 1e-12);
        assert!(r_land_step.collided_ground);

        // 6. Tight ceiling above a 0.5 slab:
        // (a) Standing (1.8) under y = 2.35 ceiling: rising full 0.6 hits y = 2.35 (max_y = 2.4),
        //     so expanded-footprint Candidate B (up = 0.55) must win and snap down to y = 0.5.
        let low_ceiling = Aabb::new(1.0, 2.35, -2.0, 2.0, 3.35, 2.0);
        let r_tight = resolve_entity_collision(
            player,
            0.25,
            -0.0784,
            0.0,
            0.6,
            true,
            &[floor, slab_half, low_ceiling],
        );
        assert!(r_tight.stepped);
        assert!((r_tight.dx - 0.25).abs() < 1e-12);
        assert!((r_tight.dy - 0.5).abs() < 1e-12);
        assert!((r_tight.final_aabb.min_y - 0.5).abs() < 1e-12);

        // (b) 1.14+ crouch pose (1.5) under exact y = 2.0 ceiling (exact 1.5 headroom on 0.5 slab):
        //     rising full 0.6 hits y = 2.0 (max_y = 2.1), so Candidate B (up = 0.5 exact) wins.
        let crouch_player =
            Aabb::from_player_pose(&Location::new(0.7, 0.0, 0.0, 0.0, 0.0, true), 1.5);
        let exact_ceiling = Aabb::new(1.0, 2.0, -2.0, 2.0, 3.0, 2.0);
        let r_crouch_tight = resolve_entity_collision_versioned(
            crouch_player,
            0.25,
            -0.0784,
            0.0,
            0.6,
            true,
            &[floor, slab_half, exact_ceiling],
            477,
        );
        assert!(r_crouch_tight.stepped);
        assert!((r_crouch_tight.dx - 0.25).abs() < 1e-12);
        assert!((r_crouch_tight.dy - 0.5).abs() < 1e-12);
        assert!((r_crouch_tight.final_aabb.max_y - 2.0).abs() < 1e-12);
    }

    #[test]
    fn resolve_collision_corner_diagonal_slide_and_protocol_differences() {
        // Player at origin [-0.3, 0.3] x [0, 1.8] x [-0.3, 0.3], corner pillar at [0.4, 1.4] x [0, 2] x [0.4, 1.4].
        let player = Aabb::from_player_location(&Location::new(0.0, 0.0, 0.0, 0.0, 0.0, true));
        let corner = Aabb::new(0.4, 0.0, 0.4, 1.4, 2.0, 1.4);

        // |dz| (0.5) > |dx| (0.2):
        // - MC 1.8.9 (47): sweeps X first (passes x = 0.2), then Z stops at 0.1
        let r_18 = resolve_entity_collision_versioned(player, 0.2, 0.0, 0.5, 0.0, true, &[corner], 47);
        assert!((r_18.dx - 0.2).abs() < 1e-12);
        assert!((r_18.dz - 0.1).abs() < 1e-12);
        assert!(!r_18.collided_x);
        assert!(r_18.collided_z);
        assert!(r_18.collided_horizontally);

        // - MC 1.14+ (477): sweeps Z first (passes z = 0.5), then X stops at 0.1
        let r_114 =
            resolve_entity_collision_versioned(player, 0.2, 0.0, 0.5, 0.0, true, &[corner], 477);
        assert!((r_114.dx - 0.1).abs() < 1e-12);
        assert!((r_114.dz - 0.5).abs() < 1e-12);
        assert!(r_114.collided_x);
        assert!(!r_114.collided_z);
        assert!(r_114.collided_horizontally);

        // |dx| (0.5) > |dz| (0.2): both 1.8.9 and 1.14+ sweep X first -> dx = 0.5, dz = 0.1
        let r_114_x =
            resolve_entity_collision_versioned(player, 0.5, 0.0, 0.2, 0.0, true, &[corner], 477);
        assert!((r_114_x.dx - 0.5).abs() < 1e-12);
        assert!((r_114_x.dz - 0.1).abs() < 1e-12);
        assert!(!r_114_x.collided_x);
        assert!(r_114_x.collided_z);

        // 1.8.9 step-snap vs 1.14+ jump-step preservation over a 0.25-tall obstacle with orig_dy = 0.42
        let floor = Aabb::new(-2.0, -1.0, -2.0, 2.0, 0.0, 2.0);
        let snow = Aabb::new(1.0, 0.0, -2.0, 2.0, 0.25, 2.0);
        let at_edge = Aabb::from_player_location(&Location::new(0.7, 0.0, 0.0, 0.0, 0.0, true));
        // Normal pass with orig_dy = 0.15 hits the 0.25 snow, triggering step-up:
        let snap_18 = resolve_entity_collision_versioned(
            at_edge,
            0.25,
            0.15,
            0.0,
            0.6,
            true,
            &[floor, snow],
            47,
        );
        assert!(snap_18.stepped);
        assert!((snap_18.dy - 0.25).abs() < 1e-12);
        assert!(!snap_18.collided_ceiling);

        // Stepping over a narrow curb into a drop-off on 1.14+ preserves downward gravity orig_dy
        let curb = Aabb::new(1.0, 0.0, -2.0, 1.05, 0.3, 2.0);
        let drop_floor = Aabb::new(-2.0, -1.0, -2.0, 1.0, 0.0, 2.0);
        let off_cliff_114 = resolve_entity_collision_versioned(
            at_edge,
            0.8,
            -0.0784,
            0.0,
            0.6,
            true,
            &[drop_floor, curb],
            477,
        );
        assert!(off_cliff_114.stepped);
        assert!((off_cliff_114.dy - (-0.0784)).abs() < 1e-12);
        assert!(!off_cliff_114.collided_ground);
    }

    #[test]
    fn ray_distance_and_ray_hit_face_all_six_faces_interior_and_misses() {
        let cube = Aabb::new(0.0, 0.0, 0.0, 1.0, 1.0, 1.0);

        // All 6 faces: 0=-Y, 1=+Y, 2=-Z, 3=+Z, 4=-X, 5=+X
        let cases = [
            ((0.5, -2.0, 0.5), (0.0, 1.0, 0.0), 2.0, 0u8),  // Bottom (-Y)
            ((0.5, 3.5, 0.5), (0.0, -1.0, 0.0), 2.5, 1u8),  // Top (+Y)
            ((0.5, 0.5, -1.5), (0.0, 0.0, 1.0), 1.5, 2u8),  // North (-Z)
            ((0.5, 0.5, 4.0), (0.0, 0.0, -1.0), 3.0, 3u8),  // South (+Z)
            ((-3.0, 0.5, 0.5), (1.0, 0.0, 0.0), 3.0, 4u8),  // West (-X)
            ((2.25, 0.5, 0.5), (-1.0, 0.0, 0.0), 1.25, 5u8), // East (+X)
        ];
        for (origin, dir, expected_t, expected_face) in cases {
            let hit = cube.ray_hit_face(origin, dir, 10.0);
            assert!(hit.is_some(), "expected hit on face {expected_face}");
            let (t, face) = hit.unwrap();
            assert!((t - expected_t).abs() < 1e-12, "face {expected_face}: got t={t}");
            assert_eq!(face, expected_face);

            let dist = cube.ray_distance(origin, dir, 10.0);
            assert!((dist.unwrap() - expected_t).abs() < 1e-12);
        }

        // Diagonal ray hitting West (-X) face at x = 0: origin (-1.0, 0.25, 0.5), dir (1.0, 0.5, 0.0) -> t = 1.0, y = 0.75
        let diag = cube.ray_hit_face((-1.0, 0.25, 0.5), (1.0, 0.5, 0.0), 5.0).unwrap();
        assert!((diag.0 - 1.0).abs() < 1e-12);
        assert_eq!(diag.1, 4);

        // Origin strictly inside AABB returns Some(0.0) with valid face 0..=5
        assert_eq!(cube.ray_distance((0.5, 0.5, 0.5), (0.0, 0.0, 1.0), 5.0), Some(0.0));
        let (inside_t, inside_face) = cube.ray_hit_face((0.5, 0.5, 0.5), (0.0, 0.0, 1.0), 5.0).unwrap();
        assert_eq!(inside_t, 0.0);
        assert!(inside_face <= 5);

        // Origin inside AABB with zero direction vector still returns Some(0.0)
        assert_eq!(cube.ray_distance((0.5, 0.9, 0.5), (0.0, 0.0, 0.0), 0.0), Some(0.0));
        let (zero_t, zero_face) = cube.ray_hit_face((0.5, 0.9, 0.5), (0.0, 0.0, 0.0), 0.0).unwrap();
        assert_eq!(zero_t, 0.0);
        assert_eq!(zero_face, 1); // closest to +Y Top face

        // Origin flush on -X face pointing in -> Some((0.0, 4))
        assert_eq!(cube.ray_hit_face((0.0, 0.5, 0.5), (1.0, 0.0, 0.0), 5.0), Some((0.0, 4)));

        // Misses: pointing away, parallel outside, beyond max_t, zero dir outside, bad inputs
        assert_eq!(cube.ray_hit_face((0.5, 0.5, -2.0), (0.0, 0.0, -1.0), 10.0), None);
        assert_eq!(cube.ray_hit_face((2.0, 0.5, -2.0), (0.0, 0.0, 1.0), 10.0), None);
        assert_eq!(cube.ray_hit_face((0.5, 0.5, -2.0), (0.0, 0.0, 1.0), 1.99), None);
        assert_eq!(cube.ray_distance((2.0, 0.5, 0.5), (0.0, 0.0, 0.0), 10.0), None);
        assert_eq!(cube.ray_distance((0.5, 0.5, -2.0), (0.0, 0.0, 1.0), -1.0), None);
        assert_eq!(cube.ray_distance((f64::NAN, 0.5, -2.0), (0.0, 0.0, 1.0), 10.0), None);
        assert_eq!(cube.ray_distance((0.5, 0.5, -2.0), (0.0, f64::INFINITY, 1.0), 10.0), None);
        assert_eq!(cube.ray_distance((0.5, 0.5, -2.0), (0.0, 0.0, 1.0), f64::INFINITY), None);
        let inverted = Aabb::new(2.0, 0.0, 0.0, 1.0, 1.0, 1.0);
        assert_eq!(inverted.ray_hit_face((0.0, 0.5, 0.5), (1.0, 0.0, 0.0), 10.0), None);
    }
}
