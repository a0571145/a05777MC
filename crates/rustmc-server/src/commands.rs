//! Built-in server commands registered under `"rustmc"` in [`CommandRegistry`].

use crate::anticheat_bridge::sync_player_anticheat_perms;
use crate::server::ServerInner;
use rustmc_anticheat::{AnticheatEngine, CheckType};
use rustmc_plugin::{
    CommandContext, CommandHandler, CommandRegistry, CommandSpec, DefaultPermissionManager,
};
use rustmc_types::{
    offline_uuid, BlockPos, BlockState, ChatComponent, GameMode, ItemStack, Location,
    ServerConfig, MC_VERSION_1_8_9, PROTOCOL_VERSION_1_8_9,
};
use rustmc_world::block;
use std::sync::{Arc, Weak};

/// Registers all built-in RustMC server commands under plugin id `"rustmc"`.
pub fn register_builtin_commands(server: &Arc<ServerInner>) {
    let reg = &server.commands;
    let reg_weak = Arc::downgrade(reg);
    let perms_weak = Arc::downgrade(&server.permissions);
    let ac_weak = Arc::downgrade(&server.anticheat);
    let srv_weak = Arc::downgrade(server);

    register_with_deps(reg, reg_weak, perms_weak, Some(ac_weak), Some(srv_weak));
}

/// Registers built-in commands with explicit registry/permission/anticheat/optional-server handles
/// (also usable in unit tests with [`rustmc_plugin::testing::MockServerHandle`]).
pub fn register_with_deps(
    reg: &Arc<CommandRegistry>,
    reg_weak: Weak<CommandRegistry>,
    perms_weak: Weak<DefaultPermissionManager>,
    ac_weak: Option<Weak<AnticheatEngine>>,
    srv_weak: Option<Weak<ServerInner>>,
) {
    let handlers: Vec<Arc<dyn CommandHandler>> = vec![
        Arc::new(HelpCommand { reg: reg_weak }),
        Arc::new(ListCommand),
        Arc::new(PluginsCommand),
        Arc::new(VersionCommand),
        Arc::new(SayCommand),
        Arc::new(TellCommand),
        Arc::new(GamemodeCommand),
        Arc::new(TpCommand),
        Arc::new(TimeCommand {
            server: srv_weak.clone(),
        }),
        Arc::new(SetblockCommand),
        Arc::new(GiveCommand),
        Arc::new(KickCommand),
        Arc::new(OpCommand {
            perms: perms_weak.clone(),
            server: srv_weak.clone(),
        }),
        Arc::new(DeopCommand {
            perms: perms_weak,
            server: srv_weak.clone(),
        }),
        Arc::new(StopCommand),
        Arc::new(TpsCommand),
        Arc::new(SaveAllCommand),
        Arc::new(BungeeCommand),
        Arc::new(AnticheatCommand {
            anticheat: ac_weak,
            server: srv_weak,
        }),
    ];

    for handler in handlers {
        reg.register("rustmc", handler);
    }
}

struct HelpCommand {
    reg: Weak<CommandRegistry>,
}

impl CommandHandler for HelpCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "help".to_string(),
            aliases: vec!["?".to_string()],
            description: "查看服务器可用指令列表".to_string(),
            usage: "/help [指令名]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(reg) = self.reg.upgrade() else {
            return Ok(());
        };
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
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§e/{} §7— §f{} §8（用法：{}）",
                    found.name, found.description, found.usage
                )));
            } else {
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§c未找到指令 '{query}'，请输入 /help 查看可用指令。"
                )));
            }
            return Ok(());
        }

        ctx.reply(ChatComponent::from_legacy_str("§6=== RustMC 服务器指令列表 ==="));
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

struct ListCommand;

impl CommandHandler for ListCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "list".to_string(),
            aliases: vec!["who".to_string(), "online".to_string()],
            description: "查看当前在线玩家列表".to_string(),
            usage: "/list".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let players = ctx.server.online_players();
        let max = ctx.server.config().network.max_players;
        let names: Vec<String> = players
            .iter()
            .map(|p| format!("{} ({})", p.username, p.version_name))
            .collect();
        let line = if names.is_empty() {
            format!("§a当前在线玩家 (0/{max})：暂无玩家在线")
        } else {
            format!(
                "§a当前在线玩家 ({}/{max})：{}",
                players.len(),
                names.join(", ")
            )
        };
        ctx.reply(ChatComponent::from_legacy_str(&line));
        Ok(())
    }
}

struct PluginsCommand;

impl CommandHandler for PluginsCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "plugins".to_string(),
            aliases: vec!["pl".to_string()],
            description: "列出已加载的服务器插件".to_string(),
            usage: "/plugins".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let plugins = ctx.server.loaded_plugins();
        if plugins.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str("§e已加载插件 (0)：无"));
        } else {
            let formatted: Vec<String> = plugins
                .iter()
                .map(|p| format!("{} v{}", p.name, p.version))
                .collect();
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§a已加载插件 ({})：{}",
                plugins.len(),
                formatted.join(", ")
            )));
        }
        Ok(())
    }
}

struct VersionCommand;

impl CommandHandler for VersionCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "version".to_string(),
            aliases: vec!["ver".to_string(), "about".to_string()],
            description: "查看 RustMC 服务器核心与协议版本信息".to_string(),
            usage: "/version".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let cfg = ctx.server.config();
        let client_info = ctx
            .sender
            .uuid()
            .and_then(|u| {
                let name = ctx.server.player_version_name(u)?;
                let proto = ctx.server.player_protocol_version(u)?;
                Some(format!(" §7| §b当前客户端：{name}（协议号 {proto}）"))
            })
            .unwrap_or_default();

        ctx.reply(ChatComponent::from_legacy_str(&format!(
            "§bRustMC v{} — 支持 Minecraft {MC_VERSION_1_8_9} - 26.4+（核心协议 {PROTOCOL_VERSION_1_8_9}，兼容协议 {}..={}）{client_info}",
            env!("CARGO_PKG_VERSION"),
            cfg.multiversion.min_protocol,
            cfg.multiversion.max_protocol
        )));
        Ok(())
    }
}

struct SayCommand;

impl CommandHandler for SayCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "say".to_string(),
            aliases: Vec::new(),
            description: "向全服玩家广播公告消息".to_string(),
            usage: "/say <消息内容>".to_string(),
            permission: Some("rustmc.command.say".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        if ctx.args.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str("§c用法：/say <消息内容>"));
            return Ok(());
        }
        let text = ctx.args.join(" ");
        ctx.server.broadcast(ChatComponent::from_legacy_str(&format!(
            "§d[全服广播 - {}] {text}",
            ctx.sender.name()
        )));
        Ok(())
    }
}

struct TellCommand;

impl CommandHandler for TellCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tell".to_string(),
            aliases: vec!["msg".to_string(), "w".to_string()],
            description: "向指定玩家发送私聊消息".to_string(),
            usage: "/tell <玩家名> <消息内容>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        if ctx.args.len() < 2 {
            ctx.reply(ChatComponent::from_legacy_str("§c用法：/tell <玩家名> <消息内容>"));
            return Ok(());
        }
        let target_name = &ctx.args[0];
        let Some(target) = ctx.server.get_player_by_name(target_name) else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c玩家 '{target_name}' 当前不在线。"
            )));
            return Ok(());
        };
        let msg = ctx.args[1..].join(" ");
        let _ = ctx.server.send_message(
            target.uuid,
            ChatComponent::from_legacy_str(&format!("§7§o{} 悄悄对你说：", ctx.sender.name()))
                .extra(ChatComponent::text(msg.clone())),
        );
        ctx.reply(
            ChatComponent::from_legacy_str(&format!("§7§o你悄悄对 {} 说：", target.username))
                .extra(ChatComponent::text(msg)),
        );
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, 0)
    }
}

fn gamemode_zh(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => "生存模式 (Survival)",
        GameMode::Creative => "创造模式 (Creative)",
        GameMode::Adventure => "冒险模式 (Adventure)",
        GameMode::Spectator => "旁观模式 (Spectator)",
    }
}

struct GamemodeCommand;

impl CommandHandler for GamemodeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "gamemode".to_string(),
            aliases: vec!["gm".to_string()],
            description: "切换玩家的游戏模式".to_string(),
            usage: "/gamemode <模式> [玩家名]".to_string(),
            permission: Some("rustmc.command.gamemode".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        if ctx.args.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str(
                "§c用法：/gamemode <survival|creative|adventure|spectator> [玩家名]",
            ));
            return Ok(());
        }
        let Some(mode) = GameMode::from_str_name(&ctx.args[0]) else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c无效的游戏模式 '{}'，可选：survival、creative、adventure、spectator。",
                ctx.args[0]
            )));
            return Ok(());
        };

        let target_uuid = if let Some(player_name) = ctx.args.get(1) {
            let Some(p) = ctx.server.get_player_by_name(player_name) else {
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§c未找到在线玩家 '{player_name}'。"
                )));
                return Ok(());
            };
            p.uuid
        } else if let Some(uuid) = ctx.sender.uuid() {
            uuid
        } else {
            ctx.reply(ChatComponent::from_legacy_str(
                "§c控制台执行时必须指定目标玩家：/gamemode <模式> <玩家名>",
            ));
            return Ok(());
        };

        ctx.server.set_gamemode(target_uuid, mode)?;
        ctx.reply(ChatComponent::from_legacy_str(&format!(
            "§a已将游戏模式切换为：{}",
            gamemode_zh(mode)
        )));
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
            complete_player_name(ctx, 1)
        }
    }
}

struct TpCommand;

impl CommandHandler for TpCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tp".to_string(),
            aliases: vec!["teleport".to_string()],
            description: "将玩家传送至指定坐标或目标玩家位置".to_string(),
            usage: "/tp [目标玩家] <目标玩家 | x y z>".to_string(),
            permission: Some("rustmc.command.tp".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        match ctx.args.len() {
            1 => {
                let Some(src_uuid) = ctx.sender.uuid() else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c控制台执行时必须同时指定被传送玩家和目标玩家。",
                    ));
                    return Ok(());
                };
                let Some(dest) = ctx.server.get_player_by_name(&ctx.args[0]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§c未找到在线玩家 '{}'。",
                        ctx.args[0]
                    )));
                    return Ok(());
                };
                let src_world = ctx.server.player_world(src_uuid);
                if src_world.as_deref() != Some(dest.world.as_str()) {
                    ctx.server
                        .transfer_player_world(src_uuid, &dest.world, dest.location);
                } else {
                    ctx.server.teleport_player(src_uuid, dest.location)?;
                }
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已将你传送至 {} 的位置。",
                    dest.username
                )));
            }
            2 => {
                let Some(src) = ctx.server.get_player_by_name(&ctx.args[0]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§c未找到在线玩家 '{}'。",
                        ctx.args[0]
                    )));
                    return Ok(());
                };
                let Some(dest) = ctx.server.get_player_by_name(&ctx.args[1]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§c未找到在线玩家 '{}'。",
                        ctx.args[1]
                    )));
                    return Ok(());
                };
                if src.world != dest.world {
                    ctx.server
                        .transfer_player_world(src.uuid, &dest.world, dest.location);
                } else {
                    ctx.server.teleport_player(src.uuid, dest.location)?;
                }
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已将 {} 传送至 {} 的位置。",
                    src.username, dest.username
                )));
            }
            3 => {
                let Some(src_uuid) = ctx.sender.uuid() else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c控制台执行时必须指定玩家名：/tp <玩家名> <x> <y> <z>",
                    ));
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
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c传送坐标无效或超出合法世界边界。",
                    ));
                    return Ok(());
                }
                let (yaw, pitch) = ctx
                    .server
                    .get_player(src_uuid)
                    .map(|p| (p.location.yaw, p.location.pitch))
                    .unwrap_or((0.0, 0.0));
                let loc = Location::new(x, y, z, yaw, pitch, false);
                ctx.server.teleport_player(src_uuid, loc)?;
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已传送至坐标 ({x}, {y}, {z})。"
                )));
            }
            4 => {
                let Some(src) = ctx.server.get_player_by_name(&ctx.args[0]) else {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§c未找到在线玩家 '{}'。",
                        ctx.args[0]
                    )));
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
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c传送坐标无效或超出合法世界边界。",
                    ));
                    return Ok(());
                }
                let loc = Location::new(x, y, z, src.location.yaw, src.location.pitch, false);
                ctx.server.teleport_player(src.uuid, loc)?;
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已将 {} 传送至坐标 ({x}, {y}, {z})。",
                    src.username
                )));
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(
                    "§c用法：/tp [目标玩家] <目标玩家 | x y z>",
                ));
            }
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let idx = ctx.args.len().saturating_sub(1);
        complete_player_name(ctx, idx)
    }
}

struct TimeCommand {
    server: Option<Weak<ServerInner>>,
}

impl CommandHandler for TimeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "time".to_string(),
            aliases: Vec::new(),
            description: "查询或修改当前世界时间".to_string(),
            usage: "/time <set|add|query> [数值]".to_string(),
            permission: Some("rustmc.command.time".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(sub) = ctx.args.first().map(|s| s.to_ascii_lowercase()) else {
            ctx.reply(ChatComponent::from_legacy_str(
                "§c用法：/time <set|add|query> [数值]",
            ));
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
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a当前世界时间：{t} ticks"
                )));
            }
            "set" => {
                let Some(raw) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c用法：/time set <ticks|day|noon|night|midnight>",
                    ));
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
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已将世界时间设置为：{wrapped} ticks"
                )));
            }
            "add" => {
                let Some(raw) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str("§c用法：/time add <ticks>"));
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
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已增加 {delta} ticks（当前世界时间：{next} ticks）"
                )));
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(
                    "§c用法：/time <set|add|query> [数值]",
                ));
            }
        }
        Ok(())
    }
}

struct SetblockCommand;

impl CommandHandler for SetblockCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "setblock".to_string(),
            aliases: Vec::new(),
            description: "在指定世界坐标放置方块".to_string(),
            usage: "/setblock <x> <y> <z> <方块ID或名称> [数据值]".to_string(),
            permission: Some("rustmc.command.setblock".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        if ctx.args.len() < 4 {
            ctx.reply(ChatComponent::from_legacy_str(
                "§c用法：/setblock <x> <y> <z> <方块ID或名称> [数据值]",
            ));
            return Ok(());
        }
        let x: i32 = ctx.args[0].parse()?;
        let y: i32 = ctx.args[1].parse()?;
        let z: i32 = ctx.args[2].parse()?;
        if !(0..256).contains(&y) || x.unsigned_abs() > 30_000_000 || z.unsigned_abs() > 30_000_000 {
            ctx.reply(ChatComponent::from_legacy_str(
                "§c坐标超出合法世界边界（X/Z 须在 ±30000000 内，Y 须在 0..256 内）。",
            ));
            return Ok(());
        }
        let block_id = if let Ok(id) = ctx.args[3].parse::<u16>() {
            if block::block_name(id).is_none() {
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§c未知方块 ID '{id}'。"
                )));
                return Ok(());
            }
            id
        } else if let Some(id) = block::block_id_by_name(&ctx.args[3]) {
            id
        } else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c未知方块 '{}'。",
                ctx.args[3]
            )));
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
        ctx.reply(ChatComponent::from_legacy_str(&format!(
            "§a已在 ({x}, {y}, {z}) 放置方块 {block_id}:{meta}。"
        )));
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
    Err(format!(
        "§c在线/代理模式下玩家 '{name}' 当前不在线，无法推断其正版 UUID；请待其上线后操作或直接传入 UUID。"
    ))
}

struct GiveCommand;

impl CommandHandler for GiveCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "give".to_string(),
            aliases: Vec::new(),
            description: "给予指定玩家物品".to_string(),
            usage: "/give <玩家名> <物品ID或名称> [数量] [耐久/数据值]".to_string(),
            permission: Some("rustmc.command.give".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        if ctx.args.len() < 2 {
            ctx.reply(ChatComponent::from_legacy_str(
                "§c用法：/give <玩家名> <物品ID或名称> [数量] [耐久/数据值]",
            ));
            return Ok(());
        }
        let Some(target_snap) = ctx.server.get_player_by_name(&ctx.args[0]) else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c未找到在线玩家 '{}'。",
                ctx.args[0]
            )));
            return Ok(());
        };
        let item_id: i16 = if let Ok(id) = ctx.args[1].parse::<i16>() {
            if !is_valid_1_8_9_item_id(id) {
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§c无效物品 ID '{id}'（非合法 1.8.9 物品或方块 ID）。"
                )));
                return Ok(());
            }
            id
        } else if let Some(id) = item_id_by_name(&ctx.args[1]) {
            id
        } else if let Some(id) = block::block_id_by_name(&ctx.args[1]) {
            if id == 0 {
                ctx.reply(ChatComponent::from_legacy_str("§c不能给予空气物品 (0)。"));
                return Ok(());
            }
            id as i16
        } else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c无效物品 '{}'。",
                ctx.args[1]
            )));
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
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§a已给予 {} {count} 个物品（ID {item_id}:{damage}）。",
                target_snap.username
            )));
        } else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c玩家 {} 的背包已满或已离线，未能发放物品。",
                target_snap.username
            )));
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, 0)
    }
}

struct KickCommand;

impl CommandHandler for KickCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "kick".to_string(),
            aliases: Vec::new(),
            description: "将指定在线玩家踢出服务器".to_string(),
            usage: "/kick <玩家名> [原因]".to_string(),
            permission: Some("rustmc.command.kick".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        if ctx.args.is_empty() {
            ctx.reply(ChatComponent::from_legacy_str(
                "§c用法：/kick <玩家名> [原因]",
            ));
            return Ok(());
        }
        let Some(target) = ctx.server.get_player_by_name(&ctx.args[0]) else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c未找到在线玩家 '{}'。",
                ctx.args[0]
            )));
            return Ok(());
        };
        let reason = if ctx.args.len() > 1 {
            ctx.args[1..].join(" ")
        } else {
            "你已被管理员踢出服务器。".to_string()
        };
        ctx.server
            .kick_player(target.uuid, ChatComponent::from_legacy_str(&reason))?;
        ctx.reply(ChatComponent::from_legacy_str(&format!(
            "§a已踢出玩家 {}，原因：{reason}",
            target.username
        )));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, 0)
    }
}

struct OpCommand {
    perms: Weak<DefaultPermissionManager>,
    server: Option<Weak<ServerInner>>,
}

impl CommandHandler for OpCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "op".to_string(),
            aliases: Vec::new(),
            description: "授予指定玩家管理员 (OP) 权限".to_string(),
            usage: "/op <玩家名>".to_string(),
            permission: Some("rustmc.command.op".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(name) = ctx.args.first() else {
            ctx.reply(ChatComponent::from_legacy_str("§c用法：/op <玩家名>"));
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
        perms.add_op(uuid);
        if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
            sync_player_anticheat_perms(&srv, uuid);
        }
        ctx.reply(ChatComponent::from_legacy_str(&format!(
            "§a已授予 {name} 服务器管理员 (OP) 权限。"
        )));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, 0)
    }
}

struct DeopCommand {
    perms: Weak<DefaultPermissionManager>,
    server: Option<Weak<ServerInner>>,
}

impl CommandHandler for DeopCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "deop".to_string(),
            aliases: Vec::new(),
            description: "撤销指定玩家的管理员 (OP) 权限".to_string(),
            usage: "/deop <玩家名>".to_string(),
            permission: Some("rustmc.command.deop".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(name) = ctx.args.first() else {
            ctx.reply(ChatComponent::from_legacy_str("§c用法：/deop <玩家名>"));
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
        perms.remove_op(uuid);
        if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
            sync_player_anticheat_perms(&srv, uuid);
        }
        ctx.reply(ChatComponent::from_legacy_str(&format!(
            "§e已撤销 {name} 的服务器管理员 (OP) 权限。"
        )));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        complete_player_name(ctx, 0)
    }
}

struct StopCommand;

impl CommandHandler for StopCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "stop".to_string(),
            aliases: vec!["shutdown".to_string()],
            description: "安全保存世界并关闭服务器".to_string(),
            usage: "/stop".to_string(),
            permission: Some("rustmc.command.stop".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        ctx.reply(ChatComponent::from_legacy_str("§e正在安全关闭服务器..."));
        ctx.server.request_shutdown();
        Ok(())
    }
}

struct TpsCommand;

impl CommandHandler for TpsCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tps".to_string(),
            aliases: Vec::new(),
            description: "查看服务器当前实时 TPS".to_string(),
            usage: "/tps".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let tps = ctx.server.tps();
        let code = if tps >= 19.0 {
            "§a"
        } else if tps >= 15.0 {
            "§e"
        } else {
            "§c"
        };
        ctx.reply(ChatComponent::from_legacy_str(&format!(
            "{code}服务器实时 TPS：{tps:.2}"
        )));
        Ok(())
    }
}

struct SaveAllCommand;

impl CommandHandler for SaveAllCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "save-all".to_string(),
            aliases: vec!["save".to_string()],
            description: "立即将所有已修改的区块保存至磁盘".to_string(),
            usage: "/save-all".to_string(),
            permission: Some("rustmc.command.save".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        ctx.server.save_world()?;
        ctx.reply(ChatComponent::from_legacy_str("§a已保存所有世界区块数据。"));
        Ok(())
    }
}

struct BungeeCommand;

impl CommandHandler for BungeeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "bungee".to_string(),
            aliases: Vec::new(),
            description: "发送 BungeeCord 跨服代理插件消息".to_string(),
            usage: "/bungee <connect <子服名> [玩家名] | servers | server | count <子服名>>"
                .to_string(),
            permission: Some("rustmc.command.bungee".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(sub) = ctx.args.first().map(|s| s.to_ascii_lowercase()) else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c用法：{}",
                self.spec().usage
            )));
            return Ok(());
        };

        let relay_uuid = ctx
            .sender
            .uuid()
            .or_else(|| ctx.server.online_players().first().map(|p| p.uuid));

        match sub.as_str() {
            "connect" => {
                let Some(server_name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c用法：/bungee connect <子服名> [玩家名]",
                    ));
                    return Ok(());
                };
                if let Some(target_name) = ctx.args.get(2) {
                    let Some(via) = relay_uuid else {
                        ctx.reply(ChatComponent::from_legacy_str(
                            "§c当前没有在线玩家可用于中继 BungeeCord 消息。",
                        ));
                        return Ok(());
                    };
                    ctx.bungee.connect_other(via, target_name, server_name)?;
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§a已请求 BungeeCord 将 {target_name} 传送至子服 {server_name}。"
                    )));
                } else if let Some(uuid) = ctx.sender.uuid() {
                    ctx.bungee.connect_player(uuid, server_name)?;
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§a正在将你连接至子服 {server_name}..."
                    )));
                } else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c控制台执行时必须指定玩家：/bungee connect <子服名> <玩家名>",
                    ));
                }
            }
            "servers" => {
                let Some(via) = relay_uuid else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c当前没有在线玩家可用于中继 BungeeCord 消息。",
                    ));
                    return Ok(());
                };
                ctx.bungee.request_servers(via)?;
                ctx.reply(ChatComponent::from_legacy_str(
                    "§e已请求 BungeeCord 子服列表。",
                ));
            }
            "server" => {
                let Some(via) = relay_uuid else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c当前没有在线玩家可用于中继 BungeeCord 消息。",
                    ));
                    return Ok(());
                };
                ctx.bungee.request_current_server(via)?;
                ctx.reply(ChatComponent::from_legacy_str(
                    "§e已请求当前所在的 BungeeCord 子服名称。",
                ));
            }
            "count" => {
                let Some(server_name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c用法：/bungee count <子服名>",
                    ));
                    return Ok(());
                };
                let Some(via) = relay_uuid else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c当前没有在线玩家可用于中继 BungeeCord 消息。",
                    ));
                    return Ok(());
                };
                ctx.bungee.request_player_count(via, server_name)?;
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§e已请求子服 '{server_name}' 的在线人数。"
                )));
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§c用法：{}",
                    self.spec().usage
                )));
            }
        }
        Ok(())
    }
}

struct AnticheatCommand {
    anticheat: Option<Weak<AnticheatEngine>>,
    server: Option<Weak<ServerInner>>,
}

impl CommandHandler for AnticheatCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "ac".to_string(),
            aliases: vec!["anticheat".to_string()],
            description: "管理 RustMC 核心反作弊引擎".to_string(),
            usage: "/ac <status | alerts | violations <玩家> | exempt <玩家> [on|off] | reset <玩家> | toggle <检测项> | reload>".to_string(),
            permission: Some("rustmc.anticheat.admin".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let Some(ac) = self.anticheat.as_ref().and_then(Weak::upgrade) else {
            ctx.reply(ChatComponent::from_legacy_str("§c反作弊引擎尚未挂载。"));
            return Ok(());
        };
        let Some(sub) = ctx.args.first().map(|s| s.to_ascii_lowercase()) else {
            ctx.reply(ChatComponent::from_legacy_str(&format!(
                "§c用法：{}",
                self.spec().usage
            )));
            return Ok(());
        };

        match sub.as_str() {
            "status" => {
                let cfg = ac.config();
                let enabled_checks = CheckType::ALL
                    .iter()
                    .filter(|c| cfg.check_config(c.config_key()).enabled)
                    .count();
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§b[反作弊状态] 总开关：{} | 已启用检测项：{}/{} | 延迟补偿：{}ms | 严格检测延迟上限：{}ms | 自动踢出：{}",
                    if cfg.enabled { "开启" } else { "关闭" },
                    enabled_checks,
                    CheckType::ALL.len(),
                    cfg.lag_compensation_ms,
                    cfg.max_ping_for_strict_checks_ms,
                    if cfg.auto_kick_enabled { "开启" } else { "关闭" }
                )));
            }
            "alerts" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§e控制台默认始终接收所有反作弊告警日志。",
                    ));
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
                let state_str = if enabled { "已开启" } else { "已关闭" };
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "{code}反作弊实时告警：{state_str}"
                )));
            }
            "violations" | "vl" => {
                let Some(name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c用法：/ac violations <玩家名>",
                    ));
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
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§a玩家 {name} 当前无活跃违规记录。"
                    )));
                } else {
                    let mut parts: Vec<String> = vls
                        .iter()
                        .map(|(chk, vl)| format!("{}: {:.1}", chk.display_name_zh(), vl))
                        .collect();
                    parts.sort();
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§e玩家 {name} 的违规记录：{}",
                        parts.join(", ")
                    )));
                }
            }
            "exempt" => {
                let Some(name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c用法：/ac exempt <玩家名> [on|off]",
                    ));
                    return Ok(());
                };
                let state = match ctx.args.get(2).map(|s| s.to_ascii_lowercase()).as_deref() {
                    None | Some("on" | "true" | "1") => true,
                    Some("off" | "false" | "0") => false,
                    Some(other) => {
                        ctx.reply(ChatComponent::from_legacy_str(&format!(
                            "§c无效的豁免状态 '{other}'，用法：/ac exempt <玩家名> [on|off]"
                        )));
                        return Ok(());
                    }
                };
                let Some(online) = ctx.server.get_player_by_name(name) else {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§c玩家 {name} 当前不在线，无法为其设置会话级反作弊豁免。"
                    )));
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
                        ctx.reply(ChatComponent::from_legacy_str(&format!(
                            "§e已取消玩家 {} 的手动豁免，但该玩家仍因 OP 或绕过权限节点处于豁免状态。",
                            online.username
                        )));
                        return Ok(());
                    }
                } else {
                    ac.set_player_exempt(online.uuid, state);
                }
                let state_str = if state { "开启" } else { "关闭" };
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已将玩家 {} 的反作弊豁免状态设为：{state_str}",
                    online.username
                )));
            }
            "reset" => {
                let Some(name) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c用法：/ac reset <玩家名>",
                    ));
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
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§a已清空玩家 {name} 的反作弊违规计数。"
                )));
            }
            "toggle" => {
                let Some(raw_check) = ctx.args.get(1) else {
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§c用法：/ac toggle <检测项>",
                    ));
                    return Ok(());
                };
                let Some(check) = CheckType::from_name(raw_check) else {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§c未知的反作弊检测项 '{raw_check}'。"
                    )));
                    return Ok(());
                };
                let current = ac.config().check_config(check.config_key()).enabled;
                let next = !current;
                ac.set_check_enabled(check, next);
                if let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) {
                    srv.runtime_config.write().anticheat = ac.config();
                }
                let code = if next { "§a" } else { "§e" };
                let state_str = if next { "开启" } else { "关闭" };
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "{code}反作弊检测项 {} 已{state_str}。",
                    check.display_name_zh()
                )));
            }
            "reload" => {
                let Some(srv) = self.server.as_ref().and_then(Weak::upgrade) else {
                    ac.update_config(ctx.server.config().anticheat);
                    ctx.reply(ChatComponent::from_legacy_str(
                        "§a已重新加载反作弊配置。",
                    ));
                    return Ok(());
                };
                let path = &srv.config_path;
                let from_disk = path.is_file();
                let cfg = if from_disk {
                    match ServerConfig::load_or_create(path) {
                        Ok(c) => {
                            if let Err(err) = c.validate() {
                                ctx.reply(ChatComponent::from_legacy_str(&format!(
                                    "§c配置文件 '{}' 校验失败：{err}",
                                    path.display()
                                )));
                                return Ok(());
                            }
                            c
                        }
                        Err(err) => {
                            ctx.reply(ChatComponent::from_legacy_str(&format!(
                                "§c重新加载配置文件 '{}' 失败：{err}",
                                path.display()
                            )));
                            return Ok(());
                        }
                    }
                } else {
                    srv.runtime_config.read().clone()
                };
                ac.update_config(cfg.anticheat.clone());
                // Only update the anticheat section so startup CLI overrides (--bind, --bungeecord,
                // --world-gen, --plugins-dir, lobby_world, etc.) are never clobbered.
                srv.runtime_config.write().anticheat = cfg.anticheat;
                for player in srv.all_players() {
                    sync_player_anticheat_perms(&srv, player.profile.uuid);
                }
                if from_disk {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§a已从 '{}' 重新加载反作弊配置。",
                        path.display()
                    )));
                } else {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§e配置文件 '{}' 不存在，已按当前内存配置重新应用反作弊设置。",
                        path.display()
                    )));
                }
            }
            _ => {
                ctx.reply(ChatComponent::from_legacy_str(&format!(
                    "§c用法：{}",
                    self.spec().usage
                )));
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
            complete_player_name(ctx, 1)
        }
    }
}

fn complete_player_name(ctx: &CommandContext, arg_idx: usize) -> Vec<String> {
    let prefix = ctx
        .args
        .get(arg_idx)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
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
    use rustmc_anticheat::EmptyBlockLookup;
    use rustmc_plugin::testing::MockServerHandle;
    use rustmc_plugin::{
        read_utf, BungeeApi, CommandDispatchResult, CommandSender, PermissionProvider,
        PlayerSnapshot, ServerHandle, BUNGEECORD_CHANNEL,
    };
    use rustmc_types::{AnticheatConfig, EntityId, GameProfile};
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
            .any(|m| m.contains("支持 Minecraft 1.8.9 - 26.4+")));
        assert!(alice_msgs.iter().any(|m| m.contains("服务器实时 TPS：")));
        assert!(alice_msgs.iter().any(|m| m.contains("当前在线玩家 (1/")));
        assert!(alice_msgs
            .iter()
            .any(|m| m.contains("=== RustMC 服务器指令列表 ===")));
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

        perms.grant_permission(mod_profile.uuid, "rustmc.anticheat.admin");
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
}
