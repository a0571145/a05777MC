//! 8-Category Chest GUI Item Shop, per-player Quick Buy, permanent armor/tools,
//! currency accounting, and addon shop extensions.

use rustmc_bedwars_api::{
    BedwarsPlayerStats, BedwarsShopPurchaseEvent, Currency, ShopCategoryDef, ShopCategoryProvider,
    ShopItemDef, TeamColor,
};
use rustmc_plugin::{EventBus, ServerHandle};
use rustmc_types::{hide_flags, ChatColor, ChatComponent, CustomPotionEffect, ItemStack};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Chest window ID used for the BedWars Item Shop.
pub const SHOP_WINDOW_ID: u8 = 1;
/// Chest window ID used for the BedWars Team Upgrades & Traps GUI.
pub const UPGRADES_WINDOW_ID: u8 = 2;
/// Chest window ID used for editing Quick Buy slots.
pub const QUICK_BUY_EDITOR_WINDOW_ID: u8 = 3;

/// Per-player match gear state preserved across normal deaths/respawns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerGearState {
    /// `0` = Leather (default), `1` = Chainmail, `2` = Iron, `3` = Diamond.
    pub armor_tier: u8,
    /// `0` = None, `1` = Wood, `2` = Iron, `3` = Gold, `4` = Diamond.
    pub pickaxe_tier: u8,
    /// `0` = None, `1` = Wood, `2` = Iron, `3` = Gold, `4` = Diamond.
    pub axe_tier: u8,
    /// Permanent shears unlocked.
    pub has_shears: bool,
}

impl PlayerGearState {
    /// Downgrades pickaxe and axe by 1 tier (never below Wood `1` once purchased) on death.
    /// Permanent armor and shears are preserved intact.
    pub fn apply_death_downgrade(&mut self) {
        if self.pickaxe_tier > 1 {
            self.pickaxe_tier -= 1;
        }
        if self.axe_tier > 1 {
            self.axe_tier -= 1;
        }
    }
}

/// Encodes a Minecraft 1.8.9 binary NBT Compound `{ench: [{id: <i16>, lvl: <i16>}, ...]}`.
pub fn encode_ench_nbt(enchants: &[(i16, i16)]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + enchants.len() * 16);
    buf.extend_from_slice(&[0x0a, 0x00, 0x00]); // root Compound ""
    buf.extend_from_slice(&[0x09, 0x00, 0x04]); // List tag name len 4
    buf.extend_from_slice(b"ench");
    buf.push(0x0a); // element type Compound
    buf.extend_from_slice(&(enchants.len() as i32).to_be_bytes());
    for &(id, lvl) in enchants {
        buf.extend_from_slice(&[0x02, 0x00, 0x02]);
        buf.extend_from_slice(b"id");
        buf.extend_from_slice(&id.to_be_bytes());
        buf.extend_from_slice(&[0x02, 0x00, 0x03]);
        buf.extend_from_slice(b"lvl");
        buf.extend_from_slice(&lvl.to_be_bytes());
        buf.push(0x00); // end element compound
    }
    buf.push(0x00); // end root compound
    buf
}

/// Active GUI view tracked per player so `InventoryClickEvent` resolves exact items/tabs.
#[derive(Clone, Debug)]
pub enum OpenShopView {
    ItemShop {
        category_id: String,
    },
    UpgradesShop,
    QuickBuyEditor {
        selected_item_id: Option<String>,
        page: usize,
    },
}

/// Returns the default Quick Buy slot -> item ID mapping for new players.
pub fn default_quick_buy_slots() -> BTreeMap<usize, String> {
    let mut map = BTreeMap::new();
    let defaults = [
        (19, "wool"),
        (20, "stone_sword"),
        (21, "chainmail_armor"),
        (22, "bow"),
        (23, "speed_potion"),
        (24, "tnt"),
        (25, "wooden_oak_planks"),
        (28, "shears"),
        (29, "pickaxe_upgrade"),
        (30, "axe_upgrade"),
        (31, "golden_apple"),
        (32, "fireball"),
        (33, "ender_pearl"),
        (34, "bridge_egg"),
    ];
    for (slot, id) in defaults {
        map.insert(slot, id.to_string());
    }
    map
}

/// Quick Buy visual grid slot indices inside the 54-slot shop chest.
pub const QUICK_BUY_SLOTS: [usize; 14] = [
    19, 20, 21, 22, 23, 24, 25, 28, 29, 30, 31, 32, 33, 34,
];

/// Returns all 8 built-in shop categories plus any addon-registered items and categories.
pub fn build_shop_categories(
    player_uuid: Uuid,
    team: TeamColor,
    gear: &PlayerGearState,
    stats: &BedwarsPlayerStats,
    extra_items: &[ShopItemDef],
    extra_categories: &[Arc<dyn ShopCategoryProvider>],
) -> Vec<ShopCategoryDef> {
    let wool_meta = i16::from(team.wool_meta());

    let mut categories = vec![
        ShopCategoryDef {
            id: "quick_buy".to_string(),
            title: "快速购买".to_string(),
            icon: ItemStack::new(399, 1, 0),
            slot: 0,
            items: Vec::new(),
        },
        ShopCategoryDef {
            id: "blocks".to_string(),
            title: "方块".to_string(),
            icon: ItemStack::new(159, 1, wool_meta),
            slot: 1,
            items: vec![
                item_with_desc("wool", "blocks", "羊毛", ItemStack::new(35, 16, wool_meta), Currency::Iron, 4, Some(19), true, false, "搭建桥梁与防护基地的基础方块"),
                item_with_desc("terracotta", "blocks", "硬化粘土", ItemStack::new(159, 16, wool_meta), Currency::Iron, 12, Some(20), true, false, "比羊毛更坚固的基础防护方块"),
                item_with_desc(
                    "blast_glass",
                    "blocks",
                    "防爆玻璃",
                    ItemStack::new(95, 4, wool_meta)
                        .with_display("§b防爆玻璃", ["§7免疫 TNT 与火球爆炸破坏"]),
                    Currency::Iron,
                    12,
                    Some(21),
                    true,
                    false,
                    "免疫 TNT 与火球爆炸破坏",
                ),
                item_with_desc("end_stone", "blocks", "末地石", ItemStack::new(121, 12, 0), Currency::Iron, 24, Some(22), false, false, "高耐久防护方块，需要镐子挖掘"),
                item_with_desc("ladder", "blocks", "梯子", ItemStack::new(65, 8, 0), Currency::Iron, 4, Some(23), false, false, "用于攀爬墙面或紧急防摔落"),
                item_with_desc("wooden_oak_planks", "blocks", "橡木木板", ItemStack::new(5, 16, 0), Currency::Gold, 4, Some(24), false, false, "能有效抵御非斧类工具挖掘"),
                item_with_desc("obsidian", "blocks", "黑曜石", ItemStack::new(49, 4, 0), Currency::Emerald, 4, Some(25), false, false, "最坚固的床防护方块，免疫爆炸"),
            ],
        },
        ShopCategoryDef {
            id: "melee".to_string(),
            title: "近战武器".to_string(),
            icon: ItemStack::new(283, 1, 0),
            slot: 2,
            items: vec![
                item_with_desc("stone_sword", "melee", "石剑", ItemStack::new(272, 1, 0).with_unbreakable(true), Currency::Iron, 10, Some(19), false, false, "购买后自动替换木剑"),
                item_with_desc("iron_sword", "melee", "铁剑", ItemStack::new(267, 1, 0).with_unbreakable(true), Currency::Gold, 7, Some(20), false, false, "购买后自动替换木剑"),
                item_with_desc("diamond_sword", "melee", "钻石剑", ItemStack::new(276, 1, 0).with_unbreakable(true), Currency::Emerald, 4, Some(21), false, false, "购买后自动替换木剑"),
                item_with_desc(
                    "kb_stick",
                    "melee",
                    "击退棒（击退 I）",
                    ItemStack::new(280, 1, 0)
                        .with_enchants(&[(19, 1)])
                        .with_display("§e击退棒 §7(击退 I)", ["§7击中敌人造成强力击退"]),
                    Currency::Gold,
                    5,
                    Some(22),
                    false,
                    false,
                    "击中敌人造成强力击退",
                ),
            ],
        },
        ShopCategoryDef {
            id: "armor".to_string(),
            title: "护甲".to_string(),
            icon: ItemStack::new(305, 1, 0),
            slot: 3,
            items: vec![
                item_with_desc("chainmail_armor", "armor", "永久锁链护甲", ItemStack::new(305, 1, 0).with_unbreakable(true), Currency::Iron, 40, Some(19), false, true, "永久装备护腿与靴子，死亡不掉落"),
                item_with_desc("iron_armor", "armor", "永久铁护甲", ItemStack::new(309, 1, 0).with_unbreakable(true), Currency::Gold, 12, Some(20), false, true, "永久装备护腿与靴子，死亡不掉落"),
                item_with_desc("diamond_armor", "armor", "永久钻石护甲", ItemStack::new(313, 1, 0).with_unbreakable(true), Currency::Emerald, 6, Some(21), false, true, "永久装备护腿与靴子，死亡不掉落"),
            ],
        },
        ShopCategoryDef {
            id: "tools".to_string(),
            title: "工具".to_string(),
            icon: ItemStack::new(274, 1, 0),
            slot: 4,
            items: vec![
                item_with_desc("shears", "tools", "永久剪刀", ItemStack::new(359, 1, 0).with_unbreakable(true), Currency::Iron, 20, Some(19), false, true, "永久获得，快速破坏羊毛，死亡不掉落"),
                next_pickaxe_def(gear.pickaxe_tier),
                next_axe_def(gear.axe_tier),
            ],
        },
        ShopCategoryDef {
            id: "ranged".to_string(),
            title: "远程武器".to_string(),
            icon: ItemStack::new(261, 1, 0),
            slot: 5,
            items: vec![
                item_with_desc("arrow", "ranged", "箭矢", ItemStack::new(262, 6, 0), Currency::Gold, 2, Some(19), false, false, "配合弓进行远程射击"),
                item_with_desc("bow", "ranged", "弓", ItemStack::new(261, 1, 0).with_unbreakable(true), Currency::Gold, 12, Some(20), false, false, "基础远程武器"),
                item_with_desc(
                    "bow_power",
                    "ranged",
                    "弓（力量 I）",
                    ItemStack::new(261, 1, 0)
                        .with_unbreakable(true)
                        .with_enchants(&[(48, 1)])
                        .with_display("§e力量弓 §7(力量 I)", ["§7附魔力量 I，提升箭矢伤害"]),
                    Currency::Gold,
                    24,
                    Some(21),
                    false,
                    false,
                    "附魔力量 I，提升箭矢伤害",
                ),
                item_with_desc(
                    "bow_punch",
                    "ranged",
                    "弓（力量 I，冲击 I）",
                    ItemStack::new(261, 1, 0)
                        .with_unbreakable(true)
                        .with_enchants(&[(48, 1), (49, 1)])
                        .with_display(
                            "§d冲击弓 §7(力量 I，冲击 I)",
                            ["§7附魔力量 I 与冲击 I，击退敌人"],
                        ),
                    Currency::Emerald,
                    6,
                    Some(22),
                    false,
                    false,
                    "附魔力量 I 与冲击 I，击退敌人",
                ),
            ],
        },
        ShopCategoryDef {
            id: "potions".to_string(),
            title: "药水".to_string(),
            icon: ItemStack::new(379, 1, 0),
            slot: 6,
            items: vec![
                item_with_desc(
                    "speed_potion",
                    "potions",
                    "速度 II 药水（45秒）",
                    ItemStack::new(373, 1, 8226)
                        .with_custom_potion_effects(&[CustomPotionEffect::new(1, 1, 900)])
                        .with_display("§b速度 II 药水 §7(45秒)", ["§7饮用后获得 45 秒速度 II 效果"])
                        .with_hide_flags(hide_flags::POTION_EFFECTS),
                    Currency::Emerald,
                    1,
                    Some(19),
                    false,
                    false,
                    "饮用后获得 45 秒速度 II 效果",
                ),
                item_with_desc(
                    "jump_potion",
                    "potions",
                    "跳跃提升 V 药水（45秒）",
                    ItemStack::new(373, 1, 8203)
                        .with_custom_potion_effects(&[CustomPotionEffect::new(8, 4, 900)])
                        .with_display(
                            "§a跳跃提升 V 药水 §7(45秒)",
                            ["§7饮用后获得 45 秒跳跃提升 V 效果"],
                        )
                        .with_hide_flags(hide_flags::POTION_EFFECTS),
                    Currency::Emerald,
                    1,
                    Some(20),
                    false,
                    false,
                    "饮用后获得 45 秒跳跃提升 V 效果",
                ),
                item_with_desc(
                    "invisibility_potion",
                    "potions",
                    "隐身药水（30秒）",
                    ItemStack::new(373, 1, 8206)
                        .with_custom_potion_effects(&[CustomPotionEffect::new(14, 0, 600)])
                        .with_display(
                            "§f隐身药水 §7(30秒)",
                            ["§7饮用后完全隐身 30 秒，受到攻击会解除"],
                        )
                        .with_hide_flags(hide_flags::POTION_EFFECTS),
                    Currency::Emerald,
                    2,
                    Some(21),
                    false,
                    false,
                    "饮用后完全隐身 30 秒，受到攻击会解除",
                ),
            ],
        },
        ShopCategoryDef {
            id: "utility".to_string(),
            title: "实用道具".to_string(),
            icon: ItemStack::new(46, 1, 0),
            slot: 7,
            items: vec![
                item_with_desc("golden_apple", "utility", "金苹果", ItemStack::new(322, 1, 0), Currency::Gold, 3, Some(19), false, false, "食用后恢复生命值并获得伤害吸收"),
                item_with_desc(
                    "bedbug",
                    "utility",
                    "床虱",
                    ItemStack::new(332, 1, 0)
                        .with_display("§b床虱", ["§7投掷雪球在落点召唤蠹虫协助作战"]),
                    Currency::Iron,
                    30,
                    Some(20),
                    false,
                    false,
                    "投掷雪球在落点召唤蠹虫协助作战",
                ),
                item_with_desc(
                    "dream_defender",
                    "utility",
                    "梦境守护者",
                    ItemStack::new(383, 1, 99)
                        .with_display("§f梦境守护者", ["§7右键召唤铁傀儡守护你的基地"]),
                    Currency::Iron,
                    120,
                    Some(21),
                    false,
                    false,
                    "右键召唤铁傀儡守护你的基地",
                ),
                item_with_desc(
                    "fireball",
                    "utility",
                    "火球",
                    ItemStack::new(385, 1, 0)
                        .with_display("§c火球", ["§7右键发射爆炸火球，击飞敌人并炸毁方块"]),
                    Currency::Iron,
                    40,
                    Some(22),
                    false,
                    false,
                    "右键发射爆炸火球，击飞敌人并炸毁方块",
                ),
                item_with_desc("tnt", "utility", "TNT", ItemStack::new(46, 1, 0), Currency::Gold, 4, Some(23), false, false, "放置后自动点燃，炸毁敌方防线"),
                item_with_desc("ender_pearl", "utility", "末影珍珠", ItemStack::new(368, 1, 0), Currency::Emerald, 4, Some(24), false, false, "投掷后瞬间传送至落点"),
                item_with_desc("water_bucket", "utility", "水桶", ItemStack::new(326, 1, 0), Currency::Gold, 3, Some(25), false, false, "减缓敌人推进并抵御 TNT 爆炸"),
                item_with_desc(
                    "bridge_egg",
                    "utility",
                    "搭路蛋",
                    ItemStack::new(344, 1, 0)
                        .with_display("§e搭路蛋", ["§7投掷后沿飞行轨迹自动铺设羊毛桥"]),
                    Currency::Emerald,
                    1,
                    Some(28),
                    false,
                    false,
                    "投掷后沿飞行轨迹自动铺设羊毛桥",
                ),
                item_with_desc(
                    "magic_milk",
                    "utility",
                    "魔法牛奶",
                    ItemStack::new(335, 1, 0)
                        .with_display("§f魔法牛奶", ["§7饮用后 30 秒内免疫敌方基地陷阱"]),
                    Currency::Gold,
                    4,
                    Some(29),
                    false,
                    false,
                    "饮用后 30 秒内免疫敌方基地陷阱",
                ),
                item_with_desc("sponge", "utility", "海绵", ItemStack::new(19, 4, 0), Currency::Gold, 3, Some(30), false, false, "放置后吸收周围大范围水源"),
                item_with_desc(
                    "popup_tower",
                    "utility",
                    "紧凑型防御塔",
                    ItemStack::new(54, 1, 0)
                        .with_display("§e紧凑型防御塔", ["§7放置后自动搭建一座小型防御堡垒"]),
                    Currency::Iron,
                    24,
                    Some(31),
                    false,
                    false,
                    "放置后自动搭建一座小型防御堡垒",
                ),
            ],
        },
    ];

    // Append custom addon categories without overwriting built-in or previously claimed tab slots.
    for provider in extra_categories {
        let mut custom = provider.category(player_uuid, team);
        if custom.slot < 8
            || !(custom.slot < 9 || (45..54).contains(&custom.slot))
            || categories.iter().any(|c| c.slot == custom.slot)
        {
            if let Some(free) = next_free_tab_slot(&categories) {
                custom.slot = free;
            }
        }
        // BUG-BW8: resolve any item.slot == None via next_free_shop_slot so custom items are clickable
        for idx in 0..custom.items.len() {
            if custom.items[idx].team_colored {
                custom.items[idx].item.damage = wool_meta;
            }
            if custom.items[idx].slot.is_none() {
                custom.items[idx].slot = next_free_shop_slot(&custom.items);
            }
        }
        categories.push(custom);
    }

    // Merge addon shop items into their target categories
    for extra in extra_items {
        let mut cloned = extra.clone();
        if cloned.team_colored {
            cloned.item.damage = wool_meta;
        }
        if let Some(cat) = categories.iter_mut().find(|c| c.id == cloned.category_id) {
            if cloned.slot.is_none() {
                cloned.slot = next_free_shop_slot(&cat.items);
            }
            cat.items.push(cloned);
        } else {
            if cloned.slot.is_none() {
                cloned.slot = Some(19);
            }
            let tab_slot = next_free_tab_slot(&categories).unwrap_or(8);
            categories.push(ShopCategoryDef {
                id: cloned.category_id.clone(),
                title: cloned.category_id.clone(),
                icon: cloned.item.clone(),
                slot: tab_slot,
                items: vec![cloned],
            });
        }
    }

    // Populate Quick Buy items from player's customized slots (or defaults if never customized)
    let quick_map = if !stats.quick_buy_customized && stats.quick_buy.is_empty() {
        default_quick_buy_slots()
    } else {
        stats.quick_buy.clone()
    };

    let catalog: Vec<ShopItemDef> = categories
        .iter()
        .skip(1)
        .flat_map(|c| c.items.iter().cloned())
        .collect();
    let extra_ids: Vec<String> = extra_items.iter().map(|it| it.id.clone()).collect();

    if let Some(qb_cat) = categories.first_mut() {
        for (slot, item_id) in quick_map {
            if let Some(mut def) = catalog.iter().find(|it| it.id == item_id).cloned() {
                def.slot = Some(slot);
                qb_cat.items.push(def);
            }
        }
        for extra_id in extra_ids {
            if !qb_cat.items.iter().any(|it| it.id == extra_id) {
                if let Some(mut def) = catalog.iter().find(|it| it.id == extra_id).cloned() {
                    if let Some(free) = next_free_shop_slot(&qb_cat.items) {
                        def.slot = Some(free);
                        qb_cat.items.push(def);
                    }
                }
            }
        }
    }

    categories
}

fn next_free_tab_slot(existing: &[ShopCategoryDef]) -> Option<usize> {
    [8, 45, 46, 47, 48, 49, 50, 51, 52, 53]
        .into_iter()
        .find(|&slot| !existing.iter().any(|c| c.slot == slot))
}

/// Returns `true` if `slot_idx` can host a shop category tab button.
pub const fn is_category_tab_slot(slot_idx: usize) -> bool {
    slot_idx < 9 || (slot_idx >= 45 && slot_idx < 54)
}

fn next_free_shop_slot(existing: &[ShopItemDef]) -> Option<usize> {
    const SHOP_GRID_SLOTS: [usize; 21] = [
        19, 20, 21, 22, 23, 24, 25,
        28, 29, 30, 31, 32, 33, 34,
        37, 38, 39, 40, 41, 42, 43,
    ];
    SHOP_GRID_SLOTS
        .into_iter()
        .find(|&slot| !existing.iter().any(|it| it.slot == Some(slot)))
}

fn strip_leading_legacy_codes(mut s: &str) -> &str {
    while let Some(rest) = s.strip_prefix('§') {
        let mut chars = rest.chars();
        if chars.next().is_some() {
            s = chars.as_str();
        } else {
            break;
        }
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn item(
    id: &str,
    category_id: &str,
    display_name: &str,
    stack: ItemStack,
    currency: Currency,
    cost: u8,
    slot: Option<usize>,
    team_colored: bool,
    permanent: bool,
) -> ShopItemDef {
    ShopItemDef {
        id: id.to_string(),
        category_id: category_id.to_string(),
        display_name: display_name.to_string(),
        item: stack,
        currency,
        cost,
        slot,
        lore: vec![format!(
            "§7价格：{}{} {}",
            currency.color_code(),
            cost,
            currency.display_name()
        )],
        team_colored,
        permanent,
    }
}

#[allow(clippy::too_many_arguments)]
fn item_with_desc(
    id: &str,
    category_id: &str,
    display_name: &str,
    stack: ItemStack,
    currency: Currency,
    cost: u8,
    slot: Option<usize>,
    team_colored: bool,
    permanent: bool,
    desc: &str,
) -> ShopItemDef {
    let mut def = item(
        id,
        category_id,
        display_name,
        stack,
        currency,
        cost,
        slot,
        team_colored,
        permanent,
    );
    if !desc.is_empty() {
        def.lore.push(format!("§7{desc}"));
    }
    def
}

/// Returns the next tiered Pickaxe purchase definition given `current_tier` (`0..=4`).
pub fn next_pickaxe_def(current_tier: u8) -> ShopItemDef {
    match current_tier {
        0 => item_with_desc(
            "pickaxe_upgrade",
            "tools",
            "木镐（效率 I）",
            pickaxe_item(1).expect("tier 1 pickaxe"),
            Currency::Iron,
            10,
            Some(20),
            false,
            true,
            "可逐级升级，死亡仅降一级",
        ),
        1 => item_with_desc(
            "pickaxe_upgrade",
            "tools",
            "铁镐（效率 II）",
            pickaxe_item(2).expect("tier 2 pickaxe"),
            Currency::Iron,
            10,
            Some(20),
            false,
            true,
            "可逐级升级，死亡仅降一级",
        ),
        2 => item_with_desc(
            "pickaxe_upgrade",
            "tools",
            "金镐（效率 III）",
            pickaxe_item(3).expect("tier 3 pickaxe"),
            Currency::Gold,
            3,
            Some(20),
            false,
            true,
            "可逐级升级，死亡仅降一级",
        ),
        _ => item_with_desc(
            "pickaxe_upgrade",
            "tools",
            "钻石镐（效率 III）",
            pickaxe_item(4).expect("tier 4 pickaxe"),
            Currency::Gold,
            6,
            Some(20),
            false,
            true,
            "最高等级镐，死亡降级为金镐",
        ),
    }
}

/// Returns the next tiered Axe purchase definition given `current_tier` (`0..=4`).
pub fn next_axe_def(current_tier: u8) -> ShopItemDef {
    match current_tier {
        0 => item_with_desc(
            "axe_upgrade",
            "tools",
            "木斧（效率 I）",
            axe_item(1).expect("tier 1 axe"),
            Currency::Iron,
            10,
            Some(21),
            false,
            true,
            "可逐级升级，死亡仅降一级",
        ),
        1 => item_with_desc(
            "axe_upgrade",
            "tools",
            "铁斧（效率 II）",
            axe_item(2).expect("tier 2 axe"),
            Currency::Iron,
            10,
            Some(21),
            false,
            true,
            "可逐级升级，死亡仅降一级",
        ),
        2 => item_with_desc(
            "axe_upgrade",
            "tools",
            "金斧（效率 III）",
            axe_item(3).expect("tier 3 axe"),
            Currency::Gold,
            3,
            Some(21),
            false,
            true,
            "可逐级升级，死亡仅降一级",
        ),
        _ => item_with_desc(
            "axe_upgrade",
            "tools",
            "钻石斧（效率 III）",
            axe_item(4).expect("tier 4 axe"),
            Currency::Gold,
            6,
            Some(21),
            false,
            true,
            "最高等级斧，死亡降级为金斧",
        ),
    }
}

/// Constructs a pickaxe item stack with tier-appropriate Efficiency NBT, unbreakable flag, and Chinese display metadata.
pub fn pickaxe_item(tier: u8) -> Option<ItemStack> {
    let (eff, name, desc) = match tier {
        1 => (1, "§f木镐 §7(效率 I)", "§7死亡后保留最低等级"),
        2 => (2, "§f铁镐 §7(效率 II)", "§7死亡后降级为木镐"),
        3 => (3, "§e金镐 §7(效率 III)", "§7死亡后降级为铁镐"),
        4 => (3, "§b钻石镐 §7(效率 III)", "§7死亡后降级为金镐"),
        _ => return None,
    };
    pickaxe_item_id(tier).map(|id| {
        ItemStack::new(id, 1, 0)
            .with_unbreakable(true)
            .with_enchants(&[(32, eff)])
            .with_display(name, [desc])
    })
}

/// Constructs an axe item stack with tier-appropriate Efficiency NBT, unbreakable flag, and Chinese display metadata.
pub fn axe_item(tier: u8) -> Option<ItemStack> {
    let (eff, name, desc) = match tier {
        1 => (1, "§f木斧 §7(效率 I)", "§7死亡后保留最低等级"),
        2 => (2, "§f铁斧 §7(效率 II)", "§7死亡后降级为木斧"),
        3 => (3, "§e金斧 §7(效率 III)", "§7死亡后降级为铁斧"),
        4 => (3, "§b钻石斧 §7(效率 III)", "§7死亡后降级为金斧"),
        _ => return None,
    };
    axe_item_id(tier).map(|id| {
        ItemStack::new(id, 1, 0)
            .with_unbreakable(true)
            .with_enchants(&[(32, eff)])
            .with_display(name, [desc])
    })
}

/// Returns the item ID for a given pickaxe tier (`1..=4`).
pub const fn pickaxe_item_id(tier: u8) -> Option<i16> {
    match tier {
        1 => Some(270),
        2 => Some(257),
        3 => Some(285),
        4 => Some(278),
        _ => None,
    }
}

/// Returns the item ID for a given axe tier (`1..=4`).
pub const fn axe_item_id(tier: u8) -> Option<i16> {
    match tier {
        1 => Some(271),
        2 => Some(258),
        3 => Some(286),
        4 => Some(279),
        _ => None,
    }
}

/// Returns `true` if `item_id` is a locked permanent BedWars item that cannot be dropped
/// or deposited into Team Chests / Ender Chests (wooden sword, pickaxes, axes, shears,
/// armor, and tracker compass).
pub const fn is_locked_bedwars_item(item_id: i16) -> bool {
    matches!(
        item_id,
        268
            | 270
            | 274
            | 257
            | 285
            | 278
            | 271
            | 275
            | 258
            | 286
            | 279
            | 359
            | 298..=317
            | 345
    )
}

/// Counts total currency items of `currency` across all slots of `uuid`'s inventory.
pub fn count_currency(server: &dyn ServerHandle, uuid: Uuid, currency: Currency) -> usize {
    let target_id = currency.item_id();
    server
        .get_player_inventory(uuid)
        .into_iter()
        .flatten()
        .filter(|stack| stack.item_id == target_id && stack.count > 0)
        .map(|stack| stack.count as usize)
        .sum()
}

/// Counts total currency items of `currency` across `uuid`'s inventory slots AND cursor item
/// (used for kill-loot accounting so cursor-held currency cannot evade loot transfer).
pub fn count_currency_with_cursor(
    server: &dyn ServerHandle,
    uuid: Uuid,
    currency: Currency,
) -> usize {
    let target_id = currency.item_id();
    let cursor_amt = server
        .get_player_cursor_item(uuid)
        .filter(|stack| stack.item_id == target_id && stack.count > 0)
        .map_or(0usize, |stack| stack.count as usize);
    count_currency(server, uuid, currency) + cursor_amt
}

/// Atomically deducts `amount` units of `currency` from `uuid`'s main/hotbar inventory (`9..45`).
/// Returns `false` without mutating inventory if insufficient.
pub fn consume_currency(
    server: &dyn ServerHandle,
    uuid: Uuid,
    currency: Currency,
    amount: u8,
) -> bool {
    server.consume_items_atomic(uuid, currency.item_id(), u32::from(amount))
}

/// Palette slots inside the 54-slot Quick Buy Editor GUI for picking catalog items.
pub const QUICK_BUY_PALETTE_SLOTS: [usize; 16] = [
    36, 37, 38, 39, 40, 41, 42, 43, 44, 46, 47, 48, 49, 50, 51, 52,
];
/// Slot displaying the currently selected catalog item (or hint) in the Quick Buy Editor.
pub const QUICK_BUY_SELECTED_SLOT: usize = 4;
/// Slot activating "clear Quick Buy slot" mode in the Quick Buy Editor.
pub const QUICK_BUY_CLEAR_MODE_SLOT: usize = 8;
/// Slot for previous catalog page in the Quick Buy Editor.
pub const QUICK_BUY_PREV_PAGE_SLOT: usize = 45;
/// Slot for next catalog page in the Quick Buy Editor.
pub const QUICK_BUY_NEXT_PAGE_SLOT: usize = 53;

/// Builds the 54-slot Item Shop chest GUI contents for `category_id`, reflecting
/// currency affordability, owned permanent gear, and maxed tool tiers.
pub fn build_shop_gui_items(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    category_id: &str,
    gear: &PlayerGearState,
    categories: &[ShopCategoryDef],
) -> Vec<(usize, ItemStack)> {
    let mut gui_items: Vec<(usize, ItemStack)> = Vec::new();
    for cat in categories {
        if is_category_tab_slot(cat.slot) {
            let is_active = cat.id == category_id;
            let tab_name = if is_active {
                format!("§a§l{} §7(当前)", strip_leading_legacy_codes(&cat.title))
            } else {
                format!("§e§l{}", strip_leading_legacy_codes(&cat.title))
            };
            let tab_lore = if is_active {
                vec!["§a▶ 当前正在浏览该分类".to_string()]
            } else {
                vec!["§7点击切换到该商品分类".to_string()]
            };
            let tab_icon = cat
                .icon
                .clone()
                .with_display(tab_name, tab_lore)
                .add_hide_flags(hide_flags::ALL);
            gui_items.push((cat.slot, tab_icon));
        }
    }

    // Glass pane separator row (slots 9..18) with lime indicator directly beneath active tab
    let active_tab_slot = categories
        .iter()
        .find(|c| c.id == category_id)
        .map(|c| c.slot)
        .filter(|&s| s < 9);
    for slot in 9..18 {
        let pane = if active_tab_slot.is_some_and(|s| 9 + s == slot) {
            ItemStack::new(160, 1, 5)
                .with_display("§a▲ 当前分类", ["§7下方展示当前分类商品"])
        } else {
            ItemStack::new(160, 1, 7)
                .with_display("§8 ", ["§7▲ 上方选择分类  §7▼ 下方购买商品"])
        };
        gui_items.push((slot, pane));
    }

    if let Some(active) = categories.iter().find(|c| c.id == category_id) {
        let mut next_auto_slot = 19usize;
        for def in &active.items {
            let slot = def.slot.unwrap_or_else(|| {
                while matches!(next_auto_slot, 18 | 26 | 27 | 35 | 36 | 44) {
                    next_auto_slot += 1;
                }
                let chosen = next_auto_slot;
                next_auto_slot += 1;
                chosen
            });
            if slot < 54 {
                let is_owned = match def.id.as_str() {
                    "chainmail_armor" => gear.armor_tier >= 1,
                    "iron_armor" => gear.armor_tier >= 2,
                    "diamond_armor" => gear.armor_tier >= 3,
                    "shears" => gear.has_shears,
                    _ => false,
                };
                let is_maxed = match def.id.as_str() {
                    "pickaxe_upgrade" => gear.pickaxe_tier >= 4,
                    "axe_upgrade" => gear.axe_tier >= 4,
                    _ => false,
                };
                let balance = count_currency(server, player_uuid, def.currency);
                let cost = usize::from(def.cost);
                let can_afford = balance >= cost;
                let clean_name = strip_leading_legacy_codes(&def.display_name);
                let name_color = if is_maxed {
                    "§6"
                } else if is_owned || can_afford {
                    "§a"
                } else {
                    "§c"
                };
                let display_name = format!("{name_color}{clean_name}");

                let mut lore = vec![format!(
                    "§7价格：{}{} {}",
                    def.currency.color_code(),
                    def.cost,
                    def.currency.display_name()
                )];
                for line in &def.lore {
                    let stripped = strip_leading_legacy_codes(line);
                    if stripped.starts_with("价格：") {
                        continue;
                    }
                    if line.is_empty() || line.contains('§') {
                        lore.push(line.clone());
                    } else {
                        lore.push(format!("§7{line}"));
                    }
                }
                lore.push(String::new());
                if is_maxed {
                    lore.push("§6✔ 已达到最高等级".to_string());
                } else if is_owned {
                    lore.push("§a✔ 已拥有".to_string());
                } else if can_afford {
                    lore.push("§e点击购买！".to_string());
                } else {
                    lore.push(format!(
                        "§c{}不足！还差 {} {}",
                        def.currency.display_name(),
                        cost - balance,
                        def.currency.display_name()
                    ));
                }
                if category_id == "quick_buy" {
                    lore.push("§7Shift + 点击从快捷购买移除".to_string());
                } else {
                    lore.push("§7Shift + 点击添加到快捷购买".to_string());
                }

                let display_stack = def
                    .item
                    .clone()
                    .with_display(display_name, lore)
                    .add_hide_flags(
                        hide_flags::ATTRIBUTES
                            | hide_flags::POTION_EFFECTS
                            | hide_flags::UNBREAKABLE,
                    );
                gui_items.push((slot, display_stack));
            }
        }
    }

    gui_items
}

/// Opens the 54-slot Chest GUI Item Shop on `category_id` for `player_uuid`.
pub fn open_shop_gui(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    category_id: &str,
    gear: &PlayerGearState,
    categories: &[ShopCategoryDef],
) -> bool {
    let gui_items = build_shop_gui_items(server, player_uuid, category_id, gear, categories);

    let title = categories
        .iter()
        .find(|c| c.id == category_id)
        .map(|c| c.title.as_str())
        .unwrap_or("物品商店");

    server.open_chest_gui(
        player_uuid,
        SHOP_WINDOW_ID,
        ChatComponent::text(format!("物品商店 - {title}")).color(ChatColor::DarkGray),
        6,
        gui_items,
    )
}

/// Refreshes the already-open Item Shop GUI in-place via `update_chest_gui` without resetting cursor.
pub fn update_shop_gui(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    category_id: &str,
    gear: &PlayerGearState,
    categories: &[ShopCategoryDef],
) -> bool {
    let gui_items = build_shop_gui_items(server, player_uuid, category_id, gear, categories);
    server.update_chest_gui(player_uuid, SHOP_WINDOW_ID, 6, gui_items)
}

/// Opens the Quick Buy slot editor Chest GUI for `player_uuid`.
pub fn open_quick_buy_editor_gui(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    stats: &BedwarsPlayerStats,
    categories: &[ShopCategoryDef],
) -> bool {
    open_quick_buy_editor_gui_state(server, player_uuid, stats, categories, None, 0)
}

fn build_quick_buy_editor_items(
    stats: &BedwarsPlayerStats,
    categories: &[ShopCategoryDef],
    selected_item_id: Option<&str>,
    page: usize,
) -> Vec<(usize, ItemStack)> {
    let quick_map = if !stats.quick_buy_customized && stats.quick_buy.is_empty() {
        default_quick_buy_slots()
    } else {
        stats.quick_buy.clone()
    };
    let catalog: Vec<ShopItemDef> = categories
        .iter()
        .skip(1)
        .flat_map(|c| c.items.iter().cloned())
        .collect();

    let mut items = Vec::new();
    for slot in 9..18 {
        items.push((
            slot,
            ItemStack::new(160, 1, 7).with_display(
                "§8 ",
                [
                    "§7上方：配置指南与清空模式",
                    "§7下方：快捷购买槽位（中）与商品库（下）",
                ],
            ),
        ));
    }
    if let Some(sel) = selected_item_id.and_then(|id| catalog.iter().find(|it| it.id == id)) {
        let sel_stack = sel
            .item
            .clone()
            .with_display(
                format!(
                    "§a§l已选中：§f{}",
                    strip_leading_legacy_codes(&sel.display_name)
                ),
                vec![
                    format!(
                        "§7价格：{}{} {}",
                        sel.currency.color_code(),
                        sel.cost,
                        sel.currency.display_name()
                    ),
                    "§e点击中间快捷槽位进行绑定！".to_string(),
                ],
            )
            .add_hide_flags(
                hide_flags::ATTRIBUTES | hide_flags::POTION_EFFECTS | hide_flags::UNBREAKABLE,
            );
        items.push((QUICK_BUY_SELECTED_SLOT, sel_stack));
    } else {
        items.push((
            QUICK_BUY_SELECTED_SLOT,
            ItemStack::new(339, 1, 0).with_display(
                "§e§l快捷购买配置指南",
                [
                    "§71. 点击下方商品库选中一件商品",
                    "§72. 点击中间快捷槽位完成绑定",
                    "§73. 点击右上角红色染料可清空槽位",
                ],
            ),
        ));
    }
    items.push((
        QUICK_BUY_CLEAR_MODE_SLOT,
        ItemStack::new(351, 1, 1).with_display(
            "§c§l清空槽位模式",
            [
                "§7点击取消当前选中的商品",
                "§7随后点击任意快捷槽位即可清空",
            ],
        ),
    ));

    for &slot in &QUICK_BUY_SLOTS {
        if let Some(item_id) = quick_map.get(&slot) {
            if let Some(def) = catalog.iter().find(|it| &it.id == item_id) {
                let bound_stack = def
                    .item
                    .clone()
                    .with_display(
                        format!("§a{}", strip_leading_legacy_codes(&def.display_name)),
                        vec![
                            format!(
                                "§7价格：{}{} {}",
                                def.currency.color_code(),
                                def.cost,
                                def.currency.display_name()
                            ),
                            String::new(),
                            if selected_item_id.is_some() {
                                "§e点击替换为当前选中商品".to_string()
                            } else {
                                "§c点击清空此快捷槽位".to_string()
                            },
                        ],
                    )
                    .add_hide_flags(
                        hide_flags::ATTRIBUTES
                            | hide_flags::POTION_EFFECTS
                            | hide_flags::UNBREAKABLE,
                    );
                items.push((slot, bound_stack));
                continue;
            }
        }
        items.push((
            slot,
            ItemStack::new(160, 1, 14).with_display(
                "§c空快捷槽位",
                ["§7尚未绑定任何商品", "§e先从下方选择商品，再点击此处绑定"],
            ),
        ));
    }

    let per_page = QUICK_BUY_PALETTE_SLOTS.len();
    let total_pages = catalog.len().div_ceil(per_page).max(1);
    let safe_page = page.min(total_pages - 1);
    let start = safe_page * per_page;
    for (idx, def) in catalog.iter().skip(start).take(per_page).enumerate() {
        let is_selected = selected_item_id == Some(def.id.as_str());
        let clean_name = strip_leading_legacy_codes(&def.display_name);
        let pal_stack = def
            .item
            .clone()
            .with_display(
                if is_selected {
                    format!("§a§l✔ {clean_name}")
                } else {
                    format!("§e{clean_name}")
                },
                vec![
                    format!(
                        "§7价格：{}{} {}",
                        def.currency.color_code(),
                        def.cost,
                        def.currency.display_name()
                    ),
                    String::new(),
                    if is_selected {
                        "§a当前已选中，请点击上方快捷槽位！".to_string()
                    } else {
                        "§e点击选中该商品".to_string()
                    },
                ],
            )
            .add_hide_flags(
                hide_flags::ATTRIBUTES | hide_flags::POTION_EFFECTS | hide_flags::UNBREAKABLE,
            );
        items.push((QUICK_BUY_PALETTE_SLOTS[idx], pal_stack));
    }
    if safe_page > 0 {
        items.push((
            QUICK_BUY_PREV_PAGE_SLOT,
            ItemStack::new(262, 1, 0).with_display(
                "§a◀ 上一页",
                vec![format!("§7当前第 {}/{} 页", safe_page + 1, total_pages)],
            ),
        ));
    }
    if safe_page + 1 < total_pages {
        items.push((
            QUICK_BUY_NEXT_PAGE_SLOT,
            ItemStack::new(262, 1, 0).with_display(
                "§a下一页 ▶",
                vec![format!("§7当前第 {}/{} 页", safe_page + 1, total_pages)],
            ),
        ));
    }

    items
}

/// Opens the interactive 2-step Quick Buy editor showing configured slots and a paged item palette.
pub fn open_quick_buy_editor_gui_state(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    stats: &BedwarsPlayerStats,
    categories: &[ShopCategoryDef],
    selected_item_id: Option<&str>,
    page: usize,
) -> bool {
    let items = build_quick_buy_editor_items(stats, categories, selected_item_id, page);
    server.open_chest_gui(
        player_uuid,
        QUICK_BUY_EDITOR_WINDOW_ID,
        ChatComponent::text("快捷购买配置").color(ChatColor::DarkGray),
        6,
        items,
    )
}

/// Updates the already-open Quick Buy Editor GUI in-place via `update_chest_gui`.
pub fn update_quick_buy_editor_gui_state(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    stats: &BedwarsPlayerStats,
    categories: &[ShopCategoryDef],
    selected_item_id: Option<&str>,
    page: usize,
) -> bool {
    let items = build_quick_buy_editor_items(stats, categories, selected_item_id, page);
    server.update_chest_gui(player_uuid, QUICK_BUY_EDITOR_WINDOW_ID, 6, items)
}

/// Processes a click inside the Quick Buy Editor GUI, returning the updated [`OpenShopView`].
#[allow(clippy::too_many_arguments)]
pub fn handle_quick_buy_editor_click(
    player_uuid: Uuid,
    slot_idx: usize,
    selected_item_id: Option<String>,
    page: usize,
    stats: &mut BedwarsPlayerStats,
    categories: &[ShopCategoryDef],
    server: &dyn ServerHandle,
) -> (OpenShopView, bool) {
    let catalog: Vec<ShopItemDef> = categories
        .iter()
        .skip(1)
        .flat_map(|c| c.items.iter().cloned())
        .collect();
    let per_page = QUICK_BUY_PALETTE_SLOTS.len();
    let total_pages = catalog.len().div_ceil(per_page).max(1);
    let mut new_selected = selected_item_id;
    let mut new_page = page.min(total_pages - 1);
    let mut modified_stats = false;

    if slot_idx == QUICK_BUY_CLEAR_MODE_SLOT {
        new_selected = None;
    } else if slot_idx == QUICK_BUY_PREV_PAGE_SLOT {
        new_page = new_page.saturating_sub(1);
    } else if slot_idx == QUICK_BUY_NEXT_PAGE_SLOT {
        if new_page + 1 < total_pages {
            new_page += 1;
        }
    } else if let Some(pos) = QUICK_BUY_PALETTE_SLOTS.iter().position(|&s| s == slot_idx) {
        if let Some(def) = catalog.get(new_page * per_page + pos) {
            new_selected = Some(def.id.clone());
        }
    } else if QUICK_BUY_SLOTS.contains(&slot_idx) {
        if !stats.quick_buy_customized && stats.quick_buy.is_empty() {
            stats.quick_buy = default_quick_buy_slots();
        }
        stats.quick_buy_customized = true;
        if let Some(ref item_id) = new_selected {
            stats.quick_buy.insert(slot_idx, item_id.clone());
        } else {
            stats.quick_buy.remove(&slot_idx);
        }
        modified_stats = true;
    }

    update_quick_buy_editor_gui_state(
        server,
        player_uuid,
        stats,
        categories,
        new_selected.as_deref(),
        new_page,
    );
    (
        OpenShopView::QuickBuyEditor {
            selected_item_id: new_selected,
            page: new_page,
        },
        modified_stats,
    )
}

/// Executes a shop item purchase by `item_id` for `player_uuid`, handling permanent armor/tools,
/// event firing, currency deduction, and addon `ShopCategoryProvider` delegation.
#[allow(clippy::too_many_arguments)]
pub fn purchase_shop_item(
    arena_id: &str,
    player_uuid: Uuid,
    team: TeamColor,
    item_id: &str,
    gear: &mut PlayerGearState,
    stats: &BedwarsPlayerStats,
    extra_items: &[ShopItemDef],
    extra_categories: &[Arc<dyn ShopCategoryProvider>],
    events: &EventBus,
    server: &dyn ServerHandle,
) -> anyhow::Result<bool> {
    purchase_shop_item_with_upgrades(
        arena_id,
        player_uuid,
        team,
        item_id,
        gear,
        0,
        0,
        stats,
        extra_items,
        extra_categories,
        events,
        server,
    )
}

/// Plays BedWars purchase feedback sound (`note.pling` pitch 2.0 on success, `mob.villager.no` pitch 1.0 on failure).
pub fn play_shop_feedback_sound(server: &dyn ServerHandle, player_uuid: Uuid, success: bool) {
    let loc = server
        .get_player(player_uuid)
        .map(|s| s.location)
        .unwrap_or_default();
    if success {
        server.play_sound(player_uuid, "note.pling", loc, 1.0, 2.0);
    } else {
        server.play_sound(player_uuid, "mob.villager.no", loc, 1.0, 1.0);
    }
}

fn give_item_to_hotbar(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    item: ItemStack,
    hotbar_idx: u8,
) -> bool {
    if hotbar_idx > 8 {
        return server.give_item(player_uuid, item);
    }
    let target_slot = 36 + usize::from(hotbar_idx);
    match server.get_player_slot(player_uuid, target_slot) {
        None => server.set_player_slot(player_uuid, target_slot, Some(item)),
        Some(mut existing) => {
            if existing.can_stack_with(&item) {
                let max_stack = existing.max_stack_size();
                if existing.count < max_stack {
                    let add = item.count.min(max_stack - existing.count);
                    let mut rem = item.clone();
                    rem.count -= add;
                    let orig = existing.clone();
                    existing.count += add;
                    server.set_player_slot(player_uuid, target_slot, Some(existing));
                    if rem.count <= 0 {
                        return true;
                    }
                    if server.give_item(player_uuid, rem) {
                        return true;
                    }
                    server.set_player_slot(player_uuid, target_slot, Some(orig));
                    return false;
                }
            }
            // Relocate displaced item to first empty main/hotbar slot (9..45, excluding target_slot)
            let inv = server.get_player_inventory(player_uuid);
            let empty_slot = (9..36)
                .chain((36..45).filter(|&s| s != target_slot))
                .find(|&s| inv.get(s).and_then(|sl| sl.as_ref()).is_none());
            if let Some(dest) = empty_slot {
                server.set_player_slot(player_uuid, dest, Some(existing));
                server.set_player_slot(player_uuid, target_slot, Some(item));
                true
            } else {
                // Inventory full of distinct items: fallback to normal give_item (in case item stacks elsewhere)
                server.give_item(player_uuid, item)
            }
        }
    }
}

fn deliver_purchased_stack(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    stack: ItemStack,
    target_hotbar: Option<u8>,
) -> bool {
    if let Some(hb) = target_hotbar {
        give_item_to_hotbar(server, player_uuid, stack, hb)
    } else {
        server.give_item(player_uuid, stack)
    }
}

/// Executes a shop item purchase applying team `sharpness_level` and `protection_level` NBT
/// and refunding currency if the player's inventory cannot hold the purchased item.
#[allow(clippy::too_many_arguments)]
pub fn purchase_shop_item_with_upgrades(
    arena_id: &str,
    player_uuid: Uuid,
    team: TeamColor,
    item_id: &str,
    gear: &mut PlayerGearState,
    sharpness_level: u8,
    protection_level: u8,
    stats: &BedwarsPlayerStats,
    extra_items: &[ShopItemDef],
    extra_categories: &[Arc<dyn ShopCategoryProvider>],
    events: &EventBus,
    server: &dyn ServerHandle,
) -> anyhow::Result<bool> {
    purchase_shop_item_with_upgrades_ex(
        arena_id,
        player_uuid,
        team,
        item_id,
        gear,
        sharpness_level,
        protection_level,
        None,
        stats,
        extra_items,
        extra_categories,
        events,
        server,
    )
}

/// Validates permanent armor/tool guards and base currency balance for `def` before firing
/// `BedwarsShopPurchaseEvent`. Sends feedback messages & failure sound when ineligible.
pub fn validate_shop_purchase_def(
    player_uuid: Uuid,
    def: &ShopItemDef,
    gear: &PlayerGearState,
    server: &dyn ServerHandle,
) -> bool {
    if !check_permanent_gear_guard(player_uuid, &def.id, gear, server) {
        return false;
    }
    if count_currency(server, player_uuid, def.currency) < usize::from(def.cost) {
        let _ = server.send_message(
            player_uuid,
            ChatComponent::text(format!(
                "购买 {} 需要 {} {}！",
                def.display_name,
                def.cost,
                def.currency.display_name()
            ))
            .color(ChatColor::Red),
        );
        play_shop_feedback_sound(server, player_uuid, false);
        return false;
    }
    true
}

/// Validates permanent armor/tool ownership guards for `item_id`, sending error chat + sound when blocked.
pub fn check_permanent_gear_guard(
    player_uuid: Uuid,
    item_id: &str,
    gear: &PlayerGearState,
    server: &dyn ServerHandle,
) -> bool {
    match item_id {
        "chainmail_armor" if gear.armor_tier >= 1 => {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text("你已拥有该等级或更高级的护甲！").color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            false
        }
        "iron_armor" if gear.armor_tier >= 2 => {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text("你已拥有该等级或更高级的护甲！").color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            false
        }
        "diamond_armor" if gear.armor_tier >= 3 => {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text("你已拥有永久钻石护甲！").color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            false
        }
        "shears" if gear.has_shears => {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text("你已拥有永久剪刀！").color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            false
        }
        "pickaxe_upgrade" if gear.pickaxe_tier >= 4 => {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text("你的镐已升级至最高等级！").color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            false
        }
        "axe_upgrade" if gear.axe_tier >= 4 => {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text("你的斧已升级至最高等级！").color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            false
        }
        _ => true,
    }
}

/// Executes an event-approved shop item purchase atomically against live `gear`, live
/// `sharpness_level` / `protection_level`, and event-resolved `(charge_currency, charge_cost)`.
/// Automatically refunds currency on full inventory or custom `ShopCategoryProvider::on_purchase` error.
#[allow(clippy::too_many_arguments)]
pub fn execute_approved_shop_purchase(
    arena_id: &str,
    player_uuid: Uuid,
    team: TeamColor,
    def: &ShopItemDef,
    charge_currency: Currency,
    charge_cost: u8,
    gear: &mut PlayerGearState,
    sharpness_level: u8,
    protection_level: u8,
    target_hotbar: Option<u8>,
    extra_categories: &[Arc<dyn ShopCategoryProvider>],
    server: &dyn ServerHandle,
) -> anyhow::Result<bool> {
    if !check_permanent_gear_guard(player_uuid, &def.id, gear, server) {
        return Ok(false);
    }

    if !consume_currency(server, player_uuid, charge_currency, charge_cost) {
        let _ = server.send_message(
            player_uuid,
            ChatComponent::text(format!(
                "购买 {} 需要 {} {}！",
                def.display_name,
                charge_cost,
                charge_currency.display_name()
            ))
            .color(ChatColor::Red),
        );
        play_shop_feedback_sound(server, player_uuid, false);
        return Ok(false);
    }

    // Check if an addon ShopCategoryProvider owns this item; refund currency on error!
    for provider in extra_categories {
        match provider.on_purchase(arena_id, player_uuid, &def.id, server) {
            Ok(true) => {
                play_shop_feedback_sound(server, player_uuid, true);
                return Ok(true);
            }
            Ok(false) => {}
            Err(err) => {
                if charge_cost > 0 {
                    give_currency_chunks(
                        server,
                        player_uuid,
                        charge_currency,
                        usize::from(charge_cost),
                    );
                }
                play_shop_feedback_sound(server, player_uuid, false);
                return Err(err);
            }
        }
    }

    Ok(deliver_paid_shop_item(
        player_uuid,
        team,
        def,
        charge_currency,
        charge_cost,
        gear,
        sharpness_level,
        protection_level,
        target_hotbar,
        server,
    ))
}

/// Delivers a built-in/extra shop item whose currency has ALREADY been deducted, updating `gear`,
/// applying live `sharpness_level` / `protection_level`, and refunding currency on full inventory.
#[allow(clippy::too_many_arguments)]
pub fn deliver_paid_shop_item(
    player_uuid: Uuid,
    team: TeamColor,
    def: &ShopItemDef,
    charge_currency: Currency,
    charge_cost: u8,
    gear: &mut PlayerGearState,
    sharpness_level: u8,
    protection_level: u8,
    target_hotbar: Option<u8>,
    server: &dyn ServerHandle,
) -> bool {
    match def.id.as_str() {
        "chainmail_armor" => {
            gear.armor_tier = 1;
            equip_team_armor_with_prot(server, player_uuid, team, gear.armor_tier, protection_level);
        }
        "iron_armor" => {
            gear.armor_tier = 2;
            equip_team_armor_with_prot(server, player_uuid, team, gear.armor_tier, protection_level);
        }
        "diamond_armor" => {
            gear.armor_tier = 3;
            equip_team_armor_with_prot(server, player_uuid, team, gear.armor_tier, protection_level);
        }
        "shears" => {
            if !deliver_purchased_stack(
                server,
                player_uuid,
                ItemStack::new(359, 1, 0).with_unbreakable(true),
                target_hotbar,
            ) {
                refund_currency(server, player_uuid, charge_currency, charge_cost);
                play_shop_feedback_sound(server, player_uuid, false);
                return false;
            }
            gear.has_shears = true;
        }
        "pickaxe_upgrade" => {
            let prev_tier = gear.pickaxe_tier;
            let removed = pickaxe_item_id(prev_tier)
                .and_then(|old_id| take_first_item(server, player_uuid, old_id));
            let next_tier = (prev_tier + 1).min(4);
            let Some(new_stack) = pickaxe_item(next_tier) else {
                if let Some((slot_idx, old_stack)) = removed {
                    server.set_player_slot(player_uuid, slot_idx, Some(old_stack));
                }
                refund_currency(server, player_uuid, charge_currency, charge_cost);
                play_shop_feedback_sound(server, player_uuid, false);
                return false;
            };
            let placed = if target_hotbar.is_none() {
                if let Some((old_slot, _)) = &removed {
                    server.set_player_slot(player_uuid, *old_slot, Some(new_stack))
                } else {
                    server.give_item(player_uuid, new_stack)
                }
            } else {
                deliver_purchased_stack(server, player_uuid, new_stack, target_hotbar)
            };
            if !placed {
                if let Some((slot_idx, old_stack)) = removed {
                    server.set_player_slot(player_uuid, slot_idx, Some(old_stack));
                }
                refund_currency(server, player_uuid, charge_currency, charge_cost);
                play_shop_feedback_sound(server, player_uuid, false);
                return false;
            }
            gear.pickaxe_tier = next_tier;
        }
        "axe_upgrade" => {
            let prev_tier = gear.axe_tier;
            let removed = axe_item_id(prev_tier)
                .and_then(|old_id| take_first_item(server, player_uuid, old_id));
            let next_tier = (prev_tier + 1).min(4);
            let Some(new_stack) = axe_item(next_tier) else {
                if let Some((slot_idx, old_stack)) = removed {
                    server.set_player_slot(player_uuid, slot_idx, Some(old_stack));
                }
                refund_currency(server, player_uuid, charge_currency, charge_cost);
                play_shop_feedback_sound(server, player_uuid, false);
                return false;
            };
            let placed = if target_hotbar.is_none() {
                if let Some((old_slot, _)) = &removed {
                    server.set_player_slot(player_uuid, *old_slot, Some(new_stack))
                } else {
                    server.give_item(player_uuid, new_stack)
                }
            } else {
                deliver_purchased_stack(server, player_uuid, new_stack, target_hotbar)
            };
            if !placed {
                if let Some((slot_idx, old_stack)) = removed {
                    server.set_player_slot(player_uuid, slot_idx, Some(old_stack));
                }
                refund_currency(server, player_uuid, charge_currency, charge_cost);
                play_shop_feedback_sound(server, player_uuid, false);
                return false;
            }
            gear.axe_tier = next_tier;
        }
        "stone_sword" | "iron_sword" | "diamond_sword" => {
            let removed = take_first_item(server, player_uuid, 268);
            let mut sword = def.item.clone().with_unbreakable(true);
            if sharpness_level > 0 {
                sword = sword.with_merged_enchants(&[(16, i16::from(sharpness_level))]);
            }
            let placed = if target_hotbar.is_none() {
                if let Some((old_slot, _)) = &removed {
                    server.set_player_slot(player_uuid, *old_slot, Some(sword))
                } else {
                    server.give_item(player_uuid, sword)
                }
            } else {
                deliver_purchased_stack(server, player_uuid, sword, target_hotbar)
            };
            if !placed {
                if let Some((slot_idx, old_stack)) = removed {
                    server.set_player_slot(player_uuid, slot_idx, Some(old_stack));
                }
                refund_currency(server, player_uuid, charge_currency, charge_cost);
                play_shop_feedback_sound(server, player_uuid, false);
                return false;
            }
        }
        _ => {
            if !deliver_purchased_stack(server, player_uuid, def.item.clone(), target_hotbar) {
                refund_currency(server, player_uuid, charge_currency, charge_cost);
                play_shop_feedback_sound(server, player_uuid, false);
                return false;
            }
        }
    }

    play_shop_feedback_sound(server, player_uuid, true);
    let _ = server.send_message(
        player_uuid,
        ChatComponent::text(format!("已购买 {}", def.display_name)).color(ChatColor::Green),
    );
    true
}

/// Executes a shop item purchase with optional direct hotbar placement (`target_hotbar: 0..=8`),
/// in-place tool/sword upgrades, purchase audio feedback, and automatic currency refund on full inventory.
#[allow(clippy::too_many_arguments)]
pub fn purchase_shop_item_with_upgrades_ex(
    arena_id: &str,
    player_uuid: Uuid,
    team: TeamColor,
    item_id: &str,
    gear: &mut PlayerGearState,
    sharpness_level: u8,
    protection_level: u8,
    target_hotbar: Option<u8>,
    stats: &BedwarsPlayerStats,
    extra_items: &[ShopItemDef],
    extra_categories: &[Arc<dyn ShopCategoryProvider>],
    events: &EventBus,
    server: &dyn ServerHandle,
) -> anyhow::Result<bool> {
    let categories =
        build_shop_categories(player_uuid, team, gear, stats, extra_items, extra_categories);
    let Some(def) = categories
        .iter()
        .skip(1)
        .flat_map(|c| c.items.iter())
        .find(|it| it.id == item_id)
        .cloned()
    else {
        return Ok(false);
    };

    if !validate_shop_purchase_def(player_uuid, &def, gear, server) {
        return Ok(false);
    }

    let mut ev = BedwarsShopPurchaseEvent {
        arena_id: arena_id.to_string(),
        player_uuid,
        item_id: def.id.clone(),
        display_name: def.display_name.clone(),
        currency: def.currency,
        cost: def.cost,
        cancelled: false,
    };
    events.fire(&mut ev);
    if ev.cancelled {
        play_shop_feedback_sound(server, player_uuid, false);
        return Ok(false);
    }

    execute_approved_shop_purchase(
        arena_id,
        player_uuid,
        team,
        &def,
        ev.currency,
        ev.cost,
        gear,
        sharpness_level,
        protection_level,
        target_hotbar,
        extra_categories,
        server,
    )
}

/// Gives `remaining` units of `currency` to `uuid` split into `<= 64`-sized stacks.
/// If the player's inventory is full, falls back to dropping overflow stacks at their location.
pub fn give_currency_chunks(
    server: &dyn ServerHandle,
    uuid: Uuid,
    currency: Currency,
    mut remaining: usize,
) {
    while remaining > 0 {
        let chunk = remaining.min(64) as i8;
        let stack = ItemStack::new(currency.item_id(), chunk, 0);
        if !server.give_item(uuid, stack.clone()) {
            if let Some(snap) = server.get_player(uuid) {
                let _ = server.spawn_dropped_item(&snap.world, snap.location, stack);
            }
        }
        remaining -= chunk as usize;
    }
}

fn refund_currency(server: &dyn ServerHandle, uuid: Uuid, currency: Currency, cost: u8) {
    if cost > 0 {
        give_currency_chunks(server, uuid, currency, usize::from(cost));
    }
    let _ = server.send_message(
        uuid,
        ChatComponent::text("背包已满，无法购买，已退还货币！").color(ChatColor::Red),
    );
}

/// Equips helmet, chestplate, leggings, and boots appropriate for `armor_tier` (`0..=3`).
pub fn equip_team_armor(server: &dyn ServerHandle, uuid: Uuid, team: TeamColor, armor_tier: u8) {
    equip_team_armor_with_prot(server, uuid, team, armor_tier, 0);
}

/// Equips team armor with team-colored leather dye, Unbreakable flag, and optional Protection enchantment (`1..=4`).
pub fn equip_team_armor_with_prot(
    server: &dyn ServerHandle,
    uuid: Uuid,
    team: TeamColor,
    armor_tier: u8,
    protection_level: u8,
) {
    // Slots 5=Helmet, 6=Chestplate, 7=Leggings, 8=Boots in MC 1.8.9 player window
    let rgb = team.leather_rgb();
    let wrap = |id: i16| -> ItemStack {
        let mut stack = ItemStack::new(id, 1, 0).with_unbreakable(true);
        if matches!(id, 298..=301) {
            stack = stack.with_leather_color(rgb);
        }
        if protection_level > 0 {
            stack = stack.with_merged_enchants(&[(0, i16::from(protection_level))]);
        }
        stack
    };
    server.set_player_slot(uuid, 5, Some(wrap(298)));
    server.set_player_slot(uuid, 6, Some(wrap(299)));
    let (legs, boots) = match armor_tier {
        1 => (304, 305), // Chainmail
        2 => (308, 309), // Iron
        3 => (312, 313), // Diamond
        _ => (300, 301), // Leather
    };
    server.set_player_slot(uuid, 7, Some(wrap(legs)));
    server.set_player_slot(uuid, 8, Some(wrap(boots)));
}

/// Applies Sharpness NBT non-destructively to all BedWars swords in `uuid`'s inventory.
pub fn enchant_player_swords(server: &dyn ServerHandle, uuid: Uuid, sharpness_level: u8) {
    if sharpness_level == 0 {
        return;
    }
    for (idx, slot) in server.get_player_inventory(uuid).into_iter().enumerate() {
        if let Some(stack) = slot {
            if matches!(stack.item_id, 268 | 272 | 267 | 276 | 283) {
                let updated = stack
                    .with_unbreakable(true)
                    .with_merged_enchants(&[(16, i16::from(sharpness_level))]);
                server.set_player_slot(uuid, idx, Some(updated));
            }
        }
    }
}

/// Restores starter sword + permanent armor + shears + current pickaxe/axe tiers on spawn/respawn.
pub fn grant_spawn_kit(
    server: &dyn ServerHandle,
    uuid: Uuid,
    team: TeamColor,
    gear: &PlayerGearState,
) {
    grant_spawn_kit_with_upgrades(server, uuid, team, gear, 0, 0);
}

/// Restores starter kit including team Sharpness and Reinforced Armor enchantments.
pub fn grant_spawn_kit_with_upgrades(
    server: &dyn ServerHandle,
    uuid: Uuid,
    team: TeamColor,
    gear: &PlayerGearState,
    sharpness_level: u8,
    protection_level: u8,
) {
    server.clear_inventory(uuid);
    server.close_window(uuid, 0);
    server.clear_inventory(uuid);
    let mut sword = ItemStack::new(268, 1, 0).with_unbreakable(true);
    if sharpness_level > 0 {
        sword = sword.with_merged_enchants(&[(16, i16::from(sharpness_level))]);
    }
    server.give_item(uuid, sword); // Wooden Sword
    if gear.has_shears {
        server.give_item(uuid, ItemStack::new(359, 1, 0).with_unbreakable(true));
    }
    if let Some(pick) = pickaxe_item(gear.pickaxe_tier) {
        server.give_item(uuid, pick);
    }
    if let Some(axe) = axe_item(gear.axe_tier) {
        server.give_item(uuid, axe);
    }
    let compass = ItemStack::new(345, 1, 0)
        .with_display("§a指南针追踪器", ["§7自动指向最近的敌方玩家"]);
    server.set_player_slot(uuid, 44, Some(compass));
    equip_team_armor_with_prot(server, uuid, team, gear.armor_tier, protection_level);
}

fn take_first_item(server: &dyn ServerHandle, uuid: Uuid, item_id: i16) -> Option<(usize, ItemStack)> {
    for (idx, slot) in server.get_player_inventory(uuid).into_iter().enumerate() {
        if let Some(stack) = slot {
            if stack.item_id == item_id {
                server.set_player_slot(uuid, idx, None);
                return Some((idx, stack));
            }
        }
    }
    None
}
