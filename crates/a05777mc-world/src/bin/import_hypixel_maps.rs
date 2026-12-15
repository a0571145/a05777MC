//! CLI binary that imports all 70 downloaded Hypixel 1.8.9 `.mca` maps into
//! `maps/arenas/<slug>/`, generates bilingual `config/bedwars/arenas/*.toml` configs,
//! and updates `maps/SOURCES.md`.

use a05777mc_world::hypixel_importer::{import_all_hypixel_maps, render_sources_markdown};
use std::fs;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    let downloaded_root = root.join("maps/downloaded/hypixel-bedwars-maps");
    let maps_arenas_root = root.join("maps/arenas");
    let arenas_cfg_dir = root.join("config/bedwars/arenas");

    let reports = import_all_hypixel_maps(&downloaded_root, &maps_arenas_root, &arenas_cfg_dir)?;
    let sources_md = render_sources_markdown(&reports);
    fs::write(root.join("maps/SOURCES.md"), sources_md)?;

    let total_tomls: usize = reports.iter().map(|r| r.toml_files.len()).sum();
    println!(
        "Successfully imported {} Hypixel maps and generated {total_tomls} arena TOMLs.",
        reports.len()
    );
    Ok(())
}
