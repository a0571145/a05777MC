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
}
