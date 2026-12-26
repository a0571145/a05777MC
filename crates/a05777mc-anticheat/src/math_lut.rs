//! Clean-room dual-branch Minecraft trigonometric lookup tables (`AGPL-3.0-only`).
//!
//! Provides exact client-side sine/cosine table emulation for both:
//! - **Vanilla `1.8.9`–`1.21+` `MathHelper`**: 65,536-entry `f32` LUT (`2^16` bins).
//! - **OptiFine `1.8.9` HD U `FastMath`**: 4,096-entry `f32` LUT (`2^12` bins).
//!
//! Pure `std` implementation with static [`OnceLock`] backing arrays and zero heap
//! allocations on both initialization and lookup hot paths.

use std::sync::OnceLock;

/// Number of entries in the vanilla Minecraft `MathHelper` sine lookup table (`2^16`).
const VANILLA_TABLE_LEN: usize = 65_536;
/// Bitmask for indexing into the 65,536-entry vanilla sine lookup table.
const VANILLA_TABLE_MASK: usize = VANILLA_TABLE_LEN - 1;
/// Vanilla radians-to-index scale factor (`65536 / (2 * PI)` as `f32`).
const VANILLA_RAD_TO_INDEX: f32 = 10430.378_f32;
/// Quarter-turn cosine phase offset in vanilla table bins (`65536 / 4`).
const VANILLA_COS_OFFSET: f32 = 16384.0_f32;

/// Number of entries in the OptiFine 1.8.9 HD U `FastMath` sine lookup table (`2^12`).
const FAST_TABLE_LEN: usize = 4_096;
/// Bitmask for indexing into the 4,096-entry OptiFine `FastMath` sine lookup table.
const FAST_TABLE_MASK: usize = FAST_TABLE_LEN - 1;
/// OptiFine `FastMath` radians-to-index scale factor (`4096 / (2 * PI)` as `f32`).
const FAST_RAD_TO_INDEX: f32 = 651.8986_f32;
/// Quarter-turn cosine phase offset in OptiFine `FastMath` table bins (`4096 / 4`).
const FAST_COS_OFFSET: f32 = 1024.0_f32;

/// Degrees-to-radians `f32` multiplier matching `(float)(deg * Math.PI / 180.0F)`.
const DEG_TO_RAD_F32: f32 = std::f32::consts::PI / 180.0_f32;

static VANILLA_SIN: OnceLock<[f32; VANILLA_TABLE_LEN]> = OnceLock::new();
static FAST_SIN: OnceLock<[f32; FAST_TABLE_LEN]> = OnceLock::new();

/// Selects which client trigonometric lookup table branch to emulate during movement
/// prediction and rotation-vector projection.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum TrigMode {
    /// Vanilla `1.8.9`–`1.21+` 65,536-entry `MathHelper` sine LUT.
    #[default]
    Vanilla,
    /// OptiFine `1.8.9` HD U 4,096-entry `FastMath` sine LUT.
    OptiFineFastMath,
}

#[inline]
fn vanilla_table() -> &'static [f32; VANILLA_TABLE_LEN] {
    VANILLA_SIN.get_or_init(|| {
        let mut table = [0.0_f32; VANILLA_TABLE_LEN];
        let mut i = 0usize;
        while i < VANILLA_TABLE_LEN {
            table[i] = ((i as f64) * std::f64::consts::TAU / (VANILLA_TABLE_LEN as f64)).sin() as f32;
            i += 1;
        }
        table
    })
}

#[inline]
fn fast_table() -> &'static [f32; FAST_TABLE_LEN] {
    FAST_SIN.get_or_init(|| {
        let mut table = [0.0_f32; FAST_TABLE_LEN];
        let mut i = 0usize;
        while i < FAST_TABLE_LEN {
            table[i] = ((i as f64) * std::f64::consts::TAU / (FAST_TABLE_LEN as f64)).sin() as f32;
            i += 1;
        }
        table
    })
}

/// Evaluates vanilla Minecraft `MathHelper.sin(rad)` using the 65,536-entry `f32` LUT.
///
/// Returns `0.0` for non-finite (`NaN`/`Inf`) or overflowing inputs.
#[inline]
pub fn vanilla_sin_rad(rad: f32) -> f64 {
    if !rad.is_finite() {
        return 0.0;
    }
    let scaled = rad * VANILLA_RAD_TO_INDEX;
    if !scaled.is_finite() {
        return 0.0;
    }
    let idx = (scaled as i32 as usize) & VANILLA_TABLE_MASK;
    f64::from(vanilla_table()[idx])
}

/// Evaluates vanilla Minecraft `MathHelper.cos(rad)` using the 65,536-entry `f32` LUT.
///
/// Returns `0.0` for non-finite (`NaN`/`Inf`) or overflowing inputs.
#[inline]
pub fn vanilla_cos_rad(rad: f32) -> f64 {
    if !rad.is_finite() {
        return 0.0;
    }
    let scaled = rad * VANILLA_RAD_TO_INDEX + VANILLA_COS_OFFSET;
    if !scaled.is_finite() {
        return 0.0;
    }
    let idx = (scaled as i32 as usize) & VANILLA_TABLE_MASK;
    f64::from(vanilla_table()[idx])
}

/// Evaluates OptiFine `1.8.9` HD U `FastMath` `sin(rad)` using the 4,096-entry `f32` LUT.
///
/// Returns `0.0` for non-finite (`NaN`/`Inf`) or overflowing inputs.
#[inline]
pub fn fast_sin_rad(rad: f32) -> f64 {
    if !rad.is_finite() {
        return 0.0;
    }
    let scaled = rad * FAST_RAD_TO_INDEX;
    if !scaled.is_finite() {
        return 0.0;
    }
    let idx = (scaled as i32 as usize) & FAST_TABLE_MASK;
    f64::from(fast_table()[idx])
}

/// Evaluates OptiFine `1.8.9` HD U `FastMath` `cos(rad)` using the 4,096-entry `f32` LUT.
///
/// Returns `0.0` for non-finite (`NaN`/`Inf`) or overflowing inputs.
#[inline]
pub fn fast_cos_rad(rad: f32) -> f64 {
    if !rad.is_finite() {
        return 0.0;
    }
    let scaled = rad * FAST_RAD_TO_INDEX + FAST_COS_OFFSET;
    if !scaled.is_finite() {
        return 0.0;
    }
    let idx = (scaled as i32 as usize) & FAST_TABLE_MASK;
    f64::from(fast_table()[idx])
}

impl TrigMode {
    /// Evaluates `sin(rad)` under the selected client trig mode.
    #[inline]
    pub fn sin_rad(self, rad: f32) -> f64 {
        match self {
            Self::Vanilla => vanilla_sin_rad(rad),
            Self::OptiFineFastMath => fast_sin_rad(rad),
        }
    }

    /// Evaluates `cos(rad)` under the selected client trig mode.
    #[inline]
    pub fn cos_rad(self, rad: f32) -> f64 {
        match self {
            Self::Vanilla => vanilla_cos_rad(rad),
            Self::OptiFineFastMath => fast_cos_rad(rad),
        }
    }

    /// Evaluates `sin(deg)` by converting degrees to `f32` radians matching Java
    /// `(float)(yaw * Math.PI / 180.0F)`.
    #[inline]
    pub fn sin_deg(self, deg: f32) -> f64 {
        let rad = deg * DEG_TO_RAD_F32;
        self.sin_rad(rad)
    }

    /// Evaluates `cos(deg)` by converting degrees to `f32` radians matching Java
    /// `(float)(yaw * Math.PI / 180.0F)`.
    #[inline]
    pub fn cos_deg(self, deg: f32) -> f64 {
        let rad = deg * DEG_TO_RAD_F32;
        self.cos_rad(rad)
    }

    /// Evaluates `(sin(deg), cos(deg))` using a single `f32` degree-to-radian conversion.
    #[inline]
    pub fn sin_cos_deg(self, deg: f32) -> (f64, f64) {
        let rad = deg * DEG_TO_RAD_F32;
        (self.sin_rad(rad), self.cos_rad(rad))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_mode_is_vanilla() {
        assert_eq!(TrigMode::default(), TrigMode::Vanilla);
    }

    #[test]
    fn cardinal_angles_vanilla_and_fastmath() {
        let cases: &[(f32, f64, f64)] = &[
            (0.0, 0.0, 1.0),
            (90.0, 1.0, 0.0),
            (180.0, 0.0, -1.0),
            (270.0, -1.0, 0.0),
            (-90.0, -1.0, 0.0),
            (360.0, 0.0, 1.0),
            (720.0, 0.0, 1.0),
            (-180.0, 0.0, -1.0),
            (-270.0, 1.0, 0.0),
            (-360.0, 0.0, 1.0),
        ];

        for &(deg, exp_sin, exp_cos) in cases {
            let (vs, vc) = TrigMode::Vanilla.sin_cos_deg(deg);
            assert!(
                (vs - exp_sin).abs() <= 1.1e-4,
                "Vanilla sin({deg}°) = {vs}, expected {exp_sin}"
            );
            assert!(
                (vc - exp_cos).abs() <= 1.1e-4,
                "Vanilla cos({deg}°) = {vc}, expected {exp_cos}"
            );
            assert_eq!(vs, TrigMode::Vanilla.sin_deg(deg));
            assert_eq!(vc, TrigMode::Vanilla.cos_deg(deg));

            let (fs, fc) = TrigMode::OptiFineFastMath.sin_cos_deg(deg);
            assert!(
                (fs - exp_sin).abs() <= 1.6e-3,
                "FastMath sin({deg}°) = {fs}, expected {exp_sin}"
            );
            assert!(
                (fc - exp_cos).abs() <= 1.6e-3,
                "FastMath cos({deg}°) = {fc}, expected {exp_cos}"
            );
            assert_eq!(fs, TrigMode::OptiFineFastMath.sin_deg(deg));
            assert_eq!(fc, TrigMode::OptiFineFastMath.cos_deg(deg));
        }
    }

    #[test]
    fn max_error_across_full_sweep() {
        let mut max_vanilla_err = 0.0_f64;
        let mut max_fast_err = 0.0_f64;

        // Sweep -720°..=+720° in 0.05° increments (28,801 angles)
        let steps = 28_800;
        for step in 0..=steps {
            let deg = -720.0_f32 + (step as f32) * 0.05_f32;
            let rad_f32 = deg * DEG_TO_RAD_F32;
            let rad_f64 = f64::from(rad_f32);
            let ref_sin = rad_f64.sin();
            let ref_cos = rad_f64.cos();

            let vs_err = (TrigMode::Vanilla.sin_rad(rad_f32) - ref_sin).abs();
            let vc_err = (TrigMode::Vanilla.cos_rad(rad_f32) - ref_cos).abs();
            max_vanilla_err = max_vanilla_err.max(vs_err).max(vc_err);

            let fs_err = (TrigMode::OptiFineFastMath.sin_rad(rad_f32) - ref_sin).abs();
            let fc_err = (TrigMode::OptiFineFastMath.cos_rad(rad_f32) - ref_cos).abs();
            max_fast_err = max_fast_err.max(fs_err).max(fc_err);
        }

        assert!(
            max_vanilla_err <= 1.1e-4,
            "Vanilla LUT max error {max_vanilla_err:.6e} exceeded 1.1e-4"
        );
        assert!(
            max_fast_err <= 1.6e-3,
            "FastMath LUT max error {max_fast_err:.6e} exceeded 1.6e-3"
        );
    }

    #[test]
    fn negative_angles_wrap_cleanly() {
        for deg_i in -1080..=0 {
            let deg = deg_i as f32 + 0.37_f32;
            let rad = deg * DEG_TO_RAD_F32;
            let exact_sin = f64::from(rad).sin();
            let exact_cos = f64::from(rad).cos();

            assert!((vanilla_sin_rad(rad) - exact_sin).abs() <= 1.1e-4);
            assert!((vanilla_cos_rad(rad) - exact_cos).abs() <= 1.1e-4);
            assert!((fast_sin_rad(rad) - exact_sin).abs() <= 1.6e-3);
            assert!((fast_cos_rad(rad) - exact_cos).abs() <= 1.6e-3);
        }
    }

    #[test]
    fn non_finite_and_extreme_inputs_are_safe() {
        let bad_inputs = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            f32::MIN,
        ];
        for &x in &bad_inputs {
            for mode in [TrigMode::Vanilla, TrigMode::OptiFineFastMath] {
                assert_eq!(mode.sin_rad(x), 0.0);
                assert_eq!(mode.cos_rad(x), 0.0);
                assert_eq!(mode.sin_deg(x), 0.0);
                assert_eq!(mode.cos_deg(x), 0.0);
                assert_eq!(mode.sin_cos_deg(x), (0.0, 0.0));
            }
        }
    }

    #[test]
    fn vanilla_and_fastmath_distinguishable_off_cardinal() {
        // At 45.123°, 4096-bin FastMath quantization differs noticeably from 65536-bin Vanilla.
        let mut max_diff = 0.0_f64;
        for i in 1..360 {
            let deg = (i as f32) + 0.123_f32;
            let diff = (TrigMode::Vanilla.sin_deg(deg) - TrigMode::OptiFineFastMath.sin_deg(deg)).abs();
            max_diff = max_diff.max(diff);
        }
        assert!(
            max_diff > 5.0e-4,
            "Expected Vanilla and FastMath LUTs to diverge by > 5e-4, got {max_diff:.6e}"
        );
    }
}
