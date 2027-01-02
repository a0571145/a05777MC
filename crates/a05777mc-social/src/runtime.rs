//! Core runtime state and business logic for `a05777mc-social` (friends, DMs, parties,
//! lobby auto-follow, BedWars `PartyHook`, Duels party duel integration).

use crate::config::SocialConfig;
use crate::i18n;
use crate::models::{
    FriendRequest, OpenFriendsGui, OpenPartyGui, Party, PartyInvite, PlayerActivityStatus,
};
use crate::storage::{AddFriendError, SocialStorage};
use a05777mc_bedwars_api::{BedwarsApi, PartyHook};
use a05777mc_plugin::{
    AuthApi, DuelsApi, LobbyApi, ModerationApi, PartySnapshot, PlayerChatEvent, PlayerJoinEvent,
    PlayerQuitEvent, PlayerWorldChangeEvent, ReplayApi, ServerHandle, ServiceRegistry, SkywarsApi,
    SocialApi,
};
use a05777mc_types::{ChatComponent, ServerLanguage};
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Default)]
struct PartyState {
    parties: HashMap<u64, Party>,
    player_party: HashMap<Uuid, u64>,
    invites: Vec<PartyInvite>,
}

/// Guard ensuring a player UUID is always removed from `warping_players` even on early return.
struct WarpGuard<'a> {
    set: &'a Mutex<HashSet<Uuid>>,
    uuid: Uuid,
}

impl Drop for WarpGuard<'_> {
    fn drop(&mut self) {
        self.set.lock().remove(&self.uuid);
    }
}

/// Adapter implementing BedWars' [`PartyHook`] backed by [`SocialRuntime`].
pub struct SocialPartyHook {
    runtime: Arc<SocialRuntime>,
}

impl SocialPartyHook {
    /// Creates a new [`SocialPartyHook`] wrapping `runtime`.
    pub fn new(runtime: Arc<SocialRuntime>) -> Self {
        Self { runtime }
    }
}

impl PartyHook for SocialPartyHook {
    fn party_members(&self, leader_or_member: Uuid) -> Option<Vec<Uuid>> {
        self.runtime.bedwars_party_members(leader_or_member)
    }

    fn party_leader(&self, member: Uuid) -> Option<Uuid> {
        self.runtime.party_leader_of(member)
    }
}

/// Shared runtime backing `a05777mc-social`, [`SocialApi`], and [`SocialPartyHook`].
pub struct SocialRuntime {
    pub config: RwLock<SocialConfig>,
    pub config_path: RwLock<Option<PathBuf>>,
    pub storage: Arc<SocialStorage>,
    services: RwLock<Option<Weak<ServiceRegistry>>>,
    server: RwLock<Option<Arc<dyn ServerHandle>>>,
    bedwars_hook_installed: AtomicBool,
    next_party_id: AtomicU64,
    friend_requests: RwLock<Vec<FriendRequest>>,
    last_dm_partner: RwLock<HashMap<Uuid, Uuid>>,
    party_state: RwLock<PartyState>,
    pub(crate) party_chat_toggled: RwLock<HashSet<Uuid>>,
    warping_players: Mutex<HashSet<Uuid>>,
    pub(crate) open_friends_guis: RwLock<HashMap<Uuid, OpenFriendsGui>>,
    pub(crate) open_party_guis: RwLock<HashMap<Uuid, OpenPartyGui>>,
}

impl SocialRuntime {
    /// Creates a new [`SocialRuntime`] with the given configuration and storage backend.
    pub fn new(
        config: SocialConfig,
        config_path: Option<PathBuf>,
        storage: Arc<SocialStorage>,
    ) -> Self {
        Self {
            config: RwLock::new(config.sanitized()),
            config_path: RwLock::new(config_path),
            storage,
            services: RwLock::new(None),
            server: RwLock::new(None),
            bedwars_hook_installed: AtomicBool::new(false),
            next_party_id: AtomicU64::new(1),
            friend_requests: RwLock::new(Vec::new()),
            last_dm_partner: RwLock::new(HashMap::new()),
            party_state: RwLock::new(PartyState::default()),
            party_chat_toggled: RwLock::new(HashSet::new()),
            warping_players: Mutex::new(HashSet::new()),
            open_friends_guis: RwLock::new(HashMap::new()),
            open_party_guis: RwLock::new(HashMap::new()),
        }
    }

    /// Attaches live `server` and weak `services` references on plugin enable.
    pub fn attach_context(&self, server: Arc<dyn ServerHandle>, services: &Arc<ServiceRegistry>) {
        *self.server.write() = Some(server);
        *self.services.write() = Some(Arc::downgrade(services));
        self.bedwars_hook_installed.store(false, Ordering::Release);
    }

    /// Returns the active server language (`ServerLanguage::Zh` if no server is attached yet).
    pub fn language(&self) -> ServerLanguage {
        self.server
            .read()
            .as_ref()
            .map_or(ServerLanguage::Zh, |s| s.language())
    }

    /// Detaches live context references and clears transient open GUIs on plugin disable.
    pub fn detach_context(&self) {
        *self.server.write() = None;
        *self.services.write() = None;
        self.open_friends_guis.write().clear();
        self.open_party_guis.write().clear();
        self.bedwars_hook_installed.store(false, Ordering::Release);
    }

    /// Installs [`SocialPartyHook`] into [`BedwarsApi`] if available and not yet installed.
    pub fn try_install_bedwars_party_hook(
        self: &Arc<Self>,
        services: &ServiceRegistry,
    ) -> bool {
        if self.bedwars_hook_installed.load(Ordering::Acquire) {
            return true;
        }
        let Some(bw) = services.get::<Arc<dyn BedwarsApi>>() else {
            return false;
        };
        if self
            .bedwars_hook_installed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            bw.set_party_hook(Arc::new(SocialPartyHook::new(Arc::clone(self))));
            tracing::info!("Registered SocialPartyHook with BedwarsApi");
        }
        true
    }

    /// Returns `true` if [`AuthApi`] reports `uuid` is currently pre-login locked.
    pub fn is_auth_locked(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|auth| auth.is_locked(uuid))
    }

    /// Checks [`ModerationApi::active_mute`] for `uuid`. If muted, notifies `uuid` with remaining
    /// duration and returns `true` (blocked).
    pub fn check_and_notify_mute(
        services: &ServiceRegistry,
        server: &dyn ServerHandle,
        uuid: Uuid,
    ) -> bool {
        let Some(mod_api) = services.get::<Arc<dyn ModerationApi>>() else {
            return false;
        };
        let Some(mute) = mod_api.active_mute(uuid) else {
            return false;
        };
        let now_unix = chrono::Utc::now().timestamp();
        let _ = server.send_message(uuid, i18n::err_muted(server.language(), &mute, now_unix));
        true
    }

    /// Returns `true` if `uuid` is currently Auth-locked, in a BedWars match, in a Duels
    /// match/queue, in a SkyWars match, or watching a Replay.
    pub fn is_player_busy(services: &ServiceRegistry, uuid: Uuid) -> bool {
        if Self::is_auth_locked(services, uuid) {
            return true;
        }
        if services
            .get::<Arc<dyn BedwarsApi>>()
            .is_some_and(|bw| bw.player_arena(uuid).is_some())
        {
            return true;
        }
        if services
            .get::<Arc<dyn DuelsApi>>()
            .is_some_and(|duels| duels.is_in_duel_or_queue(uuid))
        {
            return true;
        }
        if services
            .get::<Arc<dyn SkywarsApi>>()
            .is_some_and(|sw| sw.is_in_skywars(uuid))
        {
            return true;
        }
        if services
            .get::<Arc<dyn ReplayApi>>()
            .is_some_and(|replay| replay.is_watching_replay(uuid))
        {
            return true;
        }
        false
    }

    /// Computes a live [`PlayerActivityStatus`] badge for `uuid`.
    pub fn player_activity_status(
        &self,
        server: &dyn ServerHandle,
        services: Option<&ServiceRegistry>,
        uuid: Uuid,
    ) -> PlayerActivityStatus {
        let Some(snap) = server.get_player(uuid) else {
            return PlayerActivityStatus::Offline;
        };
        if let Some(svc) = services {
            if let Some(bw) = svc.get::<Arc<dyn BedwarsApi>>() {
                if let Some(arena_id) = bw.player_arena(uuid) {
                    return PlayerActivityStatus::InBedwars(arena_id);
                }
            }
            if let Some(duels) = svc.get::<Arc<dyn DuelsApi>>() {
                if duels.is_in_duel_or_queue(uuid) {
                    return PlayerActivityStatus::InDuels;
                }
            }
            if let Some(sw) = svc.get::<Arc<dyn SkywarsApi>>() {
                if sw.is_in_skywars(uuid) {
                    return PlayerActivityStatus::InSkyWars;
                }
            }
            if let Some(replay) = svc.get::<Arc<dyn ReplayApi>>() {
                if replay.is_watching_replay(uuid) {
                    return PlayerActivityStatus::WatchingReplay;
                }
            }
            if let Some(lobby) = svc.get::<Arc<dyn LobbyApi>>() {
                if let Some(kind) = lobby.lobby_kind_of(&snap.world) {
                    return PlayerActivityStatus::Lobby(kind);
                }
            }
        }
        PlayerActivityStatus::OtherWorld(snap.world)
    }

    /// Resolves a player's display username from live online state or persisted storage.
    pub fn resolve_display_name(&self, server: &dyn ServerHandle, uuid: Uuid) -> String {
        if let Some(snap) = server.get_player(uuid) {
            return snap.username;
        }
        self.storage
            .username_of(uuid)
            .unwrap_or_else(|| uuid.to_string())
    }

    // =========================================================================
    // Friends System
    // =========================================================================

    /// Prunes expired friend requests at `now`, returning expired requests for optional notices.
    pub fn prune_expired_requests_at(&self, now: Instant) -> Vec<FriendRequest> {
        let mut guard = self.friend_requests.write();
        let mut expired = Vec::new();
        guard.retain(|req| {
            if now >= req.expires_at {
                expired.push(req.clone());
                false
            } else {
                true
            }
        });
        expired
    }

    /// Returns all currently valid incoming friend requests for `target`, newest first.
    pub fn incoming_friend_requests(&self, target: Uuid, now: Instant) -> Vec<FriendRequest> {
        let mut list: Vec<FriendRequest> = self
            .friend_requests
            .read()
            .iter()
            .filter(|r| r.to == target && now < r.expires_at)
            .cloned()
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        list
    }

    /// Sends a friend request from `sender` to online player `target_name` (or auto-accepts if
    /// `target_name` already sent a pending request to `sender`).
    pub fn friend_add(&self, server: &dyn ServerHandle, sender: Uuid, target_name: &str) {
        self.friend_add_at(server, sender, target_name, Instant::now());
    }

    /// Deterministic clock variant of [`Self::friend_add`] for testing.
    pub fn friend_add_at(
        &self,
        server: &dyn ServerHandle,
        sender: Uuid,
        target_name: &str,
        now: Instant,
    ) {
        let lang = server.language();
        let sender_name = self.resolve_display_name(server, sender);

        let Some(target) = server.get_player_by_name(target_name) else {
            let _ = server.send_message(
                sender,
                i18n::friends_msg(
                    lang,
                    format!("§c玩家 §f{target_name} §c当前不在线。"),
                    format!("§cPlayer §f{target_name} §cis not online."),
                ),
            );
            return;
        };

        if target.uuid == sender {
            let _ = server.send_message(
                sender,
                i18n::friends_msg(
                    lang,
                    "§c你不能添加自己为好友。",
                    "§cYou cannot add yourself as a friend.",
                ),
            );
            return;
        }

        if self.storage.are_friends(sender, target.uuid) {
            let _ = server.send_message(
                sender,
                i18n::friends_msg(
                    lang,
                    format!("§e你与 §f{} §e已经是好友了。", target.username),
                    format!("§eYou are already friends with §f{}§e.", target.username),
                ),
            );
            return;
        }

        let (max_friends, expiry_secs) = {
            let cfg = self.config.read();
            (cfg.max_friends, cfg.friend_request_expiry_secs)
        };

        if self.storage.friend_count(sender) >= max_friends {
            let _ = server.send_message(
                sender,
                i18n::friends_msg(
                    lang,
                    format!("§c你的好友数量已达上限（{max_friends}）。"),
                    format!("§cYour friends list is full ({max_friends} max)."),
                ),
            );
            return;
        }

        self.prune_expired_requests_at(now);

        // If target already has a pending request to sender, accept it seamlessly!
        let has_reverse = self
            .friend_requests
            .read()
            .iter()
            .any(|r| r.from == target.uuid && r.to == sender);
        if has_reverse {
            self.friend_accept_at(server, sender, Some(&target.username), now);
            return;
        }

        {
            let mut reqs = self.friend_requests.write();
            if reqs.iter().any(|r| r.from == sender && r.to == target.uuid) {
                let _ = server.send_message(
                    sender,
                    i18n::friends_msg(
                        lang,
                        format!("§e你已向 §f{} §e发送过好友申请，请等待对方处理。", target.username),
                        format!("§eYou already have a pending friend request to §f{}§e.", target.username),
                    ),
                );
                return;
            }
            reqs.push(FriendRequest {
                from: sender,
                from_name: sender_name.clone(),
                to: target.uuid,
                to_name: target.username.clone(),
                created_at: now,
                expires_at: now + Duration::from_secs(expiry_secs),
            });
        }

        let _ = server.send_message(
            sender,
            i18n::friends_msg(
                lang,
                format!(
                    "§a已向 §f{} §a发送好友申请（{expiry_secs}秒内有效）。",
                    target.username
                ),
                format!(
                    "§aSent a friend request to §f{} §a(expires in {expiry_secs}s).",
                    target.username
                ),
            ),
        );
        let _ = server.send_message(
            target.uuid,
            i18n::friend_request_received(lang, &sender_name, expiry_secs),
        );
    }

    /// Accepts a pending friend request for `receiver` (latest if `from_name` is `None`).
    pub fn friend_accept(
        &self,
        server: &dyn ServerHandle,
        receiver: Uuid,
        from_name: Option<&str>,
    ) {
        self.friend_accept_at(server, receiver, from_name, Instant::now());
    }

    /// Deterministic clock variant of [`Self::friend_accept`] for testing.
    pub fn friend_accept_at(
        &self,
        server: &dyn ServerHandle,
        receiver: Uuid,
        from_name: Option<&str>,
        now: Instant,
    ) {
        let lang = server.language();
        self.prune_expired_requests_at(now);

        let matched = {
            let mut reqs = self.friend_requests.write();
            let pos = match from_name {
                Some(name) => reqs.iter().rposition(|r| {
                    r.to == receiver
                        && (r.from_name.eq_ignore_ascii_case(name)
                            || server
                                .get_player(r.from)
                                .is_some_and(|p| p.username.eq_ignore_ascii_case(name)))
                }),
                None => reqs
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.to == receiver)
                    .max_by_key(|(_, r)| r.created_at)
                    .map(|(idx, _)| idx),
            };
            pos.map(|idx| {
                let req = reqs.remove(idx);
                // Also clear any reverse duplicate request between the pair
                reqs.retain(|r| {
                    !((r.from == req.from && r.to == req.to)
                        || (r.from == req.to && r.to == req.from))
                });
                req
            })
        };

        let Some(req) = matched else {
            let msg = match from_name {
                Some(name) => i18n::friends_msg(
                    lang,
                    format!("§c未找到来自 §f{name} §c的有效好友申请。"),
                    format!("§cNo pending friend request from §f{name}§c."),
                ),
                None => i18n::friends_msg(
                    lang,
                    "§c你当前没有待处理的好友申请。",
                    "§cYou have no pending friend requests.",
                ),
            };
            let _ = server.send_message(receiver, msg);
            return;
        };

        let max_friends = self.config.read().max_friends;
        let receiver_name = self.resolve_display_name(server, receiver);
        let requester_name = server
            .get_player(req.from)
            .map(|p| p.username)
            .unwrap_or(req.from_name);

        match self.storage.add_friendship(
            receiver,
            &receiver_name,
            req.from,
            &requester_name,
            max_friends,
        ) {
            Ok(()) => {
                let _ = server.send_message(
                    receiver,
                    i18n::friends_msg(
                        lang,
                        format!("§a你与 §f{requester_name} §a已成为好友！"),
                        format!("§aYou are now friends with §f{requester_name}§a!"),
                    ),
                );
                if server.get_player(req.from).is_some() {
                    let _ = server.send_message(
                        req.from,
                        i18n::friends_msg(
                            lang,
                            format!("§a§f{receiver_name} §a接受了你的好友申请！"),
                            format!("§a§f{receiver_name} §aaccepted your friend request!"),
                        ),
                    );
                }
            }
            Err(AddFriendError::AlreadyFriends) => {
                let _ = server.send_message(
                    receiver,
                    i18n::friends_msg(
                        lang,
                        format!("§e你与 §f{requester_name} §e已经是好友了。"),
                        format!("§eYou are already friends with §f{requester_name}§e."),
                    ),
                );
            }
            Err(AddFriendError::SenderLimitReached) => {
                let _ = server.send_message(
                    receiver,
                    i18n::friends_msg(
                        lang,
                        format!("§c你的好友数量已达上限（{max_friends}）。"),
                        format!("§cYour friends list is full ({max_friends} max)."),
                    ),
                );
            }
            Err(AddFriendError::TargetLimitReached) => {
                let _ = server.send_message(
                    receiver,
                    i18n::friends_msg(
                        lang,
                        format!("§c对方好友数量已达上限（{max_friends}），无法添加。"),
                        format!("§c{requester_name}'s friends list is full ({max_friends} max)."),
                    ),
                );
            }
            Err(AddFriendError::SelfFriend) => {}
        }
    }

    /// Declines a pending friend request for `receiver` (latest if `from_name` is `None`).
    pub fn friend_decline(
        &self,
        server: &dyn ServerHandle,
        receiver: Uuid,
        from_name: Option<&str>,
    ) {
        self.friend_decline_at(server, receiver, from_name, Instant::now());
    }

    /// Deterministic clock variant of [`Self::friend_decline`] for testing.
    pub fn friend_decline_at(
        &self,
        server: &dyn ServerHandle,
        receiver: Uuid,
        from_name: Option<&str>,
        now: Instant,
    ) {
        let lang = server.language();
        self.prune_expired_requests_at(now);

        let matched = {
            let mut reqs = self.friend_requests.write();
            let pos = match from_name {
                Some(name) => reqs.iter().rposition(|r| {
                    r.to == receiver
                        && (r.from_name.eq_ignore_ascii_case(name)
                            || server
                                .get_player(r.from)
                                .is_some_and(|p| p.username.eq_ignore_ascii_case(name)))
                }),
                None => reqs
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.to == receiver)
                    .max_by_key(|(_, r)| r.created_at)
                    .map(|(idx, _)| idx),
            };
            pos.map(|idx| reqs.remove(idx))
        };

        let Some(req) = matched else {
            let msg = match from_name {
                Some(name) => i18n::friends_msg(
                    lang,
                    format!("§c未找到来自 §f{name} §c的有效好友申请。"),
                    format!("§cNo pending friend request from §f{name}§c."),
                ),
                None => i18n::friends_msg(
                    lang,
                    "§c你当前没有待处理的好友申请。",
                    "§cYou have no pending friend requests.",
                ),
            };
            let _ = server.send_message(receiver, msg);
            return;
        };

        let receiver_name = self.resolve_display_name(server, receiver);
        let requester_name = server
            .get_player(req.from)
            .map(|p| p.username)
            .unwrap_or(req.from_name);

        let _ = server.send_message(
            receiver,
            i18n::friends_msg(
                lang,
                format!("§e你已拒绝 §f{requester_name} §e的好友申请。"),
                format!("§eDeclined §f{requester_name}§e's friend request."),
            ),
        );
        if server.get_player(req.from).is_some() {
            let _ = server.send_message(
                req.from,
                i18n::friends_msg(
                    lang,
                    format!("§c{receiver_name} 拒绝了你的好友申请。"),
                    format!("§c{receiver_name} declined your friend request."),
                ),
            );
        }
    }

    /// Removes a mutual friendship cleanly (works for both online and offline friends).
    pub fn friend_remove(&self, server: &dyn ServerHandle, sender: Uuid, target_name: &str) {
        let lang = server.language();

        let target_info: Option<(Uuid, String)> = server
            .get_player_by_name(target_name)
            .map(|p| (p.uuid, p.username))
            .or_else(|| self.storage.find_friend_by_name(sender, target_name));

        let Some((target_uuid, display_name)) = target_info else {
            let _ = server.send_message(
                sender,
                i18n::friends_msg(
                    lang,
                    format!("§c你的好友列表中没有 §f{target_name}§c。"),
                    format!("§c§f{target_name} §cis not on your friends list."),
                ),
            );
            return;
        };

        if !self.storage.remove_friendship(sender, target_uuid) {
            let _ = server.send_message(
                sender,
                i18n::friends_msg(
                    lang,
                    format!("§c你的好友列表中没有 §f{display_name}§c。"),
                    format!("§c§f{display_name} §cis not on your friends list."),
                ),
            );
            return;
        }

        let sender_name = self.resolve_display_name(server, sender);
        let _ = server.send_message(
            sender,
            i18n::friends_msg(
                lang,
                format!("§e已将 §f{display_name} §e从好友列表中移除。"),
                format!("§eRemoved §f{display_name} §efrom your friends list."),
            ),
        );
        if server.get_player(target_uuid).is_some() {
            let _ = server.send_message(
                target_uuid,
                i18n::friends_msg(
                    lang,
                    format!("§7{sender_name} 已与你解除好友关系。"),
                    format!("§7{sender_name} removed you from their friends list."),
                ),
            );
        }
    }

    /// Sends a paginated friends list to `viewer` (1-indexed `page`).
    pub fn friend_list(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        viewer: Uuid,
        page_1_indexed: usize,
    ) {
        let lang = server.language();
        let friend_uuids = self.storage.friends_of(viewer);

        let mut online: Vec<(String, PlayerActivityStatus)> = Vec::new();
        let mut offline: Vec<String> = Vec::new();

        for fid in friend_uuids {
            if let Some(snap) = server.get_player(fid) {
                let status = self.player_activity_status(server, Some(services), fid);
                online.push((snap.username, status));
            } else {
                offline.push(
                    self.storage
                        .username_of(fid)
                        .unwrap_or_else(|| fid.to_string()),
                );
            }
        }
        online.sort_by_key(|a| a.0.to_ascii_lowercase());
        offline.sort_by_key(|a| a.to_ascii_lowercase());

        let online_count = online.len();
        let total = online_count + offline.len();
        let page_size = self.config.read().friends_list_page_size.max(1);
        let total_pages = total.max(1).div_ceil(page_size);
        let page = page_1_indexed.clamp(1, total_pages);
        let start = (page - 1) * page_size;

        let mut entries: Vec<String> = Vec::with_capacity(total);
        for (name, status) in online {
            let badge = i18n::format_activity_badge(lang, &status);
            entries.push(format!("§a● §f{name} §8- {badge}"));
        }
        for name in offline {
            entries.push(format!(
                "§7○ {} §8({})",
                name,
                lang.tr("离线", "Offline")
            ));
        }

        let header = if lang.is_en() {
            format!("§a§l=== Friends (Page {page}/{total_pages}) §7[Online: §a{online_count}§7/{total}] §a§l===")
        } else {
            format!("§a§l=== 好友列表 (第 {page}/{total_pages} 页) §7[在线：§a{online_count}§7/{total}] §a§l===")
        };

        let mut lines = vec![header];
        if entries.is_empty() {
            lines.push(
                lang.tr(
                    "§7你还没有好友，使用 §e/f add <玩家> §7添加好友！",
                    "§7You have no friends yet. Use §e/f add <player> §7to add one!",
                )
                .to_string(),
            );
        } else {
            for line in entries.into_iter().skip(start).take(page_size) {
                lines.push(line);
            }
        }

        let pending = self.incoming_friend_requests(viewer, Instant::now()).len();
        if pending > 0 {
            lines.push(if lang.is_en() {
                format!("§eYou have {pending} pending friend request(s). Run §f/f requests §eor §f/f gui§e.")
            } else {
                format!("§e你有 {pending} 条待处理的好友申请，输入 §f/f requests §e或 §f/f gui §e查看。")
            });
        }

        let _ = server.send_message(viewer, ChatComponent::from_legacy_str(&lines.join("\n")));
    }

    /// Prints pending incoming friend requests for `viewer`.
    pub fn friend_requests_list(&self, server: &dyn ServerHandle, viewer: Uuid) {
        let lang = server.language();
        let now = Instant::now();
        self.prune_expired_requests_at(now);
        let pending = self.incoming_friend_requests(viewer, now);

        if pending.is_empty() {
            let _ = server.send_message(
                viewer,
                i18n::friends_msg(
                    lang,
                    "§7你当前没有待处理的好友申请。",
                    "§7You have no pending friend requests.",
                ),
            );
            return;
        }

        let header = if lang.is_en() {
            format!("§a§l=== Pending Friend Requests ({}) ===", pending.len())
        } else {
            format!("§a§l=== 待处理的好友申请 ({}) ===", pending.len())
        };
        let mut lines = vec![header];
        for req in pending {
            let secs_left = req.expires_at.saturating_duration_since(now).as_secs();
            if lang.is_en() {
                lines.push(format!(
                    "§e• §f{} §7({secs_left}s left) §8- §a/f accept {} §8| §c/f decline {}",
                    req.from_name, req.from_name, req.from_name
                ));
            } else {
                lines.push(format!(
                    "§e• §f{} §7（剩余 {secs_left}秒）§8- §a/f accept {} §8| §c/f decline {}",
                    req.from_name, req.from_name, req.from_name
                ));
            }
        }
        let _ = server.send_message(viewer, ChatComponent::from_legacy_str(&lines.join("\n")));
    }

    // =========================================================================
    // Private Messaging (/msg & /r)
    // =========================================================================

    /// Sends a direct message from `sender` to `target_name`.
    pub fn send_private_message(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        sender: Uuid,
        target_name: &str,
        raw_message: &str,
    ) {
        let lang = server.language();

        if !self.config.read().private_message_enabled {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    "§c私聊功能当前已关闭。",
                    "§cPrivate messaging is currently disabled.",
                ),
            );
            return;
        }

        if Self::check_and_notify_mute(services, server, sender) {
            return;
        }

        let Some(target) = server.get_player_by_name(target_name) else {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    format!("§c玩家 §f{target_name} §c当前不在线。"),
                    format!("§cPlayer §f{target_name} §cis not online."),
                ),
            );
            return;
        };

        self.deliver_dm(server, sender, target.uuid, &target.username, raw_message);
    }

    /// Replies to the last direct-message partner of `sender`.
    pub fn reply_private_message(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        sender: Uuid,
        raw_message: &str,
    ) {
        let lang = server.language();

        if !self.config.read().private_message_enabled {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    "§c私聊功能当前已关闭。",
                    "§cPrivate messaging is currently disabled.",
                ),
            );
            return;
        }

        if Self::check_and_notify_mute(services, server, sender) {
            return;
        }

        let partner = self.last_dm_partner.read().get(&sender).copied();
        let Some(partner_uuid) = partner else {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    "§c你还没有最近私聊过的玩家。",
                    "§cYou have nobody to reply to.",
                ),
            );
            return;
        };

        let Some(target) = server.get_player(partner_uuid) else {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    "§c对方当前已离线，无法回复。",
                    "§cThat player is no longer online.",
                ),
            );
            return;
        };

        self.deliver_dm(server, sender, target.uuid, &target.username, raw_message);
    }

    fn deliver_dm(
        &self,
        server: &dyn ServerHandle,
        sender: Uuid,
        target_uuid: Uuid,
        target_name: &str,
        raw_message: &str,
    ) {
        let lang = server.language();
        if target_uuid == sender {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    "§c你不能给自己发送私聊消息。",
                    "§cYou cannot message yourself.",
                ),
            );
            return;
        }

        let content = raw_message.trim();
        if content.is_empty() {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    "§c私聊内容不能为空。",
                    "§cMessage cannot be empty.",
                ),
            );
            return;
        }

        let max_len = self.config.read().private_message_max_len;
        if content.chars().count() > max_len {
            let _ = server.send_message(
                sender,
                i18n::dm_err_msg(
                    lang,
                    format!("§c私聊消息过长（最多 {max_len} 个字符）。"),
                    format!("§cPrivate message is too long (max {max_len} characters)."),
                ),
            );
            return;
        }

        let sender_name = self.resolve_display_name(server, sender);
        {
            let mut partners = self.last_dm_partner.write();
            partners.insert(sender, target_uuid);
            partners.insert(target_uuid, sender);
        }

        let _ = server.send_message(
            sender,
            i18n::format_dm_outgoing(lang, target_name, content),
        );
        let _ = server.send_message(
            target_uuid,
            i18n::format_dm_incoming(lang, &sender_name, content),
        );
    }

    // =========================================================================
    // Party System
    // =========================================================================

    /// Returns a read-only [`PartySnapshot`] containing `uuid`, if any.
    pub fn party_snapshot_of(&self, uuid: Uuid) -> Option<PartySnapshot> {
        let state = self.party_state.read();
        let pid = state.player_party.get(&uuid)?;
        state.parties.get(pid).map(Party::to_snapshot)
    }

    /// Returns `(PartySnapshot, offline_member_uuids)` for GUI and status displays.
    pub fn party_snapshot_with_offline(&self, uuid: Uuid) -> Option<(PartySnapshot, HashSet<Uuid>)> {
        let state = self.party_state.read();
        let pid = state.player_party.get(&uuid)?;
        state.parties.get(pid).map(|party| {
            (
                party.to_snapshot(),
                party.offline_since.keys().copied().collect(),
            )
        })
    }

    /// Returns the leader UUID of `uuid`'s current party, if any.
    pub fn party_leader_of(&self, uuid: Uuid) -> Option<Uuid> {
        let state = self.party_state.read();
        let pid = state.player_party.get(&uuid)?;
        state.parties.get(pid).map(|p| p.leader)
    }

    /// Returns online party member UUIDs for BedWars [`PartyHook`].
    pub fn bedwars_party_members(&self, leader_or_member: Uuid) -> Option<Vec<Uuid>> {
        let (members, offline_keys): (Vec<Uuid>, HashSet<Uuid>) = {
            let state = self.party_state.read();
            let pid = state.player_party.get(&leader_or_member)?;
            let party = state.parties.get(pid)?;
            (
                party.members.clone(),
                party.offline_since.keys().copied().collect(),
            )
        };

        let server_opt = self.server.read().clone();
        let filter_by_server = server_opt
            .as_ref()
            .is_some_and(|s| s.get_player(leader_or_member).is_some());

        let online: Vec<Uuid> = members
            .into_iter()
            .filter(|m| {
                !offline_keys.contains(m)
                    && (!filter_by_server
                        || server_opt
                            .as_ref()
                            .is_some_and(|s| s.get_player(*m).is_some()))
            })
            .collect();

        (!online.is_empty()).then_some(online)
    }

    /// Returns pending party invite leader names for `target` (used for tab-completion).
    pub fn pending_party_invite_leaders(&self, target: Uuid) -> Vec<String> {
        let now = Instant::now();
        let state = self.party_state.read();
        state
            .invites
            .iter()
            .filter(|inv| inv.target == target && now < inv.expires_at)
            .map(|inv| inv.leader_name.clone())
            .collect()
    }

    /// Creates a solo party with `creator` as leader if not already in a party.
    pub fn create_solo_party(&self, server: &dyn ServerHandle, creator: Uuid) -> bool {
        let lang = server.language();
        let now = Instant::now();
        let created = {
            let mut state = self.party_state.write();
            if state.player_party.contains_key(&creator) {
                false
            } else {
                let id = self.next_party_id.fetch_add(1, Ordering::Relaxed);
                state.parties.insert(id, Party::new(id, creator, now));
                state.player_party.insert(creator, id);
                true
            }
        };
        if created {
            let _ = server.send_message(
                creator,
                i18n::party_msg(
                    lang,
                    "§a已创建新队伍！使用 §e/p invite <玩家> §a邀请队友。",
                    "§aCreated a new party! Use §e/p invite <player> §ato invite members.",
                ),
            );
        }
        created
    }

    /// Invites `target_name` to `sender`'s party (auto-creating a party if `sender` is not in one).
    pub fn party_invite(&self, server: &dyn ServerHandle, sender: Uuid, target_name: &str) {
        self.party_invite_at(server, sender, target_name, Instant::now());
    }

    /// Deterministic clock variant of [`Self::party_invite`] for testing.
    pub fn party_invite_at(
        &self,
        server: &dyn ServerHandle,
        sender: Uuid,
        target_name: &str,
        now: Instant,
    ) {
        let lang = server.language();
        let sender_name = self.resolve_display_name(server, sender);

        let Some(target) = server.get_player_by_name(target_name) else {
            let _ = server.send_message(
                sender,
                i18n::party_msg(
                    lang,
                    format!("§c玩家 §f{target_name} §c当前不在线。"),
                    format!("§cPlayer §f{target_name} §cis not online."),
                ),
            );
            return;
        };

        if target.uuid == sender {
            let _ = server.send_message(
                sender,
                i18n::party_msg(
                    lang,
                    "§c你不能邀请自己加入队伍。",
                    "§cYou cannot invite yourself to a party.",
                ),
            );
            return;
        }

        let (max_size, expiry_secs) = {
            let cfg = self.config.read();
            (cfg.max_party_size, cfg.party_invite_expiry_secs)
        };

        let result: Result<(Vec<Uuid>, bool), ChatComponent> = {
            let mut state = self.party_state.write();
            state.invites.retain(|inv| now < inv.expires_at);

            let (party_id, created_new) = if let Some(&pid) = state.player_party.get(&sender) {
                let Some(party) = state.parties.get(&pid) else {
                    return;
                };
                if party.leader != sender {
                    return {
                        drop(state);
                        let _ = server.send_message(
                            sender,
                            i18n::party_msg(
                                lang,
                                "§c只有队长可以邀请玩家加入队伍。",
                                "§cOnly the party leader can invite players.",
                            ),
                        );
                    };
                }
                if party.members.contains(&target.uuid) {
                    return {
                        drop(state);
                        let _ = server.send_message(
                            sender,
                            i18n::party_msg(
                                lang,
                                format!("§e玩家 §f{} §e已经在你的队伍中了。", target.username),
                                format!("§e{} is already in your party.", target.username),
                            ),
                        );
                    };
                }
                if party.members.len() >= max_size {
                    return {
                        drop(state);
                        let _ = server.send_message(
                            sender,
                            i18n::party_msg(
                                lang,
                                format!("§c队伍人数已满（上限 {max_size} 人）。"),
                                format!("§cYour party is full ({max_size} max)."),
                            ),
                        );
                    };
                }
                (pid, false)
            } else {
                // Check target isn't in another party before creating a new solo party
                if state.player_party.contains_key(&target.uuid) {
                    return {
                        drop(state);
                        let _ = server.send_message(
                            sender,
                            i18n::party_msg(
                                lang,
                                format!("§c玩家 §f{} §c已经在其他队伍中了。", target.username),
                                format!("§c{} is already in another party.", target.username),
                            ),
                        );
                    };
                }
                let id = self.next_party_id.fetch_add(1, Ordering::Relaxed);
                state.parties.insert(id, Party::new(id, sender, now));
                state.player_party.insert(sender, id);
                (id, true)
            };

            if state.player_party.contains_key(&target.uuid) {
                Err(i18n::party_msg(
                    lang,
                    format!("§c玩家 §f{} §c已经在其他队伍中了。", target.username),
                    format!("§c{} is already in another party.", target.username),
                ))
            } else if state
                .invites
                .iter()
                .any(|inv| inv.party_id == party_id && inv.target == target.uuid)
            {
                Err(i18n::party_msg(
                    lang,
                    format!("§e已向 §f{} §e发送过组队邀请，请等待对方处理。", target.username),
                    format!(
                        "§eYou already have a pending party invite to §f{}§e.",
                        target.username
                    ),
                ))
            } else {
                state.invites.push(PartyInvite {
                    party_id,
                    leader: sender,
                    leader_name: sender_name.clone(),
                    target: target.uuid,
                    target_name: target.username.clone(),
                    created_at: now,
                    expires_at: now + Duration::from_secs(expiry_secs),
                });
                let members = state
                    .parties
                    .get(&party_id)
                    .map(|p| p.members.clone())
                    .unwrap_or_else(|| vec![sender]);
                Ok((members, created_new))
            }
        };

        match result {
            Ok((members, _created_new)) => {
                let notice = i18n::party_msg(
                    lang,
                    format!(
                        "§a已向 §f{} §a发送组队邀请（{expiry_secs}秒内有效）。",
                        target.username
                    ),
                    format!(
                        "§aInvited §f{} §ato the party (expires in {expiry_secs}s).",
                        target.username
                    ),
                );
                for member in members {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
                let _ = server.send_message(
                    target.uuid,
                    i18n::party_invite_received(lang, &sender_name, expiry_secs),
                );
            }
            Err(err_msg) => {
                let _ = server.send_message(sender, err_msg);
            }
        }
    }

    /// Accepts a pending party invite for `player` (latest if `leader_name` is `None`).
    pub fn party_accept(
        &self,
        server: &dyn ServerHandle,
        player: Uuid,
        leader_name: Option<&str>,
    ) {
        self.party_accept_at(server, player, leader_name, Instant::now());
    }

    /// Deterministic clock variant of [`Self::party_accept`] for testing.
    pub fn party_accept_at(
        &self,
        server: &dyn ServerHandle,
        player: Uuid,
        leader_name: Option<&str>,
        now: Instant,
    ) {
        let lang = server.language();
        let player_name = self.resolve_display_name(server, player);
        let max_size = self.config.read().max_party_size;

        let outcome: Result<(Vec<Uuid>, String), ChatComponent> = {
            let mut state = self.party_state.write();
            state.invites.retain(|inv| now < inv.expires_at);

            if state.player_party.contains_key(&player) {
                Err(i18n::party_msg(
                    lang,
                    "§c你已经在队伍中了，请先输入 §e/p leave §c离开当前队伍。",
                    "§cYou are already in a party. Run §e/p leave §cfirst.",
                ))
            } else {
                let pos = match leader_name {
                    Some(name) => state.invites.iter().rposition(|inv| {
                        inv.target == player
                            && (inv.leader_name.eq_ignore_ascii_case(name)
                                || server
                                    .get_player(inv.leader)
                                    .is_some_and(|p| p.username.eq_ignore_ascii_case(name)))
                    }),
                    None => state
                        .invites
                        .iter()
                        .enumerate()
                        .filter(|(_, inv)| inv.target == player)
                        .max_by_key(|(_, inv)| inv.created_at)
                        .map(|(idx, _)| idx),
                };

                let Some(idx) = pos else {
                    return {
                        drop(state);
                        let msg = match leader_name {
                            Some(name) => i18n::party_msg(
                                lang,
                                format!("§c未找到来自 §f{name} §c的有效组队邀请。"),
                                format!("§cNo pending party invite from §f{name}§c."),
                            ),
                            None => i18n::party_msg(
                                lang,
                                "§c你当前没有待处理的组队邀请。",
                                "§cYou have no pending party invites.",
                            ),
                        };
                        let _ = server.send_message(player, msg);
                    };
                };

                let invite = state.invites.remove(idx);
                let Some(party) = state.parties.get_mut(&invite.party_id) else {
                    return {
                        drop(state);
                        let _ = server.send_message(
                            player,
                            i18n::party_msg(
                                lang,
                                "§c该队伍已解散。",
                                "§cThat party no longer exists.",
                            ),
                        );
                    };
                };

                if party.members.len() >= max_size {
                    return {
                        drop(state);
                        let _ = server.send_message(
                            player,
                            i18n::party_msg(
                                lang,
                                format!("§c该队伍人数已满（上限 {max_size} 人）。"),
                                format!("§cThat party is already full ({max_size} max)."),
                            ),
                        );
                    };
                }

                party.members.push(player);
                party.offline_since.remove(&player);
                let members = party.members.clone();
                let leader_display = server
                    .get_player(party.leader)
                    .map(|p| p.username)
                    .unwrap_or(invite.leader_name);
                let party_id = invite.party_id;
                state.player_party.insert(player, party_id);
                state
                    .invites
                    .retain(|inv| !(inv.target == player && inv.party_id == party_id));
                Ok((members, leader_display))
            }
        };

        match outcome {
            Ok((members, leader_display)) => {
                let notice = i18n::party_msg(
                    lang,
                    format!("§a§f{player_name} §a加入了 §f{leader_display} §a的队伍！"),
                    format!("§a§f{player_name} §ajoined §f{leader_display}§a's party!"),
                );
                for member in members {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
            }
            Err(err_msg) => {
                let _ = server.send_message(player, err_msg);
            }
        }
    }

    /// Declines a pending party invite for `player` (latest if `leader_name` is `None`).
    pub fn party_decline(
        &self,
        server: &dyn ServerHandle,
        player: Uuid,
        leader_name: Option<&str>,
    ) {
        self.party_decline_at(server, player, leader_name, Instant::now());
    }

    /// Deterministic clock variant of [`Self::party_decline`] for testing.
    pub fn party_decline_at(
        &self,
        server: &dyn ServerHandle,
        player: Uuid,
        leader_name: Option<&str>,
        now: Instant,
    ) {
        let lang = server.language();
        let matched = {
            let mut state = self.party_state.write();
            state.invites.retain(|inv| now < inv.expires_at);
            let pos = match leader_name {
                Some(name) => state.invites.iter().rposition(|inv| {
                    inv.target == player
                        && (inv.leader_name.eq_ignore_ascii_case(name)
                            || server
                                .get_player(inv.leader)
                                .is_some_and(|p| p.username.eq_ignore_ascii_case(name)))
                }),
                None => state
                    .invites
                    .iter()
                    .enumerate()
                    .filter(|(_, inv)| inv.target == player)
                    .max_by_key(|(_, inv)| inv.created_at)
                    .map(|(idx, _)| idx),
            };
            pos.map(|idx| state.invites.remove(idx))
        };

        let Some(inv) = matched else {
            let msg = match leader_name {
                Some(name) => i18n::party_msg(
                    lang,
                    format!("§c未找到来自 §f{name} §c的有效组队邀请。"),
                    format!("§cNo pending party invite from §f{name}§c."),
                ),
                None => i18n::party_msg(
                    lang,
                    "§c你当前没有待处理的组队邀请。",
                    "§cYou have no pending party invites.",
                ),
            };
            let _ = server.send_message(player, msg);
            return;
        };

        let player_name = self.resolve_display_name(server, player);
        let leader_display = server
            .get_player(inv.leader)
            .map(|p| p.username)
            .unwrap_or(inv.leader_name);

        let _ = server.send_message(
            player,
            i18n::party_msg(
                lang,
                format!("§e你已拒绝 §f{leader_display} §e的组队邀请。"),
                format!("§eDeclined §f{leader_display}§e's party invite."),
            ),
        );
        if server.get_player(inv.leader).is_some() {
            let _ = server.send_message(
                inv.leader,
                i18n::party_msg(
                    lang,
                    format!("§c{player_name} 拒绝了你的组队邀请。"),
                    format!("§c{player_name} declined your party invite."),
                ),
            );
        }
    }

    /// Removes `player` from their current party (auto-promoting next member or disbanding if empty).
    pub fn party_leave(&self, server: &dyn ServerHandle, player: Uuid) {
        let lang = server.language();
        let player_name = self.resolve_display_name(server, player);

        enum LeaveOutcome {
            NotInParty,
            DisbandedEmpty,
            LeftWithNewLeader {
                remaining: Vec<Uuid>,
                new_leader: Uuid,
            },
            LeftRegular {
                remaining: Vec<Uuid>,
            },
        }

        let outcome = {
            let mut state = self.party_state.write();
            let Some(pid) = state.player_party.remove(&player) else {
                drop(state);
                let _ = server.send_message(
                    player,
                    i18n::party_msg(
                        lang,
                        "§c你当前不在任何队伍中。",
                        "§cYou are not currently in a party.",
                    ),
                );
                return;
            };

            if let Some(party) = state.parties.get_mut(&pid) {
                let was_leader = party.leader == player;
                party.members.retain(|&m| m != player);
                party.offline_since.remove(&player);

                if party.members.is_empty() || party.all_members_offline() {
                    let leftover = party.members.clone();
                    state.parties.remove(&pid);
                    for m in leftover {
                        state.player_party.remove(&m);
                    }
                    state.invites.retain(|inv| inv.party_id != pid);
                    LeaveOutcome::DisbandedEmpty
                } else if was_leader {
                    let new_leader = party
                        .pick_next_leader()
                        .expect("non-empty party must yield a next leader");
                    party.leader = new_leader;
                    let remaining = party.members.clone();
                    LeaveOutcome::LeftWithNewLeader {
                        remaining,
                        new_leader,
                    }
                } else {
                    let remaining = party.members.clone();
                    LeaveOutcome::LeftRegular { remaining }
                }
            } else {
                LeaveOutcome::NotInParty
            }
        };

        self.party_chat_toggled.write().remove(&player);

        match outcome {
            LeaveOutcome::NotInParty => {}
            LeaveOutcome::DisbandedEmpty => {
                let _ = server.send_message(
                    player,
                    i18n::party_msg(
                        lang,
                        "§e你已离开队伍，队伍因无剩余在线成员已自动解散。",
                        "§eYou left the party and it was disbanded.",
                    ),
                );
            }
            LeaveOutcome::LeftWithNewLeader {
                remaining,
                new_leader,
            } => {
                let new_leader_name = self.resolve_display_name(server, new_leader);
                let _ = server.send_message(
                    player,
                    i18n::party_msg(
                        lang,
                        format!("§e你已离开队伍，队长已自动移交给 §f{new_leader_name}§e。"),
                        format!(
                            "§eYou left the party. Leadership transferred to §f{new_leader_name}§e."
                        ),
                    ),
                );
                let notice = i18n::party_msg(
                    lang,
                    format!(
                        "§e§f{player_name} §e离开了队伍，§6★ §f{new_leader_name} §e已成为新队长！"
                    ),
                    format!(
                        "§e§f{player_name} §eleft the party. §6★ §f{new_leader_name} §eis now the leader!"
                    ),
                );
                for member in remaining {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
            }
            LeaveOutcome::LeftRegular { remaining } => {
                let _ = server.send_message(
                    player,
                    i18n::party_msg(lang, "§e你已离开当前队伍。", "§eYou left the party."),
                );
                let notice = i18n::party_msg(
                    lang,
                    format!("§e§f{player_name} §e离开了队伍。"),
                    format!("§e§f{player_name} §eleft the party."),
                );
                for member in remaining {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
            }
        }
    }

    /// Kicks `target_name` from `leader`'s party (leader only).
    pub fn party_kick(&self, server: &dyn ServerHandle, leader: Uuid, target_name: &str) {
        let lang = server.language();

        let kicked: Result<(Uuid, String, Vec<Uuid>), ChatComponent> = {
            let mut state = self.party_state.write();
            let Some(&pid) = state.player_party.get(&leader) else {
                return {
                    drop(state);
                    let _ = server.send_message(
                        leader,
                        i18n::party_msg(
                            lang,
                            "§c你当前不在任何队伍中。",
                            "§cYou are not currently in a party.",
                        ),
                    );
                };
            };
            let Some(party) = state.parties.get_mut(&pid) else {
                return;
            };
            if party.leader != leader {
                Err(i18n::party_msg(
                    lang,
                    "§c只有队长可以移出队员。",
                    "§cOnly the party leader can kick members.",
                ))
            } else {
                let found = party.members.iter().copied().find(|&m| {
                    self.resolve_display_name(server, m)
                        .eq_ignore_ascii_case(target_name)
                });
                match found {
                    None => Err(i18n::party_msg(
                        lang,
                        format!("§c队员 §f{target_name} §c不在你的队伍中。"),
                        format!("§c{target_name} is not in your party."),
                    )),
                    Some(uid) if uid == leader => Err(i18n::party_msg(
                        lang,
                        "§c你不能踢出自己，请使用 §e/p leave §c或 §e/p disband§c。",
                        "§cYou cannot kick yourself. Use §e/p leave §cor §e/p disband§c.",
                    )),
                    Some(uid) => {
                        let display = self.resolve_display_name(server, uid);
                        party.members.retain(|&m| m != uid);
                        party.offline_since.remove(&uid);
                        let remaining = party.members.clone();
                        state.player_party.remove(&uid);
                        Ok((uid, display, remaining))
                    }
                }
            }
        };

        match kicked {
            Ok((target_uuid, display_name, remaining)) => {
                self.party_chat_toggled.write().remove(&target_uuid);
                if server.get_player(target_uuid).is_some() {
                    let _ = server.send_message(
                        target_uuid,
                        i18n::party_msg(
                            lang,
                            "§c你已被队长移出队伍。",
                            "§cYou were kicked from the party by the leader.",
                        ),
                    );
                }
                let notice = i18n::party_msg(
                    lang,
                    format!("§e已将 §f{display_name} §e移出队伍。"),
                    format!("§e§f{display_name} §ewas kicked from the party."),
                );
                for member in remaining {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
            }
            Err(err_msg) => {
                let _ = server.send_message(leader, err_msg);
            }
        }
    }

    /// Promotes `target_name` to party leader (leader only).
    pub fn party_promote(&self, server: &dyn ServerHandle, leader: Uuid, target_name: &str) {
        let lang = server.language();

        let promoted: Result<(String, Vec<Uuid>), ChatComponent> = {
            let mut state = self.party_state.write();
            let Some(&pid) = state.player_party.get(&leader) else {
                return {
                    drop(state);
                    let _ = server.send_message(
                        leader,
                        i18n::party_msg(
                            lang,
                            "§c你当前不在任何队伍中。",
                            "§cYou are not currently in a party.",
                        ),
                    );
                };
            };
            let Some(party) = state.parties.get_mut(&pid) else {
                return;
            };
            if party.leader != leader {
                Err(i18n::party_msg(
                    lang,
                    "§c只有队长可以转让队长权限。",
                    "§cOnly the party leader can promote another member.",
                ))
            } else {
                let found = party.members.iter().copied().find(|&m| {
                    self.resolve_display_name(server, m)
                        .eq_ignore_ascii_case(target_name)
                });
                match found {
                    None => Err(i18n::party_msg(
                        lang,
                        format!("§c队员 §f{target_name} §c不在你的队伍中。"),
                        format!("§c{target_name} is not in your party."),
                    )),
                    Some(uid) if uid == leader => Err(i18n::party_msg(
                        lang,
                        "§e你已经是当前队长了。",
                        "§eYou are already the party leader.",
                    )),
                    Some(uid) => {
                        if server.get_player(uid).is_none() || party.offline_since.contains_key(&uid)
                        {
                            Err(i18n::party_msg(
                                lang,
                                "§c无法将队长转让给离线成员。",
                                "§cCannot promote an offline member.",
                            ))
                        } else {
                            let display = self.resolve_display_name(server, uid);
                            party.leader = uid;
                            let members = party.members.clone();
                            Ok((display, members))
                        }
                    }
                }
            }
        };

        match promoted {
            Ok((new_leader_name, members)) => {
                let notice = i18n::party_msg(
                    lang,
                    format!("§6★ §f{new_leader_name} §a已成为新的队长！"),
                    format!("§6★ §f{new_leader_name} §ais now the party leader!"),
                );
                for member in members {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
            }
            Err(err_msg) => {
                let _ = server.send_message(leader, err_msg);
            }
        }
    }

    /// Disbands `leader`'s party and notifies all members (leader only).
    pub fn party_disband(&self, server: &dyn ServerHandle, leader: Uuid) {
        let lang = server.language();

        let disbanded: Result<Vec<Uuid>, ChatComponent> = {
            let mut state = self.party_state.write();
            let Some(&pid) = state.player_party.get(&leader) else {
                return {
                    drop(state);
                    let _ = server.send_message(
                        leader,
                        i18n::party_msg(
                            lang,
                            "§c你当前不在任何队伍中。",
                            "§cYou are not currently in a party.",
                        ),
                    );
                };
            };
            let Some(party) = state.parties.get(&pid) else {
                return;
            };
            if party.leader != leader {
                Err(i18n::party_msg(
                    lang,
                    "§c只有队长可以解散队伍。",
                    "§cOnly the party leader can disband the party.",
                ))
            } else {
                let members = party.members.clone();
                state.parties.remove(&pid);
                for &m in &members {
                    state.player_party.remove(&m);
                }
                state.invites.retain(|inv| inv.party_id != pid);
                Ok(members)
            }
        };

        match disbanded {
            Ok(members) => {
                {
                    let mut toggled = self.party_chat_toggled.write();
                    for &m in &members {
                        toggled.remove(&m);
                    }
                }
                let leader_name = self.resolve_display_name(server, leader);
                let notice = i18n::party_msg(
                    lang,
                    format!("§c队长 §f{leader_name} §c已解散队伍。"),
                    format!("§cParty leader §f{leader_name} §cdisbanded the party."),
                );
                for member in members {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
            }
            Err(err_msg) => {
                let _ = server.send_message(leader, err_msg);
            }
        }
    }

    /// Lists members, leader, and live statuses of `viewer`'s party.
    pub fn party_list(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        viewer: Uuid,
    ) {
        let lang = server.language();
        let Some((snap, offline_set)) = self.party_snapshot_with_offline(viewer) else {
            let _ = server.send_message(
                viewer,
                i18n::party_msg(
                    lang,
                    "§c你当前不在任何队伍中。",
                    "§cYou are not currently in a party.",
                ),
            );
            return;
        };

        let max_size = self.config.read().max_party_size;
        let header = if lang.is_en() {
            format!("§b§l=== Party Members ({}/{max_size}) ===", snap.members.len())
        } else {
            format!("§b§l=== 队伍成员 ({}/{max_size}) ===", snap.members.len())
        };
        let mut lines = vec![header];

        let mut ordered = Vec::with_capacity(snap.members.len());
        ordered.push(snap.leader);
        for &m in &snap.members {
            if m != snap.leader {
                ordered.push(m);
            }
        }

        for member_id in ordered {
            let name = self.resolve_display_name(server, member_id);
            let is_leader = member_id == snap.leader;
            let is_online =
                server.get_player(member_id).is_some() && !offline_set.contains(&member_id);
            let status = if is_online {
                self.player_activity_status(server, Some(services), member_id)
            } else {
                PlayerActivityStatus::Offline
            };
            let badge = i18n::format_activity_badge(lang, &status);
            let dot = if is_leader {
                "§6★"
            } else if is_online {
                "§a●"
            } else {
                "§7○"
            };
            let role = if is_leader {
                lang.tr(" §6[队长]", " §6[Leader]")
            } else {
                ""
            };
            lines.push(format!("{dot} §f{name}{role} §8- {badge}"));
        }

        let _ = server.send_message(viewer, ChatComponent::from_legacy_str(&lines.join("\n")));
    }

    /// Toggles persistent party-chat mode ON/OFF for `player`.
    pub fn toggle_party_chat(&self, server: &dyn ServerHandle, player: Uuid) -> bool {
        let lang = server.language();
        if self.party_snapshot_of(player).is_none() {
            self.party_chat_toggled.write().remove(&player);
            let _ = server.send_message(
                player,
                i18n::party_msg(
                    lang,
                    "§c你当前不在任何队伍中。",
                    "§cYou are not currently in a party.",
                ),
            );
            return false;
        }

        let enabled = {
            let mut toggled = self.party_chat_toggled.write();
            if toggled.contains(&player) {
                toggled.remove(&player);
                false
            } else {
                toggled.insert(player);
                true
            }
        };

        let msg = if enabled {
            i18n::party_msg(
                lang,
                "§a队伍聊天模式已开启！普通聊天将自动发送至队聊，再次输入 §e/p chat §a可关闭。",
                "§aParty chat mode enabled! Your chat messages now go to party chat. Run §e/p chat §aagain to disable.",
            )
        } else {
            i18n::party_msg(
                lang,
                "§e队伍聊天模式已关闭，恢复为普通聊天。",
                "§eParty chat mode disabled. Returned to normal chat.",
            )
        };
        let _ = server.send_message(player, msg);
        enabled
    }

    /// Sends a party chat message from `sender` (checks `ModerationApi::active_mute`).
    pub fn send_party_chat(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        sender: Uuid,
        raw_message: &str,
    ) {
        let lang = server.language();

        let Some(snap) = self.party_snapshot_of(sender) else {
            self.party_chat_toggled.write().remove(&sender);
            let _ = server.send_message(
                sender,
                i18n::party_msg(
                    lang,
                    "§c你当前不在任何队伍中。",
                    "§cYou are not currently in a party.",
                ),
            );
            return;
        };

        if Self::check_and_notify_mute(services, server, sender) {
            return;
        }

        let content = raw_message.trim();
        if content.is_empty() {
            let _ = server.send_message(
                sender,
                i18n::party_msg(
                    lang,
                    "§c队伍聊天内容不能为空。",
                    "§cParty chat message cannot be empty.",
                ),
            );
            return;
        }

        let max_len = self.config.read().party_chat_max_len;
        if content.chars().count() > max_len {
            let _ = server.send_message(
                sender,
                i18n::party_msg(
                    lang,
                    format!("§c队伍聊天消息过长（最多 {max_len} 个字符）。"),
                    format!("§cParty chat message is too long (max {max_len} characters)."),
                ),
            );
            return;
        }

        let sender_name = self.resolve_display_name(server, sender);
        let formatted =
            i18n::format_party_chat(lang, &sender_name, snap.leader == sender, content);
        for member in snap.members {
            if server.get_player(member).is_some() {
                let _ = server.send_message(member, formatted.clone());
            }
        }
    }

    /// Warps all idle lobby party members to the leader's current lobby world (`/p warp`).
    pub fn party_warp(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        leader: Uuid,
    ) {
        let lang = server.language();
        let Some(snap) = self.party_snapshot_of(leader) else {
            let _ = server.send_message(
                leader,
                i18n::party_msg(
                    lang,
                    "§c你当前不在任何队伍中。",
                    "§cYou are not currently in a party.",
                ),
            );
            return;
        };
        if snap.leader != leader {
            let _ = server.send_message(
                leader,
                i18n::party_msg(
                    lang,
                    "§c只有队长可以召集全队传送。",
                    "§cOnly the party leader can warp the party.",
                ),
            );
            return;
        }
        let Some(leader_player) = server.get_player(leader) else {
            return;
        };

        let lobby_api = services.get::<Arc<dyn LobbyApi>>();
        let target_lobby_kind = if let Some(ref lobby) = lobby_api {
            if !lobby.is_lobby_world(&leader_player.world) {
                let _ = server.send_message(
                    leader,
                    i18n::party_msg(
                        lang,
                        "§c只有在大厅世界内才能使用 /p warp 召集队员。",
                        "§cYou must be in a lobby world to warp your party.",
                    ),
                );
                return;
            }
            lobby.lobby_kind_of(&leader_player.world)
        } else {
            if Self::is_player_busy(services, leader) {
                let _ = server.send_message(
                    leader,
                    i18n::party_msg(
                        lang,
                        "§c对局或回放进行中无法召集队员。",
                        "§cYou cannot warp your party while in a match or replay.",
                    ),
                );
                return;
            }
            None
        };

        let leader_name = leader_player.username.clone();
        let dest_label = target_lobby_kind
            .map(|k| i18n::lobby_kind_label(lang, k).to_string())
            .unwrap_or_else(|| leader_player.world.clone());

        let mut warped_count = 0usize;
        let mut skipped_count = 0usize;

        for member in snap.members {
            if member == leader {
                continue;
            }
            let Some(member_snap) = server.get_player(member) else {
                skipped_count += 1;
                continue;
            };
            if Self::is_player_busy(services, member) {
                skipped_count += 1;
                continue;
            }

            let moved = if member_snap.world == leader_player.world {
                server
                    .teleport_player(member, leader_player.location)
                    .is_ok()
            } else {
                let _guard = self.enter_warp_guard(member);
                match (&lobby_api, target_lobby_kind) {
                    (Some(lobby), Some(kind)) => lobby.send_to_lobby(server, member, kind),
                    _ => server.transfer_player_world(
                        member,
                        &leader_player.world,
                        leader_player.location,
                    ),
                }
            };

            if moved {
                warped_count += 1;
                let _ = server.send_message(
                    member,
                    i18n::party_msg(
                        lang,
                        format!("§a队长 §f{leader_name} §a已将你传送至 §e{dest_label}§a。"),
                        format!(
                            "§aParty leader §f{leader_name} §awarped you to §e{dest_label}§a."
                        ),
                    ),
                );
            } else {
                skipped_count += 1;
            }
        }

        let summary = if skipped_count > 0 {
            i18n::party_msg(
                lang,
                format!(
                    "§a已召集 §e{warped_count} §a名队员至 §e{dest_label} §7（跳过 {skipped_count} 名对局中或离线成员）。"
                ),
                format!(
                    "§aWarped §e{warped_count} §amember(s) to §e{dest_label} §7({skipped_count} busy/offline skipped)."
                ),
            )
        } else {
            i18n::party_msg(
                lang,
                format!("§a已召集 §e{warped_count} §a名队员至 §e{dest_label}§a。"),
                format!("§aWarped §e{warped_count} §amember(s) to §e{dest_label}§a."),
            )
        };
        let _ = server.send_message(leader, summary);
    }

    /// Starts a private in-party duel via [`DuelsApi::start_party_duel`], splitting available
    /// online non-busy members (`>= 2`) into Team A (`n/2`) and Team B (`n - n/2`).
    pub fn party_duel(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        leader: Uuid,
        mode_override: Option<&str>,
    ) {
        let lang = server.language();
        let Some(snap) = self.party_snapshot_of(leader) else {
            let _ = server.send_message(
                leader,
                i18n::party_msg(
                    lang,
                    "§c你当前不在任何队伍中。",
                    "§cYou are not currently in a party.",
                ),
            );
            return;
        };
        if snap.leader != leader {
            let _ = server.send_message(
                leader,
                i18n::party_msg(
                    lang,
                    "§c只有队长可以发起队内决斗。",
                    "§cOnly the party leader can start a party duel.",
                ),
            );
            return;
        }

        let Some(duels_api) = services.get::<Arc<dyn DuelsApi>>() else {
            let _ = server.send_message(
                leader,
                i18n::party_msg(
                    lang,
                    "§c决斗服务当前未启用。",
                    "§cDuels service is currently unavailable.",
                ),
            );
            return;
        };

        if Self::is_player_busy(services, leader) {
            let _ = server.send_message(
                leader,
                i18n::party_msg(
                    lang,
                    "§c你当前正在对局、排队或回放中，无法发起队内决斗。",
                    "§cYou cannot start a party duel while in a match, queue, or replay.",
                ),
            );
            return;
        }

        let mode = mode_override
            .map(|m| m.trim().to_ascii_lowercase())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| self.config.read().default_party_duel_mode.clone());

        // Order leader first, then remaining online non-busy members
        let mut eligible: Vec<Uuid> = Vec::with_capacity(snap.members.len());
        let mut skipped = 0usize;
        if server.get_player(leader).is_some() {
            eligible.push(leader);
        }
        for &m in &snap.members {
            if m == leader {
                continue;
            }
            if server.get_player(m).is_some() && !Self::is_player_busy(services, m) {
                eligible.push(m);
            } else {
                skipped += 1;
            }
        }

        if eligible.len() < 2 {
            let _ = server.send_message(
                leader,
                i18n::party_msg(
                    lang,
                    "§c至少需要 2 名空闲的在线队员才能开始队内决斗。",
                    "§cAt least 2 available online party members are required for a party duel.",
                ),
            );
            return;
        }

        let split_at = eligible.len() / 2;
        let team_a = eligible[..split_at].to_vec();
        let team_b = eligible[split_at..].to_vec();

        match duels_api.start_party_duel(
            server,
            services,
            leader,
            team_a.clone(),
            team_b.clone(),
            &mode,
        ) {
            Ok(()) => {
                let notice = if skipped > 0 {
                    i18n::party_msg(
                        lang,
                        format!(
                            "§a队内 §e{mode} §a决斗已启动（§b{}v{}§a，跳过 {skipped} 名忙碌/离线队员）！",
                            team_a.len(),
                            team_b.len()
                        ),
                        format!(
                            "§aStarted private §e{mode} §aparty duel (§b{}v{}§a; {skipped} busy/offline skipped)!",
                            team_a.len(),
                            team_b.len()
                        ),
                    )
                } else {
                    i18n::party_msg(
                        lang,
                        format!(
                            "§a队内 §e{mode} §a决斗已启动（§b{}v{}§a）！",
                            team_a.len(),
                            team_b.len()
                        ),
                        format!(
                            "§aStarted private §e{mode} §aparty duel (§b{}v{}§a)!",
                            team_a.len(),
                            team_b.len()
                        ),
                    )
                };
                for uid in eligible {
                    let _ = server.send_message(uid, notice.clone());
                }
            }
            Err(reason) => {
                let _ = server.send_message(
                    leader,
                    i18n::party_msg(
                        lang,
                        format!("§c无法启动队内决斗：{reason}"),
                        format!("§cFailed to start party duel: {reason}"),
                    ),
                );
            }
        }
    }

    // =========================================================================
    // Event Listeners & Periodic Tick
    // =========================================================================

    /// Handles [`PlayerJoinEvent`]: records username, restores party grace if any, notifies online friends.
    pub fn on_player_join(&self, server: &dyn ServerHandle, ev: &PlayerJoinEvent) {
        let lang = server.language();
        let (changed, has_friends) = self.storage.record_username(ev.uuid, &ev.username);
        if changed && has_friends {
            if let Err(err) = self.storage.save() {
                tracing::warn!("Failed to persist updated username for {}: {err}", ev.username);
            }
        }

        // Clear offline grace marker if reconnecting to an active party
        let reconnected_members: Option<Vec<Uuid>> = {
            let mut state = self.party_state.write();
            if let Some(&pid) = state.player_party.get(&ev.uuid) {
                if let Some(party) = state.parties.get_mut(&pid) {
                    if party.offline_since.remove(&ev.uuid).is_some() {
                        Some(party.members.clone())
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(members) = reconnected_members {
            let notice = i18n::party_msg(
                lang,
                format!("§a§f{} §a已重新上线并回到队伍。", ev.username),
                format!("§a§f{} §areconnected to the party.", ev.username),
            );
            for member in members {
                if member != ev.uuid && server.get_player(member).is_some() {
                    let _ = server.send_message(member, notice.clone());
                }
            }
        }

        if self.config.read().friend_join_quit_notify {
            let notice = i18n::friend_joined_notice(lang, &ev.username);
            for friend_id in self.storage.friends_of(ev.uuid) {
                if server.get_player(friend_id).is_some() {
                    let _ = server.send_message(friend_id, notice.clone());
                }
            }
        }
    }

    /// Handles [`PlayerQuitEvent`]: cleans open GUIs, notifies online friends, handles party grace/cleanup.
    pub fn on_player_quit(&self, server: &dyn ServerHandle, ev: &PlayerQuitEvent) {
        self.on_player_quit_at(server, ev, Instant::now());
    }

    /// Deterministic clock variant of [`Self::on_player_quit`] for testing.
    pub fn on_player_quit_at(
        &self,
        server: &dyn ServerHandle,
        ev: &PlayerQuitEvent,
        now: Instant,
    ) {
        let lang = server.language();

        self.open_friends_guis.write().remove(&ev.uuid);
        self.open_party_guis.write().remove(&ev.uuid);

        let (notify_friends, grace_secs) = {
            let cfg = self.config.read();
            (cfg.friend_join_quit_notify, cfg.party_offline_grace_secs)
        };

        if notify_friends {
            let notice = i18n::friend_left_notice(lang, &ev.username);
            for friend_id in self.storage.friends_of(ev.uuid) {
                if server.get_player(friend_id).is_some() {
                    let _ = server.send_message(friend_id, notice.clone());
                }
            }
        }

        // Party disconnect cleanup
        if grace_secs == 0 {
            if self.party_snapshot_of(ev.uuid).is_some() {
                self.party_leave(server, ev.uuid);
            }
            return;
        }

        enum QuitPartyOutcome {
            DisbandedAllOffline(Vec<Uuid>),
            EnteredGrace {
                online_others: Vec<Uuid>,
                was_leader: bool,
            },
        }

        let outcome = {
            let mut state = self.party_state.write();
            let Some(&pid) = state.player_party.get(&ev.uuid) else {
                return;
            };
            let Some(party) = state.parties.get_mut(&pid) else {
                return;
            };
            party.offline_since.insert(ev.uuid, now);
            let was_leader = party.leader == ev.uuid;
            if party.all_members_offline() {
                let members = party.members.clone();
                state.parties.remove(&pid);
                for &m in &members {
                    state.player_party.remove(&m);
                }
                state.invites.retain(|inv| inv.party_id != pid);
                QuitPartyOutcome::DisbandedAllOffline(members)
            } else {
                let online_others: Vec<Uuid> = party
                    .members
                    .iter()
                    .copied()
                    .filter(|m| *m != ev.uuid && !party.offline_since.contains_key(m))
                    .collect();
                QuitPartyOutcome::EnteredGrace {
                    online_others,
                    was_leader,
                }
            }
        };

        match outcome {
            QuitPartyOutcome::DisbandedAllOffline(members) => {
                let mut toggled = self.party_chat_toggled.write();
                for m in members {
                    toggled.remove(&m);
                }
            }
            QuitPartyOutcome::EnteredGrace {
                online_others,
                was_leader,
            } => {
                let notice = if was_leader {
                    i18n::party_msg(
                        lang,
                        format!(
                            "§7队长 §f{} §7已离线，若 {grace_secs} 秒内未重连将自动移交队长。",
                            ev.username
                        ),
                        format!(
                            "§7Leader §f{} §7disconnected. Leadership will transfer in {grace_secs}s if they do not reconnect.",
                            ev.username
                        ),
                    )
                } else {
                    i18n::party_msg(
                        lang,
                        format!(
                            "§7队员 §f{} §7已离线，保留席位 {grace_secs} 秒。",
                            ev.username
                        ),
                        format!(
                            "§7§f{} §7disconnected and has {grace_secs}s to reconnect.",
                            ev.username
                        ),
                    )
                };
                for member in online_others {
                    if server.get_player(member).is_some() {
                        let _ = server.send_message(member, notice.clone());
                    }
                }
            }
        }
    }

    /// Handles [`PlayerChatEvent`] for players who toggled party-chat mode ON via `/p chat`.
    pub fn on_player_chat(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut PlayerChatEvent,
    ) {
        if ev.cancelled {
            return;
        }
        if !self.party_chat_toggled.read().contains(&ev.uuid) {
            return;
        }
        if self.party_snapshot_of(ev.uuid).is_none() {
            self.party_chat_toggled.write().remove(&ev.uuid);
            return;
        }

        ev.cancelled = true;
        if Self::is_auth_locked(services, ev.uuid) {
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(server.language()));
            return;
        }
        self.send_party_chat(server, services, ev.uuid, &ev.message);
    }

    /// Handles [`PlayerWorldChangeEvent`] for stale GUI cleanup and seamless party leader
    /// auto-follow across lobby worlds.
    pub fn on_player_world_change(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &PlayerWorldChangeEvent,
    ) {
        self.open_friends_guis.write().remove(&ev.uuid);
        self.open_party_guis.write().remove(&ev.uuid);

        if ev.from_world == ev.to_world || !self.config.read().party_auto_follow_lobby {
            return;
        }
        if self.warping_players.lock().contains(&ev.uuid) {
            return;
        }

        let Some(snap) = self.party_snapshot_of(ev.uuid) else {
            return;
        };
        if snap.leader != ev.uuid || snap.members.len() <= 1 {
            return;
        }

        let Some(lobby) = services.get::<Arc<dyn LobbyApi>>() else {
            return;
        };
        if !lobby.is_lobby_world(&ev.from_world) || !lobby.is_lobby_world(&ev.to_world) {
            return;
        }
        let Some(target_kind) = lobby.lobby_kind_of(&ev.to_world) else {
            return;
        };

        let lang = server.language();
        let dest_label = i18n::lobby_kind_label(lang, target_kind);

        for member in snap.members {
            if member == ev.uuid {
                continue;
            }
            if server.player_world(member).as_deref() != Some(ev.from_world.as_str()) {
                continue;
            }
            if Self::is_player_busy(services, member) {
                continue;
            }
            let _guard = self.enter_warp_guard(member);
            if lobby.send_to_lobby(server, member, target_kind) {
                let _ = server.send_message(
                    member,
                    i18n::party_msg(
                        lang,
                        format!("§a已随队长切换至 §e{dest_label}§a。"),
                        format!("§aFollowed party leader to §e{dest_label}§a."),
                    ),
                );
            }
        }
    }

    /// Periodic 1 Hz maintenance: lazily binds [`BedwarsApi`] party hook if enabled later, prunes
    /// expired friend requests & party invites, and expires disconnected party members past grace.
    pub fn tick_at(
        self: &Arc<Self>,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        now: Instant,
    ) {
        let _ = self.try_install_bedwars_party_hook(services);
        let lang = server.language();

        // 1. Expired friend requests
        let expired_reqs = self.prune_expired_requests_at(now);
        for req in expired_reqs {
            if server.get_player(req.from).is_some() {
                let _ = server.send_message(
                    req.from,
                    i18n::friends_msg(
                        lang,
                        format!("§7你发送给 §f{} §7的好友申请已过期。", req.to_name),
                        format!("§7Your friend request to §f{} §7has expired.", req.to_name),
                    ),
                );
            }
        }

        // 2. Expired party invites & offline party members past grace period
        let grace = Duration::from_secs(self.config.read().party_offline_grace_secs);

        let mut expired_invites: Vec<PartyInvite> = Vec::new();
        let mut removed_notices: Vec<(Vec<Uuid>, ChatComponent)> = Vec::new();
        let mut clear_chat_toggles: Vec<Uuid> = Vec::new();

        {
            let mut state = self.party_state.write();
            state.invites.retain(|inv| {
                if now >= inv.expires_at {
                    expired_invites.push(inv.clone());
                    false
                } else {
                    true
                }
            });

            let party_ids: Vec<u64> = state.parties.keys().copied().collect();
            for pid in party_ids {
                let expired_members: Vec<Uuid> = state
                    .parties
                    .get(&pid)
                    .map(|p| {
                        p.offline_since
                            .iter()
                            .filter(|&(_, &since)| now.saturating_duration_since(since) >= grace)
                            .map(|(&uid, _)| uid)
                            .collect()
                    })
                    .unwrap_or_default();

                if expired_members.is_empty() {
                    continue;
                }

                let mut leader_removed = false;
                let mut removed_names = Vec::new();
                if let Some(party) = state.parties.get_mut(&pid) {
                    for uid in &expired_members {
                        if party.leader == *uid {
                            leader_removed = true;
                        }
                        party.members.retain(|m| m != uid);
                        party.offline_since.remove(uid);
                        removed_names.push(self.resolve_display_name(server, *uid));
                    }
                }
                for uid in &expired_members {
                    state.player_party.remove(uid);
                    clear_chat_toggles.push(*uid);
                }

                let disband = state
                    .parties
                    .get(&pid)
                    .is_some_and(|p| p.members.is_empty() || p.all_members_offline());
                if disband {
                    if let Some(removed_party) = state.parties.remove(&pid) {
                        for m in removed_party.members {
                            state.player_party.remove(&m);
                            clear_chat_toggles.push(m);
                        }
                    }
                    state.invites.retain(|inv| inv.party_id != pid);
                } else if let Some(party) = state.parties.get_mut(&pid) {
                    let remaining = party.members.clone();
                    if leader_removed {
                        if let Some(new_leader) = party.pick_next_leader() {
                            party.leader = new_leader;
                            let new_leader_name = self.resolve_display_name(server, new_leader);
                            removed_notices.push((
                                remaining.clone(),
                                i18n::party_msg(
                                    lang,
                                    format!(
                                        "§e原队长长时间离线已移出队伍，§6★ §f{new_leader_name} §e已成为新队长！"
                                    ),
                                    format!(
                                        "§ePrevious leader timed out. §6★ §f{new_leader_name} §eis now the party leader!"
                                    ),
                                ),
                            ));
                        }
                    } else {
                        for name in removed_names {
                            removed_notices.push((
                                remaining.clone(),
                                i18n::party_msg(
                                    lang,
                                    format!("§7§f{name} §7离线超时，已自动移出队伍。"),
                                    format!("§7§f{name} §7was removed from the party after timing out."),
                                ),
                            ));
                        }
                    }
                }
            }
        }

        if !clear_chat_toggles.is_empty() {
            let mut toggled = self.party_chat_toggled.write();
            for uid in clear_chat_toggles {
                toggled.remove(&uid);
            }
        }

        for inv in expired_invites {
            if server.get_player(inv.leader).is_some() {
                let _ = server.send_message(
                    inv.leader,
                    i18n::party_msg(
                        lang,
                        format!("§7你发送给 §f{} §7的组队邀请已过期。", inv.target_name),
                        format!("§7Your party invite to §f{} §7has expired.", inv.target_name),
                    ),
                );
            }
        }

        for (recipients, msg) in removed_notices {
            for uid in recipients {
                if server.get_player(uid).is_some() {
                    let _ = server.send_message(uid, msg.clone());
                }
            }
        }
    }

    fn enter_warp_guard(&self, uuid: Uuid) -> WarpGuard<'_> {
        self.warping_players.lock().insert(uuid);
        WarpGuard {
            set: &self.warping_players,
            uuid,
        }
    }
}

impl SocialApi for SocialRuntime {
    fn are_friends(&self, a: Uuid, b: Uuid) -> bool {
        self.storage.are_friends(a, b)
    }

    fn friends_of(&self, uuid: Uuid) -> Vec<Uuid> {
        self.storage.friends_of(uuid)
    }

    fn online_friends_count(&self, server: &dyn ServerHandle, uuid: Uuid) -> usize {
        self.storage
            .friends_of(uuid)
            .into_iter()
            .filter(|&f| server.get_player(f).is_some())
            .count()
    }

    fn party_of(&self, uuid: Uuid) -> Option<PartySnapshot> {
        self.party_snapshot_of(uuid)
    }

    fn party_leader(&self, uuid: Uuid) -> Option<Uuid> {
        self.party_leader_of(uuid)
    }

    fn party_members_or_self(&self, uuid: Uuid) -> Vec<Uuid> {
        self.party_snapshot_of(uuid)
            .map(|p| p.members)
            .unwrap_or_else(|| vec![uuid])
    }

    fn open_friends_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let services = self
            .services
            .read()
            .as_ref()
            .and_then(Weak::upgrade);
        self.open_friends_gui_page(server, services.as_deref(), uuid, 0)
    }

    fn open_party_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let services = self
            .services
            .read()
            .as_ref()
            .and_then(Weak::upgrade);
        self.open_party_gui_window(server, services.as_deref(), uuid)
    }
}
