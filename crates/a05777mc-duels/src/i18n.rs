//! Bilingual (Simplified Chinese / English) message formatting for `a05777mc-duels`.
//!
//! Strictly avoids mentioning internal rating/ELO/MMR/matchmaking terms on any player-facing surface.

use crate::kit::{DuelMode, QueueKey};
use crate::stats::{LeaderboardRow, PlayerDuelStats};
use a05777mc_types::{ChatColor, ChatComponent, ClickEvent, HoverEvent, ServerLanguage};

pub fn prefix(lang: ServerLanguage) -> &'static str {
    lang.tr("§6[决斗] §r", "§6[Duels] §r")
}

pub fn msg(lang: ServerLanguage, zh: impl AsRef<str>, en: impl AsRef<str>) -> ChatComponent {
    let body = if lang.is_en() {
        en.as_ref()
    } else {
        zh.as_ref()
    };
    ChatComponent::from_legacy_str(&format!("{}{}", prefix(lang), body))
}

pub fn err_auth_locked(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c请先完成账号登录再使用决斗功能。",
        "§cPlease log in before using Duels.",
    )
}

pub fn err_logout_blocked(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c对局进行中无法执行退出登录或注销指令。",
        "§cYou cannot log out or unregister during an active duel.",
    )
}

pub fn err_in_bedwars(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前正在起床战争对局中，请先离开后再使用决斗。",
        "§cYou are currently in a BedWars match. Leave it before joining Duels.",
    )
}

pub fn err_target_in_bedwars(lang: ServerLanguage, name: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c玩家 {name} 正在起床战争对局中。"),
        format!("§c{name} is currently in a BedWars match."),
    )
}

pub fn err_in_skywars(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前正在空岛战争对局中，请先离开后再使用决斗。",
        "§cYou are currently in a SkyWars match. Leave it before joining Duels.",
    )
}

pub fn err_target_in_skywars(lang: ServerLanguage, name: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c玩家 {name} 正在空岛战争对局中。"),
        format!("§c{name} is currently in a SkyWars match."),
    )
}

pub fn err_watching_replay(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前正在观看回放，请先退出回放后再使用决斗功能。",
        "§cYou are currently watching a replay. Exit the replay before using Duels.",
    )
}

pub fn err_target_watching_replay(lang: ServerLanguage, name: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c玩家 {name} 当前正在观看回放。"),
        format!("§c{name} is currently watching a replay."),
    )
}

pub fn err_bedwars_blocked_in_duel(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你正在决斗对局中，无法加入起床战争。",
        "§cYou cannot join BedWars while in an active duel.",
    )
}

pub fn info_dequeued_for_bedwars(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§e你已加入起床战争，已自动退出决斗排队。",
        "§eYou joined BedWars and were removed from the Duels queue.",
    )
}

pub fn err_already_in_duel(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前已经在决斗对局中。",
        "§cYou are already in a duel.",
    )
}

pub fn err_console_only_stats(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c该指令仅限玩家执行。",
        "§cThis command can only be executed by a player.",
    )
}

pub fn err_unknown_mode(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c未知模式。可用模式：classic, nodebuff, builduhc, boxing, bow, op, combo",
        "§cUnknown mode. Available: classic, nodebuff, builduhc, boxing, bow, op, combo",
    )
}

pub fn err_party_only_leader(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你在队伍中，请由队长加入排队。",
        "§cOnly the party leader can queue for Duels.",
    )
}

pub fn err_party_size_for_1v1(lang: ServerLanguage, count: usize) -> ChatComponent {
    msg(
        lang,
        format!("§c当前队伍有 {count} 人，无法排队 1v1，请改选 2v2 或使用队伍内战。"),
        format!("§cYour party has {count} players — queue 2v2 or start a party duel instead."),
    )
}

pub fn err_party_size_for_2v2(lang: ServerLanguage, count: usize) -> ChatComponent {
    msg(
        lang,
        format!("§c2v2 组队排队需要恰好 2 名队员（当前 {count} 人）。"),
        format!("§c2v2 party queue requires exactly 2 party members (currently {count})."),
    )
}

pub fn info_queued(
    lang: ServerLanguage,
    key: QueueKey,
    current: usize,
    needed: usize,
) -> ChatComponent {
    let label = key.display_label(lang);
    let prefix_text = if lang.is_en() {
        format!("§6[Duels] §aJoined §e{label} §aqueue §7({current}/{needed}) ")
    } else {
        format!("§6[决斗] §a已加入 §e{label} §a排队 §7({current}/{needed}) ")
    };
    let cancel_btn = ChatComponent::text(lang.tr("[取消排队]", "[Leave Queue]"))
        .color(ChatColor::Red)
        .bold(true)
        .click_event(ClickEvent::run_command("/duel leave"))
        .hover_event(HoverEvent::show_text(ChatComponent::from_legacy_str(
            lang.tr(
                "§c点击立即退出排队\n§7也可右键快捷栏第 8 格红床取消",
                "§cClick to leave the queue\n§7Or right-click the Red Bed in slot 8",
            ),
        )));
    ChatComponent::from_legacy_str(&prefix_text).extra(cancel_btn)
}

pub fn info_left_queue(lang: ServerLanguage, key: QueueKey) -> ChatComponent {
    let label = key.display_label(lang);
    msg(
        lang,
        format!("§e已退出 §f{label} §e排队。"),
        format!("§eLeft the §f{label} §equeue."),
    )
}

pub fn info_teammate_cancelled_queue(
    lang: ServerLanguage,
    leaver_name: &str,
    key: QueueKey,
) -> ChatComponent {
    let label = key.display_label(lang);
    msg(
        lang,
        format!("§e队员 §f{leaver_name} §e取消了 §f{label} §e排队。"),
        format!("§e{leaver_name} cancelled the §f{label} §equeue."),
    )
}

pub fn format_queue_action_bar(
    lang: ServerLanguage,
    key: QueueKey,
    current: usize,
    needed: usize,
    elapsed_secs: u64,
) -> ChatComponent {
    let label = key.display_label(lang);
    let mins = elapsed_secs / 60;
    let secs = elapsed_secs % 60;
    if lang.is_en() {
        ChatComponent::from_legacy_str(&format!(
            "§eQueued: §b{label} §7({current}/{needed}) §8| §f{mins:02}:{secs:02} §8| §cRight-click Red Bed to leave"
        ))
    } else {
        ChatComponent::from_legacy_str(&format!(
            "§e正在排队：§b{label} §7({current}/{needed}) §8| §f{mins:02}:{secs:02} §8| §c右键红床取消"
        ))
    }
}

pub fn err_not_in_queue_or_duel(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前不在排队或决斗对局中。",
        "§cYou are not in a queue or duel.",
    )
}

pub fn info_challenge_sent(
    lang: ServerLanguage,
    target: &str,
    mode: DuelMode,
    timeout_secs: u64,
) -> ChatComponent {
    let m = mode.display_name(lang);
    msg(
        lang,
        format!("§a已向 §f{target} §a发送 §e{m} 1v1 §a决斗邀请（{timeout_secs}秒内有效）。"),
        format!("§aSent a §e{m} 1v1 §aduel request to §f{target} §a(expires in {timeout_secs}s)."),
    )
}

pub fn info_challenge_received(lang: ServerLanguage, sender: &str, mode: DuelMode) -> ChatComponent {
    let m = mode.display_name(lang);
    msg(
        lang,
        format!("§e{sender} §f向你发起了 §b{m} 1v1 §f决斗邀请！输入 §a/duel accept {sender} §f接受，或 §c/duel decline {sender} §f拒绝。"),
        format!("§e{sender} §fchallenged you to a §b{m} 1v1 §fduel! Run §a/duel accept {sender} §for §c/duel decline {sender}§f."),
    )
}

pub fn info_challenge_expired_sender(lang: ServerLanguage, target: &str) -> ChatComponent {
    msg(
        lang,
        format!("§7你发送给 §f{target} §7的决斗邀请已过期。"),
        format!("§7Your duel request to §f{target} §7has expired."),
    )
}

pub fn info_challenge_declined_sender(lang: ServerLanguage, target: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c{target} 拒绝了你的决斗邀请。"),
        format!("§c{target} declined your duel request."),
    )
}

pub fn info_challenge_declined_target(lang: ServerLanguage, sender: &str) -> ChatComponent {
    msg(
        lang,
        format!("§e你已拒绝 §f{sender} §e的决斗邀请。"),
        format!("§eDeclined §f{sender}§e's duel request."),
    )
}

pub fn pearl_cooldown_bar(lang: ServerLanguage, remaining_ticks: u32) -> ChatComponent {
    let secs = f64::from(remaining_ticks) / 20.0;
    if lang.is_en() {
        ChatComponent::from_legacy_str(&format!("§cEnder Pearl cooldown: §f{secs:.1}s"))
    } else {
        ChatComponent::from_legacy_str(&format!("§c末影珍珠冷却：§f{secs:.1}秒"))
    }
}

pub fn pearl_ready_bar(lang: ServerLanguage) -> ChatComponent {
    ChatComponent::from_legacy_str(lang.tr("§a末影珍珠已就绪", "§aEnder Pearl ready"))
}

pub fn bow_hit_health_indicator(
    lang: ServerLanguage,
    target_name: &str,
    remaining_hp: f32,
) -> ChatComponent {
    if lang.is_en() {
        ChatComponent::from_legacy_str(&format!(
            "§e{target_name} §7is at §c{remaining_hp:.1} ❤"
        ))
    } else {
        ChatComponent::from_legacy_str(&format!(
            "§e{target_name} §7剩余生命：§c{remaining_hp:.1} ❤"
        ))
    }
}

pub fn format_stats_message(lang: ServerLanguage, stats: &PlayerDuelStats) -> ChatComponent {
    let mut lines = Vec::with_capacity(DuelMode::ALL.len() + 2);
    if lang.is_en() {
        lines.push(format!("§6§l=== Duels Stats: {} ===", stats.username));
        for mode in DuelMode::ALL {
            let m = stats.for_mode(mode);
            lines.push(format!(
                "§e{}§7: §a{}W§7/§c{}L §7(WLR {:.2}) §8| §7Streak §d{} §7(Best {})",
                mode.short_name(),
                m.wins,
                m.losses,
                m.wlr(),
                m.streak,
                m.best_streak
            ));
        }
    } else {
        lines.push(format!("§6§l=== 决斗战绩：{} ===", stats.username));
        for mode in DuelMode::ALL {
            let m = stats.for_mode(mode);
            lines.push(format!(
                "§e{}§7：§a{}胜§7/§c{}负 §7(胜率 {:.2}) §8| §7连胜 §d{} §7(最高 {})",
                mode.display_name(lang),
                m.wins,
                m.losses,
                m.wlr(),
                m.streak,
                m.best_streak
            ));
        }
    }
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

pub fn format_top_message(
    lang: ServerLanguage,
    mode: DuelMode,
    rows: &[LeaderboardRow],
) -> ChatComponent {
    let header = if lang.is_en() {
        format!(
            "§6§l=== Duels Top {} ({}) ===",
            rows.len().max(10),
            mode.short_name()
        )
    } else {
        format!("§6§l=== 决斗排行榜（{}） ===", mode.display_name(lang))
    };
    let mut lines = vec![header];
    if rows.is_empty() {
        lines.push(
            lang.tr("§7暂无对局记录。", "§7No matches recorded yet.")
                .to_string(),
        );
    } else {
        for r in rows {
            if lang.is_en() {
                lines.push(format!(
                    "§e#{} §f{} §8- §a{}W§7/§c{}L §7(Best Streak {})",
                    r.rank, r.username, r.wins, r.losses, r.best_streak
                ));
            } else {
                lines.push(format!(
                    "§e#{} §f{} §8- §a{}胜§7/§c{}负 §7(最高连胜 {})",
                    r.rank, r.username, r.wins, r.losses, r.best_streak
                ));
            }
        }
    }
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

pub fn format_help_message(lang: ServerLanguage) -> ChatComponent {
    let text = if lang.is_en() {
        "§6§l=== Duels Commands ===\n\
         §e/duel §7- Open the Duels mode selector GUI\n\
         §e/duel queue <mode> [1v1|2v2] §7- Join queue (classic/nodebuff/builduhc/boxing/bow/op/combo)\n\
         §e/duel kit [mode] §7- Customize your kit slot layout\n\
         §e/duel leave §7/ §e/duel cancel §7- Leave queue, spectate, or forfeit match\n\
         §e/duel <player> [mode] §7- Challenge a player (1v1)\n\
         §e/duel accept [player] §7/ §e/duel decline [player]\n\
         §e/duel stats [player] §7- View Duels stats\n\
         §e/duel top [mode] §7- View Duels leaderboard\n\
         §e/duel spectate <player> §7- Spectate an ongoing duel"
    } else {
        "§6§l=== 决斗指令帮助 ===\n\
         §e/duel §7- 打开决斗模式选择菜单\n\
         §e/duel queue <模式> [1v1|2v2] §7- 加入排队 (classic/nodebuff/builduhc/boxing/bow/op/combo)\n\
         §e/duel kit [模式] §7- 自定义各模式装备与快捷栏布局\n\
         §e/duel leave §7/ §e/duel cancel §7- 退出排队、观战或认输\n\
         §e/duel <玩家> [模式] §7- 向玩家发起 1v1 决斗邀请\n\
         §e/duel accept [玩家] §7/ §e/duel decline [玩家]\n\
         §e/duel stats [玩家] §7- 查看决斗战绩\n\
         §e/duel top [模式] §7- 查看决斗排行榜\n\
         §e/duel spectate <玩家> §7- 观战进行中的决斗"
    };
    ChatComponent::from_legacy_str(text)
}

pub fn format_post_match_summary(
    lang: ServerLanguage,
    mode: DuelMode,
    winner_line: &str,
    hits_line: &str,
) -> ChatComponent {
    let mut lines = Vec::new();
    lines.push("§6§m----------------------------------------".to_string());
    lines.push(if lang.is_en() {
        format!("§6§lMatch Summary §7({})", mode.short_name())
    } else {
        format!("§6§l对局结算 §7({})", mode.display_name(lang))
    });
    lines.push(winner_line.to_string());
    lines.push(hits_line.to_string());
    lines.push("§6§m----------------------------------------".to_string());
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

pub fn format_duration_mmss(total_secs: u32) -> String {
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}
