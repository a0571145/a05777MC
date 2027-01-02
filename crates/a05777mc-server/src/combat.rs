//! Authentic Minecraft 1.8.9 PvP combat, damage reduction, hurt invulnerability frames,
//! two-stage knockback, fall damage, projectile/arrow damage, and potion effect helpers.

use a05777mc_nbt::{from_bytes, from_network_bytes, read_named_compound, read_nameless_compound, NbtCompound};
use a05777mc_plugin::DamageCause;
use a05777mc_types::{ItemStack, Location, Slot};
use std::io::Cursor;

/// Per-player hurt invulnerability frame state (20 Hz countdown, 10-tick / 500ms i-frame window).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct HurtFrameState {
    /// Starts at `20` on a full hit and decrements by `1` every tick.
    /// While `hurt_resistant_ticks > 10` (first 10 ticks = 500ms), only strictly larger hits deal
    /// differential damage (`damage - last_damage`) without knockback or hurt FX.
    pub hurt_resistant_ticks: u8,
    /// Largest hit damage applied during the active i-frame window.
    pub last_damage: f32,
}

impl HurtFrameState {
    /// Decrements `hurt_resistant_ticks` by one server tick, resetting `last_damage` at zero.
    pub fn tick(&mut self) {
        if self.hurt_resistant_ticks > 0 {
            self.hurt_resistant_ticks -= 1;
            if self.hurt_resistant_ticks == 0 {
                self.last_damage = 0.0;
            }
        }
    }

    /// Clears all hurt invulnerability frames (e.g. on death/respawn).
    pub fn reset(&mut self) {
        self.hurt_resistant_ticks = 0;
        self.last_damage = 0.0;
    }
}

/// Outcome of checking hurt invulnerability frames before applying damage/knockback/FX.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum HurtFrameDecision {
    /// Hit is ignored during active i-frames (`damage <= last_damage`) or invalid non-positive damage.
    Rejected,
    /// Hit exceeds `last_damage` during active i-frames: apply differential damage only,
    /// do NOT apply knockback, do NOT play hurt FX, and do NOT reset `hurt_resistant_ticks`.
    Differential { applied_damage: f32 },
    /// Normal hit outside i-frames (or `DamageCause::Void`): apply full damage, knockback, and hurt FX.
    Full { applied_damage: f32 },
}

/// Read-only preview of [`evaluate_hurt_frames`] without mutating `state`.
pub fn peek_hurt_frames(
    state: &HurtFrameState,
    damage: f32,
    cause: DamageCause,
) -> HurtFrameDecision {
    peek_hurt_frames_with_max(state, damage, cause, 20)
}

/// Read-only preview of [`evaluate_hurt_frames_with_max`] without mutating `state`.
pub fn peek_hurt_frames_with_max(
    state: &HurtFrameState,
    damage: f32,
    cause: DamageCause,
    max_no_damage_ticks: i32,
) -> HurtFrameDecision {
    let mut copy = *state;
    evaluate_hurt_frames_with_max(&mut copy, damage, cause, max_no_damage_ticks)
}

/// Evaluates and updates 1.8.9 hurt invulnerability frames for an incoming hit using the vanilla
/// 20-tick (`10`-tick active i-frame window) maximum.
///
/// `DamageCause::Void` is always exempt from i-frames.
pub fn evaluate_hurt_frames(
    state: &mut HurtFrameState,
    damage: f32,
    cause: DamageCause,
) -> HurtFrameDecision {
    evaluate_hurt_frames_with_max(state, damage, cause, 20)
}

/// Evaluates and updates hurt invulnerability frames for an incoming hit with a configurable
/// `max_no_damage_ticks` (clamped to `0..=200`, default vanilla `20` -> `half = 10`; Combo `4` ->
/// `half = 2`, allowing hits every 2 ticks).
///
/// `DamageCause::Void` is always exempt from i-frames.
pub fn evaluate_hurt_frames_with_max(
    state: &mut HurtFrameState,
    damage: f32,
    cause: DamageCause,
    max_no_damage_ticks: i32,
) -> HurtFrameDecision {
    if !damage.is_finite() || damage <= 0.0 {
        return HurtFrameDecision::Rejected;
    }
    if cause == DamageCause::Void {
        return HurtFrameDecision::Full {
            applied_damage: damage,
        };
    }
    let max_ticks = max_no_damage_ticks.clamp(0, 200) as u8;
    let half = max_ticks / 2;
    if state.hurt_resistant_ticks > half {
        if damage <= state.last_damage {
            HurtFrameDecision::Rejected
        } else {
            let diff = damage - state.last_damage;
            state.last_damage = damage;
            HurtFrameDecision::Differential {
                applied_damage: diff,
            }
        }
    } else {
        state.hurt_resistant_ticks = max_ticks;
        state.last_damage = damage;
        HurtFrameDecision::Full {
            applied_damage: damage,
        }
    }
}

/// Parses an [`ItemStack`]'s raw NBT bytes into a root [`NbtCompound`] via `a05777mc-nbt`,
/// accepting both Named NBT (`0x0A 0x00 0x00 ...`) and Network NBT (`0x0A ...`).
pub fn parse_item_nbt(item: &ItemStack) -> Option<NbtCompound> {
    let bytes = item.nbt_bytes.as_deref()?;
    if bytes.is_empty() || (bytes.len() == 2 && bytes[0] == 0x0A && bytes[1] == 0x00) {
        return None;
    }
    let mut named_cursor = Cursor::new(bytes);
    if let Ok((_, compound)) = read_named_compound(&mut named_cursor) {
        if named_cursor.position() as usize == bytes.len() {
            return Some(compound);
        }
    }
    let mut net_cursor = Cursor::new(bytes);
    if let Ok(compound) = read_nameless_compound(&mut net_cursor) {
        if net_cursor.position() as usize == bytes.len() {
            return Some(compound);
        }
    }
    from_bytes(bytes)
        .map(|(_, c)| c)
        .or_else(|_| from_network_bytes(bytes))
        .ok()
}

/// Parses Minecraft 1.8.9 `ench` NBT tag list into `(enchant_id, level)` pairs using `a05777mc-nbt`.
pub fn parse_item_enchants(item: &ItemStack) -> Vec<(i16, i16)> {
    let Some(root) = parse_item_nbt(item) else {
        return Vec::new();
    };
    let Some(list) = root.get_list("ench") else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        if let Some(compound) = entry.as_compound() {
            let id = compound
                .get_short("id")
                .or_else(|| compound.get_int("id").map(|v| v as i16))
                .or_else(|| compound.get_byte("id").map(i16::from));
            let lvl = compound
                .get_short("lvl")
                .or_else(|| compound.get_int("lvl").map(|v| v as i16))
                .or_else(|| compound.get_byte("lvl").map(i16::from))
                .unwrap_or(1);
            if let Some(eid) = id {
                out.push((eid, lvl));
            }
        }
    }
    out
}

/// Returns the maximum level (`0` if absent) of `enchant_id` on `item`.
pub fn enchant_level(item: Option<&ItemStack>, enchant_id: i16) -> u8 {
    let Some(stack) = item else {
        return 0;
    };
    if stack.is_empty() {
        return 0;
    }
    parse_item_enchants(stack)
        .into_iter()
        .filter(|&(id, _)| id == enchant_id)
        .map(|(_, lvl)| lvl.clamp(0, 255) as u8)
        .max()
        .unwrap_or(0)
}

/// Extracts `(sharpness_level, knockback_level)` from a melee weapon in a single NBT parse.
pub fn melee_weapon_enchants(item: Option<&ItemStack>) -> (u8, u8) {
    let (sharpness, knockback, _) = melee_weapon_enchants_full(item);
    (sharpness, knockback)
}

/// Extracts `(sharpness_level, knockback_level, fire_aspect_level)` from a melee weapon in a
/// single NBT parse (`16` = Sharpness, `19` = Knockback, `20` = Fire Aspect).
pub fn melee_weapon_enchants_full(item: Option<&ItemStack>) -> (u8, u8, u8) {
    let Some(stack) = item else {
        return (0, 0, 0);
    };
    if stack.is_empty() || stack.nbt_bytes.is_none() {
        return (0, 0, 0);
    }
    let mut sharpness = 0u8;
    let mut knockback = 0u8;
    let mut fire_aspect = 0u8;
    for (id, raw_lvl) in parse_item_enchants(stack) {
        let lvl = raw_lvl.clamp(0, 255) as u8;
        match id {
            16 => sharpness = sharpness.max(lvl),
            19 => knockback = knockback.max(lvl),
            20 => fire_aspect = fire_aspect.max(lvl),
            _ => {}
        }
    }
    (sharpness, knockback, fire_aspect)
}

/// Extracts `(power_level, punch_level, has_infinity)` from a bow in a single NBT parse.
pub fn bow_enchants(item: Option<&ItemStack>) -> (u8, u8, bool) {
    let (power, punch, _, infinity) = bow_enchants_full(item);
    (power, punch, infinity)
}

/// Extracts `(power_level, punch_level, has_flame, has_infinity)` from a bow in a single NBT parse
/// (`48` = Power, `49` = Punch, `50` = Flame, `51` = Infinity).
pub fn bow_enchants_full(item: Option<&ItemStack>) -> (u8, u8, bool, bool) {
    let Some(stack) = item else {
        return (0, 0, false, false);
    };
    if stack.is_empty() || stack.nbt_bytes.is_none() {
        return (0, 0, false, false);
    }
    let mut power = 0u8;
    let mut punch = 0u8;
    let mut flame = false;
    let mut infinity = false;
    for (id, raw_lvl) in parse_item_enchants(stack) {
        let lvl = raw_lvl.clamp(0, 255) as u8;
        match id {
            48 => power = power.max(lvl),
            49 => punch = punch.max(lvl),
            50 if lvl > 0 => flame = true,
            51 if lvl > 0 => infinity = true,
            _ => {}
        }
    }
    (power, punch, flame, infinity)
}

/// Authentic Minecraft 1.8.9 base melee weapon/tool damage table (fist = `1.0`).
pub const fn base_weapon_damage(item_id: i16) -> f32 {
    match item_id {
        // Swords
        268 | 283 => 5.0, // Wood / Gold sword
        272 => 6.0,       // Stone sword
        267 => 7.0,       // Iron sword
        276 => 8.0,       // Diamond sword
        // Axes
        271 | 286 => 4.0, // Wood / Gold axe
        275 => 5.0,       // Stone axe
        258 => 6.0,       // Iron axe
        279 => 7.0,       // Diamond axe
        // Pickaxes
        270 | 285 => 3.0, // Wood / Gold pickaxe
        274 => 4.0,       // Stone pickaxe
        257 => 5.0,       // Iron pickaxe
        278 => 6.0,       // Diamond pickaxe
        // Shovels
        269 | 284 => 2.0, // Wood / Gold shovel
        273 => 3.0,       // Stone shovel
        256 => 4.0,       // Iron shovel
        277 => 5.0,       // Diamond shovel
        _ => 1.0,
    }
}

/// Vanilla Minecraft 1.8.9 maximum durability for each wearable armor piece (`298..=317`).
pub const fn armor_max_durability(item_id: i16) -> Option<i16> {
    match item_id {
        // Leather (298..=301)
        298 => Some(55),
        299 => Some(80),
        300 => Some(75),
        301 => Some(65),
        // Chain (302..=305)
        302 => Some(165),
        303 => Some(240),
        304 => Some(225),
        305 => Some(195),
        // Iron (306..=309)
        306 => Some(165),
        307 => Some(240),
        308 => Some(225),
        309 => Some(195),
        // Diamond (310..=313)
        310 => Some(363),
        311 => Some(528),
        312 => Some(495),
        313 => Some(429),
        // Gold (314..=317)
        314 => Some(77),
        315 => Some(112),
        316 => Some(105),
        317 => Some(91),
        _ => None,
    }
}

/// Computes vanilla 1.8.9 armor durability points lost for `wear` raw durability points on an
/// armor piece with Unbreaking (`34`) level `unbreaking_level`.
///
/// Each point ignores damage with probability `0.4 * (1.0 - 1.0 / (unb_lvl + 1))`,
/// i.e., takes damage with probability `0.6 + 0.4 / (unb_lvl + 1)`.
pub fn roll_armor_durability_loss(wear: i16, unbreaking_level: u8, rng: &mut impl rand::Rng) -> i16 {
    if wear <= 0 {
        return 0;
    }
    if unbreaking_level == 0 {
        return wear;
    }
    let take_prob = 0.6_f64 + 0.4_f64 / (f64::from(unbreaking_level) + 1.0);
    let mut loss = 0i16;
    for _ in 0..wear {
        if rng.gen::<f64>() < take_prob {
            loss = loss.saturating_add(1);
        }
    }
    loss
}

/// Vanilla Minecraft 1.8.9 armor defense points for an individual armor item (`0..=8`).
pub const fn armor_defense_points(item_id: i16) -> u8 {
    match item_id {
        // Leather: 1 / 3 / 2 / 1 (total 7)
        298 => 1,
        299 => 3,
        300 => 2,
        301 => 1,
        // Chainmail: 2 / 5 / 4 / 1 (total 12)
        302 => 2,
        303 => 5,
        304 => 4,
        305 => 1,
        // Iron: 2 / 6 / 5 / 2 (total 15)
        306 => 2,
        307 => 6,
        308 => 5,
        309 => 2,
        // Diamond: 3 / 8 / 6 / 3 (total 20)
        310 => 3,
        311 => 8,
        312 => 6,
        313 => 3,
        // Gold: 2 / 5 / 3 / 1 (total 11)
        314 => 2,
        315 => 5,
        316 => 3,
        317 => 1,
        _ => 0,
    }
}

/// Computes total capped (`<= 20`) armor defense points across armor slots `5..=8`.
pub fn total_armor_points(armor_slots: &[Slot; 4]) -> u8 {
    let sum: u32 = armor_slots
        .iter()
        .filter_map(|slot| slot.as_ref())
        .filter(|item| !item.is_empty())
        .map(|item| u32::from(armor_defense_points(item.item_id)))
        .sum();
    sum.min(20) as u8
}

/// Computes capped (`<= 20`) Enchantment Protection Factor (EPF) across armor slots `5..=8`
/// for `cause`.
pub fn compute_protection_epf(armor_slots: &[Slot; 4], cause: DamageCause) -> u8 {
    if cause == DamageCause::Void {
        return 0;
    }
    let mut epf: u32 = 0;
    for slot in armor_slots {
        let Some(item) = slot.as_ref().filter(|i| !i.is_empty()) else {
            continue;
        };
        for (id, raw_lvl) in parse_item_enchants(item) {
            let lvl = raw_lvl.max(0) as u32;
            if lvl == 0 {
                continue;
            }
            match id {
                // Protection (0): applies to all non-Void damage
                0 => epf = epf.saturating_add(lvl),
                // Fire Protection (1)
                1 if cause == DamageCause::Fire => epf = epf.saturating_add(lvl.saturating_mul(2)),
                // Feather Falling (2)
                2 if cause == DamageCause::Fall => epf = epf.saturating_add(lvl.saturating_mul(3)),
                // Blast Protection (3)
                3 if cause == DamageCause::Explosion => {
                    epf = epf.saturating_add(lvl.saturating_mul(2))
                }
                // Projectile Protection (4)
                4 if cause == DamageCause::Projectile => {
                    epf = epf.saturating_add(lvl.saturating_mul(2))
                }
                _ => {}
            }
        }
    }
    epf.min(20) as u8
}

/// Inputs describing an attacker's 1.8.9 melee strike.
#[derive(Clone, Debug)]
pub struct MeleeAttackInput<'a> {
    pub held_item: Option<&'a ItemStack>,
    pub attacker_on_ground: bool,
    pub attacker_last_vy: f64,
    pub attacker_sprinting: bool,
    pub attacker_in_water: bool,
    pub attacker_on_climbable: bool,
    pub attacker_has_blindness: bool,
    pub attacker_riding: bool,
    /// Raw 0-based Strength (`effect 5`) amplifier (`None` = inactive, `Some(0)` = Strength I).
    pub strength_amp: Option<i8>,
    /// Raw 0-based Weakness (`effect 18`) amplifier (`None` = inactive, `Some(0)` = Weakness I).
    pub weakness_amp: Option<i8>,
}

/// Result of evaluating 1.8.9 offensive melee damage, crit status, and melee enchants.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MeleeAttackResult {
    pub raw_damage: f32,
    pub is_crit: bool,
    pub sharpness_level: u8,
    pub knockback_level: u8,
    pub fire_aspect_level: u8,
}

/// Computes authentic 1.8.9 offensive melee damage:
/// base weapon damage -> Weakness / Strength -> critical hit (`1.5x`) -> Sharpness (`+1.25 * lvl`).
pub fn compute_melee_attack(input: &MeleeAttackInput<'_>) -> MeleeAttackResult {
    let item_id = input
        .held_item
        .filter(|s| !s.is_empty())
        .map_or(0, |s| s.item_id);
    let mut dmg = base_weapon_damage(item_id);

    // 1.8.9 Weakness (effect 18, op 0): -0.5 * (amp + 1)
    if let Some(weak_amp) = input.weakness_amp {
        let lvl = f32::from(weak_amp.max(0)) + 1.0;
        dmg = (dmg - 0.5 * lvl).max(0.0);
    }
    // 1.8.9 Strength (effect 5, op 1): +130% * (amp + 1)
    if let Some(str_amp) = input.strength_amp {
        let lvl = f32::from(str_amp.max(0)) + 1.0;
        dmg *= 1.0 + 1.3 * lvl;
    }

    let is_crit = !input.attacker_on_ground
        && input.attacker_last_vy < -0.05
        && !input.attacker_sprinting
        && !input.attacker_in_water
        && !input.attacker_on_climbable
        && !input.attacker_has_blindness
        && !input.attacker_riding;
    if is_crit {
        dmg *= 1.5;
    }

    let (sharpness_level, knockback_level, fire_aspect_level) =
        melee_weapon_enchants_full(input.held_item);
    if sharpness_level > 0 {
        dmg += 1.25 * f32::from(sharpness_level);
    }

    MeleeAttackResult {
        raw_damage: dmg.max(0.0),
        is_crit,
        sharpness_level,
        knockback_level,
        fire_aspect_level,
    }
}

/// Applies victim defensive reductions in authentic 1.8.9 order:
/// Sword Blocking -> Armor (`4%` per point, skipped for Fall/Void/Custom) -> Protection EPF
/// (`3%` per EPF, capped at `20`, skipped for Void) -> Resistance (`20% * (amp + 1)`, skipped for Void).
///
/// `DamageCause::Fire` (used by BedWars Fireballs and standing-in-fire `inFire`) IS reduced by
/// base armor points here; use [`apply_defense_reductions_ex`] with `bypass_base_armor = true`
/// ONLY for 20 Hz `onFire` burn ticks.
pub fn apply_defense_reductions(
    raw_damage: f32,
    cause: DamageCause,
    victim_sword_blocking: bool,
    victim_armor: &[Slot; 4],
    victim_resistance_amp: Option<i8>,
) -> f32 {
    apply_defense_reductions_ex(
        raw_damage,
        cause,
        victim_sword_blocking,
        victim_armor,
        victim_resistance_amp,
        false,
    )
}

/// Extended variant of [`apply_defense_reductions`] with explicit `bypass_base_armor` control
/// (set `bypass_base_armor = true` ONLY for authentic 1.8.9 `DamageSource.onFire` 20 Hz burn
/// ticks, which skip base armor points while still respecting Protection / Fire Protection EPF
/// and Resistance).
pub fn apply_defense_reductions_ex(
    raw_damage: f32,
    cause: DamageCause,
    victim_sword_blocking: bool,
    victim_armor: &[Slot; 4],
    victim_resistance_amp: Option<i8>,
    bypass_base_armor: bool,
) -> f32 {
    if !raw_damage.is_finite() || raw_damage <= 0.0 {
        return 0.0;
    }
    if cause == DamageCause::Void {
        return raw_damage;
    }

    let mut dmg = raw_damage;

    // 1. 1.8.9 Sword blocking: (dmg + 1.0) * 0.5 for Melee | Projectile | Explosion
    if victim_sword_blocking
        && matches!(
            cause,
            DamageCause::Melee | DamageCause::Projectile | DamageCause::Explosion
        )
    {
        dmg = (dmg + 1.0) * 0.5;
    }

    // 2. Armor defense (skipped for Fall | Void | Custom magic/wither, or explicit onFire burn)
    if !bypass_base_armor
        && !matches!(
            cause,
            DamageCause::Fall | DamageCause::Void | DamageCause::Custom
        )
    {
        let points = total_armor_points(victim_armor);
        if points > 0 {
            dmg *= 1.0 - 0.04 * f32::from(points.min(20));
        }
    }

    // 3. Protection EPF (skipped for Void)
    let epf = compute_protection_epf(victim_armor, cause);
    if epf > 0 {
        dmg *= (1.0 - 0.03 * f32::from(epf.min(20))).max(0.0);
    }

    // 4. Resistance (effect 11)
    if let Some(res_amp) = victim_resistance_amp {
        let mult = (1.0 - 0.2 * (f32::from(res_amp.max(0)) + 1.0)).max(0.0);
        dmg *= mult;
    }

    dmg.max(0.0)
}

/// Computes authentic Minecraft 1.8.9 two-stage melee knockback velocity `(vx, vy, vz)`:
///
/// - Stage 1 (base): along `(victim.x - attacker.x, victim.z - attacker.z)` normalized (falling
///   back to `(-sin(yaw), cos(yaw))` when horizontal distance `< 0.001`), `horiz = 0.4`,
///   `vert = if victim.on_ground { 0.4 } else { 0.36 }`.
/// - Stage 2 (extra): `kb_lvl = knockback_ench_lvl + u8::from(attacker_sprinting)`. If `> 0`,
///   adds `(-sin(yaw) * 0.5 * kb_lvl, 0.1, cos(yaw) * 0.5 * kb_lvl)`.
pub fn compute_melee_knockback(
    attacker_loc: Location,
    victim_loc: Location,
    knockback_ench_lvl: u8,
    attacker_sprinting: bool,
) -> (f64, f64, f64) {
    let yaw_rad = f64::from(attacker_loc.yaw).to_radians();
    let look_x = -yaw_rad.sin();
    let look_z = yaw_rad.cos();

    let dx = victim_loc.x - attacker_loc.x;
    let dz = victim_loc.z - attacker_loc.z;
    let dist = (dx * dx + dz * dz).sqrt();

    let (dir_x, dir_z) = if dist >= 0.001 {
        (dx / dist, dz / dist)
    } else {
        (look_x, look_z)
    };

    let mut vx = dir_x * 0.4;
    let mut vy = if victim_loc.on_ground { 0.4 } else { 0.36 };
    let mut vz = dir_z * 0.4;

    let kb_lvl = knockback_ench_lvl.saturating_add(u8::from(attacker_sprinting));
    if kb_lvl > 0 {
        let extra = 0.5 * f64::from(kb_lvl);
        vx += look_x * extra;
        vy += 0.1;
        vz += look_z * extra;
    }

    (vx, vy, vz)
}

/// Computes arrow impact damage from flight speed, critical draw flag, and Power (`ench 48`) level.
pub fn compute_arrow_damage(
    speed: f64,
    is_crit: bool,
    power_level: u8,
    crit_bonus_override: Option<u32>,
) -> f32 {
    if !speed.is_finite() || speed <= 0.0 {
        return 0.0;
    }
    let power_bonus = if power_level > 0 {
        f64::from(power_level) * 0.5 + 0.5
    } else {
        0.0
    };
    let mut dmg = ((speed * 2.0) + power_bonus).ceil().max(0.0) as u32;
    if is_crit && dmg > 0 {
        let max_extra = (dmg / 2) + 2;
        let extra = crit_bonus_override.unwrap_or_else(|| {
            if max_extra > 1 {
                rand::Rng::gen_range(&mut rand::thread_rng(), 0..max_extra)
            } else {
                1
            }
        });
        dmg = dmg.saturating_add(extra);
    }
    dmg as f32
}

/// Computes arrow impact knockback `(vx, vy, vz)` including Punch (`ench 49`).
pub fn compute_arrow_knockback(
    arrow_vx: f64,
    arrow_vz: f64,
    punch_level: u8,
    victim_on_ground: bool,
) -> (f64, f64, f64) {
    let h_len = (arrow_vx * arrow_vx + arrow_vz * arrow_vz).sqrt();
    let (dir_x, dir_z) = if h_len > 1e-4 {
        (arrow_vx / h_len, arrow_vz / h_len)
    } else {
        (0.0, 0.0)
    };
    let horiz = 0.4 + 0.6 * f64::from(punch_level);
    let base_vert = if victim_on_ground { 0.4 } else { 0.36 };
    let vert = base_vert + if punch_level > 0 { 0.1 } else { 0.0 };
    (dir_x * horiz, vert, dir_z * horiz)
}

/// Computes integer-rounded Minecraft 1.8.9 fall damage taking Jump Boost (`effect 8`),
/// Slow Falling (`effect 28`), Slime Block, Hay Bale (`0.2x`), and Bed (`0.5x`) into account.
pub fn compute_fall_damage(
    fall_dist: f64,
    jump_boost_amp: Option<i8>,
    slow_falling: bool,
    on_slime: bool,
    on_hay: bool,
    on_bed: bool,
) -> f32 {
    if !fall_dist.is_finite() || fall_dist <= 0.0 || slow_falling || on_slime {
        return 0.0;
    }
    let jump_reduction = jump_boost_amp.map_or(0.0, |amp| f64::from(amp.max(0)) + 1.0);
    let effective_dist = fall_dist - 3.0 - jump_reduction;
    if effective_dist <= 0.0 {
        return 0.0;
    }
    let mult = if on_hay {
        0.2
    } else if on_bed {
        0.5
    } else {
        1.0
    };
    let scaled = effective_dist * mult;
    if scaled <= 0.0 {
        0.0
    } else {
        scaled.ceil() as f32
    }
}

/// Returns the canonical Minecraft 1.8.9 RGB color (`0xRRGGBB`) for potion `effect_id`.
pub const fn potion_effect_color(effect_id: i8) -> Option<u32> {
    match effect_id {
        1 => Some(0x7C_AF_C6),  // Speed
        2 => Some(0x5A_6C_81),  // Slowness
        3 => Some(0xD9_C0_43),  // Haste
        4 => Some(0x4A_42_17),  // Mining Fatigue
        5 => Some(0x93_24_23),  // Strength
        6 => Some(0xF8_24_23),  // Instant Health
        7 => Some(0x43_0A_09),  // Instant Damage
        8 => Some(0x22_FF_4C),  // Jump Boost
        9 => Some(0x55_1D_4A),  // Nausea
        10 => Some(0xCD_5C_AB), // Regeneration
        11 => Some(0x99_45_3A), // Resistance
        12 => Some(0xE4_9A_3A), // Fire Resistance
        13 => Some(0x2E_52_99), // Water Breathing
        14 => Some(0x7F_83_92), // Invisibility
        15 => Some(0x1F_1F_23), // Blindness
        16 => Some(0x1F_1F_A1), // Night Vision
        17 => Some(0x58_76_53), // Hunger
        18 => Some(0x48_4D_48), // Weakness
        19 => Some(0x4E_93_31), // Poison
        20 => Some(0x35_2A_27), // Wither
        21 => Some(0xF8_7D_23), // Health Boost
        22 => Some(0x25_52_A5), // Absorption
        23 => Some(0xF8_24_23), // Saturation
        _ => None,
    }
}

/// Computes the blended Minecraft 1.8.9 potion swirl particle color (`EntityMetadata` index `7`)
/// from active `(effect_id, amplifier)` entries. Returns `0` when no visible effects are active.
pub fn compute_blended_potion_color(effects: impl IntoIterator<Item = (i8, i8)>) -> i32 {
    let mut r_sum: u64 = 0;
    let mut g_sum: u64 = 0;
    let mut b_sum: u64 = 0;
    let mut weight_sum: u64 = 0;

    for (effect_id, amp) in effects {
        let Some(rgb) = potion_effect_color(effect_id) else {
            continue;
        };
        let weight = u64::from((amp.max(0) as u8).saturating_add(1));
        r_sum += u64::from((rgb >> 16) & 0xFF) * weight;
        g_sum += u64::from((rgb >> 8) & 0xFF) * weight;
        b_sum += u64::from(rgb & 0xFF) * weight;
        weight_sum += weight;
    }

    if weight_sum == 0 {
        return 0;
    }
    let r = (r_sum / weight_sum) as u32;
    let g = (g_sum / weight_sum) as u32;
    let b = (b_sum / weight_sum) as u32;
    ((r << 16) | (g << 8) | b) as i32
}

/// Returns `true` if `item_id` is a 1.8.9 sword that supports right-click blocking.
pub const fn is_sword_item(item_id: i16) -> bool {
    matches!(item_id, 268 | 272 | 267 | 276 | 283)
}

/// Returns `true` if `item` is a 1.8.9 consumable (Golden Apple, non-splash Potion, Milk, or vanilla food).
pub const fn is_consumable_item(item: &ItemStack) -> bool {
    if item.is_empty() {
        return false;
    }
    match item.item_id {
        322 | 335 => true,
        373 => (item.damage & 0x4000) == 0,
        260 | 282 | 297 | 319 | 320 | 349 | 350 | 357 | 360 | 363..=367 | 391..=393 | 400
        | 411..=413 | 423 | 424 => true,
        _ => false,
    }
}

/// Returns `(food_points, saturation_points)` restored when eating a vanilla 1.8.9 food item.
pub const fn food_restore_values(item_id: i16) -> Option<(i32, f32)> {
    match item_id {
        260 => Some((4, 2.4)),  // Apple
        282 => Some((6, 7.2)),  // Mushroom Stew
        297 => Some((5, 6.0)),  // Bread
        319 => Some((3, 1.8)),  // Raw Porkchop
        320 => Some((8, 12.8)), // Cooked Porkchop
        322 => Some((4, 9.6)),  // Golden Apple
        349 => Some((2, 0.4)),  // Raw Fish
        350 => Some((5, 6.0)),  // Cooked Fish
        357 => Some((2, 0.4)),  // Cookie
        360 => Some((2, 1.2)),  // Melon
        363 => Some((3, 1.8)),  // Raw Beef
        364 => Some((8, 12.8)), // Steak
        365 => Some((2, 1.2)),  // Raw Chicken
        366 => Some((6, 7.2)),  // Cooked Chicken
        367 => Some((4, 0.8)),  // Rotten Flesh
        391 => Some((3, 3.6)),  // Carrot
        392 => Some((1, 0.6)),  // Potato
        393 => Some((5, 6.0)),  // Baked Potato
        400 => Some((8, 4.8)),  // Pumpkin Pie
        411 => Some((3, 1.8)),  // Raw Rabbit
        412 => Some((5, 6.0)),  // Cooked Rabbit
        413 => Some((10, 12.0)),// Rabbit Stew
        423 => Some((2, 1.2)),  // Raw Mutton
        424 => Some((6, 9.6)),  // Cooked Mutton
        _ => None,
    }
}

/// Returns `true` if `item` is a 1.8.9 splash Potion (`item_id == 373` with bit `0x4000` set).
pub const fn is_splash_potion(item: &ItemStack) -> bool {
    !item.is_empty() && item.item_id == 373 && (item.damage & 0x4000) != 0
}

/// Parses `CustomPotionEffects` NBT entries from a potion item if present and non-empty.
pub fn custom_potion_effects_from_item(item: &ItemStack) -> Option<Vec<(i8, i8, i32)>> {
    let root = parse_item_nbt(item)?;
    let list = root.get_list("CustomPotionEffects")?;
    let mut parsed = Vec::with_capacity(list.len());
    for tag in list {
        if let Some(c) = tag.as_compound() {
            let id = c
                .get_byte("Id")
                .or_else(|| c.get_int("Id").map(|v| v as i8));
            let amp = c
                .get_byte("Amplifier")
                .or_else(|| c.get_int("Amplifier").map(|v| v as i8))
                .unwrap_or(0);
            let dur = c
                .get_int("Duration")
                .or_else(|| c.get_short("Duration").map(i32::from))
                .unwrap_or(0);
            if let Some(eff_id) = id {
                parsed.push((eff_id, amp.max(0), dur.max(0)));
            }
        }
    }
    (!parsed.is_empty()).then_some(parsed)
}

/// Decodes Minecraft 1.8.9 potion damage bits into `(effect_id, amplifier, base_duration_ticks)`.
pub fn potion_effects_from_damage(damage: i16) -> Vec<(i8, i8, i32)> {
    let base = damage & 0x0F;
    let strong = (damage & 0x20) != 0;
    let extended = (damage & 0x40) != 0;
    let amp: i8 = if strong { 1 } else { 0 };
    match base {
        1 => {
            let dur = if strong {
                450
            } else if extended {
                2400
            } else {
                900
            };
            vec![(10, amp, dur)] // Regeneration
        }
        2 => {
            let dur = if strong {
                1800
            } else if extended {
                9600
            } else {
                3600
            };
            vec![(1, amp, dur)] // Speed
        }
        3 => vec![(12, 0, if extended { 9600 } else { 3600 })], // Fire Resistance
        4 => {
            let dur = if strong {
                450
            } else if extended {
                2400
            } else {
                900
            };
            vec![(19, amp, dur)] // Poison
        }
        5 => vec![(6, amp, 1)], // Instant Health
        6 => vec![(16, 0, if extended { 9600 } else { 3600 })], // Night Vision
        8 => vec![(18, 0, if extended { 4800 } else { 1800 })], // Weakness
        9 => {
            let dur = if strong {
                1800
            } else if extended {
                9600
            } else {
                3600
            };
            vec![(5, amp, dur)] // Strength
        }
        10 => vec![(2, 0, if extended { 4800 } else { 1800 })], // Slowness
        11 => {
            let dur = if strong {
                1800
            } else if extended {
                9600
            } else {
                3600
            };
            vec![(8, amp, dur)] // Jump Boost
        }
        12 => vec![(7, amp, 1)], // Instant Damage
        13 => vec![(13, 0, if extended { 9600 } else { 3600 })], // Water Breathing
        14 => vec![(14, 0, if extended { 9600 } else { 3600 })], // Invisibility
        _ => Vec::new(),
    }
}

/// Extracts potion effects `(effect_id, amplifier, duration_ticks)` from a drinkable Potion (`373`),
/// reading `CustomPotionEffects` NBT first and falling back to 1.8.9 potion metadata bits.
pub fn potion_effects_from_item(item: &ItemStack) -> Vec<(i8, i8, i32)> {
    if item.item_id != 373 || (item.damage & 0x4000) != 0 {
        return Vec::new();
    }
    if let Some(custom) = custom_potion_effects_from_item(item) {
        return custom;
    }
    potion_effects_from_damage(item.damage)
}

/// Computes the authentic 1.8.9 splash potion proximity factor (`0.0..=1.0`).
/// Direct hits always receive `1.0`; players within `4.0` blocks of impact receive
/// `(1.0 - dist / 4.0).clamp(0.0, 1.0)`.
pub fn splash_potion_scale(dist: f64, is_direct_hit: bool) -> f64 {
    if is_direct_hit {
        1.0
    } else if !dist.is_finite() || dist >= 4.0 {
        0.0
    } else {
        (1.0 - dist / 4.0).clamp(0.0, 1.0)
    }
}

/// Computes distance-scaled instant healing/damage HP for a splash potion:
/// `(scale * base_amount + 0.5).floor()`.
pub fn splash_instant_amount(base_amount: f32, scale: f64) -> f32 {
    if !scale.is_finite() || scale <= 0.0 || !base_amount.is_finite() || base_amount <= 0.0 {
        return 0.0;
    }
    ((scale as f32) * base_amount + 0.5).floor()
}

/// Computes distance-scaled timed splash potion duration (`base_ticks * 0.75 * scale`), returning
/// `None` when below the vanilla 20-tick minimum threshold.
pub fn splash_timed_duration(base_ticks: i32, scale: f64) -> Option<i32> {
    if base_ticks <= 0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let scaled = ((base_ticks as f64) * 0.75 * scale).round() as i32;
    (scaled >= 20).then_some(scaled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hurt_invulnerability_frames_enforce_500ms_window_and_differential_hits() {
        let mut hs = HurtFrameState::default();

        // First hit (6.0): full hit, sets hurt_resistant_ticks = 20, last_damage = 6.0
        assert_eq!(
            evaluate_hurt_frames(&mut hs, 6.0, DamageCause::Melee),
            HurtFrameDecision::Full {
                applied_damage: 6.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 20);
        assert!((hs.last_damage - 6.0).abs() < 1e-6);

        // Within i-frames (ticks 20..11): equal or lower damage rejected
        hs.tick(); // 19
        assert_eq!(
            evaluate_hurt_frames(&mut hs, 6.0, DamageCause::Melee),
            HurtFrameDecision::Rejected
        );
        assert_eq!(
            evaluate_hurt_frames(&mut hs, 4.0, DamageCause::Melee),
            HurtFrameDecision::Rejected
        );
        assert_eq!(hs.hurt_resistant_ticks, 19);

        // Higher damage (9.5 > 6.0) during i-frames: differential only, NO reset of ticks!
        assert_eq!(
            evaluate_hurt_frames(&mut hs, 9.5, DamageCause::Melee),
            HurtFrameDecision::Differential {
                applied_damage: 3.5
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 19);
        assert!((hs.last_damage - 9.5).abs() < 1e-6);

        // Another hit <= 9.5 rejected
        assert_eq!(
            evaluate_hurt_frames(&mut hs, 9.0, DamageCause::Melee),
            HurtFrameDecision::Rejected
        );

        // Void damage is always exempt from i-frames
        assert_eq!(
            evaluate_hurt_frames(&mut hs, 4.0, DamageCause::Void),
            HurtFrameDecision::Full {
                applied_damage: 4.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 19);

        // Tick down to 10 (9 more ticks: 19 -> 10): i-frames expire, full hit accepted again!
        for _ in 0..9 {
            hs.tick();
        }
        assert_eq!(hs.hurt_resistant_ticks, 10);
        assert_eq!(
            evaluate_hurt_frames(&mut hs, 2.0, DamageCause::Melee),
            HurtFrameDecision::Full {
                applied_damage: 2.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 20);
        assert!((hs.last_damage - 2.0).abs() < 1e-6);
    }

    #[test]
    fn melee_weapon_damage_crits_sharpness_strength_and_weakness() {
        // Base table checks
        assert_eq!(base_weapon_damage(268), 5.0);
        assert_eq!(base_weapon_damage(283), 5.0);
        assert_eq!(base_weapon_damage(272), 6.0);
        assert_eq!(base_weapon_damage(267), 7.0);
        assert_eq!(base_weapon_damage(276), 8.0);
        assert_eq!(base_weapon_damage(279), 7.0); // Diamond axe
        assert_eq!(base_weapon_damage(278), 6.0); // Diamond pick
        assert_eq!(base_weapon_damage(277), 5.0); // Diamond shovel
        assert_eq!(base_weapon_damage(0), 1.0);   // Fist

        // Diamond sword + Sharpness II + Critical Hit: (8.0 * 1.5) + 1.25 * 2 = 14.5
        let sharp_sword = ItemStack::new(276, 1, 0).with_enchants(&[(16, 2), (19, 1)]);
        let crit_res = compute_melee_attack(&MeleeAttackInput {
            held_item: Some(&sharp_sword),
            attacker_on_ground: false,
            attacker_last_vy: -0.15,
            attacker_sprinting: false,
            attacker_in_water: false,
            attacker_on_climbable: false,
            attacker_has_blindness: false,
            attacker_riding: false,
            strength_amp: None,
            weakness_amp: None,
        });
        assert!(crit_res.is_crit);
        assert_eq!(crit_res.sharpness_level, 2);
        assert_eq!(crit_res.knockback_level, 1);
        assert!((crit_res.raw_damage - 14.5).abs() < 1e-5);

        // Sprinting prevents crit -> 8.0 + 2.5 = 10.5
        let sprint_res = compute_melee_attack(&MeleeAttackInput {
            held_item: Some(&sharp_sword),
            attacker_on_ground: false,
            attacker_last_vy: -0.2,
            attacker_sprinting: true,
            attacker_in_water: false,
            attacker_on_climbable: false,
            attacker_has_blindness: false,
            attacker_riding: false,
            strength_amp: None,
            weakness_amp: None,
        });
        assert!(!sprint_res.is_crit);
        assert!((sprint_res.raw_damage - 10.5).abs() < 1e-5);

        // Strength I (+130% = 2.3x) on Iron Sword (7.0) -> 16.1
        let iron_sword = ItemStack::new(267, 1, 0);
        let str_res = compute_melee_attack(&MeleeAttackInput {
            held_item: Some(&iron_sword),
            attacker_on_ground: true,
            attacker_last_vy: 0.0,
            attacker_sprinting: false,
            attacker_in_water: false,
            attacker_on_climbable: false,
            attacker_has_blindness: false,
            attacker_riding: false,
            strength_amp: Some(0),
            weakness_amp: None,
        });
        assert!((str_res.raw_damage - 16.1).abs() < 1e-4);

        // Weakness II (-1.0) on Wood Sword (5.0) -> 4.0
        let wood_sword = ItemStack::new(268, 1, 0);
        let weak_res = compute_melee_attack(&MeleeAttackInput {
            held_item: Some(&wood_sword),
            attacker_on_ground: true,
            attacker_last_vy: 0.0,
            attacker_sprinting: false,
            attacker_in_water: false,
            attacker_on_climbable: false,
            attacker_has_blindness: false,
            attacker_riding: false,
            strength_amp: None,
            weakness_amp: Some(1),
        });
        assert!((weak_res.raw_damage - 4.0).abs() < 1e-5);
    }

    #[test]
    fn armor_protection_epf_sword_blocking_and_resistance_reductions() {
        let no_armor: [Slot; 4] = [None, None, None, None];

        // Sword blocking: (8.0 + 1.0) * 0.5 = 4.5 for Melee/Projectile/Explosion, ignored for Fall
        let blocked = apply_defense_reductions(8.0, DamageCause::Melee, true, &no_armor, None);
        assert!((blocked - 4.5).abs() < 1e-5);
        let fall_not_blocked =
            apply_defense_reductions(8.0, DamageCause::Fall, true, &no_armor, None);
        assert!((fall_not_blocked - 8.0).abs() < 1e-5);

        // Full Diamond armor = 20 armor points -> 80% reduction (0.2x)
        let full_diamond: [Slot; 4] = [
            Some(ItemStack::new(310, 1, 0)),
            Some(ItemStack::new(311, 1, 0)),
            Some(ItemStack::new(312, 1, 0)),
            Some(ItemStack::new(313, 1, 0)),
        ];
        assert_eq!(total_armor_points(&full_diamond), 20);
        let vs_diamond =
            apply_defense_reductions(10.0, DamageCause::Melee, false, &full_diamond, None);
        assert!((vs_diamond - 2.0).abs() < 1e-5);

        // Armor skipped on Fall, but Feather Falling IV (EPF 12 -> 36% off) applies!
        let ff_boots: [Slot; 4] = [
            None,
            None,
            None,
            Some(ItemStack::new(313, 1, 0).with_enchants(&[(2, 4)])),
        ];
        assert_eq!(compute_protection_epf(&ff_boots, DamageCause::Fall), 12);
        let fall_ff = apply_defense_reductions(10.0, DamageCause::Fall, false, &ff_boots, None);
        assert!((fall_ff - 6.4).abs() < 1e-5);

        // Protection IV x4 = EPF 16 + Blast Prot IV x4 would cap at 20 -> 60% off after armor
        let max_prot: [Slot; 4] = [
            Some(ItemStack::new(310, 1, 0).with_enchants(&[(0, 4), (3, 4)])),
            Some(ItemStack::new(311, 1, 0).with_enchants(&[(0, 4), (3, 4)])),
            Some(ItemStack::new(312, 1, 0).with_enchants(&[(0, 4), (3, 4)])),
            Some(ItemStack::new(313, 1, 0).with_enchants(&[(0, 4), (3, 4)])),
        ];
        assert_eq!(compute_protection_epf(&max_prot, DamageCause::Explosion), 20);
        // 10.0 * 0.2 (diamond) * 0.4 (EPF 20) * 0.8 (Resistance I) = 0.64
        let vs_max =
            apply_defense_reductions(10.0, DamageCause::Explosion, false, &max_prot, Some(0));
        assert!((vs_max - 0.64).abs() < 1e-4);

        // Void ignores everything
        let void_dmg =
            apply_defense_reductions(100.0, DamageCause::Void, true, &max_prot, Some(4));
        assert!((void_dmg - 100.0).abs() < 1e-5);
    }

    #[test]
    fn two_stage_knockback_handles_sprinting_kb_enchant_and_airborne_victim() {
        let attacker = Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true); // facing +Z
        let victim_ground = Location::new(0.0, 64.0, 2.0, 0.0, 0.0, true);
        let victim_air = Location::new(0.0, 65.0, 2.0, 0.0, 0.0, false);

        // Base standing hit (no sprint, no KB): (0, 0.4, 0.4) on ground, (0, 0.36, 0.4) airborne
        let (vx, vy, vz) = compute_melee_knockback(attacker, victim_ground, 0, false);
        assert!(vx.abs() < 1e-6 && (vy - 0.4).abs() < 1e-6 && (vz - 0.4).abs() < 1e-6);

        let (_, vy_air, vz_air) = compute_melee_knockback(attacker, victim_air, 0, false);
        assert!((vy_air - 0.36).abs() < 1e-6 && (vz_air - 0.4).abs() < 1e-6);

        // Knockback I (or Sprint hit): kb_lvl = 1 -> extra +0.5 horiz, +0.1 vert -> 0.9 horiz (> 4000/8000!), 0.5 vert
        let (_, vy_kb1, vz_kb1) = compute_melee_knockback(attacker, victim_ground, 1, false);
        assert!((vy_kb1 - 0.5).abs() < 1e-6);
        assert!((vz_kb1 - 0.9).abs() < 1e-6);
        assert!((vz_kb1 * 8000.0) > 4000.0);

        // Sprint + Knockback I: kb_lvl = 2 -> 0.4 + 1.0 = 1.4 horiz
        let (_, vy_sprint_kb1, vz_sprint_kb1) =
            compute_melee_knockback(attacker, victim_ground, 1, true);
        assert!((vy_sprint_kb1 - 0.5).abs() < 1e-6);
        assert!((vz_sprint_kb1 - 1.4).abs() < 1e-6);
    }

    #[test]
    fn fall_damage_respects_jump_boost_slow_falling_slime_hay_and_bed() {
        // Normal 8-block fall -> 5.0
        assert_eq!(compute_fall_damage(8.0, None, false, false, false, false), 5.0);
        // Fractional 3.2-block fall -> ceil(0.2) = 1.0
        assert_eq!(compute_fall_damage(3.2, None, false, false, false, false), 1.0);
        // Jump Boost II (amp=1 -> -2.0 blocks): 5.0-block fall -> 0.0, 6.2-block -> ceil(1.2)=2.0
        assert_eq!(compute_fall_damage(5.0, Some(1), false, false, false, false), 0.0);
        assert_eq!(compute_fall_damage(6.2, Some(1), false, false, false, false), 2.0);
        // Slow Falling / Slime -> 0.0
        assert_eq!(compute_fall_damage(25.0, None, true, false, false, false), 0.0);
        assert_eq!(compute_fall_damage(25.0, None, false, true, false, false), 0.0);
        // Hay Bale (0.2x) on 13-block fall (10 effective -> 2.0)
        assert_eq!(compute_fall_damage(13.0, None, false, false, true, false), 2.0);
        // Bed (0.5x) on 13-block fall (10 effective -> 5.0)
        assert_eq!(compute_fall_damage(13.0, None, false, false, false, true), 5.0);
    }

    #[test]
    fn arrow_damage_and_potion_swirl_color_helpers() {
        // Full draw speed 3.0 -> base 6.0; Power I -> 7.0; crit adds bonus
        assert_eq!(compute_arrow_damage(3.0, false, 0, None), 6.0);
        assert_eq!(compute_arrow_damage(3.0, false, 1, None), 7.0);
        assert_eq!(compute_arrow_damage(3.0, true, 0, Some(3)), 9.0);

        // Blended potion swirl color
        assert_eq!(compute_blended_potion_color([]), 0);
        assert_eq!(
            compute_blended_potion_color([(1, 0)]),
            0x7C_AF_C6_i32
        );
        let blended = compute_blended_potion_color([(1, 0), (8, 0)]);
        assert_ne!(blended, 0);
        assert_ne!(blended, 0x7C_AF_C6_i32);
    }

    #[test]
    fn fire_aspect_extraction_and_fire_armor_vs_on_fire_burn_bypass() {
        let fire_sword = ItemStack::new(276, 1, 0).with_enchants(&[(16, 1), (19, 1), (20, 2)]);
        assert_eq!(melee_weapon_enchants_full(Some(&fire_sword)), (1, 1, 2));
        let attack = compute_melee_attack(&MeleeAttackInput {
            held_item: Some(&fire_sword),
            attacker_on_ground: true,
            attacker_last_vy: 0.0,
            attacker_sprinting: false,
            attacker_in_water: false,
            attacker_on_climbable: false,
            attacker_has_blindness: false,
            attacker_riding: false,
            strength_amp: None,
            weakness_amp: None,
        });
        assert_eq!(attack.fire_aspect_level, 2);

        // Full unenchanted Diamond armor (20 pts = 80% reduction):
        // - Standard DamageCause::Fire (BedWars Fireball & standing-in-fire `inFire`) IS reduced by base armor!
        let full_diamond: [Slot; 4] = [
            Some(ItemStack::new(310, 1, 0)),
            Some(ItemStack::new(311, 1, 0)),
            Some(ItemStack::new(312, 1, 0)),
            Some(ItemStack::new(313, 1, 0)),
        ];
        let fireball_diamond =
            apply_defense_reductions(5.0, DamageCause::Fire, false, &full_diamond, None);
        assert!(
            (fireball_diamond - 1.0).abs() < 1e-5,
            "DamageCause::Fire (BedWars Fireball / inFire) must be reduced 80% by full diamond armor (got {fireball_diamond})"
        );

        // - 20 Hz `onFire` burn tick (`bypass_base_armor = true`) skips base armor points!
        let burn_diamond = apply_defense_reductions_ex(
            1.0,
            DamageCause::Fire,
            false,
            &full_diamond,
            None,
            true,
        );
        assert!(
            (burn_diamond - 1.0).abs() < 1e-5,
            "onFire burn tick must bypass base diamond armor (got {burn_diamond})"
        );

        // Fire Protection IV on diamond helmet (3 armor pts = 12%, EPF = 8 -> 24% reduction):
        // - onFire burn skips base armor -> 0.76
        // - Fireball / inFire applies both base armor (0.88) and Fire Prot EPF (0.76) -> 0.6688
        let fire_prot_armor: [Slot; 4] = [
            Some(ItemStack::new(310, 1, 0).with_enchants(&[(1, 4)])),
            None,
            None,
            None,
        ];
        assert_eq!(compute_protection_epf(&fire_prot_armor, DamageCause::Fire), 8);
        let burn_fp = apply_defense_reductions_ex(
            1.0,
            DamageCause::Fire,
            false,
            &fire_prot_armor,
            None,
            true,
        );
        assert!((burn_fp - 0.76).abs() < 1e-5);
        let in_fire_fp =
            apply_defense_reductions(1.0, DamageCause::Fire, false, &fire_prot_armor, None);
        assert!((in_fire_fp - 0.6688).abs() < 1e-4);

        // Resistance I still reduces onFire burn by 20%
        let burn_res = apply_defense_reductions_ex(
            1.0,
            DamageCause::Fire,
            false,
            &full_diamond,
            Some(0),
            true,
        );
        assert!((burn_res - 0.8).abs() < 1e-5);
    }

    #[test]
    fn splash_potion_decode_distance_scaling_and_non_consumable() {
        let splash_heal_2 = ItemStack::new(373, 1, 16421); // 0x4025
        let splash_speed_2 = ItemStack::new(373, 1, 16418); // 0x4022
        let splash_fire_res_ext = ItemStack::new(373, 1, 16451); // 0x4043
        let drinkable_speed_2 = ItemStack::new(373, 1, 8226);

        assert!(is_splash_potion(&splash_heal_2));
        assert!(is_splash_potion(&splash_speed_2));
        assert!(is_splash_potion(&splash_fire_res_ext));
        assert!(!is_splash_potion(&drinkable_speed_2));

        // Critical for NoSlow: splash potions MUST NOT be consumable!
        assert!(!is_consumable_item(&splash_heal_2));
        assert!(!is_consumable_item(&splash_speed_2));
        assert!(is_consumable_item(&drinkable_speed_2));

        assert_eq!(potion_effects_from_damage(16421), vec![(6, 1, 1)]); // Instant Health II
        assert_eq!(potion_effects_from_damage(16428), vec![(7, 1, 1)]); // Instant Damage II
        assert_eq!(potion_effects_from_damage(16418), vec![(1, 1, 1800)]); // Speed II
        assert_eq!(potion_effects_from_damage(16451), vec![(12, 0, 9600)]); // Fire Res Ext

        // Instant Health II distance scaling
        assert_eq!(splash_instant_amount(8.0, splash_potion_scale(0.0, true)), 8.0);
        assert_eq!(splash_instant_amount(8.0, splash_potion_scale(1.0, false)), 6.0);
        assert_eq!(splash_instant_amount(8.0, splash_potion_scale(2.0, false)), 4.0);
        assert_eq!(splash_instant_amount(8.0, splash_potion_scale(4.0, false)), 0.0);

        // Timed splash scaling (0.75 * base * scale, minimum 20 ticks)
        assert_eq!(splash_timed_duration(1800, 1.0), Some(1350));
        assert_eq!(splash_timed_duration(9600, 1.0), Some(7200));
        assert_eq!(splash_timed_duration(900, 0.025), None); // 16.875 < 20 ticks
    }

    #[test]
    fn configurable_hurt_frames_combo_2_tick_and_clamping() {
        let mut hs = HurtFrameState::default();

        // Combo mode: max_no_damage_ticks = 4 -> half = 2 (hits land every 2 ticks).
        assert_eq!(
            evaluate_hurt_frames_with_max(&mut hs, 5.0, DamageCause::Melee, 4),
            HurtFrameDecision::Full {
                applied_damage: 5.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 4);

        // Tick 1: hrt 4 -> 3 (> 2): same damage rejected, higher damage differential.
        hs.tick();
        assert_eq!(hs.hurt_resistant_ticks, 3);
        assert_eq!(
            peek_hurt_frames_with_max(&hs, 5.0, DamageCause::Melee, 4),
            HurtFrameDecision::Rejected
        );
        assert_eq!(
            evaluate_hurt_frames_with_max(&mut hs, 7.0, DamageCause::Melee, 4),
            HurtFrameDecision::Differential {
                applied_damage: 2.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 3);

        // Tick 2: hrt 3 -> 2 (<= 2): full hit accepted and resets hrt = 4!
        hs.tick();
        assert_eq!(hs.hurt_resistant_ticks, 2);
        assert_eq!(
            evaluate_hurt_frames_with_max(&mut hs, 3.0, DamageCause::Melee, 4),
            HurtFrameDecision::Full {
                applied_damage: 3.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 4);

        // Zero i-frames (max = 0): every hit lands immediately.
        hs.reset();
        assert_eq!(
            evaluate_hurt_frames_with_max(&mut hs, 2.0, DamageCause::Melee, 0),
            HurtFrameDecision::Full {
                applied_damage: 2.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 0);
        assert_eq!(
            evaluate_hurt_frames_with_max(&mut hs, 2.0, DamageCause::Melee, -10),
            HurtFrameDecision::Full {
                applied_damage: 2.0
            }
        );

        // Upper clamp at 200.
        hs.reset();
        assert_eq!(
            evaluate_hurt_frames_with_max(&mut hs, 4.0, DamageCause::Melee, 999),
            HurtFrameDecision::Full {
                applied_damage: 4.0
            }
        );
        assert_eq!(hs.hurt_resistant_ticks, 200);
    }

    #[test]
    fn armor_max_durability_table_and_unbreaking_34_formula() {
        let expected: &[(i16, i16)] = &[
            (298, 55),
            (299, 80),
            (300, 75),
            (301, 65),
            (302, 165),
            (303, 240),
            (304, 225),
            (305, 195),
            (306, 165),
            (307, 240),
            (308, 225),
            (309, 195),
            (310, 363),
            (311, 528),
            (312, 495),
            (313, 429),
            (314, 77),
            (315, 112),
            (316, 105),
            (317, 91),
        ];
        for &(id, max_dur) in expected {
            assert_eq!(armor_max_durability(id), Some(max_dur), "item_id {id}");
        }
        assert_eq!(armor_max_durability(276), None);
        assert_eq!(armor_max_durability(0), None);

        // Unbreaking 0 always takes exact wear.
        let mut rng = rand::thread_rng();
        assert_eq!(roll_armor_durability_loss(4, 0, &mut rng), 4);
        assert_eq!(roll_armor_durability_loss(0, 3, &mut rng), 0);

        // Unbreaking III: take_prob = 0.6 + 0.4 / 4 = 0.70 -> statistical sanity check over 10k points.
        let mut total_loss: u64 = 0;
        for _ in 0..10_000 {
            total_loss += roll_armor_durability_loss(1, 3, &mut rng) as u64;
        }
        assert!(
            (6500..=7500).contains(&total_loss),
            "Unbreaking III armor loss over 10k rolls should cluster near 7000, got {total_loss}"
        );
    }

    #[test]
    fn bow_enchants_full_extracts_flame_alongside_power_punch_infinity() {
        let plain = ItemStack::new(261, 1, 0);
        assert_eq!(bow_enchants_full(Some(&plain)), (0, 0, false, false));

        let flame_bow = ItemStack::new(261, 1, 0).with_enchants(&[(48, 3), (49, 2), (50, 1), (51, 1)]);
        assert_eq!(bow_enchants_full(Some(&flame_bow)), (3, 2, true, true));
        assert_eq!(bow_enchants(Some(&flame_bow)), (3, 2, true));

        let flame_only = ItemStack::new(261, 1, 0).with_enchants(&[(50, 1)]);
        assert_eq!(bow_enchants_full(Some(&flame_only)), (0, 0, true, false));
    }
}
