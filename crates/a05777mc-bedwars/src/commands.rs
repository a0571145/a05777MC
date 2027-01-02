//! Full `/bw` command suite (`/bw join`, `/bw leave`, `/bw rejoin`, `/bw spectate`, `/bw tp`,
//! `/bw stats`, `/bw quickbuy`, `/bw shop`, `/bw upgrades`, `/bw shout`, `/bw list`,
//! `/bw forcestart`, `/bw forcestop`, `/bw admin`).

use crate::arena::ArenaNpcRole;
use crate::manager::BedwarsManager;
use a05777mc_bedwars_api::{ArenaState, BedwarsApi, BedwarsMode};
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use a05777mc_types::{ChatColor, ChatComponent, ServerLanguage};
use std::sync::Arc;

const ARENAS_PER_PAGE: usize = 12;

/// Main `/bw` (alias `/bedwars`) command handler.
pub struct BedwarsCommand {
    manager: Arc<BedwarsManager>,
}

impl BedwarsCommand {
    /// Creates a new [`BedwarsCommand`] bound to `manager`.
    pub fn new(manager: Arc<BedwarsManager>) -> Self {
        Self { manager }
    }
}

fn state_label(state: ArenaState, lang: ServerLanguage) -> &'static str {
    match (state, lang) {
        (ArenaState::Disabled, ServerLanguage::Zh) => "§8已禁用",
        (ArenaState::Waiting, ServerLanguage::Zh) => "§a等待中",
        (ArenaState::Starting, ServerLanguage::Zh) => "§e倒计时",
        (ArenaState::Playing, ServerLanguage::Zh) => "§c游戏中",
        (ArenaState::Ending, ServerLanguage::Zh) => "§6结算中",
        (ArenaState::Restarting, ServerLanguage::Zh) => "§d重置中",
        (ArenaState::Disabled, ServerLanguage::En) => "§8Disabled",
        (ArenaState::Waiting, ServerLanguage::En) => "§aWaiting",
        (ArenaState::Starting, ServerLanguage::En) => "§eStarting",
        (ArenaState::Playing, ServerLanguage::En) => "§cIn-Game",
        (ArenaState::Ending, ServerLanguage::En) => "§6Ending",
        (ArenaState::Restarting, ServerLanguage::En) => "§dResetting",
    }
}

impl CommandHandler for BedwarsCommand {
    fn spec(&self) -> CommandSpec {
        let lang = self.manager.language();
        CommandSpec {
            name: "bw".to_string(),
            aliases: vec!["bedwars".to_string()],
            description: lang
                .tr(
                    "起床战争匹配、战绩、商店、全图喊话与管理指令",
                    "BedWars matchmaking, stats, shop, shout, and admin commands",
                )
                .to_string(),
            usage: "/bw <join|leave|rejoin|spectate|tp|stats|quickbuy|shop|upgrades|shout|list|forcestart|forcestop|admin>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let sub = ctx
            .args
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "help".to_string());

        match sub.as_str() {
            "join" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "只有玩家才能加入起床战争房间。",
                            "Only players can join a BedWars arena.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                if let Some(target) = ctx.args.get(1) {
                    if let Some(exact) = self.manager.get_arena(target).or_else(|| {
                        self.manager
                            .arenas()
                            .into_iter()
                            .find(|a| a.id.eq_ignore_ascii_case(target))
                    }) {
                        self.manager.join_arena(uuid, &exact.id)?;
                        let disp = exact.localized_display_name(lang);
                        ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!("§aJoined arena §e{disp} §7({})!", exact.id)
                        } else {
                            format!("§a已加入地图 §e{disp} §7（{}）！", exact.id)
                        }));
                    } else {
                        let mode = BedwarsMode::from_str_name(target);
                        let has_mode = !matches!(mode, BedwarsMode::Custom(_))
                            || self.manager.arenas().iter().any(|a| a.mode == mode);
                        if has_mode {
                            let joined = self.manager.join_mode(uuid, mode.clone())?;
                            let mode_label = mode.localized_display_name(lang);
                            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                                format!("§aJoined §e{mode_label} §aarena §7({joined})!")
                            } else {
                                format!("§a已为你匹配加入 §e{mode_label} §a房间 §7（{joined}）！")
                            }));
                        } else {
                            let joined = self.manager.join_by_prefix(uuid, target)?;
                            ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                                format!("§aMatched prefix §e{target} §a-> arena §7({joined})!")
                            } else {
                                format!("§a已为你按前缀 §e{target} §a匹配进入房间 §7（{joined}）！")
                            }));
                        }
                    }
                } else {
                    let joined = self.manager.quick_join(uuid)?;
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§aQuick-joined arena §e{joined}§a!")
                    } else {
                        format!("§a已快速加入房间 §e{joined}§a！")
                    }));
                }
            }
            "leave" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "控制台无法退出竞技场房间。",
                            "Console cannot leave a BedWars arena.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                self.manager.leave_arena(uuid)?;
                ctx.reply(
                    ChatComponent::text(lang.tr(
                        "已离开当前房间，返回起床战争大厅。",
                        "Left the arena and returned to the BedWars Lobby.",
                    ))
                    .color(ChatColor::Yellow),
                );
            }
            "rejoin" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "只有玩家才能重连起床战争对局。",
                            "Only players can rejoin a BedWars match.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                let arena = self.manager.rejoin_arena(uuid)?;
                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§aRejoined ongoing match §e{arena}§a!")
                } else {
                    format!("§a已成功重连至进行中的对局 §e{arena}§a！")
                }));
            }
            "spectate" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "只有玩家才能观战起床战争对局。",
                            "Only players can spectate a BedWars match.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                let Some(target) = ctx.args.get(1) else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "用法：/bw spectate <地图ID|玩家名>",
                            "Usage: /bw spectate <arena_id|player>",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                if let Some(exact) = self.manager.get_arena(target).or_else(|| {
                    self.manager
                        .arenas()
                        .into_iter()
                        .find(|a| a.id.eq_ignore_ascii_case(target))
                }) {
                    self.manager.spectate_arena(uuid, &exact.id)?;
                    let disp = exact.localized_display_name(lang);
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!("§aNow spectating §e{disp} §7({})§a!", exact.id)
                    } else {
                        format!("§a已进入地图 §e{disp} §7（{}） §a观战模式！", exact.id)
                    }));
                } else if let Some(target_player) = ctx.server.get_player_by_name(target) {
                    let arena_id = self.manager.spectate_player(uuid, target_player.uuid)?;
                    let disp = self
                        .manager
                        .get_arena(&arena_id)
                        .map(|a| a.localized_display_name(lang).to_string())
                        .unwrap_or_else(|| arena_id.clone());
                    ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                        format!(
                            "§aNow spectating §e{} §ain §e{disp} §7({arena_id})§a!",
                            target_player.username
                        )
                    } else {
                        format!(
                            "§a已进入地图 §e{disp} §7（{arena_id}） §a观战玩家 §e{}§a！",
                            target_player.username
                        )
                    }));
                } else {
                    self.manager.spectate_arena(uuid, target)?;
                }
            }
            "tp" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "只有玩家才能使用观战传送。",
                            "Only players can use spectator teleport.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                if !self.manager.is_player_spectator(uuid) {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "只有观战者才能使用 /bw tp。",
                            "Only spectators can use /bw tp.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                }
                if let Some(target_name) = ctx.args.get(1) {
                    self.manager.spectator_teleport_to_name(uuid, target_name)?;
                } else {
                    self.manager.open_spectator_teleporter(uuid)?;
                }
            }
            "stats" => {
                let stats_opt = if let Some(target_name) = ctx.args.get(1) {
                    ctx.server
                        .get_player_by_name(target_name)
                        .and_then(|snap| self.manager.get_stats(snap.uuid))
                        .or_else(|| self.manager.stats_by_name(target_name))
                } else if let Some(uuid) = ctx.sender.uuid() {
                    self.manager.get_stats(uuid)
                } else {
                    None
                };

                let Some(st) = stats_opt else {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "未找到该玩家的起床战争战绩数据。",
                            "No BedWars stats found for that player.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                };
                let prestige = st.localized_prestige(lang);
                let line = if lang.is_en() {
                    format!(
                        "[{}☆ {prestige}] {} | Wins: {} | Kills: {} | Final Kills: {} | Beds: {} | FKDR: {:.2} | Coins: {}",
                        st.level,
                        st.username,
                        st.wins,
                        st.kills,
                        st.final_kills,
                        st.beds_broken,
                        st.fkdr(),
                        st.coins
                    )
                } else {
                    format!(
                        "[{}☆ {prestige}] {} | 胜场：{} | 击杀：{} | 最终击杀：{} | 拆床：{} | FKDR：{:.2} | 硬币：{}",
                        st.level,
                        st.username,
                        st.wins,
                        st.kills,
                        st.final_kills,
                        st.beds_broken,
                        st.fkdr(),
                        st.coins
                    )
                };
                ctx.reply(ChatComponent::text(line).color(ChatColor::Gold));
            }
            "quickbuy" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    return Ok(());
                };
                self.manager.open_quick_buy_editor(uuid)?;
            }
            "shop" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    return Ok(());
                };
                let is_admin = ctx
                    .permissions
                    .has_permission(&ctx.sender, "a05777mc.bedwars.admin");
                if !is_admin && !self.manager.is_near_npc(uuid, ArenaNpcRole::ItemShop, 8.0) {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "请靠近任意道具商人（8 格以内）再使用 /bw shop！",
                            "Move within 8 blocks of an Item Shop NPC to use /bw shop!",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                }
                self.manager.open_item_shop(uuid)?;
            }
            "upgrades" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    return Ok(());
                };
                let is_admin = ctx
                    .permissions
                    .has_permission(&ctx.sender, "a05777mc.bedwars.admin");
                if !is_admin && !self.manager.is_near_npc(uuid, ArenaNpcRole::TeamUpgrades, 8.0) {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "请靠近任意团队升级商人（8 格以内）再使用 /bw upgrades！",
                            "Move within 8 blocks of a Team Upgrades NPC to use /bw upgrades!",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                }
                self.manager.open_upgrades_shop(uuid)?;
            }
            "shout" => {
                let Some(uuid) = ctx.sender.uuid() else {
                    return Ok(());
                };
                if ctx.args.len() < 2 {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "用法：/bw shout <喊话内容>",
                            "Usage: /bw shout <message>",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                }
                let text = ctx.args[1..].join(" ");
                self.manager.shout(uuid, &text)?;
            }
            "list" => {
                let all_arenas = self.manager.arenas();
                if all_arenas.is_empty() {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "当前未加载任何起床战争地图。",
                            "No BedWars arenas are currently loaded.",
                        ))
                        .color(ChatColor::Yellow),
                    );
                    return Ok(());
                }

                // Support `/bw list [page]` or `/bw list <mode> [page]`
                let (mode_filter, page_arg) = if let Some(arg1) = ctx.args.get(1) {
                    if let Ok(p) = arg1.parse::<usize>() {
                        (None, Some(p))
                    } else {
                        let filter = BedwarsMode::from_str_name(arg1);
                        let p = ctx.args.get(2).and_then(|s| s.parse::<usize>().ok());
                        (Some(filter), p)
                    }
                } else {
                    (None, None)
                };

                let filtered: Vec<_> = all_arenas
                    .into_iter()
                    .filter(|a| mode_filter.as_ref().is_none_or(|m| &a.mode == m))
                    .collect();

                if filtered.is_empty() {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "未找到符合筛选条件的起床战争地图。",
                            "No BedWars arenas match that filter.",
                        ))
                        .color(ChatColor::Yellow),
                    );
                    return Ok(());
                }

                let total_arenas = filtered.len();
                let total_online: usize = filtered.iter().map(|a| a.player_count).sum();
                let total_pages = total_arenas.div_ceil(ARENAS_PER_PAGE);
                let page = page_arg.unwrap_or(1).clamp(1, total_pages);
                let start = (page - 1) * ARENAS_PER_PAGE;
                let slice = &filtered[start..(start + ARENAS_PER_PAGE).min(total_arenas)];

                ctx.reply(ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!(
                        "§e§lBedWars Arenas §7({total_arenas} total, {total_online} playing) §8- §fPage {page}/{total_pages}"
                    )
                } else {
                    format!(
                        "§e§l起床战争地图列表 §7（共 {total_arenas} 张，在线 {total_online} 人） §8- §f第 {page}/{total_pages} 页"
                    )
                }));
                for a in slice {
                    ctx.reply(ChatComponent::from_legacy_str(&format!(
                        "§b• {} §7({}) [{}] - {} §7[{}/{}]",
                        a.id,
                        a.localized_display_name(lang),
                        a.mode.localized_display_name(lang),
                        state_label(a.state, lang),
                        a.player_count,
                        a.max_players
                    )));
                }
                if total_pages > 1 {
                    ctx.reply(ChatComponent::from_legacy_str(lang.tr(
                        "§7提示：使用 §e/bw list [页码|模式] §7翻页，或 §e/bw join <地图ID|模式> §7直接加入。",
                        "§7Tip: Use §e/bw list [page|mode] §7to browse, or §e/bw join <arena|mode> §7to play.",
                    )));
                }
            }
            "forcestart" => {
                if !check_admin(&ctx.sender, ctx) {
                    return Ok(());
                }
                let arena_id = ctx
                    .args
                    .get(1)
                    .cloned()
                    .or_else(|| ctx.sender.uuid().and_then(|u| self.manager.player_arena(u)))
                    .ok_or_else(|| {
                        anyhow::anyhow!(lang.tr(
                            "请指定地图 ID：/bw forcestart <地图ID>",
                            "Specify an arena ID: /bw forcestart <arena_id>",
                        ))
                    })?;
                self.manager.force_start(&arena_id)?;
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!("Force-started arena '{arena_id}'.")
                    } else {
                        format!("已强制开始房间 '{arena_id}'。")
                    })
                    .color(ChatColor::Green),
                );
            }
            "forcestop" => {
                if !check_admin(&ctx.sender, ctx) {
                    return Ok(());
                }
                let arena_id = ctx
                    .args
                    .get(1)
                    .cloned()
                    .or_else(|| ctx.sender.uuid().and_then(|u| self.manager.player_arena(u)))
                    .ok_or_else(|| {
                        anyhow::anyhow!(lang.tr(
                            "请指定地图 ID：/bw forcestop <地图ID>",
                            "Specify an arena ID: /bw forcestop <arena_id>",
                        ))
                    })?;
                self.manager.force_stop(&arena_id)?;
                ctx.reply(
                    ChatComponent::text(if lang.is_en() {
                        format!("Force-stopped and reset arena '{arena_id}'.")
                    } else {
                        format!("已强制结束并重置房间 '{arena_id}'。")
                    })
                    .color(ChatColor::Yellow),
                );
            }
            "admin" => {
                if !check_admin(&ctx.sender, ctx) {
                    return Ok(());
                }
                let action = ctx
                    .args
                    .get(1)
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                match action.as_str() {
                    "reload" => {
                        let count = self.manager.load_from_disk()?;
                        ctx.reply(
                            ChatComponent::text(if lang.is_en() {
                                format!("Reloaded {count} BedWars arena configurations.")
                            } else {
                                format!("已重新加载 {count} 个起床战争房间配置。")
                            })
                            .color(ChatColor::Green),
                        );
                    }
                    "enable" | "disable" => {
                        let Some(id) = ctx.args.get(2) else {
                            ctx.reply(
                                ChatComponent::text(if lang.is_en() {
                                    format!("Usage: /bw admin {action} <arena_id>")
                                } else {
                                    format!("用法：/bw admin {action} <地图ID>")
                                })
                                .color(ChatColor::Red),
                            );
                            return Ok(());
                        };
                        let enable = action == "enable";
                        self.manager.set_arena_enabled(id, enable)?;
                        ctx.reply(
                            ChatComponent::text(if lang.is_en() {
                                let state_txt = if enable { "Enabled" } else { "Disabled" };
                                format!("{state_txt} arena '{id}'.")
                            } else {
                                let state_txt = if enable { "启用" } else { "禁用" };
                                format!("已{state_txt}地图 '{id}'。")
                            })
                            .color(ChatColor::Green),
                        );
                    }
                    "setlobby" => {
                        if let Some(world) = ctx.args.get(2) {
                            if !ctx.server.world_names().iter().any(|w| w == world) {
                                ctx.reply(
                                    ChatComponent::text(if lang.is_en() {
                                        format!("World '{world}' is not loaded; cannot set as BedWars lobby!")
                                    } else {
                                        format!("世界 '{world}' 未加载或不存在，无法设为起床战争大厅！")
                                    })
                                    .color(ChatColor::Red),
                                );
                                return Ok(());
                            }
                            Arc::make_mut(&mut *self.manager.global.write()).lobby_world =
                                world.clone();
                        } else if let Some(uuid) = ctx.sender.uuid() {
                            if let Some(w) = ctx.server.player_world(uuid) {
                                if !ctx.server.world_names().iter().any(|wn| wn == &w) {
                                    ctx.reply(
                                        ChatComponent::text(if lang.is_en() {
                                            format!("World '{w}' is not loaded; cannot set as BedWars lobby!")
                                        } else {
                                            format!("世界 '{w}' 未加载或不存在，无法设为起床战争大厅！")
                                        })
                                        .color(ChatColor::Red),
                                    );
                                    return Ok(());
                                }
                                Arc::make_mut(&mut *self.manager.global.write()).lobby_world = w;
                            }
                        }
                        let current = self.manager.global.read().lobby_world.clone();
                        ctx.reply(
                            ChatComponent::text(if lang.is_en() {
                                format!("BedWars lobby world set to '{current}'.")
                            } else {
                                format!("起床战争大厅世界已设置为 '{current}'。")
                            })
                            .color(ChatColor::Green),
                        );
                    }
                    _ => {
                        ctx.reply(
                            ChatComponent::text(lang.tr(
                                "用法：/bw admin <reload|enable <地图ID>|disable <地图ID>|setlobby [世界名]>",
                                "Usage: /bw admin <reload|enable <arena>|disable <arena>|setlobby [world]>",
                            ))
                            .color(ChatColor::Yellow),
                        );
                    }
                }
            }
            _ => {
                ctx.reply(
                    ChatComponent::text(lang.tr(
                        "起床战争指令：/bw join [模式|地图ID], /bw leave, /bw rejoin, /bw spectate <地图ID|玩家名>, /bw tp [玩家名], /bw stats, /bw quickbuy, /bw shop, /bw upgrades, /bw shout <消息>, /bw list [页码|模式]",
                        "BedWars commands: /bw join [mode|arena], /bw leave, /bw rejoin, /bw spectate <arena|player>, /bw tp [player], /bw stats, /bw quickbuy, /bw shop, /bw upgrades, /bw shout <msg>, /bw list [page|mode]",
                    ))
                    .color(ChatColor::Gold),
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
            return [
                "join",
                "leave",
                "rejoin",
                "spectate",
                "tp",
                "stats",
                "quickbuy",
                "shop",
                "upgrades",
                "shout",
                "list",
                "forcestart",
                "forcestop",
                "admin",
            ]
            .into_iter()
            .filter(|s| s.starts_with(&prefix))
            .map(str::to_owned)
            .collect();
        }
        let sub = ctx.args[0].to_ascii_lowercase();
        let arg = ctx.args.get(1).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        match sub.as_str() {
            "join" | "spectate" | "forcestart" | "forcestop" => {
                let mut opts: Vec<String> = self
                    .manager
                    .arenas()
                    .into_iter()
                    .map(|a| a.id)
                    .collect();
                if sub == "join" {
                    opts.extend(
                        ["solo", "doubles", "trios", "quads", "4v4", "rush"]
                            .map(str::to_owned),
                    );
                } else if sub == "spectate" {
                    opts.extend(self.manager.playing_player_names());
                }
                opts.into_iter()
                    .filter(|o| o.to_ascii_lowercase().starts_with(&arg))
                    .collect()
            }
            "tp" => ctx
                .sender
                .uuid()
                .map(|u| self.manager.alive_players_in_spectator_arena(u))
                .unwrap_or_default()
                .into_iter()
                .filter(|o| o.to_ascii_lowercase().starts_with(&arg))
                .collect(),
            "list" => [
                "solo", "doubles", "trios", "quads", "4v4", "rush", "1", "2",
            ]
                .into_iter()
                .filter(|o| o.starts_with(&arg))
                .map(str::to_owned)
                .collect(),
            "admin" => ["reload", "enable", "disable", "setlobby"]
                .into_iter()
                .filter(|o| o.starts_with(&arg))
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    }
}

fn check_admin(sender: &CommandSender, ctx: &CommandContext) -> bool {
    if ctx.permissions.has_permission(sender, "a05777mc.bedwars.admin") {
        true
    } else {
        ctx.reply(
            ChatComponent::text(ctx.server.language().tr(
                "你没有执行此指令的权限（需要权限：a05777mc.bedwars.admin）。",
                "You don't have permission to run this command (requires: a05777mc.bedwars.admin).",
            ))
            .color(ChatColor::Red),
        );
        false
    }
}
