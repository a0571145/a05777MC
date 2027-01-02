//! Bilingual (Simplified Chinese / English) message formatting for `a05777mc-skywars`.
//!
//! Strictly guarantees zero CJK characters in every `lang.is_en()` code path.

use crate::config::PerkUnlockGamesConfig;
use crate::kits::{SkywarsKit, SkywarsMode};
use crate::perks::SkywarsPerk;
use crate::stats::{LeaderboardMetric, LeaderboardRow, PlayerSkywarsStats};
use a05777mc_plugin::DamageCause;
use a05777mc_types::{ChatComponent, ServerLanguage};

pub fn prefix(lang: ServerLanguage) -> &'static str {
    lang.tr("§b[空岛战争] §r", "§b[SkyWars] §r")
}

pub fn msg(lang: ServerLanguage, zh: impl AsRef<str>, en: impl AsRef<str>) -> ChatComponent {
    let body = if lang.is_en() {
        en.as_ref()
    } else {
        zh.as_ref()
    };
    ChatComponent::from_legacy_str(&format!("{}{}", prefix(lang), body))
}

pub fn err_auth_locked(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c请先完成账号登录再游玩空岛战争。",
        "§cPlease log in before playing SkyWars.",
    )
}

pub fn err_logout_blocked(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c空岛战争对局或观战期间无法退出登录或注销账号。",
        "§cYou cannot log out or unregister while in SkyWars.",
    )
}

pub fn err_in_bedwars(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前正在起床战争对局中，请先离开后再加入空岛战争。",
        "§cYou are currently in a BedWars match. Leave it before joining SkyWars.",
    )
}

pub fn err_in_duels(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前正在决斗排队或对局中，请先离开后再加入空岛战争。",
        "§cYou are currently in a Duels queue or match. Leave it before joining SkyWars.",
    )
}

pub fn err_watching_replay(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前正在观看回放，请先退出回放后再使用空岛战争功能。",
        "§cYou are currently watching a replay. Exit the replay before using SkyWars.",
    )
}

pub fn err_bedwars_blocked_in_skywars(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前正在空岛战争对局中，无法加入起床战争。",
        "§cYou cannot join BedWars while in a SkyWars match.",
    )
}

pub fn err_already_in_skywars(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前已经在空岛战争房间中。",
        "§cYou are already in a SkyWars match.",
    )
}

pub fn err_not_in_skywars(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你当前不在任何空岛战争房间或观战中。",
        "§cYou are not currently in a SkyWars match or spectating.",
    )
}

pub fn err_player_only(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c该指令仅限玩家执行。",
        "§cThis command can only be executed by a player.",
    )
}

pub fn err_no_permission(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c你没有权限执行该管理员指令。",
        "§cYou do not have permission to run this command.",
    )
}

pub fn err_unknown_mode(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c未知模式。可用模式：normal（普通）、insane（疯狂）。",
        "§cUnknown mode. Available modes: normal, insane.",
    )
}

pub fn err_unknown_kit(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c未知职业。可用职业：default, knight, armorer, scout, ecologist, archer, pyro, farmer",
        "§cUnknown kit. Available kits: default, knight, armorer, scout, ecologist, archer, pyro, farmer",
    )
}

pub fn err_unknown_perk(lang: ServerLanguage) -> ChatComponent {
    msg(
        lang,
        "§c未知天赋。可用天赋：nourishment, arrow_recovery, juggernaut, blazing_arrows, ender_mastery, bulldozer",
        "§cUnknown perk. Available perks: nourishment, arrow_recovery, juggernaut, blazing_arrows, ender_mastery, bulldozer",
    )
}

pub fn err_perk_locked(
    lang: ServerLanguage,
    perk: SkywarsPerk,
    games_played: u32,
    required_games: u32,
) -> ChatComponent {
    let label = perk.display_name(lang);
    let remaining = required_games.saturating_sub(games_played);
    msg(
        lang,
        format!(
            "§c天赋 §e{label} §c尚未解锁！累计完成 §e{required_games} §c局空岛战争后解锁（当前进度：§f{games_played}/{required_games}§c，还差 §e{remaining} §c局）。"
        ),
        format!(
            "§cPerk §e{label} §cis locked! Complete §e{required_games} §cSkyWars games to unlock (Progress: §f{games_played}/{required_games}§c, §e{remaining} §cmore needed)."
        ),
    )
}

pub fn info_joined_arena(
    lang: ServerLanguage,
    player_name: &str,
    current: usize,
    max: usize,
) -> ChatComponent {
    msg(
        lang,
        format!("§e{player_name} §7加入了等待房间 §a({current}/{max})"),
        format!("§e{player_name} §7has joined §a({current}/{max})§7!"),
    )
}

pub fn info_left_waiting(
    lang: ServerLanguage,
    player_name: &str,
    current: usize,
    max: usize,
) -> ChatComponent {
    msg(
        lang,
        format!("§e{player_name} §7离开了等待房间 §c({current}/{max})"),
        format!("§e{player_name} §7has left §c({current}/{max})§7."),
    )
}

pub fn info_kit_selected(lang: ServerLanguage, kit: SkywarsKit) -> ChatComponent {
    let label = kit.display_name(lang);
    msg(
        lang,
        format!("§a已选择空岛职业：§e§l{label}"),
        format!("§aSelected SkyWars kit: §e§l{label}"),
    )
}

pub fn info_perk_toggled(lang: ServerLanguage, perk: SkywarsPerk, enabled: bool) -> ChatComponent {
    let label = perk.display_name(lang);
    if enabled {
        msg(
            lang,
            format!("§a已启用天赋：§e{label}"),
            format!("§aEnabled perk: §e{label}"),
        )
    } else {
        msg(
            lang,
            format!("§c已关闭天赋：§7{label}"),
            format!("§cDisabled perk: §7{label}"),
        )
    }
}

pub fn info_perk_unlocked(
    lang: ServerLanguage,
    perk: SkywarsPerk,
    games_played: u32,
) -> ChatComponent {
    let label = perk.display_name(lang);
    let text = if lang.is_en() {
        format!(
            "§6§l[SkyWars] §aPerk Unlocked: §e{label} §7({games_played} games played)! Disabled by default — enable it in §e/sw perks§7."
        )
    } else {
        format!(
            "§6§l[空岛战争] §a恭喜解锁新天赋：§e{label} §7(已累计 {games_played} 局)！默认关闭，输入 §e/sw perks §7或在天赋菜单中手动启用。"
        )
    };
    ChatComponent::from_legacy_str(&text)
}

pub fn format_kill_feed(
    lang: ServerLanguage,
    victim: &str,
    killer: Option<&str>,
    cause: DamageCause,
) -> ChatComponent {
    let text = match (killer, cause, lang.is_en()) {
        (Some(k), DamageCause::Void, false) => {
            format!("§c{victim} §7被 §a{k} §7击落虚空！")
        }
        (Some(k), DamageCause::Void, true) => {
            format!("§c{victim} §7was knocked into the void by §a{k}§7!")
        }
        (Some(k), DamageCause::Projectile, false) => {
            format!("§c{victim} §7被 §a{k} §7精准射杀！")
        }
        (Some(k), DamageCause::Projectile, true) => {
            format!("§c{victim} §7was shot by §a{k}§7!")
        }
        (Some(k), DamageCause::Explosion, false) => {
            format!("§c{victim} §7被 §a{k} §7的爆炸消灭！")
        }
        (Some(k), DamageCause::Explosion, true) => {
            format!("§c{victim} §7was blown up by §a{k}§7!")
        }
        (Some(k), _, false) => {
            format!("§c{victim} §7被 §a{k} §7击杀！")
        }
        (Some(k), _, true) => {
            format!("§c{victim} §7was killed by §a{k}§7!")
        }
        (None, DamageCause::Void, false) => {
            format!("§c{victim} §7坠入了虚空。")
        }
        (None, DamageCause::Void, true) => {
            format!("§c{victim} §7fell into the void.")
        }
        (None, DamageCause::Fall, false) => {
            format!("§c{victim} §7高空坠落身亡。")
        }
        (None, DamageCause::Fall, true) => {
            format!("§c{victim} §7fell to their death.")
        }
        (None, DamageCause::Fire, false) => {
            format!("§c{victim} §7被火焰吞噬。")
        }
        (None, DamageCause::Fire, true) => {
            format!("§c{victim} §7burned to death.")
        }
        (None, _, false) => {
            format!("§c{victim} §7已被淘汰。")
        }
        (None, _, true) => {
            format!("§c{victim} §7was eliminated.")
        }
    };
    ChatComponent::from_legacy_str(&format!("{}{text}", prefix(lang)))
}

pub fn format_post_match_summary(
    lang: ServerLanguage,
    mode: SkywarsMode,
    map_name: &str,
    winner_name: Option<&str>,
    top_killers: &[(String, u32)],
) -> ChatComponent {
    let mut lines = Vec::new();
    lines.push("§b§m----------------------------------------".to_string());
    if lang.is_en() {
        lines.push(format!(
            "§b§lSkyWars §7• §e{} §7({map_name})",
            mode.display_name(lang)
        ));
        match winner_name {
            Some(w) => lines.push(format!("§6§lWinner: §f{w}")),
            None => lines.push("§e§lResult: §7Draw (No Winner)".to_string()),
        }
        if !top_killers.is_empty() {
            lines.push("§eTop Killers:".to_string());
            for (idx, (name, kills)) in top_killers.iter().take(3).enumerate() {
                lines.push(format!("  §6#{} §f{} §7- §c{} kills", idx + 1, name, kills));
            }
        }
    } else {
        lines.push(format!(
            "§b§l空岛战争 §7• §e{} §7({map_name})",
            mode.display_name(lang)
        ));
        match winner_name {
            Some(w) => lines.push(format!("§6§l本局胜者：§f{w}")),
            None => lines.push("§e§l本局结果：§7平局".to_string()),
        }
        if !top_killers.is_empty() {
            lines.push("§e本局击杀榜：".to_string());
            for (idx, (name, kills)) in top_killers.iter().take(3).enumerate() {
                lines.push(format!("  §6#{} §f{} §7- §c{} 击杀", idx + 1, name, kills));
            }
        }
    }
    lines.push("§b§m----------------------------------------".to_string());
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

pub fn format_stats_message(
    lang: ServerLanguage,
    stats: &PlayerSkywarsStats,
    unlock_cfg: &PerkUnlockGamesConfig,
) -> ChatComponent {
    let kit_name = stats.selected_kit.display_name(lang);
    let perks_unlocked = unlock_cfg.unlocked_count(stats.games_played);
    let perks_on = stats.effective_enabled_perks(unlock_cfg).len();
    let total_perks = SkywarsPerk::ALL.len();
    let text = if lang.is_en() {
        format!(
            "§b§l=== SkyWars Stats: {} ===\n\
             §7Games Played: §b{}\n\
             §7Wins: §a{} §8| §7Losses: §c{} §7(WLR §f{:.2}§7)\n\
             §7Kills: §e{} §8| §7Deaths: §c{} §7(KDR §f{:.2}§7)\n\
             §7Selected Kit: §b{}\n\
             §7Perks Unlocked: §e{}/{} §8| §7Enabled: §a{}/{}",
            stats.username,
            stats.games_played,
            stats.wins,
            stats.losses,
            stats.wlr(),
            stats.kills,
            stats.deaths,
            stats.kdr(),
            kit_name,
            perks_unlocked,
            total_perks,
            perks_on,
            total_perks
        )
    } else {
        format!(
            "§b§l=== 空岛战争战绩：{} ===\n\
             §7累计对局：§b{}\n\
             §7胜场：§a{} §8| §7败场：§c{} §7(胜率 §f{:.2}§7)\n\
             §7击杀：§e{} §8| §7死亡：§c{} §7(KD §f{:.2}§7)\n\
             §7当前职业：§b{}\n\
             §7已解锁天赋：§e{}/{} §8| §7已启用：§a{}/{}",
            stats.username,
            stats.games_played,
            stats.wins,
            stats.losses,
            stats.wlr(),
            stats.kills,
            stats.deaths,
            stats.kdr(),
            kit_name,
            perks_unlocked,
            total_perks,
            perks_on,
            total_perks
        )
    };
    ChatComponent::from_legacy_str(&text)
}

pub fn format_top_message(
    lang: ServerLanguage,
    metric: LeaderboardMetric,
    rows: &[LeaderboardRow],
) -> ChatComponent {
    let metric_label = match (metric, lang.is_en()) {
        (LeaderboardMetric::Wins, true) => "Wins",
        (LeaderboardMetric::Wins, false) => "胜场榜",
        (LeaderboardMetric::Kills, true) => "Kills",
        (LeaderboardMetric::Kills, false) => "击杀榜",
    };
    let mut lines = vec![if lang.is_en() {
        format!("§b§l=== SkyWars Top 10 ({metric_label}) ===")
    } else {
        format!("§b§l=== 空岛战争排行榜（{metric_label}） ===")
    }];
    if rows.is_empty() {
        lines.push(
            lang.tr("§7暂无对局记录。", "§7No SkyWars matches recorded yet.")
                .to_string(),
        );
    } else {
        for r in rows {
            if lang.is_en() {
                lines.push(format!(
                    "§e#{} §f{} §8- §a{}W§7/§c{}L §8| §e{}K§7/§c{}D",
                    r.rank, r.username, r.wins, r.losses, r.kills, r.deaths
                ));
            } else {
                lines.push(format!(
                    "§e#{} §f{} §8- §a{}胜§7/§c{}负 §8| §e{}杀§7/§c{}死",
                    r.rank, r.username, r.wins, r.losses, r.kills, r.deaths
                ));
            }
        }
    }
    ChatComponent::from_legacy_str(&lines.join("\n"))
}

pub fn format_help_message(lang: ServerLanguage) -> ChatComponent {
    let text = if lang.is_en() {
        "§b§l=== SkyWars Commands ===\n\
         §e/sw §7- Open the SkyWars mode selector GUI\n\
         §e/sw join [normal|insane] §7/ §e/sw play [normal|insane] §7- Join a Solo SkyWars arena\n\
         §e/sw leave §7/ §e/sw l §7/ §e/sw quit §7- Leave the current arena or spectating\n\
         §e/sw kit [name] §7- Open Kit Selector GUI or pick a free kit\n\
         §e/sw perks [perk] §7- Open Perk Manager GUI or toggle an unlocked perk\n\
         §e/sw spectate <player> §7- Spectate an active SkyWars match\n\
         §e/sw stats [player] §7- View SkyWars wins, kills, and kit stats\n\
         §e/sw top [wins|kills] §7- View SkyWars leaderboards\n\
         §e/sw forcestart §7/ §e/sw forcestop §7- Admin match controls"
    } else {
        "§b§l=== 空岛战争指令帮助 ===\n\
         §e/sw §7- 打开空岛战争模式选择菜单\n\
         §e/sw join [normal|insane] §7/ §e/sw play [normal|insane] §7- 加入单人普通/疯狂空岛房间\n\
         §e/sw leave §7/ §e/sw l §7/ §e/sw quit §7- 离开当前房间或退出观战\n\
         §e/sw kit [职业名] §7- 打开职业选择菜单或直接切换免费职业\n\
         §e/sw perks [天赋名] §7- 打开天赋管理菜单或开关已解锁天赋\n\
         §e/sw spectate <玩家> §7- 观战进行中的空岛战争对局\n\
         §e/sw stats [玩家] §7- 查看空岛战争胜场、击杀与职业战绩\n\
         §e/sw top [wins|kills] §7- 查看空岛战争胜场榜 / 击杀榜\n\
         §e/sw forcestart §7/ §e/sw forcestop §7- 管理员强制开局 / 强制结束"
    };
    ChatComponent::from_legacy_str(text)
}

pub fn format_duration_mmss(total_secs: u32) -> String {
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}
