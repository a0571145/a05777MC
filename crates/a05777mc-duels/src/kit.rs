//! Authentic 1.8.9 7-Mode PvP kits, mode enums, layout application, and inventory helpers.

use a05777mc_plugin::ServerHandle;
use a05777mc_types::{hide_flags, GameMode, ItemStack, ServerLanguage};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Standard MC 1.8.9 player window slot indices.
pub const SLOT_HELMET: usize = 5;
pub const SLOT_CHESTPLATE: usize = 6;
pub const SLOT_LEGGINGS: usize = 7;
pub const SLOT_BOOTS: usize = 8;
pub const MAIN_INV_START: usize = 9;
pub const MAIN_INV_END: usize = 36; // exclusive (9..=35 = 27 slots)
pub const HOTBAR_START: usize = 36;
pub const HOTBAR_END: usize = 45; // exclusive (36..=44 = 9 slots)
/// Total customizable inventory slots (27 main inventory + 9 hotbar).
pub const CUSTOMIZABLE_SLOT_COUNT: usize = 36;

/// 0-indexed hotbar slot (`7`, 8th hotbar slot) reserved for the Duels Leave-Queue Red Bed.
/// Free across all 4 `a05777mc-lobby` profiles (`MainHub`, `BedWars`, `Duels`, `LegacySingleBedWars`).
pub const QUEUE_LEAVE_HOTBAR_SLOT: u8 = 7;
/// Player window slot (`43`) for the Duels Leave-Queue Red Bed.
pub const QUEUE_LEAVE_WINDOW_SLOT: usize = HOTBAR_START + (QUEUE_LEAVE_HOTBAR_SLOT as usize);

/// Block & Item IDs (MC 1.8.9).
pub const BLOCK_STONE: u16 = 1;
pub const BLOCK_COBBLESTONE: u16 = 4;
pub const BLOCK_OAK_PLANKS: u16 = 5;
pub const BLOCK_WATER_FLOWING: u16 = 8;
pub const BLOCK_WATER_STILL: u16 = 9;
pub const BLOCK_LAVA_FLOWING: u16 = 10;
pub const BLOCK_LAVA_STILL: u16 = 11;
pub const BLOCK_OBSIDIAN: u16 = 49;
pub const BLOCK_FIRE: u16 = 51;

pub const ITEM_COBBLESTONE: i16 = 4;
pub const ITEM_OAK_PLANKS: i16 = 5;
pub const ITEM_WOOL: i16 = 35;
pub const ITEM_ANVIL: i16 = 145;
pub const ITEM_STAINED_GLASS_PANE: i16 = 160;
pub const ITEM_BARRIER: i16 = 166;
pub const ITEM_FLINT_AND_STEEL: i16 = 259;
pub const ITEM_BOW: i16 = 261;
pub const ITEM_ARROW: i16 = 262;
pub const ITEM_IRON_SWORD: i16 = 267;
pub const ITEM_DIAMOND_SWORD: i16 = 276;
pub const ITEM_DIAMOND_PICKAXE: i16 = 278;
pub const ITEM_DIAMOND_AXE: i16 = 279;
pub const ITEM_IRON_HELMET: i16 = 306;
pub const ITEM_IRON_CHESTPLATE: i16 = 307;
pub const ITEM_IRON_LEGGINGS: i16 = 308;
pub const ITEM_IRON_BOOTS: i16 = 309;
pub const ITEM_DIAMOND_HELMET: i16 = 310;
pub const ITEM_DIAMOND_CHESTPLATE: i16 = 311;
pub const ITEM_DIAMOND_LEGGINGS: i16 = 312;
pub const ITEM_DIAMOND_BOOTS: i16 = 313;
pub const ITEM_GOLDEN_APPLE: i16 = 322;
pub const ITEM_BUCKET: i16 = 325;
pub const ITEM_WATER_BUCKET: i16 = 326;
pub const ITEM_LAVA_BUCKET: i16 = 327;
pub const ITEM_REDSTONE: i16 = 331;
pub const ITEM_BOOK: i16 = 340;
pub const ITEM_COMPASS: i16 = 345;
pub const ITEM_FISHING_ROD: i16 = 346;
pub const ITEM_CLOCK: i16 = 347;
pub const ITEM_BED: i16 = 355;
pub const ITEM_COOKED_BEEF: i16 = 364;
pub const ITEM_ENDER_PEARL: i16 = 368;
pub const ITEM_POTION: i16 = 373;
pub const ITEM_BLAZE_POWDER: i16 = 377;
pub const ITEM_EMERALD: i16 = 388;
pub const ITEM_SKULL: i16 = 397;

/// Classic Flint and Steel damage value leaving exactly 5 uses on a 64-durability tool.
pub const CLASSIC_FLINT_AND_STEEL_DAMAGE: i16 = 59;

/// MC 1.8.9 potion damage metadata values.
pub const POTION_SWIFTNESS_II: i16 = 8226;
pub const POTION_STRENGTH_II: i16 = 8233;
pub const POTION_FIRE_RESISTANCE: i16 = 8259;
pub const POTION_SPLASH_HEALING_II: i16 = 16421;

/// MC 1.8.9 potion effect IDs.
pub const EFFECT_SPEED: i8 = 1;
pub const EFFECT_REGENERATION: i8 = 10;
pub const EFFECT_ABSORPTION: i8 = 22;

/// MC 1.8.9 enchantment IDs.
pub const ENCH_PROTECTION: i16 = 0;
pub const ENCH_SHARPNESS: i16 = 16;
pub const ENCH_FIRE_ASPECT: i16 = 20;
pub const ENCH_EFFICIENCY: i16 = 32;
pub const ENCH_UNBREAKING: i16 = 34;
pub const ENCH_POWER: i16 = 48;
pub const ENCH_PUNCH: i16 = 49;
pub const ENCH_FLAME: i16 = 50;
pub const ENCH_INFINITY: i16 = 51;

/// Duels combat kit mode (7 authentic 1.8.9 PvP modes).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DuelMode {
    Classic,
    NoDebuff,
    BuildUHC,
    Boxing,
    Bow,
    Op,
    Combo,
}

impl DuelMode {
    /// Canonical ordered list of all 7 supported Duels modes.
    pub const ALL: [Self; 7] = [
        Self::Classic,
        Self::NoDebuff,
        Self::BuildUHC,
        Self::Boxing,
        Self::Bow,
        Self::Op,
        Self::Combo,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "classic" | "c" | "cl" => Some(Self::Classic),
            "nodebuff" | "ndb" | "pot" | "potpvp" => Some(Self::NoDebuff),
            "builduhc" | "uhc" | "build" => Some(Self::BuildUHC),
            "boxing" | "box" => Some(Self::Boxing),
            "bow" | "archer" => Some(Self::Bow),
            "op" | "gapple" => Some(Self::Op),
            "combo" => Some(Self::Combo),
            _ => None,
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::NoDebuff => "nodebuff",
            Self::BuildUHC => "builduhc",
            Self::Boxing => "boxing",
            Self::Bow => "bow",
            Self::Op => "op",
            Self::Combo => "combo",
        }
    }

    pub const fn display_name(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::Classic, ServerLanguage::Zh) => "经典 Classic",
            (Self::Classic, ServerLanguage::En) => "Classic",
            (Self::NoDebuff, ServerLanguage::Zh) => "药水 NoDebuff",
            (Self::NoDebuff, ServerLanguage::En) => "NoDebuff",
            (Self::BuildUHC, ServerLanguage::Zh) => "建筑极限 BuildUHC",
            (Self::BuildUHC, ServerLanguage::En) => "BuildUHC",
            (Self::Boxing, ServerLanguage::Zh) => "拳击 Boxing",
            (Self::Boxing, ServerLanguage::En) => "Boxing",
            (Self::Bow, ServerLanguage::Zh) => "弓箭 Bow",
            (Self::Bow, ServerLanguage::En) => "Bow",
            (Self::Op, ServerLanguage::Zh) => "神装 OP",
            (Self::Op, ServerLanguage::En) => "OP",
            (Self::Combo, ServerLanguage::Zh) => "连击 Combo",
            (Self::Combo, ServerLanguage::En) => "Combo",
        }
    }

    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::NoDebuff => "NoDebuff",
            Self::BuildUHC => "BuildUHC",
            Self::Boxing => "Boxing",
            Self::Bow => "Bow",
            Self::Op => "OP",
            Self::Combo => "Combo",
        }
    }

    /// Returns `true` if vanilla hunger exhaustion drain should be enabled during `Active` combat.
    pub const fn uses_hunger_drain(self) -> bool {
        matches!(
            self,
            Self::NoDebuff | Self::BuildUHC | Self::Bow | Self::Op | Self::Combo
        )
    }

    /// Returns `true` if Ender Pearl cooldown & physics are active in this mode.
    pub const fn uses_ender_pearls(self) -> bool {
        matches!(self, Self::NoDebuff | Self::Combo)
    }

    /// Returns `true` if opt-in armor durability wear is enabled during `Active` combat.
    pub const fn uses_armor_durability_damage(self) -> bool {
        matches!(self, Self::Op | Self::Combo)
    }

    /// Returns `true` if melee hits deal zero HP damage while preserving knockback & hit counting.
    pub const fn uses_zero_damage_melee(self) -> bool {
        matches!(self, Self::Boxing)
    }

    /// Returns the mode's hurt-resistance (`max_no_damage_ticks`) setting (`4` for Combo, `20` otherwise).
    pub const fn max_no_damage_ticks(self) -> i32 {
        match self {
            Self::Combo => 4,
            _ => 20,
        }
    }
}

/// Team size for a duel match.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum TeamSize {
    OneVOne,
    TwoVTwo,
}

impl TeamSize {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1v1" | "1" | "solo" => Some(Self::OneVOne),
            "2v2" | "2" | "doubles" | "duo" => Some(Self::TwoVTwo),
            _ => None,
        }
    }

    pub const fn players_per_team(self) -> usize {
        match self {
            Self::OneVOne => 1,
            Self::TwoVTwo => 2,
        }
    }

    pub const fn total_players(self) -> usize {
        self.players_per_team() * 2
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::OneVOne => "1v1",
            Self::TwoVTwo => "2v2",
        }
    }
}

/// Queue bucket key combining [`DuelMode`] and [`TeamSize`].
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct QueueKey {
    pub mode: DuelMode,
    pub size: TeamSize,
}

impl QueueKey {
    pub const fn new(mode: DuelMode, size: TeamSize) -> Self {
        Self { mode, size }
    }

    pub fn display_label(self, lang: ServerLanguage) -> String {
        format!("{} {}", self.mode.display_name(lang), self.size.label())
    }
}

/// Side assignment within a duel match.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum DuelTeam {
    A,
    B,
}

impl DuelTeam {
    pub const fn opposite(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Returns `true` if `perm` is a strict bijection over `0..36` (zero duping / zero missing slots).
pub fn is_valid_layout_bijection(perm: &[u8; CUSTOMIZABLE_SLOT_COUNT]) -> bool {
    let mut seen = [false; CUSTOMIZABLE_SLOT_COUNT];
    for &src in perm {
        let idx = usize::from(src);
        if idx >= CUSTOMIZABLE_SLOT_COUNT || seen[idx] {
            return false;
        }
        seen[idx] = true;
    }
    true
}

/// Identity permutation `[0, 1, ..., 35]` preserving the default kit slot positions.
pub const fn identity_layout() -> [u8; CUSTOMIZABLE_SLOT_COUNT] {
    let mut out = [0u8; CUSTOMIZABLE_SLOT_COUNT];
    let mut i = 0;
    while i < CUSTOMIZABLE_SLOT_COUNT {
        out[i] = i as u8;
        i += 1;
    }
    out
}

/// Builds the dedicated Leave-Queue Red Bed (`355:0`) placed in hotbar slot 7 (`window slot 43`).
pub fn queue_leave_bed_item(lang: ServerLanguage, key: QueueKey) -> ItemStack {
    let label = key.display_label(lang);
    let name = lang.tr(
        "§c§l退出排队 §7(右键点击)",
        "§c§lLeave Queue §7(Right Click)",
    );
    let lore = if lang.is_en() {
        vec![
            format!("§7Queued: §e{label}"),
            String::new(),
            "§eRight-click to leave queue".to_string(),
        ]
    } else {
        vec![
            format!("§7当前排队：§e{label}"),
            String::new(),
            "§e右键点击立即退出排队".to_string(),
        ]
    };
    ItemStack::new(ITEM_BED, 1, 0)
        .with_display(name, lore)
        .with_hide_flags(hide_flags::ALL)
}

/// Returns `true` if `item` is our dedicated Duels Leave-Queue Red Bed (`355:0` with custom NBT
/// display name containing `"退出排队"` or `"Leave Queue"`).
pub fn is_queue_leave_item(item: &ItemStack) -> bool {
    if item.is_empty()
        || item.item_id != ITEM_BED
        || item.damage != 0
        || item.nbt_bytes.is_none()
    {
        return false;
    }
    item.display_name()
        .is_some_and(|name| name.contains("退出排队") || name.contains("Leave Queue"))
}

/// Builds the BuildUHC instant-heal Golden Head item (`322:0`, localized display name).
pub fn build_golden_head(count: i8, lang: ServerLanguage) -> ItemStack {
    let name = lang.tr("§6§l金头", "§6§lGolden Head");
    let lore = if lang.is_en() {
        vec![
            "§7Right-click for instant heal:".to_string(),
            "§dRegen III (4s) §7• §bSpeed II (8s)".to_string(),
            "§eAbsorption I (2m)".to_string(),
        ]
    } else {
        vec![
            "§7右键立即回复生命：".to_string(),
            "§d生命恢复 III (4秒) §7• §b迅捷 II (8秒)".to_string(),
            "§e伤害吸收 I (2分钟)".to_string(),
        ]
    };
    ItemStack::new(ITEM_GOLDEN_APPLE, count, 0).with_display(name, lore)
}

/// Returns `true` if `item` is a BuildUHC Golden Head (`322:0` named `"Golden Head"` or `"金头"`).
pub fn is_golden_head(item: &ItemStack) -> bool {
    if item.is_empty() || item.item_id != ITEM_GOLDEN_APPLE || item.damage != 0 {
        return false;
    }
    item.display_name()
        .is_some_and(|name| name.contains("Golden Head") || name.contains("金头"))
}

/// Returns `true` if `block_id` is an allowed placeable/generated block in BuildUHC duels.
pub const fn is_builduhc_allowed_block(block_id: u16) -> bool {
    matches!(
        block_id,
        BLOCK_STONE
            | BLOCK_COBBLESTONE
            | BLOCK_OAK_PLANKS
            | BLOCK_WATER_FLOWING
            | BLOCK_WATER_STILL
            | BLOCK_LAVA_FLOWING
            | BLOCK_LAVA_STILL
            | BLOCK_OBSIDIAN
            | BLOCK_FIRE
    )
}

/// Returns `true` if `block_id` is a water or lava block (`8`, `9`, `10`, `11`).
pub const fn is_liquid_block(block_id: u16) -> bool {
    matches!(
        block_id,
        BLOCK_WATER_FLOWING | BLOCK_WATER_STILL | BLOCK_LAVA_FLOWING | BLOCK_LAVA_STILL
    )
}

/// Builds the Classic Duels kit slot map `(player_window_slot, ItemStack)`.
pub fn build_classic_kit() -> Vec<(usize, ItemStack)> {
    let unb3 = &[(ENCH_UNBREAKING, 3)];
    vec![
        (
            SLOT_HELMET,
            ItemStack::new(ITEM_IRON_HELMET, 1, 0).with_enchants(unb3),
        ),
        (
            SLOT_CHESTPLATE,
            ItemStack::new(ITEM_IRON_CHESTPLATE, 1, 0).with_enchants(unb3),
        ),
        (
            SLOT_LEGGINGS,
            ItemStack::new(ITEM_IRON_LEGGINGS, 1, 0).with_enchants(unb3),
        ),
        (
            SLOT_BOOTS,
            ItemStack::new(ITEM_IRON_BOOTS, 1, 0).with_enchants(unb3),
        ),
        (
            HOTBAR_START,
            ItemStack::new(ITEM_IRON_SWORD, 1, 0).with_enchants(unb3),
        ),
        (
            HOTBAR_START + 1,
            ItemStack::new(ITEM_FISHING_ROD, 1, 0).with_enchants(unb3),
        ),
        (
            HOTBAR_START + 2,
            ItemStack::new(ITEM_BOW, 1, 0).with_enchants(unb3),
        ),
        (
            HOTBAR_START + 3,
            ItemStack::new(ITEM_FLINT_AND_STEEL, 1, CLASSIC_FLINT_AND_STEEL_DAMAGE),
        ),
        (HOTBAR_START + 8, ItemStack::new(ITEM_ARROW, 5, 0)),
    ]
}

/// Builds the NoDebuff Duels kit slot map `(player_window_slot, ItemStack)`.
pub fn build_nodebuff_kit() -> Vec<(usize, ItemStack)> {
    let armor_ench = &[(ENCH_PROTECTION, 2), (ENCH_UNBREAKING, 3)];
    let sword_ench = &[
        (ENCH_SHARPNESS, 2),
        (ENCH_FIRE_ASPECT, 2),
        (ENCH_UNBREAKING, 3),
    ];

    let mut items = Vec::with_capacity(4 + 9 + 27);
    items.push((
        SLOT_HELMET,
        ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0).with_enchants(armor_ench),
    ));
    items.push((
        SLOT_CHESTPLATE,
        ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0).with_enchants(armor_ench),
    ));
    items.push((
        SLOT_LEGGINGS,
        ItemStack::new(ITEM_DIAMOND_LEGGINGS, 1, 0).with_enchants(armor_ench),
    ));
    items.push((
        SLOT_BOOTS,
        ItemStack::new(ITEM_DIAMOND_BOOTS, 1, 0).with_enchants(armor_ench),
    ));

    // Hotbar
    items.push((
        HOTBAR_START,
        ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0).with_enchants(sword_ench),
    ));
    items.push((HOTBAR_START + 1, ItemStack::new(ITEM_ENDER_PEARL, 16, 0)));
    items.push((
        HOTBAR_START + 2,
        ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
    ));
    items.push((
        HOTBAR_START + 3,
        ItemStack::new(ITEM_POTION, 1, POTION_FIRE_RESISTANCE),
    ));
    for offset in 4..=7 {
        items.push((
            HOTBAR_START + offset,
            ItemStack::new(ITEM_POTION, 1, POTION_SPLASH_HEALING_II),
        ));
    }
    items.push((HOTBAR_START + 8, ItemStack::new(ITEM_COOKED_BEEF, 64, 0)));

    // Main inventory (slot 9 = second Speed II, slots 10..=35 = 26 Splash Healing II)
    items.push((
        MAIN_INV_START,
        ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
    ));
    for slot in (MAIN_INV_START + 1)..MAIN_INV_END {
        items.push((
            slot,
            ItemStack::new(ITEM_POTION, 1, POTION_SPLASH_HEALING_II),
        ));
    }

    items
}

/// Builds the BuildUHC Duels kit slot map `(player_window_slot, ItemStack)`.
pub fn build_builduhc_kit(lang: ServerLanguage) -> Vec<(usize, ItemStack)> {
    let armor_ench = &[(ENCH_PROTECTION, 2), (ENCH_UNBREAKING, 3)];
    let sword_ench = &[(ENCH_SHARPNESS, 3), (ENCH_UNBREAKING, 3)];
    let unb3 = &[(ENCH_UNBREAKING, 3)];
    let bow_ench = &[(ENCH_POWER, 2), (ENCH_UNBREAKING, 3)];
    let eff3 = &[(ENCH_EFFICIENCY, 3)];

    vec![
        // Armor
        (
            SLOT_HELMET,
            ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_CHESTPLATE,
            ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_LEGGINGS,
            ItemStack::new(ITEM_DIAMOND_LEGGINGS, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_BOOTS,
            ItemStack::new(ITEM_DIAMOND_BOOTS, 1, 0).with_enchants(armor_ench),
        ),
        // Hotbar (slots 0..=8 -> 36..=44)
        (
            HOTBAR_START,
            ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0).with_enchants(sword_ench),
        ),
        (
            HOTBAR_START + 1,
            ItemStack::new(ITEM_FISHING_ROD, 1, 0).with_enchants(unb3),
        ),
        (
            HOTBAR_START + 2,
            ItemStack::new(ITEM_BOW, 1, 0).with_enchants(bow_ench),
        ),
        (HOTBAR_START + 3, ItemStack::new(ITEM_GOLDEN_APPLE, 6, 0)),
        (HOTBAR_START + 4, build_golden_head(3, lang)),
        (HOTBAR_START + 5, ItemStack::new(ITEM_WATER_BUCKET, 1, 0)),
        (HOTBAR_START + 6, ItemStack::new(ITEM_LAVA_BUCKET, 1, 0)),
        (HOTBAR_START + 7, ItemStack::new(ITEM_COBBLESTONE, 64, 0)),
        (HOTBAR_START + 8, ItemStack::new(ITEM_OAK_PLANKS, 64, 0)),
        // Main inventory
        (MAIN_INV_START, ItemStack::new(ITEM_WATER_BUCKET, 1, 0)),
        (MAIN_INV_START + 1, ItemStack::new(ITEM_LAVA_BUCKET, 1, 0)),
        (
            MAIN_INV_START + 2,
            ItemStack::new(ITEM_DIAMOND_PICKAXE, 1, 0).with_enchants(eff3),
        ),
        (
            MAIN_INV_START + 3,
            ItemStack::new(ITEM_DIAMOND_AXE, 1, 0).with_enchants(eff3),
        ),
        (MAIN_INV_START + 4, ItemStack::new(ITEM_ARROW, 32, 0)),
        (MAIN_INV_START + 5, ItemStack::new(ITEM_COOKED_BEEF, 64, 0)),
    ]
}

/// Builds the Boxing Duels kit slot map (no armor, Unbreaking III Diamond Sword).
pub fn build_boxing_kit() -> Vec<(usize, ItemStack)> {
    let unb3 = &[(ENCH_UNBREAKING, 3)];
    vec![(
        HOTBAR_START,
        ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0).with_enchants(unb3),
    )]
}

/// Builds the Bow / Archer Duels kit slot map.
pub fn build_bow_kit() -> Vec<(usize, ItemStack)> {
    let armor_ench = &[(ENCH_PROTECTION, 1), (ENCH_UNBREAKING, 3)];
    let bow_ench = &[
        (ENCH_POWER, 3),
        (ENCH_PUNCH, 1),
        (ENCH_FLAME, 1),
        (ENCH_INFINITY, 1),
        (ENCH_UNBREAKING, 3),
    ];
    vec![
        (
            SLOT_HELMET,
            ItemStack::new(ITEM_IRON_HELMET, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_CHESTPLATE,
            ItemStack::new(ITEM_IRON_CHESTPLATE, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_LEGGINGS,
            ItemStack::new(ITEM_IRON_LEGGINGS, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_BOOTS,
            ItemStack::new(ITEM_IRON_BOOTS, 1, 0).with_enchants(armor_ench),
        ),
        (
            HOTBAR_START,
            ItemStack::new(ITEM_BOW, 1, 0).with_enchants(bow_ench),
        ),
        (HOTBAR_START + 1, ItemStack::new(ITEM_COOKED_BEEF, 16, 0)),
        (HOTBAR_START + 8, ItemStack::new(ITEM_ARROW, 1, 0)),
    ]
}

/// Builds the OP / Gapple Duels kit slot map (Prot IV Unb III diamond + 1 spare set).
pub fn build_op_kit() -> Vec<(usize, ItemStack)> {
    let armor_ench = &[(ENCH_PROTECTION, 4), (ENCH_UNBREAKING, 3)];
    let sword_ench = &[
        (ENCH_SHARPNESS, 5),
        (ENCH_FIRE_ASPECT, 2),
        (ENCH_UNBREAKING, 3),
    ];
    vec![
        // Equipped Armor
        (
            SLOT_HELMET,
            ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_CHESTPLATE,
            ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_LEGGINGS,
            ItemStack::new(ITEM_DIAMOND_LEGGINGS, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_BOOTS,
            ItemStack::new(ITEM_DIAMOND_BOOTS, 1, 0).with_enchants(armor_ench),
        ),
        // Hotbar
        (
            HOTBAR_START,
            ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0).with_enchants(sword_ench),
        ),
        (HOTBAR_START + 1, ItemStack::new(ITEM_GOLDEN_APPLE, 64, 1)),
        (
            HOTBAR_START + 2,
            ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
        ),
        (
            HOTBAR_START + 3,
            ItemStack::new(ITEM_POTION, 1, POTION_STRENGTH_II),
        ),
        (
            HOTBAR_START + 4,
            ItemStack::new(ITEM_POTION, 1, POTION_FIRE_RESISTANCE),
        ),
        (
            HOTBAR_START + 5,
            ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
        ),
        (
            HOTBAR_START + 6,
            ItemStack::new(ITEM_POTION, 1, POTION_STRENGTH_II),
        ),
        // Main inv: 1 spare Prot IV Unb III diamond armor set
        (
            MAIN_INV_START,
            ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 1,
            ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 2,
            ItemStack::new(ITEM_DIAMOND_LEGGINGS, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 3,
            ItemStack::new(ITEM_DIAMOND_BOOTS, 1, 0).with_enchants(armor_ench),
        ),
    ]
}

/// Builds the Combo Duels kit slot map (Prot IV Unb III diamond + 2 spare sets + 16 pearls).
pub fn build_combo_kit() -> Vec<(usize, ItemStack)> {
    let armor_ench = &[(ENCH_PROTECTION, 4), (ENCH_UNBREAKING, 3)];
    let sword_ench = &[(ENCH_SHARPNESS, 5), (ENCH_UNBREAKING, 3)];
    vec![
        // Equipped Armor
        (
            SLOT_HELMET,
            ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_CHESTPLATE,
            ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_LEGGINGS,
            ItemStack::new(ITEM_DIAMOND_LEGGINGS, 1, 0).with_enchants(armor_ench),
        ),
        (
            SLOT_BOOTS,
            ItemStack::new(ITEM_DIAMOND_BOOTS, 1, 0).with_enchants(armor_ench),
        ),
        // Hotbar
        (
            HOTBAR_START,
            ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0).with_enchants(sword_ench),
        ),
        (HOTBAR_START + 1, ItemStack::new(ITEM_GOLDEN_APPLE, 64, 1)),
        (
            HOTBAR_START + 2,
            ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
        ),
        (
            HOTBAR_START + 3,
            ItemStack::new(ITEM_POTION, 1, POTION_STRENGTH_II),
        ),
        (
            HOTBAR_START + 4,
            ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
        ),
        (
            HOTBAR_START + 5,
            ItemStack::new(ITEM_POTION, 1, POTION_STRENGTH_II),
        ),
        (HOTBAR_START + 6, ItemStack::new(ITEM_ENDER_PEARL, 16, 0)),
        // Main inv: 2 complete spare Prot IV Unb III diamond armor sets
        (
            MAIN_INV_START,
            ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 1,
            ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 2,
            ItemStack::new(ITEM_DIAMOND_LEGGINGS, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 3,
            ItemStack::new(ITEM_DIAMOND_BOOTS, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 4,
            ItemStack::new(ITEM_DIAMOND_HELMET, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 5,
            ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 6,
            ItemStack::new(ITEM_DIAMOND_LEGGINGS, 1, 0).with_enchants(armor_ench),
        ),
        (
            MAIN_INV_START + 7,
            ItemStack::new(ITEM_DIAMOND_BOOTS, 1, 0).with_enchants(armor_ench),
        ),
    ]
}

/// Builds the canonical kit for any [`DuelMode`].
pub fn build_mode_kit(mode: DuelMode, lang: ServerLanguage) -> Vec<(usize, ItemStack)> {
    match mode {
        DuelMode::Classic => build_classic_kit(),
        DuelMode::NoDebuff => build_nodebuff_kit(),
        DuelMode::BuildUHC => build_builduhc_kit(lang),
        DuelMode::Boxing => build_boxing_kit(),
        DuelMode::Bow => build_bow_kit(),
        DuelMode::Op => build_op_kit(),
        DuelMode::Combo => build_combo_kit(),
    }
}

/// Splits a canonical kit into `(armor_slots [5..=8], customizable_inv_slots [9..=44 -> 0..36])`.
pub fn split_kit_slots(
    mode: DuelMode,
    lang: ServerLanguage,
) -> ([Option<ItemStack>; 4], [Option<ItemStack>; CUSTOMIZABLE_SLOT_COUNT]) {
    let mut armor: [Option<ItemStack>; 4] = Default::default();
    let mut inv: [Option<ItemStack>; CUSTOMIZABLE_SLOT_COUNT] = [const { None }; CUSTOMIZABLE_SLOT_COUNT];
    for (slot, item) in build_mode_kit(mode, lang) {
        if (SLOT_HELMET..=SLOT_BOOTS).contains(&slot) {
            armor[slot - SLOT_HELMET] = Some(item);
        } else if (MAIN_INV_START..HOTBAR_END).contains(&slot) {
            inv[slot - MAIN_INV_START] = Some(item);
        }
    }
    (armor, inv)
}

/// Resets all mode-specific combat modifiers (hunger drain, i-frames, zero-damage melee, armor wear).
pub fn reset_combat_modifiers(server: &dyn ServerHandle, uuid: Uuid) {
    server.set_hunger_drain(uuid, false);
    server.set_player_max_no_damage_ticks(uuid, 20);
    server.set_player_zero_damage_melee(uuid, false);
    server.set_player_armor_durability_damage(uuid, false);
}

/// Resets player combat vitals and applies the requested [`DuelMode`] kit using default slot order.
pub fn prepare_player_for_duel(server: &dyn ServerHandle, uuid: Uuid, mode: DuelMode) {
    prepare_player_for_duel_with_layout(server, uuid, mode, None);
}

/// Resets player combat vitals and applies the requested [`DuelMode`] kit, optionally applying a
/// strict 36-slot bijection permutation from the player's saved Kit Layout Editor preferences.
pub fn prepare_player_for_duel_with_layout(
    server: &dyn ServerHandle,
    uuid: Uuid,
    mode: DuelMode,
    layout: Option<&[u8; CUSTOMIZABLE_SLOT_COUNT]>,
) {
    let lang = server.language();
    let _ = server.set_gamemode(uuid, GameMode::Survival);
    server.set_player_flight(uuid, false, false);
    server.set_invisible(uuid, false);
    server.set_health(uuid, 20.0, 20);
    server.set_food_saturation(uuid, 5.0);
    reset_combat_modifiers(server, uuid);
    server.set_fire_ticks(uuid, 0);
    server.clear_potion_effects(uuid);
    server.set_experience(uuid, 0.0, 0, 0);
    server.clear_inventory(uuid);

    let (armor, canonical_inv) = split_kit_slots(mode, lang);
    for (idx, piece) in armor.into_iter().enumerate() {
        if let Some(item) = piece {
            server.set_player_slot(uuid, SLOT_HELMET + idx, Some(item));
        }
    }

    let perm = match layout {
        Some(p) if is_valid_layout_bijection(p) => *p,
        _ => identity_layout(),
    };
    for (dest_idx, &src_idx) in perm.iter().enumerate() {
        if let Some(item) = &canonical_inv[usize::from(src_idx)] {
            server.set_player_slot(uuid, MAIN_INV_START + dest_idx, Some(item.clone()));
        }
    }
    server.set_held_slot(uuid, 0);
}

/// Counts remaining Splash Instant Health II potions (`373:16421`) in the player's inventory.
pub fn count_remaining_splash_heals(server: &dyn ServerHandle, uuid: Uuid) -> usize {
    server
        .get_player_inventory(uuid)
        .into_iter()
        .skip(MAIN_INV_START)
        .take(HOTBAR_END - MAIN_INV_START)
        .flatten()
        .filter(|item| {
            !item.is_empty()
                && item.item_id == ITEM_POTION
                && item.damage == POTION_SPLASH_HEALING_II
        })
        .map(|item| usize::try_from(item.count).unwrap_or(0))
        .sum()
}

/// Returns `true` if `item` is a splash potion (`item_id == 373` and splash bit `0x4000` set).
pub const fn is_splash_potion(item: &ItemStack) -> bool {
    item.item_id == ITEM_POTION && (item.damage & 0x4000) != 0
}
