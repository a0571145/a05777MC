//! Full Chinese `/skin` command (aliases `sr`, `skins`) with cooldowns, admin management,
//! hot-reload, and tab completion.

use crate::config::{is_valid_mc_username, SkinsConfig, PERM_SKINS_ADMIN};
use crate::storage::SkinStorage;
use crate::worker::{FetchWaiter, SkinFetchWorker, SubmitStatus};
use dashmap::DashMap;
use parking_lot::RwLock;
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use a05777mc_types::{ChatComponent, ServerLanguage};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

pub(crate) struct SkinCommand {
    pub config: Arc<RwLock<SkinsConfig>>,
    pub config_path: Arc<RwLock<Option<PathBuf>>>,
    pub storage: Arc<SkinStorage>,
    pub worker: Arc<RwLock<Option<Arc<SkinFetchWorker>>>>,
    pub player_seq: Arc<DashMap<Uuid, u64>>,
    pub cooldowns: Arc<DashMap<Uuid, Instant>>,
    pub language: ServerLanguage,
}

impl SkinCommand {
    fn has_admin_perm(ctx: &CommandContext) -> bool {
        ctx.permissions.has_permission(&ctx.sender, PERM_SKINS_ADMIN)
    }

    fn next_seq(&self, uuid: Uuid) -> u64 {
        crate::bump_seq(&self.player_seq, uuid)
    }

    fn check_and_stamp_cooldown(&self, ctx: &CommandContext, uuid: Uuid, cooldown_secs: u64) -> bool {
        if cooldown_secs == 0 || Self::has_admin_perm(ctx) {
            return true;
        }
        let now = Instant::now();
        if let Some(last) = self.cooldowns.get(&uuid) {
            let elapsed = now.saturating_duration_since(*last).as_secs();
            if elapsed < cooldown_secs {
                let rem = (cooldown_secs - elapsed).max(1);
                let msg = if ctx.server.language().is_en() {
                    format!(
                        "§c[Skins] §fPlease wait §e{rem}s §fbefore changing your skin again."
                    )
                } else {
                    format!("§c[皮肤] §f换肤冷却中，请等待 §e{rem} §f秒后再试。")
                };
                ctx.reply(ChatComponent::from_legacy_str(&msg));
                return false;
            }
        }
        self.cooldowns.insert(uuid, now);
        true
    }

    fn send_usage(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if lang.is_en() {
            ctx.reply(ChatComponent::from_legacy_str("§a[Skins] §fCommand Usage:"));
            ctx.reply(ChatComponent::from_legacy_str(
                "§7- §e/skin <player> §7Change your skin to a Minecraft player's skin",
            ));
            ctx.reply(ChatComponent::from_legacy_str(
                "§7- §e/skin update §7Force refresh your current skin bypassing cache",
            ));
            ctx.reply(ChatComponent::from_legacy_str(
                "§7- §e/skin clear §7Clear your custom skin and restore default",
            ));
            if Self::has_admin_perm(ctx) {
                ctx.reply(ChatComponent::from_legacy_str(
                    "§7- §e/skin set <online_player> <skin> §7Set another player's skin",
                ));
                ctx.reply(ChatComponent::from_legacy_str(
                    "§7- §e/skin clear <online_player> §7Reset another player's skin",
                ));
                ctx.reply(ChatComponent::from_legacy_str(
                    "§7- §e/skin reload §7Hot-reload skins plugin configuration",
                ));
            }
            return;
        }
        ctx.reply(ChatComponent::from_legacy_str("§a[皮肤] §f指令用法："));
        ctx.reply(ChatComponent::from_legacy_str(
            "§7- §e/skin <玩家名> §7切换为指定正版玩家的皮肤",
        ));
        ctx.reply(ChatComponent::from_legacy_str(
            "§7- §e/skin update §7强制绕过缓存重新拉取当前皮肤",
        ));
        ctx.reply(ChatComponent::from_legacy_str(
            "§7- §e/skin clear §7清除自定义皮肤绑定并恢复默认皮肤",
        ));
        if Self::has_admin_perm(ctx) {
            ctx.reply(ChatComponent::from_legacy_str(
                "§7- §e/skin set <在线玩家> <皮肤名> §7管理员为指定玩家换肤",
            ));
            ctx.reply(ChatComponent::from_legacy_str(
                "§7- §e/skin clear <在线玩家> §7管理员重置指定玩家的皮肤绑定",
            ));
            ctx.reply(ChatComponent::from_legacy_str(
                "§7- §e/skin reload §7热重载皮肤插件配置",
            ));
        }
    }

    fn handle_reload(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if !Self::has_admin_perm(ctx) {
            let msg = if lang.is_en() {
                format!(
                    "§c[Skins] §fYou don't have permission to do that (requires §e{PERM_SKINS_ADMIN}§f)."
                )
            } else {
                format!(
                    "§c[皮肤] §f你没有权限执行此操作（需要权限：§e{PERM_SKINS_ADMIN}§f）。"
                )
            };
            ctx.reply(ChatComponent::from_legacy_str(&msg));
            return;
        }
        let path_opt = self.config_path.read().clone();
        let Some(path) = path_opt else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§a[皮肤] §f当前使用内存配置，无需从磁盘重载。",
                "§a[Skins] §fUsing in-memory configuration; nothing to reload from disk.",
            )));
            return;
        };
        if !path.is_file() {
            let def = SkinsConfig::default();
            self.storage.set_cache_ttl_secs(def.cache_ttl_secs);
            *self.config.write() = def;
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§a[皮肤] §f配置文件不存在，已恢复默认皮肤配置。",
                "§a[Skins] §fConfig file not found; restored default skins configuration.",
            )));
            return;
        }
        match SkinsConfig::load_from_file(&path) {
            Ok(new_cfg) => {
                self.storage.set_cache_ttl_secs(new_cfg.cache_ttl_secs);
                *self.config.write() = new_cfg;
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§a[皮肤] §f已成功热重载皮肤配置！",
                    "§a[Skins] §fSuccessfully reloaded skins configuration!",
                )));
            }
            Err(err) => {
                let msg = if lang.is_en() {
                    format!("§c[Skins] §fFailed to reload skins configuration: {err}")
                } else {
                    format!("§c[皮肤] §f重载皮肤配置失败：{err}")
                };
                ctx.reply(ChatComponent::from_legacy_str(&msg));
            }
        }
    }

    fn submit_fetch(
        &self,
        ctx: &CommandContext,
        skin_name: &str,
        force_refresh: bool,
        waiter: FetchWaiter,
        pending_msg: &str,
    ) {
        let lang = ctx.server.language();
        let Some(worker) = self.worker.read().clone() else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f皮肤服务未就绪，请稍后重试。",
                "§c[Skins] §fSkin service is not ready yet. Please try again shortly.",
            )));
            return;
        };
        match worker.submit(skin_name, force_refresh, waiter) {
            SubmitStatus::Queued | SubmitStatus::Deduplicated => {
                ctx.reply(ChatComponent::from_legacy_str(pending_msg));
            }
            SubmitStatus::QueueFull => {
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§c[皮肤] §f当前换肤请求队列繁忙，请稍后再试。",
                    "§c[Skins] §fSkin lookup queue is busy. Please try again shortly.",
                )));
            }
            SubmitStatus::Shutdown => {
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§c[皮肤] §f皮肤插件正在关闭，无法处理换肤请求。",
                    "§c[Skins] §fSkins plugin is shutting down and cannot accept requests.",
                )));
            }
        }
    }

    fn handle_admin_set(&self, ctx: &CommandContext, cfg: &SkinsConfig) {
        let lang = ctx.server.language();
        if !Self::has_admin_perm(ctx) {
            let msg = if lang.is_en() {
                format!(
                    "§c[Skins] §fYou don't have permission to set other players' skins (requires §e{PERM_SKINS_ADMIN}§f)."
                )
            } else {
                format!(
                    "§c[皮肤] §f你没有权限为其他玩家更换皮肤（需要权限：§e{PERM_SKINS_ADMIN}§f）。"
                )
            };
            ctx.reply(ChatComponent::from_legacy_str(&msg));
            return;
        }
        if ctx.args.len() != 3 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f用法：§e/skin set <在线玩家> <皮肤名>",
                "§c[Skins] §fUsage: §e/skin set <online_player> <skin>",
            )));
            return;
        }
        let target_arg = ctx.args[1].trim();
        let skin_name = ctx.args[2].trim();
        let Some(target) = ctx.server.get_player_by_name(target_arg) else {
            let msg = if lang.is_en() {
                format!("§c[Skins] §fPlayer §e{target_arg} §fis not online.")
            } else {
                format!("§c[皮肤] §f玩家 §e{target_arg} §f当前不在线。")
            };
            ctx.reply(ChatComponent::from_legacy_str(&msg));
            return;
        };
        if !is_valid_mc_username(skin_name) {
            let msg = if lang.is_en() {
                format!(
                    "§c[Skins] §fInvalid skin name §e{skin_name} §f(must be 1-16 letters, numbers, or underscores)."
                )
            } else {
                format!(
                    "§c[皮肤] §f无效的皮肤名称 §e{skin_name}§f（需为 1-16 位字母、数字或下划线）。"
                )
            };
            ctx.reply(ChatComponent::from_legacy_str(&msg));
            return;
        }

        let seq = self.next_seq(target.uuid);
        if let Some(cached) = self.storage.get_valid_cached(skin_name, cfg.cache_ttl_secs) {
            self.storage.set_override(target.uuid, skin_name.to_string());
            let _ = ctx
                .server
                .set_player_skin(target.uuid, cached.value, cached.signature);
            let reply = if lang.is_en() {
                format!(
                    "§a[Skins] §fSet §e{}§f's skin to §b{skin_name}§f.",
                    target.username
                )
            } else {
                format!(
                    "§a[皮肤] §f已将玩家 §e{} §f的皮肤设置为 §b{skin_name}§f。",
                    target.username
                )
            };
            ctx.reply(ChatComponent::from_legacy_str(&reply));
            if ctx.sender.uuid() != Some(target.uuid) {
                let notice = if lang.is_en() {
                    format!("§a[Skins] §fAn administrator changed your skin to §b{skin_name}§f.")
                } else {
                    format!("§a[皮肤] §f管理员已将你的皮肤更新为 §b{skin_name}§f。")
                };
                let _ = ctx
                    .server
                    .send_message(target.uuid, ChatComponent::from_legacy_str(&notice));
            }
            return;
        }

        let waiter = FetchWaiter {
            target_uuid: target.uuid,
            target_name: target.username.clone(),
            requested_skin: skin_name.to_string(),
            expected_seq: seq,
            notify_sender: Some(ctx.sender.clone()),
            persist_override: true,
            fallback_to_default: false,
            preapplied_default: false,
            clear_if_not_found: false,
            is_admin_set: true,
        };
        let pending = if lang.is_en() {
            format!(
                "§a[Skins] §fFetching skin §b{skin_name} §ffor §e{}§f...",
                target.username
            )
        } else {
            format!(
                "§a[皮肤] §f正在为玩家 §e{} §f获取皮肤 §b{skin_name}§f...",
                target.username
            )
        };
        self.submit_fetch(ctx, skin_name, false, waiter, &pending);
    }

    fn handle_clear(&self, ctx: &CommandContext, cfg: &SkinsConfig) {
        let lang = ctx.server.language();
        if ctx.args.len() == 2 {
            // Admin clear target
            if !Self::has_admin_perm(ctx) {
                let msg = if lang.is_en() {
                    format!(
                        "§c[Skins] §fYou don't have permission to reset other players' skins (requires §e{PERM_SKINS_ADMIN}§f)."
                    )
                } else {
                    format!(
                        "§c[皮肤] §f你没有权限重置其他玩家的皮肤（需要权限：§e{PERM_SKINS_ADMIN}§f）。"
                    )
                };
                ctx.reply(ChatComponent::from_legacy_str(&msg));
                return;
            }
            let target_arg = ctx.args[1].trim();
            let Some(target) = ctx.server.get_player_by_name(target_arg) else {
                let msg = if lang.is_en() {
                    format!("§c[Skins] §fPlayer §e{target_arg} §fis not online.")
                } else {
                    format!("§c[皮肤] §f玩家 §e{target_arg} §f当前不在线。")
                };
                ctx.reply(ChatComponent::from_legacy_str(&msg));
                return;
            };
            self.storage.remove_override(target.uuid);
            let seq = self.next_seq(target.uuid);

            if cfg.restore_on_join && is_valid_mc_username(&target.username) {
                if let Some(cached) = self
                    .storage
                    .get_valid_cached(&target.username, cfg.cache_ttl_secs)
                {
                    let _ =
                        ctx.server
                            .set_player_skin(target.uuid, cached.value, cached.signature);
                    let reply = if lang.is_en() {
                        format!(
                            "§a[Skins] §fCleared §e{}§f's skin override and restored their default skin.",
                            target.username
                        )
                    } else {
                        format!(
                            "§a[皮肤] §f已清除玩家 §e{} §f的皮肤绑定并恢复其默认正版皮肤。",
                            target.username
                        )
                    };
                    ctx.reply(ChatComponent::from_legacy_str(&reply));
                    if ctx.sender.uuid() != Some(target.uuid) {
                        let _ = ctx.server.send_message(
                            target.uuid,
                            ChatComponent::from_legacy_str(lang.tr(
                                "§a[皮肤] §f管理员已重置你的皮肤绑定。",
                                "§a[Skins] §fAn administrator reset your custom skin.",
                            )),
                        );
                    }
                    return;
                }
                let waiter = FetchWaiter {
                    target_uuid: target.uuid,
                    target_name: target.username.clone(),
                    requested_skin: target.username.clone(),
                    expected_seq: seq,
                    notify_sender: Some(ctx.sender.clone()),
                    persist_override: false,
                    fallback_to_default: false,
                    preapplied_default: false,
                    clear_if_not_found: true,
                    is_admin_set: false,
                };
                let pending = if lang.is_en() {
                    format!(
                        "§a[Skins] §fCleared §e{}§f's skin override, restoring default skin...",
                        target.username
                    )
                } else {
                    format!(
                        "§a[皮肤] §f已清除玩家 §e{} §f的皮肤绑定，正在恢复其默认皮肤...",
                        target.username
                    )
                };
                self.submit_fetch(ctx, &target.username, false, waiter, &pending);
            } else {
                let _ = ctx.server.clear_player_skin(target.uuid);
                let reply = if lang.is_en() {
                    format!(
                        "§a[Skins] §fReset §e{}§f's skin to default.",
                        target.username
                    )
                } else {
                    format!(
                        "§a[皮肤] §f已重置玩家 §e{} §f的皮肤为默认外观。",
                        target.username
                    )
                };
                ctx.reply(ChatComponent::from_legacy_str(&reply));
                if ctx.sender.uuid() != Some(target.uuid) {
                    let _ = ctx.server.send_message(
                        target.uuid,
                        ChatComponent::from_legacy_str(lang.tr(
                            "§a[皮肤] §f管理员已将你的皮肤重置为默认外观。",
                            "§a[Skins] §fAn administrator reset your skin to default.",
                        )),
                    );
                }
            }
            return;
        }

        if ctx.args.len() != 1 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f用法：§e/skin clear [在线玩家]",
                "§c[Skins] §fUsage: §e/skin clear [online_player]",
            )));
            return;
        }

        let CommandSender::Player { uuid, name } = &ctx.sender else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f控制台请使用 §e/skin clear <在线玩家>§f。",
                "§c[Skins] §fFrom console, use §e/skin clear <online_player>§f.",
            )));
            return;
        };
        if !self.check_and_stamp_cooldown(ctx, *uuid, cfg.command_cooldown_secs) {
            return;
        }
        self.storage.remove_override(*uuid);
        let seq = self.next_seq(*uuid);

        if cfg.restore_on_join && is_valid_mc_username(name) {
            if let Some(cached) = self.storage.get_valid_cached(name, cfg.cache_ttl_secs) {
                let _ = ctx
                    .server
                    .set_player_skin(*uuid, cached.value, cached.signature);
                let msg = if lang.is_en() {
                    format!("§a[Skins] §fCleared custom skin and restored §b{name}§f's skin!")
                } else {
                    format!("§a[皮肤] §f已清除自定义皮肤并恢复为 §b{name} §f的正版皮肤！")
                };
                ctx.reply(ChatComponent::from_legacy_str(&msg));
                return;
            }
            let waiter = FetchWaiter {
                target_uuid: *uuid,
                target_name: name.clone(),
                requested_skin: name.clone(),
                expected_seq: seq,
                notify_sender: Some(ctx.sender.clone()),
                persist_override: false,
                fallback_to_default: false,
                preapplied_default: false,
                clear_if_not_found: true,
                is_admin_set: false,
            };
            self.submit_fetch(
                ctx,
                name,
                false,
                waiter,
                lang.tr(
                    "§a[皮肤] §f已清除自定义皮肤绑定，正在恢复默认皮肤...",
                    "§a[Skins] §fCleared custom skin override, restoring default skin...",
                ),
            );
        } else {
            let _ = ctx.server.clear_player_skin(*uuid);
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§a[皮肤] §f已重置为默认皮肤！",
                "§a[Skins] §fYour skin has been reset to default!",
            )));
        }
    }

    fn handle_update(&self, ctx: &CommandContext, cfg: &SkinsConfig) {
        let lang = ctx.server.language();
        if ctx.args.len() != 1 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f用法：§e/skin update",
                "§c[Skins] §fUsage: §e/skin update",
            )));
            return;
        }
        let CommandSender::Player { uuid, name } = &ctx.sender else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f该子指令仅限游戏内玩家执行。",
                "§c[Skins] §fThis subcommand can only be executed by an in-game player.",
            )));
            return;
        };
        let existing_override = self.storage.get_override(*uuid);
        let skin_name = existing_override.clone().unwrap_or_else(|| name.clone());
        if !is_valid_mc_username(&skin_name) {
            let msg = if lang.is_en() {
                format!("§c[Skins] §fInvalid skin name §e{skin_name}§f.")
            } else {
                format!("§c[皮肤] §f无效的皮肤名称 §e{skin_name}§f。")
            };
            ctx.reply(ChatComponent::from_legacy_str(&msg));
            return;
        }
        if !self.check_and_stamp_cooldown(ctx, *uuid, cfg.command_cooldown_secs) {
            return;
        }

        let seq = self.next_seq(*uuid);
        let waiter = FetchWaiter {
            target_uuid: *uuid,
            target_name: name.clone(),
            requested_skin: skin_name.clone(),
            expected_seq: seq,
            notify_sender: Some(ctx.sender.clone()),
            persist_override: existing_override.is_some(),
            fallback_to_default: false,
            preapplied_default: false,
            clear_if_not_found: false,
            is_admin_set: false,
        };
        let pending = if lang.is_en() {
            format!("§a[Skins] §fRefreshing skin §b{skin_name}§f...")
        } else {
            format!("§a[皮肤] §f正在强制刷新皮肤 §b{skin_name}§f...")
        };
        self.submit_fetch(ctx, &skin_name, true, waiter, &pending);
    }

    fn handle_self_set(&self, ctx: &CommandContext, cfg: &SkinsConfig, skin_name: &str) {
        let lang = ctx.server.language();
        if ctx.args.len() != 1 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f参数错误，请输入 §e/skin §f查看用法。",
                "§c[Skins] §fInvalid arguments. Run §e/skin §ffor usage.",
            )));
            return;
        }
        let CommandSender::Player { uuid, name } = &ctx.sender else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c[皮肤] §f控制台请使用 §e/skin set <在线玩家> <皮肤名>§f。",
                "§c[Skins] §fFrom console, use §e/skin set <online_player> <skin>§f.",
            )));
            return;
        };
        if !is_valid_mc_username(skin_name) {
            let msg = if lang.is_en() {
                format!(
                    "§c[Skins] §fInvalid skin name §e{skin_name} §f(must be 1-16 letters, numbers, or underscores)."
                )
            } else {
                format!(
                    "§c[皮肤] §f无效的皮肤名称 §e{skin_name}§f（需为 1-16 位字母、数字或下划线）。"
                )
            };
            ctx.reply(ChatComponent::from_legacy_str(&msg));
            return;
        }
        if !self.check_and_stamp_cooldown(ctx, *uuid, cfg.command_cooldown_secs) {
            return;
        }

        let seq = self.next_seq(*uuid);
        if let Some(cached) = self.storage.get_valid_cached(skin_name, cfg.cache_ttl_secs) {
            self.storage.set_override(*uuid, skin_name.to_string());
            let _ = ctx
                .server
                .set_player_skin(*uuid, cached.value, cached.signature);
            let msg = if lang.is_en() {
                format!("§a[Skins] §fYour skin has been changed to §b{skin_name}§f!")
            } else {
                format!("§a[皮肤] §f皮肤已成功切换为 §b{skin_name}§f！")
            };
            ctx.reply(ChatComponent::from_legacy_str(&msg));
            return;
        }

        let waiter = FetchWaiter {
            target_uuid: *uuid,
            target_name: name.clone(),
            requested_skin: skin_name.to_string(),
            expected_seq: seq,
            notify_sender: Some(ctx.sender.clone()),
            persist_override: true,
            fallback_to_default: false,
            preapplied_default: false,
            clear_if_not_found: false,
            is_admin_set: false,
        };
        let pending = if lang.is_en() {
            format!("§a[Skins] §fFetching skin §b{skin_name}§f, please wait...")
        } else {
            format!("§a[皮肤] §f正在获取皮肤 §b{skin_name}§f，请稍候...")
        };
        self.submit_fetch(ctx, skin_name, false, waiter, &pending);
    }
}

impl CommandHandler for SkinCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "skin".to_string(),
            aliases: vec!["sr".to_string(), "skins".to_string()],
            description: self
                .language
                .tr(
                    "皮肤修复与实时换肤指令（SkinsRestorer 风格）",
                    "Restore and change player skins live (SkinsRestorer style)",
                )
                .to_string(),
            usage: self
                .language
                .tr(
                    "/skin <玩家名 | update | clear [玩家] | set <玩家> <皮肤名> | reload>",
                    "/skin <player | update | clear [player] | set <player> <skin> | reload>",
                )
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(first) = ctx.args.first().map(|s| s.trim()) else {
            self.send_usage(ctx);
            return Ok(());
        };
        if first.is_empty() || first.eq_ignore_ascii_case("help") {
            self.send_usage(ctx);
            return Ok(());
        }
        if first.eq_ignore_ascii_case("reload") {
            self.handle_reload(ctx);
            return Ok(());
        }

        let cfg = self.config.read().clone();
        if !cfg.enabled {
            ctx.reply(ChatComponent::from_legacy_str(ctx.server.language().tr(
                "§c[皮肤] §f皮肤插件当前已在配置中禁用。",
                "§c[Skins] §fThe skins plugin is currently disabled in configuration.",
            )));
            return Ok(());
        }

        match first.to_ascii_lowercase().as_str() {
            "update" => self.handle_update(ctx, &cfg),
            "clear" | "reset" => self.handle_clear(ctx, &cfg),
            "set" => self.handle_admin_set(ctx, &cfg),
            _ => self.handle_self_set(ctx, &cfg, first),
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let is_admin = Self::has_admin_perm(ctx);
        match ctx.args.len() {
            0 | 1 => {
                let prefix = ctx
                    .args
                    .first()
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let mut candidates = BTreeSet::new();
                for sub in ["update", "clear", "reset"] {
                    if sub.starts_with(&prefix) {
                        candidates.insert(sub.to_string());
                    }
                }
                if is_admin {
                    for sub in ["set", "reload"] {
                        if sub.starts_with(&prefix) {
                            candidates.insert(sub.to_string());
                        }
                    }
                }
                for p in ctx.server.online_players() {
                    if p.username.to_ascii_lowercase().starts_with(&prefix) {
                        candidates.insert(p.username);
                    }
                }
                candidates.into_iter().collect()
            }
            2 => {
                let sub = ctx.args[0].to_ascii_lowercase();
                if is_admin && matches!(sub.as_str(), "set" | "clear" | "reset") {
                    let prefix = ctx.args[1].to_ascii_lowercase();
                    let mut names: Vec<String> = ctx
                        .server
                        .online_players()
                        .into_iter()
                        .map(|p| p.username)
                        .filter(|name| name.to_ascii_lowercase().starts_with(&prefix))
                        .collect();
                    names.sort();
                    names.dedup();
                    names
                } else {
                    Vec::new()
                }
            }
            3 => {
                if is_admin && ctx.args[0].eq_ignore_ascii_case("set") {
                    let prefix = ctx.args[2].to_ascii_lowercase();
                    let mut candidates = BTreeSet::new();
                    for p in ctx.server.online_players() {
                        if p.username.to_ascii_lowercase().starts_with(&prefix) {
                            candidates.insert(p.username);
                        }
                    }
                    for cached in self.storage.cached_skin_names() {
                        if cached.starts_with(&prefix) {
                            candidates.insert(cached);
                        }
                    }
                    candidates.into_iter().collect()
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }
}
