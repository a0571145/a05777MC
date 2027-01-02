//! Soft-spectator tools for `a05777mc-skywars`:
//! - Slot `36`: Teleporter Compass (`345`, opens `window_id = 93`)
//! - Slot `43`: Play Again Paper (`339`, immediately leaves & joins another match of same mode)
//! - Slot `44`: Leave Red Bed (`355`, returns cleanly to `LobbyKind::SkyWars`)
//! - Isolated `[观战]` / `[SPECTATOR]` spectator chat.

use crate::i18n;
use crate::kits::{HOTBAR_START, ITEM_BED, ITEM_COMPASS, ITEM_PAPER, ITEM_SKULL};
use crate::runtime::SkywarsRuntime;
use a05777mc_plugin::{InventoryClickEvent, PlayerChatEvent, ServerHandle, ServiceRegistry};
use a05777mc_types::{hide_flags, ChatComponent, GameMode, ItemStack};
use uuid::Uuid;

/// Chest GUI window ID for the SkyWars Spectator Teleporter (`27` slots / 3 rows).
pub const SKYWARS_SPECTATOR_TP_WINDOW_ID: u8 = 93;
/// Number of chest rows in the Spectator Teleporter GUI.
pub const SKYWARS_SPECTATOR_TP_ROWS: u8 = 3;

/// Player window slot for the Spectator Teleporter Compass (hotbar slot 0 -> `36`).
pub const SPECTATOR_TOOL_COMPASS_SLOT: usize = HOTBAR_START;
/// Player window slot for the Play Again Paper (hotbar slot 7 -> `43`).
pub const SPECTATOR_TOOL_PLAY_AGAIN_SLOT: usize = HOTBAR_START + 7;
/// Player window slot for the Leave Spectating Red Bed (hotbar slot 8 -> `44`).
pub const SPECTATOR_TOOL_LEAVE_BED_SLOT: usize = HOTBAR_START + 8;

/// Equips soft-spectator hotbar tools in `GameMode::Adventure` with flight and invisibility so
/// vanilla `1.8.9–26.4.1` clients keep the spectator hotbar visible and clickable.
pub fn equip_spectator_tools(server: &dyn ServerHandle, uuid: Uuid) {
    let lang = server.language();
    let _ = server.set_gamemode(uuid, GameMode::Adventure);
    server.clear_inventory(uuid);
    server.set_player_flight(uuid, true, true);
    server.set_invisible(uuid, true);

    let compass = ItemStack::new(ITEM_COMPASS, 1, 0)
        .with_display(
            lang.tr("§a§l观战传送器 §7(右键)", "§a§lSpectator Teleporter §7(Right Click)"),
            [lang
                .tr("§7打开存活玩家列表并快速传送", "§7Open alive players list to teleport")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);

    let paper = ItemStack::new(ITEM_PAPER, 1, 0)
        .with_display(
            lang.tr("§b§l再来一局 §7(右键)", "§b§lPlay Again §7(Right Click)"),
            [lang
                .tr("§7立即加入下一局同模式空岛战争", "§7Immediately join another match of this mode")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);

    let bed = ItemStack::new(ITEM_BED, 1, 0)
        .with_display(
            lang.tr("§c§l返回大厅 §7(右键)", "§c§lReturn to Lobby §7(Right Click)"),
            [lang
                .tr("§7退出观战并返回空岛大厅", "§7Leave spectating and return to SkyWars Lobby")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);

    server.set_player_slot(uuid, SPECTATOR_TOOL_COMPASS_SLOT, Some(compass));
    server.set_player_slot(uuid, SPECTATOR_TOOL_PLAY_AGAIN_SLOT, Some(paper));
    server.set_player_slot(uuid, SPECTATOR_TOOL_LEAVE_BED_SLOT, Some(bed));
    server.set_held_slot(uuid, 0);
}

impl SkywarsRuntime {
    /// Opens the Spectator Teleporter GUI (`window_id = 93`) listing all alive players in the
    /// match `uuid` is spectating.
    pub fn open_spectator_teleporter(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let lang = server.language();
        let snapshot = {
            let st = self.state.lock();
            let mid = st.spectator_match.get(&uuid).copied().or_else(|| {
                st.player_match.get(&uuid).copied().filter(|&m_id| {
                    st.matches
                        .get(&m_id)
                        .is_some_and(|m| m.participant(uuid).is_some_and(|p| !p.alive))
                })
            });
            let Some(mid) = mid else {
                return false;
            };
            let Some(m) = st.matches.get(&mid) else {
                return false;
            };
            let alive: Vec<(Uuid, String, u32)> = m
                .participants
                .iter()
                .filter(|p| p.alive)
                .map(|p| (p.uuid, p.username.clone(), p.kills))
                .collect();
            (mid, m.world_name.clone(), alive)
        };

        let (mid, world_name, alive) = snapshot;
        if alive.is_empty() {
            let _ = server.send_message(
                uuid,
                i18n::msg(
                    lang,
                    "§7当前没有存活的参赛玩家。",
                    "§7No alive players to teleport to.",
                ),
            );
            return false;
        }

        let mut items = Vec::with_capacity(alive.len().min(27));
        let mut target_uuids = Vec::with_capacity(alive.len().min(27));
        for (idx, (pid, pname, kills)) in alive.into_iter().take(27).enumerate() {
            let hp = server
                .get_player(pid)
                .filter(|s| s.world == world_name)
                .map_or(20.0, |s| s.health);
            let item = ItemStack::new(ITEM_SKULL, 1, 3)
                .with_display(
                    format!("§a§l{pname}"),
                    [
                        if lang.is_en() {
                            format!("§7Health: §c{hp:.1} §7/ §c20.0 ❤")
                        } else {
                            format!("§7生命值：§c{hp:.1} §7/ §c20.0 ❤")
                        },
                        if lang.is_en() {
                            format!("§7Kills: §e{kills}")
                        } else {
                            format!("§7本局击杀：§e{kills}")
                        },
                        String::new(),
                        lang.tr("§e点击传送至该玩家", "§eClick to teleport")
                            .to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL);
            items.push((idx, item));
            target_uuids.push(pid);
        }

        let title = ChatComponent::from_legacy_str(lang.tr(
            "§8空岛观战 · 选择传送目标",
            "§8SkyWars • Spectator Teleporter",
        ));
        if server.open_chest_gui(
            uuid,
            SKYWARS_SPECTATOR_TP_WINDOW_ID,
            title,
            SKYWARS_SPECTATOR_TP_ROWS,
            items,
        ) {
            self.open_spectator_tps
                .write()
                .insert(uuid, (mid, target_uuids));
            true
        } else {
            false
        }
    }

    /// Handles clicks inside the Spectator Teleporter GUI (`window_id == 93`).
    pub fn on_spectator_tp_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != SKYWARS_SPECTATOR_TP_WINDOW_ID {
            return;
        }
        ev.cancelled = true;

        if Self::is_auth_locked(services, ev.uuid) {
            self.open_spectator_tps.write().remove(&ev.uuid);
            server.close_window(ev.uuid, SKYWARS_SPECTATOR_TP_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(server.language()));
            return;
        }

        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) || ev.slot < 0 {
            return;
        }
        let slot = ev.slot as usize;

        let entry = self.open_spectator_tps.write().remove(&ev.uuid);
        let Some((mid, targets)) = entry else {
            return;
        };
        server.close_window(ev.uuid, SKYWARS_SPECTATOR_TP_WINDOW_ID);

        let Some(&target_uuid) = targets.get(slot) else {
            return;
        };

        let target_world = {
            let st = self.state.lock();
            let Some(m) = st.matches.get(&mid) else {
                return;
            };
            let is_viewer_spec = m.spectators.contains(&ev.uuid)
                || m.participant(ev.uuid).is_some_and(|p| !p.alive);
            if !is_viewer_spec || !m.participant(target_uuid).is_some_and(|p| p.alive) {
                return;
            }
            m.world_name.clone()
        };

        let Some(target_snap) = server
            .get_player(target_uuid)
            .filter(|p| p.world == target_world)
        else {
            return;
        };

        server.anticheat_movement_exempt_ticks(ev.uuid, 20);
        let _ = server.teleport_player(ev.uuid, target_snap.location);
        let lang = server.language();
        let _ = server.send_message(
            ev.uuid,
            i18n::msg(
                lang,
                format!("§a已传送至 §f{} §a附近。", target_snap.username),
                format!("§aTeleported to §f{}§a.", target_snap.username),
            ),
        );
    }

    /// Isolates spectator chat inside SkyWars matches so spectators only speak to other spectators
    /// in the same match.
    pub fn on_spectator_chat(&self, server: &dyn ServerHandle, ev: &mut PlayerChatEvent) {
        if ev.cancelled {
            return;
        }
        let recipients = {
            let st = self.state.lock();
            let mid = st.spectator_match.get(&ev.uuid).copied().or_else(|| {
                st.player_match.get(&ev.uuid).copied().filter(|&m_id| {
                    st.matches
                        .get(&m_id)
                        .is_some_and(|m| m.participant(ev.uuid).is_some_and(|p| !p.alive))
                })
            });
            let Some(mid) = mid else {
                return;
            };
            let Some(m) = st.matches.get(&mid) else {
                return;
            };
            (m.world_name.clone(), m.all_spectator_uuids())
        };

        ev.cancelled = true;
        let (world_name, spectators) = recipients;
        let lang = server.language();
        let clean_msg = ev.message.replace('§', "");
        let formatted = if lang.is_en() {
            ChatComponent::from_legacy_str(&format!(
                "§7[SPECTATOR] §f{}: §7{clean_msg}",
                ev.username
            ))
        } else {
            ChatComponent::from_legacy_str(&format!(
                "§7[观战] §f{}：§7{clean_msg}",
                ev.username
            ))
        };

        for spec_uuid in spectators {
            if server.player_world(spec_uuid).as_deref() == Some(world_name.as_str()) {
                let _ = server.send_message(spec_uuid, formatted.clone());
            }
        }
    }
}
