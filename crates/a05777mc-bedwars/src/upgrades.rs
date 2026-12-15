//! Team Upgrades, FIFO 4-Trap Queue, intrusion detection, and addon upgrade/trap hooks.

use crate::shop::{
    consume_currency, count_currency, play_shop_feedback_sound, UPGRADES_WINDOW_ID,
};
use a05777mc_bedwars_api::{
    BedwarsTrapTriggerEvent, BedwarsUpgradePurchaseEvent, Currency, CustomTrapHandler,
    TeamColor, TeamUpgradeHandler, TrapType,
};
use a05777mc_plugin::{EventBus, ServerHandle};
use a05777mc_types::{hide_flags, ChatColor, ChatComponent, ItemStack, Location, ServerLanguage};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Maximum queued traps per team (matching Hypixel BedWars).
pub const MAX_TRAPS_PER_TEAM: usize = 3;

/// Per-team upgrades and FIFO trap queue state.
#[derive(Clone, Debug, Default)]
pub struct TeamUpgradesState {
    pub sharpness: u8,
    pub reinforced_armor: u8,
    pub maniac_miner: u8,
    pub iron_forge: u8,
    pub heal_pool: bool,
    pub dragon_buff: bool,
    pub trap_queue: Vec<TrapType>,
    pub custom_levels: HashMap<String, u8>,
}

impl TeamUpgradesState {
    /// Returns the Diamond cost to enqueue the next trap (`1`, `2`, `4`) or `None` if full.
    pub fn next_trap_cost(&self) -> Option<u8> {
        match self.trap_queue.len() {
            0 => Some(1),
            1 => Some(2),
            2 => Some(4),
            _ => None,
        }
    }
}

/// Built-in upgrade identifiers mapped to chest GUI slots.
pub fn upgrade_id_for_slot(slot: usize) -> Option<&'static str> {
    match slot {
        10 => Some("sharpness"),
        11 => Some("reinforced_armor"),
        12 => Some("maniac_miner"),
        13 => Some("iron_forge"),
        14 => Some("heal_pool"),
        15 => Some("dragon_buff"),
        28 => Some("trap_its_a_trap"),
        29 => Some("trap_counter_offensive"),
        30 => Some("trap_alarm"),
        31 => Some("trap_miner_fatigue"),
        _ => None,
    }
}

/// Returns the localized Chinese display name for a built-in upgrade or trap ID.
pub fn upgrade_display_name(id: &str) -> &str {
    upgrade_display_name_localized(id, ServerLanguage::Zh)
}

/// Returns the localized display name for a built-in upgrade or trap ID (`Zh` or `En`).
pub fn upgrade_display_name_localized(id: &str, lang: ServerLanguage) -> &str {
    match (id, lang) {
        ("sharpness", ServerLanguage::Zh) => "锋利附魔",
        ("reinforced_armor", ServerLanguage::Zh) => "护甲强化",
        ("maniac_miner", ServerLanguage::Zh) => "疯狂矿工",
        ("iron_forge", ServerLanguage::Zh) => "岛屿熔炉",
        ("heal_pool", ServerLanguage::Zh) => "治愈池",
        ("dragon_buff", ServerLanguage::Zh) => "末影龙增益",
        ("trap_its_a_trap", ServerLanguage::Zh) => "这是个陷阱！",
        ("trap_counter_offensive", ServerLanguage::Zh) => "反攻陷阱",
        ("trap_alarm", ServerLanguage::Zh) => "警报陷阱",
        ("trap_miner_fatigue", ServerLanguage::Zh) => "挖掘疲劳陷阱",
        ("sharpness", ServerLanguage::En) => "Sharpened Swords",
        ("reinforced_armor", ServerLanguage::En) => "Reinforced Armor",
        ("maniac_miner", ServerLanguage::En) => "Maniac Miner",
        ("iron_forge", ServerLanguage::En) => "Iron Forge",
        ("heal_pool", ServerLanguage::En) => "Heal Pool",
        ("dragon_buff", ServerLanguage::En) => "Dragon Buff",
        ("trap_its_a_trap", ServerLanguage::En) => "It's a trap!",
        ("trap_counter_offensive", ServerLanguage::En) => "Counter-Offensive Trap",
        ("trap_alarm", ServerLanguage::En) => "Alarm Trap",
        ("trap_miner_fatigue", ServerLanguage::En) => "Miner Fatigue Trap",
        (other, _) => other,
    }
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

fn ensure_lore_color(line: &str) -> String {
    if line.is_empty() || line.contains('§') {
        line.to_string()
    } else {
        format!("§7{line}")
    }
}

#[allow(clippy::too_many_arguments)]
fn decorate_upgrade_icon(
    mut icon: ItemStack,
    title: &str,
    current: u8,
    max: u8,
    next_cost: Option<u8>,
    diamonds: usize,
    description: &[String],
    lang: ServerLanguage,
) -> ItemStack {
    let maxed = current >= max || next_cost.is_none();
    let can_afford = next_cost.is_some_and(|c| diamonds >= usize::from(c));
    let color = if maxed {
        "§6"
    } else if can_afford {
        "§a"
    } else {
        "§c"
    };
    let clean_title = strip_leading_legacy_codes(title);
    let name = format!("{color}§l{clean_title} §7({current}/{max})");
    let mut lore: Vec<String> = description.iter().map(|s| ensure_lore_color(s)).collect();
    lore.push(String::new());
    if let Some(cost) = next_cost.filter(|_| !maxed) {
        if lang.is_en() {
            lore.push(format!("§7Cost: §b{cost} Diamonds"));
            if can_afford {
                lore.push("§eClick to purchase!".to_string());
            } else {
                let missing = usize::from(cost) - diamonds;
                lore.push(format!("§cNot enough Diamonds! Need {missing} more."));
            }
        } else {
            lore.push(format!("§7价格：§b{cost} 钻石"));
            if can_afford {
                lore.push("§e点击购买升级！".to_string());
            } else {
                let missing = usize::from(cost) - diamonds;
                lore.push(format!("§c钻石不足！还差 {missing} 钻石"));
            }
        }
    } else {
        lore.push(
            lang.tr("§6✔ 已达到最高等级！", "§6✔ MAXED!")
                .to_string(),
        );
    }
    icon.count = icon.count.clamp(1, icon.max_stack_size());
    let mut stack = icon.with_display(name, lore).add_hide_flags(hide_flags::ALL);
    if current > 0 {
        stack = stack.with_enchants(&[(34, 1)]);
    }
    stack
}

fn decorate_trap_icon(
    mut icon: ItemStack,
    title: &str,
    next_trap_cost: Option<u8>,
    diamonds: usize,
    description: &[String],
    lang: ServerLanguage,
) -> ItemStack {
    let can_afford = next_trap_cost.is_some_and(|c| diamonds >= usize::from(c));
    let color = if can_afford { "§a" } else { "§c" };
    let clean_title = strip_leading_legacy_codes(title);
    let name = format!("{color}§l{clean_title}");
    let mut lore: Vec<String> = description.iter().map(|s| ensure_lore_color(s)).collect();
    lore.push(String::new());
    if let Some(cost) = next_trap_cost {
        if lang.is_en() {
            lore.push(format!("§7Cost: §b{cost} Diamonds"));
            if can_afford {
                lore.push("§eClick to queue trap!".to_string());
            } else {
                let missing = usize::from(cost) - diamonds;
                lore.push(format!("§cNot enough Diamonds! Need {missing} more."));
            }
        } else {
            lore.push(format!("§7价格：§b{cost} 钻石"));
            if can_afford {
                lore.push("§e点击部署陷阱！".to_string());
            } else {
                let missing = usize::from(cost) - diamonds;
                lore.push(format!("§c钻石不足！还差 {missing} 钻石"));
            }
        }
    } else {
        lore.push(
            lang.tr("§c陷阱队列已满（3/3）", "§cTrap queue is full (3/3)")
                .to_string(),
        );
    }
    icon.count = icon.count.clamp(1, icon.max_stack_size());
    icon.with_display(name, lore).add_hide_flags(hide_flags::ALL)
}

/// Builds the 54-slot Team Upgrades & Traps GUI contents for `player_uuid`.
pub fn build_upgrades_gui_items(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    upgrades: &TeamUpgradesState,
    custom_upgrades: &[Arc<dyn TeamUpgradeHandler>],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
) -> Vec<(usize, ItemStack)> {
    let lang = server.language();
    let diamonds = count_currency(server, player_uuid, Currency::Diamond);
    let next_trap_cost = upgrades.next_trap_cost();

    let mut items = vec![
        (
            10,
            decorate_upgrade_icon(
                ItemStack::new(267, 1, 0),
                upgrade_display_name_localized("sharpness", lang),
                upgrades.sharpness,
                1,
                (upgrades.sharpness < 1).then_some(4),
                diamonds,
                &[lang
                    .tr(
                        "全队所有剑永久获得锋利 I",
                        "Your team permanently gains Sharpness I on all swords!",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            11,
            decorate_upgrade_icon(
                ItemStack::new(311, 1, 0),
                upgrade_display_name_localized("reinforced_armor", lang),
                upgrades.reinforced_armor,
                4,
                [2_u8, 4, 8, 16]
                    .get(usize::from(upgrades.reinforced_armor))
                    .copied(),
                diamonds,
                &[lang
                    .tr(
                        "全队护甲永久获得保护 I - IV",
                        "Your team permanently gains Protection I - IV on all armor!",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            12,
            decorate_upgrade_icon(
                ItemStack::new(285, 1, 0),
                upgrade_display_name_localized("maniac_miner", lang),
                upgrades.maniac_miner,
                2,
                [2_u8, 4]
                    .get(usize::from(upgrades.maniac_miner))
                    .copied(),
                diamonds,
                &[lang
                    .tr(
                        "全队永久获得急迫 I - II 挖掘加速",
                        "All players on your team permanently gain Haste I - II.",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            13,
            decorate_upgrade_icon(
                ItemStack::new(61, 1, 0),
                upgrade_display_name_localized("iron_forge", lang),
                upgrades.iron_forge,
                4,
                [2_u8, 4, 8, 12]
                    .get(usize::from(upgrades.iron_forge))
                    .copied(),
                diamonds,
                &[
                    lang.tr("提升基地资源生成速度", "Upgrade resource spawning on your island.")
                        .to_string(),
                    lang.tr("3 级起额外生成绿宝石", "Tier 3+ spawns Emeralds.")
                        .to_string(),
                ],
                lang,
            ),
        ),
        (
            14,
            decorate_upgrade_icon(
                ItemStack::new(138, 1, 0),
                upgrade_display_name_localized("heal_pool", lang),
                u8::from(upgrades.heal_pool),
                1,
                (!upgrades.heal_pool).then_some(1),
                diamonds,
                &[lang
                    .tr(
                        "基地附近为己方队友提供持续生命恢复",
                        "Creates a Regeneration field around your base!",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            15,
            decorate_upgrade_icon(
                ItemStack::new(122, 1, 0),
                upgrade_display_name_localized("dragon_buff", lang),
                u8::from(upgrades.dragon_buff),
                1,
                (!upgrades.dragon_buff).then_some(5),
                diamonds,
                &[lang
                    .tr(
                        "绝杀阶段为己方额外生成一条末影龙",
                        "Spawns an extra Dragon for your team during Sudden Death!",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            28,
            decorate_trap_icon(
                ItemStack::new(131, 1, 0),
                upgrade_display_name_localized("trap_its_a_trap", lang),
                next_trap_cost,
                diamonds,
                &[lang
                    .tr(
                        "敌人进入基地时获得失明与缓慢（8秒）",
                        "Inflicts Blindness and Slowness for 8 seconds.",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            29,
            decorate_trap_icon(
                ItemStack::new(288, 1, 0),
                upgrade_display_name_localized("trap_counter_offensive", lang),
                next_trap_cost,
                diamonds,
                &[lang
                    .tr(
                        "敌人进入基地时己方获得速度 I 与跳跃提升 II（10秒）",
                        "Grants Speed I and Jump Boost II for 10s to allies near base.",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            30,
            decorate_trap_icon(
                ItemStack::new(76, 1, 0),
                upgrade_display_name_localized("trap_alarm", lang),
                next_trap_cost,
                diamonds,
                &[lang
                    .tr(
                        "显形隐身敌人并向全队发出警报",
                        "Reveals invisible players and alerts your team!",
                    )
                    .to_string()],
                lang,
            ),
        ),
        (
            31,
            decorate_trap_icon(
                ItemStack::new(257, 1, 0),
                upgrade_display_name_localized("trap_miner_fatigue", lang),
                next_trap_cost,
                diamonds,
                &[lang
                    .tr(
                        "敌人进入基地时获得挖掘疲劳 I（10秒）",
                        "Inflicts Mining Fatigue I for 10 seconds.",
                    )
                    .to_string()],
                lang,
            ),
        ),
    ];

    for handler in custom_upgrades {
        let def = handler.definition();
        if def.slot < 54 {
            let current = *upgrades.custom_levels.get(&def.id).unwrap_or(&0);
            let next_cost = (current < def.max_level).then(|| {
                *def.costs
                    .get(usize::from(current))
                    .or_else(|| def.costs.last())
                    .unwrap_or(&4)
            });
            let stack = decorate_upgrade_icon(
                def.icon,
                &def.display_name,
                current,
                def.max_level,
                next_cost,
                diamonds,
                &def.description,
                lang,
            );
            items.push((def.slot, stack));
        }
    }
    for (idx, trap) in custom_traps.iter().enumerate() {
        let slot = 32 + idx;
        if slot < 48 {
            let stack = decorate_trap_icon(
                trap.icon(),
                trap.display_name(),
                next_trap_cost,
                diamonds,
                &trap.description(),
                lang,
            );
            items.push((slot, stack));
        }
    }

    // Separator row (slots 36..45), skipping any slot already claimed by custom upgrades/traps
    for slot in 36..45 {
        if !items.iter().any(|(s, _)| *s == slot) {
            items.push((
                slot,
                ItemStack::new(160, 1, 7).with_display(
                    "§8 ",
                    [lang.tr(
                        "§7下方展示当前已部署的陷阱队列（最多 3 个）",
                        "§7Queued base traps shown below (max 3)",
                    )],
                ),
            ));
        }
    }

    // Show queued trap indicators in bottom row (slots 48, 49, 50)
    for idx in 0..MAX_TRAPS_PER_TEAM {
        let stack = if let Some(trap) = upgrades.trap_queue.get(idx) {
            let trap_name = match trap {
                TrapType::Custom(cid) => custom_traps
                    .iter()
                    .find(|t| t.id() == cid)
                    .map(|t| t.display_name())
                    .unwrap_or_else(|| trap.localized_display_name(lang)),
                _ => trap.localized_display_name(lang),
            };
            ItemStack::new(351, 1, 10)
                .with_display(
                    if lang.is_en() {
                        format!("§a§lTrap #{}: §f{trap_name}", idx + 1)
                    } else {
                        format!("§a§l陷阱槽位 #{}：§f{trap_name}", idx + 1)
                    },
                    [
                        lang.tr("§7已部署在基地中", "§7Active in your base"),
                        lang.tr(
                            "§7敌人入侵基地时将按先进先出顺序触发",
                            "§7Triggers in FIFO order when enemies enter",
                        ),
                    ],
                )
                .add_hide_flags(hide_flags::ALL)
        } else {
            let cost_line = match next_trap_cost {
                Some(cost) if lang.is_en() => format!("§7Next Trap Cost: §b{cost} Diamonds"),
                Some(cost) => format!("§7下一个陷阱费用：§b{cost} 钻石"),
                None => lang
                    .tr("§c陷阱队列已满（3/3）", "§cTrap queue is full (3/3)")
                    .to_string(),
            };
            ItemStack::new(160, 1, 7)
                .with_display(
                    if lang.is_en() {
                        format!("§7Trap #{}: §8Empty", idx + 1)
                    } else {
                        format!("§7陷阱槽位 #{}：§8未部署", idx + 1)
                    },
                    vec![
                        lang.tr("§7尚未部署陷阱", "§7No trap queued").to_string(),
                        cost_line,
                        lang.tr(
                            "§e点击上方陷阱图标即可部署！",
                            "§eClick a trap above to queue one!",
                        )
                        .to_string(),
                    ],
                )
                .add_hide_flags(hide_flags::ALL)
        };
        items.push((48 + idx, stack));
    }

    items
}

/// Opens the 54-slot Team Upgrades & Traps Chest GUI for `player_uuid`.
pub fn open_upgrades_gui(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    upgrades: &TeamUpgradesState,
    custom_upgrades: &[Arc<dyn TeamUpgradeHandler>],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
) -> bool {
    let items = build_upgrades_gui_items(server, player_uuid, upgrades, custom_upgrades, custom_traps);
    server.open_chest_gui(
        player_uuid,
        UPGRADES_WINDOW_ID,
        ChatComponent::text(
            server
                .language()
                .tr("团队升级与陷阱", "Team Upgrades & Traps"),
        )
        .color(ChatColor::DarkGray),
        6,
        items,
    )
}

/// Refreshes the already-open Team Upgrades & Traps GUI in-place via `update_chest_gui`.
pub fn update_upgrades_gui(
    server: &dyn ServerHandle,
    player_uuid: Uuid,
    upgrades: &TeamUpgradesState,
    custom_upgrades: &[Arc<dyn TeamUpgradeHandler>],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
) -> bool {
    let items = build_upgrades_gui_items(server, player_uuid, upgrades, custom_upgrades, custom_traps);
    server.update_chest_gui(player_uuid, UPGRADES_WINDOW_ID, 6, items)
}

/// Prepared diamond team upgrade or trap validated under arena lock before firing events outside the lock.
#[derive(Clone)]
pub struct PreparedUpgrade {
    pub upgrade_id: String,
    pub next_level: u8,
    pub cost: u8,
    pub custom_handler: Option<Arc<dyn TeamUpgradeHandler>>,
    pub custom_trap_id: Option<String>,
}

/// Validates upgrade eligibility and diamond balance without firing events or mutating state.
pub fn prepare_team_upgrade(
    player_uuid: Uuid,
    upgrade_id: &str,
    upgrades: &TeamUpgradesState,
    custom_upgrades: &[Arc<dyn TeamUpgradeHandler>],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
    server: &dyn ServerHandle,
) -> Option<PreparedUpgrade> {
    let plan = if let Some(handler) = custom_upgrades
        .iter()
        .find(|h| h.definition().id == upgrade_id)
    {
        let def = handler.definition();
        let current = *upgrades.custom_levels.get(upgrade_id).unwrap_or(&0);
        if current >= def.max_level {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(
                    server
                        .language()
                        .tr("该升级已达到最高等级！", "This upgrade is already maxed!"),
                )
                .color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            return None;
        }
        let cost = *def
            .costs
            .get(usize::from(current))
            .or_else(|| def.costs.last())
            .unwrap_or(&4);
        PreparedUpgrade {
            upgrade_id: upgrade_id.to_string(),
            next_level: current + 1,
            cost,
            custom_handler: Some(Arc::clone(handler)),
            custom_trap_id: None,
        }
    } else if let Some(trap_handler) = custom_traps.iter().find(|t| t.id() == upgrade_id) {
        let Some(cost) = upgrades.next_trap_cost() else {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(server.language().tr(
                    "陷阱队列已满（最多 3 个）！",
                    "Trap queue is full (max 3 traps)!",
                ))
                .color(ChatColor::Red),
            );
            play_shop_feedback_sound(server, player_uuid, false);
            return None;
        };
        PreparedUpgrade {
            upgrade_id: upgrade_id.to_string(),
            next_level: (upgrades.trap_queue.len() + 1) as u8,
            cost,
            custom_handler: None,
            custom_trap_id: Some(trap_handler.id().to_string()),
        }
    } else {
        match upgrade_id {
            "sharpness" => {
                if upgrades.sharpness >= 1 {
                    play_shop_feedback_sound(server, player_uuid, false);
                    return None;
                }
                PreparedUpgrade {
                    upgrade_id: "sharpness".to_string(),
                    next_level: 1,
                    cost: 4,
                    custom_handler: None,
                    custom_trap_id: None,
                }
            }
            "reinforced_armor" => {
                let costs = [2_u8, 4, 8, 16];
                if upgrades.reinforced_armor >= 4 {
                    play_shop_feedback_sound(server, player_uuid, false);
                    return None;
                }
                PreparedUpgrade {
                    upgrade_id: "reinforced_armor".to_string(),
                    next_level: upgrades.reinforced_armor + 1,
                    cost: costs[usize::from(upgrades.reinforced_armor)],
                    custom_handler: None,
                    custom_trap_id: None,
                }
            }
            "maniac_miner" => {
                let costs = [2_u8, 4];
                if upgrades.maniac_miner >= 2 {
                    play_shop_feedback_sound(server, player_uuid, false);
                    return None;
                }
                PreparedUpgrade {
                    upgrade_id: "maniac_miner".to_string(),
                    next_level: upgrades.maniac_miner + 1,
                    cost: costs[usize::from(upgrades.maniac_miner)],
                    custom_handler: None,
                    custom_trap_id: None,
                }
            }
            "iron_forge" => {
                let costs = [2_u8, 4, 8, 12];
                if upgrades.iron_forge >= 4 {
                    play_shop_feedback_sound(server, player_uuid, false);
                    return None;
                }
                PreparedUpgrade {
                    upgrade_id: "iron_forge".to_string(),
                    next_level: upgrades.iron_forge + 1,
                    cost: costs[usize::from(upgrades.iron_forge)],
                    custom_handler: None,
                    custom_trap_id: None,
                }
            }
            "heal_pool" => {
                if upgrades.heal_pool {
                    play_shop_feedback_sound(server, player_uuid, false);
                    return None;
                }
                PreparedUpgrade {
                    upgrade_id: "heal_pool".to_string(),
                    next_level: 1,
                    cost: 1,
                    custom_handler: None,
                    custom_trap_id: None,
                }
            }
            "dragon_buff" => {
                if upgrades.dragon_buff {
                    play_shop_feedback_sound(server, player_uuid, false);
                    return None;
                }
                PreparedUpgrade {
                    upgrade_id: "dragon_buff".to_string(),
                    next_level: 1,
                    cost: 5,
                    custom_handler: None,
                    custom_trap_id: None,
                }
            }
            "trap_its_a_trap"
            | "trap_counter_offensive"
            | "trap_alarm"
            | "trap_miner_fatigue" => {
                let Some(cost) = upgrades.next_trap_cost() else {
                    let _ = server.send_message(
                        player_uuid,
                        ChatComponent::text(server.language().tr(
                            "陷阱队列已满（最多 3 个）！",
                            "Trap queue is full (max 3 traps)!",
                        ))
                        .color(ChatColor::Red),
                    );
                    play_shop_feedback_sound(server, player_uuid, false);
                    return None;
                };
                PreparedUpgrade {
                    upgrade_id: upgrade_id.to_string(),
                    next_level: (upgrades.trap_queue.len() + 1) as u8,
                    cost,
                    custom_handler: None,
                    custom_trap_id: None,
                }
            }
            _ => return None,
        }
    };

    if count_currency(server, player_uuid, Currency::Diamond) < usize::from(plan.cost) {
        let lang = server.language();
        let disp = custom_upgrades
            .iter()
            .find(|h| h.definition().id == upgrade_id)
            .map(|h| h.definition().display_name)
            .or_else(|| {
                custom_traps
                    .iter()
                    .find(|t| t.id() == upgrade_id)
                    .map(|t| t.display_name().to_string())
            })
            .unwrap_or_else(|| upgrade_display_name_localized(upgrade_id, lang).to_string());
        let msg = if lang.is_en() {
            format!("You need {} Diamonds to buy {disp}!", plan.cost)
        } else {
            format!("购买「{disp}」需要 {} 颗钻石！", plan.cost)
        };
        let _ = server.send_message(player_uuid, ChatComponent::text(msg).color(ChatColor::Red));
        play_shop_feedback_sound(server, player_uuid, false);
        return None;
    }
    Some(plan)
}

/// Checks whether `plan` still matches the exact expected level/queue state on `upgrades`
/// (ensuring concurrent multi-teammate purchases cannot silently skip levels or double-charge).
pub fn can_commit_prepared_upgrade(plan: &PreparedUpgrade, upgrades: &TeamUpgradesState) -> bool {
    if let Some(ref handler) = plan.custom_handler {
        let def = handler.definition();
        let current = *upgrades.custom_levels.get(&plan.upgrade_id).unwrap_or(&0);
        return current < def.max_level && current.saturating_add(1) == plan.next_level;
    }
    if plan.custom_trap_id.is_some() {
        return upgrades.trap_queue.len() < MAX_TRAPS_PER_TEAM
            && upgrades.trap_queue.len() + 1 == usize::from(plan.next_level);
    }
    match plan.upgrade_id.as_str() {
        "sharpness" => upgrades.sharpness < 1 && upgrades.sharpness.saturating_add(1) == plan.next_level,
        "reinforced_armor" => {
            upgrades.reinforced_armor < 4
                && upgrades.reinforced_armor.saturating_add(1) == plan.next_level
        }
        "maniac_miner" => {
            upgrades.maniac_miner < 2
                && upgrades.maniac_miner.saturating_add(1) == plan.next_level
        }
        "iron_forge" => {
            upgrades.iron_forge < 4 && upgrades.iron_forge.saturating_add(1) == plan.next_level
        }
        "heal_pool" => !upgrades.heal_pool && plan.next_level == 1,
        "dragon_buff" => !upgrades.dragon_buff && plan.next_level == 1,
        "trap_its_a_trap" | "trap_counter_offensive" | "trap_alarm" | "trap_miner_fatigue" => {
            upgrades.trap_queue.len() < MAX_TRAPS_PER_TEAM
                && upgrades.trap_queue.len() + 1 == usize::from(plan.next_level)
        }
        _ => false,
    }
}

/// Commits an already-paid [`PreparedUpgrade`] under lock, returning `None` if raced-full.
/// `alive_team_players` receive live gear/effect updates; `notify_team_players` receive chat & sound alerts.
#[allow(clippy::too_many_arguments)]
pub fn commit_prepared_upgrade(
    team: TeamColor,
    plan: &PreparedUpgrade,
    upgrades: &mut TeamUpgradesState,
    alive_team_players: &[Uuid],
    notify_team_players: &[Uuid],
    custom_upgrades: &[Arc<dyn TeamUpgradeHandler>],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
    server: &dyn ServerHandle,
) -> Option<Option<(Arc<dyn TeamUpgradeHandler>, u8)>> {
    if let Some(ref handler) = plan.custom_handler {
        let def = handler.definition();
        let current = *upgrades.custom_levels.get(&plan.upgrade_id).unwrap_or(&0);
        if current >= def.max_level || current.saturating_add(1) != plan.next_level {
            return None;
        }
        let next = current + 1;
        upgrades
            .custom_levels
            .insert(plan.upgrade_id.clone(), next);
        let lang = server.language();
        for &mate in notify_team_players {
            play_shop_feedback_sound(server, mate, true);
            let msg = if lang.is_en() {
                format!("Teammate purchased upgrade: {}", def.display_name)
            } else {
                format!("队友购买了升级：{}", def.display_name)
            };
            let _ = server.send_message(mate, ChatComponent::text(msg).color(ChatColor::Green));
        }
        return Some(Some((Arc::clone(handler), next)));
    }
    if let Some(ref custom_trap_id) = plan.custom_trap_id {
        if upgrades.trap_queue.len() >= MAX_TRAPS_PER_TEAM
            || upgrades.trap_queue.len() + 1 != usize::from(plan.next_level)
        {
            return None;
        }
        upgrades
            .trap_queue
            .push(TrapType::Custom(custom_trap_id.clone()));
    } else {
        match plan.upgrade_id.as_str() {
            "sharpness" => {
                if upgrades.sharpness >= 1 || upgrades.sharpness.saturating_add(1) != plan.next_level {
                    return None;
                }
                upgrades.sharpness = 1;
                for &mate in alive_team_players {
                    crate::shop::enchant_player_swords(server, mate, 1);
                }
            }
            "reinforced_armor" => {
                if upgrades.reinforced_armor >= 4
                    || upgrades.reinforced_armor.saturating_add(1) != plan.next_level
                {
                    return None;
                }
                upgrades.reinforced_armor += 1;
            }
            "maniac_miner" => {
                if upgrades.maniac_miner >= 2
                    || upgrades.maniac_miner.saturating_add(1) != plan.next_level
                {
                    return None;
                }
                upgrades.maniac_miner += 1;
                for &mate in alive_team_players {
                    server.add_potion_effect(
                        mate,
                        3,
                        (upgrades.maniac_miner - 1) as i8,
                        20 * 60 * 60,
                    );
                }
            }
            "iron_forge" => {
                if upgrades.iron_forge >= 4
                    || upgrades.iron_forge.saturating_add(1) != plan.next_level
                {
                    return None;
                }
                upgrades.iron_forge += 1;
            }
            "heal_pool" => {
                if upgrades.heal_pool || plan.next_level != 1 {
                    return None;
                }
                upgrades.heal_pool = true;
            }
            "dragon_buff" => {
                if upgrades.dragon_buff || plan.next_level != 1 {
                    return None;
                }
                upgrades.dragon_buff = true;
            }
            "trap_its_a_trap"
            | "trap_counter_offensive"
            | "trap_alarm"
            | "trap_miner_fatigue" => {
                if upgrades.trap_queue.len() >= MAX_TRAPS_PER_TEAM
                    || upgrades.trap_queue.len() + 1 != usize::from(plan.next_level)
                {
                    return None;
                }
                let trap = match plan.upgrade_id.as_str() {
                    "trap_its_a_trap" => TrapType::ItsATrap,
                    "trap_counter_offensive" => TrapType::CounterOffensive,
                    "trap_alarm" => TrapType::Alarm,
                    _ => TrapType::MinerFatigue,
                };
                upgrades.trap_queue.push(trap);
            }
            _ => return None,
        }
    }

    let lang = server.language();
    let display = custom_upgrades
        .iter()
        .find(|h| h.definition().id == plan.upgrade_id)
        .map(|h| h.definition().display_name)
        .or_else(|| {
            custom_traps
                .iter()
                .find(|t| t.id() == plan.upgrade_id)
                .map(|t| t.display_name().to_string())
        })
        .unwrap_or_else(|| upgrade_display_name_localized(&plan.upgrade_id, lang).to_string());

    let _ = team;
    for &mate in notify_team_players {
        play_shop_feedback_sound(server, mate, true);
        let msg = if lang.is_en() {
            format!("Teammate purchased upgrade: {display}")
        } else {
            format!("队友购买了升级：{display}")
        };
        let _ = server.send_message(mate, ChatComponent::text(msg).color(ChatColor::Green));
    }
    Some(None)
}

/// Purchases a team upgrade or enqueues a trap using `player_uuid`'s Diamonds.
#[allow(clippy::too_many_arguments)]
pub fn purchase_team_upgrade(
    arena_id: &str,
    player_uuid: Uuid,
    team: TeamColor,
    upgrade_id: &str,
    upgrades: &mut TeamUpgradesState,
    team_players: &[Uuid],
    custom_upgrades: &[Arc<dyn TeamUpgradeHandler>],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
    events: &EventBus,
    server: &dyn ServerHandle,
) -> anyhow::Result<bool> {
    // Handle custom addon team upgrades first
    if let Some(handler) = custom_upgrades
        .iter()
        .find(|h| h.definition().id == upgrade_id)
    {
        let def = handler.definition();
        let current = *upgrades.custom_levels.get(upgrade_id).unwrap_or(&0);
        if current >= def.max_level {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(
                    server
                        .language()
                        .tr("该升级已达到最高等级！", "This upgrade is already maxed!"),
                )
                .color(ChatColor::Red),
            );
            return Ok(false);
        }
        let cost = *def
            .costs
            .get(usize::from(current))
            .or_else(|| def.costs.last())
            .unwrap_or(&4);
        if !charge_diamonds(
            arena_id,
            player_uuid,
            team,
            upgrade_id,
            current + 1,
            cost,
            events,
            server,
        ) {
            return Ok(false);
        }
        upgrades
            .custom_levels
            .insert(upgrade_id.to_string(), current + 1);
        handler.on_apply(arena_id, team, current + 1, team_players, server)?;
        return Ok(true);
    }

    // Handle custom addon traps
    if let Some(trap_handler) = custom_traps.iter().find(|t| t.id() == upgrade_id) {
        let Some(cost) = upgrades.next_trap_cost() else {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(server.language().tr(
                    "陷阱队列已满（最多 3 个）！",
                    "Trap queue is full (max 3 traps)!",
                ))
                .color(ChatColor::Red),
            );
            return Ok(false);
        };
        if !charge_diamonds(
            arena_id,
            player_uuid,
            team,
            upgrade_id,
            (upgrades.trap_queue.len() + 1) as u8,
            cost,
            events,
            server,
        ) {
            return Ok(false);
        }
        upgrades
            .trap_queue
            .push(TrapType::Custom(trap_handler.id().to_string()));
        return Ok(true);
    }

    match upgrade_id {
        "sharpness" => {
            if upgrades.sharpness >= 1 {
                return Ok(false);
            }
            if !charge_diamonds(arena_id, player_uuid, team, "sharpness", 1, 4, events, server) {
                return Ok(false);
            }
            upgrades.sharpness = 1;
            for &mate in team_players {
                crate::shop::enchant_player_swords(server, mate, 1);
            }
        }
        "reinforced_armor" => {
            let costs = [2_u8, 4, 8, 16];
            if upgrades.reinforced_armor >= 4 {
                return Ok(false);
            }
            let cost = costs[usize::from(upgrades.reinforced_armor)];
            let next = upgrades.reinforced_armor + 1;
            if !charge_diamonds(
                arena_id,
                player_uuid,
                team,
                "reinforced_armor",
                next,
                cost,
                events,
                server,
            ) {
                return Ok(false);
            }
            upgrades.reinforced_armor = next;
        }
        "maniac_miner" => {
            let costs = [2_u8, 4];
            if upgrades.maniac_miner >= 2 {
                return Ok(false);
            }
            let cost = costs[usize::from(upgrades.maniac_miner)];
            let next = upgrades.maniac_miner + 1;
            if !charge_diamonds(
                arena_id,
                player_uuid,
                team,
                "maniac_miner",
                next,
                cost,
                events,
                server,
            ) {
                return Ok(false);
            }
            upgrades.maniac_miner = next;
            for &mate in team_players {
                server.add_potion_effect(mate, 3, (next - 1) as i8, 20 * 60 * 60);
            }
        }
        "iron_forge" => {
            let costs = [2_u8, 4, 8, 12];
            if upgrades.iron_forge >= 4 {
                return Ok(false);
            }
            let cost = costs[usize::from(upgrades.iron_forge)];
            let next = upgrades.iron_forge + 1;
            if !charge_diamonds(
                arena_id,
                player_uuid,
                team,
                "iron_forge",
                next,
                cost,
                events,
                server,
            ) {
                return Ok(false);
            }
            upgrades.iron_forge = next;
        }
        "heal_pool" => {
            if upgrades.heal_pool {
                return Ok(false);
            }
            if !charge_diamonds(arena_id, player_uuid, team, "heal_pool", 1, 1, events, server) {
                return Ok(false);
            }
            upgrades.heal_pool = true;
        }
        "dragon_buff" => {
            if upgrades.dragon_buff {
                return Ok(false);
            }
            if !charge_diamonds(arena_id, player_uuid, team, "dragon_buff", 1, 5, events, server) {
                return Ok(false);
            }
            upgrades.dragon_buff = true;
        }
        "trap_its_a_trap" | "trap_counter_offensive" | "trap_alarm" | "trap_miner_fatigue" => {
            let Some(cost) = upgrades.next_trap_cost() else {
                let _ = server.send_message(
                    player_uuid,
                    ChatComponent::text(server.language().tr(
                        "陷阱队列已满（最多 3 个）！",
                        "Trap queue is full (max 3 traps)!",
                    ))
                    .color(ChatColor::Red),
                );
                return Ok(false);
            };
            let trap = match upgrade_id {
                "trap_its_a_trap" => TrapType::ItsATrap,
                "trap_counter_offensive" => TrapType::CounterOffensive,
                "trap_alarm" => TrapType::Alarm,
                _ => TrapType::MinerFatigue,
            };
            if !charge_diamonds(
                arena_id,
                player_uuid,
                team,
                upgrade_id,
                (upgrades.trap_queue.len() + 1) as u8,
                cost,
                events,
                server,
            ) {
                return Ok(false);
            }
            upgrades.trap_queue.push(trap);
        }
        _ => return Ok(false),
    }

    let lang = server.language();
    let display = custom_upgrades
        .iter()
        .find(|h| h.definition().id == upgrade_id)
        .map(|h| h.definition().display_name)
        .or_else(|| {
            custom_traps
                .iter()
                .find(|t| t.id() == upgrade_id)
                .map(|t| t.display_name().to_string())
        })
        .unwrap_or_else(|| upgrade_display_name_localized(upgrade_id, lang).to_string());

    for &mate in team_players {
        let msg = if lang.is_en() {
            format!("Teammate purchased upgrade: {display}")
        } else {
            format!("队友购买了升级：{display}")
        };
        let _ = server.send_message(mate, ChatComponent::text(msg).color(ChatColor::Green));
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn charge_diamonds(
    arena_id: &str,
    player_uuid: Uuid,
    team: TeamColor,
    upgrade_id: &str,
    new_level: u8,
    cost: u8,
    events: &EventBus,
    server: &dyn ServerHandle,
) -> bool {
    if count_currency(server, player_uuid, Currency::Diamond) < usize::from(cost) {
        let lang = server.language();
        let name = upgrade_display_name_localized(upgrade_id, lang);
        let msg = if lang.is_en() {
            format!("You need {cost} Diamonds to buy {name}!")
        } else {
            format!("购买「{name}」需要 {cost} 颗钻石！")
        };
        let _ = server.send_message(player_uuid, ChatComponent::text(msg).color(ChatColor::Red));
        return false;
    }

    let mut ev = BedwarsUpgradePurchaseEvent {
        arena_id: arena_id.to_string(),
        player_uuid,
        team,
        upgrade_id: upgrade_id.to_string(),
        new_level,
        diamond_cost: cost,
        cancelled: false,
    };
    events.fire(&mut ev);
    if ev.cancelled {
        return false;
    }

    consume_currency(server, player_uuid, Currency::Diamond, ev.diamond_cost)
}

/// Candidate trap detected under lock before firing `BedwarsTrapTriggerEvent` outside the lock.
#[derive(Clone)]
pub struct PendingTrapTrigger {
    pub arena_id: String,
    pub target_team: TeamColor,
    pub bed_loc: Location,
    pub intruder_uuid: Uuid,
    pub intruder_name: String,
    pub intruder_team: Option<TeamColor>,
    pub trap: TrapType,
    pub defenders: Vec<Uuid>,
    pub custom_handler: Option<Arc<dyn CustomTrapHandler>>,
}

/// Applies a confirmed trap trigger under arena lock and returns an optional custom handler to invoke outside lock.
/// `alive_defenders` receive Counter-Offensive buffs; `notify_defenders` receive center-screen title,
/// personal alert sound at their own location, and chat alert.
pub fn commit_trap_trigger(
    candidate: &PendingTrapTrigger,
    upgrades: &mut TeamUpgradesState,
    alive_defenders: &[Uuid],
    notify_defenders: &[Uuid],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
    server: &dyn ServerHandle,
) -> Option<(TrapType, Option<Arc<dyn CustomTrapHandler>>)> {
    if upgrades.trap_queue.first() != Some(&candidate.trap) {
        return None;
    }
    let trap = upgrades.trap_queue.remove(0);
    let custom_to_run = match &trap {
        TrapType::ItsATrap => {
            server.add_potion_effect(candidate.intruder_uuid, 15, 0, 160);
            server.add_potion_effect(candidate.intruder_uuid, 2, 0, 160);
            None
        }
        TrapType::CounterOffensive => {
            for &mate in alive_defenders {
                server.add_potion_effect_if_stronger(mate, 1, 0, 200);
                server.add_potion_effect_if_stronger(mate, 8, 1, 200);
            }
            None
        }
        TrapType::Alarm => {
            server.remove_potion_effect(candidate.intruder_uuid, 14);
            server.set_invisible(candidate.intruder_uuid, false);
            None
        }
        TrapType::MinerFatigue => {
            server.add_potion_effect(candidate.intruder_uuid, 4, 0, 200);
            None
        }
        TrapType::Custom(custom_id) => custom_traps
            .iter()
            .find(|t| t.id() == custom_id)
            .cloned(),
    };

    let lang = server.language();
    let (subtitle, chat_msg) = match &trap {
        TrapType::Alarm => {
            let intruder_label = match candidate.intruder_team {
                Some(t) => format!(
                    "{}[{}] {}",
                    t.color_code(),
                    t.localized_short_code(lang),
                    candidate.intruder_name
                ),
                None => format!("§f{}", candidate.intruder_name),
            };
            if lang.is_en() {
                (
                    format!("{intruder_label} §eentered your base!"),
                    format!("§c§lALARM TRAP! {intruder_label} §eentered your base!"),
                )
            } else {
                (
                    format!("{intruder_label} §e闯入了你的基地！"),
                    format!("§c§l警报陷阱触发！ {intruder_label} §e闯入了你的基地！"),
                )
            }
        }
        _ => {
            let trap_name = trap.localized_display_name(lang);
            if lang.is_en() {
                (
                    format!("§e{trap_name} was triggered!"),
                    format!("§cYour {trap_name} was triggered!"),
                )
            } else {
                (
                    format!("§e「{trap_name}」已被敌方触发！"),
                    format!("§c基地触发了「{trap_name}」！"),
                )
            }
        }
    };

    for &mate in notify_defenders {
        let sound_loc = server
            .get_player(mate)
            .map(|s| s.location)
            .unwrap_or(candidate.bed_loc);
        server.play_sound(mate, "mob.enderdragon.growl", sound_loc, 1.0, 1.5);
        let _ = server.send_title(
            mate,
            Some(
                ChatComponent::text(lang.tr("陷阱已触发！", "TRAP TRIGGERED!"))
                    .color(ChatColor::Red)
                    .bold(true),
            ),
            Some(ChatComponent::from_legacy_str(&subtitle)),
            5,
            40,
            10,
        );
        let _ = server.send_message(mate, ChatComponent::from_legacy_str(&chat_msg));
    }
    Some((trap, custom_to_run))
}

/// Checks if `intruder_loc` triggers the front FIFO trap of `target_team` and applies effects.
#[allow(clippy::too_many_arguments)]
pub fn check_and_trigger_trap(
    arena_id: &str,
    target_team: TeamColor,
    bed_loc: Location,
    intruder_uuid: Uuid,
    intruder_loc: Location,
    intruder_immune: bool,
    upgrades: &mut TeamUpgradesState,
    defenders: &[Uuid],
    custom_traps: &[Arc<dyn CustomTrapHandler>],
    events: &EventBus,
    server: &dyn ServerHandle,
) -> Option<TrapType> {
    if intruder_immune || upgrades.trap_queue.is_empty() {
        return None;
    }
    // 8-block intrusion radius around team bed/base
    if bed_loc.distance_squared(&intruder_loc) > 64.0 {
        return None;
    }

    let trap = upgrades.trap_queue.first()?.clone();
    let mut ev = BedwarsTrapTriggerEvent {
        arena_id: arena_id.to_string(),
        target_team,
        intruder_uuid,
        trap: trap.clone(),
        cancelled: false,
    };
    events.fire(&mut ev);
    if ev.cancelled {
        return None;
    }

    upgrades.trap_queue.remove(0);

    match &trap {
        TrapType::ItsATrap => {
            server.add_potion_effect(intruder_uuid, 15, 0, 160); // Blindness 8s
            server.add_potion_effect(intruder_uuid, 2, 0, 160); // Slowness 8s
        }
        TrapType::CounterOffensive => {
            for &mate in defenders {
                server.add_potion_effect_if_stronger(mate, 1, 0, 200); // Speed I 10s
                server.add_potion_effect_if_stronger(mate, 8, 1, 200); // Jump II 10s
            }
        }
        TrapType::Alarm => {
            server.remove_potion_effect(intruder_uuid, 14);
            server.set_invisible(intruder_uuid, false);
        }
        TrapType::MinerFatigue => {
            server.add_potion_effect(intruder_uuid, 4, 0, 200); // Mining Fatigue I 10s
        }
        TrapType::Custom(custom_id) => {
            if let Some(handler) = custom_traps.iter().find(|t| t.id() == custom_id) {
                let _ = handler.on_trigger(arena_id, target_team, intruder_uuid, defenders, server);
            }
        }
    }

    let lang = server.language();
    let intruder_name = server
        .get_player(intruder_uuid)
        .map(|s| s.username)
        .unwrap_or_else(|| lang.tr("敌人", "An enemy").to_string());
    let (subtitle, chat_msg) = match &trap {
        TrapType::Alarm => {
            if lang.is_en() {
                (
                    format!("§f{intruder_name} §eentered your base!"),
                    format!("§c§lALARM TRAP! §f{intruder_name} §eentered your base!"),
                )
            } else {
                (
                    format!("§f{intruder_name} §e闯入了你的基地！"),
                    format!("§c§l警报陷阱触发！ §f{intruder_name} §e闯入了你的基地！"),
                )
            }
        }
        _ => {
            let trap_name = trap.localized_display_name(lang);
            if lang.is_en() {
                (
                    format!("§e{trap_name} was triggered!"),
                    format!("§cYour {trap_name} was triggered!"),
                )
            } else {
                (
                    format!("§e「{trap_name}」已被敌方触发！"),
                    format!("§c基地触发了「{trap_name}」！"),
                )
            }
        }
    };
    for &mate in defenders {
        let sound_loc = server.get_player(mate).map(|s| s.location).unwrap_or(bed_loc);
        server.play_sound(mate, "mob.enderdragon.growl", sound_loc, 1.0, 1.5);
        let _ = server.send_title(
            mate,
            Some(
                ChatComponent::text(lang.tr("陷阱已触发！", "TRAP TRIGGERED!"))
                    .color(ChatColor::Red)
                    .bold(true),
            ),
            Some(ChatComponent::from_legacy_str(&subtitle)),
            5,
            40,
            10,
        );
        let _ = server.send_message(mate, ChatComponent::from_legacy_str(&chat_msg));
    }
    Some(trap)
}
