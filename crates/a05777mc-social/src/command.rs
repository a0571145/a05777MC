//! Command handlers and tab completion for `/friend`, `/msg`, `/r`, `/party`, and `/pc`.

use crate::i18n;
use crate::runtime::SocialRuntime;
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

fn require_authed_player(ctx: &CommandContext) -> Option<Uuid> {
    let lang = ctx.server.language();
    let CommandSender::Player { uuid, .. } = &ctx.sender else {
        ctx.reply(i18n::err_player_only(lang));
        return None;
    };
    if SocialRuntime::is_auth_locked(&ctx.services, *uuid) {
        ctx.reply(i18n::err_auth_locked(lang));
        return None;
    }
    Some(*uuid)
}

fn filter_prefix(candidates: impl IntoIterator<Item = String>, prefix: &str) -> Vec<String> {
    let lower = prefix.to_ascii_lowercase();
    let mut out: Vec<String> = candidates
        .into_iter()
        .filter(|c| c.to_ascii_lowercase().starts_with(&lower))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `/friend` command handler (`aliases: ["f", "friends"]`).
pub struct FriendCommand {
    pub runtime: Arc<SocialRuntime>,
}

impl CommandHandler for FriendCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "friend".to_string(),
            aliases: vec!["f".to_string(), "friends".to_string()],
            description: lang
                .tr(
                    "好友管理与交互式好友界面",
                    "Friends management and interactive Friends GUI",
                )
                .to_string(),
            usage: "/friend [gui|add|accept|decline|remove|list|requests|help]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(uuid) = require_authed_player(ctx) else {
            return Ok(());
        };

        if ctx.args.is_empty() {
            self.runtime
                .open_friends_gui_page(ctx.server.as_ref(), Some(&ctx.services), uuid, 0);
            return Ok(());
        }

        let sub = ctx.args[0].to_ascii_lowercase();
        match sub.as_str() {
            "gui" | "menu" => {
                self.runtime
                    .open_friends_gui_page(ctx.server.as_ref(), Some(&ctx.services), uuid, 0);
            }
            "help" | "?" => {
                ctx.reply(i18n::format_friends_help(lang));
            }
            "add" | "invite" => {
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(i18n::friends_msg(
                        lang,
                        "§e用法：/f add <玩家名>",
                        "§eUsage: /f add <player>",
                    ));
                    return Ok(());
                };
                self.runtime.friend_add(ctx.server.as_ref(), uuid, target);
            }
            "accept" => {
                let target = ctx.args.get(1).map(String::as_str);
                self.runtime
                    .friend_accept(ctx.server.as_ref(), uuid, target);
            }
            "decline" | "deny" => {
                let target = ctx.args.get(1).map(String::as_str);
                self.runtime
                    .friend_decline(ctx.server.as_ref(), uuid, target);
            }
            "remove" | "delete" | "del" => {
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(i18n::friends_msg(
                        lang,
                        "§e用法：/f remove <玩家名>",
                        "§eUsage: /f remove <player>",
                    ));
                    return Ok(());
                };
                self.runtime
                    .friend_remove(ctx.server.as_ref(), uuid, target);
            }
            "list" | "l" => {
                let page = ctx
                    .args
                    .get(1)
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1);
                self.runtime
                    .friend_list(ctx.server.as_ref(), &ctx.services, uuid, page);
            }
            "requests" | "req" => {
                self.runtime
                    .friend_requests_list(ctx.server.as_ref(), uuid);
            }
            _ => {
                ctx.reply(i18n::format_friends_help(lang));
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let CommandSender::Player { uuid, .. } = &ctx.sender else {
            return Vec::new();
        };
        if SocialRuntime::is_auth_locked(&ctx.services, *uuid) {
            return Vec::new();
        }
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
                filter_prefix(
                    [
                        "gui", "add", "accept", "decline", "remove", "list", "requests", "help",
                    ]
                    .into_iter()
                    .map(str::to_string),
                    prefix,
                )
            }
            2 => {
                let sub = ctx.args[0].to_ascii_lowercase();
                let prefix = ctx.args[1].as_str();
                match sub.as_str() {
                    "add" | "invite" => {
                        let candidates = ctx
                            .server
                            .online_players()
                            .into_iter()
                            .filter(|p| {
                                p.uuid != *uuid && !self.runtime.storage.are_friends(*uuid, p.uuid)
                            })
                            .map(|p| p.username);
                        filter_prefix(candidates, prefix)
                    }
                    "accept" | "decline" | "deny" => {
                        let reqs = self
                            .runtime
                            .incoming_friend_requests(*uuid, Instant::now())
                            .into_iter()
                            .map(|r| r.from_name);
                        filter_prefix(reqs, prefix)
                    }
                    "remove" | "delete" | "del" => {
                        let friends = self
                            .runtime
                            .storage
                            .friends_of(*uuid)
                            .into_iter()
                            .map(|fid| self.runtime.resolve_display_name(ctx.server.as_ref(), fid));
                        filter_prefix(friends, prefix)
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
}

/// `/msg` command handler (`aliases: ["tell", "w", "whisper"]`).
pub struct MsgCommand {
    pub runtime: Arc<SocialRuntime>,
}

impl CommandHandler for MsgCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "msg".to_string(),
            aliases: vec![
                "tell".to_string(),
                "w".to_string(),
                "whisper".to_string(),
            ],
            description: lang
                .tr(
                    "向在线玩家发送私聊消息",
                    "Send a private message to an online player",
                )
                .to_string(),
            usage: "/msg <player> <message>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        execute_msg_command(&self.runtime, ctx)
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        tab_complete_msg_command(ctx)
    }
}

/// Primary `/tell` override handler registered when core `/tell` is already present so muted or
/// auth-locked players cannot bypass Social's private message guards via `/tell`.
pub struct TellOverrideCommand {
    pub runtime: Arc<SocialRuntime>,
}

impl CommandHandler for TellOverrideCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "tell".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "向在线玩家发送私聊消息",
                    "Send a private message to an online player",
                )
                .to_string(),
            usage: "/tell <player> <message>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        execute_msg_command(&self.runtime, ctx)
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        tab_complete_msg_command(ctx)
    }
}

fn execute_msg_command(runtime: &SocialRuntime, ctx: &CommandContext) -> anyhow::Result<()> {
    let lang = ctx.server.language();
    let Some(uuid) = require_authed_player(ctx) else {
        return Ok(());
    };
    if ctx.args.len() < 2 {
        ctx.reply(i18n::dm_err_msg(
            lang,
            "§e用法：/msg <玩家名> <消息内容>",
            "§eUsage: /msg <player> <message>",
        ));
        return Ok(());
    }
    let target = &ctx.args[0];
    let message = ctx.args[1..].join(" ");
    runtime.send_private_message(ctx.server.as_ref(), &ctx.services, uuid, target, &message);
    Ok(())
}

fn tab_complete_msg_command(ctx: &CommandContext) -> Vec<String> {
    let CommandSender::Player { uuid, .. } = &ctx.sender else {
        return Vec::new();
    };
    if SocialRuntime::is_auth_locked(&ctx.services, *uuid) {
        return Vec::new();
    }
    if ctx.args.len() <= 1 {
        let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
        let players = ctx
            .server
            .online_players()
            .into_iter()
            .filter(|p| p.uuid != *uuid)
            .map(|p| p.username);
        filter_prefix(players, prefix)
    } else {
        Vec::new()
    }
}

/// `/r` command handler (`aliases: ["reply"]`).
pub struct ReplyCommand {
    pub runtime: Arc<SocialRuntime>,
}

impl CommandHandler for ReplyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "r".to_string(),
            aliases: vec!["reply".to_string()],
            description: lang
                .tr(
                    "快捷回复最近一位私聊对象",
                    "Reply to your last private message partner",
                )
                .to_string(),
            usage: "/r <message>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(uuid) = require_authed_player(ctx) else {
            return Ok(());
        };
        if ctx.args.is_empty() {
            ctx.reply(i18n::dm_err_msg(
                lang,
                "§e用法：/r <消息内容>",
                "§eUsage: /r <message>",
            ));
            return Ok(());
        }
        let message = ctx.args.join(" ");
        self.runtime
            .reply_private_message(ctx.server.as_ref(), &ctx.services, uuid, &message);
        Ok(())
    }
}

/// `/party` command handler (`aliases: ["p", "parties"]`).
pub struct PartyCommand {
    pub runtime: Arc<SocialRuntime>,
}

impl CommandHandler for PartyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "party".to_string(),
            aliases: vec!["p".to_string(), "parties".to_string()],
            description: lang
                .tr(
                    "组队管理、大厅集合、队聊与组队决斗",
                    "Party management, lobby warp, party chat, and party duels",
                )
                .to_string(),
            usage: "/party [gui|invite|accept|decline|leave|kick|promote|disband|list|warp|chat|duel|help|<player>]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(uuid) = require_authed_player(ctx) else {
            return Ok(());
        };

        if ctx.args.is_empty() {
            self.runtime
                .open_party_gui_window(ctx.server.as_ref(), Some(&ctx.services), uuid);
            return Ok(());
        }

        let sub = ctx.args[0].to_ascii_lowercase();
        match sub.as_str() {
            "gui" | "menu" => {
                self.runtime
                    .open_party_gui_window(ctx.server.as_ref(), Some(&ctx.services), uuid);
            }
            "help" | "?" => {
                ctx.reply(i18n::format_party_help(lang));
            }
            "invite" | "inv" => {
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(i18n::party_msg(
                        lang,
                        "§e用法：/p invite <玩家名>",
                        "§eUsage: /p invite <player>",
                    ));
                    return Ok(());
                };
                self.runtime.party_invite(ctx.server.as_ref(), uuid, target);
            }
            "accept" => {
                let leader = ctx.args.get(1).map(String::as_str);
                self.runtime.party_accept(ctx.server.as_ref(), uuid, leader);
            }
            "decline" | "deny" => {
                let leader = ctx.args.get(1).map(String::as_str);
                self.runtime
                    .party_decline(ctx.server.as_ref(), uuid, leader);
            }
            "leave" | "quit" => {
                self.runtime.party_leave(ctx.server.as_ref(), uuid);
            }
            "kick" | "remove" => {
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(i18n::party_msg(
                        lang,
                        "§e用法：/p kick <玩家名>",
                        "§eUsage: /p kick <player>",
                    ));
                    return Ok(());
                };
                self.runtime.party_kick(ctx.server.as_ref(), uuid, target);
            }
            "promote" | "transfer" => {
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(i18n::party_msg(
                        lang,
                        "§e用法：/p promote <玩家名>",
                        "§eUsage: /p promote <player>",
                    ));
                    return Ok(());
                };
                self.runtime
                    .party_promote(ctx.server.as_ref(), uuid, target);
            }
            "disband" => {
                self.runtime.party_disband(ctx.server.as_ref(), uuid);
            }
            "list" | "l" => {
                self.runtime
                    .party_list(ctx.server.as_ref(), &ctx.services, uuid);
            }
            "warp" | "w" => {
                self.runtime
                    .party_warp(ctx.server.as_ref(), &ctx.services, uuid);
            }
            "chat" | "c" => {
                if ctx.args.len() <= 1 {
                    self.runtime.toggle_party_chat(ctx.server.as_ref(), uuid);
                } else {
                    let msg = ctx.args[1..].join(" ");
                    self.runtime
                        .send_party_chat(ctx.server.as_ref(), &ctx.services, uuid, &msg);
                }
            }
            "duel" | "d" => {
                let mode = ctx.args.get(1).map(String::as_str);
                self.runtime
                    .party_duel(ctx.server.as_ref(), &ctx.services, uuid, mode);
            }
            _ => {
                // Shorthand `/p <player>` invites `<player>`
                self.runtime
                    .party_invite(ctx.server.as_ref(), uuid, &ctx.args[0]);
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let CommandSender::Player { uuid, .. } = &ctx.sender else {
            return Vec::new();
        };
        if SocialRuntime::is_auth_locked(&ctx.services, *uuid) {
            return Vec::new();
        }
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
                let mut opts: Vec<String> = [
                    "gui", "invite", "accept", "decline", "leave", "kick", "promote", "disband",
                    "list", "warp", "chat", "duel", "help",
                ]
                .into_iter()
                .map(str::to_string)
                .collect();
                for p in ctx.server.online_players() {
                    if p.uuid != *uuid {
                        opts.push(p.username);
                    }
                }
                filter_prefix(opts, prefix)
            }
            2 => {
                let sub = ctx.args[0].to_ascii_lowercase();
                let prefix = ctx.args[1].as_str();
                match sub.as_str() {
                    "invite" | "inv" => {
                        let current_members = self
                            .runtime
                            .party_snapshot_of(*uuid)
                            .map(|p| p.members)
                            .unwrap_or_default();
                        let candidates = ctx
                            .server
                            .online_players()
                            .into_iter()
                            .filter(|p| p.uuid != *uuid && !current_members.contains(&p.uuid))
                            .map(|p| p.username);
                        filter_prefix(candidates, prefix)
                    }
                    "accept" | "decline" | "deny" => {
                        filter_prefix(self.runtime.pending_party_invite_leaders(*uuid), prefix)
                    }
                    "kick" | "remove" | "promote" | "transfer" => {
                        let members = self
                            .runtime
                            .party_snapshot_of(*uuid)
                            .map(|p| p.members)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|m| *m != *uuid)
                            .map(|m| self.runtime.resolve_display_name(ctx.server.as_ref(), m));
                        filter_prefix(members, prefix)
                    }
                    "duel" | "d" => filter_prefix(
                        ["classic", "nodebuff", "builduhc", "boxing", "bow", "op", "combo"]
                            .into_iter()
                            .map(str::to_string),
                        prefix,
                    ),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
}

/// `/pc` party chat command handler.
pub struct PartyChatCommand {
    pub runtime: Arc<SocialRuntime>,
}

impl CommandHandler for PartyChatCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "pc".to_string(),
            aliases: vec!["pchat".to_string()],
            description: lang
                .tr("向当前队伍发送队聊消息", "Send a message to party chat")
                .to_string(),
            usage: "/pc <message>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(uuid) = require_authed_player(ctx) else {
            return Ok(());
        };
        if ctx.args.is_empty() {
            ctx.reply(i18n::party_msg(
                lang,
                "§e用法：/pc <消息内容>（或使用 /p chat 切换队聊模式）",
                "§eUsage: /pc <message> (or run /p chat to toggle party chat mode)",
            ));
            return Ok(());
        }
        let message = ctx.args.join(" ");
        self.runtime
            .send_party_chat(ctx.server.as_ref(), &ctx.services, uuid, &message);
        Ok(())
    }
}
