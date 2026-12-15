//! Deterministic CLI tool to generate and verify a05777MC's 100% original `.mca` world assets
//! (`maps/bw_lobby` + all 18 original themed BedWars arenas) and all 36 arena TOML configs
//! under `config/bedwars/arenas/`.

use a05777mc_world::map_builder::{
    build_all_maps_with_configs, build_bw_lobby, inspect_world_stats,
};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let lobby_only = args.iter().any(|a| a == "--lobby-only");
    let no_configs = args.iter().any(|a| a == "--no-configs");
    let maps_root = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("maps"));

    if lobby_only {
        build_bw_lobby(maps_root.join("bw_lobby"))?;
        let dir = maps_root.join("bw_lobby");
        let (chunks, blocks) = inspect_world_stats(&dir)?;
        println!(
            "Generated bw_lobby: {chunks} chunks, {} unique non-air block IDs",
            blocks.len()
        );
        return Ok(());
    }

    let configs_dir = if no_configs {
        None
    } else {
        Some(PathBuf::from("config/bedwars/arenas"))
    };

    let reports = build_all_maps_with_configs(&maps_root, configs_dir.as_deref())?;

    let lobby_dir = maps_root.join("bw_lobby");
    let (lobby_chunks, lobby_blocks) = inspect_world_stats(&lobby_dir)?;
    println!(
        "Generated bw_lobby: {lobby_chunks} chunks, {} unique non-air block IDs",
        lobby_blocks.len()
    );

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
    println!(
        "Total: {} original BedWars worlds, {total_configs} arena configs generated & validated!",
        reports.len()
    );
    Ok(())
}
