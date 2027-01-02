//! `/replay` command handler (aliases `["replays", "rp"]`) and tab completion.

use crate::i18n;
use crate::runtime::{ReplayRuntime, PERM_ADMIN, PERM_MODERATION_STAFF, PERM_STAFF};
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use std::sync::Arc;

/// Command handler for `/replay` (`aliases: ["replays", "rp"]`).
pub struct ReplayCommand {
    pub runtime: Arc<ReplayRuntime>,
}

impl CommandHandler for ReplayCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "replay".to_string(),
            aliases: vec!["replays".to_string(), "rp".to_string()],
            description: lang
                .tr(
                    "对局回放浏览、实时观看与录像归档管理",
                    "Match replay browser, live NPC playback, and archive management",
                )
                .to_string(),
            usage: "/replay [gui|list [player]|watch <id>|info <id>|lock <id> [reason]|leave|help]"
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();

        // Enforce Auth lock before any `/replay` action for players.
        if let CommandSender::Player { uuid, .. } = &ctx.sender {
            if ReplayRuntime::is_auth_locked(&ctx.services, *uuid) {
                ctx.reply(i18n::err_auth_locked(lang));
                return Ok(());
            }
        }

        let is_op = ctx
            .sender
            .uuid()
            .is_some_and(|u| ctx.permissions.is_op(u));
        let is_admin = ctx.sender.is_console()
            || is_op
            || ctx.permissions.has_permission(&ctx.sender, PERM_ADMIN);
        let is_staff = is_admin
            || ctx.permissions.has_permission(&ctx.sender, PERM_STAFF)
            || ctx
                .permissions
                .has_permission(&ctx.sender, PERM_MODERATION_STAFF);

        if ctx.args.is_empty() {
            let CommandSender::Player { uuid, .. } = &ctx.sender else {
                let entries: Vec<_> = self
                    .runtime
                    .storage
                    .list_entries(None, true)
                    .into_iter()
                    .take(10)
                    .collect();
                ctx.reply(i18n::format_replay_list(lang, None, &entries, true));
                return Ok(());
            };
            self.runtime
                .open_browser_for_player(ctx.server.as_ref(), *uuid, 0, is_staff);
            return Ok(());
        }

        let sub = ctx.args[0].to_ascii_lowercase();
        match sub.as_str() {
            "help" | "?" => {
                ctx.reply(i18n::format_help(lang, is_admin));
            }
            "gui" | "menu" | "browse" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                self.runtime
                    .open_browser_for_player(ctx.server.as_ref(), *uuid, 0, is_staff);
            }
            "list" | "ls" => {
                if let Some(target_name) = ctx.args.get(1) {
                    let querying_self = matches!(
                        &ctx.sender,
                        CommandSender::Player { name, .. } if name.eq_ignore_ascii_case(target_name)
                    );
                    if !querying_self && !is_staff {
                        ctx.reply(i18n::err_no_permission(lang));
                        return Ok(());
                    }
                    let entries = self.runtime.storage.list_for_username(target_name, 10);
                    ctx.reply(i18n::format_replay_list(
                        lang,
                        Some(target_name),
                        &entries,
                        is_staff,
                    ));
                } else {
                    let viewer_uuid = ctx.sender.uuid();
                    let entries: Vec<_> = self
                        .runtime
                        .storage
                        .list_entries(viewer_uuid, is_staff)
                        .into_iter()
                        .take(10)
                        .collect();
                    ctx.reply(i18n::format_replay_list(lang, None, &entries, is_staff));
                }
            }
            "watch" | "play" | "view" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                let Some(replay_id) = ctx.args.get(1) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/replay watch <回放编号>",
                        "§eUsage: /replay watch <replay_id>",
                    ));
                    return Ok(());
                };
                if let Err(err) = self.runtime.start_watching_with_services(
                    ctx.server.as_ref(),
                    Some(&ctx.services),
                    *uuid,
                    replay_id,
                ) {
                    ctx.reply(i18n::msg(lang, &err, &err));
                }
            }
            "info" | "show" => {
                let Some(replay_id) = ctx.args.get(1) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/replay info <回放编号>",
                        "§eUsage: /replay info <replay_id>",
                    ));
                    return Ok(());
                };
                let entry = self
                    .runtime
                    .storage
                    .get_entry(replay_id)
                    .or_else(|| self.runtime.recorder.active_entry(replay_id));
                match entry {
                    Some(e) => {
                        let authorized = is_staff
                            || ctx.sender.uuid().is_some_and(|u| e.involves_uuid(u));
                        if !authorized {
                            ctx.reply(i18n::err_no_permission(lang));
                            return Ok(());
                        }
                        ctx.reply(i18n::format_replay_info(lang, &e, is_staff));
                    }
                    None => {
                        let err = i18n::err_replay_not_found(lang, replay_id);
                        ctx.reply(i18n::msg(lang, &err, &err));
                    }
                }
            }
            "lock" | "preserve" => {
                if !is_admin {
                    ctx.reply(i18n::err_no_permission(lang));
                    return Ok(());
                }
                let Some(replay_id) = ctx.args.get(1) else {
                    ctx.reply(i18n::msg(
                        lang,
                        "§e用法：/replay lock <回放编号> [原因]",
                        "§eUsage: /replay lock <replay_id> [reason]",
                    ));
                    return Ok(());
                };
                let reason = if ctx.args.len() > 2 {
                    ctx.args[2..].join(" ")
                } else {
                    lang.tr("管理员手动锁定", "Locked by admin").to_string()
                };
                if self.runtime.lock_replay_internal(replay_id, &reason) {
                    let canonical = self
                        .runtime
                        .storage
                        .get_entry(replay_id)
                        .or_else(|| self.runtime.recorder.active_entry(replay_id))
                        .map(|e| e.replay_id)
                        .unwrap_or_else(|| replay_id.clone());
                    ctx.reply(i18n::info_locked(lang, &canonical, &reason));
                } else {
                    let err = i18n::err_replay_not_found(lang, replay_id);
                    ctx.reply(i18n::msg(lang, &err, &err));
                }
            }
            "leave" | "exit" | "quit" | "stop" => {
                let CommandSender::Player { uuid, .. } = &ctx.sender else {
                    ctx.reply(i18n::err_player_only(lang));
                    return Ok(());
                };
                if !self.runtime.stop_watching_with_services(
                    ctx.server.as_ref(),
                    Some(&ctx.services),
                    *uuid,
                    true,
                    true,
                ) {
                    ctx.reply(i18n::err_not_watching(lang));
                }
            }
            _ => {
                ctx.reply(i18n::format_help(lang, is_admin));
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let is_op = ctx
            .sender
            .uuid()
            .is_some_and(|u| ctx.permissions.is_op(u));
        let is_admin = ctx.sender.is_console()
            || is_op
            || ctx.permissions.has_permission(&ctx.sender, PERM_ADMIN);
        let is_staff = is_admin
            || ctx.permissions.has_permission(&ctx.sender, PERM_STAFF)
            || ctx
                .permissions
                .has_permission(&ctx.sender, PERM_MODERATION_STAFF);

        let mut out = Vec::new();
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx
                    .args
                    .first()
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let mut subs = vec!["gui", "list", "watch", "info", "leave", "help"];
                if is_admin {
                    subs.push("lock");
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
                    "watch" | "play" | "view" | "info" | "show" | "lock" | "preserve" => {
                        let entries = self
                            .runtime
                            .storage
                            .list_entries(ctx.sender.uuid(), is_staff);
                        for e in entries.into_iter().take(20) {
                            if e.replay_id.to_ascii_lowercase().starts_with(&prefix) {
                                out.push(e.replay_id);
                            }
                        }
                    }
                    "list" | "ls" if is_staff => {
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
