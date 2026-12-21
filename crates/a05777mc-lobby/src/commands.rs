//! Lobby plugin commands: `/lobby` (`/hub`), `/npc`, and `/setlobby`.

use crate::config::{LobbyConfig, LobbySpawnConfig};
use crate::state::LobbyRuntime;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::{
    AuthApi, CommandContext, CommandHandler, CommandSender, CommandSpec, ServerHandle,
};
use a05777mc_types::{ChatColor, ChatComponent};
use std::path::Path;
use std::sync::Arc;
use tracing::warn;

/// `/lobby`: leaves any active BedWars arena and returns to hub spawn.
pub struct LobbyCommand {
    pub runtime: Arc<LobbyRuntime>,
}

impl LobbyCommand {
    fn send_to_lobby(&self, ctx: &CommandContext) -> anyhow::Result<()> {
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
            .is_some_and(|a| a.is_locked(uuid))
        {
            return Ok(());
        }

        let lobby_world = self.runtime.world_name();
        let was_in_lobby = ctx.server.player_world(uuid).as_deref() == Some(lobby_world.as_str());
        let mut left_arena_to_lobby = false;
        let mut handled_by_event = false;

        if let Some(bw_api) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
            if bw_api.player_arena(uuid).is_some() {
                if !was_in_lobby {
                    self.runtime.pending_lobby_transfers.write().insert(uuid);
                }
                let leave_ok = bw_api.leave_arena(uuid).is_ok();
                if !was_in_lobby {
                    handled_by_event = !self.runtime.pending_lobby_transfers.write().remove(&uuid);
                }
                if leave_ok
                    && !was_in_lobby
                    && ctx.server.player_world(uuid).as_deref() == Some(lobby_world.as_str())
                {
                    left_arena_to_lobby = true;
                }
            }
        }

        if left_arena_to_lobby {
            if !handled_by_event {
                self.runtime
                    .apply_lobby_state(ctx.server.as_ref(), &ctx.services, uuid);
            }
        } else {
            self.runtime
                .send_player_to_lobby(ctx.server.as_ref(), &ctx.services, uuid);
        }
        ctx.reply(
            ChatComponent::text(lang.tr(
                "已传送至起床战争主大厅！",
                "Teleported to the BedWars Lobby!",
            ))
            .color(ChatColor::Green),
        );
        Ok(())
    }
}

impl CommandHandler for LobbyCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.runtime.language();
        CommandSpec {
            name: "lobby".to_string(),
            aliases: Vec::new(),
            description: lang
                .tr("返回起床战争主大厅", "Return to the BedWars Main Lobby")
                .to_string(),
            usage: "/lobby".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        self.send_to_lobby(ctx)
    }
}

/// Primary `/hub` handler registered alongside `/lobby` so BedWars hub takes precedence
/// over `example-plugin`'s `/hub` regardless of plugin load order.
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
                .tr("返回起床战争主大厅", "Return to the BedWars Main Lobby")
                .to_string(),
            usage: "/hub".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        LobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }
        .send_to_lobby(ctx)
    }
}

/// `/npc <list|reload|tp <id>>`: inspects, reloads, or teleports to configured lobby NPCs.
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
                .tr("管理起床战争主大厅 NPC", "Manage BedWars Lobby NPCs")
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
                    format!("§e主大厅 NPC 列表 ({})：", npcs.len())
                }];
                for npc in npcs {
                    lines.push(format!(
                        "§7- §b{} §8(eid={}, action={}, pos={:.1},{:.1},{:.1})",
                        npc.id,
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
                        let prev_world_name = self.runtime.config.read().world_name.clone();
                        let world_changed = loaded.world_name != prev_world_name;
                        if !ctx
                            .server
                            .world_names()
                            .iter()
                            .any(|w| w == &loaded.world_name)
                        {
                            if !loaded.world_dir.trim().is_empty() {
                                if let Err(err) = ctx.server.load_world_readonly(
                                    &loaded.world_name,
                                    Path::new(&loaded.world_dir),
                                    "empty",
                                ) {
                                    warn!(
                                        "Could not load lobby world '{}' from '{}': {err}",
                                        loaded.world_name, loaded.world_dir
                                    );
                                }
                            } else {
                                warn!(
                                    "Lobby world '{}' is not loaded and `world_dir` is empty; configure `world_dir` to auto-load it",
                                    loaded.world_name
                                );
                            }
                        }
                        if world_changed {
                            cleanup_old_lobby_world(
                                &self.runtime,
                                ctx.server.as_ref(),
                                &prev_world_name,
                            );
                        }
                        ctx.server.set_world_spawn_location(
                            &loaded.world_name,
                            loaded.spawn.to_location(),
                        );
                        *self.runtime.config.write() = loaded;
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
                let npc = self
                    .runtime
                    .active_npcs()
                    .into_iter()
                    .find(|n| n.id.eq_ignore_ascii_case(target_id));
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
                let world_name = self.runtime.world_name();
                ctx.server.anticheat_exempt_ticks(uuid, 40);
                if ctx.server.player_world(uuid).as_deref() != Some(&world_name) {
                    let _ = ctx.server.transfer_player_world(uuid, &world_name, npc.location);
                } else {
                    let _ = ctx.server.teleport_player(uuid, npc.location);
                }
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!("Teleported to NPC '{}'.", npc.id)
                    } else {
                        format!("已传送至 NPC '{}'。", npc.id)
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
            let prefix = ctx.args.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
            return ["list", "reload", "tp"]
                .into_iter()
                .filter(|s| s.starts_with(&prefix))
                .map(str::to_string)
                .collect();
        }
        if ctx.args.len() == 2 && ctx.args[0].eq_ignore_ascii_case("tp") {
            let prefix = ctx.args[1].to_ascii_lowercase();
            return self
                .runtime
                .active_npcs()
                .into_iter()
                .map(|n| n.id)
                .filter(|id| id.to_ascii_lowercase().starts_with(&prefix))
                .collect();
        }
        Vec::new()
    }
}

/// `/setlobby`: updates the hub spawn point to the sender's current world & location.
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
                    "将起床战争主大厅出生点设置为当前位置",
                    "Set the BedWars Lobby spawn to your current location",
                )
                .to_string(),
            usage: "/setlobby".to_string(),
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

        if let Some(bw_api) = ctx.services.get::<Arc<dyn BedwarsApi>>() {
            let is_arena_world = bw_api.arenas().into_iter().any(|arena| {
                bw_api.arena_world(&arena.id).as_deref() == Some(player.world.as_str())
            });
            if is_arena_world {
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!(
                            "Cannot set BedWars arena world '{}' as the lobby spawn!",
                            player.world
                        )
                    } else {
                        format!(
                            "不能将起床战争地图世界 '{}' 设置为主大厅出生点！",
                            player.world
                        )
                    })
                    .color(ChatColor::Red),
                );
                return Ok(());
            }
        }

        let void_y = self.runtime.config.read().void_y;
        if player.location.y < void_y {
            ctx.reply(
                ChatComponent::text(if lang.is_en() {
                    format!(
                        "Current Y={:.1} is below lobby void rescue threshold void_y={:.1}; cannot set lobby spawn!",
                        player.location.y, void_y
                    )
                } else {
                    format!(
                        "当前位置 Y={:.1} 低于大厅虚空救援阈值 void_y={:.1}，无法设置主大厅出生点！",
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
            let prev_world_name = next_cfg.world_name.clone();
            let prev_world_dir = next_cfg.world_dir.clone();
            let world_changed = prev_world_name != player.world;
            let mut cleared_mismatched_world_dir = false;

            next_cfg.world_name = player.world.clone();
            next_cfg.spawn = LobbySpawnConfig::from_location(player.location);

            if world_changed && !prev_world_dir.trim().is_empty() {
                let dir_leaf_matches = Path::new(&prev_world_dir)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|leaf| leaf == player.world);
                if !dir_leaf_matches {
                    next_cfg.world_dir.clear();
                    cleared_mismatched_world_dir = true;
                }
            }

            // Persist atomically to disk BEFORE mutating in-memory config, world spawn, or NPCs.
            if let Some(path) = self.runtime.config_path.read().clone() {
                next_cfg.save(&path)?;
            }

            if world_changed {
                cleanup_old_lobby_world(&self.runtime, ctx.server.as_ref(), &prev_world_name);
            }

            *self.runtime.config.write() = next_cfg;
            ctx.server
                .set_world_spawn_location(&player.world, player.location);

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
        runtime.selector_rendered_state.remove(pid);
        if runtime.open_selectors.write().remove(pid) {
            server.close_window(*pid, crate::GAME_SELECTOR_WINDOW_ID);
        }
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
        locked: AtomicBool,
    }

    impl AuthApi for ToggleAuthApi {
        fn is_authenticated(&self, _uuid: Uuid) -> bool {
            !self.locked.load(Ordering::SeqCst)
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

        // `/lobby` and `/hub` must silently no-op while AuthApi::is_locked == true.
        server.clear_recorded();
        for cmd in ["/lobby", "/hub"] {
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

        // Once unlocked, `/lobby` teleports & equips hotbar normally.
        auth.locked.store(false, Ordering::SeqCst);
        assert_eq!(
            manager.commands().dispatch_with_services(
                sender,
                "/lobby",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms),
                bungee,
                Arc::clone(manager.services()),
            ),
            CommandDispatchResult::Executed
        );
        assert!(server.get_player_slot(uuid, crate::SLOT_GAME_SELECTOR).is_some());
        assert!(!server.sent_messages().is_empty());

        manager.disable_all();
    }
}
