//! Bilingual (Simplified Chinese / English) message formatting for `a05777mc-moderation`.

use crate::duration::{format_duration_opt, format_duration_secs, format_remaining_duration};
use crate::storage::{
    MuteRecord, PlayerHistorySnapshot, PunishmentKind, ReportRecord, ReportStatus, TempBanRecord,
};
use a05777mc_plugin::BanSnapshot;
use a05777mc_types::{ChatColor, ChatComponent, ClickEvent, HoverEvent, ServerLanguage};
use chrono::DateTime;

/// Chat message prefix localized by server language.
pub fn prefix(lang: ServerLanguage) -> &'static str {
    lang.tr("§c[风纪] §r", "§c[Moderation] §r")
}

/// Formats a prefixed bilingual [`ChatComponent`] from legacy `§`-coded `zh`/`en` strings.
pub fn msg(lang: ServerLanguage, zh: impl AsRef<str>, en: impl AsRef<str>) -> ChatComponent {
    let body = if lang.is_en() {
        en.as_ref()
    } else {
        zh.as_ref()
    };
    ChatComponent::from_legacy_str(&format!("{}{}", prefix(lang), body))
}

/// Strips Minecraft legacy `§` formatting sequences (e.g., `§c`, `§l`, `§k`, `§r`, `§x`) and any
/// stray `§` characters from untrusted user-supplied text so players cannot inject fake chat
/// colors or formatting into staff alerts, kick screens, or punishment listings.
pub fn strip_legacy_formatting(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '§' {
            if let Some(&next) = chars.peek() {
                if matches!(
                    next,
                    '0'..='9'
                        | 'a'..='f'
                        | 'A'..='F'
                        | 'k'..='o'
                        | 'K'..='O'
                        | 'r'
                        | 'R'
                        | 'x'
                        | 'X'
                ) {
                    chars.next();
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Formats a Unix timestamp (seconds) into `"YYYY-MM-DD HH:MM UTC"`.
pub fn format_timestamp_utc(unix_secs: i64) -> String {
    DateTime::from_timestamp(unix_secs, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| format!("{unix_secs}s"))
}

pub fn err_auth_locked(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c请先完成账号登录再使用此功能。",
        "§cPlease log in before using this feature.",
    )
}

pub fn err_player_only(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c该指令仅限玩家执行。",
        "§cThis command can only be executed by a player.",
    )
}

// ---- Mute Messages ----

pub fn mute_applied_sender(
    lang: ServerLanguage,
    target: &str,
    duration_secs: Option<u64>,
    reason: &str,
) -> ChatComponent {
    let dur = format_duration_opt(duration_secs, lang);
    let reason = strip_legacy_formatting(reason);
    msg(
        lang,
        format!("§a已禁言 §f{target} §7(时长: §e{dur}§7，原因: §f{reason}§7)。"),
        format!("§aMuted §f{target} §7(Duration: §e{dur}§7, Reason: §f{reason}§7)."),
    )
}

pub fn mute_applied_target(
    lang: ServerLanguage,
    expires_unix_secs: Option<i64>,
    now_unix_secs: i64,
    reason: &str,
    issued_by: &str,
) -> ChatComponent {
    let rem = format_remaining_duration(expires_unix_secs, now_unix_secs, lang);
    let reason = strip_legacy_formatting(reason);
    msg(
        lang,
        format!("§c你已被 §e{issued_by} §c禁言！剩余时长：§e{rem} §7| 原因：§f{reason}"),
        format!("§cYou have been muted by §e{issued_by}§c! Remaining: §e{rem} §7| Reason: §f{reason}"),
    )
}

pub fn chat_blocked_muted(
    lang: ServerLanguage,
    expires_unix_secs: Option<i64>,
    now_unix_secs: i64,
    reason: &str,
) -> ChatComponent {
    let rem = format_remaining_duration(expires_unix_secs, now_unix_secs, lang);
    let reason = strip_legacy_formatting(reason);
    msg(
        lang,
        format!("§c你正处于禁言状态，无法发言！剩余时长：§e{rem} §7| 原因：§f{reason}"),
        format!("§cYou are muted and cannot chat! Remaining: §e{rem} §7| Reason: §f{reason}"),
    )
}

pub fn unmute_applied_sender(lang: ServerLanguage, target: &str) -> ChatComponent {
    msg(
        lang,
        format!("§a已解除 §f{target} §a的禁言。"),
        format!("§aUnmuted §f{target}§a."),
    )
}

pub fn unmute_applied_target(lang: ServerLanguage, actor: &str) -> ChatComponent {
    msg(
        lang,
        format!("§a你的禁言已被 §e{actor} §a解除，现在可以正常发言了。"),
        format!("§aYou have been unmuted by §e{actor}§a."),
    )
}

pub fn err_not_muted(lang: ServerLanguage, target: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c玩家 §f{target} §c当前未被禁言。"),
        format!("§cPlayer §f{target} §cis not currently muted."),
    )
}

pub fn format_mute_list(
    lang: ServerLanguage,
    mutes: &[MuteRecord],
    now_unix_secs: i64,
) -> ChatComponent {
    let header = if lang.is_en() {
        format!("§c§l=== Active Mutes ({}) ===", mutes.len())
    } else {
        format!("§c§l=== 当前禁言列表 ({}) ===", mutes.len())
    };
    let mut lines = vec![header];
    if mutes.is_empty() {
        lines.push(
            lang.tr("§7当前没有被禁言的玩家。", "§7No active mutes.")
                .to_string(),
        );
    } else {
        for m in mutes {
            let rem = format_remaining_duration(m.expires_unix_secs, now_unix_secs, lang);
            let reason = strip_legacy_formatting(&m.reason);
            if lang.is_en() {
                lines.push(format!(
                    "§e{} §7| Remaining: §f{} §7| By: §b{} §7| Reason: §f{}",
                    m.username, rem, m.issued_by, reason
                ));
            } else {
                lines.push(format!(
                    "§e{} §7| 剩余: §f{} §7| 操作者: §b{} §7| 原因: §f{}",
                    m.username, rem, m.issued_by, reason
                ));
            }
        }
    }
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

// ---- TempBan Messages ----

pub fn tempban_kick_screen(
    lang: ServerLanguage,
    ban: &BanSnapshot,
    now_unix_secs: i64,
) -> ChatComponent {
    let rem = format_remaining_duration(ban.expires_unix_secs, now_unix_secs, lang);
    let reason = strip_legacy_formatting(&ban.reason);
    let text = if lang.is_en() {
        format!(
            "§c§lYou are temporarily banned from this server!\n\n\
             §7Reason: §f{}\n\
             §7Remaining: §e{}\n\
             §7Issued by: §b{}",
            reason, rem, ban.issued_by
        )
    } else {
        format!(
            "§c§l你已被服务器临时封禁！\n\n\
             §7封禁原因：§f{}\n\
             §7剩余时长：§e{}\n\
             §7执行管理员：§b{}",
            reason, rem, ban.issued_by
        )
    };
    ChatComponent::from_legacy_str(&text)
}

pub fn tempban_applied_sender(
    lang: ServerLanguage,
    target: &str,
    duration_secs: u64,
    reason: &str,
) -> ChatComponent {
    let dur = format_duration_secs(duration_secs, lang);
    let reason = strip_legacy_formatting(reason);
    msg(
        lang,
        format!("§a已临时封禁 §f{target} §7(时长: §e{dur}§7，原因: §f{reason}§7)。"),
        format!("§aTemporarily banned §f{target} §7(Duration: §e{dur}§7, Reason: §f{reason}§7)."),
    )
}

pub fn err_invalid_tempban_duration(lang: ServerLanguage, raw: &str) -> ChatComponent {
    msg(
        lang,
        format!(
            "§c无效的临时封禁时长 “§f{raw}§c”。示例：30m、2h、7d、1d12h30m（永久封禁请使用 /ban）。"
        ),
        format!(
            "§cInvalid tempban duration '{raw}'. Examples: 30m, 2h, 7d, 1d12h30m (use /ban for permanent bans)."
        ),
    )
}

pub fn untempban_applied_sender(lang: ServerLanguage, target: &str) -> ChatComponent {
    msg(
        lang,
        format!("§a已解除 §f{target} §a的临时封禁。"),
        format!("§aRemoved temporary ban for §f{target}§a."),
    )
}

pub fn err_not_tempbanned(lang: ServerLanguage, target: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c未找到玩家 §f{target} §c的生效临时封禁记录。"),
        format!("§cNo active temporary ban found for §f{target}§c."),
    )
}

pub fn format_tempban_list(
    lang: ServerLanguage,
    bans: &[TempBanRecord],
    now_unix_secs: i64,
) -> ChatComponent {
    let header = if lang.is_en() {
        format!("§c§l=== Active Temporary Bans ({}) ===", bans.len())
    } else {
        format!("§c§l=== 当前临时封禁列表 ({}) ===", bans.len())
    };
    let mut lines = vec![header];
    if bans.is_empty() {
        lines.push(
            lang.tr("§7当前没有生效中的临时封禁。", "§7No active temporary bans.")
                .to_string(),
        );
    } else {
        for b in bans {
            let rem = format_remaining_duration(b.expires_unix_secs, now_unix_secs, lang);
            let target = b.display_target();
            let reason = strip_legacy_formatting(&b.reason);
            if lang.is_en() {
                lines.push(format!(
                    "§e{target} §7| Remaining: §f{rem} §7| By: §b{} §7| Reason: §f{}",
                    b.issued_by, reason
                ));
            } else {
                lines.push(format!(
                    "§e{target} §7| 剩余: §f{rem} §7| 操作者: §b{} §7| 原因: §f{}",
                    b.issued_by, reason
                ));
            }
        }
    }
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

// ---- Punishment & Report History ----

fn punishment_kind_label(kind: PunishmentKind, lang: ServerLanguage) -> &'static str {
    match kind {
        PunishmentKind::Mute => lang.tr("禁言", "MUTE"),
        PunishmentKind::Unmute => lang.tr("解除禁言", "UNMUTE"),
        PunishmentKind::TempBan => lang.tr("临时封禁", "TEMPBAN"),
        PunishmentKind::UnTempBan => lang.tr("解除临封", "UNTEMPBAN"),
    }
}

fn report_status_badge(status: ReportStatus, lang: ServerLanguage) -> &'static str {
    match status {
        ReportStatus::Open => lang.tr("§c[待处理]", "§c[OPEN]"),
        ReportStatus::Claimed => lang.tr("§e[处理中]", "§e[CLAIMED]"),
        ReportStatus::Closed => lang.tr("§a[已结案]", "§a[CLOSED]"),
    }
}

pub fn format_player_history(
    lang: ServerLanguage,
    snap: &PlayerHistorySnapshot,
    now_unix_secs: i64,
) -> ChatComponent {
    let mut lines = Vec::new();
    if lang.is_en() {
        lines.push(format!("§6§l=== Moderation History: {} ===", snap.display_name));
    } else {
        lines.push(format!("§6§l=== 风纪历史记录：{} ===", snap.display_name));
    }

    // Active status summary
    if let Some(ref m) = snap.active_mute {
        let rem = format_remaining_duration(m.expires_unix_secs, now_unix_secs, lang);
        let reason = strip_legacy_formatting(&m.reason);
        lines.push(if lang.is_en() {
            format!(
                "§cActive Mute: §e{rem} §7(By §b{}§7, Reason: §f{}§7)",
                m.issued_by, reason
            )
        } else {
            format!(
                "§c当前禁言中：§e{rem} §7(操作者 §b{}§7，原因：§f{}§7)",
                m.issued_by, reason
            )
        });
    } else {
        lines.push(
            lang.tr("§7当前禁言状态：§a无", "§7Active Mute: §aNone")
                .to_string(),
        );
    }

    if let Some(ref b) = snap.active_tempban {
        let rem = format_remaining_duration(b.expires_unix_secs, now_unix_secs, lang);
        let reason = strip_legacy_formatting(&b.reason);
        lines.push(if lang.is_en() {
            format!(
                "§cActive TempBan: §e{rem} §7(By §b{}§7, Reason: §f{}§7)",
                b.issued_by, reason
            )
        } else {
            format!(
                "§c当前临时封禁中：§e{rem} §7(操作者 §b{}§7，原因：§f{}§7)",
                b.issued_by, reason
            )
        });
    } else {
        lines.push(
            lang.tr("§7当前临封状态：§a无", "§7Active TempBan: §aNone")
                .to_string(),
        );
    }

    // Past punishments
    lines.push(if lang.is_en() {
        format!("§ePunishments ({}):", snap.punishments.len())
    } else {
        format!("§e处罚记录 ({})：", snap.punishments.len())
    });
    if snap.punishments.is_empty() {
        lines.push(lang.tr("§7  暂无处罚记录。", "§7  None.").to_string());
    } else {
        for p in snap.punishments.iter().take(15) {
            let ts = format_timestamp_utc(p.created_unix_secs);
            let kind = punishment_kind_label(p.kind, lang);
            let reason = strip_legacy_formatting(&p.reason);
            let dur_part = match p.kind {
                PunishmentKind::Mute | PunishmentKind::TempBan => {
                    format!(" [{}]", format_duration_opt(p.duration_secs, lang))
                }
                PunishmentKind::Unmute | PunishmentKind::UnTempBan => String::new(),
            };
            lines.push(if lang.is_en() {
                format!(
                    "§7  [{ts}] §f{kind}{dur_part} §7by §b{} §7- §f{}",
                    p.issued_by, reason
                )
            } else {
                format!(
                    "§7  [{ts}] §f{kind}{dur_part} §7操作者 §b{} §7- §f{}",
                    p.issued_by, reason
                )
            });
        }
    }

    // Reports received
    lines.push(if lang.is_en() {
        format!("§eReports Received ({}):", snap.reports_received.len())
    } else {
        format!("§e被举报记录 ({})：", snap.reports_received.len())
    });
    if snap.reports_received.is_empty() {
        lines.push(lang.tr("§7  无被举报记录。", "§7  None.").to_string());
    } else {
        for r in snap.reports_received.iter().take(10) {
            let ts = format_timestamp_utc(r.created_unix_secs);
            let badge = report_status_badge(r.status, lang);
            let reason = strip_legacy_formatting(&r.reason);
            let replay_badge = r
                .replay_id
                .as_deref()
                .map(|rid| format!(" §d[Replay:{rid}]"))
                .unwrap_or_default();
            let note = r
                .resolution_note
                .as_deref()
                .map(strip_legacy_formatting)
                .filter(|n| !n.is_empty())
                .map(|n| format!(" §7({n})"))
                .unwrap_or_default();
            lines.push(if lang.is_en() {
                format!(
                    "§7  #{} {badge} §7[{ts}] by §f{} §7- §f{}{replay_badge}{note}",
                    r.id, r.reporter_name, reason
                )
            } else {
                format!(
                    "§7  #{} {badge} §7[{ts}] 举报人 §f{} §7- §f{}{replay_badge}{note}",
                    r.id, r.reporter_name, reason
                )
            });
        }
    }

    // Reports submitted
    lines.push(if lang.is_en() {
        format!("§eReports Submitted ({}):", snap.reports_submitted.len())
    } else {
        format!("§e提交的举报 ({})：", snap.reports_submitted.len())
    });
    if snap.reports_submitted.is_empty() {
        lines.push(lang.tr("§7  无提交举报记录。", "§7  None.").to_string());
    } else {
        for r in snap.reports_submitted.iter().take(10) {
            let ts = format_timestamp_utc(r.created_unix_secs);
            let badge = report_status_badge(r.status, lang);
            let reason = strip_legacy_formatting(&r.reason);
            lines.push(if lang.is_en() {
                format!(
                    "§7  #{} {badge} §7[{ts}] target §f{} §7- §f{}",
                    r.id, r.target_name, reason
                )
            } else {
                format!(
                    "§7  #{} {badge} §7[{ts}] 目标 §f{} §7- §f{}",
                    r.id, r.target_name, reason
                )
            });
        }
    }

    ChatComponent::from_legacy_str(&lines.join("\n"))
}

// ---- Report & Staff Alert Messages ----

pub fn err_self_report(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你不能举报自己。",
        "§cYou cannot report yourself.",
    )
}

pub fn err_report_cooldown(lang: ServerLanguage, remaining_secs: u64) -> ChatComponent {
    let rem = format_duration_secs(remaining_secs.max(1), lang);
    msg(
        lang,
        format!("§c举报冷却中，请在 §e{rem} §c后再试。"),
        format!("§cReport cooldown active. Please wait §e{rem} §cbefore reporting again."),
    )
}

pub fn err_report_target_not_found(lang: ServerLanguage, target: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c玩家 §f{target} §c当前不在线且近期未在本服出现，无法举报。"),
        format!("§cPlayer §f{target} §cis not online or recently seen on this server."),
    )
}

pub fn report_submitted_reporter(lang: ServerLanguage, report: &ReportRecord) -> ChatComponent {
    let reason = strip_legacy_formatting(&report.reason);
    if let Some(ref replay_id) = report.replay_id {
        msg(
            lang,
            format!(
                "§a已提交举报 §e#{} §a（对象：§f{}§a，原因：§f{}§a），已自动锁定关联录像 §d{}§a，感谢你的反馈！",
                report.id, report.target_name, reason, replay_id
            ),
            format!(
                "§aSubmitted report §e#{} §aagainst §f{} §a(Reason: §f{}§a). Match replay §d{} §ahas been auto-locked!",
                report.id, report.target_name, reason, replay_id
            ),
        )
    } else {
        msg(
            lang,
            format!(
                "§a已提交举报 §e#{} §a（对象：§f{}§a，原因：§f{}§a），在线管理员已收到通知，感谢你的反馈！",
                report.id, report.target_name, reason
            ),
            format!(
                "§aSubmitted report §e#{} §aagainst §f{} §a(Reason: §f{}§a). Online staff have been notified!",
                report.id, report.target_name, reason
            ),
        )
    }
}

/// Builds a rich real-time staff alert with clickable `[Claim]` and optional `[Watch]` actions.
pub fn report_staff_alert(lang: ServerLanguage, report: &ReportRecord) -> ChatComponent {
    let clean_reason = strip_legacy_formatting(&report.reason);
    let replay_text = match report.replay_id.as_deref() {
        Some(rid) => {
            if lang.is_en() {
                format!(" §7| §dReplay: §f{rid}")
            } else {
                format!(" §7| §d录像: §f{rid}")
            }
        }
        None => String::new(),
    };

    let header_str = if lang.is_en() {
        format!(
            "{}§e[Report #{}] §c{} §7reported by §f{} §7in §b{} §7- ",
            prefix(lang),
            report.id,
            report.target_name,
            report.reporter_name,
            report.world,
        )
    } else {
        format!(
            "{}§e[举报 #{}] §c{} §7被 §f{} §7举报（世界：§b{}§7）§7- ",
            prefix(lang),
            report.id,
            report.target_name,
            report.reporter_name,
            report.world,
        )
    };

    let mut root = ChatComponent::from_legacy_str(&header_str)
        .extra(ChatComponent::text(clean_reason).color(ChatColor::White));
    if !replay_text.is_empty() {
        root = root.extra(ChatComponent::from_legacy_str(&replay_text));
    }
    root = root.extra(ChatComponent::text(" "));

    let claim_btn = ChatComponent::text(lang.tr("[认领]", "[Claim]"))
        .color(ChatColor::Green)
        .bold(true)
        .click_event(ClickEvent::run_command(format!("/reports claim {}", report.id)))
        .hover_event(HoverEvent::show_text_str(lang.tr(
            "点击认领此举报",
            "Click to claim this report",
        )));
    root = root.extra(claim_btn);

    if let Some(ref rid) = report.replay_id {
        root = root.extra(ChatComponent::text(" "));
        let watch_btn = ChatComponent::text(lang.tr("[观看录像]", "[Watch]"))
            .color(ChatColor::LightPurple)
            .bold(true)
            .click_event(ClickEvent::run_command(format!("/reports watch {}", report.id)))
            .hover_event(HoverEvent::show_text_str(if lang.is_en() {
                format!("Click to watch replay {rid}")
            } else {
                format!("点击观看关联录像 {rid}")
            }));
        root = root.extra(watch_btn);
    }

    root
}

pub fn format_reports_list(
    lang: ServerLanguage,
    open_only: bool,
    reports: &[ReportRecord],
) -> ChatComponent {
    let header = match (lang.is_en(), open_only) {
        (true, true) => format!("§6§l=== Open Reports ({}) ===", reports.len()),
        (true, false) => format!("§6§l=== All Reports ({}) ===", reports.len()),
        (false, true) => format!("§6§l=== 待处理举报列表 ({}) ===", reports.len()),
        (false, false) => format!("§6§l=== 全部举报列表 ({}) ===", reports.len()),
    };
    let mut lines = vec![header];
    if reports.is_empty() {
        lines.push(
            lang.tr("§7当前没有符合条件的举报。", "§7No reports found.")
                .to_string(),
        );
    } else {
        for r in reports.iter().take(20) {
            let badge = report_status_badge(r.status, lang);
            let replay_badge = r
                .replay_id
                .as_deref()
                .map(|rid| format!(" §d[Replay:{rid}]"))
                .unwrap_or_default();
            let handler_part = r
                .handled_by
                .as_deref()
                .map(|h| {
                    if lang.is_en() {
                        format!(" §7(Staff: §b{h}§7)")
                    } else {
                        format!(" §7(处理人: §b{h}§7)")
                    }
                })
                .unwrap_or_default();
            let reason = strip_legacy_formatting(&r.reason);
            let note_part = r
                .resolution_note
                .as_deref()
                .map(strip_legacy_formatting)
                .filter(|n| !n.is_empty())
                .map(|n| format!(" §7- §a{n}"))
                .unwrap_or_default();
            if lang.is_en() {
                lines.push(format!(
                    "§e#{} {badge} §c{} §7by §f{} §7({}) §f{}{replay_badge}{handler_part}{note_part}",
                    r.id, r.target_name, r.reporter_name, r.world, reason
                ));
            } else {
                lines.push(format!(
                    "§e#{} {badge} §c{} §7举报人 §f{} §7({}) §f{}{replay_badge}{handler_part}{note_part}",
                    r.id, r.target_name, r.reporter_name, r.world, reason
                ));
            }
        }
    }
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

pub fn report_claimed(lang: ServerLanguage, report: &ReportRecord) -> ChatComponent {
    let staff = report.handled_by.as_deref().unwrap_or("Staff");
    msg(
        lang,
        format!(
            "§a已认领举报 §e#{} §7(被举报者: §c{}§7，认领人: §b{staff}§7)。",
            report.id, report.target_name
        ),
        format!(
            "§aClaimed report §e#{} §7(Target: §c{}§7, Staff: §b{staff}§7).",
            report.id, report.target_name
        ),
    )
}

pub fn report_closed(lang: ServerLanguage, report: &ReportRecord) -> ChatComponent {
    let note_suffix = report
        .resolution_note
        .as_deref()
        .map(strip_legacy_formatting)
        .filter(|n| !n.is_empty())
        .map(|n| {
            if lang.is_en() {
                format!(" §7(Note: §f{n}§7)")
            } else {
                format!(" §7(备注: §f{n}§7)")
            }
        })
        .unwrap_or_default();
    msg(
        lang,
        format!("§a已关闭举报 §e#{}{note_suffix}§a。", report.id),
        format!("§aClosed report §e#{}{note_suffix}§a.", report.id),
    )
}

pub fn report_watch_started(lang: ServerLanguage, id: u64, replay_id: &str) -> ChatComponent {
    msg(
        lang,
        format!("§a正在打开举报 §e#{id} §a关联的回放录像 §d{replay_id}§a..."),
        format!("§aStarting replay playback §d{replay_id} §afor report §e#{id}§a..."),
    )
}

pub fn err_report_not_found(lang: ServerLanguage, id: u64) -> ChatComponent {
    msg(
        lang,
        format!("§c未找到编号为 §e#{id} §c的举报记录。"),
        format!("§cReport §e#{id} §cwas not found."),
    )
}

pub fn err_report_already_closed(lang: ServerLanguage, id: u64) -> ChatComponent {
    msg(
        lang,
        format!("§e举报 §f#{id} §e已经处于结案状态。"),
        format!("§eReport §f#{id} §eis already closed."),
    )
}

pub fn err_report_no_replay(lang: ServerLanguage, id: u64) -> ChatComponent {
    msg(
        lang,
        format!("§c举报 §e#{id} §c没有关联的回放录像。"),
        format!("§cReport §e#{id} §chas no attached replay."),
    )
}

pub fn err_replay_unavailable(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c回放系统（ReplayApi）当前未启用或不可用。",
        "§cReplay playback service (ReplayApi) is not available.",
    )
}

pub fn err_report_watch_failed(lang: ServerLanguage, id: u64, err: &str) -> ChatComponent {
    msg(
        lang,
        format!("§c无法播放举报 §e#{id} §c的录像：{err}"),
        format!("§cFailed to start replay for report §e#{id}§c: {err}"),
    )
}
