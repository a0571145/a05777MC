//! Deterministic CLI tool to generate and verify RustMC's `.mca` world assets under `maps/`.

use rustmc_world::map_builder::{build_all_maps, build_bw_lobby, inspect_world_stats};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let lobby_only = args.iter().any(|a| a == "--lobby-only");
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

    build_all_maps(&maps_root)?;

    for sub in ["bw_lobby", "arenas/lighthouse", "arenas/invasion"] {
        let dir = maps_root.join(sub);
        let (chunks, blocks) = inspect_world_stats(&dir)?;
        println!(
            "Generated {sub}: {chunks} chunks, {} unique non-air block IDs",
            blocks.len()
        );
    }
    Ok(())
}
