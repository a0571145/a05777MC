//! Bilingual (Simplified Chinese / English) message formatting for `a05777mc-social`.

use crate::models::PlayerActivityStatus;
use a05777mc_plugin::{LobbyKind, MuteSnapshot};
use a05777mc_types::{ChatComponent, ClickEvent, HoverEvent, ServerLanguage};

pub fn friends_prefix(lang: ServerLanguage) -> &'static str {
    lang.tr("§a[好友] §r", "§a[Friends] §r")
}

pub fn party_prefix(lang: ServerLanguage) -> &'static str {
    lang.tr("§b[队伍] §r", "§b[Party] §r")
}

pub fn friends_msg(lang: ServerLanguage, zh: impl AsRef<str>, en: impl AsRef<str>) -> ChatComponent {
    let body = if lang.is_en() { en.as_ref() } else { zh.as_ref() };
    ChatComponent::from_legacy_str(&format!("{}{}", friends_prefix(lang), body))
}

pub fn party_msg(lang: ServerLanguage, zh: impl AsRef<str>, en: impl AsRef<str>) -> ChatComponent {
    let body = if lang.is_en() { en.as_ref() } else { zh.as_ref() };
    ChatComponent::from_legacy_str(&format!("{}{}", party_prefix(lang), body))
}

pub fn dm_err_msg(lang: ServerLanguage, zh: impl AsRef<str>, en: impl AsRef<str>) -> ChatComponent {
    let prefix = lang.tr("§d[私聊] §r", "§d[PM] §r");
    let body = if lang.is_en() { en.as_ref() } else { zh.as_ref() };
    ChatComponent::from_legacy_str(&format!("{prefix}{body}"))
}

pub fn err_auth_locked(lang: ServerLanguage) -> ChatComponent {
    friends_msg(
        lang,
        "§c请先完成账号登录再使用社交功能。",
        "§cPlease log in before using social features.",
    )
}

pub fn err_player_only(lang: ServerLanguage) -> ChatComponent {
    friends_msg(
        lang,
        "§c该指令仅限玩家执行。",
        "§cThis command can only be executed by a player.",
    )
}

pub fn err_muted(lang: ServerLanguage, mute: &MuteSnapshot, now_unix_secs: i64) -> ChatComponent {
    let remaining = match mute.expires_unix_secs {
        Some(exp) => {
            let secs = exp.saturating_sub(now_unix_secs).max(0) as u64;
            format_remaining_duration(lang, secs)
        }
        None => lang.tr("永久", "Permanent").to_string(),
    };
    let reason = mute.reason.trim();
    if lang.is_en() {
        if reason.is_empty() {
            ChatComponent::from_legacy_str(&format!(
                "§cYou are currently muted and cannot send messages (remaining: §e{remaining}§c)."
            ))
        } else {
            ChatComponent::from_legacy_str(&format!(
                "§cYou are currently muted and cannot send messages (remaining: §e{remaining}§c, reason: §f{reason}§c)."
            ))
        }
    } else if reason.is_empty() {
        ChatComponent::from_legacy_str(&format!(
            "§c你当前正处于禁言状态，无法发送消息（剩余时长：§e{remaining}§c）。"
        ))
    } else {
        ChatComponent::from_legacy_str(&format!(
            "§c你当前正处于禁言状态，无法发送消息（剩余时长：§e{remaining}§c，原因：§f{reason}§c）。"
        ))
    }
}

pub fn format_remaining_duration(lang: ServerLanguage, total_secs: u64) -> String {
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;

    if lang.is_en() {
        if days > 0 {
            format!("{days}d {hours}h {mins}m")
        } else if hours > 0 {
            format!("{hours}h {mins}m {secs}s")
        } else if mins > 0 {
            format!("{mins}m {secs}s")
        } else {
            format!("{secs}s")
        }
    } else if days > 0 {
        format!("{days}天{hours}小时{mins}分")
    } else if hours > 0 {
        format!("{hours}小时{mins}分{secs}秒")
    } else if mins > 0 {
        format!("{mins}分{secs}秒")
    } else {
        format!("{secs}秒")
    }
}

pub fn lobby_kind_label(lang: ServerLanguage, kind: LobbyKind) -> &'static str {
    match kind {
        LobbyKind::Main => lang.tr("主大厅", "Main Lobby"),
        LobbyKind::BedWars => lang.tr("起床战争大厅", "BedWars Lobby"),
        LobbyKind::Duels => lang.tr("决斗大厅", "Duels Lobby"),
        LobbyKind::SkyWars => lang.tr("空岛战争大厅", "SkyWars Lobby"),
    }
}

pub fn format_activity_badge(lang: ServerLanguage, status: &PlayerActivityStatus) -> String {
    match status {
        PlayerActivityStatus::InBedwars(_) => {
            lang.tr("§c起床战争中", "§cIn BedWars").to_string()
        }
        PlayerActivityStatus::InDuels => lang.tr("§6决斗中", "§6In Duels").to_string(),
        PlayerActivityStatus::InSkyWars => lang.tr("§3空岛战争中", "§3In SkyWars").to_string(),
        PlayerActivityStatus::WatchingReplay => {
            lang.tr("§d回放观战", "§dWatching Replay").to_string()
        }
        PlayerActivityStatus::Lobby(kind) => match kind {
            LobbyKind::Main => format!("§a{}", lobby_kind_label(lang, *kind)),
            LobbyKind::BedWars => format!("§e{}", lobby_kind_label(lang, *kind)),
            LobbyKind::Duels => format!("§b{}", lobby_kind_label(lang, *kind)),
            LobbyKind::SkyWars => format!("§3{}", lobby_kind_label(lang, *kind)),
        },
        PlayerActivityStatus::OtherWorld(world) => format!("§7{world}"),
        PlayerActivityStatus::Offline => lang.tr("§8离线", "§8Offline").to_string(),
    }
}

pub fn friend_joined_notice(lang: ServerLanguage, username: &str) -> ChatComponent {
    if lang.is_en() {
        ChatComponent::from_legacy_str(&format!("§a[Friends] §f{username} §7joined"))
    } else {
        ChatComponent::from_legacy_str(&format!("§a[好友] §f{username} §7上线了"))
    }
}

pub fn friend_left_notice(lang: ServerLanguage, username: &str) -> ChatComponent {
    if lang.is_en() {
        ChatComponent::from_legacy_str(&format!("§a[Friends] §f{username} §7left"))
    } else {
        ChatComponent::from_legacy_str(&format!("§a[好友] §f{username} §7下线了"))
    }
}

pub fn friend_request_received(
    lang: ServerLanguage,
    from_name: &str,
    expiry_secs: u64,
) -> ChatComponent {
    let header = if lang.is_en() {
        format!(
            "§a[Friends] §f{from_name} §7sent you a friend request ({expiry_secs}s). "
        )
    } else {
        format!(
            "§a[好友] §f{from_name} §7向你发送了好友申请（{expiry_secs}秒内有效）。"
        )
    };
    let accept_btn = ChatComponent::from_legacy_str(lang.tr("§a§l[接受]", "§a§l[Accept]"))
        .click_event(ClickEvent::run_command(format!("/friend accept {from_name}")))
        .hover_event(HoverEvent::show_text_str(format!(
            "/friend accept {from_name}"
        )));
    let decline_btn = ChatComponent::from_legacy_str(lang.tr("§c§l[拒绝]", "§c§l[Decline]"))
        .click_event(ClickEvent::run_command(format!("/friend decline {from_name}")))
        .hover_event(HoverEvent::show_text_str(format!(
            "/friend decline {from_name}"
        )));

    ChatComponent::from_legacy_str(&header)
        .extra(accept_btn)
        .extra(ChatComponent::text(" "))
        .extra(decline_btn)
}

pub fn party_invite_received(
    lang: ServerLanguage,
    leader_name: &str,
    expiry_secs: u64,
) -> ChatComponent {
    let header = if lang.is_en() {
        format!(
            "§b[Party] §f{leader_name} §7invited you to their party ({expiry_secs}s). "
        )
    } else {
        format!(
            "§b[队伍] §f{leader_name} §7邀请你加入队伍（{expiry_secs}秒内有效）。"
        )
    };
    let accept_btn = ChatComponent::from_legacy_str(lang.tr("§a§l[接受]", "§a§l[Accept]"))
        .click_event(ClickEvent::run_command(format!("/party accept {leader_name}")))
        .hover_event(HoverEvent::show_text_str(format!(
            "/party accept {leader_name}"
        )));
    let decline_btn = ChatComponent::from_legacy_str(lang.tr("§c§l[拒绝]", "§c§l[Decline]"))
        .click_event(ClickEvent::run_command(format!(
            "/party decline {leader_name}"
        )))
        .hover_event(HoverEvent::show_text_str(format!(
            "/party decline {leader_name}"
        )));

    ChatComponent::from_legacy_str(&header)
        .extra(accept_btn)
        .extra(ChatComponent::text(" "))
        .extra(decline_btn)
}

pub fn format_dm_outgoing(lang: ServerLanguage, target_name: &str, content: &str) -> ChatComponent {
    let prefix = if lang.is_en() {
        format!("§d[PM] §7To §f{target_name}§7: §f")
    } else {
        format!("§d[私聊] §7你 -> §f{target_name}§7: §f")
    };
    ChatComponent::from_legacy_str(&prefix).extra(ChatComponent::text(content.to_string()))
}

pub fn format_dm_incoming(lang: ServerLanguage, sender_name: &str, content: &str) -> ChatComponent {
    let prefix = if lang.is_en() {
        format!("§d[PM] §7From §f{sender_name}§7: §f")
    } else {
        format!("§d[私聊] §f{sender_name} §7-> 你: §f")
    };
    ChatComponent::from_legacy_str(&prefix).extra(ChatComponent::text(content.to_string()))
}

pub fn format_party_chat(
    lang: ServerLanguage,
    sender_name: &str,
    is_leader: bool,
    content: &str,
) -> ChatComponent {
    let star = if is_leader { "§6★" } else { "" };
    let prefix = if lang.is_en() {
        format!("§b[Party] {star}§f{sender_name}§7: §f")
    } else {
        format!("§b[队聊] {star}§f{sender_name}§7: §f")
    };
    ChatComponent::from_legacy_str(&prefix).extra(ChatComponent::text(content.to_string()))
}

pub fn format_friends_help(lang: ServerLanguage) -> ChatComponent {
    let text = if lang.is_en() {
        "§a§l=== Friends Commands ===\n\
         §e/f §7or §e/f gui §7- Open the Friends menu\n\
         §e/f add <player> §7- Send a friend request\n\
         §e/f accept [player] §7- Accept a pending friend request\n\
         §e/f decline [player] §7- Decline a pending friend request\n\
         §e/f remove <player> §7- Remove a friend\n\
         §e/f list [page] §7- List online and offline friends\n\
         §e/f requests §7- View pending incoming friend requests\n\
         §e/msg <player> <message> §7/ §e/r <message> §7- Direct messaging"
    } else {
        "§a§l=== 好友指令帮助 ===\n\
         §e/f §7或 §e/f gui §7- 打开好友菜单\n\
         §e/f add <玩家> §7- 发送好友申请\n\
         §e/f accept [玩家] §7- 接受好友申请\n\
         §e/f decline [玩家] §7- 拒绝好友申请\n\
         §e/f remove <玩家> §7- 删除好友\n\
         §e/f list [页码] §7- 查看在线与离线好友列表\n\
         §e/f requests §7- 查看待处理的好友申请\n\
         §e/msg <玩家> <消息> §7/ §e/r <消息> §7- 发送与回复私聊"
    };
    ChatComponent::from_legacy_str(text)
}

pub fn format_party_help(lang: ServerLanguage) -> ChatComponent {
    let text = if lang.is_en() {
        "§b§l=== Party Commands ===\n\
         §e/p §7or §e/p gui §7- Open the Party menu\n\
         §e/p invite <player> §7(or §e/p <player>§7) - Invite a player to your party\n\
         §e/p accept [leader] §7/ §e/p decline [leader] §7- Respond to a party invite\n\
         §e/p leave §7- Leave your current party\n\
         §e/p kick <player> §7- Kick a member (leader only)\n\
         §e/p promote <player> §7- Transfer leadership (leader only)\n\
         §e/p disband §7- Disband the party (leader only)\n\
         §e/p list §7- View party members and status\n\
         §e/p warp §7- Warp idle lobby members to your lobby (leader only)\n\
         §e/p chat [msg] §7/ §e/pc <msg> §7- Toggle or send party chat\n\
         §e/p duel [mode] §7- Start a private in-party duel (leader only)"
    } else {
        "§b§l=== 组队指令帮助 ===\n\
         §e/p §7或 §e/p gui §7- 打开队伍菜单\n\
         §e/p invite <玩家> §7（或 §e/p <玩家>§7）- 邀请玩家加入队伍\n\
         §e/p accept [队长] §7/ §e/p decline [队长] §7- 接受或拒绝组队邀请\n\
         §e/p leave §7- 离开当前队伍\n\
         §e/p kick <玩家> §7- 移出队员（仅队长）\n\
         §e/p promote <玩家> §7- 转让队长（仅队长）\n\
         §e/p disband §7- 解散队伍（仅队长）\n\
         §e/p list §7- 查看队伍成员与在线状态\n\
         §e/p warp §7- 传送空闲队员至队长所在大厅（仅队长）\n\
         §e/p chat [消息] §7/ §e/pc <消息> §7- 切换队伍聊天或发送队聊\n\
         §e/p duel [模式] §7- 发起队内私人决斗（仅队长）"
    };
    ChatComponent::from_legacy_str(text)
}
