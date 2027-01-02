//! a05777MC Minecraft (1.8.9 - 26.4.1+) standalone server binary.

use clap::Parser;
use a05777mc_auth::AuthPlugin;
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bwaddons::BwAddonsPlugin;
use a05777mc_duels::DuelsPlugin;
use a05777mc_example_plugin::ExamplePlugin;
use a05777mc_killtitle::KillTitlePlugin;
use a05777mc_lobby::LobbyPlugin;
use a05777mc_moderation::ModerationPlugin;
use a05777mc_owner_announcer::OwnerAnnouncerPlugin;
use a05777mc_plugin::{BungeeApi, CommandSender};
use a05777mc_replay::ReplayPlugin;
use a05777mc_server::{MojangSessionVerifier, ServerBuilder};
use a05777mc_skins::SkinsPlugin;
use a05777mc_skywars::SkywarsPlugin;
use a05777mc_social::SocialPlugin;
use a05777mc_types::{ServerConfig, ServerLanguage, DEFAULT_MOTD_EN, DEFAULT_MOTD_ZH};
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "a05777mc-server",
    version,
    about = "a05777MC Multi-Version Minecraft (1.8.9 - 26.4.1+) Server"
)]
struct Cli {
    /// Server TOML config path (auto-generated with defaults if missing)
    #[arg(long, default_value = "server.toml")]
    config: PathBuf,

    /// Override server language ("zh" or "en")
    #[arg(long)]
    lang: Option<String>,

    /// 覆盖 TCP 监听地址与端口（例如 0.0.0.0:25565）
    #[arg(long)]
    bind: Option<String>,

    /// 启用 BungeeCord / Waterfall IP 转发并将 online_mode 设为 false
    #[arg(long)]
    bungeecord: bool,

    /// 覆盖默认世界生成器类型（flat、void、empty、default）
    #[arg(long)]
    world_gen: Option<String>,

    /// 覆盖默认 Anvil 区块世界存储目录
    #[arg(long)]
    world_dir: Option<PathBuf>,

    /// 覆盖动态插件扫描目录
    #[arg(long)]
    plugins_dir: Option<String>,

    /// 服务器持久化数据目录（存放 ops.json 与 banned-players.json）
    #[arg(long, default_value = "data")]
    data_dir: PathBuf,

    /// 日志输出等级过滤（error、warn、info、debug、trace）
    #[arg(long, default_value = "info")]
    log_level: String,

    /// 启用内置 ExamplePlugin 示例插件（生产环境默认关闭）
    #[arg(long)]
    with_example_plugin: bool,

    /// 不自动注册内置 ExamplePlugin 示例插件
    #[arg(long)]
    no_example_plugin: bool,

    /// 不自动注册内置起床战争 (BedWars) 插件
    #[arg(long)]
    no_bedwars: bool,

    /// 不自动注册内置起床战争特殊玩法扩展 (BedWarsAddons) 插件
    #[arg(long)]
    no_bwaddons: bool,

    /// 不自动注册内置主城大厅 (Lobby) 插件
    #[arg(long)]
    no_lobby: bool,

    /// 起床战争 (BedWars) 全局配置文件路径
    #[arg(long, default_value = "config/bedwars/bedwars.toml")]
    bedwars_config: PathBuf,

    /// 起床战争特殊玩法扩展 (BedWarsAddons) 配置文件路径
    #[arg(long, default_value = "config/bwaddons.toml")]
    bwaddons_config: PathBuf,

    /// 主城大厅 (Lobby) 配置文件路径
    #[arg(long, default_value = "config/lobby.toml")]
    lobby_config: PathBuf,

    /// 不自动注册内置击杀称号 (KillTitle) 插件
    #[arg(long)]
    no_killtitle: bool,

    /// 不自动注册内置服主进服播报 (OwnerAnnouncer) 插件
    #[arg(long)]
    no_owner_announcer: bool,

    /// 击杀称号 JSON 持久化数据路径
    #[arg(long, default_value = "data/kill_titles.json")]
    killtitle_data: PathBuf,

    /// 服主进服播报配置文件路径
    #[arg(long, default_value = "config/owner_announcer.toml")]
    owner_announcer_config: PathBuf,

    /// 不自动注册内置皮肤修复与换肤 (Skins) 插件
    #[arg(long)]
    no_skins: bool,

    /// 皮肤修复与换肤插件配置文件路径
    #[arg(long, default_value = "config/skins.toml")]
    skins_config: PathBuf,

    /// 皮肤缓存与玩家绑定 JSON 持久化数据路径
    #[arg(long, default_value = "data/skins_cache.json")]
    skins_data: PathBuf,

    /// 不自动注册内置登录验证 (Auth) 插件
    #[arg(long)]
    no_auth: bool,

    /// 登录验证插件配置文件路径
    #[arg(long, default_value = "config/auth.toml")]
    auth_config: PathBuf,

    /// 登录验证账号数据 JSON 持久化路径
    #[arg(long, default_value = "data/auth.json")]
    auth_data: PathBuf,

    /// 不自动注册内置决斗 (Duels) 插件
    #[arg(long)]
    no_duels: bool,

    /// 决斗插件配置文件路径
    #[arg(long, default_value = "config/duels.toml")]
    duels_config: PathBuf,

    /// 决斗 ELO 与战绩 JSON 持久化路径
    #[arg(long, default_value = "data/duels.json")]
    duels_data: PathBuf,

    /// 不自动注册内置单人空岛战争 (SkyWars) 插件
    #[arg(long)]
    no_skywars: bool,

    /// 单人空岛战争插件配置文件路径
    #[arg(long, default_value = "config/skywars.toml")]
    skywars_config: PathBuf,

    /// 单人空岛战争战绩与配置 JSON 持久化路径
    #[arg(long, default_value = "data/skywars.json")]
    skywars_data: PathBuf,

    /// 不自动注册内置风纪管理 (Moderation) 插件
    #[arg(long)]
    no_moderation: bool,

    /// 风纪管理插件配置文件路径
    #[arg(long, default_value = "config/moderation.toml")]
    moderation_config: PathBuf,

    /// 风纪管理处罚与举报 JSON 持久化路径
    #[arg(long, default_value = "data/moderation.json")]
    moderation_data: PathBuf,

    /// 不自动注册内置社交组队 (Social) 插件
    #[arg(long)]
    no_social: bool,

    /// 社交组队插件配置文件路径
    #[arg(long, default_value = "config/social.toml")]
    social_config: PathBuf,

    /// 社交好友与数据 JSON 持久化路径
    #[arg(long, default_value = "data/social.json")]
    social_data: PathBuf,

    /// 不自动注册内置对局回放 (Replay) 插件
    #[arg(long)]
    no_replay: bool,

    /// 对局回放插件配置文件路径
    #[arg(long, default_value = "config/replay.toml")]
    replay_config: PathBuf,

    /// 对局回放数据存储目录路径
    #[arg(long, default_value = "data/replays")]
    replay_data: PathBuf,
}

fn bedwars_root_from_config(config_path: &Path) -> PathBuf {
    if config_path.is_dir() {
        return config_path.to_path_buf();
    }
    if config_path.ends_with("config/bedwars/bedwars.toml") {
        let mut p = config_path.to_path_buf();
        p.pop(); // bedwars.toml
        p.pop(); // bedwars
        p.pop(); // config
        if p.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            p
        }
    } else {
        config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

fn main() -> anyhow::Result<()> {
    let mut cli = Cli::parse();

    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&cli.log_level));
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .init();

    let mut config = ServerConfig::load_or_create(&cli.config)?;
    if let Some(raw_lang) = cli.lang.take() {
        config.language = ServerLanguage::parse_str(&raw_lang).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid --lang value '{raw_lang}' (expected 'zh' or 'en')"
            )
        })?;
    }
    if config.language.is_en() {
        if config.network.motd == DEFAULT_MOTD_ZH {
            config.network.motd = DEFAULT_MOTD_EN.to_string();
        }
        apply_en_config_defaults_with(&mut cli, |p| p.is_file());
    }
    if let Some(bind) = cli.bind.take() {
        config.network.bind_address = bind;
    }
    if cli.bungeecord {
        config.bungeecord.enabled = true;
        config.network.online_mode = false;
    }
    if let Some(world_gen) = cli.world_gen.take() {
        config.world.level_type = world_gen;
    }
    if let Some(plugins_dir) = cli.plugins_dir.take() {
        config.plugins.directory = plugins_dir;
    }
    let lang = config.language;
    config.validate().map_err(|e| {
        if lang.is_en() {
            anyhow::anyhow!("Server config validation failed: {e}")
        } else {
            anyhow::anyhow!("服务端配置校验失败：{e}")
        }
    })?;

    let mut rt_builder = tokio::runtime::Builder::new_multi_thread();
    rt_builder.enable_all();
    if config.performance.worker_threads > 0 {
        rt_builder.worker_threads(config.performance.worker_threads);
    }
    let runtime = rt_builder.build()?;
    runtime.block_on(async_main(cli, config))
}

fn apply_en_config_defaults_with(cli: &mut Cli, exists: impl Fn(&Path) -> bool) {
    let pairs: [(&mut PathBuf, &str, &str); 6] = [
        (&mut cli.lobby_config, "config/lobby.toml", "config/lobby.en.toml"),
        (&mut cli.duels_config, "config/duels.toml", "config/duels.en.toml"),
        (&mut cli.skywars_config, "config/skywars.toml", "config/skywars.en.toml"),
        (
            &mut cli.moderation_config,
            "config/moderation.toml",
            "config/moderation.en.toml",
        ),
        (&mut cli.social_config, "config/social.toml", "config/social.en.toml"),
        (&mut cli.replay_config, "config/replay.toml", "config/replay.en.toml"),
    ];
    for (target, default_zh, default_en) in pairs {
        if *target == Path::new(default_zh) && exists(Path::new(default_en)) {
            *target = PathBuf::from(default_en);
        }
    }
}

const DEFAULT_PLUGIN_LOAD_ORDER: &[&str] = &[
    "a05777mc-auth",
    "a05777mc-moderation",
    "a05777mc-skins",
    "a05777mc-replay",
    "a05777mc-example-plugin",
    "a05777mc-lobby",
    "a05777mc-bedwars",
    "a05777mc-bwaddons",
    "a05777mc-duels",
    "a05777mc-skywars",
    "a05777mc-social",
    "a05777mc-killtitle",
    "a05777mc-owner-announcer",
];

fn ensure_default_plugin_load_order(load_order: &mut Vec<String>) {
    if load_order.is_empty() {
        *load_order = DEFAULT_PLUGIN_LOAD_ORDER
            .iter()
            .map(|id| (*id).to_string())
            .collect();
    }
}

fn should_enable_example_plugin(cli: &Cli, config: &ServerConfig) -> bool {
    !cli.no_example_plugin
        && config.plugins.enabled
        && (cli.with_example_plugin || config.plugins.example_plugin)
}

async fn async_main(cli: Cli, mut config: ServerConfig) -> anyhow::Result<()> {
    ensure_default_plugin_load_order(&mut config.plugins.load_order);
    let enable_lobby = !cli.no_lobby && config.plugins.enabled && cli.lobby_config.is_file();
    let enable_example_plugin = should_enable_example_plugin(&cli, &config);
    if enable_lobby && config.world.lobby_world.is_none() {
        let bw_lobby_dir = Path::new(&config.world.maps_dir).join("bw_lobby");
        if bw_lobby_dir.is_dir() || Path::new("maps/bw_lobby").is_dir() {
            config.world.lobby_world = Some("bw_lobby".to_string());
        }
    }

    let lang = config.language;
    let mut builder = ServerBuilder::new(config.clone())
        .with_config_path(cli.config.clone())
        .with_data_dir(cli.data_dir.clone());
    if config.network.online_mode && config.bungeecord.enabled {
        tracing::warn!(
            "{}",
            lang.tr(
                "同时启用了 network.online_mode = true 与 bungeecord.enabled = true；代理转发模式下将由 BungeeCord 负责正版校验，建议把 server.toml 中 network.online_mode 设为 false。",
                "Both network.online_mode = true and bungeecord.enabled = true are set; behind BungeeCord, authentication is handled by the proxy. Set network.online_mode = false in your server config.",
            )
        );
    } else if config.network.online_mode {
        let verifier = MojangSessionVerifier::from_config(&config);
        tracing::info!(
            endpoint = %verifier.has_joined_url(),
            prevent_proxy_connections = verifier.prevent_proxy_connections(),
            "{}",
            lang.tr(
                "已启用 Mojang 正版会话验证器 (online_mode = true)",
                "Mojang online-mode session verifier enabled (online_mode = true)",
            )
        );
        builder = builder.with_auth_provider(Arc::new(verifier));
    }
    if let Some(world_dir) = cli.world_dir {
        builder = builder.with_level_world_dir(world_dir);
    }
    if enable_lobby {
        builder = builder
            .with_fallback_plugin(Box::new(LobbyPlugin::with_config_path(cli.lobby_config.clone())));
    }
    if enable_example_plugin {
        builder = builder.with_fallback_plugin(Box::new(ExamplePlugin::default()));
    }
    let enable_bedwars = !cli.no_bedwars && config.plugins.enabled && cli.bedwars_config.is_file();
    if enable_bedwars {
        let bw_root = bedwars_root_from_config(&cli.bedwars_config);
        builder = builder.with_fallback_plugin(Box::new(BedwarsPlugin::with_config_root(bw_root)));
    }
    if !cli.no_bwaddons && enable_bedwars && cli.bwaddons_config.is_file() {
        builder = builder.with_fallback_plugin(Box::new(BwAddonsPlugin::with_config_path(
            cli.bwaddons_config.clone(),
        )));
    }
    if !cli.no_killtitle && config.plugins.enabled {
        builder = builder
            .with_fallback_plugin(Box::new(KillTitlePlugin::with_data_path(cli.killtitle_data.clone())));
    }
    if !cli.no_owner_announcer && config.plugins.enabled && cli.owner_announcer_config.is_file() {
        builder = builder.with_fallback_plugin(Box::new(OwnerAnnouncerPlugin::with_config_path(
            cli.owner_announcer_config.clone(),
        )));
    }
    if !cli.no_skins && config.plugins.enabled {
        builder = builder.with_fallback_plugin(Box::new(SkinsPlugin::with_paths(
            cli.skins_config.clone(),
            cli.skins_data.clone(),
        )));
    }
    if !cli.no_auth && config.plugins.enabled {
        builder = builder.with_fallback_plugin(Box::new(AuthPlugin::with_paths(
            cli.auth_config.clone(),
            cli.auth_data.clone(),
        )));
    }
    if !cli.no_duels && config.plugins.enabled {
        builder = builder.with_fallback_plugin(Box::new(DuelsPlugin::with_paths(
            cli.duels_config.clone(),
            cli.duels_data.clone(),
        )));
    }
    if !cli.no_skywars && config.plugins.enabled {
        builder = builder.with_fallback_plugin(Box::new(SkywarsPlugin::with_paths(
            cli.skywars_config.clone(),
            cli.skywars_data.clone(),
        )));
    }
    if !cli.no_moderation && config.plugins.enabled {
        builder = builder.with_fallback_plugin(Box::new(ModerationPlugin::with_paths(
            cli.moderation_config.clone(),
            cli.moderation_data.clone(),
        )));
    }
    if !cli.no_social && config.plugins.enabled {
        builder = builder.with_fallback_plugin(Box::new(SocialPlugin::with_paths(
            cli.social_config.clone(),
            cli.social_data.clone(),
        )));
    }
    if !cli.no_replay && config.plugins.enabled {
        builder = builder.with_fallback_plugin(Box::new(ReplayPlugin::with_paths(
            cli.replay_config.clone(),
            cli.replay_data.clone(),
        )));
    }

    let server = builder.build()?;
    let running = Arc::new(server.start()?);

    let loaded_plugins: Vec<String> = running
        .server_handle()
        .loaded_plugins()
        .into_iter()
        .map(|p| {
            format!(
                "{} v{}",
                a05777mc_server::commands::localized_plugin_name(&p, lang),
                p.version
            )
        })
        .collect();
    let loaded_worlds = running.world_manager().world_names();

    tracing::info!(
        addr = %running.local_addr(),
        lang = %lang,
        worlds = ?loaded_worlds,
        plugins = ?loaded_plugins,
        "{}",
        lang.tr(
            "a05777MC 服务器已启动！输入 'help' 查看控制台指令，或输入 'stop' 安全保存并关闭服务器。",
            "a05777MC server started! Type 'help' for commands, or 'stop' to save and shut down.",
        )
    );

    // Interactive stdin console loop on a detached OS thread so blocked stdin never stalls Tokio shutdown.
    let console_running = Arc::clone(&running);
    let _ = std::thread::Builder::new()
        .name("a05777mc-console".to_string())
        .spawn(move || {
            let stdin = io::stdin();
            let bungee = BungeeApi::new(console_running.server_handle());
            for line_res in stdin.lock().lines() {
                if console_running.is_shutting_down() {
                    break;
                }
                let Ok(line) = line_res else {
                    break;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let res = console_running.plugin_commands().dispatch_with_services(
                    CommandSender::Console,
                    trimmed,
                    console_running.server_handle(),
                    console_running.permissions(),
                    bungee.clone(),
                    console_running.services(),
                );
                match res {
                    a05777mc_plugin::CommandDispatchResult::Executed => {}
                    a05777mc_plugin::CommandDispatchResult::UnknownCommand(cmd) => {
                        let safe_cmd = a05777mc_server::commands::redact_sensitive_command(&cmd);
                        if lang.is_en() {
                            tracing::warn!("Unknown command '{safe_cmd}'. Type 'help' for available commands.");
                        } else {
                            tracing::warn!("未知指令 '{safe_cmd}'，请输入 'help' 查看可用指令。");
                        }
                    }
                    a05777mc_plugin::CommandDispatchResult::NoPermission(perm) => {
                        if lang.is_en() {
                            tracing::warn!("Missing permission: {perm}");
                        } else {
                            tracing::warn!("缺少执行权限：{perm}");
                        }
                    }
                    a05777mc_plugin::CommandDispatchResult::Error(err) => {
                        if lang.is_en() {
                            tracing::error!("Command execution error: {err}");
                        } else {
                            tracing::error!("指令执行出错：{err}");
                        }
                    }
                }
            }
        });

    tokio::select! {
        _ = wait_shutdown_signal() => {
            tracing::info!(
                "{}",
                lang.tr(
                    "收到系统关闭信号，正在保存世界并停止服务器...",
                    "Shutdown signal received, saving worlds and stopping server...",
                )
            );
            running.shutdown();
            running.wait_stopped().await;
        }
        _ = running.wait_stopped() => {}
    }

    tracing::info!(
        "{}",
        lang.tr(
            "a05777MC 服务器已安全退出。",
            "a05777MC server stopped cleanly.",
        )
    );
    Ok(())
}

async fn wait_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_plugin_disabled_by_default_and_respects_flags_and_config() {
        let mut cfg = ServerConfig::default();
        let default_cli = Cli::try_parse_from(["a05777mc-server"]).expect("parse default cli");
        assert!(!default_cli.with_example_plugin);
        assert!(!default_cli.no_example_plugin);
        assert!(
            !should_enable_example_plugin(&default_cli, &cfg),
            "ExamplePlugin must be disabled by default in production"
        );

        let with_flag_cli = Cli::try_parse_from(["a05777mc-server", "--with-example-plugin"])
            .expect("parse --with-example-plugin");
        assert!(should_enable_example_plugin(&with_flag_cli, &cfg));

        cfg.plugins.enabled = false;
        assert!(
            !should_enable_example_plugin(&with_flag_cli, &cfg),
            "plugins.enabled = false must keep ExamplePlugin disabled"
        );

        cfg.plugins.enabled = true;
        cfg.plugins.example_plugin = true;
        assert!(should_enable_example_plugin(&default_cli, &cfg));

        let no_flag_cli = Cli::try_parse_from([
            "a05777mc-server",
            "--with-example-plugin",
            "--no-example-plugin",
        ])
        .expect("parse --no-example-plugin override");
        assert!(
            !should_enable_example_plugin(&no_flag_cli, &cfg),
            "--no-example-plugin must override both --with-example-plugin and config.plugins.example_plugin"
        );
    }

    #[test]
    fn cli_data_dir_defaults_to_data_and_accepts_override() {
        let default_cli = Cli::try_parse_from(["a05777mc-server"]).expect("parse default cli");
        assert_eq!(default_cli.data_dir, PathBuf::from("data"));

        let custom_cli = Cli::try_parse_from(["a05777mc-server", "--data-dir", "custom_data"])
            .expect("parse --data-dir");
        assert_eq!(custom_cli.data_dir, PathBuf::from("custom_data"));
    }

    #[test]
    fn cli_auth_flags_defaults_and_overrides() {
        let default_cli = Cli::try_parse_from(["a05777mc-server"]).expect("parse default cli");
        assert!(!default_cli.no_auth);
        assert_eq!(default_cli.auth_config, PathBuf::from("config/auth.toml"));
        assert_eq!(default_cli.auth_data, PathBuf::from("data/auth.json"));

        let custom_cli = Cli::try_parse_from([
            "a05777mc-server",
            "--no-auth",
            "--auth-config",
            "custom/auth.toml",
            "--auth-data",
            "custom/auth.json",
        ])
        .expect("parse auth flags");
        assert!(custom_cli.no_auth);
        assert_eq!(custom_cli.auth_config, PathBuf::from("custom/auth.toml"));
        assert_eq!(custom_cli.auth_data, PathBuf::from("custom/auth.json"));
    }

    #[test]
    fn cli_duels_flags_defaults_and_overrides() {
        let default_cli = Cli::try_parse_from(["a05777mc-server"]).expect("parse default cli");
        assert!(!default_cli.no_duels);
        assert_eq!(default_cli.duels_config, PathBuf::from("config/duels.toml"));
        assert_eq!(default_cli.duels_data, PathBuf::from("data/duels.json"));

        let custom_cli = Cli::try_parse_from([
            "a05777mc-server",
            "--no-duels",
            "--duels-config",
            "custom/duels.toml",
            "--duels-data",
            "custom/duels.json",
        ])
        .expect("parse duels flags");
        assert!(custom_cli.no_duels);
        assert_eq!(custom_cli.duels_config, PathBuf::from("custom/duels.toml"));
        assert_eq!(custom_cli.duels_data, PathBuf::from("custom/duels.json"));
    }

    #[test]
    fn cli_skywars_flags_defaults_and_overrides() {
        let default_cli = Cli::try_parse_from(["a05777mc-server"]).expect("parse default cli");
        assert!(!default_cli.no_skywars);
        assert_eq!(
            default_cli.skywars_config,
            PathBuf::from("config/skywars.toml")
        );
        assert_eq!(default_cli.skywars_data, PathBuf::from("data/skywars.json"));

        let custom_cli = Cli::try_parse_from([
            "a05777mc-server",
            "--no-skywars",
            "--skywars-config",
            "custom/skywars.toml",
            "--skywars-data",
            "custom/skywars.json",
        ])
        .expect("parse skywars flags");
        assert!(custom_cli.no_skywars);
        assert_eq!(
            custom_cli.skywars_config,
            PathBuf::from("custom/skywars.toml")
        );
        assert_eq!(
            custom_cli.skywars_data,
            PathBuf::from("custom/skywars.json")
        );
    }

    #[test]
    fn en_config_defaults_switch_skywars_and_other_plugins_unless_explicitly_overridden() {
        let mut cli =
            Cli::try_parse_from(["a05777mc-server", "--lang", "en"]).expect("parse --lang en");
        apply_en_config_defaults_with(&mut cli, |_| true);
        assert_eq!(cli.lobby_config, PathBuf::from("config/lobby.en.toml"));
        assert_eq!(cli.duels_config, PathBuf::from("config/duels.en.toml"));
        assert_eq!(cli.skywars_config, PathBuf::from("config/skywars.en.toml"));
        assert_eq!(
            cli.moderation_config,
            PathBuf::from("config/moderation.en.toml")
        );
        assert_eq!(cli.social_config, PathBuf::from("config/social.en.toml"));
        assert_eq!(cli.replay_config, PathBuf::from("config/replay.en.toml"));

        // Explicit --skywars-config must NOT be clobbered by --lang en.
        let mut explicit_cli = Cli::try_parse_from([
            "a05777mc-server",
            "--lang",
            "en",
            "--skywars-config",
            "custom/skywars.toml",
        ])
        .expect("parse explicit skywars config");
        apply_en_config_defaults_with(&mut explicit_cli, |_| true);
        assert_eq!(
            explicit_cli.skywars_config,
            PathBuf::from("custom/skywars.toml")
        );

        // Missing EN config file falls back to default ZH path cleanly.
        let mut missing_en_cli =
            Cli::try_parse_from(["a05777mc-server", "--lang", "en"]).expect("parse --lang en");
        apply_en_config_defaults_with(&mut missing_en_cli, |_| false);
        assert_eq!(
            missing_en_cli.skywars_config,
            PathBuf::from("config/skywars.toml")
        );
    }

    #[test]
    fn cli_moderation_social_replay_flags_defaults_and_overrides() {
        let default_cli = Cli::try_parse_from(["a05777mc-server"]).expect("parse default cli");
        assert!(!default_cli.no_moderation);
        assert_eq!(
            default_cli.moderation_config,
            PathBuf::from("config/moderation.toml")
        );
        assert_eq!(
            default_cli.moderation_data,
            PathBuf::from("data/moderation.json")
        );
        assert!(!default_cli.no_social);
        assert_eq!(
            default_cli.social_config,
            PathBuf::from("config/social.toml")
        );
        assert_eq!(default_cli.social_data, PathBuf::from("data/social.json"));
        assert!(!default_cli.no_replay);
        assert_eq!(
            default_cli.replay_config,
            PathBuf::from("config/replay.toml")
        );
        assert_eq!(default_cli.replay_data, PathBuf::from("data/replays"));

        let custom_cli = Cli::try_parse_from([
            "a05777mc-server",
            "--no-moderation",
            "--moderation-config",
            "custom/moderation.toml",
            "--moderation-data",
            "custom/moderation.json",
            "--no-social",
            "--social-config",
            "custom/social.toml",
            "--social-data",
            "custom/social.json",
            "--no-replay",
            "--replay-config",
            "custom/replay.toml",
            "--replay-data",
            "custom/replays",
        ])
        .expect("parse moderation/social/replay flags");
        assert!(custom_cli.no_moderation);
        assert_eq!(
            custom_cli.moderation_config,
            PathBuf::from("custom/moderation.toml")
        );
        assert_eq!(
            custom_cli.moderation_data,
            PathBuf::from("custom/moderation.json")
        );
        assert!(custom_cli.no_social);
        assert_eq!(
            custom_cli.social_config,
            PathBuf::from("custom/social.toml")
        );
        assert_eq!(custom_cli.social_data, PathBuf::from("custom/social.json"));
        assert!(custom_cli.no_replay);
        assert_eq!(
            custom_cli.replay_config,
            PathBuf::from("custom/replay.toml")
        );
        assert_eq!(custom_cli.replay_data, PathBuf::from("custom/replays"));
    }

    #[test]
    fn default_plugin_load_order_matches_full_plugin_sequence_with_example_before_lobby() {
        let mut order = Vec::new();
        ensure_default_plugin_load_order(&mut order);

        assert_eq!(
            order,
            vec![
                "a05777mc-auth",
                "a05777mc-moderation",
                "a05777mc-skins",
                "a05777mc-replay",
                "a05777mc-example-plugin",
                "a05777mc-lobby",
                "a05777mc-bedwars",
                "a05777mc-bwaddons",
                "a05777mc-duels",
                "a05777mc-skywars",
                "a05777mc-social",
                "a05777mc-killtitle",
                "a05777mc-owner-announcer",
            ]
        );

        let pos = |id: &str| {
            order
                .iter()
                .position(|p| p == id)
                .unwrap_or_else(|| panic!("missing {id} in default load_order"))
        };
        assert!(pos("a05777mc-example-plugin") < pos("a05777mc-lobby"));
        assert!(pos("a05777mc-replay") < pos("a05777mc-duels"));
        assert!(pos("a05777mc-replay") < pos("a05777mc-skywars"));
        assert!(pos("a05777mc-lobby") < pos("a05777mc-duels"));
        assert!(pos("a05777mc-lobby") < pos("a05777mc-skywars"));
        assert!(pos("a05777mc-duels") < pos("a05777mc-skywars"));
        assert!(pos("a05777mc-bedwars") < pos("a05777mc-social"));
        assert!(pos("a05777mc-duels") < pos("a05777mc-social"));
        assert!(pos("a05777mc-skywars") < pos("a05777mc-social"));

        // Non-empty explicit user load_order must be preserved verbatim.
        let mut custom = vec!["a05777mc-lobby".to_string()];
        ensure_default_plugin_load_order(&mut custom);
        assert_eq!(custom, vec!["a05777mc-lobby".to_string()]);
    }
}
