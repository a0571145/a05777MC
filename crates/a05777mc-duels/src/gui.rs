//! Duels Mode Selector Chest GUI (`window_id = 60`, 54 slots / 6 rows covering all 7 PvP modes).

use crate::i18n;
use crate::kit::{
    DuelMode, QueueKey, TeamSize, ITEM_ANVIL, ITEM_ARROW, ITEM_BARRIER, ITEM_BLAZE_POWDER,
    ITEM_BOOK, ITEM_BOW, ITEM_CLOCK, ITEM_DIAMOND_CHESTPLATE, ITEM_DIAMOND_SWORD,
    ITEM_ENDER_PEARL, ITEM_FISHING_ROD, ITEM_GOLDEN_APPLE, ITEM_IRON_SWORD, ITEM_LAVA_BUCKET,
    ITEM_POTION, ITEM_WATER_BUCKET, POTION_SPLASH_HEALING_II,
};
use crate::runtime::DuelsRuntime;
use a05777mc_plugin::{InventoryClickEvent, ReplayApi, ServerHandle, ServiceRegistry};
use a05777mc_types::{hide_flags, ChatComponent, ItemStack, ServerLanguage};
use std::sync::Arc;
use uuid::Uuid;

/// Chest GUI window ID for the Duels mode selector.
pub const DUELS_SELECTOR_WINDOW_ID: u8 = 60;
/// Number of chest rows in the Duels selector GUI (`6` rows = `54` slots).
pub const DUELS_SELECTOR_ROWS: u8 = 6;

/// Selector GUI 1v1 row slot positions (`10..=16`).
pub const SLOT_CLASSIC_1V1: usize = 10;
pub const SLOT_NODEBUFF_1V1: usize = 11;
pub const SLOT_BUILDUHC_1V1: usize = 12;
pub const SLOT_BOXING_1V1: usize = 13;
pub const SLOT_BOW_1V1: usize = 14;
pub const SLOT_OP_1V1: usize = 15;
pub const SLOT_COMBO_1V1: usize = 16;

/// Selector GUI 2v2 row slot positions (`19..=25`).
pub const SLOT_CLASSIC_2V2: usize = 19;
pub const SLOT_NODEBUFF_2V2: usize = 20;
pub const SLOT_BUILDUHC_2V2: usize = 21;
pub const SLOT_BOXING_2V2: usize = 22;
pub const SLOT_BOW_2V2: usize = 23;
pub const SLOT_OP_2V2: usize = 24;
pub const SLOT_COMBO_2V2: usize = 25;

/// Bottom utility row slot positions (`38`, `40`, `42`).
pub const SLOT_KIT_EDITOR: usize = 38;
pub const SLOT_BOTTOM_CENTER: usize = 40;
pub const SLOT_WATCH_REPLAYS: usize = 42;

/// Action bound to a clickable slot inside the Duels selector GUI.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SelectorAction {
    Queue(QueueKey),
    KitEditor,
    BottomCenter,
    WatchReplays,
}

/// Maps a clicked GUI slot index to its [`SelectorAction`].
pub const fn selector_action_for_slot(slot: i16) -> Option<SelectorAction> {
    match slot {
        10 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Classic,
            TeamSize::OneVOne,
        ))),
        11 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::NoDebuff,
            TeamSize::OneVOne,
        ))),
        12 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::BuildUHC,
            TeamSize::OneVOne,
        ))),
        13 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Boxing,
            TeamSize::OneVOne,
        ))),
        14 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Bow,
            TeamSize::OneVOne,
        ))),
        15 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Op,
            TeamSize::OneVOne,
        ))),
        16 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Combo,
            TeamSize::OneVOne,
        ))),
        19 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Classic,
            TeamSize::TwoVTwo,
        ))),
        20 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::NoDebuff,
            TeamSize::TwoVTwo,
        ))),
        21 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::BuildUHC,
            TeamSize::TwoVTwo,
        ))),
        22 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Boxing,
            TeamSize::TwoVTwo,
        ))),
        23 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Bow,
            TeamSize::TwoVTwo,
        ))),
        24 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Op,
            TeamSize::TwoVTwo,
        ))),
        25 => Some(SelectorAction::Queue(QueueKey::new(
            DuelMode::Combo,
            TeamSize::TwoVTwo,
        ))),
        38 => Some(SelectorAction::KitEditor),
        40 => Some(SelectorAction::BottomCenter),
        42 => Some(SelectorAction::WatchReplays),
        _ => None,
    }
}

fn mode_button_meta(
    mode: DuelMode,
    size: TeamSize,
    lang: ServerLanguage,
) -> (ItemStack, &'static str, &'static str) {
    match (mode, size) {
        (DuelMode::Classic, TeamSize::OneVOne) => (
            ItemStack::new(ITEM_IRON_SWORD, 1, 0),
            "§a§l",
            lang.tr(
                "§7铁套 • 铁剑 • 鱼竿 • 弓箭 • 打火石",
                "§7Iron Armor • Sword • Rod • Bow • F&S",
            ),
        ),
        (DuelMode::Classic, TeamSize::TwoVTwo) => (
            ItemStack::new(ITEM_FISHING_ROD, 1, 0),
            "§a§l",
            lang.tr("§7经典模式 2v2 双人组队对抗", "§72v2 Team Classic PvP"),
        ),
        (DuelMode::NoDebuff, TeamSize::OneVOne) => (
            ItemStack::new(ITEM_POTION, 1, POTION_SPLASH_HEALING_II),
            "§d§l",
            lang.tr(
                "§7保护II钻石套 • 末影珍珠 • 30瓶治疗药水",
                "§7Diamond Prot II • Pearls • 30 Splash Pots",
            ),
        ),
        (DuelMode::NoDebuff, TeamSize::TwoVTwo) => (
            ItemStack::new(ITEM_ENDER_PEARL, 1, 0),
            "§d§l",
            lang.tr(
                "§7药水模式 2v2 组队对抗（珍珠冷却 16 秒）",
                "§72v2 Team PotPvP with 16s Pearl Cooldown",
            ),
        ),
        (DuelMode::BuildUHC, TeamSize::OneVOne) => (
            ItemStack::new(ITEM_LAVA_BUCKET, 1, 0),
            "§6§l",
            lang.tr(
                "§7钻套 • 金头瞬回 • 水岩浆 • 自由搭建",
                "§7Diamond • Golden Heads • Buckets • Blocks",
            ),
        ),
        (DuelMode::BuildUHC, TeamSize::TwoVTwo) => (
            ItemStack::new(ITEM_WATER_BUCKET, 1, 0),
            "§6§l",
            lang.tr(
                "§7建筑极限 2v2 双人搭路与岩浆战术",
                "§72v2 Team BuildUHC with instant arena rollback",
            ),
        ),
        (DuelMode::Boxing, TeamSize::OneVOne) => (
            ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0),
            "§b§l",
            lang.tr(
                "§7迅捷II • 零伤害连击 • 先中100刀获胜",
                "§7Speed II • First to 100 hits wins!",
            ),
        ),
        (DuelMode::Boxing, TeamSize::TwoVTwo) => (
            ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0),
            "§b§l",
            lang.tr(
                "§7拳击 2v2 团队累计先达100命中获胜",
                "§72v2 Team Boxing — first team to 100 hits!",
            ),
        ),
        (DuelMode::Bow, TeamSize::OneVOne) => (
            ItemStack::new(ITEM_BOW, 1, 0),
            "§e§l",
            lang.tr(
                "§7力量III火矢无限弓 • 禁用近战纯远程对决",
                "§7Power III Flame Infinity Bow • Pure Archery",
            ),
        ),
        (DuelMode::Bow, TeamSize::TwoVTwo) => (
            ItemStack::new(ITEM_ARROW, 2, 0),
            "§e§l",
            lang.tr(
                "§7弓箭 2v2 双人远程神射手对抗",
                "§72v2 Team Archery Duels",
            ),
        ),
        (DuelMode::Op, TeamSize::OneVOne) => (
            ItemStack::new(ITEM_GOLDEN_APPLE, 1, 1),
            "§c§l",
            lang.tr(
                "§7保护IV钻套+备用套 • 锋利V • 64附魔金苹果",
                "§7Prot IV + Spare Set • Sharp V • 64 Gapples",
            ),
        ),
        (DuelMode::Op, TeamSize::TwoVTwo) => (
            ItemStack::new(ITEM_DIAMOND_CHESTPLATE, 1, 0),
            "§c§l",
            lang.tr(
                "§7神装 OP 2v2 护甲耐久消耗消耗战",
                "§72v2 Team OP Gapple with armor durability",
            ),
        ),
        (DuelMode::Combo, TeamSize::OneVOne) => (
            ItemStack::new(ITEM_BLAZE_POWDER, 1, 0),
            "§5§l",
            lang.tr(
                "§7极速无敌帧 • 2套备用钻甲 • 16末影珍珠",
                "§7Rapid i-frames • 2 Spare Sets • 16 Pearls",
            ),
        ),
        (DuelMode::Combo, TeamSize::TwoVTwo) => (
            ItemStack::new(ITEM_ENDER_PEARL, 2, 0),
            "§5§l",
            lang.tr(
                "§7连击 Combo 2v2 极速攻防团队对抗",
                "§72v2 Team Rapid Combo Duels",
            ),
        ),
    }
}

impl DuelsRuntime {
    /// Opens the 54-slot Duels Mode Selector Chest GUI (`window_id = 60`) for `uuid`.
    pub fn open_selector_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let lang = server.language();
        if server.get_player(uuid).is_none() {
            return false;
        }
        if let Some(services) = self.attached_services() {
            if Self::is_auth_locked(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_auth_locked(lang));
                return false;
            }
            if Self::is_in_bedwars(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_in_bedwars(lang));
                return false;
            }
            if Self::is_in_skywars(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_in_skywars(lang));
                return false;
            }
            if Self::is_watching_replay(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_watching_replay(lang));
                return false;
            }
        }

        let current_queue = self.player_queue(uuid);
        let initial_elo = self.config.read().elo_initial;
        let stats = self.storage.get_or_default(uuid, "", initial_elo);

        let mut items = Vec::with_capacity(17);

        // Row 1 (10..=16): 1v1 modes; Row 2 (19..=25): 2v2 modes
        for (idx, mode) in DuelMode::ALL.iter().copied().enumerate() {
            for (row_base, size) in [(10usize, TeamSize::OneVOne), (19usize, TeamSize::TwoVTwo)] {
                let key = QueueKey::new(mode, size);
                let is_current_queue = current_queue == Some(key);
                let (playing, queued) = self.bucket_counts(key);
                let (base_item, color, summary_lore) = mode_button_meta(mode, size, lang);
                let name = if is_current_queue {
                    format!("{color}{} {} §a§l✔", mode.display_name(lang), size.label())
                } else {
                    format!("{color}{} {}", mode.display_name(lang), size.label())
                };
                let count_line = if lang.is_en() {
                    format!("§7Playing: §a{playing} §8| §7Queued: §e{queued}")
                } else {
                    format!("§7对战中：§a{playing} §8| §7排队中：§e{queued}")
                };
                let mut lore = vec![summary_lore.to_string(), count_line, String::new()];
                if is_current_queue {
                    if lang.is_en() {
                        lore.push("§aCurrently queued for this mode".to_string());
                        lore.push("§cClick to leave queue".to_string());
                    } else {
                        lore.push("§a当前正在该模式排队中".to_string());
                        lore.push("§c点击取消排队".to_string());
                    }
                } else {
                    lore.push(
                        lang.tr("§e点击加入排队", "§eClick to join!")
                            .to_string(),
                    );
                }
                let mut item = base_item
                    .with_display(name, lore)
                    .with_hide_flags(hide_flags::ALL);
                if is_current_queue {
                    item = item.with_enchants(&[(0, 1)]);
                }
                items.push((row_base + idx, item));
            }
        }

        // Utility Row: Slot 38 (Kit Editor), Slot 40 (Leave Queue / Stats), Slot 42 (Watch Replays)
        items.push((
            SLOT_KIT_EDITOR,
            ItemStack::new(ITEM_ANVIL, 1, 0)
                .with_display(
                    lang.tr("§b§l自定义装备布局", "§b§lKit Layout Editor"),
                    [
                        lang.tr(
                            "§7自由调整所有 7 个模式的快捷栏与背包顺序",
                            "§7Customize hotbar & inventory order for all 7 modes",
                        )
                        .to_string(),
                        String::new(),
                        lang.tr("§e点击打开编辑器", "§eClick to edit kits")
                            .to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ));

        let bottom_center = if let Some(q) = current_queue {
            ItemStack::new(ITEM_BARRIER, 1, 0)
                .with_display(
                    lang.tr("§c§l退出排队", "§c§lLeave Queue"),
                    [
                        if lang.is_en() {
                            format!("§7Queued for: §e{}", q.display_label(lang))
                        } else {
                            format!("§7当前排队：§e{}", q.display_label(lang))
                        },
                        String::new(),
                        lang.tr("§e点击退出当前排队", "§eClick to leave.")
                            .to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL)
        } else {
            let mut lore = Vec::with_capacity(DuelMode::ALL.len() + 3);
            if lang.is_en() {
                lore.push(format!(
                    "§7Total: §a{}W§7/§c{}L §7(Best Active Streak §d{}§7)",
                    stats.total_wins(),
                    stats.total_losses(),
                    stats.max_current_streak()
                ));
                for mode in DuelMode::ALL {
                    let m = stats.for_mode(mode);
                    lore.push(format!(
                        "§7{}: §a{}W§7/§c{}L §7(Streak §d{}§7)",
                        mode.short_name(),
                        m.wins,
                        m.losses,
                        m.streak
                    ));
                }
                lore.push(String::new());
                lore.push("§eClick to print detailed stats.".to_string());
            } else {
                lore.push(format!(
                    "§7总计：§a{}胜§7/§c{}负 §7(当前最高连胜 §d{}§7)",
                    stats.total_wins(),
                    stats.total_losses(),
                    stats.max_current_streak()
                ));
                for mode in DuelMode::ALL {
                    let m = stats.for_mode(mode);
                    lore.push(format!(
                        "§7{}：§a{}胜§7/§c{}负 §7(连胜 §d{}§7)",
                        mode.short_name(),
                        m.wins,
                        m.losses,
                        m.streak
                    ));
                }
                lore.push(String::new());
                lore.push("§e点击在聊天栏查看详细战绩".to_string());
            }
            ItemStack::new(ITEM_BOOK, 1, 0)
                .with_display(lang.tr("§e§l个人决斗战绩", "§e§lYour Duels Stats"), lore)
                .with_hide_flags(hide_flags::ALL)
        };
        items.push((SLOT_BOTTOM_CENTER, bottom_center));

        items.push((
            SLOT_WATCH_REPLAYS,
            ItemStack::new(ITEM_CLOCK, 1, 0)
                .with_display(
                    lang.tr("§d§l观看对局回放", "§d§lWatch Replays"),
                    [
                        lang.tr(
                            "§7回看你最近的决斗精彩瞬间",
                            "§7Review your recent recorded duel matches",
                        )
                        .to_string(),
                        String::new(),
                        lang.tr("§e点击打开回放浏览器", "§eClick to open replay browser")
                            .to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ));

        let title = ChatComponent::from_legacy_str(lang.tr(
            "§8决斗竞技场 · 模式选择",
            "§8Duels • Mode Selector",
        ));
        if server.open_chest_gui(
            uuid,
            DUELS_SELECTOR_WINDOW_ID,
            title,
            DUELS_SELECTOR_ROWS,
            items,
        ) {
            self.open_selectors.write().insert(uuid);
            true
        } else {
            false
        }
    }

    /// Handles clicks inside the Duels Mode Selector Chest GUI (`window_id == 60`).
    pub fn on_selector_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != DUELS_SELECTOR_WINDOW_ID {
            return;
        }
        // Always cancel clicks in window 60 to prevent item theft.
        ev.cancelled = true;

        let lang = server.language();
        if Self::is_auth_locked(services, ev.uuid) {
            self.open_selectors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_SELECTOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(lang));
            return;
        }
        if Self::is_in_bedwars(services, ev.uuid) {
            self.open_selectors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_SELECTOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_in_bedwars(lang));
            return;
        }
        if Self::is_in_skywars(services, ev.uuid) {
            self.open_selectors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_SELECTOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_in_skywars(lang));
            return;
        }
        if Self::is_watching_replay(services, ev.uuid) {
            self.open_selectors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_SELECTOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_watching_replay(lang));
            return;
        }
        if self.is_in_duel_or_spectating(ev.uuid) {
            self.open_selectors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_SELECTOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_already_in_duel(lang));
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

        if !self.open_selectors.write().remove(&ev.uuid) {
            return;
        }
        server.close_window(ev.uuid, DUELS_SELECTOR_WINDOW_ID);

        match action {
            SelectorAction::Queue(key) => {
                if self.player_queue(ev.uuid) == Some(key) {
                    self.handle_leave(server, ev.uuid);
                } else {
                    self.enqueue_player(server, services, ev.uuid, key);
                }
            }
            SelectorAction::KitEditor => {
                self.open_kit_picker_gui(server, ev.uuid);
            }
            SelectorAction::BottomCenter => {
                if self.player_queue(ev.uuid).is_some() {
                    self.handle_leave(server, ev.uuid);
                } else {
                    self.send_stats_for_self(server, ev.uuid);
                }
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

    /// Sends the player's own Duels stats to chat.
    pub fn send_stats_for_self(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let lang = server.language();
        let initial_elo = self.config.read().elo_initial;
        let name = server
            .get_player(uuid)
            .map(|p| p.username)
            .unwrap_or_else(|| lang.tr("玩家", "Player").to_string());
        let stats = self.storage.get_or_default(uuid, &name, initial_elo);
        let _ = server.send_message(uuid, i18n::format_stats_message(lang, &stats));
    }
}
