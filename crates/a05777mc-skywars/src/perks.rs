//! 6 classic Solo SkyWars perks unlocked progressively by completed matches
//! (disabled by default upon unlock; manually toggleable per player in `/sw perks`).

use crate::kits::{
    EFFECT_REGENERATION, EFFECT_STRENGTH, ITEM_ARROW, ITEM_BLAZE_POWDER, ITEM_COOKED_BEEF,
    ITEM_ENDER_PEARL, ITEM_FIRE_CHARGE, ITEM_GOLDEN_APPLE,
};
use a05777mc_plugin::ServerHandle;
use a05777mc_types::{ItemStack, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Duration (in ticks) of Strength I (`Bulldozer`) and Regeneration I (`Juggernaut`) on kill (`5s`).
pub const KILL_PERK_DURATION_TICKS: i32 = 100;
/// Fire duration (in ticks) applied by `BlazingArrows` (`4s = 80 ticks`).
pub const BLAZING_ARROWS_FIRE_TICKS: i32 = 80;
/// Probability threshold (`25` out of `100` -> `25%`) for `ArrowRecovery`.
pub const ARROW_RECOVERY_CHANCE_PERCENT: u32 = 25;
/// Probability threshold (`15` out of `100` -> `15%`) for `BlazingArrows`.
pub const BLAZING_ARROWS_CHANCE_PERCENT: u32 = 15;
/// Default Ender Pearl landing self-damage (`5.0` HP = 2.5 hearts) without `EnderMastery`.
pub const DEFAULT_PEARL_LANDING_DAMAGE: f32 = 5.0;

/// The 6 classic Solo SkyWars perks.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkywarsPerk {
    Bulldozer,
    Juggernaut,
    EnderMastery,
    ArrowRecovery,
    Nourishment,
    BlazingArrows,
}

impl SkywarsPerk {
    /// All 6 perks ordered by their default match-count unlock progression:
    /// `Nourishment (3)` -> `ArrowRecovery (5)` -> `Juggernaut (10)` ->
    /// `BlazingArrows (20)` -> `EnderMastery (30)` -> `Bulldozer (50)`.
    pub const PROGRESSION_ORDER: [Self; 6] = [
        Self::Nourishment,
        Self::ArrowRecovery,
        Self::Juggernaut,
        Self::BlazingArrows,
        Self::EnderMastery,
        Self::Bulldozer,
    ];

    pub const ALL: [Self; 6] = Self::PROGRESSION_ORDER;

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bulldozer" | "推土机" => Some(Self::Bulldozer),
            "juggernaut" | "主宰" => Some(Self::Juggernaut),
            "ender_mastery" | "endermastery" | "末影精通" => Some(Self::EnderMastery),
            "arrow_recovery" | "arrowrecovery" | "箭矢回收" => Some(Self::ArrowRecovery),
            "nourishment" | "饱食" => Some(Self::Nourishment),
            "blazing_arrows" | "blazingarrows" | "烈焰箭矢" => Some(Self::BlazingArrows),
            _ => None,
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Bulldozer => "bulldozer",
            Self::Juggernaut => "juggernaut",
            Self::EnderMastery => "ender_mastery",
            Self::ArrowRecovery => "arrow_recovery",
            Self::Nourishment => "nourishment",
            Self::BlazingArrows => "blazing_arrows",
        }
    }

    pub const fn display_name(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::Bulldozer, ServerLanguage::Zh) => "推土机 (Bulldozer)",
            (Self::Bulldozer, ServerLanguage::En) => "Bulldozer",
            (Self::Juggernaut, ServerLanguage::Zh) => "主宰 (Juggernaut)",
            (Self::Juggernaut, ServerLanguage::En) => "Juggernaut",
            (Self::EnderMastery, ServerLanguage::Zh) => "末影精通 (Ender Mastery)",
            (Self::EnderMastery, ServerLanguage::En) => "Ender Mastery",
            (Self::ArrowRecovery, ServerLanguage::Zh) => "箭矢回收 (Arrow Recovery)",
            (Self::ArrowRecovery, ServerLanguage::En) => "Arrow Recovery",
            (Self::Nourishment, ServerLanguage::Zh) => "饱食 (Nourishment)",
            (Self::Nourishment, ServerLanguage::En) => "Nourishment",
            (Self::BlazingArrows, ServerLanguage::Zh) => "烈焰箭矢 (Blazing Arrows)",
            (Self::BlazingArrows, ServerLanguage::En) => "Blazing Arrows",
        }
    }

    pub const fn description(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::Bulldozer, ServerLanguage::Zh) => "§7击杀敌人后获得 5 秒力量 I",
            (Self::Bulldozer, ServerLanguage::En) => "§7Gain Strength I for 5s on kill",
            (Self::Juggernaut, ServerLanguage::Zh) => "§7击杀敌人后获得 5 秒生命恢复 I",
            (Self::Juggernaut, ServerLanguage::En) => "§7Gain Regeneration I for 5s on kill",
            (Self::EnderMastery, ServerLanguage::Zh) => "§7免疫末影珍珠落地的全部自伤",
            (Self::EnderMastery, ServerLanguage::En) => "§7Take 0 damage from Ender Pearl landings",
            (Self::ArrowRecovery, ServerLanguage::Zh) => "§7箭矢命中敌人时有 25% 概率返还 1 支箭",
            (Self::ArrowRecovery, ServerLanguage::En) => {
                "§725% chance to recover 1 arrow on enemy bow hit"
            }
            (Self::Nourishment, ServerLanguage::Zh) => "§7击杀敌人后立即恢复满饥饿值与饱和度",
            (Self::Nourishment, ServerLanguage::En) => "§7Restore full hunger & saturation on kill",
            (Self::BlazingArrows, ServerLanguage::Zh) => "§7箭矢命中敌人时有 15% 概率点燃目标 4 秒",
            (Self::BlazingArrows, ServerLanguage::En) => {
                "§715% chance for arrow hits to ignite target for 4s"
            }
        }
    }

    pub fn icon_item(self) -> ItemStack {
        match self {
            Self::Bulldozer => ItemStack::new(ITEM_BLAZE_POWDER, 1, 0),
            Self::Juggernaut => ItemStack::new(ITEM_GOLDEN_APPLE, 1, 0),
            Self::EnderMastery => ItemStack::new(ITEM_ENDER_PEARL, 1, 0),
            Self::ArrowRecovery => ItemStack::new(ITEM_ARROW, 1, 0),
            Self::Nourishment => ItemStack::new(ITEM_COOKED_BEEF, 1, 0),
            Self::BlazingArrows => ItemStack::new(ITEM_FIRE_CHARGE, 1, 0),
        }
    }
}

/// Returns the default set of enabled perks for a new player (empty — perks unlock via completed
/// matches and remain disabled by default until manually toggled ON).
pub fn default_enabled_perks() -> BTreeSet<SkywarsPerk> {
    BTreeSet::new()
}

/// Outcome of triggering arrow-hit perks (`ArrowRecovery` and `BlazingArrows`).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ArrowPerkTriggers {
    pub recovered_arrow: bool,
    pub ignited_target: bool,
}

/// Applies kill-triggered perks (`Bulldozer`, `Juggernaut`, `Nourishment`) to `killer`.
pub fn apply_kill_perks(
    server: &dyn ServerHandle,
    killer: Uuid,
    enabled: &BTreeSet<SkywarsPerk>,
) {
    if enabled.contains(&SkywarsPerk::Bulldozer) {
        server.add_potion_effect_if_stronger(killer, EFFECT_STRENGTH, 0, KILL_PERK_DURATION_TICKS);
    }
    if enabled.contains(&SkywarsPerk::Juggernaut) {
        server.add_potion_effect_if_stronger(
            killer,
            EFFECT_REGENERATION,
            0,
            KILL_PERK_DURATION_TICKS,
        );
    }
    if enabled.contains(&SkywarsPerk::Nourishment) {
        let current_hp = server.get_player(killer).map_or(20.0, |p| p.health);
        server.set_health(killer, current_hp, 20);
        server.set_food_saturation(killer, 20.0);
    }
}

/// Computes Ender Pearl landing self-damage (`0.0` with `EnderMastery`, else `5.0`).
pub fn pearl_landing_damage_for(enabled: &BTreeSet<SkywarsPerk>) -> f32 {
    if enabled.contains(&SkywarsPerk::EnderMastery) {
        0.0
    } else {
        DEFAULT_PEARL_LANDING_DAMAGE
    }
}

/// Evaluates and applies arrow-hit perks (`ArrowRecovery` 25%, `BlazingArrows` 15%) using
/// caller-supplied percentage rolls in `0..100`.
pub fn apply_arrow_hit_perks(
    server: &dyn ServerHandle,
    shooter: Uuid,
    victim: Uuid,
    enabled: &BTreeSet<SkywarsPerk>,
    recovery_roll_0_99: u32,
    blazing_roll_0_99: u32,
) -> ArrowPerkTriggers {
    let mut triggers = ArrowPerkTriggers::default();
    if enabled.contains(&SkywarsPerk::ArrowRecovery)
        && recovery_roll_0_99 < ARROW_RECOVERY_CHANCE_PERCENT
    {
        let _ = server.give_item(shooter, ItemStack::new(ITEM_ARROW, 1, 0));
        triggers.recovered_arrow = true;
    }
    if enabled.contains(&SkywarsPerk::BlazingArrows)
        && blazing_roll_0_99 < BLAZING_ARROWS_CHANCE_PERCENT
    {
        let cur = server.get_fire_ticks(victim);
        server.set_fire_ticks(victim, cur.max(BLAZING_ARROWS_FIRE_TICKS));
        triggers.ignited_target = true;
    }
    triggers
}
