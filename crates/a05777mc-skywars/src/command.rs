//! `/sw` command handler (alias `["skywars"]`) and tab completion for `a05777mc-skywars`.

use crate::i18n;
use crate::kits::{SkywarsKit, SkywarsMode};
use crate::perks::SkywarsPerk;
use crate::runtime::SkywarsRuntime;
use crate::stats::{LeaderboardMetric, PerkToggleOutcome};
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use std::sync::Arc;

/// Admin permission node for `/sw forcestart` and `/sw forcestop`.
pub const PERMISSION_SKYWARS_ADMIN: &str = "a05777mc.skywars.admin";

/// Command handler for `/sw` (`aliases: ["skywars"]`).
pub struct SkywarsCommand {
    pub runtime: Arc<SkywarsRuntime>,
}

impl SkywarsCommand {
    fn has_admin_perm(ctx: &CommandContext) -> bool {
        match &ctx.sender {
            CommandSender::Console => true,
            CommandSender::Player { uuid, .. } => {
                ctx.permissions.is_op(*uuid)
                    || ctx
                        .permissions
                        .has_permission(&ctx.sender, PERMISSION_SKYWARS_ADMIN)
            }
        }
    }
}

impl CommandHandler for SkywarsCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "sw".to_string(),
            aliases: vec!["skywars".to_string()],
            description: lang
                .tr(
                    "单人空岛战争（普通/疯狂）职业、天赋、观战与战绩指令",
                    "Solo SkyWars (Normal & Insane) kits, perks, spectating, and stats",
                )
                .to_string(),
            usage: "/sw [join|play|leave|kit|perks|spectate|stats|top|forcestart|forcestop|help]"
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();

        if let CommandSender::Player { uuid, .. } = &ctx.sender {
            if SkywarsRuntime::is_auth_locked(&ctx.services, *uuid) {
                ctx.reply(i18n::err_auth_locked(lang));
                return Ok(());
            }
        }

        if ctx.args.is_empty() {
            let CommandSender::Player { uuid, .. } = &ctx.sender else {
                ctx.reply(i18n::format_help_message(lang));
                return Ok(());
            };
            self.runtime.open_mode_selector_gui(ctx.server.as_ref(), *uuid);
            return Ok(());
        }

        let sub = ctx.args[0].to_ascii_lowercase();
        match sub.as_str() {
            "help" | "?" => {
                ctx.reply(i18n::format_help_message(lang));
            }
            "join" | "play" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                let mode = match ctx.args.get(1) {
                    Some(raw) => match SkywarsMode::parse(raw) {
                        Some(m) => m,
                        None => {
                            ctx.reply(i18n::err_unknown_mode(lang));
                            return Ok(());
                        }
                    },
                    None => SkywarsMode::SoloNormal,
                };
                self.runtime
                    .join_skywars_mode(ctx.server.as_ref(), &ctx.services, *uuid, mode);
            }
            "leave" | "l" | "quit" | "exit" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                self.runtime.handle_leave(ctx.server.as_ref(), *uuid);
            }
            "kit" | "kits" => {
                let CommandSender::Player { uuid, name } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                if let Some(raw_kit) = ctx.args.get(1) {
                    if !self.runtime.check_mutual_exclusion(
                        ctx.server.as_ref(),
                        &ctx.services,
                        *uuid,
                    ) {
                        return Ok(());
                    }
                    let Some(kit) = SkywarsKit::parse(raw_kit) else {
                        ctx.reply(i18n::err_unknown_kit(lang));
                        return Ok(());
                    };
                    self.runtime
                        .select_kit_for_player(ctx.server.as_ref(), *uuid, name, kit);
                } else {
                    self.runtime
                        .open_kit_selector_gui(ctx.server.as_ref(), *uuid);
                }
            }
            "perks" | "perk" => {
                let CommandSender::Player { uuid, name } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                if let Some(raw_perk) = ctx.args.get(1) {
                    if !self.runtime.check_mutual_exclusion(
                        ctx.server.as_ref(),
                        &ctx.services,
                        *uuid,
                    ) {
                        return Ok(());
                    }
                    let Some(perk) = SkywarsPerk::parse(raw_perk) else {
                        ctx.reply(i18n::err_unknown_perk(lang));
                        return Ok(());
                    };
                    let unlock_cfg = self.runtime.config.read().perk_unlock_games.clone();
                    match self.runtime.storage.toggle_perk(*uuid, name, perk, &unlock_cfg) {
                        PerkToggleOutcome::Enabled => {
                            ctx.reply(i18n::info_perk_toggled(lang, perk, true));
                        }
                        PerkToggleOutcome::Disabled => {
                            ctx.reply(i18n::info_perk_toggled(lang, perk, false));
                        }
                        PerkToggleOutcome::Locked {
                            games_played,
                            required_games,
                        } => {
                            ctx.reply(i18n::err_perk_locked(
                                lang,
                                perk,
                                games_played,
                                required_games,
                            ));
                        }
                    }
                } else {
                    self.runtime
                        .open_perk_manager_gui(ctx.server.as_ref(), *uuid);
                }
            }
            "spectate" | "spec" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/sw spectate <玩家名>",
                        "§eUsage: /sw spectate <player>",
                    ));
                    return Ok(());
                };
                self.runtime.spectate_player(
                    ctx.server.as_ref(),
                    &ctx.services,
                    *uuid,
                    target,
                );
            }
            "stats" => {
                let unlock_cfg = self.runtime.config.read().perk_unlock_games.clone();
                if let Some(target_name) = ctx.args.get(1) {
                    if let Some(online) = ctx.server.get_player_by_name(target_name) {
                        let stats = self
                            .runtime
                            .storage
                            .get_or_default(online.uuid, &online.username);
                        ctx.reply(i18n::format_stats_message(lang, &stats, &unlock_cfg));
                    } else if let Some(stored) = self.runtime.storage.find_by_username(target_name)
                    {
                        ctx.reply(i18n::format_stats_message(lang, &stored, &unlock_cfg));
                    } else {
                        ctx.reply(i18n::msg(
                            lang,
                            format!("§c未找到玩家 {target_name} 的空岛战争战绩。"),
                            format!("§cNo SkyWars stats found for {target_name}."),
                        ));
                    }
                } else if let CommandSender::Player { uuid, name } = &ctx.sender {
                    let stats = self.runtime.storage.get_or_default(*uuid, name);
                    ctx.reply(i18n::format_stats_message(lang, &stats, &unlock_cfg));
                } else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/sw stats <玩家名>",
                        "§eUsage: /sw stats <player>",
                    ));
                }
            }
            "top" => {
                let metric = match ctx.args.get(1) {
                    Some(raw) => match LeaderboardMetric::parse(raw) {
                        Some(m) => m,
                        None => {
                            ctx.reply(i18n::msg(
                                lang,
                                "§c未知排行项，请使用 wins 或 kills。",
                                "§cUnknown metric. Use wins or kills.",
                            ));
                            return Ok(());
                        }
                    },
                    None => LeaderboardMetric::Wins,
                };
                let rows = self.runtime.storage.top_leaderboard(metric, 10);
                ctx.reply(i18n::format_top_message(lang, metric, &rows));
            }
            "forcestart" => {
                if !Self::has_admin_perm(ctx) {
                    ctx.reply(i18n::err_no_permission(lang));
                    return Ok(());
                }
                let sender_uuid = ctx.sender.uuid();
                let target_world = ctx.args.get(1).map(String::as_str);
                match self
                    .runtime
                    .force_start(ctx.server.as_ref(), sender_uuid, target_world)
                {
                    Ok(world) => ctx.reply(i18n::msg(
                        lang,
                        format!("§a已强制开启空岛战争房间 §f{world}§a！"),
                        format!("§aForce-started SkyWars arena §f{world}§a!"),
                    )),
                    Err(err_msg) => ctx.reply(i18n::msg(lang, &err_msg, &err_msg)),
                }
            }
            "forcestop" => {
                if !Self::has_admin_perm(ctx) {
                    ctx.reply(i18n::err_no_permission(lang));
                    return Ok(());
                }
                let sender_uuid = ctx.sender.uuid();
                let target_world = ctx.args.get(1).map(String::as_str);
                match self
                    .runtime
                    .force_stop(ctx.server.as_ref(), sender_uuid, target_world)
                {
                    Ok(world) => ctx.reply(i18n::msg(
                        lang,
                        format!("§e已强制终止并重置空岛战争房间 §f{world}§e。"),
                        format!("§eForce-stopped and reset SkyWars arena §f{world}§e."),
                    )),
                    Err(err_msg) => ctx.reply(i18n::msg(lang, &err_msg, &err_msg)),
                }
            }
            _ => {
                ctx.reply(i18n::format_help_message(lang));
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
                let mut subs = vec![
                    "join", "play", "leave", "kit", "perks", "spectate", "stats", "top", "help",
                ];
                if Self::has_admin_perm(ctx) {
                    subs.push("forcestart");
                    subs.push("forcestop");
                }
                for sub in subs {
                    if sub.starts_with(&prefix) {
                        out.push(sub.to_string());
                    }
                }
            }
            2 => {
                let sub = ctx.args[0].to_ascii_lowercase();
                let prefix = ctx.args[1].to_ascii_lowercase();
                match sub.as_str() {
                    "join" | "play" => {
                        for m in ["normal", "insane"] {
                            if m.starts_with(&prefix) {
                                out.push(m.to_string());
                            }
                        }
                    }
                    "kit" | "kits" => {
                        for k in SkywarsKit::ALL {
                            if k.key().starts_with(&prefix) {
                                out.push(k.key().to_string());
                            }
                        }
                    }
                    "perks" | "perk" => {
                        for p in SkywarsPerk::PROGRESSION_ORDER {
                            if p.key().starts_with(&prefix) {
                                out.push(p.key().to_string());
                            }
                        }
                    }
                    "top" => {
                        for m in ["wins", "kills"] {
                            if m.starts_with(&prefix) {
                                out.push(m.to_string());
                            }
                        }
                    }
                    "spectate" | "spec" | "stats" => {
                        for p in ctx.server.online_players() {
                            if p.username.to_ascii_lowercase().starts_with(&prefix) {
                                out.push(p.username);
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        out
    }
}
