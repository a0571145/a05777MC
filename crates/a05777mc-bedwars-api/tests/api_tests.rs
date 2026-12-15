//! Unit tests for `a05777mc-bedwars-api` models, stats, and events.

use a05777mc_bedwars_api::{
    prestige_for_level, ArenaConfig, ArenaState, BedwarsArenaResetEvent,
    BedwarsArenaStateChangeEvent, BedwarsBedBreakEvent, BedwarsGameEndEvent,
    BedwarsGameStartEvent, BedwarsGeneratorSpawnEvent, BedwarsGeneratorUpgradeEvent,
    BedwarsGlobalConfig, BedwarsMode, BedwarsPlayerJoinArenaEvent, BedwarsPlayerKillEvent,
    BedwarsPlayerLeaveArenaEvent, BedwarsPlayerRespawnEvent, BedwarsPlayerStats,
    BedwarsReconnectEvent, BedwarsShopPurchaseEvent, BedwarsSpecialItemUseEvent,
    BedwarsTeamEliminatedEvent, BedwarsTrapTriggerEvent, BedwarsUpgradePurchaseEvent, Currency,
    ForgeRatesOverride, GamePhase, GeneratorType, KillCause, SpecialItemKind, TeamColor, TrapType,
};
use a05777mc_plugin::{Cancellable, EventBus, EventPriority};
use a05777mc_types::{ItemStack, Location};
use uuid::Uuid;

#[test]
fn team_colors_and_modes() {
    assert_eq!(TeamColor::ALL.len(), 8);
    assert_eq!(TeamColor::Red.wool_meta(), 14);
    assert_eq!(TeamColor::Blue.wool_meta(), 11);
    assert_eq!(TeamColor::Green.wool_meta(), 5);
    assert_eq!(TeamColor::Yellow.wool_meta(), 4);
    assert_eq!(TeamColor::Aqua.wool_meta(), 3);
    assert_eq!(TeamColor::White.wool_meta(), 0);
    assert_eq!(TeamColor::Pink.wool_meta(), 6);
    assert_eq!(TeamColor::Gray.wool_meta(), 7);
    assert_eq!(TeamColor::from_name("CYAN"), Some(TeamColor::Aqua));
    assert_eq!(TeamColor::from_name("grey"), Some(TeamColor::Gray));
    assert_eq!(TeamColor::from_name("红队"), Some(TeamColor::Red));
    assert_eq!(TeamColor::from_name("青"), Some(TeamColor::Aqua));
    assert_eq!(TeamColor::Red.display_name(), "红队");
    assert_eq!(TeamColor::Red.short_code(), "红");

    assert_eq!(BedwarsMode::from_str_name("solo"), BedwarsMode::Solo);
    assert_eq!(BedwarsMode::from_str_name("doubles"), BedwarsMode::Doubles);
    assert_eq!(BedwarsMode::from_str_name("3v3v3v3"), BedwarsMode::Trios);
    assert_eq!(BedwarsMode::from_str_name("4v4v4v4"), BedwarsMode::Quads);
    assert_eq!(
        BedwarsMode::from_str_name("4v4"),
        BedwarsMode::Custom("4v4".to_string())
    );
    assert_eq!(BedwarsMode::from_str_name("4v4").display_name(), "4v4 对决");
    assert_eq!(BedwarsMode::from_str_name("4v4").team_size(), 4);
    assert_eq!(BedwarsMode::from_str_name("rush").display_name(), "极速起床");
    assert_eq!(BedwarsMode::from_str_name("极速"), BedwarsMode::Custom("rush".to_string()));
    assert_eq!(BedwarsMode::Quads.team_size(), 4);
    assert_eq!(BedwarsMode::Solo.display_name(), "单人模式");

    assert_eq!(Currency::Iron.item_id(), 265);
    assert_eq!(Currency::Gold.item_id(), 266);
    assert_eq!(Currency::Diamond.item_id(), 264);
    assert_eq!(Currency::Emerald.item_id(), 388);
    assert_eq!(Currency::Iron.display_name(), "铁锭");
    assert_eq!(Currency::Emerald.display_name(), "绿宝石");
    assert_eq!(KillCause::Void.display_name(), "坠入虚空");
    assert_eq!(TrapType::ItsATrap.display_name(), "这是个陷阱！");
}

#[test]
fn stats_leveling_prestige_and_ratios() {
    let mut stats = BedwarsPlayerStats::new(Uuid::new_v4(), "Steve");
    assert_eq!(stats.level, 1);
    assert_eq!(stats.prestige, "石阶");

    // Level 1 -> 2 costs 500, Level 2 -> 3 costs 1000
    let gained = stats.add_xp(1600);
    assert_eq!(gained, 2);
    assert_eq!(stats.level, 3);
    assert_eq!(stats.xp, 100);

    assert_eq!(prestige_for_level(100), "铁阶");
    assert_eq!(prestige_for_level(250), "金阶");
    assert_eq!(prestige_for_level(1000), "彩虹阶");

    stats.final_kills = 15;
    stats.final_deaths = 3;
    stats.wins = 10;
    stats.losses = 2;
    assert!((stats.fkdr() - 5.0).abs() < 1e-9);
    assert!((stats.wlr() - 5.0).abs() < 1e-9);
}

#[test]
fn config_json_roundtrip_and_defaults() {
    let global = BedwarsGlobalConfig::default();
    let json = serde_json::to_string(&global).unwrap();
    let parsed: BedwarsGlobalConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, global);

    let arena = ArenaConfig::default();
    let ajson = serde_json::to_string(&arena).unwrap();
    let aparsed: ArenaConfig = serde_json::from_str(&ajson).unwrap();
    assert_eq!(aparsed, arena);
    assert!(aparsed.enabled);
}

#[test]
fn all_17_bedwars_events_fire_and_cancel() {
    let bus = EventBus::new();
    let p = Uuid::new_v4();

    bus.register::<BedwarsBedBreakEvent, _>("addon", EventPriority::Normal, |ev| {
        if ev.team == TeamColor::Red {
            ev.set_cancelled(true);
        }
    });
    bus.register::<BedwarsShopPurchaseEvent, _>("addon", EventPriority::Normal, |ev| {
        if ev.item_id == "obsidian" {
            ev.set_cancelled(true);
        }
    });

    let mut join = BedwarsPlayerJoinArenaEvent {
        arena_id: "lighthouse".into(),
        player_uuid: p,
        player_name: "Alice".into(),
        cancelled: false,
    };
    bus.fire(&mut join);
    assert!(!join.is_cancelled());

    let mut leave = BedwarsPlayerLeaveArenaEvent {
        arena_id: "lighthouse".into(),
        player_uuid: p,
        was_spectator: false,
    };
    bus.fire(&mut leave);

    let mut state_ev = BedwarsArenaStateChangeEvent {
        arena_id: "lighthouse".into(),
        old_state: ArenaState::Waiting,
        new_state: ArenaState::Starting,
    };
    bus.fire(&mut state_ev);

    let mut start = BedwarsGameStartEvent {
        arena_id: "lighthouse".into(),
        mode: BedwarsMode::Solo,
        teams: vec![TeamColor::Red, TeamColor::Blue],
        player_count: 2,
    };
    bus.fire(&mut start);

    let mut end = BedwarsGameEndEvent {
        arena_id: "lighthouse".into(),
        winning_team: Some(TeamColor::Blue),
        winners: vec![p],
        duration_secs: 180,
    };
    bus.fire(&mut end);

    let mut bed = BedwarsBedBreakEvent {
        arena_id: "lighthouse".into(),
        team: TeamColor::Red,
        breaker_uuid: p,
        breaker_name: "Alice".into(),
        breaker_team: Some(TeamColor::Blue),
        cancelled: false,
    };
    bus.fire(&mut bed);
    assert!(bed.is_cancelled());

    let mut kill = BedwarsPlayerKillEvent {
        arena_id: "lighthouse".into(),
        victim_uuid: Uuid::new_v4(),
        victim_name: "Bob".into(),
        victim_team: TeamColor::Red,
        killer_uuid: Some(p),
        killer_name: Some("Alice".into()),
        killer_team: Some(TeamColor::Blue),
        cause: KillCause::Void,
        is_final_kill: true,
    };
    bus.fire(&mut kill);

    let mut respawn = BedwarsPlayerRespawnEvent {
        arena_id: "lighthouse".into(),
        player_uuid: p,
        team: TeamColor::Blue,
        spawn_location: Location::default(),
    };
    bus.fire(&mut respawn);

    let mut elim = BedwarsTeamEliminatedEvent {
        arena_id: "lighthouse".into(),
        team: TeamColor::Red,
        remaining_teams: vec![TeamColor::Blue],
    };
    bus.fire(&mut elim);

    let mut shop = BedwarsShopPurchaseEvent {
        arena_id: "lighthouse".into(),
        player_uuid: p,
        item_id: "obsidian".into(),
        display_name: "Obsidian".into(),
        currency: Currency::Emerald,
        cost: 4,
        cancelled: false,
    };
    bus.fire(&mut shop);
    assert!(shop.is_cancelled());

    let mut upg = BedwarsUpgradePurchaseEvent {
        arena_id: "lighthouse".into(),
        player_uuid: p,
        team: TeamColor::Blue,
        upgrade_id: "sharpness".into(),
        new_level: 1,
        diamond_cost: 4,
        cancelled: false,
    };
    bus.fire(&mut upg);

    let mut trap = BedwarsTrapTriggerEvent {
        arena_id: "lighthouse".into(),
        target_team: TeamColor::Blue,
        intruder_uuid: Uuid::new_v4(),
        trap: TrapType::ItsATrap,
        cancelled: false,
    };
    bus.fire(&mut trap);

    let mut gen_spawn = BedwarsGeneratorSpawnEvent {
        arena_id: "lighthouse".into(),
        generator_type: GeneratorType::Diamond,
        team: None,
        location: Location::default(),
        item: ItemStack::new(264, 1, 0),
        cancelled: false,
    };
    bus.fire(&mut gen_spawn);

    let mut gen_upg = BedwarsGeneratorUpgradeEvent {
        arena_id: "lighthouse".into(),
        generator_type: GeneratorType::Diamond,
        new_tier: 2,
    };
    bus.fire(&mut gen_upg);

    let mut special = BedwarsSpecialItemUseEvent {
        arena_id: "lighthouse".into(),
        player_uuid: p,
        kind: SpecialItemKind::Fireball,
        location: Location::default(),
        cancelled: false,
    };
    bus.fire(&mut special);

    let mut reset = BedwarsArenaResetEvent {
        arena_id: "lighthouse".into(),
        restored_blocks: 42,
    };
    bus.fire(&mut reset);

    let mut reconnect = BedwarsReconnectEvent {
        arena_id: "lighthouse".into(),
        player_uuid: p,
        team: TeamColor::Blue,
        cancelled: false,
    };
    bus.fire(&mut reconnect);

    assert_eq!(GamePhase::DiamondII.display_name(), "钻石生成点 II 级");
    assert_eq!(GamePhase::Initial.next_event_name(), "钻石生成点 II 级");
    assert_eq!(GamePhase::DiamondII.next_event_name(), "绿宝石生成点 II 级");
    assert_eq!(GamePhase::EmeraldII.next_event_name(), "钻石生成点 III 级");
    assert_eq!(GamePhase::DiamondIII.next_event_name(), "绿宝石生成点 III 级");
    assert_eq!(GamePhase::EmeraldIII.next_event_name(), "全图床自毁");
    assert_eq!(GamePhase::BedDestruction.next_event_name(), "绝杀时刻");
    assert_eq!(GamePhase::SuddenDeath.next_event_name(), "游戏结束");
    assert_eq!(GamePhase::GameEnd.next_event_name(), "游戏结束");

    let mut st = BedwarsPlayerStats::new(p, "Alice");
    assert!(!st.quick_buy_customized);
    st.quick_buy_customized = true;
    let st_json = serde_json::to_string(&st).unwrap();
    let st_parsed: BedwarsPlayerStats = serde_json::from_str(&st_json).unwrap();
    assert!(st_parsed.quick_buy_customized);

    assert_ne!(SpecialItemKind::EnderPearl, SpecialItemKind::WaterBucket);
    assert_ne!(SpecialItemKind::Custom, SpecialItemKind::Fireball);

    let rates = ForgeRatesOverride {
        iron_ticks: 20,
        iron_amount: 4,
        iron_cap: 120,
        gold_ticks: 40,
        gold_amount: 4,
        gold_cap: 80,
        emerald_ticks: Some(200),
        emerald_amount: 2,
        emerald_cap: 20,
    };
    assert_eq!(rates.emerald_ticks, Some(200));
}

#[test]
fn bedwars_api_cross_dso_service_and_17_event_schema_ids_are_valid_and_unique() {
    use a05777mc_bedwars_api::{
        ArenaSnapshot, BedwarsApi, CosmeticHook, CustomTrapHandler, LeaderboardEntry,
        LeaderboardMetric, PartyHook, PlaceholderProvider, ScoreboardProvider,
        ShopCategoryProvider, ShopItemDef, SpecialItemHandler, StatsStorageBackend,
        TeamUpgradeHandler,
    };
    use a05777mc_plugin::{CrossDsoService, Event, ServiceRegistry};
    use std::collections::HashSet;
    use std::sync::Arc;

    // 1. Verify all 17 BedWars event types have unique non-zero CROSS_DSO_SCHEMA_IDs.
    let event_ids: Vec<Option<u128>> = vec![
        BedwarsPlayerJoinArenaEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsPlayerLeaveArenaEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsArenaStateChangeEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsGameStartEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsGameEndEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsBedBreakEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsPlayerKillEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsPlayerRespawnEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsTeamEliminatedEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsShopPurchaseEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsUpgradePurchaseEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsTrapTriggerEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsGeneratorSpawnEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsGeneratorUpgradeEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsSpecialItemUseEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsArenaResetEvent::CROSS_DSO_SCHEMA_ID,
        BedwarsReconnectEvent::CROSS_DSO_SCHEMA_ID,
    ];
    assert_eq!(event_ids.len(), 17);
    let mut seen = HashSet::new();
    for maybe_id in event_ids {
        let id = maybe_id.expect("BedWars event must define CROSS_DSO_SCHEMA_ID");
        assert_ne!(id, 0);
        assert!(seen.insert(id), "duplicate BedWars event schema id: {id:#x}");
    }

    // 2. Verify `Arc<dyn BedwarsApi>` implements `CrossDsoService` and works with `ServiceRegistry`.
    let api_schema = <Arc<dyn BedwarsApi> as CrossDsoService>::SCHEMA_ID;
    assert_ne!(api_schema, 0);
    assert!(seen.insert(api_schema));

    struct StubBedwarsApi;
    impl BedwarsApi for StubBedwarsApi {
        fn join_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> { Ok(()) }
        fn join_mode(&self, _: Uuid, _: BedwarsMode) -> anyhow::Result<String> { Ok("a".into()) }
        fn quick_join(&self, _: Uuid) -> anyhow::Result<String> { Ok("a".into()) }
        fn leave_arena(&self, _: Uuid) -> anyhow::Result<()> { Ok(()) }
        fn rejoin_arena(&self, _: Uuid) -> anyhow::Result<String> { Ok("a".into()) }
        fn spectate_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> { Ok(()) }
        fn force_start(&self, _: &str) -> anyhow::Result<()> { Ok(()) }
        fn force_stop(&self, _: &str) -> anyhow::Result<()> { Ok(()) }
        fn arenas(&self) -> Vec<ArenaSnapshot> { Vec::new() }
        fn get_arena(&self, _: &str) -> Option<ArenaSnapshot> { None }
        fn online_in_mode(&self, _: BedwarsMode) -> usize { 0 }
        fn total_playing(&self) -> usize { 42 }
        fn player_arena(&self, _: Uuid) -> Option<String> { None }
        fn player_team(&self, _: Uuid) -> Option<TeamColor> { None }
        fn get_stats(&self, _: Uuid) -> Option<BedwarsPlayerStats> { None }
        fn top_leaderboard(&self, _: LeaderboardMetric, _: usize) -> Vec<LeaderboardEntry> {
            Vec::new()
        }
        fn open_item_shop(&self, _: Uuid) -> anyhow::Result<()> { Ok(()) }
        fn open_upgrades_shop(&self, _: Uuid) -> anyhow::Result<()> { Ok(()) }
        fn open_quick_buy_editor(&self, _: Uuid) -> anyhow::Result<()> { Ok(()) }
        fn register_shop_item(&self, _: ShopItemDef) {}
        fn register_shop_category(&self, _: Arc<dyn ShopCategoryProvider>) {}
        fn register_team_upgrade(&self, _: Arc<dyn TeamUpgradeHandler>) {}
        fn register_trap_handler(&self, _: Arc<dyn CustomTrapHandler>) {}
        fn register_special_item_handler(&self, _: Arc<dyn SpecialItemHandler>) {}
        fn register_cosmetic_hook(&self, _: Arc<dyn CosmeticHook>) {}
        fn register_scoreboard_provider(&self, _: Arc<dyn ScoreboardProvider>) {}
        fn register_placeholder_provider(&self, _: Arc<dyn PlaceholderProvider>) {}
        fn set_party_hook(&self, _: Arc<dyn PartyHook>) {}
        fn set_stats_storage(&self, _: Arc<dyn StatsStorageBackend>) {}
        fn register_arena(&self, _: ArenaConfig) -> anyhow::Result<()> { Ok(()) }
        fn reload_arenas(&self) -> anyhow::Result<usize> { Ok(0) }
    }

    let services = ServiceRegistry::new();
    let api: Arc<dyn BedwarsApi> = Arc::new(StubBedwarsApi);
    services.register_scoped("bedwars", api);
    assert!(services.contains::<Arc<dyn BedwarsApi>>());
    assert_eq!(
        services.get::<Arc<dyn BedwarsApi>>().unwrap().total_playing(),
        42
    );
    assert!(services.remove::<Arc<dyn BedwarsApi>>());
    assert!(!services.contains::<Arc<dyn BedwarsApi>>());
}
