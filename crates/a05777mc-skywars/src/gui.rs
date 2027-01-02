//! Interactive Chest GUIs for `a05777mc-skywars`:
//! - `window_id = 90`: Mode Selector GUI (`SKYWARS_SELECTOR_WINDOW_ID`)
//! - `window_id = 91`: Kit Selector GUI (`SKYWARS_KIT_WINDOW_ID`)
//! - `window_id = 92`: Perk Manager GUI (`SKYWARS_PERK_WINDOW_ID`)

use crate::i18n;
use crate::kits::{
    SkywarsKit, SkywarsMode, DYE_GRAY, ITEM_BARRIER, ITEM_BLAZE_POWDER, ITEM_BOOK, ITEM_BOW,
    ITEM_CLOCK, ITEM_DIAMOND_SWORD, ITEM_DYE, ITEM_IRON_SWORD,
};
use crate::perks::SkywarsPerk;
use crate::runtime::SkywarsRuntime;
use crate::stats::PerkToggleOutcome;
use a05777mc_plugin::{InventoryClickEvent, ReplayApi, ServerHandle, ServiceRegistry};
use a05777mc_types::{hide_flags, ChatComponent, ItemStack, ServerLanguage};
use std::sync::Arc;
use uuid::Uuid;

/// Chest GUI window ID for the SkyWars Mode Selector (`27` slots / 3 rows).
pub const SKYWARS_SELECTOR_WINDOW_ID: u8 = 90;
/// Number of rows in the Mode Selector GUI.
pub const SKYWARS_SELECTOR_ROWS: u8 = 3;

/// Chest GUI window ID for the SkyWars Kit Selector (`36` slots / 4 rows).
pub const SKYWARS_KIT_WINDOW_ID: u8 = 91;
/// Number of rows in the Kit Selector GUI.
pub const SKYWARS_KIT_ROWS: u8 = 4;

/// Chest GUI window ID for the SkyWars Perk Manager (`27` slots / 3 rows).
pub const SKYWARS_PERK_WINDOW_ID: u8 = 92;
/// Number of rows in the Perk Manager GUI.
pub const SKYWARS_PERK_ROWS: u8 = 3;

/// Mode Selector (`window_id = 90`) slot constants.
pub const SLOT_MODE_NORMAL: usize = 11;
pub const SLOT_MODE_INSANE: usize = 15;
pub const SLOT_OPEN_KITS: usize = 20;
pub const SLOT_VIEW_STATS: usize = 22;
pub const SLOT_OPEN_PERKS: usize = 24;
pub const SLOT_WATCH_REPLAYS: usize = 26;

/// Kit Selector (`window_id = 91`) slot mapping for the 8 classic free kits.
pub const KIT_GUI_SLOTS: [(usize, SkywarsKit); 8] = [
    (10, SkywarsKit::Default),
    (12, SkywarsKit::Knight),
    (14, SkywarsKit::Armorer),
    (16, SkywarsKit::Scout),
    (19, SkywarsKit::Ecologist),
    (21, SkywarsKit::Archer),
    (23, SkywarsKit::Pyro),
    (25, SkywarsKit::Farmer),
];
pub const SLOT_KIT_CLOSE: usize = 31;

/// Perk Manager (`window_id = 92`) slot mapping ordered by default unlock requirement:
/// `Nourishment (3)` -> `ArrowRecovery (5)` -> `Juggernaut (10)` ->
/// `BlazingArrows (20)` -> `EnderMastery (30)` -> `Bulldozer (50)`.
pub const PERK_GUI_SLOTS: [(usize, SkywarsPerk); 6] = [
    (10, SkywarsPerk::Nourishment),
    (11, SkywarsPerk::ArrowRecovery),
    (12, SkywarsPerk::Juggernaut),
    (14, SkywarsPerk::BlazingArrows),
    (15, SkywarsPerk::EnderMastery),
    (16, SkywarsPerk::Bulldozer),
];
pub const SLOT_PERK_INFO: usize = 4;
pub const SLOT_PERK_CLOSE: usize = 22;

/// Action bound to a clickable slot inside the SkyWars Mode Selector GUI (`window_id = 90`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SelectorAction {
    JoinMode(SkywarsMode),
    OpenKits,
    ShowStats,
    OpenPerks,
    WatchReplays,
}

/// Maps a Mode Selector slot index to its [`SelectorAction`].
pub const fn selector_action_for_slot(slot: i16) -> Option<SelectorAction> {
    match slot {
        11 => Some(SelectorAction::JoinMode(SkywarsMode::SoloNormal)),
        15 => Some(SelectorAction::JoinMode(SkywarsMode::SoloInsane)),
        20 => Some(SelectorAction::OpenKits),
        22 => Some(SelectorAction::ShowStats),
        24 => Some(SelectorAction::OpenPerks),
        26 => Some(SelectorAction::WatchReplays),
        _ => None,
    }
}

/// Maps a Kit Selector slot index to its [`SkywarsKit`].
pub fn kit_for_slot(slot: i16) -> Option<SkywarsKit> {
    if slot < 0 {
        return None;
    }
    let idx = slot as usize;
    KIT_GUI_SLOTS
        .iter()
        .find_map(|&(s, kit)| (s == idx).then_some(kit))
}

/// Maps a Perk Manager slot index to its [`SkywarsPerk`].
pub fn perk_for_slot(slot: i16) -> Option<SkywarsPerk> {
    if slot < 0 {
        return None;
    }
    let idx = slot as usize;
    PERK_GUI_SLOTS
        .iter()
        .find_map(|&(s, perk)| (s == idx).then_some(perk))
}

impl SkywarsRuntime {
    /// Opens the SkyWars Mode Selector GUI (`window_id = 90`) for `uuid`.
    pub fn open_mode_selector_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let lang = server.language();
        if server.get_player(uuid).is_none() {
            return false;
        }
        if !self.check_can_open_gui(server, uuid, false) {
            return false;
        }

        let normal_count = self.mode_player_count(SkywarsMode::SoloNormal);
        let insane_count = self.mode_player_count(SkywarsMode::SoloInsane);
        let unlock_cfg = self.config.read().perk_unlock_games.clone();
        let stats = self.storage.get_or_default(uuid, "");
        let kit_name = stats.selected_kit.display_name(lang);
        let games_played = stats.games_played;
        let perks_unlocked = unlock_cfg.unlocked_count(games_played);
        let perks_on = stats.effective_enabled_perks(&unlock_cfg).len();
        let total_perks = SkywarsPerk::ALL.len();

        let normal_item = ItemStack::new(ITEM_IRON_SWORD, 1, 0)
            .with_display(
                lang.tr("§a§l单人普通模式", "§a§lSolo Normal"),
                [
                    lang.tr(
                        "§7经典平衡装备 • 12 浮岛混战",
                        "§7Classic balanced loot • 12 floating islands",
                    )
                    .to_string(),
                    if lang.is_en() {
                        format!("§7Online: §a{normal_count} §7players")
                    } else {
                        format!("§7当前人数：§a{normal_count} §7人")
                    },
                    String::new(),
                    lang.tr("§e点击加入普通空岛房间！", "§eClick to join Solo Normal!")
                        .to_string(),
                ],
            )
            .with_hide_flags(hide_flags::ALL);

        let insane_item = ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
            .with_enchants(&[(0, 1)])
            .with_display(
                lang.tr("§c§l单人疯狂模式", "§c§lSolo Insane"),
                [
                    lang.tr(
                        "§7高阶附魔钻石装备 • 末影珍珠与高阶药水",
                        "§7High-tier enchanted diamond gear • Pearls & potions",
                    )
                    .to_string(),
                    if lang.is_en() {
                        format!("§7Online: §e{insane_count} §7players")
                    } else {
                        format!("§7当前人数：§e{insane_count} §7人")
                    },
                    String::new(),
                    lang.tr("§e点击加入疯狂空岛房间！", "§eClick to join Solo Insane!")
                        .to_string(),
                ],
            )
            .with_hide_flags(hide_flags::ALL);

        let kit_item = ItemStack::new(ITEM_BOW, 1, 0)
            .with_display(
                lang.tr("§b§l职业选择", "§b§lKit Selector"),
                [
                    if lang.is_en() {
                        format!("§7Selected: §e{kit_name}")
                    } else {
                        format!("§7当前职业：§e{kit_name}")
                    },
                    lang.tr("§78 种经典免费空岛职业", "§78 free classic SkyWars kits")
                        .to_string(),
                    String::new(),
                    lang.tr("§e点击选择职业", "§eClick to choose a kit")
                        .to_string(),
                ],
            )
            .with_hide_flags(hide_flags::ALL);

        let stats_item = ItemStack::new(ITEM_BOOK, 1, 0)
            .with_display(
                lang.tr("§e§l个人空岛战绩", "§e§lYour SkyWars Stats"),
                [
                    if lang.is_en() {
                        format!("§7Games Played: §b{games_played}")
                    } else {
                        format!("§7累计对局：§b{games_played} 局")
                    },
                    if lang.is_en() {
                        format!(
                            "§7Wins: §a{} §8| §7Losses: §c{}",
                            stats.wins, stats.losses
                        )
                    } else {
                        format!("§7胜场：§a{} §8| §7败场：§c{}", stats.wins, stats.losses)
                    },
                    if lang.is_en() {
                        format!(
                            "§7Kills: §e{} §8| §7Deaths: §c{}",
                            stats.kills, stats.deaths
                        )
                    } else {
                        format!("§7击杀：§e{} §8| §7死亡：§c{}", stats.kills, stats.deaths)
                    },
                    String::new(),
                    lang.tr("§e点击在聊天栏打印详细战绩", "§eClick to print detailed stats")
                        .to_string(),
                ],
            )
            .with_hide_flags(hide_flags::ALL);

        let perk_item = ItemStack::new(ITEM_BLAZE_POWDER, 1, 0)
            .with_display(
                lang.tr("§6§l天赋管理", "§6§lPerk Manager"),
                [
                    if lang.is_en() {
                        format!(
                            "§7Unlocked: §e{perks_unlocked}/{total_perks} §8| §7Enabled: §a{perks_on}/{total_perks}"
                        )
                    } else {
                        format!(
                            "§7已解锁天赋：§e{perks_unlocked}/{total_perks} §8| §7已启用：§a{perks_on}/{total_perks}"
                        )
                    },
                    if lang.is_en() {
                        format!("§7Games Played: §b{games_played}")
                    } else {
                        format!("§7累计局数：§b{games_played} 局")
                    },
                    String::new(),
                    lang.tr("§e点击管理空岛天赋", "§eClick to manage perks")
                        .to_string(),
                ],
            )
            .with_hide_flags(hide_flags::ALL);

        let replay_item = ItemStack::new(ITEM_CLOCK, 1, 0)
            .with_display(
                lang.tr("§d§l观看对局回放", "§d§lWatch Replays"),
                [
                    lang.tr(
                        "§7回看你最近的空岛战争精彩对局",
                        "§7Watch your recently recorded SkyWars matches",
                    )
                    .to_string(),
                    String::new(),
                    lang.tr("§e点击打开回放浏览器", "§eClick to open replay browser")
                        .to_string(),
                ],
            )
            .with_hide_flags(hide_flags::ALL);

        let items = vec![
            (SLOT_MODE_NORMAL, normal_item),
            (SLOT_MODE_INSANE, insane_item),
            (SLOT_OPEN_KITS, kit_item),
            (SLOT_VIEW_STATS, stats_item),
            (SLOT_OPEN_PERKS, perk_item),
            (SLOT_WATCH_REPLAYS, replay_item),
        ];

        let title = ChatComponent::from_legacy_str(lang.tr(
            "§8空岛战争 · 模式选择",
            "§8SkyWars • Mode Selector",
        ));
        if server.open_chest_gui(
            uuid,
            SKYWARS_SELECTOR_WINDOW_ID,
            title,
            SKYWARS_SELECTOR_ROWS,
            items,
        ) {
            self.open_selectors.write().insert(uuid);
            true
        } else {
            false
        }
    }

    fn build_kit_gui_items(
        &self,
        uuid: Uuid,
        lang: ServerLanguage,
    ) -> Vec<(usize, ItemStack)> {
        let selected = self.storage.selected_kit(uuid);
        let mut items = Vec::with_capacity(9);
        for &(slot, kit) in &KIT_GUI_SLOTS {
            let is_selected = kit == selected;
            let name = if is_selected {
                format!("§a§l{} ✔", kit.display_name(lang))
            } else {
                format!("§e§l{}", kit.display_name(lang))
            };
            let mut lore = kit.description_lines(lang);
            lore.push(String::new());
            if is_selected {
                lore.push(
                    lang.tr("§a当前已选中该职业", "§aCurrently selected")
                        .to_string(),
                );
            } else {
                lore.push(
                    lang.tr("§e点击免费装备该职业", "§eClick to select (Free)")
                        .to_string(),
                );
            }
            let mut item = kit
                .icon_item()
                .with_display(name, lore)
                .with_hide_flags(hide_flags::ALL);
            if is_selected {
                item = item.with_enchants(&[(0, 1)]);
            }
            items.push((slot, item));
        }

        items.push((
            SLOT_KIT_CLOSE,
            ItemStack::new(ITEM_BARRIER, 1, 0)
                .with_display(lang.tr("§c§l关闭菜单", "§c§lClose"), Vec::<String>::new())
                .with_hide_flags(hide_flags::ALL),
        ));
        items
    }

    /// Opens the SkyWars Kit Selector GUI (`window_id = 91`) for `uuid`.
    pub fn open_kit_selector_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let lang = server.language();
        if server.get_player(uuid).is_none() {
            return false;
        }
        if !self.check_can_open_gui(server, uuid, true) {
            return false;
        }
        let items = self.build_kit_gui_items(uuid, lang);
        let title = ChatComponent::from_legacy_str(lang.tr(
            "§8空岛战争 · 职业选择",
            "§8SkyWars • Kit Selector",
        ));
        if server.open_chest_gui(uuid, SKYWARS_KIT_WINDOW_ID, title, SKYWARS_KIT_ROWS, items) {
            self.open_kit_guis.write().insert(uuid);
            true
        } else {
            false
        }
    }

    fn build_perk_gui_items(
        &self,
        uuid: Uuid,
        lang: ServerLanguage,
    ) -> Vec<(usize, ItemStack)> {
        let unlock_cfg = self.config.read().perk_unlock_games.clone();
        let games_played = self.storage.games_played(uuid);
        let enabled = self.storage.effective_enabled_perks(uuid, &unlock_cfg);
        let unlocked_count = unlock_cfg.unlocked_count(games_played);
        let enabled_count = enabled.len();
        let total = SkywarsPerk::ALL.len();

        let mut items = Vec::with_capacity(8);

        let info_lore = if lang.is_en() {
            vec![
                format!("§7Unlocked: §e{unlocked_count}/{total} §8| §7Enabled: §a{enabled_count}/{total}"),
                format!("§7Games Played: §b{games_played}"),
                String::new(),
                "§7Complete SkyWars matches to unlock perks.".to_string(),
                "§7Unlocked perks start OFF — click to enable.".to_string(),
            ]
        } else {
            vec![
                format!("§7已解锁天赋：§e{unlocked_count}/{total} §8| §7已启用：§a{enabled_count}/{total}"),
                format!("§7累计完成对局：§b{games_played} 局"),
                String::new(),
                "§7通过完成空岛战争对局逐步解锁天赋，".to_string(),
                "§7解锁后默认关闭，点击下方图标手动开关。".to_string(),
            ]
        };
        items.push((
            SLOT_PERK_INFO,
            ItemStack::new(ITEM_BOOK, 1, 0)
                .with_display(
                    lang.tr("§b§l天赋进度总览", "§b§lPerk Progression"),
                    info_lore,
                )
                .with_hide_flags(hide_flags::ALL),
        ));

        for &(slot, perk) in &PERK_GUI_SLOTS {
            let req = unlock_cfg.required_games(perk);
            let is_unlocked = games_played >= req;
            let is_on = is_unlocked && enabled.contains(&perk);
            let display = perk.display_name(lang);

            let item = if !is_unlocked {
                let rem = req.saturating_sub(games_played);
                let name = if lang.is_en() {
                    format!("§8§l{display} §c[Locked]")
                } else {
                    format!("§8§l{display} §c[未解锁]")
                };
                let lore = if lang.is_en() {
                    vec![
                        perk.description(lang).to_string(),
                        String::new(),
                        format!("§7Unlock: Complete §e{req} §7SkyWars games"),
                        format!("§cProgress: {games_played}/{req} games ({rem} more needed)"),
                    ]
                } else {
                    vec![
                        perk.description(lang).to_string(),
                        String::new(),
                        format!("§7解锁条件：累计完成 §e{req} §7局空岛战争"),
                        format!("§c当前进度：{games_played}/{req} 局（还差 {rem} 局）"),
                    ]
                };
                ItemStack::new(ITEM_DYE, 1, DYE_GRAY)
                    .with_display(name, lore)
                    .with_hide_flags(hide_flags::ALL)
            } else if is_on {
                let name = format!("§a§l{display} ✔");
                let lore = if lang.is_en() {
                    vec![
                        perk.description(lang).to_string(),
                        format!("§aUnlocked ({games_played}/{req} games)"),
                        "§aStatus: [Enabled] ✔".to_string(),
                        String::new(),
                        "§eClick to disable this perk".to_string(),
                    ]
                } else {
                    vec![
                        perk.description(lang).to_string(),
                        format!("§a已解锁（{games_played}/{req} 局）"),
                        "§a当前状态：已启用 ✔".to_string(),
                        String::new(),
                        "§e点击关闭该天赋".to_string(),
                    ]
                };
                perk.icon_item()
                    .with_enchants(&[(0, 1)])
                    .with_display(name, lore)
                    .with_hide_flags(hide_flags::ALL)
            } else {
                let name = if lang.is_en() {
                    format!("§e§l{display} §7[OFF]")
                } else {
                    format!("§e§l{display} §7[已关闭]")
                };
                let lore = if lang.is_en() {
                    vec![
                        perk.description(lang).to_string(),
                        format!("§aUnlocked ({games_played}/{req} games)"),
                        "§7Status: §7[Disabled]".to_string(),
                        String::new(),
                        "§eClick to enable this perk".to_string(),
                    ]
                } else {
                    vec![
                        perk.description(lang).to_string(),
                        format!("§a已解锁（{games_played}/{req} 局）"),
                        "§7当前状态：§7[未启用]".to_string(),
                        String::new(),
                        "§e点击启用该天赋".to_string(),
                    ]
                };
                perk.icon_item()
                    .with_display(name, lore)
                    .with_hide_flags(hide_flags::ALL)
            };

            items.push((slot, item));
        }

        items.push((
            SLOT_PERK_CLOSE,
            ItemStack::new(ITEM_BARRIER, 1, 0)
                .with_display(lang.tr("§c§l关闭菜单", "§c§lClose"), Vec::<String>::new())
                .with_hide_flags(hide_flags::ALL),
        ));
        items
    }

    /// Opens the SkyWars Perk Manager GUI (`window_id = 92`) for `uuid`.
    pub fn open_perk_manager_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let lang = server.language();
        if server.get_player(uuid).is_none() {
            return false;
        }
        if !self.check_can_open_gui(server, uuid, true) {
            return false;
        }
        let unlock_cfg = self.config.read().perk_unlock_games.clone();
        let unlocked = unlock_cfg.unlocked_count(self.storage.games_played(uuid));
        let total = SkywarsPerk::ALL.len();
        let items = self.build_perk_gui_items(uuid, lang);
        let title_str = if lang.is_en() {
            format!("§8SkyWars • Perks ({unlocked}/{total})")
        } else {
            format!("§8空岛战争 · 天赋管理 ({unlocked}/{total})")
        };
        let title = ChatComponent::from_legacy_str(&title_str);
        if server.open_chest_gui(
            uuid,
            SKYWARS_PERK_WINDOW_ID,
            title,
            SKYWARS_PERK_ROWS,
            items,
        ) {
            self.open_perk_guis.write().insert(uuid);
            true
        } else {
            false
        }
    }

    /// Handles clicks inside the Mode Selector GUI (`window_id == 90`).
    pub fn on_selector_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != SKYWARS_SELECTOR_WINDOW_ID {
            return;
        }
        ev.cancelled = true;
        let lang = server.language();

        if !self.check_mutual_exclusion(server, services, ev.uuid) {
            self.open_selectors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, SKYWARS_SELECTOR_WINDOW_ID);
            return;
        }
        if !self.open_selectors.read().contains(&ev.uuid) {
            return;
        }
        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) {
            return;
        }
        let Some(action) = selector_action_for_slot(ev.slot) else {
            return;
        };

        self.open_selectors.write().remove(&ev.uuid);
        server.close_window(ev.uuid, SKYWARS_SELECTOR_WINDOW_ID);

        match action {
            SelectorAction::JoinMode(mode) => {
                self.join_skywars_mode(server, services, ev.uuid, mode);
            }
            SelectorAction::OpenKits => {
                self.open_kit_selector_gui(server, ev.uuid);
            }
            SelectorAction::ShowStats => {
                self.send_stats_for_self(server, ev.uuid);
            }
            SelectorAction::OpenPerks => {
                self.open_perk_manager_gui(server, ev.uuid);
            }
            SelectorAction::WatchReplays => {
                let opened = services
                    .get::<Arc<dyn ReplayApi>>()
                    .is_some_and(|replay| replay.open_replay_browser(server, ev.uuid));
                if !opened {
                    let _ = server.send_message(
                        ev.uuid,
                        i18n::msg(
                            lang,
                            "§c回放系统当前未启用或暂无可观看回放。",
                            "§cReplays are not available right now.",
                        ),
                    );
                }
            }
        }
    }

    /// Handles clicks inside the Kit Selector GUI (`window_id == 91`).
    pub fn on_kit_gui_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != SKYWARS_KIT_WINDOW_ID {
            return;
        }
        ev.cancelled = true;
        let lang = server.language();

        if !self.check_mutual_exclusion(server, services, ev.uuid) {
            self.open_kit_guis.write().remove(&ev.uuid);
            server.close_window(ev.uuid, SKYWARS_KIT_WINDOW_ID);
            return;
        }
        if !self.open_kit_guis.read().contains(&ev.uuid) {
            return;
        }
        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) || ev.slot < 0 {
            return;
        }
        if ev.slot as usize == SLOT_KIT_CLOSE {
            self.open_kit_guis.write().remove(&ev.uuid);
            server.close_window(ev.uuid, SKYWARS_KIT_WINDOW_ID);
            return;
        }
        let Some(kit) = kit_for_slot(ev.slot) else {
            return;
        };

        let username = server
            .get_player(ev.uuid)
            .map(|p| p.username)
            .unwrap_or_default();
        self.select_kit_for_player(server, ev.uuid, &username, kit);

        let items = self.build_kit_gui_items(ev.uuid, lang);
        let _ = server.update_chest_gui(ev.uuid, SKYWARS_KIT_WINDOW_ID, SKYWARS_KIT_ROWS, items);
    }

    /// Handles clicks inside the Perk Manager GUI (`window_id == 92`).
    pub fn on_perk_gui_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != SKYWARS_PERK_WINDOW_ID {
            return;
        }
        ev.cancelled = true;
        let lang = server.language();

        if !self.check_mutual_exclusion(server, services, ev.uuid) {
            self.open_perk_guis.write().remove(&ev.uuid);
            server.close_window(ev.uuid, SKYWARS_PERK_WINDOW_ID);
            return;
        }
        if !self.open_perk_guis.read().contains(&ev.uuid) {
            return;
        }
        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) || ev.slot < 0 {
            return;
        }
        if ev.slot as usize == SLOT_PERK_CLOSE {
            self.open_perk_guis.write().remove(&ev.uuid);
            server.close_window(ev.uuid, SKYWARS_PERK_WINDOW_ID);
            return;
        }
        let Some(perk) = perk_for_slot(ev.slot) else {
            return;
        };

        let username = server
            .get_player(ev.uuid)
            .map(|p| p.username)
            .unwrap_or_default();
        let unlock_cfg = self.config.read().perk_unlock_games.clone();
        match self
            .storage
            .toggle_perk(ev.uuid, &username, perk, &unlock_cfg)
        {
            PerkToggleOutcome::Enabled => {
                let _ = server.send_message(ev.uuid, i18n::info_perk_toggled(lang, perk, true));
                if let Some(snap) = server.get_player(ev.uuid) {
                    server.play_sound(ev.uuid, "random.click", snap.location, 0.8, 1.25);
                }
            }
            PerkToggleOutcome::Disabled => {
                let _ = server.send_message(ev.uuid, i18n::info_perk_toggled(lang, perk, false));
                if let Some(snap) = server.get_player(ev.uuid) {
                    server.play_sound(ev.uuid, "random.click", snap.location, 0.8, 0.8);
                }
            }
            PerkToggleOutcome::Locked {
                games_played,
                required_games,
            } => {
                let _ = server.send_message(
                    ev.uuid,
                    i18n::err_perk_locked(lang, perk, games_played, required_games),
                );
                if let Some(snap) = server.get_player(ev.uuid) {
                    server.play_sound(ev.uuid, "mob.villager.no", snap.location, 0.7, 1.0);
                }
            }
        }

        let items = self.build_perk_gui_items(ev.uuid, lang);
        let _ = server.update_chest_gui(ev.uuid, SKYWARS_PERK_WINDOW_ID, SKYWARS_PERK_ROWS, items);
    }

    /// Sends `uuid`'s own SkyWars statistics summary to chat.
    pub fn send_stats_for_self(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let lang = server.language();
        let name = server
            .get_player(uuid)
            .map(|p| p.username)
            .unwrap_or_else(|| lang.tr("玩家", "Player").to_string());
        let unlock_cfg = self.config.read().perk_unlock_games.clone();
        let stats = self.storage.get_or_default(uuid, &name);
        let _ = server.send_message(uuid, i18n::format_stats_message(lang, &stats, &unlock_cfg));
    }
}
