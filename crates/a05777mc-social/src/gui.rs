//! Interactive Friends Chest GUI (`window_id = 70`, 54 slots) and Party Chest GUI
//! (`window_id = 71`, 27 slots).

use crate::i18n;
use crate::models::{
    FriendsGuiAction, OpenFriendsGui, OpenPartyGui, PartyGuiAction, PlayerActivityStatus,
};
use crate::runtime::SocialRuntime;
use a05777mc_plugin::{InventoryClickEvent, ServerHandle, ServiceRegistry};
use a05777mc_types::{hide_flags, ChatComponent, ItemStack, ServerLanguage};
use std::collections::HashMap;
use std::time::Instant;
use uuid::Uuid;

/// Chest GUI window ID for the Friends menu.
pub const FRIENDS_GUI_WINDOW_ID: u8 = 70;
/// Number of chest rows in the Friends GUI (`54` slots).
pub const FRIENDS_GUI_ROWS: u8 = 6;
/// Number of friend entries shown per page in the Friends GUI (rows 0..4).
pub const FRIENDS_ENTRIES_PER_PAGE: usize = 36;
/// First slot of the pending incoming friend requests row (slots `36..45`).
pub const FRIENDS_REQUEST_ROW_START: usize = 36;
/// Control bar slots in the Friends GUI (row 5).
pub const FRIENDS_SLOT_PREV_PAGE: usize = 45;
pub const FRIENDS_SLOT_SUMMARY: usize = 48;
pub const FRIENDS_SLOT_OPEN_PARTY: usize = 49;
pub const FRIENDS_SLOT_CLOSE: usize = 50;
pub const FRIENDS_SLOT_NEXT_PAGE: usize = 53;

/// Chest GUI window ID for the Party menu.
pub const PARTY_GUI_WINDOW_ID: u8 = 71;
/// Number of chest rows in the Party GUI (`27` slots).
pub const PARTY_GUI_ROWS: u8 = 3;
/// Party GUI slot positions.
pub const PARTY_SLOT_BANNER: usize = 4;
pub const PARTY_MEMBER_ROW_START: usize = 9;
pub const PARTY_SLOT_OPEN_FRIENDS: usize = 18;
pub const PARTY_SLOT_WARP: usize = 20;
pub const PARTY_SLOT_DUEL: usize = 22;
pub const PARTY_SLOT_CHAT_TOGGLE: usize = 24;
pub const PARTY_SLOT_LEAVE_AS_LEADER: usize = 25;
pub const PARTY_SLOT_DISBAND_OR_LEAVE: usize = 26;

// 1.8.9 Minecraft Item IDs
const ITEM_STAINED_GLASS_PANE: i16 = 160;
const ITEM_BARRIER: i16 = 166;
const ITEM_ARROW: i16 = 262;
const ITEM_DIAMOND_SWORD: i16 = 276;
const ITEM_PAPER: i16 = 339;
const ITEM_BOOK: i16 = 340;
const ITEM_DYE: i16 = 351;
const ITEM_ENDER_PEARL: i16 = 368;
const ITEM_EMERALD: i16 = 388;
const ITEM_SKULL: i16 = 397;
const ITEM_NETHER_STAR: i16 = 399;

const GLASS_GRAY_META: i16 = 7;
const DYE_GRAY_META: i16 = 8;
const DYE_ORANGE_META: i16 = 14;
const SKULL_PLAYER_META: i16 = 3;

fn glass_pane() -> ItemStack {
    ItemStack::new(ITEM_STAINED_GLASS_PANE, 1, GLASS_GRAY_META)
        .with_display("§8 ", std::iter::empty::<String>())
        .with_hide_flags(hide_flags::ALL)
}

impl SocialRuntime {
    /// Opens the interactive 54-slot Friends Chest GUI (`window_id = 70`) at `page` (0-indexed).
    pub fn open_friends_gui_page(
        &self,
        server: &dyn ServerHandle,
        services: Option<&ServiceRegistry>,
        uuid: Uuid,
        requested_page: usize,
    ) -> bool {
        let lang = server.language();
        if services.is_some_and(|svc| Self::is_auth_locked(svc, uuid)) {
            let _ = server.send_message(uuid, i18n::err_auth_locked(lang));
            return false;
        }

        let now = Instant::now();
        self.prune_expired_requests_at(now);

        let friend_uuids = self.storage.friends_of(uuid);
        let mut online_entries: Vec<(Uuid, String, PlayerActivityStatus)> = Vec::new();
        let mut offline_entries: Vec<(Uuid, String)> = Vec::new();

        for fid in friend_uuids {
            if let Some(snap) = server.get_player(fid) {
                let status = self.player_activity_status(server, services, fid);
                online_entries.push((fid, snap.username, status));
            } else {
                let name = self
                    .storage
                    .username_of(fid)
                    .unwrap_or_else(|| fid.to_string());
                offline_entries.push((fid, name));
            }
        }
        online_entries.sort_by_key(|a| a.1.to_ascii_lowercase());
        offline_entries.sort_by_key(|a| a.1.to_ascii_lowercase());

        let online_count = online_entries.len();
        let total_count = online_count + offline_entries.len();

        let mut combined: Vec<(Uuid, String, bool, PlayerActivityStatus)> =
            Vec::with_capacity(total_count);
        for (fid, name, status) in online_entries {
            combined.push((fid, name, true, status));
        }
        for (fid, name) in offline_entries {
            combined.push((fid, name, false, PlayerActivityStatus::Offline));
        }

        let total_pages = total_count.max(1).div_ceil(FRIENDS_ENTRIES_PER_PAGE);
        let page = requested_page.min(total_pages.saturating_sub(1));
        let start = page * FRIENDS_ENTRIES_PER_PAGE;
        let end = (start + FRIENDS_ENTRIES_PER_PAGE).min(total_count);

        let pending_incoming = self.incoming_friend_requests(uuid, now);

        let mut items: Vec<(usize, ItemStack)> = Vec::new();
        let mut slot_actions: HashMap<usize, FriendsGuiAction> = HashMap::new();

        // Rows 0..4 (slots 0..36): Online friends first, then offline friends
        for (offset, (fid, name, is_online, status)) in combined[start..end].iter().enumerate() {
            let badge = i18n::format_activity_badge(lang, status);
            let item = if *is_online {
                let (title, lore) = if lang.is_en() {
                    (
                        format!("§a● {name}"),
                        vec![
                            format!("§7Status: {badge}"),
                            String::new(),
                            "§eLeft-Click: Invite to Party".to_string(),
                            "§7Right-Click: Send Message Hint".to_string(),
                        ],
                    )
                } else {
                    (
                        format!("§a● {name}"),
                        vec![
                            format!("§7当前状态：{badge}"),
                            String::new(),
                            "§e左键点击：邀请加入队伍".to_string(),
                            "§7右键点击：查看私聊指令".to_string(),
                        ],
                    )
                };
                ItemStack::new(ITEM_SKULL, 1, SKULL_PLAYER_META)
                    .with_display(title, lore)
                    .with_hide_flags(hide_flags::ALL)
            } else {
                let (title, lore) = if lang.is_en() {
                    (
                        format!("§7○ {name}"),
                        vec![
                            format!("§7Status: {badge}"),
                            String::new(),
                            format!("§8Remove with /f remove {name}"),
                        ],
                    )
                } else {
                    (
                        format!("§7○ {name}"),
                        vec![
                            format!("§7当前状态：{badge}"),
                            String::new(),
                            format!("§8使用 /f remove {name} 可删除"),
                        ],
                    )
                };
                ItemStack::new(ITEM_DYE, 1, DYE_GRAY_META)
                    .with_display(title, lore)
                    .with_hide_flags(hide_flags::ALL)
            };
            items.push((offset, item));
            slot_actions.insert(
                offset,
                FriendsGuiAction::FriendEntry {
                    uuid: *fid,
                    username: name.clone(),
                    online: *is_online,
                },
            );
        }

        // Row 4 (slots 36..45): Pending incoming friend requests (up to 9), filler panes elsewhere
        for slot in FRIENDS_REQUEST_ROW_START..(FRIENDS_REQUEST_ROW_START + 9) {
            let idx = slot - FRIENDS_REQUEST_ROW_START;
            if let Some(req) = pending_incoming.get(idx) {
                let (title, lore) = if lang.is_en() {
                    (
                        format!("§e✉ Friend Request: {}", req.from_name),
                        vec![
                            "§aLeft-Click: Accept".to_string(),
                            "§cRight-Click: Decline".to_string(),
                        ],
                    )
                } else {
                    (
                        format!("§e✉ 好友申请：{}", req.from_name),
                        vec![
                            "§a左键点击：接受申请".to_string(),
                            "§c右键点击：拒绝申请".to_string(),
                        ],
                    )
                };
                items.push((
                    slot,
                    ItemStack::new(ITEM_PAPER, 1, 0)
                        .with_display(title, lore)
                        .with_hide_flags(hide_flags::ALL),
                ));
                slot_actions.insert(
                    slot,
                    FriendsGuiAction::PendingRequest {
                        from: req.from,
                        from_name: req.from_name.clone(),
                    },
                );
            } else {
                items.push((slot, glass_pane()));
            }
        }

        // Row 5 (slots 45..54): Navigation & Actions
        if page > 0 {
            items.push((
                FRIENDS_SLOT_PREV_PAGE,
                ItemStack::new(ITEM_ARROW, 1, 0)
                    .with_display(
                        lang.tr("§e上一页", "§ePrevious Page"),
                        [format!("§7{}/{}", page, total_pages)],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(FRIENDS_SLOT_PREV_PAGE, FriendsGuiAction::PrevPage);
        }

        let max_friends = self.config.read().max_friends;
        let summary_lore = if lang.is_en() {
            vec![
                format!("§7Online: §a{online_count} §8/ §f{total_count} §8(Max {max_friends})"),
                format!("§7Pending Requests: §e{}", pending_incoming.len()),
                format!("§7Page: §f{}/{}", page + 1, total_pages),
                String::new(),
                "§7Add friends with §e/f add <player>".to_string(),
            ]
        } else {
            vec![
                format!("§7在线好友：§a{online_count} §8/ §f{total_count} §8(上限 {max_friends})"),
                format!("§7待处理申请：§e{}", pending_incoming.len()),
                format!("§7当前页码：§f{}/{}", page + 1, total_pages),
                String::new(),
                "§7使用 §e/f add <玩家> §7添加好友".to_string(),
            ]
        };
        items.push((
            FRIENDS_SLOT_SUMMARY,
            ItemStack::new(ITEM_BOOK, 1, 0)
                .with_display(lang.tr("§a§l好友概览", "§a§lFriends Overview"), summary_lore)
                .with_hide_flags(hide_flags::ALL),
        ));

        items.push((
            FRIENDS_SLOT_OPEN_PARTY,
            ItemStack::new(ITEM_NETHER_STAR, 1, 0)
                .with_display(
                    lang.tr("§b§l队伍管理", "§b§lParty Menu"),
                    [lang.tr("§e点击打开队伍界面", "§eClick to open the Party GUI")],
                )
                .with_hide_flags(hide_flags::ALL),
        ));
        slot_actions.insert(FRIENDS_SLOT_OPEN_PARTY, FriendsGuiAction::OpenPartyGui);

        items.push((
            FRIENDS_SLOT_CLOSE,
            ItemStack::new(ITEM_BARRIER, 1, 0)
                .with_display(
                    lang.tr("§c关闭菜单", "§cClose"),
                    [lang.tr("§7点击关闭好友界面", "§7Click to close")],
                )
                .with_hide_flags(hide_flags::ALL),
        ));
        slot_actions.insert(FRIENDS_SLOT_CLOSE, FriendsGuiAction::Close);

        if page + 1 < total_pages {
            items.push((
                FRIENDS_SLOT_NEXT_PAGE,
                ItemStack::new(ITEM_ARROW, 1, 0)
                    .with_display(
                        lang.tr("§e下一页", "§eNext Page"),
                        [format!("§7{}/{}", page + 2, total_pages)],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(FRIENDS_SLOT_NEXT_PAGE, FriendsGuiAction::NextPage);
        }

        let title = ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§8Friends ({online_count}/{total_count})")
        } else {
            format!("§8好友列表 ({online_count}/{total_count})")
        });

        if server.open_chest_gui(uuid, FRIENDS_GUI_WINDOW_ID, title, FRIENDS_GUI_ROWS, items) {
            self.open_party_guis.write().remove(&uuid);
            self.open_friends_guis
                .write()
                .insert(uuid, OpenFriendsGui { page, slot_actions });
            true
        } else {
            false
        }
    }

    /// Opens the interactive 27-slot Party Chest GUI (`window_id = 71`).
    pub fn open_party_gui_window(
        &self,
        server: &dyn ServerHandle,
        services: Option<&ServiceRegistry>,
        uuid: Uuid,
    ) -> bool {
        let lang = server.language();
        if services.is_some_and(|svc| Self::is_auth_locked(svc, uuid)) {
            let _ = server.send_message(uuid, i18n::err_auth_locked(lang));
            return false;
        }

        let party = self.party_snapshot_with_offline(uuid);
        let max_party_size = self.config.read().max_party_size;
        let default_mode = self.config.read().default_party_duel_mode.clone();
        let chat_toggled = self.party_chat_toggled.read().contains(&uuid);

        let mut items: Vec<(usize, ItemStack)> = Vec::new();
        let mut slot_actions: HashMap<usize, PartyGuiAction> = HashMap::new();

        // Decorative border on Row 0 (except slot 4)
        for slot in [0, 1, 2, 3, 5, 6, 7, 8] {
            items.push((slot, glass_pane()));
        }

        if let Some((snap, offline_set)) = party {
            let is_viewer_leader = snap.leader == uuid;
            let leader_name = self.resolve_display_name(server, snap.leader);
            let leader_status = self.player_activity_status(server, services, snap.leader);
            let leader_badge = i18n::format_activity_badge(lang, &leader_status);

            let chat_state = if chat_toggled {
                lang.tr("§a已开启", "§aON")
            } else {
                lang.tr("§7已关闭", "§7OFF")
            };
            let banner_lore = if lang.is_en() {
                vec![
                    format!("§7Leader: §6★ {leader_name}"),
                    format!("§7Members: §f{} §8/ §f{max_party_size}", snap.members.len()),
                    format!("§7Leader Status: {leader_badge}"),
                    format!("§7Party Chat Mode: {chat_state}"),
                ]
            } else {
                vec![
                    format!("§7队长：§6★ {leader_name}"),
                    format!("§7成员人数：§f{} §8/ §f{max_party_size}", snap.members.len()),
                    format!("§7队长位置：{leader_badge}"),
                    format!("§7队伍聊天模式：{chat_state}"),
                ]
            };
            items.push((
                PARTY_SLOT_BANNER,
                ItemStack::new(ITEM_NETHER_STAR, 1, 0)
                    .with_display(
                        lang.tr("§b§l当前队伍信息", "§b§lParty Info"),
                        banner_lore,
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));

            // Row 1 (slots 9..18): Leader first, then remaining members
            let mut ordered: Vec<Uuid> = Vec::with_capacity(snap.members.len());
            ordered.push(snap.leader);
            for &m in &snap.members {
                if m != snap.leader {
                    ordered.push(m);
                }
            }

            for (idx, member_id) in ordered.into_iter().take(9).enumerate() {
                let slot = PARTY_MEMBER_ROW_START + idx;
                let member_name = self.resolve_display_name(server, member_id);
                let is_leader = member_id == snap.leader;
                let is_online =
                    server.get_player(member_id).is_some() && !offline_set.contains(&member_id);
                let status = if is_online {
                    self.player_activity_status(server, services, member_id)
                } else {
                    PlayerActivityStatus::Offline
                };
                let badge = i18n::format_activity_badge(lang, &status);

                let display_title = if is_leader {
                    format!("§6★ {member_name}")
                } else if is_online {
                    format!("§a● {member_name}")
                } else {
                    format!("§7○ {member_name}")
                };

                let mut lore = vec![format!(
                    "{}{}",
                    lang.tr("§7状态：", "§7Status: "),
                    badge
                )];
                if is_leader {
                    lore.push(lang.tr("§6身份：队长", "§6Role: Leader").to_string());
                } else {
                    lore.push(lang.tr("§7身份：队员", "§7Role: Member").to_string());
                    if is_viewer_leader {
                        lore.push(String::new());
                        lore.push(
                            lang.tr("§e左键点击：转让队长", "§eLeft-Click: Promote to Leader")
                                .to_string(),
                        );
                        lore.push(
                            lang.tr("§c右键点击：移出队伍", "§cRight-Click: Kick from Party")
                                .to_string(),
                        );
                    }
                }

                let icon = if is_online {
                    ItemStack::new(ITEM_SKULL, 1, SKULL_PLAYER_META)
                } else {
                    ItemStack::new(ITEM_DYE, 1, DYE_GRAY_META)
                };
                items.push((
                    slot,
                    icon.with_display(display_title, lore)
                        .with_hide_flags(hide_flags::ALL),
                ));
                slot_actions.insert(
                    slot,
                    PartyGuiAction::MemberEntry {
                        uuid: member_id,
                        username: member_name,
                        is_leader,
                    },
                );
            }

            // Row 2: Action buttons
            items.push((
                PARTY_SLOT_OPEN_FRIENDS,
                ItemStack::new(ITEM_EMERALD, 1, 0)
                    .with_display(
                        lang.tr("§a§l好友列表 / 邀请好友", "§a§lFriends / Invite"),
                        [lang.tr(
                            "§e点击打开好友界面快捷邀请",
                            "§eClick to open Friends GUI and invite",
                        )],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(PARTY_SLOT_OPEN_FRIENDS, PartyGuiAction::OpenFriendsGui);

            items.push((
                PARTY_SLOT_WARP,
                ItemStack::new(ITEM_ENDER_PEARL, 1, 0)
                    .with_display(
                        lang.tr("§b§l召集全队 (Warp)", "§b§lWarp Party"),
                        warp_button_lore(lang, is_viewer_leader),
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(PARTY_SLOT_WARP, PartyGuiAction::WarpParty);

            items.push((
                PARTY_SLOT_DUEL,
                ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
                    .with_display(
                        lang.tr("§6§l队内决斗 (Party Duel)", "§6§lParty Duel"),
                        duel_button_lore(lang, is_viewer_leader, &default_mode),
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(PARTY_SLOT_DUEL, PartyGuiAction::PartyDuel);

            items.push((
                PARTY_SLOT_CHAT_TOGGLE,
                ItemStack::new(ITEM_BOOK, 1, 0)
                    .with_display(
                        lang.tr("§e§l队伍聊天模式", "§e§lParty Chat Mode"),
                        vec![
                            format!("{}{}", lang.tr("§7当前状态：", "§7Current: "), chat_state),
                            String::new(),
                            lang.tr("§e点击切换普通聊天路由至队聊", "§eClick to toggle party chat mode")
                                .to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(PARTY_SLOT_CHAT_TOGGLE, PartyGuiAction::TogglePartyChat);

            if is_viewer_leader {
                items.push((
                    PARTY_SLOT_LEAVE_AS_LEADER,
                    ItemStack::new(ITEM_DYE, 1, DYE_ORANGE_META)
                        .with_display(
                            lang.tr("§e§l离开队伍", "§e§lLeave Party"),
                            [lang.tr(
                                "§7离开队伍并自动转让队长",
                                "§7Leave and auto-promote next member",
                            )],
                        )
                        .with_hide_flags(hide_flags::ALL),
                ));
                slot_actions.insert(PARTY_SLOT_LEAVE_AS_LEADER, PartyGuiAction::LeaveParty);

                items.push((
                    PARTY_SLOT_DISBAND_OR_LEAVE,
                    ItemStack::new(ITEM_BARRIER, 1, 0)
                        .with_display(
                            lang.tr("§c§l解散队伍", "§c§lDisband Party"),
                            [lang.tr("§c点击解散当前队伍", "§cClick to disband the party")],
                        )
                        .with_hide_flags(hide_flags::ALL),
                ));
                slot_actions.insert(PARTY_SLOT_DISBAND_OR_LEAVE, PartyGuiAction::DisbandParty);
            } else {
                items.push((
                    PARTY_SLOT_DISBAND_OR_LEAVE,
                    ItemStack::new(ITEM_BARRIER, 1, 0)
                        .with_display(
                            lang.tr("§c§l离开队伍", "§c§lLeave Party"),
                            [lang.tr("§c点击退出当前队伍", "§cClick to leave this party")],
                        )
                        .with_hide_flags(hide_flags::ALL),
                ));
                slot_actions.insert(PARTY_SLOT_DISBAND_OR_LEAVE, PartyGuiAction::LeaveParty);
            }
        } else {
            // Player is not currently in a party
            items.push((
                PARTY_SLOT_BANNER,
                ItemStack::new(ITEM_NETHER_STAR, 1, 0)
                    .with_display(
                        lang.tr("§b§l创建新队伍", "§b§lCreate Party"),
                        vec![
                            lang.tr("§7你当前尚未加入任何队伍。", "§7You are not currently in a party.")
                                .to_string(),
                            String::new(),
                            lang.tr(
                                "§e点击创建队伍，或使用 /p invite <玩家>",
                                "§eClick to create a party, or run /p invite <player>",
                            )
                            .to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(PARTY_SLOT_BANNER, PartyGuiAction::CreateParty);

            items.push((
                PARTY_SLOT_OPEN_FRIENDS,
                ItemStack::new(ITEM_EMERALD, 1, 0)
                    .with_display(
                        lang.tr("§a§l打开好友列表", "§a§lOpen Friends Menu"),
                        [lang.tr(
                            "§e从好友列表中快速邀请组队",
                            "§eInvite online friends to a party",
                        )],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(PARTY_SLOT_OPEN_FRIENDS, PartyGuiAction::OpenFriendsGui);

            items.push((
                PARTY_SLOT_DISBAND_OR_LEAVE,
                ItemStack::new(ITEM_BARRIER, 1, 0)
                    .with_display(
                        lang.tr("§c关闭菜单", "§cClose"),
                        [lang.tr("§7点击关闭队伍界面", "§7Click to close")],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
            slot_actions.insert(PARTY_SLOT_DISBAND_OR_LEAVE, PartyGuiAction::Close);
        }

        let title = ChatComponent::from_legacy_str(lang.tr("§8队伍管理", "§8Party Menu"));
        if server.open_chest_gui(uuid, PARTY_GUI_WINDOW_ID, title, PARTY_GUI_ROWS, items) {
            self.open_friends_guis.write().remove(&uuid);
            self.open_party_guis
                .write()
                .insert(uuid, OpenPartyGui { slot_actions });
            true
        } else {
            false
        }
    }

    /// Handles clicks inside `FRIENDS_GUI_WINDOW_ID (70)` and `PARTY_GUI_WINDOW_ID (71)`.
    pub fn on_inventory_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.window_id != FRIENDS_GUI_WINDOW_ID && ev.window_id != PARTY_GUI_WINDOW_ID {
            return;
        }
        // ALWAYS cancel all clicks inside social GUIs so items can never be taken or moved.
        ev.cancelled = true;

        let lang = server.language();
        if Self::is_auth_locked(services, ev.uuid) {
            self.open_friends_guis.write().remove(&ev.uuid);
            self.open_party_guis.write().remove(&ev.uuid);
            server.close_window(ev.uuid, ev.window_id);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(lang));
            return;
        }

        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) || ev.slot < 0 {
            return;
        }
        let slot = ev.slot as usize;

        if ev.window_id == FRIENDS_GUI_WINDOW_ID {
            let entry = {
                let guard = self.open_friends_guis.read();
                guard
                    .get(&ev.uuid)
                    .and_then(|gui| gui.slot_actions.get(&slot).cloned().map(|act| (gui.page, act)))
            };
            let Some((page, action)) = entry else {
                return;
            };
            self.handle_friends_gui_action(server, services, ev.uuid, page, ev.button, action);
        } else {
            let action = {
                let guard = self.open_party_guis.read();
                guard
                    .get(&ev.uuid)
                    .and_then(|gui| gui.slot_actions.get(&slot).cloned())
            };
            let Some(action) = action else {
                return;
            };
            self.handle_party_gui_action(server, services, ev.uuid, ev.button, action);
        }
    }

    fn handle_friends_gui_action(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        viewer: Uuid,
        page: usize,
        button: i8,
        action: FriendsGuiAction,
    ) {
        let lang = server.language();
        match action {
            FriendsGuiAction::FriendEntry {
                uuid: target_uuid,
                username,
                online,
            } => {
                if !online {
                    let _ = server.send_message(
                        viewer,
                        i18n::friends_msg(
                            lang,
                            format!("§7好友 §f{username} §7当前不在线。"),
                            format!("§7Friend §f{username} §7is currently offline."),
                        ),
                    );
                    return;
                }
                if button == 0 {
                    // Left-click: quick-invite online friend to party
                    self.open_friends_guis.write().remove(&viewer);
                    server.close_window(viewer, FRIENDS_GUI_WINDOW_ID);
                    let target_name = server
                        .get_player(target_uuid)
                        .map(|p| p.username)
                        .unwrap_or(username);
                    self.party_invite(server, viewer, &target_name);
                } else {
                    // Right-click: show quick /msg hint
                    self.open_friends_guis.write().remove(&viewer);
                    server.close_window(viewer, FRIENDS_GUI_WINDOW_ID);
                    let _ = server.send_message(
                        viewer,
                        i18n::friends_msg(
                            lang,
                            format!("§7输入 §e/msg {username} <消息> §7即可私聊该好友。"),
                            format!("§7Use §e/msg {username} <message> §7to message this friend."),
                        ),
                    );
                }
            }
            FriendsGuiAction::PendingRequest { from_name, .. } => {
                if button == 0 {
                    self.friend_accept(server, viewer, Some(&from_name));
                } else {
                    self.friend_decline(server, viewer, Some(&from_name));
                }
                self.open_friends_gui_page(server, Some(services), viewer, page);
            }
            FriendsGuiAction::PrevPage => {
                self.open_friends_gui_page(server, Some(services), viewer, page.saturating_sub(1));
            }
            FriendsGuiAction::NextPage => {
                self.open_friends_gui_page(server, Some(services), viewer, page.saturating_add(1));
            }
            FriendsGuiAction::OpenPartyGui => {
                self.open_party_gui_window(server, Some(services), viewer);
            }
            FriendsGuiAction::Close => {
                self.open_friends_guis.write().remove(&viewer);
                server.close_window(viewer, FRIENDS_GUI_WINDOW_ID);
            }
        }
    }

    fn handle_party_gui_action(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        viewer: Uuid,
        button: i8,
        action: PartyGuiAction,
    ) {
        match action {
            PartyGuiAction::CreateParty => {
                self.create_solo_party(server, viewer);
                self.open_party_gui_window(server, Some(services), viewer);
            }
            PartyGuiAction::MemberEntry {
                uuid: target,
                username,
                is_leader,
            } => {
                if is_leader || target == viewer {
                    return;
                }
                // Only leader can promote/kick via click
                if self.party_leader_of(viewer) != Some(viewer) {
                    return;
                }
                if button == 0 {
                    self.party_promote(server, viewer, &username);
                } else {
                    self.party_kick(server, viewer, &username);
                }
                self.open_party_gui_window(server, Some(services), viewer);
            }
            PartyGuiAction::OpenFriendsGui => {
                self.open_friends_gui_page(server, Some(services), viewer, 0);
            }
            PartyGuiAction::WarpParty => {
                self.open_party_guis.write().remove(&viewer);
                server.close_window(viewer, PARTY_GUI_WINDOW_ID);
                self.party_warp(server, services, viewer);
            }
            PartyGuiAction::PartyDuel => {
                self.open_party_guis.write().remove(&viewer);
                server.close_window(viewer, PARTY_GUI_WINDOW_ID);
                let default_mode = self.config.read().default_party_duel_mode.clone();
                self.party_duel(server, services, viewer, Some(&default_mode));
            }
            PartyGuiAction::TogglePartyChat => {
                self.toggle_party_chat(server, viewer);
                self.open_party_gui_window(server, Some(services), viewer);
            }
            PartyGuiAction::LeaveParty => {
                self.open_party_guis.write().remove(&viewer);
                server.close_window(viewer, PARTY_GUI_WINDOW_ID);
                self.party_leave(server, viewer);
            }
            PartyGuiAction::DisbandParty => {
                self.open_party_guis.write().remove(&viewer);
                server.close_window(viewer, PARTY_GUI_WINDOW_ID);
                self.party_disband(server, viewer);
            }
            PartyGuiAction::Close => {
                self.open_party_guis.write().remove(&viewer);
                server.close_window(viewer, PARTY_GUI_WINDOW_ID);
            }
        }
    }

    /// Removes open social GUI tracking when a window closes.
    pub fn on_inventory_close(&self, uuid: Uuid, window_id: u8) {
        if window_id == FRIENDS_GUI_WINDOW_ID {
            self.open_friends_guis.write().remove(&uuid);
        } else if window_id == PARTY_GUI_WINDOW_ID {
            self.open_party_guis.write().remove(&uuid);
        }
    }
}

fn warp_button_lore(lang: ServerLanguage, is_leader: bool) -> Vec<String> {
    if lang.is_en() {
        if is_leader {
            vec![
                "§7Pulls idle lobby party members".to_string(),
                "§7to your current lobby world.".to_string(),
                String::new(),
                "§eClick to warp party!".to_string(),
            ]
        } else {
            vec![
                "§7Pulls idle lobby party members".to_string(),
                "§7to the leader's lobby world.".to_string(),
                String::new(),
                "§cOnly the party leader can warp.".to_string(),
            ]
        }
    } else if is_leader {
        vec![
            "§7将大厅中空闲的队员传送至".to_string(),
            "§7队长当前所在的大厅世界。".to_string(),
            String::new(),
            "§e点击立即召集全队！".to_string(),
        ]
    } else {
        vec![
            "§7将大厅中空闲的队员传送至".to_string(),
            "§7队长当前所在的大厅世界。".to_string(),
            String::new(),
            "§c仅队长可执行召集操作。".to_string(),
        ]
    }
}

fn duel_button_lore(lang: ServerLanguage, is_leader: bool, default_mode: &str) -> Vec<String> {
    if lang.is_en() {
        if is_leader {
            vec![
                "§7Splits available party members into".to_string(),
                format!("§7two teams for a private §e{default_mode} §7duel."),
                String::new(),
                "§eClick to start Party Duel!".to_string(),
            ]
        } else {
            vec![
                "§7Splits available party members into".to_string(),
                format!("§7two teams for a private §e{default_mode} §7duel."),
                String::new(),
                "§cOnly the party leader can start.".to_string(),
            ]
        }
    } else if is_leader {
        vec![
            "§7将当前空闲的在线队员分为两队，".to_string(),
            format!("§7开启一场私人 §e{default_mode} §7模式队内决斗。"),
            String::new(),
            "§e点击立即开始队内决斗！".to_string(),
        ]
    } else {
        vec![
            "§7将当前空闲的在线队员分为两队，".to_string(),
            format!("§7开启一场私人 §e{default_mode} §7模式队内决斗。"),
            String::new(),
            "§c仅队长可发起队内决斗。".to_string(),
        ]
    }
}
