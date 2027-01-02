//! Command handlers and tab completion for `a05777mc-moderation`:
//! `/mute`, `/unmute`, `/mutelist`, `/tempban`, `/untempban`, `/tempbanlist`,
//! `/history`, `/report`, and `/reports`.

use crate::config::{PERM_HISTORY, PERM_MUTE, PERM_STAFF, PERM_TEMPBAN};
use crate::duration::{parse_duration, ParsedDuration};
use crate::i18n;
use crate::runtime::ModerationRuntime;
use crate::storage::ReportOpError;
use a05777mc_plugin::{
    CommandContext, CommandHandler, CommandSender, CommandSpec, PluginContext, ReplayApi,
};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Registers all moderation commands on `ctx`.
pub fn register_all_commands(ctx: &PluginContext, runtime: &Arc<ModerationRuntime>) {
    ctx.register_command(Arc::new(MuteCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(UnmuteCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(MuteListCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(TempBanCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(UnTempBanCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(TempBanListCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(HistoryCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(ReportCommand {
        runtime: Arc::clone(runtime),
    }));
    ctx.register_command(Arc::new(ReportsCommand {
        runtime: Arc::clone(runtime),
    }));
}

fn filter_prefix(candidates: impl IntoIterator<Item = String>, prefix: &str) -> Vec<String> {
    let lower = prefix.to_ascii_lowercase();
    let mut set = BTreeSet::new();
    for c in candidates {
        if c.to_ascii_lowercase().starts_with(&lower) {
            set.insert(c);
        }
    }
    set.into_iter().collect()
}

// ---- /mute ----

/// `/mute <player> [duration] [reason...]`
pub struct MuteCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for MuteCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "mute".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "临时或永久禁言在线或离线玩家",
                    "Mute an online or offline player temporarily or permanently",
                )
                .to_string(),
            usage: "/mute <player> [duration] [reason...]".to_string(),
            permission: Some(PERM_MUTE.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.is_empty() {
            ctx.reply(i18n::msg(
                lang,
                "§e用法：/mute <玩家名|UUID> [时长] [原因...]",
                "§eUsage: /mute <player|uuid> [duration] [reason...]",
            ));
            return Ok(());
        }

        let target = &ctx.args[0];
        let (duration, reason) = self.runtime.parse_mute_args(&ctx.args);
        let record = self.runtime.execute_mute(
            ctx.server.as_ref(),
            target,
            duration,
            reason.as_deref(),
            ctx.sender.name(),
        );
        ctx.reply(i18n::mute_applied_sender(
            lang,
            &record.username,
            duration.as_secs(),
            &record.reason,
        ));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
                let mut names: Vec<String> = ctx
                    .server
                    .online_players()
                    .into_iter()
                    .map(|p| p.username)
                    .collect();
                names.extend(self.runtime.storage.known_usernames());
                filter_prefix(names, prefix)
            }
            2 => filter_prefix(
                ["10m", "30m", "1h", "6h", "1d", "7d", "perm"]
                    .into_iter()
                    .map(str::to_string),
                &ctx.args[1],
            ),
            _ => Vec::new(),
        }
    }
}

// ---- /unmute ----

/// `/unmute <player> [reason...]`
pub struct UnmuteCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for UnmuteCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "unmute".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "解除玩家当前的禁言处罚",
                    "Remove an active mute from a player",
                )
                .to_string(),
            usage: "/unmute <player>".to_string(),
            permission: Some(PERM_MUTE.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(target) = ctx.args.first() else {
            ctx.reply(i18n::msg(
                lang,
                "§e用法：/unmute <玩家名|UUID>",
                "§eUsage: /unmute <player|uuid>",
            ));
            return Ok(());
        };
        let reason = if ctx.args.len() > 1 {
            Some(ctx.args[1..].join(" "))
        } else {
            None
        };
        if let Some(removed) = self.runtime.execute_unmute(
            ctx.server.as_ref(),
            target,
            ctx.sender.name(),
            reason.as_deref(),
        ) {
            ctx.reply(i18n::unmute_applied_sender(lang, &removed.username));
        } else {
            ctx.reply(i18n::err_not_muted(lang, target));
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() <= 1 {
            let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
            let now = self.runtime.now_unix_secs();
            let names = self
                .runtime
                .storage
                .list_active_mutes(now)
                .into_iter()
                .map(|m| m.username);
            filter_prefix(names, prefix)
        } else {
            Vec::new()
        }
    }
}

// ---- /mutelist ----

/// `/mutelist`
pub struct MuteListCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for MuteListCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "mutelist".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "查看当前生效的全部禁言列表",
                    "List all currently active player mutes",
                )
                .to_string(),
            usage: "/mutelist".to_string(),
            permission: Some(PERM_MUTE.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let now = self.runtime.now_unix_secs();
        let mutes = self.runtime.storage.list_active_mutes(now);
        ctx.reply(i18n::format_mute_list(ctx.server.language(), &mutes, now));
        Ok(())
    }
}

// ---- /tempban ----

/// `/tempban <player> <duration> [reason...]`
pub struct TempBanCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for TempBanCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "tempban".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "对玩家执行指定时长的临时封禁",
                    "Temporarily ban a player for a finite duration",
                )
                .to_string(),
            usage: "/tempban <player> <duration> [reason...]".to_string(),
            permission: Some(PERM_TEMPBAN.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.len() < 2 {
            ctx.reply(i18n::msg(
                lang,
                "§e用法：/tempban <玩家名|UUID> <时长> [原因...]",
                "§eUsage: /tempban <player|uuid> <duration> [reason...]",
            ));
            return Ok(());
        }

        let target = &ctx.args[0];
        let duration_raw = &ctx.args[1];
        let duration_secs = match parse_duration(duration_raw) {
            Some(ParsedDuration::Temporary(secs)) => secs,
            Some(ParsedDuration::Permanent) | None => {
                ctx.reply(i18n::err_invalid_tempban_duration(lang, duration_raw));
                return Ok(());
            }
        };

        let reason = if ctx.args.len() > 2 {
            Some(ctx.args[2..].join(" "))
        } else {
            None
        };

        let record = self.runtime.execute_tempban(
            ctx.server.as_ref(),
            target,
            duration_secs,
            reason.as_deref(),
            ctx.sender.name(),
        );
        ctx.reply(i18n::tempban_applied_sender(
            lang,
            &record.display_target(),
            duration_secs,
            &record.reason,
        ));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
                let mut names: Vec<String> = ctx
                    .server
                    .online_players()
                    .into_iter()
                    .map(|p| p.username)
                    .collect();
                names.extend(self.runtime.storage.known_usernames());
                filter_prefix(names, prefix)
            }
            2 => filter_prefix(
                ["30m", "1h", "6h", "1d", "3d", "7d", "30d"]
                    .into_iter()
                    .map(str::to_string),
                &ctx.args[1],
            ),
            _ => Vec::new(),
        }
    }
}

// ---- /untempban ----

/// `/untempban <player>` (aliases: `["pardon-temp"]`)
pub struct UnTempBanCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for UnTempBanCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "untempban".to_string(),
            aliases: vec!["pardon-temp".to_string()],
            description: lang
                .tr("解除玩家当前的临时封禁", "Remove an active temporary ban")
                .to_string(),
            usage: "/untempban <player>".to_string(),
            permission: Some(PERM_TEMPBAN.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(target) = ctx.args.first() else {
            ctx.reply(i18n::msg(
                lang,
                "§e用法：/untempban <玩家名|UUID>",
                "§eUsage: /untempban <player|uuid>",
            ));
            return Ok(());
        };
        let reason = if ctx.args.len() > 1 {
            ctx.args[1..].join(" ")
        } else {
            lang.tr("解除临时封禁", "TempBan removed").to_string()
        };
        if let Some(removed) =
            self.runtime
                .remove_tempban_internal(target, ctx.sender.name(), &reason)
        {
            ctx.reply(i18n::untempban_applied_sender(lang, &removed.display_target()));
        } else {
            ctx.reply(i18n::err_not_tempbanned(lang, target));
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() <= 1 {
            let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
            let now = self.runtime.now_unix_secs();
            let names = self
                .runtime
                .storage
                .list_active_tempbans(now)
                .into_iter()
                .map(|b| b.display_target());
            filter_prefix(names, prefix)
        } else {
            Vec::new()
        }
    }
}

// ---- /tempbanlist ----

/// `/tempbanlist`
pub struct TempBanListCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for TempBanListCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "tempbanlist".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "查看当前生效的全部临时封禁列表",
                    "List all currently active temporary bans",
                )
                .to_string(),
            usage: "/tempbanlist".to_string(),
            permission: Some(PERM_TEMPBAN.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let now = self.runtime.now_unix_secs();
        let bans = self.runtime.storage.list_active_tempbans(now);
        ctx.reply(i18n::format_tempban_list(ctx.server.language(), &bans, now));
        Ok(())
    }
}

// ---- /history ----

/// `/history <player>` (aliases: `["checkpunish", "punishments"]`)
pub struct HistoryCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for HistoryCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "history".to_string(),
            aliases: vec!["checkpunish".to_string(), "punishments".to_string()],
            description: lang
                .tr(
                    "查看玩家的完整处罚与举报记录",
                    "View a player's full punishment and report history",
                )
                .to_string(),
            usage: "/history <player>".to_string(),
            permission: Some(PERM_HISTORY.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(target) = ctx.args.first() else {
            ctx.reply(i18n::msg(
                lang,
                "§e用法：/history <玩家名|UUID>",
                "§eUsage: /history <player|uuid>",
            ));
            return Ok(());
        };
        let now = self.runtime.now_unix_secs();
        let snap = self.runtime.lookup_history(ctx.server.as_ref(), target);
        ctx.reply(i18n::format_player_history(lang, &snap, now));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() <= 1 {
            let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
            let mut names: Vec<String> = ctx
                .server
                .online_players()
                .into_iter()
                .map(|p| p.username)
                .collect();
            names.extend(self.runtime.storage.known_usernames());
            filter_prefix(names, prefix)
        } else {
            Vec::new()
        }
    }
}

// ---- /report ----

/// `/report <player> [reason...]` (available to all authenticated players)
pub struct ReportCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for ReportCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "report".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "举报违规玩家（省略原因将打开分类菜单）",
                    "Report a player for rule violations (opens category GUI if reason omitted)",
                )
                .to_string(),
            usage: "/report <player> [reason...]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let CommandSender::Player { uuid, name } = &ctx.sender else {
            ctx.reply(i18n::err_player_only(lang));
            return Ok(());
        };

        if ModerationRuntime::is_auth_locked(&ctx.services, *uuid) {
            ctx.reply(i18n::err_auth_locked(lang));
            return Ok(());
        }

        let Some(target) = ctx.args.first() else {
            ctx.reply(i18n::msg(
                lang,
                "§e用法：/report <玩家名> [原因...]（省略原因将打开举报分类菜单）",
                "§eUsage: /report <player> [reason...] (omit reason to open the category GUI)",
            ));
            return Ok(());
        };

        if ctx.args.len() == 1 {
            let _ = self.runtime.open_report_gui_for_player(
                ctx.server.as_ref(),
                &ctx.services,
                *uuid,
                target,
            );
        } else {
            let reason = ctx.args[1..].join(" ");
            let _ = self.runtime.submit_command_report(
                ctx.server.as_ref(),
                &ctx.services,
                ctx.permissions.as_ref(),
                *uuid,
                name,
                target,
                &reason,
            );
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() <= 1 {
            let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
            let self_name = ctx.sender.name();
            let mut names: Vec<String> = ctx
                .server
                .online_players()
                .into_iter()
                .map(|p| p.username)
                .collect();
            names.extend(self.runtime.recent_reportable_usernames());
            names.retain(|n| !n.eq_ignore_ascii_case(self_name));
            filter_prefix(names, prefix)
        } else {
            Vec::new()
        }
    }
}

// ---- /reports ----

/// `/reports [open|all|claim <id>|close <id> [note]|watch <id>]`
pub struct ReportsCommand {
    pub runtime: Arc<ModerationRuntime>,
}

impl CommandHandler for ReportsCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "reports".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "查看、认领、结案举报或观看关联回放",
                    "Review, claim, close, or watch replays for player reports",
                )
                .to_string(),
            usage: "/reports [open|all|claim <id>|close <id> [note]|watch <id>]".to_string(),
            permission: Some(PERM_STAFF.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();

        if ctx.args.is_empty() {
            let reports = self.runtime.storage.list_reports(true);
            ctx.reply(i18n::format_reports_list(lang, true, &reports));
            return Ok(());
        }

        let sub = ctx.args[0].to_ascii_lowercase();
        match sub.as_str() {
            "open" => {
                let reports = self.runtime.storage.list_reports(true);
                ctx.reply(i18n::format_reports_list(lang, true, &reports));
            }
            "all" => {
                let reports = self.runtime.storage.list_reports(false);
                ctx.reply(i18n::format_reports_list(lang, false, &reports));
            }
            "claim" => {
                let Some(id) = ctx.args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/reports claim <举报编号>",
                        "§eUsage: /reports claim <id>",
                    ));
                    return Ok(());
                };
                match self.runtime.claim_report(id, ctx.sender.name()) {
                    Ok(updated) => ctx.reply(i18n::report_claimed(lang, &updated)),
                    Err(ReportOpError::NotFound) => ctx.reply(i18n::err_report_not_found(lang, id)),
                    Err(ReportOpError::AlreadyClosed) => {
                        ctx.reply(i18n::err_report_already_closed(lang, id))
                    }
                }
            }
            "close" => {
                let Some(id) = ctx.args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/reports close <举报编号> [处理备注]",
                        "§eUsage: /reports close <id> [note]",
                    ));
                    return Ok(());
                };
                let note = if ctx.args.len() > 2 {
                    Some(ctx.args[2..].join(" "))
                } else {
                    None
                };
                match self.runtime.close_report(id, ctx.sender.name(), note) {
                    Ok(updated) => ctx.reply(i18n::report_closed(lang, &updated)),
                    Err(ReportOpError::NotFound) => ctx.reply(i18n::err_report_not_found(lang, id)),
                    Err(ReportOpError::AlreadyClosed) => {
                        ctx.reply(i18n::err_report_already_closed(lang, id))
                    }
                }
            }
            "watch" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                if ModerationRuntime::is_auth_locked(&ctx.services, *uuid) {
                    ctx.reply(i18n::err_auth_locked(lang));
                    return Ok(());
                }
                let Some(id) = ctx.args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/reports watch <举报编号>",
                        "§eUsage: /reports watch <id>",
                    ));
                    return Ok(());
                };
                let Some(report) = self.runtime.storage.get_report(id) else {
                    ctx.reply(i18n::err_report_not_found(lang, id));
                    return Ok(());
                };
                let Some(ref replay_id) = report.replay_id else {
                    ctx.reply(i18n::err_report_no_replay(lang, id));
                    return Ok(());
                };
                let Some(replay) = ctx.services.get::<Arc<dyn ReplayApi>>() else {
                    ctx.reply(i18n::err_replay_unavailable(lang));
                    return Ok(());
                };
                match replay.start_watching_replay(ctx.server.as_ref(), *uuid, replay_id) {
                    Ok(()) => ctx.reply(i18n::report_watch_started(lang, id, replay_id)),
                    Err(err) => ctx.reply(i18n::err_report_watch_failed(lang, id, &err)),
                }
            }
            _ => {
                ctx.reply(i18n::msg(
                    lang,
                    "§e用法：/reports [open|all|claim <id>|close <id> [备注]|watch <id>]",
                    "§eUsage: /reports [open|all|claim <id>|close <id> [note]|watch <id>]",
                ));
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
                filter_prefix(
                    ["open", "all", "claim", "close", "watch"]
                        .into_iter()
                        .map(str::to_string),
                    prefix,
                )
            }
            2 => {
                let sub = ctx.args[0].to_ascii_lowercase();
                let prefix = &ctx.args[1];
                match sub.as_str() {
                    "claim" | "close" => {
                        let ids = self
                            .runtime
                            .storage
                            .list_reports(true)
                            .into_iter()
                            .map(|r| r.id.to_string());
                        filter_prefix(ids, prefix)
                    }
                    "watch" => {
                        let ids = self
                            .runtime
                            .storage
                            .list_reports(false)
                            .into_iter()
                            .filter(|r| r.replay_id.is_some())
                            .map(|r| r.id.to_string());
                        filter_prefix(ids, prefix)
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
}
