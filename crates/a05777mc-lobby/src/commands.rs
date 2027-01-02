//! Lobby plugin commands: `/lobby` (`/hub`), `/bwlobby`, `/duellobby`, `/swlobby`, `/npc`, and
//! `/setlobby`.

use crate::config::{LobbyConfig, LobbySpawnConfig};
use crate::state::LobbyRuntime;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::{
    AuthApi, CommandContext, CommandHandler, CommandSender, CommandSpec, DuelsApi, LobbyKind,
    ReplayApi, ServerHandle, SkywarsApi,
};
use a05777mc_types::{ChatColor, ChatComponent};
use std::path::Path;
use std::sync::Arc;
use tracing::warn;

fn parse_lobby_target(raw: &str) -> Option<LobbyKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "main" | "hub" => Some(LobbyKind::Main),
        "bw" | "bedwars" => Some(LobbyKind::BedWars),
        "duels" | "duel" => Some(LobbyKind::Duels),
        "sw" | "skywars" => Some(LobbyKind::SkyWars),
        _ => None,
    }
}

fn lobby_target_tab_complete(args: &[String]) -> Vec<String> {
    if args.len() <= 1 {
        let prefix = args
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        return ["main", "bw", "bedwars", "duels", "sw", "skywars"]
            .into_iter()
            .filter(|s| s.starts_with(&prefix))
            .map(str::to_string)
            .collect();
    }
    Vec::new()
}

fn execute_lobby_transfer(
    runtime: &LobbyRuntime,
    ctx: &CommandContext,
    target_kind: LobbyKind,
) -> anyhow::Result<()> {
    let lang = ctx.server.language();
    let CommandSender::Player { uuid, .. } = ctx.sender else {
        ctx.reply(
            ChatComponent::text(lang.tr(
                "仅玩家可执行返回大厅指令。",
                "Only players can use the lobby command.",
            ))
            .color(ChatColor::Red),
        );
        return Ok(());
    };
    if ctx
        .services
        .get::<Arc<dyn AuthApi>>()
        .is_some_and(|a| !a.is_authenticated(uuid) || a.is_locked(uuid))
    {
        return Ok(());
    }

    let Some(target_world) = runtime.world_name_for_kind(target_kind) else {
        let msg = match target_kind {
            LobbyKind::Main => lang.tr(
                "主大厅当前暂不可用。",
                "Main Lobby is currently unavailable.",
            ),
            LobbyKind::BedWars => lang.tr(
                "起床战争大厅当前未启用。",
                "BedWars Lobby is currently unavailable.",
            ),
            LobbyKind::Duels => lang.tr(
                "决斗竞技大厅当前未启用。",
                "Duels Lobby is currently unavailable.",
            ),
            LobbyKind::SkyWars => lang.tr(
                "空岛战争大厅当前未启用。",
                "SkyWars Lobby is currently unavailable.",
            ),
        };
        ctx.reply(ChatComponent::text(msg).color(ChatColor::Red));
        return Ok(());
    };

    let was_in_target_world =
        ctx.server.player_world(uuid).as_deref() == Some(target_world.as_str());
    let mut left_arena_to_target = false;
    let mut handled_by_event = false;

    // Note: Players inside Duels, SkyWars (`SkywarsApi::is_in_skywars`), or Replay worlds depart
    // cleanly via a single direct `transfer_player_world` call below, which triggers their
    // `EventPriority::Low` `PlayerWorldChangeEvent` cleanup before `LobbyPlugin`
    // (`EventPriority::High`) equips the target lobby state.
    let _in_skywars = ctx
        .services
        .get::<Arc<dyn SkywarsApi>>()
        .is_some_and(|sw| sw.is_in_skywars(uuid));

    if let Some(bw_api) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
        if bw_api.player_arena(uuid).is_some() {
            // In multi-tier lobby mode (`has_sub_lobbies()`), `bw_api.leave_arena(uuid)` sends
            // players to `bedwars_lobby`. When targeting `Main` (`/hub`, `/lobby`), `Duels`
            // (`/duellobby`), or `SkyWars` (`/swlobby`), calling `leave_arena` first would cause a
            // double world transfer (`arena -> bedwars_lobby -> target_lobby`). Instead, skip
            // `leave_arena` and transfer directly to `target_kind`:
            // `BedwarsManager::on_player_world_change` (`EventPriority::Low`) executes full clean
            // arena departure (`leave_player_without_transfer`) before `LobbyPlugin`
            // (`EventPriority::High`) equips the target lobby state.
            let leave_targets_this_lobby =
                !runtime.has_sub_lobbies() || target_kind == LobbyKind::BedWars;
            if leave_targets_this_lobby || was_in_target_world {
                if !was_in_target_world {
                    runtime.pending_lobby_transfers.write().insert(uuid);
                }
                let leave_ok = bw_api.leave_arena(uuid).is_ok();
                if !was_in_target_world {
                    handled_by_event = !runtime.pending_lobby_transfers.write().remove(&uuid);
                }
                if leave_ok
                    && !was_in_target_world
                    && ctx.server.player_world(uuid).as_deref() == Some(target_world.as_str())
                {
                    left_arena_to_target = true;
                }
            }
        }
    }

    if left_arena_to_target {
        if !handled_by_event {
            runtime.apply_lobby_state_for_kind(
                ctx.server.as_ref(),
                &ctx.services,
                uuid,
                target_kind,
            );
        }
    } else {
        let _ = runtime.send_player_to_lobby_kind(
            ctx.server.as_ref(),
            &ctx.services,
            uuid,
            target_kind,
        );
        // Fallback safety for mock/standalone `BedwarsApi` implementations without a
        // `PlayerWorldChangeEvent` listener: if still tracked in BedWars, leave cleanly and
        // ensure the player finishes in `target_kind`.
        if let Some(bw_api) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
            if bw_api.player_arena(uuid).is_some() {
                let _ = bw_api.leave_arena(uuid);
                if ctx.server.player_world(uuid).as_deref() != Some(target_world.as_str()) {
                    let _ = runtime.send_player_to_lobby_kind(
                        ctx.server.as_ref(),
                        &ctx.services,
                        uuid,
                        target_kind,
                    );
                }
            }
        }
    }

    let reply = match target_kind {
        LobbyKind::Main => {
            if runtime.has_sub_lobbies() {
                lang.tr("已传送至主大厅！", "Teleported to the Main Lobby!")
            } else {
                lang.tr(
                    "已传送至起床战争主大厅！",
                    "Teleported to the BedWars Lobby!",
                )
            }
        }
        LobbyKind::BedWars => lang.tr(
            "已传送至起床战争大厅！",
            "Teleported to the BedWars Lobby!",
        ),
        LobbyKind::Duels => lang.tr(
            "已传送至决斗竞技大厅！",
            "Teleported to the Duels Lobby!",
        ),
        LobbyKind::SkyWars => lang.tr(
            "已传送至空岛战争大厅！",
            "Teleported to the SkyWars Lobby!",
        ),
    };
    ctx.reply(ChatComponent::text(reply).color(ChatColor::Green));
    Ok(())
}

/// `/lobby [main|bw|bedwars|duels|sw|skywars]`: leaves any active minigame/replay cleanly and
/// returns to the chosen lobby tier (defaulting to Main Lobby). Never claims `/l` (reserved for
/// `a05777mc-auth` `/login`).
pub struct LobbyCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl LobbyCommand {
    fn dispatch_with_optional_target(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let target = match ctx.args.first() {
            None => LobbyKind::Main,
            Some(arg) => match parse_lobby_target(arg) {
                Some(kind) => kind,
                None => {
                    let lang = ctx.server.language();
                    ctx.reply(
                        ChatComponent::text(if lang.is_en() {
                            format!(
                                "Unknown lobby target '{arg}'. Usage: /{} [main|bw|bedwars|duels|sw|skywars]",
                                ctx.label
                            )
                        } else {
                            format!(
                                "未知大厅目标 '{arg}'。用法: /{} [main|bw|bedwars|duels|sw|skywars]",
                                ctx.label
                            )
                        })
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                }
            },
        };
        execute_lobby_transfer(&self.runtime, ctx, target)
    }
}

impl CommandHandler for LobbyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "lobby".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "返回主大厅或切换至起床/决斗/空岛专属大厅",
                    "Return to the Main Lobby or switch to BedWars/Duels/SkyWars Lobby",
                )
                .to_string(),
            usage: "/lobby [main|bw|bedwars|duels|sw|skywars]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        self.dispatch_with_optional_target(ctx)
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        lobby_target_tab_complete(&ctx.args)
    }
}

/// Primary `/hub [main|bw|bedwars|duels|sw|skywars]` handler registered alongside `/lobby` so
/// LobbyPlugin takes precedence over `a05777mc-example-plugin`'s `/hub` regardless of load order.
pub struct LobbyHubCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl CommandHandler for LobbyHubCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "hub".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "返回主大厅或切换至起床/决斗/空岛专属大厅",
                    "Return to the Main Lobby or switch to BedWars/Duels/SkyWars Lobby",
                )
                .to_string(),
            usage: "/hub [main|bw|bedwars|duels|sw|skywars]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        LobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }
        .dispatch_with_optional_target(ctx)
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        lobby_target_tab_complete(&ctx.args)
    }
}

/// `/bwlobby`: shortcut directly to the BedWars Exclusive Lobby (`LobbyKind::BedWars`).
pub struct BwLobbyCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl CommandHandler for BwLobbyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "bwlobby".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr("前往起床战争专属大厅", "Teleport to the BedWars Lobby")
                .to_string(),
            usage: "/bwlobby".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        execute_lobby_transfer(&self.runtime, ctx, LobbyKind::BedWars)
    }
}

/// `/duellobby`: shortcut directly to the Duels Exclusive Lobby (`LobbyKind::Duels`).
pub struct DuelLobbyCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl CommandHandler for DuelLobbyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "duellobby".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr("前往决斗竞技专属大厅", "Teleport to the Duels Lobby")
                .to_string(),
            usage: "/duellobby".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        execute_lobby_transfer(&self.runtime, ctx, LobbyKind::Duels)
    }
}

/// `/swlobby` (`/skywarslobby`): shortcut directly to the SkyWars Exclusive Lobby
/// (`LobbyKind::SkyWars`).
pub struct SwLobbyCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl CommandHandler for SwLobbyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "swlobby".to_string(),
            aliases: vec!["skywarslobby".to_string()],
            description: lang
                .tr("前往空岛战争专属大厅", "Teleport to the SkyWars Lobby")
                .to_string(),
            usage: "/swlobby".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        execute_lobby_transfer(&self.runtime, ctx, LobbyKind::SkyWars)
    }
}

/// `/npc <list|reload|tp <id>>`: inspects, reloads, or teleports to configured lobby NPCs across
/// all active lobby worlds.
pub struct NpcCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl CommandHandler for NpcCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "npc".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr("管理所有大厅 NPC", "Manage Lobby NPCs across all lobbies")
                .to_string(),
            usage: "/npc <list|reload|tp <id>>".to_string(),
            permission: Some("a05777mc.lobby.admin".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let sub = ctx.args.first().map(|s| s.to_ascii_lowercase());
        match sub.as_deref() {
            Some("list") | None => {
                let npcs = self.runtime.active_npcs();
                if npcs.is_empty() {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "当前没有已加载的大厅 NPC。",
                            "No lobby NPCs are currently loaded.",
                        ))
                        .color(ChatColor::Yellow),
                    );
                    return Ok(());
                }
                let mut lines = vec![if lang.is_en() {
                    format!("§eLobby NPCs ({}):", npcs.len())
                } else {
                    format!("§e大厅 NPC 列表 ({})：", npcs.len())
                }];
                for npc in npcs {
                    lines.push(format!(
                        "§7- §b{} §8[{}] (eid={}, action={}, pos={:.1},{:.1},{:.1})",
                        npc.id,
                        npc.world,
                        npc.entity_id,
                        npc.action,
                        npc.location.x,
                        npc.location.y,
                        npc.location.z
                    ));
                }
                ctx.reply(ChatComponent::from_legacy_str(&lines.join("\n")));
            }
            Some("reload") => {
                let count = {
                    let _lifecycle_guard = self.runtime.npc_lifecycle_lock.lock();
                    let path_opt = self.runtime.config_path.read().clone();
                    if let Some(path) = path_opt {
                        let loaded = LobbyConfig::load_or_default_for_language(&path, lang)?;
                        let prev_worlds: Vec<String> = self
                            .runtime
                            .config
                            .read()
                            .active_lobby_worlds()
                            .into_iter()
                            .map(|(_, w)| w)
                            .collect();
                        let next_worlds: Vec<String> = loaded
                            .active_lobby_worlds()
                            .into_iter()
                            .map(|(_, w)| w)
                            .collect();

                        for prev_world in &prev_worlds {
                            if !next_worlds.iter().any(|w| w == prev_world) {
                                cleanup_old_lobby_world(
                                    &self.runtime,
                                    ctx.server.as_ref(),
                                    prev_world,
                                );
                            }
                        }

                        *self.runtime.config.write() = loaded;
                        self.runtime
                            .load_and_register_all_lobby_worlds(ctx.server.as_ref());
                    }
                    self.runtime
                        .spawn_all_npcs_locked(ctx.server.as_ref(), &ctx.services);
                    self.runtime.active_npcs().len()
                };
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!("Reloaded lobby config and respawned {count} NPCs.")
                    } else {
                        format!("已重载大厅配置并重新生成 {count} 个 NPC。")
                    })
                    .color(ChatColor::Green),
                );
            }
            Some("tp") => {
                let Some(target_id) = ctx.args.get(1) else {
                    ctx.reply(
                        ChatComponent::text(lang.tr("用法: /npc tp <id>", "Usage: /npc tp <id>"))
                            .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                let CommandSender::Player { uuid, .. } = ctx.sender else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "仅玩家可传送至大厅 NPC。",
                            "Only players can teleport to lobby NPCs.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                let active_npcs = self.runtime.active_npcs();
                let current_world = ctx.server.player_world(uuid);
                let npc = if let Some((world_part, id_part)) = target_id.split_once(':') {
                    active_npcs.into_iter().find(|n| {
                        n.world.eq_ignore_ascii_case(world_part)
                            && n.id.eq_ignore_ascii_case(id_part)
                    })
                } else {
                    current_world
                        .as_deref()
                        .and_then(|cw| {
                            active_npcs
                                .iter()
                                .find(|n| n.world == cw && n.id.eq_ignore_ascii_case(target_id))
                                .cloned()
                        })
                        .or_else(|| {
                            active_npcs
                                .into_iter()
                                .find(|n| n.id.eq_ignore_ascii_case(target_id))
                        })
                };
                let Some(npc) = npc else {
                    ctx.reply(
                        ChatComponent::text(if lang.is_en() {
                            format!("NPC '{target_id}' not found.")
                        } else {
                            format!("未找到编号为 '{target_id}' 的 NPC。")
                        })
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                if let Some(bw_api) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
                    if bw_api.player_arena(uuid).is_some() {
                        let _ = bw_api.leave_arena(uuid);
                    }
                }
                ctx.server.anticheat_exempt_ticks(uuid, 40);
                if ctx.server.player_world(uuid).as_deref() != Some(npc.world.as_str()) {
                    let _ = ctx
                        .server
                        .transfer_player_world(uuid, &npc.world, npc.location);
                } else {
                    let _ = ctx.server.teleport_player(uuid, npc.location);
                }
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!("Teleported to NPC '{}' in '{}'.", npc.id, npc.world)
                    } else {
                        format!("已传送至 '{}' 中的 NPC '{}'。", npc.world, npc.id)
                    })
                    .color(ChatColor::Green),
                );
            }
            Some(other) => {
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!("Unknown subcommand '{other}'. Usage: /npc <list|reload|tp <id>>")
                    } else {
                        format!("未知子指令 '{other}'。用法: /npc <list|reload|tp <id>>")
                    })
                    .color(ChatColor::Red),
                );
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
            return ["list", "reload", "tp"]
                .into_iter()
                .filter(|s| s.starts_with(&prefix))
                .map(str::to_string)
                .collect();
        }
        if ctx.args.len() == 2 && ctx.args[0].eq_ignore_ascii_case("tp") {
            let prefix = ctx.args[1].to_ascii_lowercase();
            let npcs = self.runtime.active_npcs();
            if prefix.contains(':') {
                return npcs
                    .into_iter()
                    .map(|n| format!("{}:{}", n.world, n.id))
                    .filter(|s| s.to_ascii_lowercase().starts_with(&prefix))
                    .collect();
            }
            let mut results: Vec<String> = Vec::new();
            for n in npcs {
                if n.id.to_ascii_lowercase().starts_with(&prefix)
                    && !results.iter().any(|existing| existing == &n.id)
                {
                    results.push(n.id);
                }
            }
            return results;
        }
        Vec::new()
    }
}

/// `/setlobby [main|bw|bedwars|duels|sw|skywars]`: updates the spawn point (and world when needed)
/// of the specified lobby tier, or the lobby world the admin is currently standing in.
pub struct SetLobbyCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl CommandHandler for SetLobbyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "setlobby".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr(
                    "将大厅出生点设置为当前位置（支持主大厅/起床/决斗/空岛）",
                    "Set a lobby spawn to your current location (main/bw/duels/sw)",
                )
                .to_string(),
            usage: "/setlobby [main|bw|bedwars|duels|sw|skywars]".to_string(),
            permission: Some("a05777mc.lobby.admin".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let CommandSender::Player { uuid, .. } = ctx.sender else {
            ctx.reply(
                ChatComponent::text(lang.tr(
                    "仅玩家可执行 /setlobby。",
                    "Only players can execute /setlobby.",
                ))
                .color(ChatColor::Red),
            );
            return Ok(());
        };
        let Some(player) = ctx.server.get_player(uuid) else {
            return Ok(());
        };

        let target_kind = match ctx.args.first() {
            Some(arg) => match parse_lobby_target(arg) {
                Some(kind) => kind,
                None => {
                    ctx.reply(
                        ChatComponent::text(if lang.is_en() {
                            format!(
                                "Unknown lobby target '{arg}'. Usage: /setlobby [main|bw|bedwars|duels|sw|skywars]"
                            )
                        } else {
                            format!("未知大厅目标 '{arg}'。用法: /setlobby [main|bw|bedwars|duels|sw|skywars]")
                        })
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                }
            },
            None => match self.runtime.lobby_kind_of(&player.world) {
                Some(LobbyKind::BedWars) => LobbyKind::BedWars,
                Some(LobbyKind::Duels) => LobbyKind::Duels,
                Some(LobbyKind::SkyWars) => LobbyKind::SkyWars,
                _ => LobbyKind::Main,
            },
        };

        if let Some(bw_api) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
            let is_arena_world = bw_api.arenas().into_iter().any(|arena| {
                bw_api.arena_world(&arena.id).as_deref() == Some(player.world.as_str())
            });
            if is_arena_world {
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!(
                            "Cannot set BedWars arena world '{}' as a lobby spawn!",
                            player.world
                        )
                    } else {
                        format!(
                            "不能将起床战争地图世界 '{}' 设置为大厅出生点！",
                            player.world
                        )
                    })
                    .color(ChatColor::Red),
                );
                return Ok(());
            }
        }
        if let Some(duels_api) = ctx.services.get::<Arc<dyn DuelsApi>>() {
            if duels_api.player_match_world(uuid).as_deref() == Some(player.world.as_str()) {
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!(
                            "Cannot set Duels arena world '{}' as a lobby spawn!",
                            player.world
                        )
                    } else {
                        format!(
                            "不能将决斗竞技场世界 '{}' 设置为大厅出生点！",
                            player.world
                        )
                    })
                    .color(ChatColor::Red),
                );
                return Ok(());
            }
        }
        if let Some(sw_api) = ctx.services.get::<Arc<dyn SkywarsApi>>() {
            if sw_api.player_match_world(uuid).as_deref() == Some(player.world.as_str()) {
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!(
                            "Cannot set SkyWars arena world '{}' as a lobby spawn!",
                            player.world
                        )
                    } else {
                        format!(
                            "不能将空岛战争地图世界 '{}' 设置为大厅出生点！",
                            player.world
                        )
                    })
                    .color(ChatColor::Red),
                );
                return Ok(());
            }
        }
        let is_replay_world = player.world.starts_with("replay_")
            || ctx
                .services
                .get::<Arc<dyn ReplayApi>>()
                .is_some_and(|r| r.is_watching_replay(uuid));
        if is_replay_world {
            ctx.reply(
                ChatComponent::text(if lang.is_en() {
                    format!(
                        "Cannot set temporary replay world '{}' as a lobby spawn!",
                        player.world
                    )
                } else {
                    format!(
                        "不能将临时回放世界 '{}' 设置为大厅出生点！",
                        player.world
                    )
                })
                .color(ChatColor::Red),
            );
            return Ok(());
        }

        let void_y = {
            let cfg = self.runtime.config.read();
            match target_kind {
                LobbyKind::Main => cfg.void_y,
                LobbyKind::BedWars => match cfg.active_bedwars_lobby() {
                    Some(sub) => sub.void_y,
                    None => {
                        ctx.reply(
                            ChatComponent::text(lang.tr(
                                "起床战争专属大厅未启用，无法设置出生点。",
                                "BedWars Lobby is not enabled in lobby config.",
                            ))
                            .color(ChatColor::Red),
                        );
                        return Ok(());
                    }
                },
                LobbyKind::Duels => match cfg.active_duels_lobby() {
                    Some(sub) => sub.void_y,
                    None => {
                        ctx.reply(
                            ChatComponent::text(lang.tr(
                                "决斗竞技专属大厅未启用，无法设置出生点。",
                                "Duels Lobby is not enabled in lobby config.",
                            ))
                            .color(ChatColor::Red),
                        );
                        return Ok(());
                    }
                },
                LobbyKind::SkyWars => match cfg.active_skywars_lobby() {
                    Some(sub) => sub.void_y,
                    None => {
                        ctx.reply(
                            ChatComponent::text(lang.tr(
                                "空岛战争专属大厅未启用，无法设置出生点。",
                                "SkyWars Lobby is not enabled in lobby config.",
                            ))
                            .color(ChatColor::Red),
                        );
                        return Ok(());
                    }
                },
            }
        };

        if player.location.y < void_y {
            ctx.reply(
                ChatComponent::text(if lang.is_en() {
                    format!(
                        "Current Y={:.1} is below lobby void rescue threshold void_y={:.1}; cannot set lobby spawn!",
                        player.location.y, void_y
                    )
                } else {
                    format!(
                        "当前位置 Y={:.1} 低于大厅虚空救援阈值 void_y={:.1}，无法设置大厅出生点！",
                        player.location.y, void_y
                    )
                })
                .color(ChatColor::Red),
            );
            return Ok(());
        }

        let (prev_world_name, prev_world_dir, world_changed, cleared_mismatched_world_dir) = {
            let _lifecycle_guard = self.runtime.npc_lifecycle_lock.lock();
            let mut next_cfg = self.runtime.config.read().clone();
            let (prev_world_name, prev_world_dir, world_changed, cleared_mismatched_world_dir) =
                match target_kind {
                    LobbyKind::Main => {
                        let prev_world_name = next_cfg.world_name.clone();
                        let prev_world_dir = next_cfg.world_dir.clone();
                        let world_changed = prev_world_name != player.world;
                        let mut cleared = false;

                        next_cfg.world_name = player.world.clone();
                        next_cfg.spawn = LobbySpawnConfig::from_location(player.location);

                        if world_changed && !prev_world_dir.trim().is_empty() {
                            let dir_leaf_matches = Path::new(&prev_world_dir)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .is_some_and(|leaf| leaf == player.world);
                            if !dir_leaf_matches {
                                next_cfg.world_dir.clear();
                                cleared = true;
                            }
                        }
                        (prev_world_name, prev_world_dir, world_changed, cleared)
                    }
                    LobbyKind::BedWars => {
                        let Some(sub) = next_cfg.bedwars_lobby.as_mut() else {
                            return Ok(());
                        };
                        let prev_world_name = sub.world_name.clone();
                        let prev_world_dir = sub.world_dir.clone();
                        let world_changed = prev_world_name != player.world;
                        let mut cleared = false;

                        sub.world_name = player.world.clone();
                        sub.spawn = LobbySpawnConfig::from_location(player.location);

                        if world_changed && !prev_world_dir.trim().is_empty() {
                            let dir_leaf_matches = Path::new(&prev_world_dir)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .is_some_and(|leaf| leaf == player.world);
                            if !dir_leaf_matches {
                                sub.world_dir.clear();
                                cleared = true;
                            }
                        }
                        (prev_world_name, prev_world_dir, world_changed, cleared)
                    }
                    LobbyKind::Duels => {
                        let Some(sub) = next_cfg.duels_lobby.as_mut() else {
                            return Ok(());
                        };
                        let prev_world_name = sub.world_name.clone();
                        let prev_world_dir = sub.world_dir.clone();
                        let world_changed = prev_world_name != player.world;
                        let mut cleared = false;

                        sub.world_name = player.world.clone();
                        sub.spawn = LobbySpawnConfig::from_location(player.location);

                        if world_changed && !prev_world_dir.trim().is_empty() {
                            let dir_leaf_matches = Path::new(&prev_world_dir)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .is_some_and(|leaf| leaf == player.world);
                            if !dir_leaf_matches {
                                sub.world_dir.clear();
                                cleared = true;
                            }
                        }
                        (prev_world_name, prev_world_dir, world_changed, cleared)
                    }
                    LobbyKind::SkyWars => {
                        let Some(sub) = next_cfg.skywars_lobby.as_mut() else {
                            return Ok(());
                        };
                        let prev_world_name = sub.world_name.clone();
                        let prev_world_dir = sub.world_dir.clone();
                        let world_changed = prev_world_name != player.world;
                        let mut cleared = false;

                        sub.world_name = player.world.clone();
                        sub.spawn = LobbySpawnConfig::from_location(player.location);

                        if world_changed && !prev_world_dir.trim().is_empty() {
                            let dir_leaf_matches = Path::new(&prev_world_dir)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .is_some_and(|leaf| leaf == player.world);
                            if !dir_leaf_matches {
                                sub.world_dir.clear();
                                cleared = true;
                            }
                        }
                        (prev_world_name, prev_world_dir, world_changed, cleared)
                    }
                };

            // Persist atomically to disk BEFORE mutating in-memory config, world spawn, or NPCs.
            if let Some(path) = self.runtime.config_path.read().clone() {
                next_cfg.save(&path)?;
            }

            if world_changed && !next_cfg.is_lobby_world(&prev_world_name) {
                cleanup_old_lobby_world(&self.runtime, ctx.server.as_ref(), &prev_world_name);
            }

            *self.runtime.config.write() = next_cfg;
            ctx.server
                .set_world_spawn_location(&player.world, player.location);
            ctx.server.register_lobby_world(&player.world);

            if world_changed {
                self.runtime
                    .spawn_all_npcs_locked(ctx.server.as_ref(), &ctx.services);
            }

            (
                prev_world_name,
                prev_world_dir,
                world_changed,
                cleared_mismatched_world_dir,
            )
        };

        ctx.reply(
            ChatComponent::text(if lang.is_en() {
                format!(
                    "Updated lobby spawn in world '{}' to ({:.2}, {:.2}, {:.2}).",
                    player.world, player.location.x, player.location.y, player.location.z
                )
            } else {
                format!(
                    "已将世界 '{}' 的大厅出生点更新为 ({:.2}, {:.2}, {:.2})。",
                    player.world, player.location.x, player.location.y, player.location.z
                )
            })
            .color(ChatColor::Green),
        );
        if cleared_mismatched_world_dir {
            warn!(
                "Lobby world changed from '{}' to '{}'; cleared mismatched world_dir '{}' to prevent loading the old world directory on next startup",
                prev_world_name, player.world, prev_world_dir
            );
            ctx.reply(
                ChatComponent::text(if lang.is_en() {
                    format!(
                        "Note: lobby world changed from '{}' to '{}'; cleared old world_dir ('{}') to avoid loading the old directory on restart. Configure world_dir in lobby config if '{}' must be loaded from disk.",
                        prev_world_name, player.world, prev_world_dir, player.world
                    )
                } else {
                    format!(
                        "注意：大厅世界已从 '{}' 切换为 '{}'，原 world_dir ('{}') 已清空以防止下次启动加载旧目录；若 '{}' 需要从磁盘加载，请在 lobby.toml 中手动配置 world_dir。",
                        prev_world_name, player.world, prev_world_dir, player.world
                    )
                })
                .color(ChatColor::Yellow),
            );
        } else if world_changed && prev_world_dir.trim().is_empty() {
            ctx.reply(
                ChatComponent::text(if lang.is_en() {
                    format!(
                        "Note: lobby world changed to '{}' and world_dir is empty; verify your lobby config.",
                        player.world
                    )
                } else {
                    format!(
                        "注意：大厅世界已切换为 '{}'，当前 world_dir 为空，请确认 lobby.toml 配置正确。",
                        player.world
                    )
                })
                .color(ChatColor::Yellow),
            );
        }
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        lobby_target_tab_complete(&ctx.args)
    }
}

fn cleanup_old_lobby_world(
    runtime: &LobbyRuntime,
    server: &dyn ServerHandle,
    prev_world_name: &str,
) {
    let old_world_players: Vec<uuid::Uuid> = server
        .online_players_in_world(prev_world_name)
        .into_iter()
        .map(|p| p.uuid)
        .collect();
    for pid in &old_world_players {
        runtime.close_open_lobby_guis(server, *pid);
        runtime.last_scoreboard.remove(pid);
        server.clear_sidebar_scoreboard(*pid);
        runtime.clear_visibility_pairs(server, *pid);
    }
    if !old_world_players.is_empty() {
        let mut hidden = runtime.hidden_players.write();
        for pid in &old_world_players {
            hidden.remove(pid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LobbyPlugin;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{
        BungeeApi, CommandDispatchResult, DefaultPermissionManager, PermissionProvider,
        PlayerSnapshot, PluginManager,
    };
    use a05777mc_types::{EntityId, Location};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicBool, Ordering};
    use uuid::Uuid;

    struct ToggleAuthApi {
        authenticated: AtomicBool,
        locked: AtomicBool,
    }

    impl AuthApi for ToggleAuthApi {
        fn is_authenticated(&self, _uuid: Uuid) -> bool {
            self.authenticated.load(Ordering::SeqCst)
        }

        fn is_locked(&self, _uuid: Uuid) -> bool {
            self.locked.load(Ordering::SeqCst)
        }

        fn is_registered(&self, _username: &str) -> bool {
            true
        }
    }

    #[test]
    fn lobby_does_not_claim_l_alias_and_ignores_auth_locked_players() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(LobbyPlugin::with_config(LobbyConfig::default())))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&srv_dyn))
            .unwrap();

        let auth = Arc::new(ToggleAuthApi {
            authenticated: AtomicBool::new(false),
            locked: AtomicBool::new(true),
        });
        manager
            .services()
            .register(Arc::clone(&auth) as Arc<dyn AuthApi>);

        let uuid = Uuid::new_v4();
        let start_loc = Location::new(42.0, 90.0, -17.0, 0.0, 0.0, true);
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            uuid,
            "LockedUser",
            start_loc,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        ));
        let sender = CommandSender::Player {
            uuid,
            name: "LockedUser".to_string(),
        };

        // `/l` must NOT be claimed by LobbyCommand (reserved for AuthPlugin `/login`).
        assert_eq!(
            manager.commands().dispatch_with_services(
                sender.clone(),
                "/l secret",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms),
                bungee.clone(),
                Arc::clone(manager.services()),
            ),
            CommandDispatchResult::UnknownCommand("l".to_string())
        );

        // `/lobby`, `/hub`, `/bwlobby`, `/duellobby`, `/swlobby`, `/skywarslobby` must silently
        // no-op while AuthApi::is_locked == true OR AuthApi::is_authenticated == false.
        let guarded_cmds = [
            "/lobby",
            "/hub",
            "/lobby bw",
            "/lobby duels",
            "/lobby sw",
            "/lobby skywars",
            "/bwlobby",
            "/duellobby",
            "/swlobby",
            "/skywarslobby",
        ];
        for (authed, locked) in [(false, true), (false, false), (true, true)] {
            auth.authenticated.store(authed, Ordering::SeqCst);
            auth.locked.store(locked, Ordering::SeqCst);
            server.clear_recorded();
            for cmd in guarded_cmds {
                assert_eq!(
                    manager.commands().dispatch_with_services(
                        sender.clone(),
                        cmd,
                        Arc::clone(&srv_dyn),
                        Arc::clone(&perms),
                        bungee.clone(),
                        Arc::clone(manager.services()),
                    ),
                    CommandDispatchResult::Executed
                );
                assert_eq!(server.get_player(uuid).unwrap().location, start_loc);
                assert!(server.get_player_slot(uuid, crate::SLOT_GAME_SELECTOR).is_none());
                assert!(server.sent_messages().is_empty());
            }
        }

        // Once authenticated AND unlocked, `/lobby`, `/lobby bw`, `/bwlobby`, `/lobby duels`,
        // `/duellobby`, `/lobby sw`, `/lobby skywars`, `/swlobby`, `/skywarslobby`, and `/hub`
        // route cleanly.
        auth.authenticated.store(true, Ordering::SeqCst);
        auth.locked.store(false, Ordering::SeqCst);
        for (cmd, expected_world, expected_slot36) in [
            ("/lobby", "bw_lobby", crate::ITEM_COMPASS),
            ("/lobby bw", "bedwars_lobby", crate::ITEM_COMPASS),
            ("/lobby duels", "duels_lobby", crate::ITEM_DIAMOND_SWORD),
            ("/lobby sw", "skywars_lobby", crate::ITEM_FEATHER),
            ("/lobby skywars", "skywars_lobby", crate::ITEM_FEATHER),
            ("/bwlobby", "bedwars_lobby", crate::ITEM_COMPASS),
            ("/duellobby", "duels_lobby", crate::ITEM_DIAMOND_SWORD),
            ("/swlobby", "skywars_lobby", crate::ITEM_FEATHER),
            ("/skywarslobby", "skywars_lobby", crate::ITEM_FEATHER),
            ("/hub main", "bw_lobby", crate::ITEM_COMPASS),
        ] {
            assert_eq!(
                manager.commands().dispatch_with_services(
                    sender.clone(),
                    cmd,
                    Arc::clone(&srv_dyn),
                    Arc::clone(&perms),
                    bungee.clone(),
                    Arc::clone(manager.services()),
                ),
                CommandDispatchResult::Executed,
                "command `{cmd}` failed"
            );
            assert_eq!(
                server.player_world(uuid).as_deref(),
                Some(expected_world),
                "command `{cmd}` did not move player to {expected_world}"
            );
            assert_eq!(
                server.get_player_slot(uuid, crate::SLOT_GAME_SELECTOR).map(|i| i.item_id),
                Some(expected_slot36),
                "command `{cmd}` hotbar slot 36 mismatch"
            );
        }
        assert!(!server.sent_messages().is_empty());

        manager.disable_all();
    }
}
