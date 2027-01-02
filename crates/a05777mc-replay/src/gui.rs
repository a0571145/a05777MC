//! Interactive 54-slot Replay Browser Chest GUI (`window_id = 85`).

use crate::format::ReplayIndexEntry;
use crate::i18n;
use a05777mc_plugin::{ReplayMatchKind, ServerHandle};
use a05777mc_types::{hide_flags, ChatComponent, ItemStack, ServerLanguage};
use std::collections::HashMap;
use uuid::Uuid;

/// Conflict-free Chest GUI window ID for the Replay Browser.
pub const REPLAY_BROWSER_WINDOW_ID: u8 = 85;
/// Number of chest rows in the Replay Browser GUI (`54` slots: `0..45` replays + `45..54` toolbar).
pub const REPLAY_BROWSER_ROWS: u8 = 6;
/// Maximum replay entries shown per page.
pub const REPLAY_BROWSER_PAGE_SIZE: usize = 45;

/// Bottom toolbar slot indices.
pub const SLOT_PREV_PAGE: usize = 45;
pub const SLOT_PAGE_INFO: usize = 49;
pub const SLOT_CLOSE: usize = 50;
pub const SLOT_NEXT_PAGE: usize = 53;
pub const SLOT_EMPTY_NOTICE: usize = 22;

const ITEM_BARRIER: i16 = 166;
const ITEM_ARROW: i16 = 262;
const ITEM_DIAMOND_SWORD: i16 = 276;
const ITEM_PAPER: i16 = 339;
const ITEM_BOOK: i16 = 340;
const ITEM_BED: i16 = 355;
const ITEM_EYE_OF_ENDER: i16 = 381;

/// Per-viewer state while the Replay Browser GUI (`window_id = 85`) is open.
#[derive(Clone, Debug)]
pub struct OpenBrowserState {
    pub page: usize,
    pub staff_all: bool,
    pub has_prev: bool,
    pub has_next: bool,
    pub slot_replays: HashMap<usize, String>,
}

/// Builds and opens the 54-slot Replay Browser Chest GUI (`REPLAY_BROWSER_WINDOW_ID = 85`)
/// for `viewer`, returning the tracked [`OpenBrowserState`] if the window opened.
pub fn open_browser_gui(
    server: &dyn ServerHandle,
    viewer: Uuid,
    entries: &[ReplayIndexEntry],
    page: usize,
    staff_all: bool,
    show_lock_info: bool,
) -> Option<OpenBrowserState> {
    let lang = server.language();
    let total = entries.len();
    let total_pages = total.div_ceil(REPLAY_BROWSER_PAGE_SIZE).max(1);
    let current_page = page.min(total_pages - 1);
    let start = current_page * REPLAY_BROWSER_PAGE_SIZE;
    let slice = entries
        .get(start..)
        .map(|s| &s[..s.len().min(REPLAY_BROWSER_PAGE_SIZE)])
        .unwrap_or(&[]);

    let mut items: Vec<(usize, ItemStack)> = Vec::with_capacity(slice.len() + 4);
    let mut slot_replays = HashMap::with_capacity(slice.len());

    if slice.is_empty() {
        let empty_item = ItemStack::new(ITEM_PAPER, 1, 0)
            .with_display(
                lang.tr("§e暂无回放记录", "§eNo Replays Found"),
                [lang.tr(
                    "§7完成决斗、起床战争或空岛战争对局后将自动保存回放。",
                    "§7Completed Duels, BedWars, and SkyWars matches are recorded automatically.",
                )],
            )
            .with_hide_flags(hide_flags::ALL);
        items.push((SLOT_EMPTY_NOTICE, empty_item));
    } else {
        for (idx, entry) in slice.iter().enumerate() {
            slot_replays.insert(idx, entry.replay_id.clone());
            items.push((idx, build_replay_item(lang, entry, show_lock_info)));
        }
    }

    let has_prev = current_page > 0;
    let has_next = current_page + 1 < total_pages;

    if has_prev {
        let prev_item = ItemStack::new(ITEM_ARROW, 1, 0)
            .with_display(
                lang.tr("§e« 上一页", "§e« Previous Page"),
                [if lang.is_en() {
                    format!("§7Go to page {}", current_page)
                } else {
                    format!("§7前往第 {} 页", current_page)
                }],
            )
            .with_hide_flags(hide_flags::ALL);
        items.push((SLOT_PREV_PAGE, prev_item));
    }

    let scope_line = if staff_all {
        lang.tr("§7视图范围：§b全部回放（管理视图）", "§7Scope: §bAll Replays (Staff)")
    } else {
        lang.tr("§7视图范围：§a我参与的对局", "§7Scope: §aYour Replays")
    };
    let info_item = ItemStack::new(ITEM_BOOK, 1, 0)
        .with_display(
            lang.tr("§b§l对局回放浏览器", "§b§lReplay Browser"),
            [
                scope_line.to_string(),
                if lang.is_en() {
                    format!("§7Total: §f{total} §8| §7Page §f{}/{total_pages}", current_page + 1)
                } else {
                    format!("§7总计：§f{total} 条 §8| §7第 §f{}/{total_pages} §7页", current_page + 1)
                },
                lang.tr("§e点击任意对局图标立即进入实时回放！", "§eClick any replay icon to watch live!").to_string(),
            ],
        )
        .with_hide_flags(hide_flags::ALL);
    items.push((SLOT_PAGE_INFO, info_item));

    let close_item = ItemStack::new(ITEM_BARRIER, 1, 0)
        .with_display(
            lang.tr("§c关闭菜单", "§cClose"),
            [lang.tr("§7点击关闭回放浏览器", "§7Click to close replay browser")],
        )
        .with_hide_flags(hide_flags::ALL);
    items.push((SLOT_CLOSE, close_item));

    if has_next {
        let next_item = ItemStack::new(ITEM_ARROW, 1, 0)
            .with_display(
                lang.tr("§e下一页 »", "§eNext Page »"),
                [if lang.is_en() {
                    format!("§7Go to page {}", current_page + 2)
                } else {
                    format!("§7前往第 {} 页", current_page + 2)
                }],
            )
            .with_hide_flags(hide_flags::ALL);
        items.push((SLOT_NEXT_PAGE, next_item));
    }

    let title = if lang.is_en() {
        if staff_all {
            format!("§b§lReplays (All · {}/{total_pages})", current_page + 1)
        } else {
            format!("§b§lYour Replays ({}/{total_pages})", current_page + 1)
        }
    } else if staff_all {
        format!("§b§l回放列表（全部 · {}/{total_pages}）", current_page + 1)
    } else {
        format!("§b§l我的对局回放（{}/{total_pages}）", current_page + 1)
    };

    if server.open_chest_gui(
        viewer,
        REPLAY_BROWSER_WINDOW_ID,
        ChatComponent::from_legacy_str(&title),
        REPLAY_BROWSER_ROWS,
        items,
    ) {
        Some(OpenBrowserState {
            page: current_page,
            staff_all,
            has_prev,
            has_next,
            slot_replays,
        })
    } else {
        None
    }
}

fn build_replay_item(
    lang: ServerLanguage,
    entry: &ReplayIndexEntry,
    show_lock_info: bool,
) -> ItemStack {
    let icon_id = match entry.kind {
        ReplayMatchKind::Duels => ITEM_DIAMOND_SWORD,
        ReplayMatchKind::BedWars => ITEM_BED,
        ReplayMatchKind::SkyWars => ITEM_EYE_OF_ENDER,
    };
    let kind_str = i18n::kind_label(lang, entry.kind);
    let dur = i18n::format_duration(entry.duration_ticks);
    let lock_title_badge = if show_lock_info && entry.locked {
        lang.tr(" §c§l[已锁定]", " §c§l[LOCKED]")
    } else {
        ""
    };
    let name = format!("§b§l{}{lock_title_badge}", entry.replay_id);

    let names: Vec<&str> = entry
        .participants
        .iter()
        .take(6)
        .map(|p| p.username.as_str())
        .collect();
    let mut players_str = names.join(", ");
    if entry.participants.len() > 6 {
        players_str.push_str(&format!(" +{}", entry.participants.len() - 6));
    }

    let mut lore = if lang.is_en() {
        vec![
            format!("§7Mode: §e{kind_str} §8| §f{}", entry.mode),
            format!("§7Map: §a{}", entry.map_name),
            format!("§7Duration: §f{dur}"),
            format!("§7Date: §f{}", entry.recorded_at_iso),
            format!("§7Players: §f{players_str}"),
        ]
    } else {
        vec![
            format!("§7模式：§e{kind_str} §8| §f{}", entry.mode),
            format!("§7地图：§a{}", entry.map_name),
            format!("§7时长：§f{dur}"),
            format!("§7日期：§f{}", entry.recorded_at_iso),
            format!("§7玩家：§f{players_str}"),
        ]
    };

    if !entry.winner_summary.is_empty() {
        lore.push(if lang.is_en() {
            format!("§7Winner: §e{}", entry.winner_summary)
        } else {
            format!("§7胜者：§e{}", entry.winner_summary)
        });
    }

    if show_lock_info && entry.locked {
        lore.push(
            lang.tr("§c§l[已锁定保护 · 不会自动清理]", "§c§l[LOCKED · Protected]")
                .to_string(),
        );
        if let Some(ref reason) = entry.lock_reason {
            if !reason.is_empty() {
                lore.push(if lang.is_en() {
                    format!("§7Reason: §f{reason}")
                } else {
                    format!("§7原因：§f{reason}")
                });
            }
        }
    }

    lore.push(String::new());
    lore.push(
        lang.tr("§e点击立即观看回放！", "§eClick to watch replay!")
            .to_string(),
    );

    let mut stack = ItemStack::new(icon_id, 1, 0)
        .with_display(name, lore)
        .with_hide_flags(hide_flags::ALL);
    if show_lock_info && entry.locked {
        stack = stack.with_enchants(&[(34, 1)]);
    }
    stack
}
