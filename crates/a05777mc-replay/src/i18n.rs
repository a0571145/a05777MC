//! Bilingual (Simplified Chinese / English) message formatting for `a05777mc-replay`.

use crate::format::{ReplayHeader, ReplayIndexEntry};
use a05777mc_plugin::ReplayMatchKind;
use a05777mc_types::{ChatComponent, ServerLanguage};

pub fn prefix(lang: ServerLanguage) -> &'static str {
    lang.tr("§b[回放] §r", "§b[Replay] §r")
}

pub fn msg(lang: ServerLanguage, zh: impl AsRef<str>, en: impl AsRef<str>) -> ChatComponent {
    let body = if lang.is_en() {
        en.as_ref()
    } else {
        zh.as_ref()
    };
    ChatComponent::from_legacy_str(&format!("{}{}", prefix(lang), body))
}

pub fn kind_label(lang: ServerLanguage, kind: ReplayMatchKind) -> &'static str {
    match kind {
        ReplayMatchKind::Duels => lang.tr("决斗", "Duels"),
        ReplayMatchKind::BedWars => lang.tr("起床战争", "BedWars"),
        ReplayMatchKind::SkyWars => lang.tr("空岛战争", "SkyWars"),
    }
}

pub fn format_duration(ticks: u32) -> String {
    let total_secs = ticks / 20;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

pub fn format_speed(speed: f32) -> String {
    if (speed - 0.25).abs() < 0.01 {
        "0.25".to_string()
    } else if (speed - 0.5).abs() < 0.01 {
        "0.5".to_string()
    } else if (speed - 1.0).abs() < 0.01 {
        "1.0".to_string()
    } else if (speed - 2.0).abs() < 0.01 {
        "2.0".to_string()
    } else if (speed - 4.0).abs() < 0.01 {
        "4.0".to_string()
    } else {
        format!("{speed:.2}")
    }
}

/// Formats the live playback ActionBar progress line:
/// e.g. `§a▶ §f00:42 §7/ §f01:30 §e[1.0x] §8[§a████████§7░░░░§8]`
pub fn format_action_bar(
    current_ticks: u32,
    duration_ticks: u32,
    speed: f32,
    paused: bool,
) -> ChatComponent {
    let icon = if paused { "§c⏸" } else { "§a▶" };
    let cur = format_duration(current_ticks.min(duration_ticks));
    let tot = format_duration(duration_ticks);
    let spd = format_speed(speed);
    const BAR_SEGMENTS: usize = 12;
    let filled = if duration_ticks == 0 {
        BAR_SEGMENTS
    } else {
        ((u64::from(current_ticks.min(duration_ticks)) * BAR_SEGMENTS as u64)
            / u64::from(duration_ticks)) as usize
    }
    .min(BAR_SEGMENTS);
    let empty = BAR_SEGMENTS - filled;
    let filled_str = "█".repeat(filled);
    let empty_str = "░".repeat(empty);
    ChatComponent::from_legacy_str(&format!(
        "{icon} §f{cur} §7/ §f{tot} §e[{spd}x] §8[§a{filled_str}§7{empty_str}§8]"
    ))
}

/// Formats the bilingual Replay playback sidebar scoreboard `(title, lines)`.
///
/// Lock status (`[LOCKED]`) is only displayed when `show_lock_info` is `true` (staff/admin)
/// so reported players are never tipped off via the replay HUD.
pub fn format_playback_scoreboard(
    lang: ServerLanguage,
    header: &ReplayHeader,
    current_ticks: u32,
    speed: f32,
    paused: bool,
    footer: &str,
    show_lock_info: bool,
) -> (String, Vec<String>) {
    let title = lang.tr("§b§l对局回放", "§b§lREPLAY").to_string();
    let kind_str = kind_label(lang, header.kind);
    let cur = format_duration(current_ticks.min(header.duration_ticks));
    let tot = format_duration(header.duration_ticks);
    let spd = format_speed(speed);
    let status = if paused {
        lang.tr("§c已暂停", "§cPaused")
    } else {
        lang.tr("§a播放中", "§aPlaying")
    };
    let lock_line = if show_lock_info && header.locked {
        lang.tr("§c§l[已锁定保护]", "§c§l[LOCKED]").to_string()
    } else {
        lang.tr("§7归档：§a普通回放", "§7Archive: §aStandard").to_string()
    };
    let map_short: String = header.map_name.chars().take(18).collect();
    let mode_short: String = header.mode.chars().take(14).collect();

    let lines = if lang.is_en() {
        vec![
            format!("§7ID: §f{}", header.replay_id),
            format!("§7Mode: §e{kind_str} §f{mode_short}"),
            format!("§7Map: §a{map_short}"),
            "§1 ".to_string(),
            format!("§7Time: §f{cur} §7/ §f{tot}"),
            format!("§7Speed: §e{spd}x {status}"),
            lock_line,
            "§2 ".to_string(),
            footer.to_string(),
        ]
    } else {
        vec![
            format!("§7编号：§f{}", header.replay_id),
            format!("§7模式：§e{kind_str} §f{mode_short}"),
            format!("§7地图：§a{map_short}"),
            "§1 ".to_string(),
            format!("§7进度：§f{cur} §7/ §f{tot}"),
            format!("§7倍速：§e{spd}x {status}"),
            lock_line,
            "§2 ".to_string(),
            footer.to_string(),
        ]
    };
    (title, lines)
}

pub fn err_auth_locked(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c请先完成账号登录再使用回放功能。",
        "§cPlease log in before using Replays.",
    )
}

pub fn err_logout_blocked(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c观看回放期间无法退出登录或注销账号，请先输入 §f/replay leave §c退出回放。",
        "§cYou cannot log out or unregister while watching a replay. Please run §f/replay leave §cfirst.",
    )
}

pub fn err_player_only(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c该指令仅限玩家执行。",
        "§cThis command can only be executed by a player.",
    )
}

pub fn err_no_permission(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你没有权限执行该操作。",
        "§cYou do not have permission to do that.",
    )
}

pub fn err_already_watching(lang: ServerLanguage) -> String {
    lang.tr(
        "§c你已经在观看回放中，请先退出当前回放。",
        "§cYou are already watching a replay. Leave it first.",
    )
    .to_string()
}

pub fn err_in_active_game(lang: ServerLanguage) -> String {
    lang.tr(
        "§c请先退出当前对局或排队，返回大厅后再观看回放。",
        "§cPlease finish your current match or queue and return to a lobby before watching a replay.",
    )
    .to_string()
}

pub fn err_must_be_in_lobby(lang: ServerLanguage) -> String {
    lang.tr(
        "§c只能在大厅世界中开启回放观看。",
        "§cYou must be in a lobby world to watch a replay.",
    )
    .to_string()
}

pub fn err_replay_not_found(lang: ServerLanguage, id: &str) -> String {
    if lang.is_en() {
        format!("§cReplay '{id}' was not found.")
    } else {
        format!("§c未找到编号为 '{id}' 的回放记录。")
    }
}

pub fn err_replay_access_denied(lang: ServerLanguage) -> String {
    lang.tr(
        "§c你没有权限查看或观看该回放录像。",
        "§cYou do not have permission to access this replay.",
    )
    .to_string()
}

pub fn err_max_playbacks(lang: ServerLanguage) -> String {
    lang.tr(
        "§c当前同时观看回放人数已达上限，请稍后再试。",
        "§cMaximum concurrent replay sessions reached. Please try again later.",
    )
    .to_string()
}

pub fn err_not_watching(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前没有在观看任何回放。",
        "§cYou are not currently watching a replay.",
    )
}

pub fn info_playback_started(lang: ServerLanguage, header: &ReplayHeader) -> ChatComponent {
    let kind_str = kind_label(lang, header.kind);
    let dur = format_duration(header.duration_ticks);
    msg(
        lang,
        format!(
            "§a已载入回放 §f{} §7({} · {} · {} · 时长 {})§a。使用快捷栏道具控制播放，输入 §f/replay leave §a退出。",
            header.replay_id, kind_str, header.mode, header.map_name, dur
        ),
        format!(
            "§aLoaded replay §f{} §7({} · {} · {} · {})§a. Use hotbar items to control playback or §f/replay leave §ato exit.",
            header.replay_id, kind_str, header.mode, header.map_name, dur
        ),
    )
}

pub fn info_playback_left(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§e已退出回放并返回大厅。",
        "§eExited replay playback and returned to lobby.",
    )
}

pub fn info_playback_ended(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§e回放已播放完毕并自动暂停。可点击箭头回退或点击床退出。",
        "§eReplay reached the end and paused. Rewind or click the bed to exit.",
    )
}

pub fn info_teleported_to_player(lang: ServerLanguage, username: &str) -> ChatComponent {
    msg(
        lang,
        format!("§a已切换视角并传送至玩家 §f{username}§a。"),
        format!("§aTeleported to recorded player §f{username}§a."),
    )
}

pub fn info_speed_changed(lang: ServerLanguage, speed: f32) -> ChatComponent {
    let s = format_speed(speed);
    msg(
        lang,
        format!("§e播放倍速已调整为 §f{s}x§e。"),
        format!("§ePlayback speed set to §f{s}x§e."),
    )
}

pub fn info_paused(lang: ServerLanguage, paused: bool) -> ChatComponent {
    if paused {
        msg(lang, "§e回放已暂停。", "§eReplay paused.")
    } else {
        msg(lang, "§a回放继续播放。", "§aReplay resumed.")
    }
}

pub fn info_scrubbed(lang: ServerLanguage, forward: bool, secs: u32, cur_ticks: u32) -> ChatComponent {
    let cur = format_duration(cur_ticks);
    if forward {
        msg(
            lang,
            format!("§e已快进 §f+{secs}秒 §7(当前 {cur})§e。"),
            format!("§eFast-forwarded §f+{secs}s §7(now {cur})§e."),
        )
    } else {
        msg(
            lang,
            format!("§e已回退 §f-{secs}秒 §7(当前 {cur})§e。"),
            format!("§eRewound §f-{secs}s §7(now {cur})§e."),
        )
    }
}

pub fn info_locked(lang: ServerLanguage, id: &str, reason: &str) -> ChatComponent {
    msg(
        lang,
        format!("§a已永久锁定回放 §f{id}§a，不会被自动清理。§7(原因：{reason})"),
        format!("§aPermanently locked replay §f{id}§a against pruning. §7(Reason: {reason})"),
    )
}

pub fn format_replay_info(
    lang: ServerLanguage,
    entry: &ReplayIndexEntry,
    show_lock_info: bool,
) -> ChatComponent {
    let kind_str = kind_label(lang, entry.kind);
    let dur = format_duration(entry.duration_ticks);
    let participants: Vec<String> = entry
        .participants
        .iter()
        .map(|p| match &p.team {
            Some(team) if !team.is_empty() => format!("{} [{}]", p.username, team),
            _ => p.username.clone(),
        })
        .collect();
    let p_line = if participants.is_empty() {
        "-".to_string()
    } else {
        participants.join(", ")
    };
    let winner = if entry.winner_summary.is_empty() {
        "-".to_string()
    } else {
        entry.winner_summary.clone()
    };

    let mut body = if lang.is_en() {
        format!(
            "§b§l=== Replay Info: {} ===\n\
             §7Mode: §e{} §8| §f{}\n\
             §7Map: §a{}\n\
             §7Duration: §f{} §8({} ticks)\n\
             §7Recorded: §f{}\n\
             §7Players: §f{}\n\
             §7Winner: §e{}",
            entry.replay_id,
            kind_str,
            entry.mode,
            entry.map_name,
            dur,
            entry.duration_ticks,
            entry.recorded_at_iso,
            p_line,
            winner,
        )
    } else {
        format!(
            "§b§l=== 回放详情：{} ===\n\
             §7模式：§e{} §8| §f{}\n\
             §7地图：§a{}\n\
             §7时长：§f{} §8({} 刻)\n\
             §7时间：§f{}\n\
             §7参与者：§f{}\n\
             §7结果：§e{}",
            entry.replay_id,
            kind_str,
            entry.mode,
            entry.map_name,
            dur,
            entry.duration_ticks,
            entry.recorded_at_iso,
            p_line,
            winner,
        )
    };

    if show_lock_info {
        let lock_str = if entry.locked {
            let reason = entry
                .lock_reason
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("-");
            if lang.is_en() {
                format!("§cLOCKED §7({reason})")
            } else {
                format!("§c已锁定保护 §7({reason})")
            }
        } else {
            lang.tr("§a未锁定", "§aUnlocked").to_string()
        };
        if lang.is_en() {
            body.push_str(&format!("\n§7Protection: {lock_str}"));
        } else {
            body.push_str(&format!("\n§7锁定状态：{lock_str}"));
        }
    }

    ChatComponent::from_legacy_str(&body)
}

pub fn format_replay_list(
    lang: ServerLanguage,
    header_label: Option<&str>,
    entries: &[ReplayIndexEntry],
    show_lock_info: bool,
) -> ChatComponent {
    if entries.is_empty() {
        return msg(
            lang,
            "§7暂无可查看的回放记录。",
            "§7No replays found.",
        );
    }
    let mut lines = Vec::with_capacity(entries.len() + 2);
    match header_label {
        Some(target) => {
            if lang.is_en() {
                lines.push(format!("§b§l=== Recent Replays ({target}) ==="));
            } else {
                lines.push(format!("§b§l=== 近期回放列表（{target}） ==="));
            }
        }
        None => {
            lines.push(
                lang.tr("§b§l=== 近期回放列表 ===", "§b§l=== Recent Replays ===")
                    .to_string(),
            );
        }
    }
    for e in entries {
        let kind_str = kind_label(lang, e.kind);
        let dur = format_duration(e.duration_ticks);
        let lock_badge = if show_lock_info && e.locked {
            lang.tr(" §c[锁定]", " §c[LOCKED]")
        } else {
            ""
        };
        lines.push(format!(
            "§8• §f{} §7| §e{} {} §7| §a{} §7| §f{} §8({}){}",
            e.replay_id, kind_str, e.mode, e.map_name, dur, e.recorded_at_iso, lock_badge
        ));
    }
    lines.push(
        lang.tr(
            "§7使用 §f/replay watch <编号> §7观看回放，或输入 §f/replay §7打开图形菜单。",
            "§7Use §f/replay watch <id> §7to watch, or §f/replay §7to open the GUI.",
        )
        .to_string(),
    );
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

pub fn format_help(lang: ServerLanguage, show_admin: bool) -> ChatComponent {
    if lang.is_en() {
        let mut s = String::from(
            "§b§l=== Replay Commands ===\n\
             §e/replay §7(or §e/replay gui§7) - Open replay browser GUI\n\
             §e/replay list [player] §7- List recent replays\n\
             §e/replay watch <id> §7- Watch a replay in live 3D world\n\
             §e/replay info <id> §7- Inspect replay metadata\n\
             §e/replay leave §7- Exit replay playback and return to lobby",
        );
        if show_admin {
            s.push_str("\n§e/replay lock <id> [reason] §7- Permanently lock replay against pruning");
        }
        ChatComponent::from_legacy_str(&s)
    } else {
        let mut s = String::from(
            "§b§l=== 对局回放指令帮助 ===\n\
             §e/replay §7(或 §e/replay gui§7) - 打开回放浏览图形界面\n\
             §e/replay list [玩家] §7- 查看近期回放列表\n\
             §e/replay watch <编号> §7- 进入实时世界观看指定回放\n\
             §e/replay info <编号> §7- 查看指定回放的详细信息\n\
             §e/replay leave §7- 退出回放观看并返回大厅",
        );
        if show_admin {
            s.push_str("\n§e/replay lock <编号> [原因] §7- 永久锁定指定回放防止自动清理");
        }
        ChatComponent::from_legacy_str(&s)
    }
}
