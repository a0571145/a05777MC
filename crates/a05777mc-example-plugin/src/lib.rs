//! Example a05777MC plugin usable both statically (`ExamplePlugin::default()`) and
//! dynamically (`cdylib` via `declare_plugin!(ExamplePlugin)`).

use a05777mc_plugin::{
    declare_plugin, parse_bungee_response, BlockBreakEvent, BungeeResponse, Cancellable,
    CommandContext, CommandHandler, CommandSender, CommandSpec, EventPriority, PlayerJoinEvent,
    Plugin, PluginContext, PluginMessageEvent, PluginMetadata, Uuid, BUNGEECORD_CHANNEL,
    PLUGIN_API_VERSION,
};
use a05777mc_types::{ChatColor, ChatComponent, ClickEvent, HoverEvent, ServerLanguage};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BEDROCK_BLOCK_ID: u16 = 7;
const BEDROCK_PROTECTED_MAX_Y: i32 = 4;
const PERM_BUNGEE: &str = "a05777mc.command.bungee";
const PERM_BEDROCK_BYPASS: &str = "a05777mc.bedrock.bypass";
const CONSOLE_QUERY_TTL: Duration = Duration::from_secs(10);
const MAX_PENDING_CONSOLE_QUERIES: usize = 64;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ConsoleBungeeQueryKind {
    GetServer,
    GetServers,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum PendingBungeeTarget {
    Console,
    Player,
}

#[derive(Copy, Clone, Debug)]
struct PendingConsoleQuery {
    id: u64,
    relay_uuid: Uuid,
    kind: ConsoleBungeeQueryKind,
    target: PendingBungeeTarget,
    created_at: Instant,
}

static CONSOLE_QUERY_SEQ: AtomicU64 = AtomicU64::new(1);

fn prune_expired_console_queries(queue: &mut VecDeque<PendingConsoleQuery>, now: Instant) {
    while let Some(front) = queue.front() {
        if now.saturating_duration_since(front.created_at) > CONSOLE_QUERY_TTL {
            queue.pop_front();
        } else {
            break;
        }
    }
}

/// Demonstration plugin implementing events, commands, bedrock protection, scheduler, and BungeeCord API.
#[derive(Default)]
pub struct ExamplePlugin {
    heartbeats: Arc<AtomicU64>,
    pending_console_queries: Arc<Mutex<VecDeque<PendingConsoleQuery>>>,
}

impl ExamplePlugin {
    /// Creates a new [`ExamplePlugin`] instance.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of heartbeat ticks executed by the scheduled timer task.
    pub fn heartbeat_count(&self) -> u64 {
        self.heartbeats.load(Ordering::Relaxed)
    }
}

impl Plugin for ExamplePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-example-plugin".to_string(),
            name: "ExamplePlugin".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Reference plugin demonstrating event listeners, commands, scheduled tasks, and BungeeCord messaging"
                .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let server_join = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::Normal, move |ev| {
            let lang = server_join.language();
            let join_text = if lang.is_en() {
                format!("{} joined the server!", ev.username)
            } else {
                format!("{} 加入了服务器！", ev.username)
            };
            ev.join_message = Some(ChatComponent::text(join_text).color(ChatColor::Yellow));
            let welcome = ChatComponent::text(lang.tr("欢迎来到 ", "Welcome to "))
                .color(ChatColor::Green)
                .extra(
                    ChatComponent::text("a05777MC")
                        .color(ChatColor::Gold)
                        .bold(true),
                )
                .extra(
                    ChatComponent::text(if lang.is_en() {
                        format!(", {}!", ev.username)
                    } else {
                        format!("，{}！", ev.username)
                    })
                    .color(ChatColor::Green),
                );
            let _ = server_join.send_message(ev.uuid, welcome);

            let title = ChatComponent::text(lang.tr("欢迎光临！", "Welcome!"))
                .color(ChatColor::Gold)
                .bold(true);
            let subtitle = ChatComponent::text(if lang.is_en() {
                format!("Have fun playing, {}!", ev.username)
            } else {
                format!("祝你游玩愉快，{}", ev.username)
            })
            .color(ChatColor::Aqua);
            let _ = server_join.send_title(ev.uuid, Some(title), Some(subtitle), 10, 60, 10);
        });

        let server_break = Arc::clone(&ctx.server);
        let permissions_break = Arc::clone(&ctx.permissions);
        ctx.register_listener::<BlockBreakEvent, _>(EventPriority::High, move |ev| {
            if ev.is_cancelled() {
                return;
            }
            if ev.pos.y <= BEDROCK_PROTECTED_MAX_Y
                && ev.previous_state.block_id() == BEDROCK_BLOCK_ID
                && !permissions_break.player_has_permission(ev.uuid, PERM_BEDROCK_BYPASS)
            {
                ev.set_cancelled(true);
                let warning = ChatComponent::text(server_break.language().tr(
                    "基岩层受保护，无法破坏！",
                    "Bedrock is protected and cannot be broken!",
                ))
                .color(ChatColor::Red);
                let _ = server_break.send_message(ev.uuid, warning);
            }
        });

        let server_pm = Arc::clone(&ctx.server);
        let perms_pm = Arc::clone(&ctx.permissions);
        let pending_pm = Arc::clone(&self.pending_console_queries);
        ctx.register_listener::<PluginMessageEvent, _>(EventPriority::Normal, move |ev| {
            if ev.is_cancelled() || ev.channel != BUNGEECORD_CHANNEL {
                return;
            }
            if let Some(resp) = parse_bungee_response(&ev.data) {
                tracing::debug!(uuid = %ev.uuid, ?resp, "received BungeeCord plugin message");
                let Some(kind) = (match &resp {
                    BungeeResponse::GetServer(_) => Some(ConsoleBungeeQueryKind::GetServer),
                    BungeeResponse::GetServers(_) => Some(ConsoleBungeeQueryKind::GetServers),
                    _ => None,
                }) else {
                    return;
                };
                let lang = server_pm.language();
                let msg = match &resp {
                    BungeeResponse::GetServer(name) => ChatComponent::text(if lang.is_en() {
                        format!("Current BungeeCord server: {name}")
                    } else {
                        format!("当前 BungeeCord 子服：{name}")
                    })
                    .color(ChatColor::Aqua),
                    BungeeResponse::GetServers(servers) => ChatComponent::text(if lang.is_en() {
                        format!("Proxy server list: {}", servers.join(", "))
                    } else {
                        format!("代理服务器列表：{}", servers.join(", "))
                    })
                    .color(ChatColor::Aqua),
                    _ => return,
                };
                let matched_target = {
                    let mut queue = pending_pm
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    prune_expired_console_queries(&mut queue, Instant::now());
                    queue
                        .iter()
                        .position(|q| q.relay_uuid == ev.uuid && q.kind == kind)
                        .and_then(|pos| queue.remove(pos))
                        .map(|q| q.target)
                };
                match matched_target {
                    Some(PendingBungeeTarget::Console) => server_pm.send_console_message(msg),
                    Some(PendingBungeeTarget::Player)
                        if perms_pm.player_has_permission(ev.uuid, PERM_BUNGEE) =>
                    {
                        let _ = server_pm.send_message(ev.uuid, msg);
                    }
                    _ => {}
                }
            }
        });

        let lang = ctx.server.language();
        // Only claim `/hub` & `/lobby` when no existing command (or alias) owns either name.
        let hub_or_lobby_taken = ctx.commands.list_commands().iter().any(|c| {
            c.name.eq_ignore_ascii_case("lobby")
                || c.name.eq_ignore_ascii_case("hub")
                || c.aliases
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case("lobby") || a.eq_ignore_ascii_case("hub"))
        });
        if !hub_or_lobby_taken {
            ctx.register_command(Arc::new(HubCommand { language: lang }));
        }
        ctx.register_command(Arc::new(BcInfoCommand {
            pending_console_queries: Arc::clone(&self.pending_console_queries),
            language: lang,
        }));
        ctx.register_command(Arc::new(WelcomeCommand { language: lang }));

        let heartbeats = Arc::clone(&self.heartbeats);
        ctx.schedule_timer(20, 20, move |_server| {
            let count = heartbeats.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::debug!(heartbeat = count, "a05777mc-example-plugin heartbeat");
        });

        tracing::info!("a05777mc-example-plugin enabled");
        Ok(())
    }

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        if let Ok(mut queue) = self.pending_console_queries.lock() {
            queue.clear();
        }
        tracing::info!("a05777mc-example-plugin disabled");
        Ok(())
    }
}

declare_plugin!(ExamplePlugin);

struct HubCommand {
    language: ServerLanguage,
}

impl CommandHandler for HubCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "hub".to_string(),
            aliases: vec!["lobby".to_string()],
            description: self
                .language
                .tr(
                    "连接到指定的 BungeeCord 大厅/子服",
                    "Connect to a BungeeCord lobby or backend server",
                )
                .to_string(),
            usage: self
                .language
                .tr("/hub [服务器名]", "/hub [server]")
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let CommandSender::Player { uuid, .. } = &ctx.sender else {
            ctx.reply(
                ChatComponent::text(lang.tr(
                    "只有玩家才能切换 BungeeCord 服务器。",
                    "Only players can switch BungeeCord servers.",
                ))
                .color(ChatColor::Red),
            );
            return Ok(());
        };

        let raw_target = ctx
            .args
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("lobby");

        let target = if raw_target.eq_ignore_ascii_case("lobby") {
            "lobby"
        } else {
            if !ctx.permissions.has_permission(&ctx.sender, PERM_BUNGEE) {
                let err = if lang.is_en() {
                    format!(
                        "You do not have permission to switch to non-lobby servers (requires {PERM_BUNGEE})."
                    )
                } else {
                    format!("你没有权限切换到非大厅子服（需要权限：{PERM_BUNGEE}）。")
                };
                ctx.reply(ChatComponent::text(err).color(ChatColor::Red));
                return Ok(());
            }
            raw_target
        };

        let msg = if lang.is_en() {
            format!("Connecting you to server '{target}'...")
        } else {
            format!("正在将你传送至服务器 '{target}'...")
        };
        ctx.reply(ChatComponent::text(msg).color(ChatColor::Green));
        ctx.bungee.connect_player(*uuid, target)
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let prefix = ctx
            .args
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let candidates: &[&str] = if ctx.permissions.has_permission(&ctx.sender, PERM_BUNGEE) {
            &["lobby", "survival", "creative"]
        } else {
            &["lobby"]
        };
        candidates
            .iter()
            .copied()
            .filter(|name| name.starts_with(&prefix))
            .map(str::to_owned)
            .collect()
    }
}

struct BcInfoCommand {
    pending_console_queries: Arc<Mutex<VecDeque<PendingConsoleQuery>>>,
    language: ServerLanguage,
}

impl CommandHandler for BcInfoCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "bcinfo".to_string(),
            aliases: vec!["bungeeinfo".to_string()],
            description: self
                .language
                .tr(
                    "向 BungeeCord 请求当前子服与服务器列表",
                    "Query BungeeCord for the current server and server list",
                )
                .to_string(),
            usage: "/bcinfo".to_string(),
            permission: Some(PERM_BUNGEE.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let is_console = ctx.sender.is_console();
        let via_uuid = match &ctx.sender {
            CommandSender::Player { uuid, .. } => *uuid,
            CommandSender::Console => match ctx.server.online_players().first() {
                Some(player) => player.uuid,
                None => {
                    ctx.reply(
                        ChatComponent::text(lang.tr(
                            "当前没有在线玩家可用于中继 BungeeCord 请求。",
                            "No online players are available to relay the BungeeCord request.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return Ok(());
                }
            },
        };

        let target = if is_console {
            PendingBungeeTarget::Console
        } else {
            PendingBungeeTarget::Player
        };

        let get_server_query_id = {
            let now = Instant::now();
            let id = CONSOLE_QUERY_SEQ.fetch_add(1, Ordering::Relaxed);
            let mut queue = self
                .pending_console_queries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            prune_expired_console_queries(&mut queue, now);
            while queue.len() >= MAX_PENDING_CONSOLE_QUERIES {
                queue.pop_front();
            }
            queue.push_back(PendingConsoleQuery {
                id,
                relay_uuid: via_uuid,
                kind: ConsoleBungeeQueryKind::GetServer,
                target,
                created_at: now,
            });
            id
        };

        if let Err(err) = ctx.bungee.request_current_server(via_uuid) {
            let mut queue = self
                .pending_console_queries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(pos) = queue.iter().rposition(|q| q.id == get_server_query_id) {
                queue.remove(pos);
            }
            return Err(err);
        }

        let get_servers_query_id = {
            let now = Instant::now();
            let id = CONSOLE_QUERY_SEQ.fetch_add(1, Ordering::Relaxed);
            let mut queue = self
                .pending_console_queries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            prune_expired_console_queries(&mut queue, now);
            while queue.len() >= MAX_PENDING_CONSOLE_QUERIES {
                queue.pop_front();
            }
            queue.push_back(PendingConsoleQuery {
                id,
                relay_uuid: via_uuid,
                kind: ConsoleBungeeQueryKind::GetServers,
                target,
                created_at: now,
            });
            id
        };

        if let Err(err) = ctx.bungee.request_servers(via_uuid) {
            let mut queue = self
                .pending_console_queries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(pos) = queue.iter().rposition(|q| q.id == get_servers_query_id) {
                queue.remove(pos);
            }
            return Err(err);
        }

        ctx.reply(
            ChatComponent::text(lang.tr(
                "已向 BungeeCord 请求当前子服与服务器列表信息。",
                "Requested current server and server list from BungeeCord.",
            ))
            .color(ChatColor::Yellow),
        );
        Ok(())
    }
}

struct WelcomeCommand {
    language: ServerLanguage,
}

impl CommandHandler for WelcomeCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "welcome".to_string(),
            aliases: Vec::new(),
            description: self
                .language
                .tr(
                    "展示带有点击与悬停交互的欢迎横幅",
                    "Display an interactive welcome banner with click and hover events",
                )
                .to_string(),
            usage: self
                .language
                .tr("/welcome [文本]", "/welcome [message]")
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let custom_text = if ctx.args.is_empty() {
            lang.tr(
                "欢迎来到 a05777MC 全版本服务器！",
                "Welcome to the a05777MC Multi-Version Server!",
            )
            .to_string()
        } else {
            ctx.args.join(" ")
        };

        let banner = ChatComponent::text("[a05777MC] ")
            .color(ChatColor::Gold)
            .bold(true)
            .extra(
                ChatComponent::text(custom_text)
                    .color(ChatColor::Green)
                    .bold(false)
                    .click_event(ClickEvent::suggest_command("/hub lobby"))
                    .hover_event(HoverEvent::show_text(
                        ChatComponent::text(lang.tr(
                            "点击自动填入 /hub lobby",
                            "Click to suggest /hub lobby",
                        ))
                        .color(ChatColor::Aqua),
                    )),
            );
        ctx.reply(banner);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{
        write_utf, CommandDispatchResult, PermissionProvider, PlayerSnapshot, PluginManager,
        ServerHandle,
    };
    use a05777mc_types::{BlockPos, BlockState, EntityId, Location};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::path::PathBuf;

    fn sock() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565)
    }

    fn run_plugin_behavior_assertions(manager: &mut PluginManager, server: &Arc<MockServerHandle>) {
        let alice = Uuid::new_v4();

        // 1. PlayerJoinEvent -> welcome chat + title + join message
        let mut join = PlayerJoinEvent {
            uuid: alice,
            username: "Alice".to_string(),
            join_message: None,
        };
        manager.events().fire(&mut join);
        assert!(join.join_message.is_some());
        assert_eq!(server.sent_messages().len(), 1);
        assert!(server.sent_messages()[0]
            .1
            .to_plain_text()
            .contains("欢迎来到 a05777MC，Alice！"));
        assert_eq!(server.sent_titles().len(), 1);
        assert_eq!(
            server.sent_titles()[0]
                .title
                .as_ref()
                .map(ChatComponent::to_plain_text)
                .as_deref(),
            Some("欢迎光临！")
        );

        // 2. BlockBreakEvent at y == 0..=4 bedrock -> cancelled + red warning; y == 64 -> allowed
        for y in 0..=4 {
            let mut break_bedrock = BlockBreakEvent {
                uuid: alice,
                pos: BlockPos::new(10, y, -5),
                previous_state: BlockState::new(7, 0),
                cancelled: false,
            };
            manager.events().fire(&mut break_bedrock);
            assert!(break_bedrock.is_cancelled(), "bedrock at y={y} must be protected");
        }
        let msgs_after_break = server.sent_messages();
        let bedrock_msg = &msgs_after_break.last().unwrap().1;
        assert_eq!(bedrock_msg.color, Some(ChatColor::Red));
        assert!(bedrock_msg.to_plain_text().contains("基岩层受保护，无法破坏！"));

        let mut break_stone = BlockBreakEvent {
            uuid: alice,
            pos: BlockPos::new(10, 64, -5),
            previous_state: BlockState::new(1, 0),
            cancelled: false,
        };
        manager.events().fire(&mut break_stone);
        assert!(!break_stone.is_cancelled());

        // 3. /hub [server] and /bcinfo and /welcome (permission enforcement + authorized path)
        let sender = CommandSender::Player {
            uuid: alice,
            name: "Alice".to_string(),
        };
        let perms = Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>;
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(server) as Arc<dyn ServerHandle>;
        let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server_dyn));

        // Unprivileged `/hub` (default "lobby") succeeds
        let res = manager.commands().dispatch(
            sender.clone(),
            "/hub",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert_eq!(server.plugin_messages().len(), 1);

        // Unprivileged `/lobby survival` (non-lobby target) is blocked without sending Connect
        let res = manager.commands().dispatch(
            sender.clone(),
            "/lobby survival",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert_eq!(
            server.plugin_messages().len(),
            1,
            "unprivileged /hub <non-lobby> must not emit Connect"
        );
        assert_eq!(
            server.sent_messages().last().unwrap().1.color,
            Some(ChatColor::Red)
        );

        // Unprivileged `/bcinfo` is denied by CommandRegistry permission check
        let res = manager.commands().dispatch(
            sender.clone(),
            "/bcinfo",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(
            res,
            CommandDispatchResult::NoPermission(PERM_BUNGEE.to_string())
        );
        assert_eq!(server.plugin_messages().len(), 1);

        // Grant `a05777mc.command.bungee` -> `/lobby survival` and `/bcinfo` now succeed
        manager.permissions().grant_permission(alice, PERM_BUNGEE);

        let res = manager.commands().dispatch(
            sender.clone(),
            "/lobby survival",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(res, CommandDispatchResult::Executed);

        let res = manager.commands().dispatch(
            sender.clone(),
            "/bcinfo",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(res, CommandDispatchResult::Executed);

        let pm = server.plugin_messages();
        assert_eq!(pm.len(), 4);

        let mut expected_connect_lobby = Vec::new();
        write_utf(&mut expected_connect_lobby, "Connect").unwrap();
        write_utf(&mut expected_connect_lobby, "lobby").unwrap();
        assert_eq!(pm[0].channel, BUNGEECORD_CHANNEL);
        assert_eq!(pm[0].data, expected_connect_lobby);

        let mut expected_connect_survival = Vec::new();
        write_utf(&mut expected_connect_survival, "Connect").unwrap();
        write_utf(&mut expected_connect_survival, "survival").unwrap();
        assert_eq!(pm[1].data, expected_connect_survival);

        let mut expected_get_server = Vec::new();
        write_utf(&mut expected_get_server, "GetServer").unwrap();
        assert_eq!(pm[2].data, expected_get_server);

        let mut expected_get_servers = Vec::new();
        write_utf(&mut expected_get_servers, "GetServers").unwrap();
        assert_eq!(pm[3].data, expected_get_servers);

        let res = manager.commands().dispatch(
            sender.clone(),
            "/welcome Hello Bungee World",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        let msgs = server.sent_messages();
        let last_msg = &msgs.last().unwrap().1;
        assert_eq!(last_msg.to_plain_text(), "[a05777MC] Hello Bungee World");
        assert_eq!(last_msg.color, Some(ChatColor::Gold));
        assert_eq!(last_msg.bold, Some(true));

        // 4. PluginMessageEvent BungeeCord response parsing for player-initiated query
        let mut resp_payload = Vec::new();
        write_utf(&mut resp_payload, "GetServers").unwrap();
        write_utf(&mut resp_payload, "lobby, survival, creative").unwrap();
        let mut pm_ev = PluginMessageEvent {
            uuid: alice,
            channel: BUNGEECORD_CHANNEL.to_string(),
            data: resp_payload,
            cancelled: false,
        };
        manager.events().fire(&mut pm_ev);
        assert!(server
            .sent_messages()
            .last()
            .unwrap()
            .1
            .to_plain_text()
            .contains("lobby, survival, creative"));

        // 5. Scheduled heartbeat timer runs cleanly at tracing::debug! without console INFO spam
        manager.scheduler().tick(20, server.as_ref());
        manager.scheduler().tick(40, server.as_ref());
        assert!(
            server.console_messages().is_empty(),
            "1 Hz heartbeat must not spam server console messages"
        );
    }

    #[test]
    fn static_plugin_execution() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;

        let mut manager = PluginManager::new();
        let meta = manager
            .register_static(Box::new(ExamplePlugin::default()))
            .unwrap();
        assert_eq!(meta.id, "a05777mc-example-plugin");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        manager.enable_all(dir.path(), server_dyn).unwrap();
        run_plugin_behavior_assertions(&mut manager, &server);

        manager.disable_all();
        assert_eq!(manager.events().total_listeners(), 0);
        assert!(manager.commands().list_commands().is_empty());
        assert_eq!(manager.scheduler().pending_count(), 0);
    }

    fn find_cdylib_path() -> PathBuf {
        let lib_name = format!(
            "{}a05777mc_example_plugin.{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_EXTENSION
        );

        let locate = || -> Option<PathBuf> {
            let exe = std::env::current_exe().ok()?;
            for ancestor in exe.ancestors() {
                let candidate = ancestor.join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let workspace_root = manifest_dir.parent()?.parent()?;
            for profile in ["debug", "release"] {
                let candidate = workspace_root.join("target").join(profile).join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        };

        if let Some(found) = locate() {
            return found;
        }

        let status = std::process::Command::new("cargo")
            .args(["build", "--lib", "-p", "a05777mc-example-plugin"])
            .status()
            .expect("failed to invoke cargo build for cdylib");
        assert!(status.success(), "cargo build --lib failed");

        locate().unwrap_or_else(|| panic!("could not locate compiled cdylib {lib_name}"))
    }

    #[test]
    fn dynamic_cdylib_loading_and_execution() {
        let cdylib_path = find_cdylib_path();
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;

        let mut manager = PluginManager::new();
        let meta = manager.load_dynamic_file(&cdylib_path).unwrap();
        assert_eq!(meta.id, "a05777mc-example-plugin");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        manager.enable_all(dir.path(), server_dyn).unwrap();
        run_plugin_behavior_assertions(&mut manager, &server);

        manager.disable_all();
        assert_eq!(manager.events().total_listeners(), 0);
        assert!(manager.commands().list_commands().is_empty());
        assert_eq!(manager.scheduler().pending_count(), 0);
    }

    #[test]
    fn load_directory_discovers_and_runs_cdylib() {
        let cdylib_path = find_cdylib_path();
        let plugins_dir = tempfile::tempdir().unwrap();
        let copied = plugins_dir
            .path()
            .join(cdylib_path.file_name().expect("cdylib filename"));
        std::fs::copy(&cdylib_path, &copied).unwrap();

        let data_dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;

        let mut manager = PluginManager::new();
        let results = manager.load_directory(plugins_dir.path());
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].as_ref().unwrap().id, "a05777mc-example-plugin");
        assert_eq!(manager.loaded_metadata().len(), 1);

        manager.enable_all(data_dir.path(), server_dyn).unwrap();
        run_plugin_behavior_assertions(&mut manager, &server);
        manager.disable_all();
    }

    #[test]
    fn bedrock_protection_covers_layers_0_to_4_and_respects_bypass_permission() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let normal = Uuid::new_v4();
        let builder = Uuid::new_v4();
        let mut manager = PluginManager::new();
        manager
            .permissions()
            .grant_permission(builder, PERM_BEDROCK_BYPASS);
        manager.register_static(Box::new(ExamplePlugin::new())).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Non-bedrock blocks at y = 0..=4 remain breakable
        for y in 0..=4 {
            let mut break_wool = BlockBreakEvent {
                uuid: normal,
                pos: BlockPos::new(0, y, 0),
                previous_state: BlockState::new(35, 0),
                cancelled: false,
            };
            manager.events().fire(&mut break_wool);
            assert!(!break_wool.is_cancelled());
        }

        // Bedrock at y = -1..=4 is protected for normal players
        for y in -1..=4 {
            let mut break_bedrock = BlockBreakEvent {
                uuid: normal,
                pos: BlockPos::new(0, y, 0),
                previous_state: BlockState::new(7, 0),
                cancelled: false,
            };
            manager.events().fire(&mut break_bedrock);
            assert!(
                break_bedrock.is_cancelled(),
                "normal player must not break bedrock at y={y}"
            );
        }

        // Bedrock above layer 4 (y = 5) is outside bottom bedrock floor
        let mut break_bedrock_y5 = BlockBreakEvent {
            uuid: normal,
            pos: BlockPos::new(0, 5, 0),
            previous_state: BlockState::new(7, 0),
            cancelled: false,
        };
        manager.events().fire(&mut break_bedrock_y5);
        assert!(!break_bedrock_y5.is_cancelled());

        // Player with `a05777mc.bedrock.bypass` can break bedrock at y = 0..=4
        for y in 0..=4 {
            let mut bypass_break = BlockBreakEvent {
                uuid: builder,
                pos: BlockPos::new(0, y, 0),
                previous_state: BlockState::new(7, 0),
                cancelled: false,
            };
            manager.events().fire(&mut bypass_break);
            assert!(
                !bypass_break.is_cancelled(),
                "player with {PERM_BEDROCK_BYPASS} must be allowed to break bedrock at y={y}"
            );
        }

        manager.disable_all();
    }

    #[test]
    fn console_bcinfo_routes_responses_to_console_without_leaking_to_relay_player() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let relay_player = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            relay_player,
            "RandomGuest",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        manager.register_static(Box::new(ExamplePlugin::new())).unwrap();
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        manager.enable_all(dir.path(), Arc::clone(&server_dyn)).unwrap();

        let perms = Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>;
        let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server_dyn));

        // Console invokes `/bcinfo` -> relayed through RandomGuest's connection
        let res = manager.commands().dispatch(
            CommandSender::Console,
            "/bcinfo",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee,
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert_eq!(server.plugin_messages().len(), 2);
        assert_eq!(server.plugin_messages()[0].uuid, relay_player);
        assert_eq!(server.plugin_messages()[1].uuid, relay_player);

        server.clear_recorded();

        // Proxy responds on RandomGuest's connection with GetServer + GetServers
        let mut get_server_payload = Vec::new();
        write_utf(&mut get_server_payload, "GetServer").unwrap();
        write_utf(&mut get_server_payload, "internal-admin-node").unwrap();
        manager.events().fire(&mut PluginMessageEvent {
            uuid: relay_player,
            channel: BUNGEECORD_CHANNEL.to_string(),
            data: get_server_payload,
            cancelled: false,
        });

        let mut get_servers_payload = Vec::new();
        write_utf(&mut get_servers_payload, "GetServers").unwrap();
        write_utf(&mut get_servers_payload, "lobby, internal-admin-node, secret-staging").unwrap();
        manager.events().fire(&mut PluginMessageEvent {
            uuid: relay_player,
            channel: BUNGEECORD_CHANNEL.to_string(),
            data: get_servers_payload,
            cancelled: false,
        });

        // RandomGuest MUST receive 0 chat messages (no topology leak!)
        assert!(
            server.sent_messages().is_empty(),
            "Console /bcinfo responses must NEVER leak to the relay player's chat: {:?}",
            server.sent_messages()
        );
        // Console MUST receive both responses
        let console_msgs = server.console_messages();
        assert_eq!(console_msgs.len(), 2);
        assert!(console_msgs[0]
            .to_plain_text()
            .contains("internal-admin-node"));
        assert!(console_msgs[1]
            .to_plain_text()
            .contains("secret-staging"));

        manager.disable_all();
    }

    #[test]
    fn hub_command_permissions_and_case_insensitive_alias_conflict_guard() {
        struct ExistingAliasCmd {
            name: &'static str,
            aliases: Vec<&'static str>,
        }
        impl CommandHandler for ExistingAliasCmd {
            fn spec(&self) -> CommandSpec {
                CommandSpec {
                    name: self.name.to_string(),
                    aliases: self.aliases.iter().map(|s| (*s).to_string()).collect(),
                    description: "existing".to_string(),
                    usage: "/existing".to_string(),
                    permission: None,
                }
            }
            fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
                ctx.reply(ChatComponent::text("owned-by-other-plugin"));
                Ok(())
            }
        }

        // 1. Existing plugin owning `"HUB"` as an alias prevents ExamplePlugin from claiming `/hub`
        for (existing_name, existing_aliases) in [
            ("spawn", vec!["HUB"]),
            ("spawn", vec!["LoBbY"]),
            ("Hub", vec![]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let server = Arc::new(MockServerHandle::new());
            let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
            let mut manager = PluginManager::new();
            manager.commands().register(
                "other-lobby",
                Arc::new(ExistingAliasCmd {
                    name: existing_name,
                    aliases: existing_aliases,
                }),
            );
            manager.register_static(Box::new(ExamplePlugin::new())).unwrap();
            manager.enable_all(dir.path(), Arc::clone(&server_dyn)).unwrap();

            let alice = Uuid::new_v4();
            let sender = CommandSender::Player {
                uuid: alice,
                name: "Alice".to_string(),
            };
            let perms = Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>;
            let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server_dyn));
            let res = manager.commands().dispatch(
                sender,
                "/hub",
                Arc::clone(&server_dyn),
                perms,
                bungee,
            );
            if existing_name.eq_ignore_ascii_case("hub")
                || manager
                    .commands()
                    .list_commands()
                    .iter()
                    .any(|c| c.aliases.iter().any(|a| a == "hub"))
            {
                assert_eq!(res, CommandDispatchResult::Executed);
                assert_eq!(
                    server.sent_messages().last().unwrap().1.to_plain_text(),
                    "owned-by-other-plugin"
                );
            }
            assert!(
                server.plugin_messages().is_empty(),
                "ExamplePlugin must not overwrite existing hub/lobby command or alias"
            );
            manager.disable_all();
        }

        // 2. Unprivileged `/hub LOBBY` connects to canonical "lobby", while `/hub admin` is rejected
        //    and tab-complete hides non-lobby backends until granted `a05777mc.command.bungee`.
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let mut manager = PluginManager::new();
        manager.register_static(Box::new(ExamplePlugin::new())).unwrap();
        manager.enable_all(dir.path(), Arc::clone(&server_dyn)).unwrap();

        let guest = Uuid::new_v4();
        let sender = CommandSender::Player {
            uuid: guest,
            name: "Guest".to_string(),
        };
        let perms = Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>;
        let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server_dyn));

        let unpriv_tabs = manager.commands().tab_complete(
            sender.clone(),
            "/hub ",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(unpriv_tabs, vec!["lobby".to_string()]);

        manager.commands().dispatch(
            sender.clone(),
            "/hub LOBBY",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(server.plugin_messages().len(), 1);
        let mut expected_lobby = Vec::new();
        write_utf(&mut expected_lobby, "Connect").unwrap();
        write_utf(&mut expected_lobby, "lobby").unwrap();
        assert_eq!(server.plugin_messages()[0].data, expected_lobby);

        manager.commands().dispatch(
            sender.clone(),
            "/hub secret-admin",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
        );
        assert_eq!(server.plugin_messages().len(), 1);

        manager.permissions().grant_permission(guest, PERM_BUNGEE);
        let priv_tabs = manager.commands().tab_complete(
            sender,
            "/hub ",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee,
        );
        assert_eq!(
            priv_tabs,
            vec![
                "lobby".to_string(),
                "survival".to_string(),
                "creative".to_string()
            ]
        );

        manager.disable_all();
    }

    #[test]
    fn heartbeat_increments_counter_without_console_spam() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let plugin = ExamplePlugin::new();
        let events = Arc::new(a05777mc_plugin::EventBus::new());
        let commands = Arc::new(a05777mc_plugin::CommandRegistry::new());
        let scheduler = Arc::new(a05777mc_plugin::TaskScheduler::new());
        let permissions: Arc<dyn PermissionProvider> =
            Arc::new(a05777mc_plugin::DefaultPermissionManager::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let ctx = PluginContext {
            plugin_id: "a05777mc-example-plugin".to_string(),
            data_dir: dir.path().to_path_buf(),
            server: Arc::clone(&server_dyn),
            events,
            commands,
            scheduler: Arc::clone(&scheduler),
            permissions,
            bungee: a05777mc_plugin::BungeeApi::new(server_dyn),
            services: Arc::new(a05777mc_plugin::ServiceRegistry::new()),
        };

        plugin.on_enable(&ctx).unwrap();
        assert_eq!(plugin.heartbeat_count(), 0);
        scheduler.tick(20, server.as_ref());
        scheduler.tick(40, server.as_ref());
        assert_eq!(plugin.heartbeat_count(), 2);
        assert!(server.console_messages().is_empty());
        plugin.on_disable(&ctx).unwrap();
    }
}
