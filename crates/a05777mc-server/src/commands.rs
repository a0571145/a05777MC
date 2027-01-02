//! Built-in server commands registered under `"a05777mc"` in [`CommandRegistry`].

use crate::anticheat_bridge::sync_player_anticheat_perms;
use crate::server::ServerInner;
use a05777mc_anticheat::{AnticheatEngine, CheckType};
use a05777mc_plugin::{
    CommandContext, CommandHandler, CommandRegistry, CommandSender, CommandSpec,
    DefaultPermissionManager, ServerHandle,
};
use a05777mc_types::{
    offline_uuid, BlockPos, BlockState, ChatComponent, GameMode, ItemStack, Location,
    ServerConfig, ServerLanguage, MC_VERSION_1_8_9, PROTOCOL_VERSION_1_8_9,
};
use a05777mc_world::block;
use std::collections::BTreeSet;
use std::sync::{Arc, Weak};
use uuid::Uuid;

/// Registers all built-in a05777MC server commands under plugin id `"a05777mc"`.
pub fn register_builtin_commands(server: &Arc<ServerInner>) {
    register_builtin_commands_inner(server, true);
}

/// Registers built-in a05777MC server commands before plugin enable, deferring core `/tell`
/// (`/msg`, `/w`) until after plugins enable so social plugins such as `a05777mc-social` can
/// own private messaging cleanly without command/alias collision warnings.
pub(crate) fn register_builtin_commands_pre_plugins(server: &Arc<ServerInner>) {
    register_builtin_commands_inner(server, false);
}

/// Registers the built-in `/tell` (`/msg`, `/w`) fallback command after plugins enable when no
/// enabled plugin has already claimed `/tell` or `/msg`.
pub(crate) fn register_builtin_tell_if_absent(server: &Arc<ServerInner>) {
    let has_dm_cmd = server.commands.list_commands().iter().any(|spec| {
        spec.name == "tell"
            || spec.name == "msg"
            || spec.aliases.iter().any(|a| a == "tell" || a == "msg")
    });
    if !has_dm_cmd {
        server.commands.register(
            "a05777mc",
            Arc::new(TellCommand {
                server: Some(Arc::downgrade(server)),
                lang: server.config.language,
            }),
        );
    }
}

fn register_builtin_commands_inner(server: &Arc<ServerInner>, include_tell: bool) {
    let reg = &server.commands;
    let reg_weak = Arc::downgrade(reg);
    let perms_weak = Arc::downgrade(&server.permissions);
    let ac_weak = Arc::downgrade(&server.anticheat);
    let srv_weak = Arc::downgrade(server);

    register_with_deps_for_language_inner(
        reg,
        reg_weak,
        perms_weak,
        Some(ac_weak),
        Some(srv_weak),
        server.config.language,
        include_tell,
    );
}

/// Registers built-in commands with explicit registry/permission/anticheat/optional-server handles
/// (defaulting `CommandSpec` descriptions to [`ServerLanguage::Zh`]).
pub fn register_with_deps(
    reg: &Arc<CommandRegistry>,
    reg_weak: Weak<CommandRegistry>,
    perms_weak: Weak<DefaultPermissionManager>,
    ac_weak: Option<Weak<AnticheatEngine>>,
    srv_weak: Option<Weak<ServerInner>>,
) {
    register_with_deps_for_language(
        reg,
        reg_weak,
        perms_weak,
        ac_weak,
        srv_weak,
        ServerLanguage::Zh,
    );
}

/// Registers built-in commands with explicit [`ServerLanguage`] for localized `/help` metadata.
pub fn register_with_deps_for_language(
    reg: &Arc<CommandRegistry>,
    reg_weak: Weak<CommandRegistry>,
    perms_weak: Weak<DefaultPermissionManager>,
    ac_weak: Option<Weak<AnticheatEngine>>,
    srv_weak: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
) {
    register_with_deps_for_language_inner(reg, reg_weak, perms_weak, ac_weak, srv_weak, lang, true);
}

fn register_with_deps_for_language_inner(
    reg: &Arc<CommandRegistry>,
    reg_weak: Weak<CommandRegistry>,
    perms_weak: Weak<DefaultPermissionManager>,
    ac_weak: Option<Weak<AnticheatEngine>>,
    srv_weak: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
    include_tell: bool,
) {
    let mut handlers: Vec<Arc<dyn CommandHandler>> = vec![
        Arc::new(HelpCommand { reg: reg_weak, lang }),
        Arc::new(ListCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(PluginsCommand { lang }),
        Arc::new(VersionCommand { lang }),
        Arc::new(SayCommand { lang }),
        Arc::new(GamemodeCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(TpCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(TimeCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(SetblockCommand { lang }),
        Arc::new(GiveCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(KickCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(BanCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(UnbanCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(BanListCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(OpCommand {
            perms: perms_weak.clone(),
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(DeopCommand {
            perms: perms_weak,
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(StopCommand { lang }),
        Arc::new(TpsCommand { lang }),
        Arc::new(SaveAllCommand { lang }),
        Arc::new(BungeeCommand {
            server: srv_weak.clone(),
            lang,
        }),
        Arc::new(AnticheatCommand {
            anticheat: ac_weak,
            server: srv_weak.clone(),
            lang,
        }),
    ];
    if include_tell {
        handlers.push(Arc::new(TellCommand {
            server: srv_weak,
            lang,
        }));
    }

    for handler in handlers {
        reg.register("a05777mc", handler);
    }
}

struct HelpCommand {
    reg: Weak<CommandRegistry>,
    lang: ServerLanguage,
}

impl CommandHandler for HelpCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "help".to_string(),
            aliases: vec!["?".to_string()],
            description: self
                .lang
                .tr("查看服务器可用指令列表", "List available server commands")
                .to_string(),
            usage: self.lang.tr("/help [指令名]", "/help [command]").to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(reg) = self.reg.upgrade() else {
            return Ok(());
        };
        let lang = ctx.server.language();
        let specs = reg.list_commands();
        if let Some(query) = ctx.args.first() {
            let needle = query.trim_start_matches('/').to_ascii_lowercase();
            let found = specs.iter().find(|s| {
                (s.name == needle || s.aliases.iter().any(|a| a.eq_ignore_ascii_case(&needle)))
                    && s.permission
                        .as_deref()
                        .is_none_or(|perm| ctx.permissions.has_permission(&ctx.sender, perm))
            });
            if let Some(found) = found {
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!(
                        "§e/{} §7— §f{} §8(Usage: {})",
                        found.name, found.description, found.usage
                    )
                } else {
                    format!(
                        "§e/{} §7— §f{} §8（用法：{}）",
                        found.name, found.description, found.usage
                    )
                }));
            } else {
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§cCommand '{query}' not found. Type /help to list available commands.")
                } else {
                    format!("§c未找到指令 '{query}'，请输入 /help 查看可用指令。")
                }));
            }
            return Ok(());
        }

        ctx.reply(ChatComponent::from_legacy_str(lang.tr(
            "§6=== a05777MC 服务器指令列表 ===",
            "§6=== a05777MC Server Commands ===",
        )));
        for spec in specs {
            if let Some(ref perm) = spec.permission {
                if !ctx.permissions.has_permission(&ctx.sender, perm) {
                    continue;
                }
            }
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§e{} §7- §f{}",
                spec.usage, spec.description
            )));
        }
        Ok(())
    }
}

struct ListCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for ListCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "list".to_string(),
            aliases: vec!["who".to_string(), "online".to_string()],
            description: self
                .lang
                .tr("查看当前在线玩家列表", "List currently online players")
                .to_string(),
            usage: "/list".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let max = ctx.server.config().network.max_players;
        let names: Vec<String> = if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
            srv.players
                .iter()
                .map(|entry| {
                    let p = entry.value();
                    format!("{} ({})", p.profile.name, p.version_name)
                })
                .collect()
        } else {
            ctx.server
                .online_players()
                .iter()
                .map(|p| format!("{} ({})", p.username, p.version_name))
                .collect()
        };
        let count = names.len();
        let line = if names.is_empty() {
            if lang.is_en() {
                format!("§aOnline players (0/{max}): None")
            } else {
                format!("§a当前在线玩家 (0/{max})：暂无玩家在线")
            }
        } else if lang.is_en() {
            format!("§aOnline players ({count}/{max}): {}", names.join(", "))
        } else {
            format!("§a当前在线玩家 ({count}/{max})：{}", names.join(", "))
        };
        ctx.reply(ChatComponent::from_legacy_str(&line));
        Ok(())
    }
}

/// Redacts password arguments from sensitive authentication commands before logging
/// or formatting command strings.
///
/// - Direct auth commands (`/login`, `/l`, `/register`, `/reg`, `/changepassword`, `/cp`,
///   `/unregister`, with optional namespace prefix and case-insensitive matching) have all
///   arguments after the command token replaced with `***`.
/// - Admin auth subcommands (`/auth register <player> <pass...>` and
///   `/auth changepassword|cp|passwd <player> <pass...>`, also supporting optional namespace
///   prefix and case-insensitive matching) preserve `<player>` and replace all subsequent
///   password arguments with `***`.
/// - Non-sensitive commands and commands without password arguments are returned unchanged.
pub fn redact_sensitive_command(raw: &str) -> String {
    let trimmed = raw.trim();
    let body = trimmed.trim_start_matches(|c: char| c == '/' || c.is_whitespace());
    if body.is_empty() {
        return raw.to_string();
    }
    let prefix = trimmed[..trimmed.len() - body.len()].trim_end();

    let mut parts = body.split_whitespace();
    let Some(cmd_token) = parts.next() else {
        return raw.to_string();
    };
    let base_cmd = cmd_token
        .rsplit_once(':')
        .map_or(cmd_token, |(_, name)| name)
        .to_ascii_lowercase();

    match base_cmd.as_str() {
        "login" | "l" | "register" | "reg" | "changepassword" | "cp" | "unregister" => {
            if parts.next().is_some() {
                format!("{prefix}{cmd_token} ***")
            } else {
                raw.to_string()
            }
        }
        "auth" => {
            let Some(sub_token) = parts.next() else {
                return raw.to_string();
            };
            let sub_lower = sub_token.to_ascii_lowercase();
            if matches!(
                sub_lower.as_str(),
                "register" | "reg" | "changepassword" | "cp" | "passwd"
            ) {
                let Some(player_token) = parts.next() else {
                    return raw.to_string();
                };
                if parts.next().is_some() {
                    return format!("{prefix}{cmd_token} {sub_token} {player_token} ***");
                }
            }
            raw.to_string()
        }
        _ => raw.to_string(),
    }
}

/// Returns the canonical display name for built-in plugins (identical in both Chinese and English
/// server modes), falling back to `meta.name` for third-party plugins.
pub fn localized_plugin_name(
    meta: &a05777mc_plugin::PluginMetadata,
    _lang: ServerLanguage,
) -> &str {
    match meta.id.as_str() {
        "a05777mc-auth" => "Auth",
        "a05777mc-bedwars" => "BedWars",
        "a05777mc-bwaddons" => "BedWarsAddons",
        "a05777mc-duels" => "Duels",
        "a05777mc-example-plugin" => "ExamplePlugin",
        "a05777mc-killtitle" => "KillTitle",
        "a05777mc-lobby" => "Lobby",
        "a05777mc-moderation" => "Moderation",
        "a05777mc-owner-announcer" => "OwnerAnnouncer",
        "a05777mc-replay" => "Replay",
        "a05777mc-skins" => "Skins",
        "a05777mc-skywars" => "SkyWars",
        "a05777mc-social" => "Social",
        _ => &meta.name,
    }
}

struct PluginsCommand {
    lang: ServerLanguage,
}

impl CommandHandler for PluginsCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "plugins".to_string(),
            aliases: vec!["pl".to_string()],
            description: self
                .lang
                .tr("列出已加载的服务器插件", "List loaded server plugins")
                .to_string(),
            usage: "/plugins".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let plugins = ctx.server.loaded_plugins();
        if plugins.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§e已加载插件 (0)：无",
                "§eLoaded plugins (0): None",
            )));
        } else {
            let formatted: Vec<String> = plugins
                .iter()
                .map(|p| format!("{} v{}", localized_plugin_name(p, lang), p.version))
                .collect();
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§aLoaded plugins ({}): {}", plugins.len(), formatted.join(", "))
            } else {
                format!("§a已加载插件 ({})：{}", plugins.len(), formatted.join(", "))
            }));
        }
        Ok(())
    }
}

struct VersionCommand {
    lang: ServerLanguage,
}

impl CommandHandler for VersionCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "version".to_string(),
            aliases: vec!["ver".to_string(), "about".to_string()],
            description: self
                .lang
                .tr(
                    "查看 a05777MC 服务器核心与协议版本信息",
                    "Show server core and protocol version info",
                )
                .to_string(),
            usage: "/version".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let cfg = ctx.server.config();
        let client_info = ctx
            .sender
            .uuid()
            .and_then(|u| {
                let name = ctx.server.player_version_name(u)?;
                let proto = ctx.server.player_protocol_version(u)?;
                Some(if lang.is_en() {
                    format!(" §7| §bYour Client: {name} (Protocol {proto})")
                } else {
                    format!(" §7| §b当前客户端：{name}（协议号 {proto}）")
                })
            })
            .unwrap_or_default();

        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!(
                "§ba05777MC v{} — Minecraft {MC_VERSION_1_8_9} - 26.4.1+ (Core {PROTOCOL_VERSION_1_8_9}, Supported {}..={}){client_info}",
                env!("CARGO_PKG_VERSION"),
                cfg.multiversion.min_protocol,
                cfg.multiversion.max_protocol
            )
        } else {
            format!(
                "§ba05777MC v{} — 支持 Minecraft {MC_VERSION_1_8_9} - 26.4.1+（核心协议 {PROTOCOL_VERSION_1_8_9}，兼容协议 {}..={}）{client_info}",
                env!("CARGO_PKG_VERSION"),
                cfg.multiversion.min_protocol,
                cfg.multiversion.max_protocol
            )
        }));
        Ok(())
    }
}

struct SayCommand {
    lang: ServerLanguage,
}

impl CommandHandler for SayCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "say".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("向全服玩家广播公告消息", "Broadcast an announcement to all players")
                .to_string(),
            usage: self
                .lang
                .tr("/say <消息内容>", "/say <message>")
                .to_string(),
            permission: Some("a05777mc.command.say".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/say <消息内容>",
                "§cUsage: /say <message>",
            )));
            return Ok(());
        }
        let text = ctx.args.join(" ");
        ctx.server.broadcast(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§d[Broadcast - {}] {text}", ctx.sender.name())
        } else {
            format!("§d[全服广播 - {}] {text}", ctx.sender.name())
        }));
        Ok(())
    }
}

struct TellCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for TellCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tell".to_string(),
            aliases: vec!["msg".to_string(), "w".to_string()],
            description: self
                .lang
                .tr("向指定玩家发送私聊消息", "Send a private message to a player")
                .to_string(),
            usage: self
                .lang
                .tr("/tell <玩家名> <消息内容>", "/tell <player> <message>")
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.len() < 2 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/tell <玩家名> <消息内容>",
                "§cUsage: /tell <player> <message>",
            )));
            return Ok(());
        }
        if let Some(sender_uuid) = ctx.sender.uuid() {
            let mod_api = ctx
                .services
                .get::<Arc<dyn a05777mc_plugin::ModerationApi>>()
                .or_else(|| {
                    self.server
                        .as_ref()
                        .and_then(Weak::upgrade)
                        .and_then(|srv| srv.services.get::<Arc<dyn a05777mc_plugin::ModerationApi>>())
                });
            if let Some(mute) = mod_api.and_then(|m| m.active_mute(sender_uuid)) {
                let reason = mute.reason.trim();
                let notice = if lang.is_en() {
                    if reason.is_empty() {
                        "§cYou are currently muted and cannot send private messages.".to_string()
                    } else {
                        format!(
                            "§cYou are currently muted and cannot send private messages (reason: §f{reason}§c)."
                        )
                    }
                } else if reason.is_empty() {
                    "§c你当前正处于禁言状态，无法发送私聊消息。".to_string()
                } else {
                    format!("§c你当前正处于禁言状态，无法发送私聊消息（原因：§f{reason}§c）。")
                };
                ctx.reply(ChatComponent::from_legacy_str(&notice));
                return Ok(());
            }
        }
        let target_name = &ctx.args[0];
        let Some(target) = ctx.server.get_player_by_name(target_name) else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§cPlayer '{target_name}' is not online.")
            } else {
                format!("§c玩家 '{target_name}' 当前不在线。")
            }));
            return Ok(());
        };
        let msg = ctx.args[1..].join(" ");
        let incoming = if lang.is_en() {
            format!("§7§o{} whispers to you: ", ctx.sender.name())
        } else {
            format!("§7§o{} 悄悄对你说：", ctx.sender.name())
        };
        let outgoing = if lang.is_en() {
            format!("§7§oYou whisper to {}: ", target.username)
        } else {
            format!("§7§o你悄悄对 {} 说：", target.username)
        };
        let _ = ctx.server.send_message(
            target.uuid,
            ChatComponent::from_legacy_str(&incoming).extra(ChatComponent::text(msg.clone())),
        );
        ctx.reply(ChatComponent::from_legacy_str(&outgoing).extra(ChatComponent::text(msg)));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, self.server.as_ref(), 0)
    }
}

fn gamemode_label(mode: GameMode, lang: ServerLanguage) -> &'static str {
    match (mode, lang) {
        (GameMode::Survival, ServerLanguage::Zh) => "生存模式 (Survival)",
        (GameMode::Creative, ServerLanguage::Zh) => "创造模式 (Creative)",
        (GameMode::Adventure, ServerLanguage::Zh) => "冒险模式 (Adventure)",
        (GameMode::Spectator, ServerLanguage::Zh) => "旁观模式 (Spectator)",
        (GameMode::Survival, ServerLanguage::En) => "Survival",
        (GameMode::Creative, ServerLanguage::En) => "Creative",
        (GameMode::Adventure, ServerLanguage::En) => "Adventure",
        (GameMode::Spectator, ServerLanguage::En) => "Spectator",
    }
}

struct GamemodeCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for GamemodeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "gamemode".to_string(),
            aliases: vec!["gm".to_string()],
            description: self
                .lang
                .tr("切换玩家的游戏模式", "Change a player's gamemode")
                .to_string(),
            usage: self
                .lang
                .tr("/gamemode <模式> [玩家名]", "/gamemode <mode> [player]")
                .to_string(),
            permission: Some("a05777mc.command.gamemode".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/gamemode <survival|creative|adventure|spectator> [玩家名]",
                "§cUsage: /gamemode <survival|creative|adventure|spectator> [player]",
            )));
            return Ok(());
        }
        let Some(mode) = GameMode::from_str_name(&ctx.args[0]) else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!(
                    "§cInvalid gamemode '{}'. Choose: survival, creative, adventure, spectator.",
                    ctx.args[0]
                )
            } else {
                format!(
                    "§c无效的游戏模式 '{}'，可选：survival、creative、adventure、spectator。",
                    ctx.args[0]
                )
            }));
            return Ok(());
        };

        let target_uuid = if let Some(player_name) = ctx.args.get(1) {
            let Some(p) = ctx.server.get_player_by_name(player_name) else {
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§cOnline player '{player_name}' not found.")
                } else {
                    format!("§c未找到在线玩家 '{player_name}'。")
                }));
                return Ok(());
            };
            p.uuid
        } else if let Some(uuid) = ctx.sender.uuid() {
            uuid
        } else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c控制台执行时必须指定目标玩家：/gamemode <模式> <玩家名>",
                "§cConsole must specify a target player: /gamemode <mode> <player>",
            )));
            return Ok(());
        };

        ctx.server.set_gamemode(target_uuid, mode)?;
        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§aGamemode set to: {}", gamemode_label(mode, lang))
        } else {
            format!("§a已将游戏模式切换为：{}", gamemode_label(mode, lang))
        }));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() <= 1 {
            let prefix = ctx
                .args
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            ["survival", "creative", "adventure", "spectator"]
                .into_iter()
                .filter(|m| m.starts_with(&prefix))
                .map(str::to_owned)
                .collect()
        } else {
            complete_player_name(ctx, self.server.as_ref(), 1)
        }
    }
}

struct TpCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for TpCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tp".to_string(),
            aliases: vec!["teleport".to_string()],
            description: self
                .lang
                .tr(
                    "将玩家传送至指定坐标或目标玩家位置",
                    "Teleport a player to coordinates or another player",
                )
                .to_string(),
            usage: self
                .lang
                .tr(
                    "/tp [目标玩家] <目标玩家 | x y z>",
                    "/tp [player] <target | x y z>",
                )
                .to_string(),
            permission: Some("a05777mc.command.tp".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        match ctx.args.len() {
            1 => {
                let Some(src_uuid) = ctx.sender.uuid() else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c控制台执行时必须同时指定被传送玩家和目标玩家。",
                        "§cConsole must specify both source and destination players.",
                    )));
                    return Ok(());
                };
                let Some(dest) = ctx.server.get_player_by_name(&ctx.args[0]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cOnline player '{}' not found.", ctx.args[0])
                    } else {
                        format!("§c未找到在线玩家 '{}'。", ctx.args[0])
                    }));
                    return Ok(());
                };
                let src_world = ctx.server.player_world(src_uuid);
                if src_world.as_deref() != Some(dest.world.as_str()) {
                    ctx.server
                        .transfer_player_world(src_uuid, &dest.world, dest.location);
                } else {
                    ctx.server.teleport_player(src_uuid, dest.location)?;
                }
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aTeleported you to {}.", dest.username)
                } else {
                    format!("§a已将你传送至 {} 的位置。", dest.username)
                }));
            }
            2 => {
                let Some(src) = ctx.server.get_player_by_name(&ctx.args[0]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cOnline player '{}' not found.", ctx.args[0])
                    } else {
                        format!("§c未找到在线玩家 '{}'。", ctx.args[0])
                    }));
                    return Ok(());
                };
                let Some(dest) = ctx.server.get_player_by_name(&ctx.args[1]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cOnline player '{}' not found.", ctx.args[1])
                    } else {
                        format!("§c未找到在线玩家 '{}'。", ctx.args[1])
                    }));
                    return Ok(());
                };
                if src.world != dest.world {
                    ctx.server
                        .transfer_player_world(src.uuid, &dest.world, dest.location);
                } else {
                    ctx.server.teleport_player(src.uuid, dest.location)?;
                }
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aTeleported {} to {}.", src.username, dest.username)
                } else {
                    format!("§a已将 {} 传送至 {} 的位置。", src.username, dest.username)
                }));
            }
            3 => {
                let Some(src_uuid) = ctx.sender.uuid() else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c控制台执行时必须指定玩家名：/tp <玩家名> <x> <y> <z>",
                        "§cConsole must specify a player: /tp <player> <x> <y> <z>",
                    )));
                    return Ok(());
                };
                let x: f64 = ctx.args[0].parse()?;
                let y: f64 = ctx.args[1].parse()?;
                let z: f64 = ctx.args[2].parse()?;
                if !x.is_finite()
                    || !y.is_finite()
                    || !z.is_finite()
                    || x.abs() > 30_000_000.0
                    || z.abs() > 30_000_000.0
                    || y.abs() > 10_000.0
                {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c传送坐标无效或超出合法世界边界。",
                        "§cInvalid coordinates or outside world bounds.",
                    )));
                    return Ok(());
                }
                let (yaw, pitch) = ctx
                    .server
                    .get_player(src_uuid)
                    .map(|p| (p.location.yaw, p.location.pitch))
                    .unwrap_or((0.0, 0.0));
                let loc = Location::new(x, y, z, yaw, pitch, false);
                ctx.server.teleport_player(src_uuid, loc)?;
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aTeleported to ({x}, {y}, {z}).")
                } else {
                    format!("§a已传送至坐标 ({x}, {y}, {z})。")
                }));
            }
            4 => {
                let Some(src) = ctx.server.get_player_by_name(&ctx.args[0]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cOnline player '{}' not found.", ctx.args[0])
                    } else {
                        format!("§c未找到在线玩家 '{}'。", ctx.args[0])
                    }));
                    return Ok(());
                };
                let x: f64 = ctx.args[1].parse()?;
                let y: f64 = ctx.args[2].parse()?;
                let z: f64 = ctx.args[3].parse()?;
                if !x.is_finite()
                    || !y.is_finite()
                    || !z.is_finite()
                    || x.abs() > 30_000_000.0
                    || z.abs() > 30_000_000.0
                    || y.abs() > 10_000.0
                {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c传送坐标无效或超出合法世界边界。",
                        "§cInvalid coordinates or outside world bounds.",
                    )));
                    return Ok(());
                }
                let loc = Location::new(x, y, z, src.location.yaw, src.location.pitch, false);
                ctx.server.teleport_player(src.uuid, loc)?;
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aTeleported {} to ({x}, {y}, {z}).", src.username)
                } else {
                    format!("§a已将 {} 传送至坐标 ({x}, {y}, {z})。", src.username)
                }));
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§c用法：/tp [目标玩家] <目标玩家 | x y z>",
                    "§cUsage: /tp [player] <target | x y z>",
                )));
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let idx = ctx.args.len().saturating_sub(1);
        complete_player_name(ctx, self.server.as_ref(), idx)
    }
}

struct TimeCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for TimeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "time".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("查询或修改当前世界时间", "Query or change the world time")
                .to_string(),
            usage: self
                .lang
                .tr("/time <set|add|query> [数值]", "/time <set|add|query> [value]")
                .to_string(),
            permission: Some("a05777mc.command.time".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(sub) = ctx.args.first().map(|s| s.to_ascii_lowercase()) else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/time <set|add|query> [数值]",
                "§cUsage: /time <set|add|query> [value]",
            )));
            return Ok(());
        };
        let player_world = ctx
            .sender
            .uuid()
            .and_then(|u| ctx.server.player_world(u))
            .zip(self.server.as_ref().and_then(Weak::upgrade))
            .filter(|(w, srv)| srv.worlds.get_world(w).is_some());

        match sub.as_str() {
            "query" => {
                let t = match &player_world {
                    Some((w, srv)) => srv.world_time_in(w).unwrap_or_else(|| ctx.server.world_time()),
                    None => ctx.server.world_time(),
                };
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aCurrent world time: {t} ticks")
                } else {
                    format!("§a当前世界时间：{t} ticks")
                }));
            }
            "set" => {
                let Some(raw) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/time set <ticks|day|noon|night|midnight>",
                        "§cUsage: /time set <ticks|day|noon|night|midnight>",
                    )));
                    return Ok(());
                };
                let ticks = match raw.to_ascii_lowercase().as_str() {
                    "day" => 1000,
                    "noon" => 6000,
                    "night" => 13000,
                    "midnight" => 18000,
                    other => other.parse::<i64>()?,
                };
                let wrapped = ticks.rem_euclid(24_000);
                if let Some((w, srv)) = &player_world {
                    srv.set_world_time_in(w, wrapped);
                } else {
                    ctx.server.set_world_time(wrapped);
                }
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aWorld time set to {wrapped} ticks")
                } else {
                    format!("§a已将世界时间设置为：{wrapped} ticks")
                }));
            }
            "add" => {
                let Some(raw) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/time add <ticks>",
                        "§cUsage: /time add <ticks>",
                    )));
                    return Ok(());
                };
                let delta: i64 = raw.parse()?;
                let cur = match &player_world {
                    Some((w, srv)) => srv.world_time_in(w).unwrap_or_else(|| ctx.server.world_time()),
                    None => ctx.server.world_time(),
                };
                let next = (i128::from(cur) + i128::from(delta)).rem_euclid(24_000) as i64;
                if let Some((w, srv)) = &player_world {
                    srv.set_world_time_in(w, next);
                } else {
                    ctx.server.set_world_time(next);
                }
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aAdded {delta} ticks (current time: {next} ticks)")
                } else {
                    format!("§a已增加 {delta} ticks（当前世界时间：{next} ticks）")
                }));
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§c用法：/time <set|add|query> [数值]",
                    "§cUsage: /time <set|add|query> [value]",
                )));
            }
        }
        Ok(())
    }
}

struct SetblockCommand {
    lang: ServerLanguage,
}

impl CommandHandler for SetblockCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "setblock".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("在指定世界坐标放置方块", "Place a block at coordinates")
                .to_string(),
            usage: self
                .lang
                .tr(
                    "/setblock <x> <y> <z> <方块ID或名称> [数据值]",
                    "/setblock <x> <y> <z> <block> [data]",
                )
                .to_string(),
            permission: Some("a05777mc.command.setblock".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.len() < 4 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/setblock <x> <y> <z> <方块ID或名称> [数据值]",
                "§cUsage: /setblock <x> <y> <z> <block> [data]",
            )));
            return Ok(());
        }
        let x: i32 = ctx.args[0].parse()?;
        let y: i32 = ctx.args[1].parse()?;
        let z: i32 = ctx.args[2].parse()?;
        if !(0..256).contains(&y) || x.unsigned_abs() > 30_000_000 || z.unsigned_abs() > 30_000_000 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c坐标超出合法世界边界（X/Z 须在 ±30000000 内，Y 须在 0..256 内）。",
                "§cCoordinates out of bounds (X/Z within ±30000000, Y within 0..256).",
            )));
            return Ok(());
        }
        let block_id = if let Ok(id) = ctx.args[3].parse::<u16>() {
            if block::block_name(id).is_none() {
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§cUnknown block ID '{id}'.")
                } else {
                    format!("§c未知方块 ID '{id}'。")
                }));
                return Ok(());
            }
            id
        } else if let Some(id) = block::block_id_by_name(&ctx.args[3]) {
            id
        } else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§cUnknown block '{}'.", ctx.args[3])
            } else {
                format!("§c未知方块 '{}'。", ctx.args[3])
            }));
            return Ok(());
        };
        let meta: u8 = if let Some(m) = ctx.args.get(4) {
            m.parse::<u8>()? & 0x0F
        } else {
            0
        };
        let pos = BlockPos::new(x, y, z);
        let state = BlockState::new(block_id, meta);
        if let Some(world_name) = ctx.sender.uuid().and_then(|u| ctx.server.player_world(u)) {
            ctx.server.set_block_in(&world_name, pos, state);
        } else {
            ctx.server.set_block(pos, state)?;
        }
        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§aPlaced block {block_id}:{meta} at ({x}, {y}, {z}).")
        } else {
            format!("§a已在 ({x}, {y}, {z}) 放置方块 {block_id}:{meta}。")
        }));
        Ok(())
    }
}

fn item_id_by_name(name: &str) -> Option<i16> {
    let trimmed = name.trim().to_ascii_lowercase();
    let short = trimmed.strip_prefix("minecraft:").unwrap_or(&trimmed);
    match short {
        "iron_ingot" => Some(265),
        "gold_ingot" => Some(266),
        "diamond" => Some(264),
        "emerald" => Some(388),
        "diamond_sword" => Some(276),
        "iron_sword" => Some(267),
        "stone_sword" => Some(272),
        "wooden_sword" => Some(268),
        "bow" => Some(261),
        "arrow" => Some(262),
        "golden_apple" => Some(322),
        "ender_pearl" => Some(368),
        "fire_charge" => Some(385),
        "shears" => Some(359),
        "water_bucket" => Some(326),
        "milk_bucket" => Some(335),
        "egg" => Some(344),
        "snowball" => Some(332),
        "stick" => Some(280),
        "potion" => Some(373),
        "compass" => Some(345),
        "nether_star" => Some(399),
        "bed" => Some(355),
        _ => None,
    }
}

fn is_valid_1_8_9_item_id(id: i16) -> bool {
    if id <= 0 {
        return false;
    }
    block::block_name(id as u16).is_some()
        || (256..=431).contains(&id)
        || (2256..=2267).contains(&id)
}

fn resolve_target_uuid(ctx: &CommandContext, name: &str) -> Result<uuid::Uuid, String> {
    if let Some(online) = ctx.server.get_player_by_name(name) {
        return Ok(online.uuid);
    }
    if let Ok(explicit_uuid) = uuid::Uuid::parse_str(name) {
        return Ok(explicit_uuid);
    }
    let cfg = ctx.server.config();
    if !cfg.network.online_mode && !cfg.bungeecord.enabled {
        return Ok(offline_uuid(name));
    }
    Err(if ctx.server.language().is_en() {
        format!(
            "§cPlayer '{name}' is offline in online/proxy mode and their UUID cannot be derived; wait for them to join or pass their UUID directly."
        )
    } else {
        format!(
            "§c在线/代理模式下玩家 '{name}' 当前不在线，无法推断其正版 UUID；请待其上线后操作或直接传入 UUID。"
        )
    })
}

struct GiveCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for GiveCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "give".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("给予指定玩家物品", "Give an item to a player")
                .to_string(),
            usage: self
                .lang
                .tr(
                    "/give <玩家名> <物品ID或名称> [数量] [耐久/数据值]",
                    "/give <player> <item> [amount] [data]",
                )
                .to_string(),
            permission: Some("a05777mc.command.give".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.len() < 2 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/give <玩家名> <物品ID或名称> [数量] [耐久/数据值]",
                "§cUsage: /give <player> <item> [amount] [data]",
            )));
            return Ok(());
        }
        let Some(target_snap) = ctx.server.get_player_by_name(&ctx.args[0]) else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§cOnline player '{}' not found.", ctx.args[0])
            } else {
                format!("§c未找到在线玩家 '{}'。", ctx.args[0])
            }));
            return Ok(());
        };
        let item_id: i16 = if let Ok(id) = ctx.args[1].parse::<i16>() {
            if !is_valid_1_8_9_item_id(id) {
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§cInvalid item ID '{id}' (not a valid 1.8.9 item or block ID).")
                } else {
                    format!("§c无效物品 ID '{id}'（非合法 1.8.9 物品或方块 ID）。")
                }));
                return Ok(());
            }
            id
        } else if let Some(id) = item_id_by_name(&ctx.args[1]) {
            id
        } else if let Some(id) = block::block_id_by_name(&ctx.args[1]) {
            if id == 0 {
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§c不能给予空气物品 (0)。",
                    "§cCannot give air (0).",
                )));
                return Ok(());
            }
            id as i16
        } else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§cUnknown item '{}'.", ctx.args[1])
            } else {
                format!("§c无效物品 '{}'。", ctx.args[1])
            }));
            return Ok(());
        };
        let count: i8 = ctx
            .args
            .get(2)
            .map(|s| s.parse::<i32>())
            .transpose()?
            .unwrap_or(1)
            .clamp(1, 64) as i8;
        let damage: i16 = ctx
            .args
            .get(3)
            .map(|s| s.parse::<i16>())
            .transpose()?
            .unwrap_or(0);

        let stack = ItemStack::new(item_id, count, damage);
        if ctx.server.give_item(target_snap.uuid, stack) {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!(
                    "§aGave {} x{count} item (ID {item_id}:{damage}).",
                    target_snap.username
                )
            } else {
                format!(
                    "§a已给予 {} {count} 个物品（ID {item_id}:{damage}）。",
                    target_snap.username
                )
            }));
        } else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!(
                    "§cFailed to give item: {}'s inventory is full or player went offline.",
                    target_snap.username
                )
            } else {
                format!(
                    "§c玩家 {} 的背包已满或已离线，未能发放物品。",
                    target_snap.username
                )
            }));
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, self.server.as_ref(), 0)
    }
}

struct KickCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for KickCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "kick".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("将指定在线玩家踢出服务器", "Kick an online player from the server")
                .to_string(),
            usage: self
                .lang
                .tr("/kick <玩家名> [原因]", "/kick <player> [reason]")
                .to_string(),
            permission: Some("a05777mc.command.kick".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/kick <玩家名> [原因]",
                "§cUsage: /kick <player> [reason]",
            )));
            return Ok(());
        }
        let Some(target) = ctx.server.get_player_by_name(&ctx.args[0]) else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§cOnline player '{}' not found.", ctx.args[0])
            } else {
                format!("§c未找到在线玩家 '{}'。", ctx.args[0])
            }));
            return Ok(());
        };
        let reason = if ctx.args.len() > 1 {
            ctx.args[1..].join(" ")
        } else {
            lang.tr(
                "你已被管理员踢出服务器。",
                "You have been kicked by an administrator.",
            )
            .to_string()
        };
        ctx.server
            .kick_player(target.uuid, ChatComponent::from_legacy_str(&reason))?;
        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§aKicked {} — Reason: {reason}", target.username)
        } else {
            format!("§a已踢出玩家 {}，原因：{reason}", target.username)
        }));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, self.server.as_ref(), 0)
    }
}

struct BanCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for BanCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "ban".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr(
                    "永久封禁指定玩家（支持在线/离线名或 UUID）",
                    "Permanently ban a player by username or UUID",
                )
                .to_string(),
            usage: self
                .lang
                .tr("/ban <玩家名|UUID> [原因]", "/ban <player|uuid> [reason]")
                .to_string(),
            permission: Some("a05777mc.command.ban".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(raw_target) = ctx.args.first() else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/ban <玩家名|UUID> [原因]",
                "§cUsage: /ban <player|uuid> [reason]",
            )));
            return Ok(());
        };
        let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c封禁系统当前不可用（服务端实例未挂载）。",
                "§cBan system is currently unavailable (server instance not attached).",
            )));
            return Ok(());
        };

        let (target_uuid, target_name, online_player) =
            if let Some(online) = ctx.server.get_player_by_name(raw_target) {
                let uuid = online.uuid;
                let username = online.username.clone();
                (Some(uuid), Some(username), Some(online))
            } else if let Ok(parsed_uuid) = Uuid::parse_str(raw_target) {
                let online = ctx.server.get_player(parsed_uuid);
                let online_name = online.as_ref().map(|p| p.username.clone());
                (Some(parsed_uuid), online_name, online)
            } else {
                let cfg = ctx.server.config();
                let derived_uuid = (!cfg.network.online_mode && !cfg.bungeecord.enabled)
                    .then(|| offline_uuid(raw_target));
                (derived_uuid, Some(raw_target.clone()), None)
            };

        let reason = if ctx.args.len() > 1 {
            ctx.args[1..].join(" ")
        } else {
            lang.tr(
                "你已被管理员永久封禁。",
                "You have been permanently banned by an administrator.",
            )
            .to_string()
        };
        let source = match &ctx.sender {
            CommandSender::Console => "Console".to_string(),
            CommandSender::Player { name, .. } => name.clone(),
        };

        srv.ban_player(target_uuid, target_name.as_deref(), &reason, &source);

        if let Some(online) = online_player {
            let kick_msg = if lang.is_en() {
                format!(
                    "§cYou have been permanently banned from this server.\n§7Reason: §f{reason}"
                )
            } else {
                format!("§c你已被永久封禁。\n§7原因：§f{reason}")
            };
            let _ = ctx
                .server
                .kick_player(online.uuid, ChatComponent::from_legacy_str(&kick_msg));
        }

        let target_label = target_name
            .or_else(|| target_uuid.map(|u| u.to_string()))
            .unwrap_or_else(|| raw_target.clone());
        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§aPermanently banned {target_label} — Reason: {reason}")
        } else {
            format!("§a已永久封禁玩家 {target_label}，原因：{reason}")
        }));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, self.server.as_ref(), 0)
    }
}

struct UnbanCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for UnbanCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "unban".to_string(),
            aliases: vec!["pardon".to_string()],
            description: self
                .lang
                .tr(
                    "解除指定玩家的封禁状态",
                    "Unban (pardon) a banned player by username or UUID",
                )
                .to_string(),
            usage: self
                .lang
                .tr("/unban <玩家名|UUID>", "/unban <player|uuid>")
                .to_string(),
            permission: Some("a05777mc.command.unban".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if ctx.args.len() != 1 {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/unban <玩家名|UUID>",
                "§cUsage: /unban <player|uuid>",
            )));
            return Ok(());
        }
        let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c封禁系统当前不可用（服务端实例未挂载）。",
                "§cBan system is currently unavailable (server instance not attached).",
            )));
            return Ok(());
        };

        let target = &ctx.args[0];
        let perm_entry = srv.unban_player(target);
        let mod_api = ctx
            .services
            .get::<Arc<dyn a05777mc_plugin::ModerationApi>>()
            .or_else(|| srv.services.get::<Arc<dyn a05777mc_plugin::ModerationApi>>());
        let mut removed_tempban = mod_api
            .as_ref()
            .is_some_and(|m| m.remove_tempban_by_target(target));
        if let (Some(ref entry), Some(ref m)) = (&perm_entry, &mod_api) {
            if let Some(ref name) = entry.name {
                if !name.eq_ignore_ascii_case(target) {
                    removed_tempban |= m.remove_tempban_by_target(name);
                }
            }
            if let Some(uuid) = entry.uuid {
                let uuid_str = uuid.to_string();
                if !uuid_str.eq_ignore_ascii_case(target) {
                    removed_tempban |= m.remove_tempban_by_target(&uuid_str);
                }
            }
        }
        if let Some(entry) = perm_entry {
            let label = match (entry.name.as_deref(), entry.uuid) {
                (Some(name), Some(uuid)) => format!("{name} ({uuid})"),
                (Some(name), None) => name.to_string(),
                (None, Some(uuid)) => uuid.to_string(),
                (None, None) => target.clone(),
            };
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§aUnbanned player {label}.")
            } else {
                format!("§a已解除玩家 {label} 的封禁。")
            }));
        } else if removed_tempban {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§aUnbanned player {target}.")
            } else {
                format!("§a已解除玩家 {target} 的封禁。")
            }));
        } else {
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§ePlayer '{target}' is not currently banned.")
            } else {
                format!("§e玩家 '{target}' 当前未被封禁。")
            }));
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() > 1 {
            return Vec::new();
        }
        let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) else {
            return Vec::new();
        };
        let prefix = ctx
            .args
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let mut candidates = BTreeSet::new();
        for entry in srv.list_bans() {
            if let Some(name) = entry.name {
                if name.to_ascii_lowercase().starts_with(&prefix) {
                    candidates.insert(name);
                }
            }
            if let Some(uuid) = entry.uuid {
                let uuid_str = uuid.to_string();
                if uuid_str.starts_with(&prefix) {
                    candidates.insert(uuid_str);
                }
            }
        }
        candidates.into_iter().collect()
    }
}

struct BanListCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for BanListCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "banlist".to_string(),
            aliases: vec!["bans".to_string()],
            description: self
                .lang
                .tr("查看当前所有已封禁玩家列表", "List all currently banned players")
                .to_string(),
            usage: "/banlist".to_string(),
            permission: Some("a05777mc.command.banlist".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c封禁系统当前不可用（服务端实例未挂载）。",
                "§cBan system is currently unavailable (server instance not attached).",
            )));
            return Ok(());
        };

        let bans = srv.list_bans();
        if bans.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§e当前没有被封禁的玩家。",
                "§eNo banned players.",
            )));
            return Ok(());
        }

        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§6=== Banned Players ({}) ===", bans.len())
        } else {
            format!("§6=== 已封禁玩家列表 ({}) ===", bans.len())
        }));
        for entry in bans {
            let target_label = match (entry.name.as_deref(), entry.uuid) {
                (Some(name), Some(uuid)) => format!("{name} ({uuid})"),
                (Some(name), None) => name.to_string(),
                (None, Some(uuid)) => uuid.to_string(),
                (None, None) => lang.tr("未知", "Unknown").to_string(),
            };
            let source = if entry.source.is_empty() {
                lang.tr("未知", "Unknown")
            } else {
                entry.source.as_str()
            };
            let reason = if entry.reason.is_empty() {
                lang.tr("无", "None")
            } else {
                entry.reason.as_str()
            };
            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                format!("§c- {target_label} §7| Reason: §f{reason} §7| By: §e{source}")
            } else {
                format!("§c- {target_label} §7| 原因：§f{reason} §7| 操作者：§e{source}")
            }));
        }
        Ok(())
    }
}

struct OpCommand {
    perms: Weak<DefaultPermissionManager>,
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for OpCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "op".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("授予指定玩家管理员 (OP) 权限", "Grant operator (OP) status to a player")
                .to_string(),
            usage: self.lang.tr("/op <玩家名>", "/op <player>").to_string(),
            permission: Some("a05777mc.command.op".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(name) = ctx.args.first() else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/op <玩家名>",
                "§cUsage: /op <player>",
            )));
            return Ok(());
        };
        let Some(perms) = self.perms.upgrade() else {
            return Ok(());
        };
        let uuid = match resolve_target_uuid(ctx, name) {
            Ok(u) => u,
            Err(msg) => {
                ctx.reply(ChatComponent::from_legacy_str(&msg));
                return Ok(());
            }
        };
        if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
            let op_name = ctx
                .server
                .get_player(uuid)
                .map(|p| p.username)
                .or_else(|| Uuid::parse_str(name).is_err().then(|| name.clone()));
            srv.add_op_and_persist(uuid, op_name);
            sync_player_anticheat_perms(&srv, uuid);
        } else {
            perms.add_op(uuid);
        }
        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§aGranted server operator (OP) status to {name}.")
        } else {
            format!("§a已授予 {name} 服务器管理员 (OP) 权限。")
        }));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, self.server.as_ref(), 0)
    }
}

struct DeopCommand {
    perms: Weak<DefaultPermissionManager>,
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for DeopCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "deop".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("撤销指定玩家的管理员 (OP) 权限", "Revoke operator (OP) status from a player")
                .to_string(),
            usage: self.lang.tr("/deop <玩家名>", "/deop <player>").to_string(),
            permission: Some("a05777mc.command.deop".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some(name) = ctx.args.first() else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c用法：/deop <玩家名>",
                "§cUsage: /deop <player>",
            )));
            return Ok(());
        };
        let Some(perms) = self.perms.upgrade() else {
            return Ok(());
        };
        let uuid = match resolve_target_uuid(ctx, name) {
            Ok(u) => u,
            Err(msg) => {
                ctx.reply(ChatComponent::from_legacy_str(&msg));
                return Ok(());
            }
        };
        if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
            let _ = srv.remove_op_and_persist(uuid);
            sync_player_anticheat_perms(&srv, uuid);
        } else {
            perms.remove_op(uuid);
        }
        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§eRevoked server operator (OP) status from {name}.")
        } else {
            format!("§e已撤销 {name} 的服务器管理员 (OP) 权限。")
        }));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, self.server.as_ref(), 0)
    }
}

struct StopCommand {
    lang: ServerLanguage,
}

impl CommandHandler for StopCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "stop".to_string(),
            aliases: vec!["shutdown".to_string()],
            description: self
                .lang
                .tr("安全保存世界并关闭服务器", "Save worlds and gracefully stop the server")
                .to_string(),
            usage: "/stop".to_string(),
            permission: Some("a05777mc.command.stop".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        ctx.reply(ChatComponent::from_legacy_str(
            ctx.server
                .language()
                .tr("§e正在安全关闭服务器...", "§eShutting down the server safely..."),
        ));
        ctx.server.request_shutdown();
        Ok(())
    }
}

struct TpsCommand {
    lang: ServerLanguage,
}

impl CommandHandler for TpsCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tps".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("查看服务器当前实时 TPS", "Show current server ticks per second (TPS)")
                .to_string(),
            usage: "/tps".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let tps = ctx.server.tps();
        let code = if tps >= 19.0 {
            "§a"
        } else if tps >= 15.0 {
            "§e"
        } else {
            "§c"
        };
        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("{code}Server TPS: {tps:.2}")
        } else {
            format!("{code}服务器实时 TPS：{tps:.2}")
        }));
        Ok(())
    }
}

struct SaveAllCommand {
    lang: ServerLanguage,
}

impl CommandHandler for SaveAllCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "save-all".to_string(),
            aliases: vec!["save".to_string()],
            description: self
                .lang
                .tr("立即将所有已修改的区块保存至磁盘", "Save all modified world chunks to disk")
                .to_string(),
            usage: "/save-all".to_string(),
            permission: Some("a05777mc.command.save".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let server = Arc::clone(&ctx.server);
            let sender = ctx.sender.clone();
            rt.spawn_blocking(move || match server.save_world() {
                Ok(()) => {
                    reply_to_sender(
                        server.as_ref(),
                        &sender,
                        ChatComponent::from_legacy_str(
                            lang.tr("§a已保存所有世界区块数据。", "§aSaved all world chunks."),
                        ),
                    );
                }
                Err(err) => {
                    reply_to_sender(
                        server.as_ref(),
                        &sender,
                        ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!("§cFailed to save world chunks: {err}")
                        } else {
                            format!("§c保存世界区块数据失败：{err}")
                        }),
                    );
                }
            });
            return Ok(());
        }
        ctx.server.save_world()?;
        ctx.reply(ChatComponent::from_legacy_str(
            lang.tr("§a已保存所有世界区块数据。", "§aSaved all world chunks."),
        ));
        Ok(())
    }
}

struct BungeeCommand {
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for BungeeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "bungee".to_string(),
            aliases: Vec::new(),
            description: self
                .lang
                .tr("发送 BungeeCord 跨服代理插件消息", "Send BungeeCord proxy plugin messages")
                .to_string(),
            usage: self
                .lang
                .tr(
                    "/bungee <connect <子服名> [玩家名] | servers | server | count <子服名>>",
                    "/bungee <connect <server> [player] | servers | server | count <server>>",
                )
                .to_string(),
            permission: Some("a05777mc.command.bungee".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let usage = lang.tr(
            "§c用法：/bungee <connect <子服名> [玩家名] | servers | server | count <子服名>>",
            "§cUsage: /bungee <connect <server> [player] | servers | server | count <server>>",
        );
        let no_relay = lang.tr(
            "§c当前没有在线玩家可用于中继 BungeeCord 消息。",
            "§cNo online player available to relay BungeeCord plugin messages.",
        );
        let Some(sub) = ctx.args.first().map(|s| s.to_ascii_lowercase()) else {
            ctx.reply(ChatComponent::from_legacy_str(usage));
            return Ok(());
        };

        let relay_uuid = ctx.sender.uuid().or_else(|| {
            if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
                srv.players.iter().next().map(|entry| *entry.key())
            } else {
                ctx.server.online_players().first().map(|p| p.uuid)
            }
        });

        match sub.as_str() {
            "connect" => {
                let Some(server_name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/bungee connect <子服名> [玩家名]",
                        "§cUsage: /bungee connect <server> [player]",
                    )));
                    return Ok(());
                };
                if let Some(target_name) = ctx.args.get(2) {
                    let Some(via) = relay_uuid else {
                        ctx.reply(ChatComponent::from_legacy_str(no_relay));
                        return Ok(());
                    };
                    ctx.bungee.connect_other(via, target_name, server_name)?;
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§aRequested BungeeCord to send {target_name} to server {server_name}.")
                    } else {
                        format!("§a已请求 BungeeCord 将 {target_name} 传送至子服 {server_name}。")
                    }));
                } else if let Some(uuid) = ctx.sender.uuid() {
                    ctx.bungee.connect_player(uuid, server_name)?;
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§aConnecting you to server {server_name}...")
                    } else {
                        format!("§a正在将你连接至子服 {server_name}...")
                    }));
                } else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c控制台执行时必须指定玩家：/bungee connect <子服名> <玩家名>",
                        "§cConsole must specify a player: /bungee connect <server> <player>",
                    )));
                }
            }
            "servers" => {
                let Some(via) = relay_uuid else {
                    ctx.reply(ChatComponent::from_legacy_str(no_relay));
                    return Ok(());
                };
                ctx.bungee.request_servers(via)?;
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§e已请求 BungeeCord 子服列表。",
                    "§eRequested BungeeCord server list.",
                )));
            }
            "server" => {
                let Some(via) = relay_uuid else {
                    ctx.reply(ChatComponent::from_legacy_str(no_relay));
                    return Ok(());
                };
                ctx.bungee.request_current_server(via)?;
                ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                    "§e已请求当前所在的 BungeeCord 子服名称。",
                    "§eRequested current BungeeCord server name.",
                )));
            }
            "count" => {
                let Some(server_name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/bungee count <子服名>",
                        "§cUsage: /bungee count <server>",
                    )));
                    return Ok(());
                };
                let Some(via) = relay_uuid else {
                    ctx.reply(ChatComponent::from_legacy_str(no_relay));
                    return Ok(());
                };
                ctx.bungee.request_player_count(via, server_name)?;
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§eRequested player count for server '{server_name}'.")
                } else {
                    format!("§e已请求子服 '{server_name}' 的在线人数。")
                }));
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(usage));
            }
        }
        Ok(())
    }
}

struct AnticheatCommand {
    anticheat: Option<Weak<AnticheatEngine>>,
    server: Option<Weak<ServerInner>>,
    lang: ServerLanguage,
}

impl CommandHandler for AnticheatCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "ac".to_string(),
            aliases: vec!["anticheat".to_string()],
            description: self
                .lang
                .tr("管理 a05777MC 核心反作弊引擎", "Manage the built-in anticheat engine")
                .to_string(),
            usage: self
                .lang
                .tr(
                    "/ac <status | alerts | violations <玩家> | exempt <玩家> [on|off] | reset <玩家> | toggle <检测项> | reload>",
                    "/ac <status | alerts | violations <player> | exempt <player> [on|off] | reset <player> | toggle <check> | reload>",
                )
                .to_string(),
            permission: Some("a05777mc.anticheat.admin".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let usage = lang.tr(
            "§c用法：/ac <status | alerts | violations <玩家> | exempt <玩家> [on|off] | reset <玩家> | toggle <检测项> | reload>",
            "§cUsage: /ac <status | alerts | violations <player> | exempt <player> [on|off] | reset <player> | toggle <check> | reload>",
        );
        let Some(ac) = self.anticheat.as_ref().and_then(Weak::upgrade) else {
            ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                "§c反作弊引擎尚未挂载。",
                "§cAnticheat engine is not attached.",
            )));
            return Ok(());
        };
        let Some(sub) = ctx.args.first().map(|s| s.to_ascii_lowercase()) else {
            ctx.reply(ChatComponent::from_legacy_str(usage));
            return Ok(());
        };

        match sub.as_str() {
            "status" => {
                let cfg = ac.config();
                let enabled_checks = CheckType::ALL
                    .iter()
                    .filter(|c| cfg.check_config(c.config_key()).enabled)
                    .count();
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!(
                        "§b[AntiCheat Status] Engine: {} | Checks Enabled: {}/{} | Lag Comp: {}ms | Max Strict Ping: {}ms | Auto-Kick: {}",
                        if cfg.enabled { "ON" } else { "OFF" },
                        enabled_checks,
                        CheckType::ALL.len(),
                        cfg.lag_compensation_ms,
                        cfg.max_ping_for_strict_checks_ms,
                        if cfg.auto_kick_enabled { "ON" } else { "OFF" }
                    )
                } else {
                    format!(
                        "§b[反作弊状态] 总开关：{} | 已启用检测项：{}/{} | 延迟补偿：{}ms | 严格检测延迟上限：{}ms | 自动踢出：{}",
                        if cfg.enabled { "开启" } else { "关闭" },
                        enabled_checks,
                        CheckType::ALL.len(),
                        cfg.lag_compensation_ms,
                        cfg.max_ping_for_strict_checks_ms,
                        if cfg.auto_kick_enabled { "开启" } else { "关闭" }
                    )
                }));
            }
            "alerts" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§e控制台默认始终接收所有反作弊告警日志。",
                        "§eThe console always receives all anticheat alert logs.",
                    )));
                    return Ok(());
                };
                let enabled = ac.toggle_alerts(uuid);
                if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
                    if enabled {
                        srv.alerts_muted.remove(&uuid);
                    } else {
                        srv.alerts_muted.insert(uuid);
                    }
                }
                let code = if enabled { "§a" } else { "§e" };
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    let state_str = if enabled { "ENABLED" } else { "DISABLED" };
                    format!("{code}AntiCheat live alerts: {state_str}")
                } else {
                    let state_str = if enabled { "已开启" } else { "已关闭" };
                    format!("{code}反作弊实时告警：{state_str}")
                }));
            }
            "violations" | "vl" => {
                let Some(name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/ac violations <玩家名>",
                        "§cUsage: /ac violations <player>",
                    )));
                    return Ok(());
                };
                let uuid = match resolve_target_uuid(ctx, name) {
                    Ok(u) => u,
                    Err(msg) => {
                        ctx.reply(ChatComponent::from_legacy_str(&msg));
                        return Ok(());
                    }
                };
                let vls = ac.get_violations(uuid);
                if vls.is_empty() {
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§aPlayer {name} has no active violations.")
                    } else {
                        format!("§a玩家 {name} 当前无活跃违规记录。")
                    }));
                } else {
                    let mut parts: Vec<String> = vls
                        .iter()
                        .map(|(chk, vl)| format!("{}: {:.1}", chk.localized_name(lang), vl))
                        .collect();
                    parts.sort();
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§eViolations for {name}: {}", parts.join(", "))
                    } else {
                        format!("§e玩家 {name} 的违规记录：{}", parts.join(", "))
                    }));
                }
            }
            "exempt" => {
                let Some(name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/ac exempt <玩家名> [on|off]",
                        "§cUsage: /ac exempt <player> [on|off]",
                    )));
                    return Ok(());
                };
                let state = match ctx.args.get(2).map(|s| s.to_ascii_lowercase()).as_deref() {
                    None | Some("on" | "true" | "1") => true,
                    Some("off" | "false" | "0") => false,
                    Some(other) => {
                        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!("§cInvalid exemption state '{other}'. Usage: /ac exempt <player> [on|off]")
                        } else {
                            format!("§c无效的豁免状态 '{other}'，用法：/ac exempt <玩家名> [on|off]")
                        }));
                        return Ok(());
                    }
                };
                let Some(online) = ctx.server.get_player_by_name(name) else {
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cPlayer {name} is not online; cannot set session anticheat exemption.")
                    } else {
                        format!("§c玩家 {name} 当前不在线，无法为其设置会话级反作弊豁免。")
                    }));
                    return Ok(());
                };
                if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
                    if state {
                        srv.manual_exempt.insert(online.uuid);
                    } else {
                        srv.manual_exempt.remove(&online.uuid);
                    }
                    sync_player_anticheat_perms(&srv, online.uuid);
                    if !state && ac.is_player_exempt(online.uuid) {
                        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!(
                                "§eRemoved manual exemption for {}, but they remain exempt via OP or bypass permission.",
                                online.username
                            )
                        } else {
                            format!(
                                "§e已取消玩家 {} 的手动豁免，但该玩家仍因 OP 或绕过权限节点处于豁免状态。",
                                online.username
                            )
                        }));
                        return Ok(());
                    }
                } else {
                    ac.set_player_exempt(online.uuid, state);
                }
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    let state_str = if state { "ON" } else { "OFF" };
                    format!("§aSet anticheat exemption for {} to: {state_str}", online.username)
                } else {
                    let state_str = if state { "开启" } else { "关闭" };
                    format!("§a已将玩家 {} 的反作弊豁免状态设为：{state_str}", online.username)
                }));
            }
            "reset" => {
                let Some(name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/ac reset <玩家名>",
                        "§cUsage: /ac reset <player>",
                    )));
                    return Ok(());
                };
                let uuid = match resolve_target_uuid(ctx, name) {
                    Ok(u) => u,
                    Err(msg) => {
                        ctx.reply(ChatComponent::from_legacy_str(&msg));
                        return Ok(());
                    }
                };
                ac.reset_violations(uuid);
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aCleared anticheat violation levels for {name}.")
                } else {
                    format!("§a已清空玩家 {name} 的反作弊违规计数。")
                }));
            }
            "toggle" => {
                let Some(raw_check) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§c用法：/ac toggle <检测项>",
                        "§cUsage: /ac toggle <check>",
                    )));
                    return Ok(());
                };
                let Some(check) = CheckType::from_name(raw_check) else {
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§cUnknown anticheat check '{raw_check}'.")
                    } else {
                        format!("§c未知的反作弊检测项 '{raw_check}'。")
                    }));
                    return Ok(());
                };
                let current = ac.config().check_config(check.config_key()).enabled;
                let next = !current;
                ac.set_check_enabled(check, next);
                if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
                    let updated_ac = ac.config();
                    srv.anticheat_enabled
                        .store(updated_ac.enabled, std::sync::atomic::Ordering::Release);
                    srv.runtime_config.write().anticheat = updated_ac;
                }
                let code = if next { "§a" } else { "§e" };
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    let state_str = if next { "enabled" } else { "disabled" };
                    format!("{code}AntiCheat check {} is now {state_str}.", check.display_name())
                } else {
                    let state_str = if next { "开启" } else { "关闭" };
                    format!("{code}反作弊检测项 {} 已{state_str}。", check.display_name_zh())
                }));
            }
            "reload" => {
                let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) else {
                    ac.update_config(ctx.server.config().anticheat);
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§a已重新加载反作弊配置。",
                        "§aReloaded anticheat configuration.",
                    )));
                    return Ok(());
                };
                let run_reload = move |srv: Arc<ServerInner>,
                                       ac: Arc<AnticheatEngine>,
                                       server_handle: Arc<dyn ServerHandle>,
                                       sender: CommandSender,
                                       lang: ServerLanguage| {
                    let path = &srv.config_path;
                    let from_disk = path.is_file();
                    let cfg = if from_disk {
                        match ServerConfig::load_or_create(path) {
                            Ok(c) => {
                                if let Err(err) = c.validate() {
                                    reply_to_sender(
                                        server_handle.as_ref(),
                                        &sender,
                                        ChatComponent::from_legacy_str(&if lang.is_en() {
                                            format!(
                                                "§cConfig '{}' validation failed: {err}",
                                                path.display()
                                            )
                                        } else {
                                            format!(
                                                "§c配置文件 '{}' 校验失败：{err}",
                                                path.display()
                                            )
                                        }),
                                    );
                                    return;
                                }
                                c
                            }
                            Err(err) => {
                                reply_to_sender(
                                    server_handle.as_ref(),
                                    &sender,
                                    ChatComponent::from_legacy_str(&if lang.is_en() {
                                        format!(
                                            "§cFailed to reload config '{}': {err}",
                                            path.display()
                                        )
                                    } else {
                                        format!(
                                            "§c重新加载配置文件 '{}' 失败：{err}",
                                            path.display()
                                        )
                                    }),
                                );
                                return;
                            }
                        }
                    } else {
                        srv.runtime_config.read().clone()
                    };
                    ac.update_config(cfg.anticheat.clone());
                    srv.anticheat_enabled
                        .store(cfg.anticheat.enabled, std::sync::atomic::Ordering::Release);
                    // Only update the anticheat section so startup CLI overrides (--bind, --bungeecord,
                    // --world-gen, --plugins-dir, lobby_world, etc.) are never clobbered.
                    srv.runtime_config.write().anticheat = cfg.anticheat;
                    for player in srv.all_players() {
                        sync_player_anticheat_perms(&srv, player.profile.uuid);
                    }
                    if from_disk {
                        reply_to_sender(
                            server_handle.as_ref(),
                            &sender,
                            ChatComponent::from_legacy_str(&if lang.is_en() {
                                format!(
                                    "§aReloaded anticheat configuration from '{}'.",
                                    path.display()
                                )
                            } else {
                                format!("§a已从 '{}' 重新加载反作弊配置。", path.display())
                            }),
                        );
                    } else {
                        reply_to_sender(
                            server_handle.as_ref(),
                            &sender,
                            ChatComponent::from_legacy_str(&if lang.is_en() {
                                format!(
                                    "§eConfig '{}' does not exist; re-applied in-memory anticheat configuration.",
                                    path.display()
                                )
                            } else {
                                format!(
                                    "§e配置文件 '{}' 不存在，已按当前内存配置重新应用反作弊设置。",
                                    path.display()
                                )
                            }),
                        );
                    }
                };

                let server_handle = Arc::clone(&ctx.server);
                let sender = ctx.sender.clone();
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn_blocking(move || {
                        run_reload(srv, ac, server_handle, sender, lang);
                    });
                } else {
                    run_reload(srv, ac, server_handle, sender, lang);
                }
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(usage));
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if ctx.args.len() <= 1 {
            let prefix = ctx
                .args
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            ["status", "alerts", "violations", "exempt", "reset", "toggle", "reload"]
                .into_iter()
                .filter(|s| s.starts_with(&prefix))
                .map(str::to_owned)
                .collect()
        } else if ctx.args.len() == 2 && ctx.args[0].eq_ignore_ascii_case("toggle") {
            let prefix = ctx.args[1].to_ascii_lowercase();
            CheckType::ALL
                .iter()
                .map(|c| c.config_key().to_string())
                .filter(|name| name.starts_with(&prefix))
                .collect()
        } else {
            complete_player_name(ctx, self.server.as_ref(), 1)
        }
    }
}

fn reply_to_sender(server: &dyn ServerHandle, sender: &CommandSender, msg: ChatComponent) {
    match sender {
        CommandSender::Player { uuid, .. } => {
            let _ = server.send_message(*uuid, msg);
        }
        CommandSender::Console => {
            server.send_console_message(msg);
        }
    }
}

fn complete_player_name(
    ctx: &CommandContext,
    server: Option<&Weak<ServerInner>>,
    arg_idx: usize,
) -> Vec<String> {
    let prefix = ctx
        .args
        .get(arg_idx)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if let Some(srv) = server.and_then(Weak::upgrade) {
        return srv
            .players
            .iter()
            .filter_map(|entry| {
                let name = &entry.value().profile.name;
                name.to_ascii_lowercase()
                    .starts_with(&prefix)
                    .then(|| name.clone())
            })
            .collect();
    }
    ctx.server
        .online_players()
        .into_iter()
        .map(|p| p.username)
        .filter(|name| name.to_ascii_lowercase().starts_with(&prefix))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_anticheat::EmptyBlockLookup;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{
        read_utf, BungeeApi, CommandDispatchResult, CommandSender, PermissionProvider,
        PlayerSnapshot, ServerHandle, BUNGEECORD_CHANNEL,
    };
    use a05777mc_types::{AnticheatConfig, EntityId, GameProfile};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn setup_command_harness() -> (
        Arc<MockServerHandle>,
        Arc<CommandRegistry>,
        Arc<DefaultPermissionManager>,
        Arc<AnticheatEngine>,
    ) {
        let server = Arc::new(MockServerHandle::new());
        let reg = Arc::new(CommandRegistry::new());
        let perms = Arc::new(DefaultPermissionManager::new());
        let ac = Arc::new(AnticheatEngine::new(AnticheatConfig::default()));
        register_with_deps(
            &reg,
            Arc::downgrade(&reg),
            Arc::downgrade(&perms),
            Some(Arc::downgrade(&ac)),
            None,
        );
        (server, reg, perms, ac)
    }

    #[test]
    fn builtin_commands_help_version_tps_list_stop_save_op() {
        let (server, reg, perms, _ac) = setup_command_harness();
        let alice = GameProfile::offline("Alice");
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            alice.uuid,
            "Alice",
            Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true),
            addr,
        ));

        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let perms_dyn: Arc<dyn PermissionProvider> =
            Arc::clone(&perms) as Arc<dyn PermissionProvider>;
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        let alice_sender = CommandSender::Player {
            uuid: alice.uuid,
            name: "Alice".to_string(),
        };

        // Non-op player can run /version, /tps, /list, /help, /plugins
        for cmd in ["/version", "/tps", "/list", "/help", "/plugins"] {
            assert_eq!(
                reg.dispatch(
                    alice_sender.clone(),
                    cmd,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&perms_dyn),
                    bungee.clone(),
                ),
                CommandDispatchResult::Executed,
                "expected {cmd} to succeed"
            );
        }
        let alice_msgs: Vec<String> = server
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == alice.uuid)
            .map(|(_, c)| c.to_plain_text())
            .collect();
        assert!(alice_msgs
            .iter()
            .any(|m| m.contains("支持 Minecraft 1.8.9 - 26.4.1+")));
        assert!(alice_msgs.iter().any(|m| m.contains("服务器实时 TPS：")));
        assert!(alice_msgs.iter().any(|m| m.contains("当前在线玩家 (1/")));
        assert!(alice_msgs
            .iter()
            .any(|m| m.contains("=== a05777MC 服务器指令列表 ===")));
        assert!(alice_msgs.iter().any(|m| m.contains("已加载插件 (0)：无")));

        // Non-op player cannot run /stop or /ac
        assert!(matches!(
            reg.dispatch(
                alice_sender.clone(),
                "/stop",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::NoPermission(_)
        ));
        assert!(matches!(
            reg.dispatch(
                alice_sender.clone(),
                "/ac status",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::NoPermission(_)
        ));

        // Console ops Alice, then Alice runs /gamemode, /setblock, /time, /save-all, /bungee, /say, /tell, /tp, /give
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "op Alice",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert!(perms.is_op(alice.uuid));

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/gm creative",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            server.gamemode_changes().last().unwrap().1,
            GameMode::Creative
        );

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/setblock 2 4 2 diamond_block",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            srv_dyn.get_block_in("world", BlockPos::new(2, 4, 2)),
            BlockState::new(block::DIAMOND_BLOCK, 0)
        );

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/time set noon",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(srv_dyn.world_time(), 6000);

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/bungee connect lobby",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        let pms = server.plugin_messages();
        assert_eq!(pms.len(), 1);
        assert_eq!(pms[0].channel, BUNGEECORD_CHANNEL);
        let mut slice = pms[0].data.as_slice();
        assert_eq!(read_utf(&mut slice).unwrap(), "Connect");
        assert_eq!(read_utf(&mut slice).unwrap(), "lobby");

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/save-all",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(server.save_count(), 1);

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/say Hello World",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert!(server
            .broadcasts()
            .last()
            .unwrap()
            .to_plain_text()
            .contains("Hello World"));

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/tell Alice secret",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );

        assert_eq!(
            reg.dispatch(
                alice_sender.clone(),
                "/tp 10 70 -5",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            server.teleports().last().unwrap().1,
            Location::new(10.0, 70.0, -5.0, 0.0, 0.0, false)
        );

        assert_eq!(
            reg.dispatch(
                alice_sender,
                "/give Alice stone 16",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );

        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "deop Alice",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert!(!perms.is_op(alice.uuid));

        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "kick Alice Bye",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(server.kicks().len(), 1);

        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "stop",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee,
            ),
            CommandDispatchResult::Executed
        );
        assert!(server.is_shutdown_requested());
    }

    #[test]
    fn ac_admin_command_subcommands() {
        let (server, reg, perms, ac) = setup_command_harness();
        let mod_profile = GameProfile::offline("Staff");
        let cheater = GameProfile::offline("Cheater");
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);

        server.add_player(PlayerSnapshot::new(
            EntityId(10),
            mod_profile.uuid,
            "Staff",
            Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true),
            addr,
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(11),
            cheater.uuid,
            "Cheater",
            Location::new(2.0, 4.0, 0.0, 0.0, 0.0, true),
            addr,
        ));
        ac.on_player_join(
            mod_profile.uuid,
            "Staff",
            "world",
            Location::new(0.0, 4.0, 0.0, 0.0, 0.0, true),
            GameMode::Survival,
        );
        ac.on_player_join(
            cheater.uuid,
            "Cheater",
            "world",
            Location::new(2.0, 4.0, 0.0, 0.0, 0.0, true),
            GameMode::Survival,
        );
        // Trigger a BadPackets violation on Cheater (pitch 120 deg)
        let _ = ac.check_movement(
            cheater.uuid,
            "world",
            Location::new(2.0, 4.0, 0.0, 0.0, 120.0, true),
            &EmptyBlockLookup,
            100,
            1,
        );
        assert!(!ac.get_violations(cheater.uuid).is_empty());

        perms.grant_permission(mod_profile.uuid, "a05777mc.anticheat.admin");
        let staff_sender = CommandSender::Player {
            uuid: mod_profile.uuid,
            name: "Staff".to_string(),
        };
        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let perms_dyn: Arc<dyn PermissionProvider> =
            Arc::clone(&perms) as Arc<dyn PermissionProvider>;
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        for cmd in [
            "/ac status",
            "/ac alerts",
            "/ac violations Cheater",
            "/ac exempt Cheater on",
            "/ac exempt Cheater off",
            "/ac reset Cheater",
            "/ac toggle fly",
            "/ac toggle fly",
            "/ac reload",
        ] {
            assert_eq!(
                reg.dispatch(
                    staff_sender.clone(),
                    cmd,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&perms_dyn),
                    bungee.clone(),
                ),
                CommandDispatchResult::Executed,
                "expected {cmd} to succeed"
            );
        }

        assert!(ac.get_violations(cheater.uuid).is_empty());
        assert_eq!(ac.alert_subscribers(), vec![mod_profile.uuid]);
        assert!(ac.config().check_config("fly").enabled);

        let staff_msgs: Vec<String> = server
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == mod_profile.uuid)
            .map(|(_, c)| c.to_plain_text())
            .collect();
        assert!(staff_msgs.iter().any(|m| m.contains("[反作弊状态]")));
        assert!(staff_msgs
            .iter()
            .any(|m| m.contains("反作弊实时告警：已开启")));
        assert!(staff_msgs
            .iter()
            .any(|m| m.contains("玩家 Cheater 的违规记录") && m.contains("异常发包 (BadPackets)")));
        assert!(staff_msgs
            .iter()
            .any(|m| m.contains("反作弊检测项 飞行 (Fly) 已关闭")));
    }

    #[test]
    fn command_security_hardening_help_tell_setblock_give() {
        let (server, reg, perms, _ac) = setup_command_harness();

        let sender_profile = GameProfile::offline("NormalUser");
        let target_profile = GameProfile::offline("TargetUser");
        let admin_profile = GameProfile::offline("OpUser");
        let addr: std::net::SocketAddr = "127.0.0.1:25565".parse().unwrap();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            sender_profile.uuid,
            &sender_profile.name,
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            addr,
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            target_profile.uuid,
            &target_profile.name,
            Location::new(2.5, 64.0, 0.5, 0.0, 0.0, true),
            addr,
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            admin_profile.uuid,
            &admin_profile.name,
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            addr,
        ));
        perms.add_op(admin_profile.uuid);

        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let perms_dyn: Arc<dyn PermissionProvider> =
            Arc::clone(&perms) as Arc<dyn PermissionProvider>;
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        let user_sender = CommandSender::Player {
            uuid: sender_profile.uuid,
            name: sender_profile.name.clone(),
        };
        let admin_sender = CommandSender::Player {
            uuid: admin_profile.uuid,
            name: admin_profile.name.clone(),
        };

        // 1. `/help stop` hides admin-only command from non-OP players
        assert_eq!(
            reg.dispatch(
                user_sender.clone(),
                "/help stop",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        let user_help_msgs: Vec<String> = server
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == sender_profile.uuid)
            .map(|(_, c)| c.to_plain_text())
            .collect();
        assert!(
            user_help_msgs
                .iter()
                .any(|m| m.contains("未找到指令") || m.contains("未知指令")),
            "non-OP `/help stop` must hide admin command: {user_help_msgs:?}"
        );
        assert!(
            !user_help_msgs.iter().any(|m| m.contains("安全关闭")),
            "non-OP `/help stop` must not leak admin command description"
        );

        // 2. `/tell` must NOT parse untrusted `§` color codes in message payload
        assert_eq!(
            reg.dispatch(
                user_sender,
                "/tell TargetUser §c§lFAKE_ADMIN",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        let tell_to_target = server
            .sent_messages()
            .into_iter()
            .find(|(u, _)| *u == target_profile.uuid)
            .map(|(_, c)| c)
            .expect("target must receive tell message");
        assert!(
            tell_to_target.to_plain_text().contains("§c§lFAKE_ADMIN"),
            "tell payload must remain literal plain text, got: {:?}",
            tell_to_target
        );

        // 3. `/setblock` rejects OOB coordinates and unknown numeric IDs
        assert_eq!(
            reg.dispatch(
                admin_sender.clone(),
                "/setblock 30000001 64 0 stone",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            reg.dispatch(
                admin_sender.clone(),
                "/setblock 0 64 0 9999",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert!(server.set_block_in("world", BlockPos::new(1, 64, 1), BlockState::AIR));
        assert_eq!(
            server.get_block_in("world", BlockPos::new(0, 64, 0)),
            BlockState::AIR
        );

        // 4. `/give` rejects air (`0`), negative ID (`-5`), and named `"air"`
        for bad_give in [
            "/give TargetUser 0 1",
            "/give TargetUser -5 1",
            "/give TargetUser air 1",
        ] {
            assert_eq!(
                reg.dispatch(
                    admin_sender.clone(),
                    bad_give,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&perms_dyn),
                    bungee.clone(),
                ),
                CommandDispatchResult::Executed
            );
        }
        assert!(
            server.get_player_inventory(target_profile.uuid).iter().all(Option::is_none),
            "rejected /give commands must not grant any item"
        );
    }

    fn has_cjk(s: &str) -> bool {
        s.chars().any(|c| {
            ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || ('\u{3000}'..='\u{303F}').contains(&c)
                || ('\u{FF00}'..='\u{FFEF}').contains(&c)
        })
    }

    fn start_test_server_for_commands(
        lang: ServerLanguage,
    ) -> (tempfile::TempDir, crate::server::RunningServer) {
        let dir = tempfile::tempdir().expect("create temp data dir");
        let mut cfg = ServerConfig::default_for_language(lang);
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        let running = crate::server::ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .with_data_dir(dir.path())
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        (dir, running)
    }

    #[tokio::test]
    async fn ban_unban_pardon_banlist_zh_and_tab_complete() {
        let (_dir, running) = start_test_server_for_commands(ServerLanguage::Zh);
        let inner = running.server_inner_for_test();

        let mock = Arc::new(MockServerHandle::with_language(ServerLanguage::Zh));
        let mut mock_cfg = ServerConfig::default_for_language(ServerLanguage::Zh);
        mock_cfg.network.online_mode = false;
        mock.set_config(mock_cfg.clone());

        let reg = Arc::new(CommandRegistry::new());
        register_with_deps_for_language(
            &reg,
            Arc::downgrade(&reg),
            Arc::downgrade(&inner.permissions),
            Some(Arc::downgrade(&inner.anticheat)),
            Some(Arc::downgrade(&inner)),
            ServerLanguage::Zh,
        );

        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
        let perms_dyn: Arc<dyn PermissionProvider> =
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>;
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let griefer = GameProfile::offline("Griefer");
        let normal = GameProfile::offline("NormalUser");
        let uuid_target = GameProfile::offline("UuidTarget");
        mock.add_player(PlayerSnapshot::new(
            EntityId(101),
            griefer.uuid,
            "Griefer",
            Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            addr,
        ));
        mock.add_player(PlayerSnapshot::new(
            EntityId(102),
            normal.uuid,
            "NormalUser",
            Location::new(2.0, 64.0, 0.0, 0.0, 0.0, true),
            addr,
        ));
        mock.add_player(PlayerSnapshot::new(
            EntityId(103),
            uuid_target.uuid,
            "UuidTarget",
            Location::new(4.0, 64.0, 0.0, 0.0, 0.0, true),
            addr,
        ));

        let normal_sender = CommandSender::Player {
            uuid: normal.uuid,
            name: "NormalUser".to_string(),
        };

        // Negative tests: non-OP player cannot execute or tab-complete ban commands
        for cmd in [
            "/ban Griefer",
            "/unban Griefer",
            "/pardon Griefer",
            "/banlist",
            "/bans",
        ] {
            assert!(
                matches!(
                    reg.dispatch(
                        normal_sender.clone(),
                        cmd,
                        Arc::clone(&srv_dyn),
                        Arc::clone(&perms_dyn),
                        bungee.clone(),
                    ),
                    CommandDispatchResult::NoPermission(_)
                ),
                "non-OP must be denied {cmd}"
            );
        }
        assert!(reg
            .tab_complete(
                normal_sender.clone(),
                "/unban ",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            )
            .is_empty());

        // Empty banlist + missing-arg usage messages in ZH
        for cmd in ["/banlist", "/ban", "/unban"] {
            assert_eq!(
                reg.dispatch(
                    CommandSender::Console,
                    cmd,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&perms_dyn),
                    bungee.clone(),
                ),
                CommandDispatchResult::Executed
            );
        }
        let init_console: Vec<String> = mock
            .console_messages()
            .into_iter()
            .map(|c| c.to_plain_text())
            .collect();
        assert!(init_console
            .iter()
            .any(|m| m.contains("当前没有被封禁的玩家")));
        assert!(init_console.iter().any(|m| m.contains("用法：/ban")));
        assert!(init_console.iter().any(|m| m.contains("用法：/unban")));
        mock.clear_recorded();

        // 1. Ban online player by username -> kicks immediately and persists entry
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/ban Griefer Breaking rules",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        let kicks = mock.kicks();
        assert_eq!(kicks.len(), 1);
        assert_eq!(kicks[0].0, griefer.uuid);
        assert!(kicks[0].1.to_plain_text().contains("Breaking rules"));

        // 2. Ban online player by explicit UUID -> kicks immediately and records username + UUID
        let ban_uuid_cmd = format!("/ban {} UUID ban test", uuid_target.uuid);
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                &ban_uuid_cmd,
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(mock.kicks().len(), 2);
        assert_eq!(mock.kicks()[1].0, uuid_target.uuid);

        // 3. Ban offline player by username in offline mode -> derives offline UUID + default ZH reason
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/ban OfflineCheater",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );

        // 4. Ban offline player by explicit UUID
        let raw_uuid = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/ban 550e8400-e29b-41d4-a716-446655440000 Raw UUID ban",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );

        // 5. Ban offline username in online mode -> uuid = None, name = Some(...)
        let mut online_cfg = mock_cfg.clone();
        online_cfg.network.online_mode = true;
        mock.set_config(online_cfg);
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/ban PremiumOffline Online mode ban",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        mock.set_config(mock_cfg);

        let bans = inner.list_bans();
        assert_eq!(bans.len(), 5);
        assert!(bans.iter().any(|b| {
            b.uuid == Some(griefer.uuid)
                && b.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case("Griefer"))
                && b.reason == "Breaking rules"
                && b.source == "Console"
        }));
        assert!(bans.iter().any(|b| {
            b.uuid == Some(uuid_target.uuid)
                && b.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case("UuidTarget"))
                && b.reason == "UUID ban test"
        }));
        assert!(bans.iter().any(|b| {
            b.uuid == Some(offline_uuid("OfflineCheater")) && b.reason == "你已被管理员永久封禁。"
        }));
        assert!(bans
            .iter()
            .any(|b| b.uuid == Some(raw_uuid) && b.name.is_none() && b.reason == "Raw UUID ban"));
        assert!(bans.iter().any(|b| {
            b.uuid.is_none()
                && b.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case("PremiumOffline"))
                && b.reason == "Online mode ban"
        }));

        // /banlist and alias /bans output in ZH
        mock.clear_recorded();
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/banlist",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/bans",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        let banlist_msgs: Vec<String> = mock
            .console_messages()
            .into_iter()
            .map(|c| c.to_plain_text())
            .collect();
        assert!(banlist_msgs
            .iter()
            .any(|m| m.contains("已封禁玩家列表 (5)")));
        assert!(banlist_msgs
            .iter()
            .any(|m| m.contains("Breaking rules") && m.contains("Console")));
        assert!(banlist_msgs
            .iter()
            .any(|m| m.contains("550e8400-e29b-41d4-a716-446655440000")));

        // Tab completion for /unban & /pardon (names + UUIDs, case-insensitive prefix)
        let all_unban_tabs = reg.tab_complete(
            CommandSender::Console,
            "/unban ",
            Arc::clone(&srv_dyn),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        );
        assert!(all_unban_tabs
            .iter()
            .any(|s| s.eq_ignore_ascii_case("Griefer")));
        assert!(all_unban_tabs
            .iter()
            .any(|s| s == "550e8400-e29b-41d4-a716-446655440000"));

        let gri_tabs = reg.tab_complete(
            CommandSender::Console,
            "/unban GRI",
            Arc::clone(&srv_dyn),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        );
        assert_eq!(gri_tabs.len(), 1);
        assert!(gri_tabs[0].eq_ignore_ascii_case("Griefer"));

        let uuid_tabs = reg.tab_complete(
            CommandSender::Console,
            "/unban 550e8400-e29b",
            Arc::clone(&srv_dyn),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        );
        assert_eq!(uuid_tabs, ["550e8400-e29b-41d4-a716-446655440000"]);

        let pardon_tabs = reg.tab_complete(
            CommandSender::Console,
            "/pardon off",
            Arc::clone(&srv_dyn),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        );
        assert_eq!(pardon_tabs.len(), 1);
        assert!(pardon_tabs[0].eq_ignore_ascii_case("OfflineCheater"));

        assert!(reg
            .tab_complete(
                CommandSender::Console,
                "/unban Griefer extra",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            )
            .is_empty());

        // /unban and /pardon alias remove bans and report non-banned targets cleanly
        mock.clear_recorded();
        for cmd in [
            "/unban Griefer",
            "/unban Griefer",
            "/pardon 550e8400-e29b-41d4-a716-446655440000",
            "/pardon OfflineCheater",
            "/unban PremiumOffline",
            "/unban UuidTarget",
        ] {
            assert_eq!(
                reg.dispatch(
                    CommandSender::Console,
                    cmd,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&perms_dyn),
                    bungee.clone(),
                ),
                CommandDispatchResult::Executed,
                "expected {cmd} to execute"
            );
        }
        assert!(inner.list_bans().is_empty());

        let unban_msgs: Vec<String> = mock
            .console_messages()
            .into_iter()
            .map(|c| c.to_plain_text())
            .collect();
        assert!(unban_msgs.iter().any(|m| m.contains("已解除玩家")));
        assert!(unban_msgs.iter().any(|m| m.contains("当前未被封禁")));

        // Verify /op + /deop persist through ServerInner and OP player ban records player source
        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/op NormalUser",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert!(inner.permissions.is_op(normal.uuid));
        assert_eq!(
            reg.dispatch(
                normal_sender,
                "/ban PlayerByOp Abuse",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
            ),
            CommandDispatchResult::Executed
        );
        assert_eq!(inner.list_bans().len(), 1);
        assert_eq!(inner.list_bans()[0].source, "NormalUser");

        assert_eq!(
            reg.dispatch(
                CommandSender::Console,
                "/deop NormalUser",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms_dyn),
                bungee,
            ),
            CommandDispatchResult::Executed
        );
        assert!(!inner.permissions.is_op(normal.uuid));

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn ban_unban_banlist_english_zero_cjk() {
        let (_dir, running) = start_test_server_for_commands(ServerLanguage::En);
        let inner = running.server_inner_for_test();

        // Verify built-in commands registered by ServerBuilder::build() include ban/unban/banlist
        // with zero CJK in English mode.
        let builtin_specs = running.plugin_commands().list_commands();
        for cmd_name in ["ban", "unban", "banlist"] {
            let spec = builtin_specs
                .iter()
                .find(|s| s.name == cmd_name)
                .unwrap_or_else(|| panic!("missing built-in command '{cmd_name}'"));
            assert!(
                !has_cjk(&spec.description),
                "EN spec description for '{cmd_name}' has CJK: {}",
                spec.description
            );
            assert!(
                !has_cjk(&spec.usage),
                "EN spec usage for '{cmd_name}' has CJK: {}",
                spec.usage
            );
        }

        let mock = Arc::new(MockServerHandle::with_language(ServerLanguage::En));
        let mut mock_cfg = ServerConfig::default_for_language(ServerLanguage::En);
        mock_cfg.network.online_mode = false;
        mock.set_config(mock_cfg);

        let reg = Arc::new(CommandRegistry::new());
        register_with_deps_for_language(
            &reg,
            Arc::downgrade(&reg),
            Arc::downgrade(&inner.permissions),
            Some(Arc::downgrade(&inner.anticheat)),
            Some(Arc::downgrade(&inner)),
            ServerLanguage::En,
        );

        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
        let perms_dyn: Arc<dyn PermissionProvider> =
            Arc::clone(&inner.permissions) as Arc<dyn PermissionProvider>;
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let target = GameProfile::offline("EnglishTarget");
        mock.add_player(PlayerSnapshot::new(
            EntityId(201),
            target.uuid,
            "EnglishTarget",
            Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            addr,
        ));

        for cmd in [
            "/help",
            "/help ban",
            "/help unban",
            "/help banlist",
            "/banlist",
            "/ban",
            "/unban",
            "/ban EnglishTarget",
            "/banlist",
            "/bans",
            "/unban NotBannedPlayer",
            "/pardon EnglishTarget",
        ] {
            assert_eq!(
                reg.dispatch(
                    CommandSender::Console,
                    cmd,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&perms_dyn),
                    bungee.clone(),
                ),
                CommandDispatchResult::Executed,
                "expected EN command '{cmd}' to succeed"
            );
        }

        let console_lines: Vec<String> = mock
            .console_messages()
            .into_iter()
            .map(|c| c.to_plain_text())
            .collect();
        assert!(console_lines
            .iter()
            .any(|m| m.contains("No banned players.")));
        assert!(console_lines.iter().any(|m| m.contains("Usage: /ban")));
        assert!(console_lines.iter().any(|m| m.contains("Usage: /unban")));
        assert!(console_lines
            .iter()
            .any(|m| m.contains("Permanently banned EnglishTarget")));
        assert!(console_lines
            .iter()
            .any(|m| m.contains("Banned Players (1)")));
        assert!(console_lines
            .iter()
            .any(|m| m.contains("is not currently banned")));
        assert!(console_lines.iter().any(|m| m.contains("Unbanned player")));

        for line in &console_lines {
            assert!(
                !has_cjk(line),
                "English command reply contained CJK characters: {line}"
            );
        }
        for (_, kick_msg) in mock.kicks() {
            let plain = kick_msg.to_plain_text();
            assert!(
                !has_cjk(&plain),
                "English ban kick message contained CJK characters: {plain}"
            );
            assert!(plain.contains("permanently banned"));
        }

        // Verify detached (srv_weak = None) fallback in English produces zero CJK
        let detached_reg = Arc::new(CommandRegistry::new());
        let detached_perms = Arc::new(DefaultPermissionManager::new());
        register_with_deps_for_language(
            &detached_reg,
            Arc::downgrade(&detached_reg),
            Arc::downgrade(&detached_perms),
            None,
            None,
            ServerLanguage::En,
        );
        mock.clear_recorded();
        let detached_perms_dyn: Arc<dyn PermissionProvider> =
            Arc::clone(&detached_perms) as Arc<dyn PermissionProvider>;
        for cmd in ["/ban Someone", "/unban Someone", "/banlist"] {
            assert_eq!(
                detached_reg.dispatch(
                    CommandSender::Console,
                    cmd,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&detached_perms_dyn),
                    bungee.clone(),
                ),
                CommandDispatchResult::Executed
            );
        }
        for msg in mock.console_messages() {
            let plain = msg.to_plain_text();
            assert!(plain.contains("unavailable"));
            assert!(
                !has_cjk(&plain),
                "English unavailable reply contained CJK: {plain}"
            );
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[test]
    fn redact_sensitive_command_masks_direct_auth_commands() {
        assert_eq!(redact_sensitive_command("/login mysecret"), "/login ***");
        assert_eq!(redact_sensitive_command("/l mysecret"), "/l ***");
        assert_eq!(
            redact_sensitive_command("/register pass123 pass123"),
            "/register ***"
        );
        assert_eq!(redact_sensitive_command("/reg pass123 pass123"), "/reg ***");
        assert_eq!(
            redact_sensitive_command("/changepassword oldPass newPass"),
            "/changepassword ***"
        );
        assert_eq!(redact_sensitive_command("/cp oldPass newPass"), "/cp ***");
        assert_eq!(
            redact_sensitive_command("/unregister mysecret"),
            "/unregister ***"
        );

        // Missing leading slash, leading/trailing whitespace, and whitespace after '/'
        assert_eq!(redact_sensitive_command("login mysecret"), "login ***");
        assert_eq!(
            redact_sensitive_command("   /login mysecret   "),
            "/login ***"
        );
        assert_eq!(
            redact_sensitive_command("   login mysecret"),
            "login ***"
        );
        assert_eq!(
            redact_sensitive_command("/   register p1 p1"),
            "/register ***"
        );

        // Case-insensitivity
        assert_eq!(redact_sensitive_command("/LOGIN MySecret"), "/LOGIN ***");
        assert_eq!(redact_sensitive_command("/Reg Pass1 Pass1"), "/Reg ***");
        assert_eq!(
            redact_sensitive_command("/ChangePassword Old New"),
            "/ChangePassword ***"
        );
        assert_eq!(
            redact_sensitive_command("/UnRegister Secret"),
            "/UnRegister ***"
        );

        // Optional namespace prefix
        assert_eq!(
            redact_sensitive_command("/a05777mc-auth:login hunter2"),
            "/a05777mc-auth:login ***"
        );
        assert_eq!(
            redact_sensitive_command("/auth:register pass1 pass1"),
            "/auth:register ***"
        );
        assert_eq!(
            redact_sensitive_command("a05777mc-auth:CP old new"),
            "a05777mc-auth:CP ***"
        );

        // Multi-byte UTF-8 / special character passwords
        assert_eq!(
            redact_sensitive_command("/login 密码!@#$%^&*()"),
            "/login ***"
        );
    }

    #[test]
    fn redact_sensitive_command_masks_admin_auth_subcommands() {
        assert_eq!(
            redact_sensitive_command("/auth register Steve secret123"),
            "/auth register Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/auth register Steve secret123 extraArg"),
            "/auth register Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("auth register Steve secret123"),
            "auth register Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/auth changepassword Steve newPass123"),
            "/auth changepassword Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/auth cp Steve newPass123"),
            "/auth cp Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/auth passwd Steve newPass123"),
            "/auth passwd Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/auth reg Steve secret123"),
            "/auth reg Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("  /AUTH   ChangePassword   Steve   NewPass1  NewPass2 "),
            "/AUTH ChangePassword Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/a05777mc-auth:auth passwd 玩家 秘密密码"),
            "/a05777mc-auth:auth passwd 玩家 ***"
        );
    }

    #[test]
    fn redact_sensitive_command_masks_double_slash_space_slash_and_namespaced_variants() {
        // Double-slash and multi-slash direct auth commands
        assert_eq!(redact_sensitive_command("//login secret"), "//login ***");
        assert_eq!(redact_sensitive_command("//l secret"), "//l ***");
        assert_eq!(
            redact_sensitive_command("//register p1 p1"),
            "//register ***"
        );
        assert_eq!(redact_sensitive_command("//reg p1 p1"), "//reg ***");
        assert_eq!(
            redact_sensitive_command("//changepassword old new"),
            "//changepassword ***"
        );
        assert_eq!(redact_sensitive_command("//cp old new"), "//cp ***");
        assert_eq!(
            redact_sensitive_command("//unregister secret"),
            "//unregister ***"
        );
        assert_eq!(redact_sensitive_command("///login secret"), "///login ***");

        // Space-slash and whitespace-padded slash prefixes
        assert_eq!(
            redact_sensitive_command("/ /register p1 p1"),
            "/ /register ***"
        );
        assert_eq!(redact_sensitive_command("/ /login secret"), "/ /login ***");
        assert_eq!(
            redact_sensitive_command("  / /   cp old new  "),
            "/ /cp ***"
        );
        assert_eq!(
            redact_sensitive_command("/\t/login secret"),
            "/\t/login ***"
        );

        // Double-slash and space-slash admin auth subcommands
        assert_eq!(
            redact_sensitive_command("//auth register Steve secret"),
            "//auth register Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/ /auth cp Steve newpw"),
            "/ /auth cp Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/ /auth changepassword Steve newpw extra"),
            "/ /auth changepassword Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("//AUTH passwd Steve secret"),
            "//AUTH passwd Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("  ///auth   reg   Steve   secret  "),
            "///auth reg Steve ***"
        );

        // Namespaced double-slash and space-slash commands
        assert_eq!(
            redact_sensitive_command("/ /a05777mc-auth:login secret"),
            "/ /a05777mc-auth:login ***"
        );
        assert_eq!(
            redact_sensitive_command("//a05777mc-auth:register p1 p1"),
            "//a05777mc-auth:register ***"
        );
        assert_eq!(
            redact_sensitive_command("//a05777mc-auth:auth passwd Steve secret"),
            "//a05777mc-auth:auth passwd Steve ***"
        );
        assert_eq!(
            redact_sensitive_command("/ /auth:CP old new"),
            "/ /auth:CP ***"
        );
    }

    #[test]
    fn redact_sensitive_command_leaves_non_sensitive_and_argless_commands_untouched() {
        for raw in [
            "",
            "   ",
            "/",
            "  /  ",
            "//",
            "/ /",
            "///",
            "  / /  ",
            "/login",
            "/login   ",
            "//login",
            "/ /register",
            "register",
            "/auth",
            "/auth register",
            "/auth register Steve",
            "//auth register Steve",
            "/ /auth cp Steve",
            "/auth changepassword Steve",
            "/auth cp Steve",
            "/auth passwd Steve",
            "/auth status Steve",
            "/auth reload",
            "/auth unregister Steve",
            "/help",
            "/help login",
            "//help login",
            "/tell Alice hello world",
            "/ /tell Alice hello world",
            "  /say  hello   world  ",
            "/minecraft:tell Alice hi",
            "list",
        ] {
            assert_eq!(
                redact_sensitive_command(raw),
                raw,
                "expected '{raw}' to remain untouched"
            );
        }
    }

    #[test]
    fn localized_plugin_name_supports_all_builtin_plugins() {
        for (id, expected) in [
            ("a05777mc-auth", "Auth"),
            ("a05777mc-bedwars", "BedWars"),
            ("a05777mc-bwaddons", "BedWarsAddons"),
            ("a05777mc-duels", "Duels"),
            ("a05777mc-example-plugin", "ExamplePlugin"),
            ("a05777mc-killtitle", "KillTitle"),
            ("a05777mc-lobby", "Lobby"),
            ("a05777mc-moderation", "Moderation"),
            ("a05777mc-owner-announcer", "OwnerAnnouncer"),
            ("a05777mc-replay", "Replay"),
            ("a05777mc-skins", "Skins"),
            ("a05777mc-skywars", "SkyWars"),
            ("a05777mc-social", "Social"),
        ] {
            let meta = a05777mc_plugin::PluginMetadata {
                id: id.to_string(),
                name: format!("Legacy {id}"),
                version: "0.1.0".to_string(),
                authors: vec!["a05777MC".to_string()],
                description: expected.to_string(),
                dependencies: Vec::new(),
                api_version: a05777mc_plugin::PLUGIN_API_VERSION,
            };
            assert_eq!(
                localized_plugin_name(&meta, ServerLanguage::En),
                expected,
                "En display name mismatch for {id}"
            );
            assert_eq!(
                localized_plugin_name(&meta, ServerLanguage::Zh),
                expected,
                "Zh display name mismatch for {id}"
            );
        }
    }

    #[test]
    fn localized_plugin_name_supports_third_party_fallback() {
        let meta = a05777mc_plugin::PluginMetadata {
            id: "community-custom-plugin".to_string(),
            name: "Community Custom Plugin".to_string(),
            version: "1.2.3".to_string(),
            authors: vec!["Community".to_string()],
            description: "Custom third-party plugin".to_string(),
            dependencies: Vec::new(),
            api_version: a05777mc_plugin::PLUGIN_API_VERSION,
        };
        assert_eq!(
            localized_plugin_name(&meta, ServerLanguage::En),
            "Community Custom Plugin"
        );
        assert_eq!(
            localized_plugin_name(&meta, ServerLanguage::Zh),
            "Community Custom Plugin"
        );
    }

    #[tokio::test]
    async fn unban_command_removes_tempbans_via_moderation_api_and_perm_bans() {
        use a05777mc_plugin::{BanSnapshot, ModerationApi, MuteSnapshot};
        use parking_lot::Mutex;

        struct MockModeration {
            tempbans: Mutex<Vec<String>>,
        }

        impl ModerationApi for MockModeration {
            fn active_mute(&self, _uuid: Uuid) -> Option<MuteSnapshot> {
                None
            }

            fn active_tempban(
                &self,
                _uuid: Option<Uuid>,
                username: Option<&str>,
            ) -> Option<BanSnapshot> {
                let target = username?;
                let guard = self.tempbans.lock();
                guard
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(target))
                    .map(|n| BanSnapshot {
                        uuid: None,
                        username: Some(n.clone()),
                        reason: "TempBan".to_string(),
                        expires_unix_secs: Some(2_000_000_000),
                        issued_by: "Staff".to_string(),
                    })
            }

            fn remove_tempban_by_target(&self, target: &str) -> bool {
                let mut guard = self.tempbans.lock();
                let before = guard.len();
                guard.retain(|n| !n.eq_ignore_ascii_case(target));
                guard.len() < before
            }

            fn open_reports_count(&self) -> usize {
                0
            }
        }

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.language = ServerLanguage::En;
        let running = crate::server::ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&handle));

        let mod_svc: Arc<dyn ModerationApi> = Arc::new(MockModeration {
            tempbans: Mutex::new(vec!["TempGriefer".to_string(), "BothBanned".to_string()]),
        });
        inner.services.register(Arc::clone(&mod_svc));
        inner.ban_player(
            Some(offline_uuid("BothBanned")),
            Some("BothBanned"),
            "Perm",
            "Console",
        );

        // 1. Tempban-only target: `/unban TempGriefer` succeeds via ModerationApi!
        let res1 = inner.commands.dispatch(
            CommandSender::Console,
            "/unban TempGriefer",
            Arc::clone(&handle),
            inner.permissions.clone(),
            bungee.clone(),
        );
        assert!(matches!(
            res1,
            a05777mc_plugin::CommandDispatchResult::Executed
        ));
        assert!(mod_svc.active_tempban(None, Some("TempGriefer")).is_none());

        // 2. Both perm ban AND tempban: `/unban BothBanned` clears both!
        let res2 = inner.commands.dispatch(
            CommandSender::Console,
            "/unban BothBanned",
            Arc::clone(&handle),
            inner.permissions.clone(),
            bungee,
        );
        assert!(matches!(
            res2,
            a05777mc_plugin::CommandDispatchResult::Executed
        ));
        assert!(inner.list_bans().is_empty());
        assert!(mod_svc.active_tempban(None, Some("BothBanned")).is_none());

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn tell_command_blocks_muted_players_via_moderation_api() {
        use crate::server::{ConnectedPlayer, OutboundPacket};
        use a05777mc_plugin::{BanSnapshot, ModerationApi, MuteSnapshot};
        use a05777mc_protocol::PlayClientbound;
        use a05777mc_types::GameProfile;
        use a05777mc_world::PlayerState;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        struct MuteMockModeration {
            muted_uuid: Uuid,
            reason: String,
        }

        impl ModerationApi for MuteMockModeration {
            fn active_mute(&self, uuid: Uuid) -> Option<MuteSnapshot> {
                (uuid == self.muted_uuid).then(|| MuteSnapshot {
                    uuid,
                    reason: self.reason.clone(),
                    expires_unix_secs: Some(2_000_000_000),
                    issued_by: "Staff".to_string(),
                })
            }

            fn active_tempban(
                &self,
                _uuid: Option<Uuid>,
                _username: Option<&str>,
            ) -> Option<BanSnapshot> {
                None
            }

            fn remove_tempban_by_target(&self, _target: &str) -> bool {
                false
            }

            fn open_reports_count(&self) -> usize {
                0
            }
        }

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        cfg.language = ServerLanguage::En;
        let running = crate::server::ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();
        let handle: Arc<dyn ServerHandle> = Arc::clone(&inner) as Arc<dyn ServerHandle>;
        let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&handle));

        let insert_player = |name: &str| {
            let profile = GameProfile::offline(name);
            let eid = inner.entity_ids.allocate();
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
            let state = PlayerState::new(
                eid,
                profile.clone(),
                Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
                GameMode::Survival,
                addr,
            );
            let (player, rx) = ConnectedPlayer::new(
                eid,
                profile.clone(),
                PROTOCOL_VERSION_1_8_9,
                MC_VERSION_1_8_9.to_string(),
                inner.default_world_name.clone(),
                state,
            );
            let arc = Arc::new(player);
            inner.register_online_player(Arc::clone(&arc), profile.name.to_ascii_lowercase());
            (arc, rx)
        };

        let (muted_p, mut rx_muted) = insert_player("MutedAlice");
        let (unmuted_p, mut rx_unmuted) = insert_player("FreeBob");
        let (target_p, mut rx_target) = insert_player("TargetCarol");

        let mod_svc: Arc<dyn ModerationApi> = Arc::new(MuteMockModeration {
            muted_uuid: muted_p.profile.uuid,
            reason: "Spamming chat".to_string(),
        });
        inner.services.register(Arc::clone(&mod_svc));

        let drain_chats = |rx: &mut tokio::sync::mpsc::Receiver<OutboundPacket>| -> Vec<String> {
            let mut out = Vec::new();
            while let Ok(pkt) = rx.try_recv() {
                if let OutboundPacket::Play(inner_pkt) = pkt {
                    if let PlayClientbound::ChatMessage { message, .. } = inner_pkt.as_ref() {
                        out.push(message.to_plain_text());
                    }
                }
            }
            out
        };

        // 1. Muted player blocked via `dispatch_with_services` (`ctx.services`) and notified with reason.
        let res_services = inner.commands.dispatch_with_services(
            CommandSender::Player {
                uuid: muted_p.profile.uuid,
                name: muted_p.profile.name.clone(),
            },
            "/tell TargetCarol secret whisper",
            Arc::clone(&handle),
            inner.permissions.clone(),
            bungee.clone(),
            Arc::clone(&inner.services),
        );
        assert!(matches!(
            res_services,
            a05777mc_plugin::CommandDispatchResult::Executed
        ));
        assert!(
            drain_chats(&mut rx_target).is_empty(),
            "muted player's /tell must NOT reach target"
        );
        let muted_msgs = drain_chats(&mut rx_muted);
        assert_eq!(muted_msgs.len(), 1);
        assert!(
            muted_msgs[0].contains("muted") && muted_msgs[0].contains("Spamming chat"),
            "muted player must be notified with reason, got: {:?}",
            muted_msgs
        );

        // 2. Muted player ALSO blocked via `dispatch` (empty ctx.services -> `srv.services` fallback) & `/msg` alias.
        let res_fallback = inner.commands.dispatch(
            CommandSender::Player {
                uuid: muted_p.profile.uuid,
                name: muted_p.profile.name.clone(),
            },
            "/msg TargetCarol bypass attempt",
            Arc::clone(&handle),
            inner.permissions.clone(),
            bungee.clone(),
        );
        assert!(matches!(
            res_fallback,
            a05777mc_plugin::CommandDispatchResult::Executed
        ));
        assert!(
            drain_chats(&mut rx_target).is_empty(),
            "muted player's /msg via srv.services fallback must NOT reach target"
        );
        let fallback_msgs = drain_chats(&mut rx_muted);
        assert_eq!(fallback_msgs.len(), 1);
        assert!(
            fallback_msgs[0].contains("Spamming chat"),
            "fallback mute notice must include reason, got: {:?}",
            fallback_msgs
        );

        // 3. Unmuted player's `/tell` succeeds and delivers to target + echoes to sender.
        let res_unmuted = inner.commands.dispatch_with_services(
            CommandSender::Player {
                uuid: unmuted_p.profile.uuid,
                name: unmuted_p.profile.name.clone(),
            },
            "/tell TargetCarol hello carol",
            Arc::clone(&handle),
            inner.permissions.clone(),
            bungee.clone(),
            Arc::clone(&inner.services),
        );
        assert!(matches!(
            res_unmuted,
            a05777mc_plugin::CommandDispatchResult::Executed
        ));
        let target_msgs = drain_chats(&mut rx_target);
        assert_eq!(target_msgs.len(), 1);
        assert!(
            target_msgs[0].contains("hello carol") && target_msgs[0].contains("FreeBob"),
            "unmuted whisper must reach target, got: {:?}",
            target_msgs
        );
        assert_eq!(drain_chats(&mut rx_unmuted).len(), 1);

        // 4. Console `/tell` is never muted and delivers to target.
        let res_console = inner.commands.dispatch_with_services(
            CommandSender::Console,
            "/tell TargetCarol staff notice",
            Arc::clone(&handle),
            inner.permissions.clone(),
            bungee,
            Arc::clone(&inner.services),
        );
        assert!(matches!(
            res_console,
            a05777mc_plugin::CommandDispatchResult::Executed
        ));
        let console_target_msgs = drain_chats(&mut rx_target);
        assert_eq!(console_target_msgs.len(), 1);
        assert!(console_target_msgs[0].contains("staff notice"));
        assert_eq!(target_p.profile.name, "TargetCarol");

        running.shutdown();
        running.wait_stopped().await;
    }
}
