//! Interactive 27-slot Player Report Category Chest GUI (`window_id = 80`).

use crate::i18n;
use crate::runtime::ModerationRuntime;
use a05777mc_plugin::{InventoryClickEvent, PermissionProvider, ServerHandle, ServiceRegistry};
use a05777mc_types::{hide_flags, ChatComponent, ItemStack, ServerLanguage};
use uuid::Uuid;

/// Conflict-free chest GUI window ID for the interactive Player Report category menu.
pub const REPORT_GUI_WINDOW_ID: u8 = 80;
/// Number of chest rows in the Player Report GUI (`27` slots).
pub const REPORT_GUI_ROWS: u8 = 3;

/// Report category GUI slot indices.
pub const SLOT_COMBAT_CHEAT: usize = 10;
pub const SLOT_MOVEMENT_CHEAT: usize = 11;
pub const SLOT_CHAT_ABUSE: usize = 12;
pub const SLOT_CROSS_TEAMING: usize = 14;
pub const SLOT_BUG_ABUSE: usize = 15;
pub const SLOT_OTHER: usize = 16;

/// Minecraft 1.8.9 item IDs used in the Player Report category GUI.
pub const ITEM_IRON_SWORD: i16 = 267;
pub const ITEM_FEATHER: i16 = 288;
pub const ITEM_PAPER: i16 = 339;
pub const ITEM_RED_BED: i16 = 355;
pub const ITEM_REDSTONE: i16 = 331;
pub const ITEM_BOOK: i16 = 340;

/// Predefined clickable report categories inside the 27-slot Report Chest GUI.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ReportCategory {
    CombatCheat,
    MovementCheat,
    ChatAbuse,
    CrossTeaming,
    BugAbuse,
    Other,
}

impl ReportCategory {
    /// All report categories in slot order.
    pub const ALL: [Self; 6] = [
        Self::CombatCheat,
        Self::MovementCheat,
        Self::ChatAbuse,
        Self::CrossTeaming,
        Self::BugAbuse,
        Self::Other,
    ];

    /// Chest GUI slot index (`0..27`) for this category.
    pub const fn slot(self) -> usize {
        match self {
            Self::CombatCheat => SLOT_COMBAT_CHEAT,
            Self::MovementCheat => SLOT_MOVEMENT_CHEAT,
            Self::ChatAbuse => SLOT_CHAT_ABUSE,
            Self::CrossTeaming => SLOT_CROSS_TEAMING,
            Self::BugAbuse => SLOT_BUG_ABUSE,
            Self::Other => SLOT_OTHER,
        }
    }

    /// Minecraft 1.8.9 numeric item ID for this category icon.
    pub const fn item_id(self) -> i16 {
        match self {
            Self::CombatCheat => ITEM_IRON_SWORD,
            Self::MovementCheat => ITEM_FEATHER,
            Self::ChatAbuse => ITEM_PAPER,
            Self::CrossTeaming => ITEM_RED_BED,
            Self::BugAbuse => ITEM_REDSTONE,
            Self::Other => ITEM_BOOK,
        }
    }

    /// Plain localized reason string saved into `ReportRecord.reason`.
    pub const fn reason(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::CombatCheat, ServerLanguage::En) => "Combat Cheat",
            (Self::CombatCheat, ServerLanguage::Zh) => "疑似战斗作弊",
            (Self::MovementCheat, ServerLanguage::En) => "Movement Cheat",
            (Self::MovementCheat, ServerLanguage::Zh) => "疑似移动作弊",
            (Self::ChatAbuse, ServerLanguage::En) => "Chat Abuse",
            (Self::ChatAbuse, ServerLanguage::Zh) => "辱骂刷屏",
            (Self::CrossTeaming, ServerLanguage::En) => "Cross-Teaming",
            (Self::CrossTeaming, ServerLanguage::Zh) => "恶意组队",
            (Self::BugAbuse, ServerLanguage::En) => "Bug Abuse",
            (Self::BugAbuse, ServerLanguage::Zh) => "利用漏洞",
            (Self::Other, ServerLanguage::En) => "Other",
            (Self::Other, ServerLanguage::Zh) => "其他违规",
        }
    }

    /// Legacy `§`-colored item display name.
    pub const fn display_name(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::CombatCheat, ServerLanguage::En) => "§c§lCombat Cheat",
            (Self::CombatCheat, ServerLanguage::Zh) => "§c§l疑似战斗作弊",
            (Self::MovementCheat, ServerLanguage::En) => "§e§lMovement Cheat",
            (Self::MovementCheat, ServerLanguage::Zh) => "§e§l疑似移动作弊",
            (Self::ChatAbuse, ServerLanguage::En) => "§6§lChat Abuse",
            (Self::ChatAbuse, ServerLanguage::Zh) => "§6§l辱骂刷屏",
            (Self::CrossTeaming, ServerLanguage::En) => "§d§lCross-Teaming",
            (Self::CrossTeaming, ServerLanguage::Zh) => "§d§l恶意组队",
            (Self::BugAbuse, ServerLanguage::En) => "§b§lBug Abuse",
            (Self::BugAbuse, ServerLanguage::Zh) => "§b§l利用漏洞",
            (Self::Other, ServerLanguage::En) => "§f§lOther",
            (Self::Other, ServerLanguage::Zh) => "§f§l其他违规",
        }
    }

    /// Short localized description line shown inside item lore.
    pub const fn description(self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::CombatCheat, ServerLanguage::En) => "KillAura, Reach, AutoClicker, Aimbot",
            (Self::CombatCheat, ServerLanguage::Zh) => "杀戮光环、长臂、连点器、自瞄等",
            (Self::MovementCheat, ServerLanguage::En) => "Fly, Speed, Scaffold, Blink, AntiKB",
            (Self::MovementCheat, ServerLanguage::Zh) => "飞行、加速、自动搭路、反击退等",
            (Self::ChatAbuse, ServerLanguage::En) => "Harassment, Slurs, Spam, Advertising",
            (Self::ChatAbuse, ServerLanguage::Zh) => "辱骂骚扰、刷屏、违规广告等",
            (Self::CrossTeaming, ServerLanguage::En) => "Unfair teaming or sabotaging teammates",
            (Self::CrossTeaming, ServerLanguage::Zh) => "跨队合作、故意演队友等",
            (Self::BugAbuse, ServerLanguage::En) => "Exploiting map or gameplay glitches",
            (Self::BugAbuse, ServerLanguage::Zh) => "恶意卡地图或利用游戏机制漏洞",
            (Self::Other, ServerLanguage::En) => "Other rule violations",
            (Self::Other, ServerLanguage::Zh) => "其他违反服务器规定的行为",
        }
    }
}

/// Maps a clicked chest GUI slot index to its [`ReportCategory`], if any.
pub const fn report_category_for_slot(slot: i16) -> Option<ReportCategory> {
    match slot {
        10 => Some(ReportCategory::CombatCheat),
        11 => Some(ReportCategory::MovementCheat),
        12 => Some(ReportCategory::ChatAbuse),
        14 => Some(ReportCategory::CrossTeaming),
        15 => Some(ReportCategory::BugAbuse),
        16 => Some(ReportCategory::Other),
        _ => None,
    }
}

/// Active report GUI target context tracked while a reporter has `window_id = 80` open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingReportGui {
    pub target_uuid: Uuid,
    pub target_name: String,
    pub world: String,
}

/// Builds the 6 clickable category icon stacks for the 27-slot Player Report GUI.
pub fn build_report_gui_items(lang: ServerLanguage, target_name: &str) -> Vec<(usize, ItemStack)> {
    ReportCategory::ALL
        .into_iter()
        .map(|cat| {
            let lore = if lang.is_en() {
                vec![
                    format!("§7Target: §f{target_name}"),
                    format!("§7{}", cat.description(lang)),
                    String::new(),
                    "§eClick to submit report.".to_string(),
                ]
            } else {
                vec![
                    format!("§7举报对象：§f{target_name}"),
                    format!("§7{}", cat.description(lang)),
                    String::new(),
                    "§e点击提交此类别举报".to_string(),
                ]
            };
            let stack = ItemStack::new(cat.item_id(), 1, 0)
                .with_display(cat.display_name(lang), lore)
                .with_hide_flags(hide_flags::ALL);
            (cat.slot(), stack)
        })
        .collect()
}

impl ModerationRuntime {
    /// Opens the 27-slot Player Report Category Chest GUI (`window_id = 80`) for `reporter_uuid`
    /// targeting `target_input`. Returns `true` if the GUI was opened.
    pub fn open_report_gui_for_player(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        reporter_uuid: Uuid,
        target_input: &str,
    ) -> bool {
        let lang = server.language();

        if Self::is_auth_locked(services, reporter_uuid) {
            let _ = server.send_message(reporter_uuid, i18n::err_auth_locked(lang));
            return false;
        }

        let Some(reporter_snap) = server.get_player(reporter_uuid) else {
            return false;
        };

        let Some(target) = self.resolve_report_target(server, target_input) else {
            let _ = server.send_message(
                reporter_uuid,
                i18n::err_report_target_not_found(lang, target_input),
            );
            return false;
        };

        if target.uuid == reporter_uuid || target.username.eq_ignore_ascii_case(&reporter_snap.username) {
            let _ = server.send_message(reporter_uuid, i18n::err_self_report(lang));
            return false;
        }

        if let Some(remaining) = self.remaining_report_cooldown(reporter_uuid) {
            let _ = server.send_message(
                reporter_uuid,
                i18n::err_report_cooldown(lang, remaining),
            );
            return false;
        }

        let title = if lang.is_en() {
            ChatComponent::from_legacy_str(&format!("§cReport: §8{}", target.username))
        } else {
            ChatComponent::from_legacy_str(&format!("§c举报玩家：§8{}", target.username))
        };
        let items = build_report_gui_items(lang, &target.username);
        if server.open_chest_gui(
            reporter_uuid,
            REPORT_GUI_WINDOW_ID,
            title,
            REPORT_GUI_ROWS,
            items,
        ) {
            self.open_report_guis.write().insert(
                reporter_uuid,
                PendingReportGui {
                    target_uuid: target.uuid,
                    target_name: target.username,
                    world: target.world,
                },
            );
            true
        } else {
            false
        }
    }

    /// Handles `InventoryClickEvent` for the Player Report GUI (`window_id == 80`).
    /// Always cancels clicks in `window_id == 80` to prevent item theft.
    pub fn on_report_gui_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        permissions: &dyn PermissionProvider,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.window_id != REPORT_GUI_WINDOW_ID {
            return;
        }
        // Always cancel clicks in window 80 to prevent item theft.
        ev.cancelled = true;

        let lang = server.language();

        if Self::is_auth_locked(services, ev.uuid) {
            self.open_report_guis.write().remove(&ev.uuid);
            server.close_window(ev.uuid, REPORT_GUI_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(lang));
            return;
        }

        if !self.open_report_guis.read().contains_key(&ev.uuid) {
            return;
        }
        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) {
            return;
        }

        let Some(category) = report_category_for_slot(ev.slot) else {
            return;
        };

        let Some(pending) = self.open_report_guis.write().remove(&ev.uuid) else {
            return;
        };
        server.close_window(ev.uuid, REPORT_GUI_WINDOW_ID);

        let reporter_name = server
            .get_player(ev.uuid)
            .map(|p| p.username)
            .unwrap_or_else(|| ev.uuid.to_string());

        let reason = category.reason(lang);
        let _ = self.submit_resolved_report(
            server,
            services,
            permissions,
            ev.uuid,
            &reporter_name,
            pending.target_uuid,
            &pending.target_name,
            &pending.world,
            reason,
        );
    }

    /// Cleans up pending GUI session state when a player closes `window_id = 80`.
    pub fn on_report_gui_close(&self, uuid: Uuid, window_id: u8) {
        if window_id == REPORT_GUI_WINDOW_ID {
            self.open_report_guis.write().remove(&uuid);
        }
    }
}
