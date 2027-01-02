//! Enhanced Duels Spectator tools: Compass Teleporter GUI (`window_id = 63`), Leave Bed hotbar
//! item, and isolated `[观战]` / `[SPECTATOR]` spectator chat.

use crate::i18n;
use crate::kit::{DuelTeam, HOTBAR_START, ITEM_BED, ITEM_COMPASS, ITEM_SKULL};
use crate::runtime::DuelsRuntime;
use a05777mc_plugin::{InventoryClickEvent, PlayerChatEvent, ServerHandle, ServiceRegistry};
use a05777mc_types::{hide_flags, ChatComponent, GameMode, ItemStack};
use uuid::Uuid;

/// Chest GUI window ID for the Duels Spectator Teleporter (`27` slots).
pub const DUELS_SPECTATOR_TP_WINDOW_ID: u8 = 63;
/// Number of chest rows in the Spectator Teleporter GUI (`3` rows = `27` slots).
pub const DUELS_SPECTATOR_TP_ROWS: u8 = 3;

/// Player window slot for the Spectator Teleporter Compass (hotbar slot 0 -> `36`).
pub const SPECTATOR_TOOL_COMPASS_SLOT: usize = HOTBAR_START;
/// Player window slot for the Leave Spectating Red Bed (hotbar slot 8 -> `44`).
pub const SPECTATOR_TOOL_LEAVE_BED_SLOT: usize = HOTBAR_START + 8;

/// Equips the spectator hotbar tools (Compass at `slot 36`, Red Bed at `slot 44`) in
/// `GameMode::Adventure` with flight and invisibility so vanilla 1.8.9–26.4.1+ clients keep the
/// spectator hotbar visible and usable.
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
                .tr("§7打开存活选手列表并快速传送", "§7Open alive fighters list to teleport")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);
    let bed = ItemStack::new(ITEM_BED, 1, 0)
        .with_display(
            lang.tr("§c§l退出观战 §7(右键)", "§c§lLeave Spectating §7(Right Click)"),
            [lang
                .tr("§7立即退出观战并返回大厅", "§7Leave spectating and return to lobby")
                .to_string()],
        )
        .with_hide_flags(hide_flags::ALL);

    server.set_player_slot(uuid, SPECTATOR_TOOL_COMPASS_SLOT, Some(compass));
    server.set_player_slot(uuid, SPECTATOR_TOOL_LEAVE_BED_SLOT, Some(bed));
    server.set_held_slot(uuid, 0);
}

impl DuelsRuntime {
    /// Opens the Spectator Teleporter GUI (`window_id = 63`) listing all alive fighters in the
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
            let alive: Vec<(Uuid, String, DuelTeam)> = m
                .participants
                .iter()
                .filter(|p| p.alive)
                .map(|p| (p.uuid, p.username.clone(), p.team))
                .collect();
            (mid, m.world_name.clone(), alive)
        };

        let (mid, world_name, alive) = snapshot;
        if alive.is_empty() {
            let _ = server.send_message(
                uuid,
                i18n::msg(lang, "§7当前没有存活的参赛选手。", "§7No alive fighters to teleport to."),
            );
            return false;
        }

        let mut items = Vec::with_capacity(alive.len().min(27));
        let mut target_uuids = Vec::with_capacity(alive.len().min(27));
        for (idx, (pid, pname, team)) in alive.into_iter().take(27).enumerate() {
            let hp = server
                .get_player(pid)
                .filter(|s| s.world == world_name)
                .map_or(20.0, |s| s.health);
            let (badge, team_label) = match (team, lang.is_en()) {
                (DuelTeam::A, true) => ("§a[Team A]", "§aTeam A"),
                (DuelTeam::B, true) => ("§c[Team B]", "§cTeam B"),
                (DuelTeam::A, false) => ("§a[A队]", "§aA队"),
                (DuelTeam::B, false) => ("§c[B队]", "§cB队"),
            };
            let item = ItemStack::new(ITEM_SKULL, 1, 3)
                .with_display(
                    format!("{badge} §f{pname}"),
                    [
                        if lang.is_en() {
                            format!("§7Health: §c{hp:.1} §7/ §c20.0 ❤")
                        } else {
                            format!("§7生命值：§c{hp:.1} §7/ §c20.0 ❤")
                        },
                        if lang.is_en() {
                            format!("§7Team: {team_label}")
                        } else {
                            format!("§7队伍：{team_label}")
                        },
                        String::new(),
                        lang.tr("§e点击传送至该选手", "§eClick to teleport")
                            .to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL);
            items.push((idx, item));
            target_uuids.push(pid);
        }

        let title = ChatComponent::from_legacy_str(lang.tr(
            "§8观战传送器 · 选择选手",
            "§8Spectator Teleporter",
        ));
        if server.open_chest_gui(
            uuid,
            DUELS_SPECTATOR_TP_WINDOW_ID,
            title,
            DUELS_SPECTATOR_TP_ROWS,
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

    /// Handles clicks inside the Spectator Teleporter Chest GUI (`window_id == 63`).
    pub fn on_spectator_tp_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != DUELS_SPECTATOR_TP_WINDOW_ID {
            return;
        }
        ev.cancelled = true;

        if Self::is_auth_locked(services, ev.uuid) {
            self.open_spectator_tps.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_SPECTATOR_TP_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(server.language()));
            return;
        }

        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) || ev.slot < 0 {
            return;
        }
        let slot = ev.slot as usize;

        let entry = {
            let mut guard = self.open_spectator_tps.write();
            guard.remove(&ev.uuid)
        };
        let Some((mid, targets)) = entry else {
            return;
        };
        server.close_window(ev.uuid, DUELS_SPECTATOR_TP_WINDOW_ID);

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

    /// Isolates spectator chat inside active duels so messages from spectators only reach other
    /// spectators in the same match, prefixed with `[观战]` / `[SPECTATOR]`.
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
