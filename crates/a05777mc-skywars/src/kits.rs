//! Solo SkyWars modes, 8 classic free kits, canonical MC 1.8.9–26.4.1 item/block/enchantment IDs,
//! waiting cage hotbar tools, and kit equipment helpers.

use a05777mc_plugin::ServerHandle;
use a05777mc_types::{hide_flags, ItemStack, ServerLanguage};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Standard MC 1.8.9 player window slot indices.
pub const SLOT_HELMET: usize = 5;
pub const SLOT_CHESTPLATE: usize = 6;
pub const SLOT_LEGGINGS: usize = 7;
pub const SLOT_BOOTS: usize = 8;
pub const MAIN_INV_START: usize = 9;
pub const MAIN_INV_END: usize = 36;
pub const HOTBAR_START: usize = 36;
pub const HOTBAR_END: usize = 45;

/// Waiting/Countdown hotbar slots inside glass cages.
pub const WAITING_SLOT_KIT_BOW: usize = HOTBAR_START; // 36 (hotbar 0)
pub const WAITING_SLOT_PERK_BLAZE: usize = HOTBAR_START + 1; // 37 (hotbar 1)
pub const WAITING_SLOT_LEAVE_BED: usize = HOTBAR_START + 8; // 44 (hotbar 8)

/// Native server window ID for vanilla Enchanting Table (`116`).
pub const WINDOW_ID_ENCHANTING_TABLE: u8 = 53;
/// Native server window ID for vanilla Anvil (`145`).
pub const WINDOW_ID_ANVIL: u8 = 54;

/// Canonical MC 1.8.9 block IDs used by SkyWars mechanics.
pub const BLOCK_STONE: u16 = 1;
pub const BLOCK_GRASS: u16 = 2;
pub const BLOCK_DIRT: u16 = 3;
pub const BLOCK_COBBLESTONE: u16 = 4;
pub const BLOCK_OAK_PLANKS: u16 = 5;
pub const BLOCK_WATER_FLOWING: u16 = 8;
pub const BLOCK_WATER_STILL: u16 = 9;
pub const BLOCK_LAVA_FLOWING: u16 = 10;
pub const BLOCK_LAVA_STILL: u16 = 11;
pub const BLOCK_SAND: u16 = 12;
pub const BLOCK_GOLD_ORE: u16 = 14;
pub const BLOCK_IRON_ORE: u16 = 15;
pub const BLOCK_COAL_ORE: u16 = 16;
pub const BLOCK_LOG: u16 = 17;
pub const BLOCK_GLASS: u16 = 20;
pub const BLOCK_SANDSTONE: u16 = 24;
pub const BLOCK_WOOL: u16 = 35;
pub const BLOCK_TNT: u16 = 46;
pub const BLOCK_OBSIDIAN: u16 = 49;
pub const BLOCK_FIRE: u16 = 51;
pub const BLOCK_CHEST: u16 = 54;
pub const BLOCK_DIAMOND_ORE: u16 = 56;
pub const BLOCK_ENCHANTING_TABLE: u16 = 116;
pub const BLOCK_ANVIL: u16 = 145;
pub const BLOCK_LOG2: u16 = 162;

/// Canonical MC 1.8.9 item IDs.
pub const ITEM_DIRT: i16 = 3;
pub const ITEM_COBBLESTONE: i16 = 4;
pub const ITEM_OAK_PLANKS: i16 = 5;
pub const ITEM_SAND: i16 = 12;
pub const ITEM_OAK_LOG: i16 = 17;
pub const ITEM_SANDSTONE: i16 = 24;
pub const ITEM_WOOL: i16 = 35;
pub const ITEM_TNT: i16 = 46;
pub const ITEM_LOG2: i16 = 162;
pub const ITEM_BARRIER: i16 = 166;
pub const ITEM_IRON_PICKAXE: i16 = 257;
pub const ITEM_IRON_AXE: i16 = 258;
pub const ITEM_FLINT_AND_STEEL: i16 = 259;
pub const ITEM_BOW: i16 = 261;
pub const ITEM_ARROW: i16 = 262;
pub const ITEM_COAL: i16 = 263;
pub const ITEM_DIAMOND: i16 = 264;
pub const ITEM_IRON_INGOT: i16 = 265;
pub const ITEM_GOLD_INGOT: i16 = 266;
pub const ITEM_IRON_SWORD: i16 = 267;
pub const ITEM_WOODEN_PICKAXE: i16 = 270;
pub const ITEM_STONE_SWORD: i16 = 272;
pub const ITEM_STONE_PICKAXE: i16 = 274;
pub const ITEM_STONE_AXE: i16 = 275;
pub const ITEM_DIAMOND_SWORD: i16 = 276;
pub const ITEM_DIAMOND_PICKAXE: i16 = 278;
pub const ITEM_DIAMOND_AXE: i16 = 279;
pub const ITEM_STICK: i16 = 280;
pub const ITEM_GOLD_SWORD: i16 = 283;
pub const ITEM_GOLD_PICKAXE: i16 = 285;
pub const ITEM_BREAD: i16 = 297;
pub const ITEM_LEATHER_HELMET: i16 = 298;
pub const ITEM_LEATHER_CHESTPLATE: i16 = 299;
pub const ITEM_LEATHER_LEGGINGS: i16 = 300;
pub const ITEM_LEATHER_BOOTS: i16 = 301;
pub const ITEM_CHAIN_HELMET: i16 = 302;
pub const ITEM_CHAIN_CHESTPLATE: i16 = 303;
pub const ITEM_CHAIN_LEGGINGS: i16 = 304;
pub const ITEM_CHAIN_BOOTS: i16 = 305;
pub const ITEM_IRON_HELMET: i16 = 306;
pub const ITEM_IRON_CHESTPLATE: i16 = 307;
pub const ITEM_IRON_LEGGINGS: i16 = 308;
pub const ITEM_IRON_BOOTS: i16 = 309;
pub const ITEM_DIAMOND_HELMET: i16 = 310;
pub const ITEM_DIAMOND_CHESTPLATE: i16 = 311;
pub const ITEM_DIAMOND_LEGGINGS: i16 = 312;
pub const ITEM_DIAMOND_BOOTS: i16 = 313;
pub const ITEM_GOLD_HELMET: i16 = 314;
pub const ITEM_GOLD_CHESTPLATE: i16 = 315;
pub const ITEM_GOLD_LEGGINGS: i16 = 316;
pub const ITEM_GOLD_BOOTS: i16 = 317;
pub const ITEM_COOKED_PORKCHOP: i16 = 320;
pub const ITEM_GOLDEN_APPLE: i16 = 322;
pub const ITEM_BUCKET: i16 = 325;
pub const ITEM_WATER_BUCKET: i16 = 326;
pub const ITEM_LAVA_BUCKET: i16 = 327;
pub const ITEM_SNOWBALL: i16 = 332;
pub const ITEM_PAPER: i16 = 339;
pub const ITEM_BOOK: i16 = 340;
pub const ITEM_SLIMEBALL: i16 = 341;
pub const ITEM_EGG: i16 = 344;
pub const ITEM_COMPASS: i16 = 345;
pub const ITEM_FISHING_ROD: i16 = 346;
pub const ITEM_CLOCK: i16 = 347;
pub const ITEM_DYE: i16 = 351;
pub const DYE_LAPIS: i16 = 4;
pub const DYE_GRAY: i16 = 8;
pub const ITEM_BED: i16 = 355;
pub const ITEM_COOKED_BEEF: i16 = 364;
pub const ITEM_ENDER_PEARL: i16 = 368;
pub const ITEM_POTION: i16 = 373;
pub const ITEM_BLAZE_POWDER: i16 = 377;
pub const ITEM_EXP_BOTTLE: i16 = 384;
pub const ITEM_FIRE_CHARGE: i16 = 385;
pub const ITEM_SKULL: i16 = 397;

/// Canonical MC 1.8.9 potion damage metadata values.
pub const POTION_REGEN_I: i16 = 8193;
pub const POTION_SWIFTNESS_II: i16 = 8226;
pub const POTION_STRENGTH_II: i16 = 8233;
pub const POTION_FIRE_RESISTANCE: i16 = 8259;
pub const POTION_SPLASH_HEALING_II: i16 = 16421;

/// Canonical MC 1.8.9 status effect IDs.
pub const EFFECT_STRENGTH: i8 = 5;
pub const EFFECT_REGENERATION: i8 = 10;

/// Canonical MC 1.8.9 enchantment IDs.
pub const ENCH_PROTECTION: i16 = 0;
pub const ENCH_PROJECTILE_PROTECTION: i16 = 4;
pub const ENCH_SHARPNESS: i16 = 16;
pub const ENCH_KNOCKBACK: i16 = 19;
pub const ENCH_FIRE_ASPECT: i16 = 20;
pub const ENCH_EFFICIENCY: i16 = 32;
pub const ENCH_POWER: i16 = 48;
pub const ENCH_FLAME: i16 = 50;

/// Solo SkyWars game mode (`"normal"` or `"insane"`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkywarsMode {
    SoloNormal,
    SoloInsane,
}

impl SkywarsMode {
    pub const ALL: [Self; 2] = [Self::SoloNormal, Self::SoloInsane];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "normal" | "n" | "solo_normal" | "solonormal" => Some(Self::SoloNormal),
            "insane" | "i" | "solo_insane" | "soloinsane" => Some(Self::SoloInsane),
            _ => None,
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::SoloNormal => "normal",
            Self::SoloInsane => "insane",
        }
    }

    pub const fn display_name(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::SoloNormal, ServerLanguage::Zh) => "单人普通模式",
            (Self::SoloNormal, ServerLanguage::En) => "Solo Normal",
            (Self::SoloInsane, ServerLanguage::Zh) => "单人疯狂模式",
            (Self::SoloInsane, ServerLanguage::En) => "Solo Insane",
        }
    }

    pub const fn short_label(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::SoloNormal, ServerLanguage::Zh) => "普通",
            (Self::SoloNormal, ServerLanguage::En) => "Normal",
            (Self::SoloInsane, ServerLanguage::Zh) => "疯狂",
            (Self::SoloInsane, ServerLanguage::En) => "Insane",
        }
    }
}

/// 8 classic free Solo SkyWars kits available to every player.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkywarsKit {
    #[default]
    Default,
    Knight,
    Armorer,
    Scout,
    Ecologist,
    Archer,
    Pyro,
    Farmer,
}

impl SkywarsKit {
    pub const ALL: [Self; 8] = [
        Self::Default,
        Self::Knight,
        Self::Armorer,
        Self::Scout,
        Self::Ecologist,
        Self::Archer,
        Self::Pyro,
        Self::Farmer,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "rookie" | "starter" | "默认" => Some(Self::Default),
            "knight" | "骑士" => Some(Self::Knight),
            "armorer" | "armourer" | "护甲师" => Some(Self::Armorer),
            "scout" | "斥候" => Some(Self::Scout),
            "ecologist" | "eco" | "生态学者" => Some(Self::Ecologist),
            "archer" | "bow" | "弓箭手" => Some(Self::Archer),
            "pyro" | "fire" | "纵火者" => Some(Self::Pyro),
            "farmer" | "农夫" => Some(Self::Farmer),
            _ => None,
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Knight => "knight",
            Self::Armorer => "armorer",
            Self::Scout => "scout",
            Self::Ecologist => "ecologist",
            Self::Archer => "archer",
            Self::Pyro => "pyro",
            Self::Farmer => "farmer",
        }
    }

    pub const fn display_name(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::Default, ServerLanguage::Zh) => "默认职业",
            (Self::Default, ServerLanguage::En) => "Default",
            (Self::Knight, ServerLanguage::Zh) => "骑士",
            (Self::Knight, ServerLanguage::En) => "Knight",
            (Self::Armorer, ServerLanguage::Zh) => "护甲师",
            (Self::Armorer, ServerLanguage::En) => "Armorer",
            (Self::Scout, ServerLanguage::Zh) => "斥候",
            (Self::Scout, ServerLanguage::En) => "Scout",
            (Self::Ecologist, ServerLanguage::Zh) => "生态学者",
            (Self::Ecologist, ServerLanguage::En) => "Ecologist",
            (Self::Archer, ServerLanguage::Zh) => "弓箭手",
            (Self::Archer, ServerLanguage::En) => "Archer",
            (Self::Pyro, ServerLanguage::Zh) => "纵火者",
            (Self::Pyro, ServerLanguage::En) => "Pyro",
            (Self::Farmer, ServerLanguage::Zh) => "农夫",
            (Self::Farmer, ServerLanguage::En) => "Farmer",
        }
    }

    pub fn description_lines(self, lang: ServerLanguage) -> Vec<String> {
        let lines: &[&str] = match (self, lang) {
            (Self::Default, ServerLanguage::Zh) => &[
                "§7• 石剑",
                "§7• 石镐 + 石斧",
                "§7• 16x 橡木木板",
            ],
            (Self::Default, ServerLanguage::En) => &[
                "§7• Stone Sword",
                "§7• Stone Pickaxe + Stone Axe",
                "§7• 16x Oak Planks",
            ],
            (Self::Knight, ServerLanguage::Zh) => &[
                "§7• 金剑 §b(锋利 II)",
                "§7• 金头盔 §b(保护 I)",
            ],
            (Self::Knight, ServerLanguage::En) => &[
                "§7• Gold Sword §b(Sharpness II)",
                "§7• Gold Helmet §b(Protection I)",
            ],
            (Self::Armorer, ServerLanguage::Zh) => &[
                "§7• 金胸甲",
                "§7• 金护腿",
                "§7• 金靴子",
            ],
            (Self::Armorer, ServerLanguage::En) => &[
                "§7• Gold Chestplate",
                "§7• Gold Leggings",
                "§7• Gold Boots",
            ],
            (Self::Scout, ServerLanguage::Zh) => &[
                "§7• 石剑",
                "§7• 3x 迅捷 II 药水",
            ],
            (Self::Scout, ServerLanguage::En) => &[
                "§7• Stone Sword",
                "§7• 3x Speed II Potion",
            ],
            (Self::Ecologist, ServerLanguage::Zh) => &[
                "§7• 铁斧 §b(效率 I)",
                "§7• 16x 橡木原木",
            ],
            (Self::Ecologist, ServerLanguage::En) => &[
                "§7• Iron Axe §b(Efficiency I)",
                "§7• 16x Oak Logs",
            ],
            (Self::Archer, ServerLanguage::Zh) => &[
                "§7• 弓",
                "§7• 16x 箭矢",
            ],
            (Self::Archer, ServerLanguage::En) => &[
                "§7• Bow",
                "§7• 16x Arrows",
            ],
            (Self::Pyro, ServerLanguage::Zh) => &[
                "§7• 打火石 + 岩浆桶",
                "§7• 抗火药水",
                "§7• 铁胸甲",
            ],
            (Self::Pyro, ServerLanguage::En) => &[
                "§7• Flint & Steel + Lava Bucket",
                "§7• Fire Resistance Potion",
                "§7• Iron Chestplate",
            ],
            (Self::Farmer, ServerLanguage::Zh) => &[
                "§7• 铁护腿 §b(弹射物保护 II)",
                "§7• 64x 鸡蛋",
                "§7• 1x 金苹果",
            ],
            (Self::Farmer, ServerLanguage::En) => &[
                "§7• Iron Leggings §b(Proj. Protection II)",
                "§7• 64x Eggs",
                "§7• 1x Golden Apple",
            ],
        };
        lines.iter().map(|s| (*s).to_string()).collect()
    }

    pub fn icon_item(self) -> ItemStack {
        match self {
            Self::Default => ItemStack::new(ITEM_STONE_SWORD, 1, 0),
            Self::Knight => ItemStack::new(ITEM_GOLD_SWORD, 1, 0),
            Self::Armorer => ItemStack::new(ITEM_GOLD_CHESTPLATE, 1, 0),
            Self::Scout => ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
            Self::Ecologist => ItemStack::new(ITEM_IRON_AXE, 1, 0),
            Self::Archer => ItemStack::new(ITEM_BOW, 1, 0),
            Self::Pyro => ItemStack::new(ITEM_LAVA_BUCKET, 1, 0),
            Self::Farmer => ItemStack::new(ITEM_EGG, 1, 0),
        }
    }

    /// Builds the exact `(player_window_slot, ItemStack)` loadout equipped when the cages drop.
    pub fn build_items(self) -> Vec<(usize, ItemStack)> {
        match self {
            Self::Default => vec![
                (HOTBAR_START, ItemStack::new(ITEM_STONE_SWORD, 1, 0)),
                (HOTBAR_START + 1, ItemStack::new(ITEM_STONE_PICKAXE, 1, 0)),
                (HOTBAR_START + 2, ItemStack::new(ITEM_STONE_AXE, 1, 0)),
                (HOTBAR_START + 3, ItemStack::new(ITEM_OAK_PLANKS, 16, 0)),
            ],
            Self::Knight => vec![
                (
                    SLOT_HELMET,
                    ItemStack::new(ITEM_GOLD_HELMET, 1, 0).with_enchants(&[(ENCH_PROTECTION, 1)]),
                ),
                (
                    HOTBAR_START,
                    ItemStack::new(ITEM_GOLD_SWORD, 1, 0).with_enchants(&[(ENCH_SHARPNESS, 2)]),
                ),
            ],
            Self::Armorer => vec![
                (SLOT_CHESTPLATE, ItemStack::new(ITEM_GOLD_CHESTPLATE, 1, 0)),
                (SLOT_LEGGINGS, ItemStack::new(ITEM_GOLD_LEGGINGS, 1, 0)),
                (SLOT_BOOTS, ItemStack::new(ITEM_GOLD_BOOTS, 1, 0)),
            ],
            Self::Scout => vec![
                (HOTBAR_START, ItemStack::new(ITEM_STONE_SWORD, 1, 0)),
                (
                    HOTBAR_START + 1,
                    ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
                ),
                (
                    HOTBAR_START + 2,
                    ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
                ),
                (
                    HOTBAR_START + 3,
                    ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II),
                ),
            ],
            Self::Ecologist => vec![
                (
                    HOTBAR_START,
                    ItemStack::new(ITEM_IRON_AXE, 1, 0).with_enchants(&[(ENCH_EFFICIENCY, 1)]),
                ),
                (HOTBAR_START + 1, ItemStack::new(ITEM_OAK_LOG, 16, 0)),
            ],
            Self::Archer => vec![
                (HOTBAR_START, ItemStack::new(ITEM_BOW, 1, 0)),
                (HOTBAR_START + 1, ItemStack::new(ITEM_ARROW, 16, 0)),
            ],
            Self::Pyro => vec![
                (SLOT_CHESTPLATE, ItemStack::new(ITEM_IRON_CHESTPLATE, 1, 0)),
                (HOTBAR_START, ItemStack::new(ITEM_FLINT_AND_STEEL, 1, 0)),
                (HOTBAR_START + 1, ItemStack::new(ITEM_LAVA_BUCKET, 1, 0)),
                (
                    HOTBAR_START + 2,
                    ItemStack::new(ITEM_POTION, 1, POTION_FIRE_RESISTANCE),
                ),
            ],
            Self::Farmer => vec![
                (
                    SLOT_LEGGINGS,
                    ItemStack::new(ITEM_IRON_LEGGINGS, 1, 0)
                        .with_enchants(&[(ENCH_PROJECTILE_PROTECTION, 2)]),
                ),
                // 4 × 16 = 64 Eggs obeying canonical MC 1.8.9–26.4.1 max stack size of 16!
                (HOTBAR_START, ItemStack::new(ITEM_EGG, 16, 0)),
                (HOTBAR_START + 1, ItemStack::new(ITEM_GOLDEN_APPLE, 1, 0)),
                (MAIN_INV_START, ItemStack::new(ITEM_EGG, 16, 0)),
                (MAIN_INV_START + 1, ItemStack::new(ITEM_EGG, 16, 0)),
                (MAIN_INV_START + 2, ItemStack::new(ITEM_EGG, 16, 0)),
            ],
        }
    }
}

/// Equips the Waiting / Countdown hotbar tools inside the player's glass cage:
/// - Slot `36` (hotbar 0): Kit Selector Bow (`261`)
/// - Slot `37` (hotbar 1): Perk Manager Blaze Powder (`377`)
/// - Slot `44` (hotbar 8): Leave Arena Red Bed (`355`)
pub fn equip_waiting_hotbar(server: &dyn ServerHandle, uuid: Uuid, lang: ServerLanguage) {
    server.clear_inventory(uuid);

    let kit_bow = ItemStack::new(ITEM_BOW, 1, 0)
        .with_display(
            lang.tr("§a§l职业选择 §7(右键)", "§a§lKit Selector §7(Right Click)"),
            [lang
                .tr("§7免费切换 8 种经典空岛职业", "§7Choose from 8 free SkyWars kits")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);

    let perk_blaze = ItemStack::new(ITEM_BLAZE_POWDER, 1, 0)
        .with_display(
            lang.tr("§6§l天赋管理 §7(右键)", "§6§lPerk Manager §7(Right Click)"),
            [lang
                .tr("§7完成对局解锁并开关 6 种经典天赋", "§7Unlock & toggle 6 classic SkyWars perks")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);

    let leave_bed = ItemStack::new(ITEM_BED, 1, 0)
        .with_display(
            lang.tr("§c§l离开房间 §7(右键)", "§c§lLeave Arena §7(Right Click)"),
            [lang
                .tr("§7立即退出并返回空岛大厅", "§7Return to the SkyWars Lobby")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);

    server.set_player_slot(uuid, WAITING_SLOT_KIT_BOW, Some(kit_bow));
    server.set_player_slot(uuid, WAITING_SLOT_PERK_BLAZE, Some(perk_blaze));
    server.set_player_slot(uuid, WAITING_SLOT_LEAVE_BED, Some(leave_bed));
    server.set_held_slot(uuid, 0);
}

/// Clears `uuid`'s inventory and equips their chosen [`SkywarsKit`] at match start (`GO!`).
pub fn equip_kit(server: &dyn ServerHandle, uuid: Uuid, kit: SkywarsKit) {
    server.clear_inventory(uuid);
    for (slot, item) in kit.build_items() {
        server.set_player_slot(uuid, slot, Some(item));
    }
    server.set_held_slot(uuid, 0);
}
