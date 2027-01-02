//! Deterministic CLI tool to generate and verify a05777MC's 100% original `.mca` world assets
//! (`maps/bw_lobby`, `maps/bedwars_lobby`, `maps/duels_lobby`, `maps/skywars_lobby`, all 18
//! original themed BedWars arenas, all 5 PvP Duels arenas, and all 4 12-Island Solo SkyWars
//! arenas) plus all 36 BedWars arena TOML configs under `config/bedwars/arenas/`.

use a05777mc_world::duels_maps::build_all_duels_maps;
use a05777mc_world::map_builder::{
    build_all_maps_with_configs, build_bedwars_lobby, build_bw_lobby, build_duels_lobby,
    build_skywars_lobby, inspect_world_stats,
};
use a05777mc_world::skywars_lobby_builder::build_skywars_lobby_world;
use a05777mc_world::skywars_maps::{
    build_all_skywars_maps, build_skywars_arena_data, verify_skywars_arena_invariants,
};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let lobby_only = args.iter().any(|a| a == "--lobby-only");
    let sub_lobbies_only = args.iter().any(|a| a == "--sub-lobbies-only");
    let bedwars_lobby_only = args.iter().any(|a| a == "--bedwars-lobby-only");
    let skywars_lobby_only = args.iter().any(|a| a == "--skywars-lobby-only");
    let skywars_maps_only = args.iter().any(|a| a == "--skywars-maps-only");
    let duels_only = args.iter().any(|a| a == "--duels-only");
    let no_configs = args.iter().any(|a| a == "--no-configs");
    let maps_root = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("maps"));

    if duels_only {
        let duels_reports = build_all_duels_maps(maps_root.join("duels"))?;
        for r in &duels_reports {
            println!(
                "Generated duels/{:<12}: {:>2} ch | {:>2} IDs | {:>5} blocks | BE:{:>2} | L>={:<2}",
                r.slug,
                r.chunk_count,
                r.unique_block_ids,
                r.total_blocks,
                r.tile_entities,
                r.min_floor_light,
            );
        }
        println!(
            "Total: {} original PvP Duels arenas generated & validated!",
            duels_reports.len()
        );
        return Ok(());
    }

    if skywars_lobby_only {
        let sw_lobby_dir = maps_root.join("skywars_lobby");
        let stats = build_skywars_lobby_world(&sw_lobby_dir)?;
        println!(
            "Generated skywars_lobby: {} chunks, {} unique non-air block IDs, {} blocks, {} tile entities, y={}..={}",
            stats.chunk_count,
            stats.unique_block_ids,
            stats.total_blocks,
            stats.tile_entities,
            stats.min_y,
            stats.max_y,
        );
        return Ok(());
    }

    if skywars_maps_only {
        let skywars_root = maps_root.join("skywars");
        let metas = build_all_skywars_maps(&skywars_root)?;
        for meta in &metas {
            let built = build_skywars_arena_data(meta.id)?;
            let r = verify_skywars_arena_invariants(&built)?;
            println!(
                "Generated skywars/{:<10}: {:>2} ch | {:>2} IDs | {:>5} blocks | Chests:{:>2} | Ores:{:>2} | L(c>={},p>={}) | midY={:<2}",
                r.map_id,
                r.chunk_count,
                r.unique_block_ids,
                r.total_blocks,
                meta.island_chests.len() + meta.mid_chests.len(),
                r.total_ores,
                r.min_chest_light,
                r.min_landing_light,
                r.max_mid_y,
            );
        }
        println!(
            "Total: {} original 12-Island Solo SkyWars arenas generated & validated!",
            metas.len()
        );
        return Ok(());
    }

    if bedwars_lobby_only {
        let bw_sub_dir = maps_root.join("bedwars_lobby");
        build_bedwars_lobby(&bw_sub_dir)?;
        let (bw_chunks, bw_blocks) = inspect_world_stats(&bw_sub_dir)?;
        println!(
            "Generated bedwars_lobby: {bw_chunks} chunks, {} unique non-air block IDs",
            bw_blocks.len()
        );
        return Ok(());
    }

    if sub_lobbies_only {
        for (name, dir, res) in [
            (
                "bedwars_lobby",
                maps_root.join("bedwars_lobby"),
                build_bedwars_lobby(maps_root.join("bedwars_lobby")),
            ),
            (
                "duels_lobby",
                maps_root.join("duels_lobby"),
                build_duels_lobby(maps_root.join("duels_lobby")),
            ),
            (
                "skywars_lobby",
                maps_root.join("skywars_lobby"),
                build_skywars_lobby(maps_root.join("skywars_lobby")),
            ),
        ] {
            res?;
            let (chunks, blocks) = inspect_world_stats(&dir)?;
            println!(
                "Generated {name}: {chunks} chunks, {} unique non-air block IDs",
                blocks.len()
            );
        }
        return Ok(());
    }

    if lobby_only {
        for (name, dir, res) in [
            (
                "bw_lobby",
                maps_root.join("bw_lobby"),
                build_bw_lobby(maps_root.join("bw_lobby")),
            ),
            (
                "bedwars_lobby",
                maps_root.join("bedwars_lobby"),
                build_bedwars_lobby(maps_root.join("bedwars_lobby")),
            ),
            (
                "duels_lobby",
                maps_root.join("duels_lobby"),
                build_duels_lobby(maps_root.join("duels_lobby")),
            ),
            (
                "skywars_lobby",
                maps_root.join("skywars_lobby"),
                build_skywars_lobby(maps_root.join("skywars_lobby")),
            ),
        ] {
            res?;
            let (chunks, blocks) = inspect_world_stats(&dir)?;
            println!(
                "Generated {name}: {chunks} chunks, {} unique non-air block IDs",
                blocks.len()
            );
        }
        return Ok(());
    }

    let configs_dir = if no_configs {
        None
    } else {
        Some(PathBuf::from("config/bedwars/arenas"))
    };

    let reports = build_all_maps_with_configs(&maps_root, configs_dir.as_deref())?;

    for name in ["bw_lobby", "bedwars_lobby", "duels_lobby", "skywars_lobby"] {
        let lobby_dir = maps_root.join(name);
        let (lobby_chunks, lobby_blocks) = inspect_world_stats(&lobby_dir)?;
        println!(
            "Generated {name}: {lobby_chunks} chunks, {} unique non-air block IDs",
            lobby_blocks.len()
        );
    }

    let mut total_configs = 0usize;
    for r in &reports {
        total_configs += r.generated_configs.len();
        let rush_s = r
            .rush_front_margin
            .map(|m| format!(" | RushM={m}"))
            .unwrap_or_default();
        println!(
            "Generated arenas/{:<18}: {:>3} ch | {:>2} IDs | -{:<2}/+{:<2} | Mid {:.1}..{:.1} | Dia {:.1}..{:.1} | D-M {:.1} | Nbr {:.1} | L>={:<2} (0:{}) | BE:{:>2} | Arch:{:>3}{}",
            r.slug,
            r.chunk_count,
            r.unique_block_ids,
            r.underside_depth,
            r.arch_height,
            r.min_mid_bridge,
            r.max_mid_bridge,
            r.min_diamond_bridge,
            r.max_diamond_bridge,
            r.max_dia_mid_bridge,
            r.min_neighbor_gap,
            r.min_light,
            r.light_zero_tiles,
            r.tile_entities,
            r.base_arch_blocks,
            rush_s,
        );
    }

    let duels_reports = build_all_duels_maps(maps_root.join("duels"))?;
    for r in &duels_reports {
        println!(
            "Generated duels/{:<12}: {:>2} ch | {:>2} IDs | {:>5} blocks | BE:{:>2} | L>={:<2}",
            r.slug,
            r.chunk_count,
            r.unique_block_ids,
            r.total_blocks,
            r.tile_entities,
            r.min_floor_light,
        );
    }

    let skywars_metas = build_all_skywars_maps(maps_root.join("skywars"))?;
    for meta in &skywars_metas {
        let built = build_skywars_arena_data(meta.id)?;
        let r = verify_skywars_arena_invariants(&built)?;
        println!(
            "Generated skywars/{:<10}: {:>2} ch | {:>2} IDs | {:>5} blocks | Chests:{:>2} | Ores:{:>2} | L(c>={},p>={}) | midY={:<2}",
            r.map_id,
            r.chunk_count,
            r.unique_block_ids,
            r.total_blocks,
            meta.island_chests.len() + meta.mid_chests.len(),
            r.total_ores,
            r.min_chest_light,
            r.min_landing_light,
            r.max_mid_y,
        );
    }

    println!(
        "Total: {} original BedWars worlds ({total_configs} arena configs) + {} PvP Duels arenas + {} SkyWars arenas generated & validated!",
        reports.len(),
        duels_reports.len(),
        skywars_metas.len(),
    );
    Ok(())
}
