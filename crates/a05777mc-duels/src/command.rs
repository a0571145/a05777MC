//! `/duel` command handler (aliases `["duels", "1v1"]`) and tab completion.

use crate::i18n;
use crate::kit::{DuelMode, QueueKey, TeamSize};
use crate::runtime::DuelsRuntime;
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use std::sync::Arc;

const ALL_MODE_KEYS: [&str; 7] = [
    "classic",
    "nodebuff",
    "builduhc",
    "boxing",
    "bow",
    "op",
    "combo",
];

/// Command handler for `/duel` (`aliases: ["duels", "1v1"]`).
pub struct DuelCommand {
    pub runtime: Arc<DuelsRuntime>,
}

impl CommandHandler for DuelCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "duel".to_string(),
            aliases: vec!["duels".to_string(), "1v1".to_string()],
            description: lang
                .tr(
                    "7模式 1v1/2v2 PvP 决斗竞技场与装备布局编辑器",
                    "7-Mode 1v1/2v2 PvP Duels & Kit Layout Editor",
                )
                .to_string(),
            usage: "/duel [queue|kit|leave|cancel|accept|decline|stats|top|spectate|help|<player>]"
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();

        // Enforce Auth lock before any `/duel` command action for players.
        if let CommandSender::Player { uuid, .. } = &ctx.sender {
            if DuelsRuntime::is_auth_locked(&ctx.services, *uuid) {
                ctx.reply(i18n::err_auth_locked(lang));
                return Ok(());
            }
        }

        if ctx.args.is_empty() {
            let CommandSender::Player { uuid, .. } = &ctx.sender else {
                ctx.reply(i18n::format_help_message(lang));
                return Ok(());
            };
            self.runtime.open_selector_gui(ctx.server.as_ref(), *uuid);
            return Ok(());
        }

        let sub = ctx.args[0].to_ascii_lowercase();
        match sub.as_str() {
            "help" | "?" => {
                ctx.reply(i18n::format_help_message(lang));
            }
            "kit" | "kits" | "layout" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_console_only_stats(lang));
                    return Ok(());
                };
                if let Some(mode_arg) = ctx.args.get(1) {
                    let Some(mode) = DuelMode::parse(mode_arg) else {
                        ctx.reply(i18n::err_unknown_mode(lang));
                        return Ok(());
                    };
                    self.runtime
                        .open_kit_editor_gui(ctx.server.as_ref(), *uuid, mode);
                } else {
                    self.runtime.open_kit_picker_gui(ctx.server.as_ref(), *uuid);
                }
            }
            "queue" | "q" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_console_only_stats(lang));
                    return Ok(());
                };
                let Some(mode_arg) = ctx.args.get(1) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/duel queue <classic|nodebuff|builduhc|boxing|bow|op|combo> [1v1|2v2]",
                        "§eUsage: /duel queue <classic|nodebuff|builduhc|boxing|bow|op|combo> [1v1|2v2]",
                    ));
                    return Ok(());
                };
                let Some(mode) = DuelMode::parse(mode_arg) else {
                    ctx.reply(i18n::err_unknown_mode(lang));
                    return Ok(());
                };
                let size = match ctx.args.get(2) {
                    Some(raw) => match TeamSize::parse(raw) {
                        Some(sz) => sz,
                        None => {
                            ctx.reply(i18n::msg(
                                lang,
                                "§c未知规模，请使用 1v1 或 2v2。",
                                "§cUnknown size. Use 1v1 or 2v2.",
                            ));
                            return Ok(());
                        }
                    },
                    None => TeamSize::OneVOne,
                };
                self.runtime.enqueue_player(
                    ctx.server.as_ref(),
                    &ctx.services,
                    *uuid,
                    QueueKey::new(mode, size),
                );
            }
            "leave" | "l" | "quit" | "cancel" | "exit" | "unqueue" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_console_only_stats(lang));
                    return Ok(());
                };
                self.runtime.handle_leave(ctx.server.as_ref(), *uuid);
            }
            "accept" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_console_only_stats(lang));
                    return Ok(());
                };
                let challenger = ctx.args.get(1).map(String::as_str);
                self.runtime.accept_challenge(
                    ctx.server.as_ref(),
                    &ctx.services,
                    *uuid,
                    challenger,
                );
            }
            "decline" | "deny" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_console_only_stats(lang));
                    return Ok(());
                };
                let challenger = ctx.args.get(1).map(String::as_str);
                self.runtime
                    .decline_challenge(ctx.server.as_ref(), *uuid, challenger);
            }
            "stats" => {
                let initial_elo = self.runtime.config.read().elo_initial;
                if let Some(target_name) = ctx.args.get(1) {
                    if let Some(online) = ctx.server.get_player_by_name(target_name) {
                        let stats = self.runtime.storage.get_or_default(
                            online.uuid,
                            &online.username,
                            initial_elo,
                        );
                        ctx.reply(i18n::format_stats_message(lang, &stats));
                    } else if let Some(stored) = self.runtime.storage.find_by_username(target_name)
                    {
                        ctx.reply(i18n::format_stats_message(lang, &stored));
                    } else {
                        ctx.reply(i18n::msg(
                            lang,
                            format!("§c未找到玩家 {target_name} 的决斗战绩。"),
                            format!("§cNo Duels stats found for {target_name}."),
                        ));
                    }
                } else if let CommandSender::Player { uuid, name } = &ctx.sender {
                    let stats = self
                        .runtime
                        .storage
                        .get_or_default(*uuid, name, initial_elo);
                    ctx.reply(i18n::format_stats_message(lang, &stats));
                } else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/duel stats <玩家名>",
                        "§eUsage: /duel stats <player>",
                    ));
                }
            }
            "top" => {
                let mode = match ctx.args.get(1) {
                    Some(raw) => match DuelMode::parse(raw) {
                        Some(m) => m,
                        None => {
                            ctx.reply(i18n::err_unknown_mode(lang));
                            return Ok(());
                        }
                    },
                    None => DuelMode::Classic,
                };
                let rows = self.runtime.storage.top_leaderboard(mode, 10);
                ctx.reply(i18n::format_top_message(lang, mode, &rows));
            }
            "spectate" | "spec" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_console_only_stats(lang));
                    return Ok(());
                };
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/duel spectate <玩家名>",
                        "§eUsage: /duel spectate <player>",
                    ));
                    return Ok(());
                };
                self.runtime
                    .spectate_player(ctx.server.as_ref(), &ctx.services, *uuid, target);
            }
            _ => {
                // `/duel <player> [mode]` -> 1v1 challenge
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_console_only_stats(lang));
                    return Ok(());
                };
                let target_name = &ctx.args[0];
                let mode = match ctx.args.get(1) {
                    Some(raw) => match DuelMode::parse(raw) {
                        Some(m) => m,
                        None => {
                            ctx.reply(i18n::err_unknown_mode(lang));
                            return Ok(());
                        }
                    },
                    None => DuelMode::Classic,
                };
                self.runtime.send_challenge(
                    ctx.server.as_ref(),
                    &ctx.services,
                    *uuid,
                    target_name,
                    mode,
                );
            }
        }

        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let mut out = Vec::new();
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx
                    .args
                    .first()
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                for sub in [
                    "queue", "kit", "leave", "cancel", "accept", "decline", "stats", "top",
                    "spectate", "help",
                ] {
                    if sub.starts_with(&prefix) {
                        out.push(sub.to_string());
                    }
                }
                for p in ctx.server.online_players() {
                    if p.username.to_ascii_lowercase().starts_with(&prefix) {
                        out.push(p.username);
                    }
                }
            }
            2 => {
                let sub = ctx.args[0].to_ascii_lowercase();
                let prefix = ctx.args[1].to_ascii_lowercase();
                match sub.as_str() {
                    "queue" | "q" | "top" | "kit" | "kits" | "layout" => {
                        for m in ALL_MODE_KEYS {
                            if m.starts_with(&prefix) {
                                out.push(m.to_string());
                            }
                        }
                    }
                    "accept" | "decline" | "deny" | "stats" | "spectate" | "spec" => {
                        for p in ctx.server.online_players() {
                            if p.username.to_ascii_lowercase().starts_with(&prefix) {
                                out.push(p.username);
                            }
                        }
                    }
                    _ => {
                        for m in ALL_MODE_KEYS {
                            if m.starts_with(&prefix) {
                                out.push(m.to_string());
                            }
                        }
                    }
                }
            }
            3 => {
                let sub = ctx.args[0].to_ascii_lowercase();
                let prefix = ctx.args[2].to_ascii_lowercase();
                if matches!(sub.as_str(), "queue" | "q") {
                    for sz in ["1v1", "2v2"] {
                        if sz.starts_with(&prefix) {
                            out.push(sz.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }
}
